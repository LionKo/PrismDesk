pub mod audio;
pub mod capture;
pub mod cert;
pub mod encoder;
pub mod enet_server;
pub mod input;
pub mod ipc;
pub mod log_ring;
pub mod nvhttp;
pub mod power;
pub mod rtsp;
pub mod session_broker;
pub mod stream;
pub mod stream_crypto;
pub mod tailscale_whois;
pub mod vda;

use crate::cert::{
    load_host_settings, save_host_settings, HostIdentity, HostSettings, PairingManager,
};
use crate::encoder::{probe_host_encoder_capabilities, HostEncoderCapabilities};
use crate::ipc::{HostStatusSnapshot, DEFAULT_PIPE_NAME};
use crate::log_ring::HostLogRing;
use crate::nvhttp::{
    build_tls_acceptor, default_tailscale_verifier, serve_http, serve_https, NvHttpState,
};
use crate::rtsp::serve_rtsp_with_caps;
use crate::stream::StreamingSessionManager;
use crate::vda::VirtualDisplayManager;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::watch;

/// Unified runtime configuration for `PrismDeskService.exe`.
/// All ports are configurable (including `0` for ephemeral test ports so automated tests
/// NEVER touch or conflict with a live `ApolloService` on `47984/47989/48010`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostConfig {
    pub pipe_name: String,
    pub data_dir: PathBuf,
    pub http_port: u16,
    pub https_port: u16,
    pub rtsp_port: u16,
    pub video_port: u16,
    pub control_port: u16,
    pub audio_port: u16,
    pub run_mode: String,
    pub auto_start_streaming: bool,
    pub pair_wait_timeout_secs: u64,
}

impl Default for HostConfig {
    fn default() -> Self {
        let data_dir = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("PrismDesk");
        Self {
            pipe_name: DEFAULT_PIPE_NAME.to_string(),
            data_dir,
            http_port: 47989,
            https_port: 47984,
            rtsp_port: 48010,
            video_port: 47998,
            control_port: 47999,
            audio_port: 48000,
            run_mode: "user_background".to_string(),
            auto_start_streaming: true,
            pair_wait_timeout_secs: 90,
        }
    }
}

struct StreamingListenersHandle {
    shutdown_tx: watch::Sender<bool>,
    bound_http_port: u16,
    bound_https_port: u16,
    bound_rtsp_port: u16,
}

/// Core unified headless host engine (`PrismDeskService`).
pub struct HostEngine {
    pub config: HostConfig,
    pub hostname: String,
    pub identity: HostIdentity,
    pub pairing: PairingManager,
    pub encoder_caps: HostEncoderCapabilities,
    pub vda: Arc<VirtualDisplayManager>,
    pub sessions: StreamingSessionManager,
    pub logs: HostLogRing,
    privacy_blackout_enabled: AtomicBool,
    auto_pair_same_tailnet: Arc<AtomicBool>,
    listeners: Mutex<Option<StreamingListenersHandle>>,
}

impl HostEngine {
    pub fn new(config: HostConfig) -> Result<Self, String> {
        let log_path = config.data_dir.join("logs").join("prismdesk.log");
        let logs = HostLogRing::new(500, Some(log_path));
        let certs_dir = config.data_dir.join("host").join("certs");
        let identity = HostIdentity::load_or_generate(&certs_dir)
            .map_err(|e| format!("Failed to initialize host identity: {e}"))?;
        let pairing = PairingManager::load_or_create(&config.data_dir.join("host"))
            .map_err(|e| format!("Failed to initialize pairing store: {e}"))?;
        let settings = load_host_settings(&config.data_dir);
        let encoder_caps = probe_host_encoder_capabilities();
        let vda = Arc::new(VirtualDisplayManager::new_windows());
        let sessions = StreamingSessionManager::new(logs.clone());
        let vda_for_cleanup = vda.clone();
        sessions.set_cleanup_hook(Arc::new(move || {
            let _ = vda_for_cleanup.restore_physical_displays();
        }));

        let hostname = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "PrismDesk-Host".to_string());

        logs.info(
            "engine",
            format!(
                "PrismDeskService initialized (mode={}, host={}, gpu={}, hevc={}, av1={})",
                config.run_mode,
                hostname,
                encoder_caps.adapter_name,
                encoder_caps.hevc_8bit,
                encoder_caps.av1_encode
            ),
        );

        Ok(Self {
            config,
            hostname,
            identity,
            pairing,
            encoder_caps,
            vda,
            sessions,
            logs,
            privacy_blackout_enabled: AtomicBool::new(false),
            auto_pair_same_tailnet: Arc::new(AtomicBool::new(settings.auto_pair_same_tailnet)),
            listeners: Mutex::new(None),
        })
    }

    pub fn is_auto_pair_same_tailnet_enabled(&self) -> bool {
        self.auto_pair_same_tailnet.load(Ordering::Relaxed)
    }

    pub fn set_auto_pair_same_tailnet(&self, enabled: bool) {
        self.auto_pair_same_tailnet.store(enabled, Ordering::SeqCst);
        let settings = HostSettings {
            auto_pair_same_tailnet: enabled,
        };
        if let Err(e) = save_host_settings(&self.config.data_dir, &settings) {
            self.logs.warn(
                "pairing",
                format!("Failed to persist auto_pair_same_tailnet={enabled}: {e}"),
            );
        } else {
            self.logs.info(
                "pairing",
                format!("Same-account Tailscale auto-pairing updated: enabled={enabled}"),
            );
        }
    }

    pub fn set_privacy_blackout(
        &self,
        enabled: bool,
        ensure_only_display: Option<bool>,
        headless_mode: Option<bool>,
    ) {
        self.privacy_blackout_enabled
            .store(enabled, Ordering::SeqCst);
        let cur = self.vda.state();
        let next_only = ensure_only_display.unwrap_or(cur.ensure_only_display);
        let next_headless = headless_mode.unwrap_or(cur.headless_mode);
        let st = self.vda.set_privacy_policy(next_only, next_headless);
        self.logs.info(
            "vda",
            format!(
                "Privacy blackout updated: enabled={enabled}, ensure_only_display={}, headless_mode={}, ready={}",
                st.ensure_only_display, st.headless_mode, st.privacy_mode_ready
            ),
        );
    }

    /// Starts GameStream HTTP (`47989`), HTTPS (`47984`), and RTSP (`48010`) listeners.
    pub async fn start_streaming_listeners(&self) -> Result<(), String> {
        {
            let guard = self.listeners.lock().expect("listeners mutex poisoned");
            if guard.is_some() {
                return Ok(());
            }
        }

        let http_listener = TcpListener::bind(("0.0.0.0", self.config.http_port))
            .await
            .map_err(|e| format!("Failed to bind HTTP port {}: {e}", self.config.http_port))?;
        let https_listener = TcpListener::bind(("0.0.0.0", self.config.https_port))
            .await
            .map_err(|e| format!("Failed to bind HTTPS port {}: {e}", self.config.https_port))?;
        let rtsp_listener = TcpListener::bind(("0.0.0.0", self.config.rtsp_port))
            .await
            .map_err(|e| format!("Failed to bind RTSP port {}: {e}", self.config.rtsp_port))?;

        let bound_http = http_listener.local_addr().map_err(|e| e.to_string())?.port();
        let bound_https = https_listener.local_addr().map_err(|e| e.to_string())?.port();
        let bound_rtsp = rtsp_listener.local_addr().map_err(|e| e.to_string())?.port();

        let tls_acceptor = build_tls_acceptor(&self.identity)?;
        let (stop_tx, stop_rx) = watch::channel(false);

        let nv_state = NvHttpState {
            hostname: self.hostname.clone(),
            http_port: bound_http,
            https_port: bound_https,
            rtsp_port: bound_rtsp,
            video_port: self.config.video_port,
            control_port: self.config.control_port,
            audio_port: self.config.audio_port,
            identity: self.identity.clone(),
            pairing: self.pairing.clone(),
            encoder_caps: self.encoder_caps.clone(),
            vda: self.vda.clone(),
            sessions: self.sessions.clone(),
            logs: self.logs.clone(),
            pair_wait_timeout_secs: self.config.pair_wait_timeout_secs,
            auto_pair_same_tailnet: self.auto_pair_same_tailnet.clone(),
            tailscale_verifier: default_tailscale_verifier(),
        };

        tokio::spawn(serve_http(http_listener, nv_state.clone(), stop_rx.clone()));
        tokio::spawn(serve_https(
            https_listener,
            tls_acceptor,
            nv_state,
            stop_rx.clone(),
        ));
        let caps_for_rtsp = self.encoder_caps.clone();
        let sessions_for_rtsp = self.sessions.clone();
        let logs_for_rtsp = self.logs.clone();
        let vport = self.config.video_port;
        let cport = self.config.control_port;
        let aport = self.config.audio_port;
        tokio::spawn(async move {
            serve_rtsp_with_caps(
                rtsp_listener,
                vport,
                cport,
                aport,
                Some(&caps_for_rtsp),
                sessions_for_rtsp,
                logs_for_rtsp,
                stop_rx,
            )
            .await;
        });

        self.logs.info(
            "engine",
            format!(
                "GameStream listeners active (HTTP={bound_http}, HTTPS={bound_https}, RTSP={bound_rtsp}; ZERO 47990 WebUI)"
            ),
        );

        let mut guard = self.listeners.lock().expect("listeners mutex poisoned");
        *guard = Some(StreamingListenersHandle {
            shutdown_tx: stop_tx,
            bound_http_port: bound_http,
            bound_https_port: bound_https,
            bound_rtsp_port: bound_rtsp,
        });
        Ok(())
    }

    /// Stops GameStream listeners + active sessions and restores physical displays if virtual display was active.
    pub fn stop_streaming_listeners(&self) {
        let mut guard = self.listeners.lock().expect("listeners mutex poisoned");
        if let Some(handle) = guard.take() {
            let _ = handle.shutdown_tx.send(true);
        }
        self.sessions.stop_session();
        let _ = self.vda.restore_physical_displays();
        self.logs.info(
            "engine",
            "Streaming host listeners stopped and physical display state verified",
        );
    }

    pub fn status_snapshot(&self) -> HostStatusSnapshot {
        let (streaming_active, http_port, https_port, rtsp_port) = {
            let guard = self.listeners.lock().expect("listeners mutex poisoned");
            match guard.as_ref() {
                Some(h) => (true, h.bound_http_port, h.bound_https_port, h.bound_rtsp_port),
                None => (
                    false,
                    self.config.http_port,
                    self.config.https_port,
                    self.config.rtsp_port,
                ),
            }
        };

        HostStatusSnapshot {
            service_running: true,
            streaming_host_active: streaming_active,
            run_mode: self.config.run_mode.clone(),
            pipe_name: self.config.pipe_name.clone(),
            http_port,
            https_port,
            rtsp_port,
            hostname: self.hostname.clone(),
            host_unique_id: self.identity.unique_id.clone(),
            host_cert_fingerprint: self.identity.fingerprint_sha256.clone(),
            active_client_count: self.sessions.active_client_count(),
            privacy_blackout_enabled: self.privacy_blackout_enabled.load(Ordering::Relaxed),
            auto_pair_same_tailnet: self.is_auto_pair_same_tailnet_enabled(),
            vda: self.vda.state(),
            encoder_caps: self.encoder_caps.clone(),
            paired_clients: self.pairing.list_paired_clients(),
            pending_pair_requests: self.pairing.list_pending_requests(),
        }
    }
}

impl Drop for HostEngine {
    fn drop(&mut self) {
        self.stop_streaming_listeners();
    }
}
