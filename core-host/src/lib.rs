pub mod audio;
pub mod audio_privacy;
pub mod capture;
pub mod cert;
pub mod clipboard;
pub mod cursor;
pub mod encoder;
pub mod enet_server;
pub mod fec;
pub mod files;
pub mod input;
pub mod input_guard;
pub mod ipc;
pub mod lan_discovery;
#[cfg(windows)]
mod lock_screen;
pub mod log_ring;
pub mod net_tun;
pub mod nvhttp;
pub mod power;
pub mod privacy;
pub mod rtsp;
pub mod session_broker;
pub mod signed_update;
pub mod stream;
pub mod stream_crypto;
pub mod tailscale_whois;
pub mod vda;
pub mod wallpaper;

use crate::audio_privacy::AudioPrivacyManager;
use crate::cert::{load_host_settings, HostIdentity, PairingManager};
use crate::clipboard::HostClipboardManager;
use crate::encoder::{probe_host_encoder_capabilities, HostEncoderCapabilities};
use crate::files::SharedDownloadRegistry;
use crate::input_guard::LocalInputGuard;
use crate::ipc::{HostStatusSnapshot, DEFAULT_PIPE_NAME};
use crate::log_ring::HostLogRing;
use crate::net_tun::EmbeddedTunSupervisor;
use crate::nvhttp::{
    build_tls_acceptor, default_tailscale_verifier, serve_http, serve_https, NvHttpState,
};
use crate::power::PowerExecutor;
use crate::privacy::{HostPrivacyCoordinator, PrivacyPolicyPatch};
use crate::rtsp::serve_rtsp_with_caps;
use crate::stream::{SessionCleanupReason, StreamingSessionManager};
use crate::vda::VirtualDisplayManager;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    pub privacy: Arc<HostPrivacyCoordinator>,
    pub sessions: StreamingSessionManager,
    pub clipboard: HostClipboardManager,
    pub downloads: SharedDownloadRegistry,
    pub logs: HostLogRing,
    pub tun_supervisor: Arc<EmbeddedTunSupervisor>,
    auto_pair_same_tailnet: Arc<AtomicBool>,
    listeners: Mutex<Option<StreamingListenersHandle>>,
    listener_generation: AtomicU64,
}

impl HostEngine {
    pub fn new(config: HostConfig) -> Result<Self, String> {
        let log_path = config.data_dir.join("logs").join("prismdesk.log");
        let logs = HostLogRing::new(500, Some(log_path));
        let settings = load_host_settings(&config.data_dir);
        match crate::vda::recover_orphaned_display_sentinel(&config.data_dir) {
            Ok(crate::vda::SentinelRecoveryOutcome::RestoredPhysicalAndCleaned) => {
                logs.warn(
                    "vda",
                    "Detected orphaned exclusive virtual display sentinel from crashed session; restored physical displays",
                );
            }
            Ok(crate::vda::SentinelRecoveryOutcome::PhysicalAlreadyActiveCleaned) => {
                logs.info(
                    "vda",
                    "Cleaned stale display recovery sentinel (physical displays already active)",
                );
            }
            Err(e) => {
                logs.warn(
                    "vda",
                    format!("Orphaned display recovery sentinel check failed: {e}"),
                );
            }
            Ok(_) => {}
        }
        let vda = Arc::new(VirtualDisplayManager::new_windows());
        let privacy = HostPrivacyCoordinator::new_windows(
            config.data_dir.clone(),
            settings,
            vda.clone(),
            logs.clone(),
        );
        Self::build_with_components(config, vda, privacy, logs)
    }

    /// Constructs a `HostEngine` with injected mock privacy backends for deterministic,
    /// zero-OS-mutation automated tests.
    pub fn new_with_mock_privacy(
        config: HostConfig,
        vda: Arc<VirtualDisplayManager>,
        audio_privacy: Arc<AudioPrivacyManager>,
        input_guard: Arc<LocalInputGuard>,
        power_executor: PowerExecutor,
    ) -> Result<Self, String> {
        let log_path = config.data_dir.join("logs").join("prismdesk.log");
        let logs = HostLogRing::new(500, Some(log_path));
        let settings = load_host_settings(&config.data_dir);
        let privacy = HostPrivacyCoordinator::new_with_backends(
            config.data_dir.clone(),
            settings,
            vda.clone(),
            audio_privacy,
            input_guard,
            power_executor,
            logs.clone(),
        );
        Self::build_with_components(config, vda, privacy, logs)
    }

    fn build_with_components(
        config: HostConfig,
        vda: Arc<VirtualDisplayManager>,
        privacy: Arc<HostPrivacyCoordinator>,
        logs: HostLogRing,
    ) -> Result<Self, String> {
        let certs_dir = config.data_dir.join("host").join("certs");
        let identity = HostIdentity::load_or_generate(&certs_dir)
            .map_err(|e| format!("Failed to initialize host identity: {e}"))?;
        let pairing = PairingManager::load_or_create(&config.data_dir.join("host"))
            .map_err(|e| format!("Failed to initialize pairing store: {e}"))?;
        let encoder_caps = probe_host_encoder_capabilities();
        let sessions = StreamingSessionManager::new(logs.clone());

        let privacy_for_cleanup = privacy.clone();
        let sessions_for_cleanup = sessions.clone();
        sessions.set_cleanup_hook(Arc::new(move |reason: SessionCleanupReason| {
            privacy_for_cleanup
                .teardown_on_session_end(reason, sessions_for_cleanup.hardware_capture_enabled());
        }));

        let initial_settings = privacy.settings();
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

        let tun_supervisor = Arc::new(EmbeddedTunSupervisor::new(
            config.data_dir.clone(),
            logs.clone(),
        ));

        Ok(Self {
            config,
            hostname,
            identity,
            pairing,
            encoder_caps,
            vda,
            privacy,
            sessions,
            clipboard: HostClipboardManager::new(),
            downloads: SharedDownloadRegistry::new(),
            logs,
            tun_supervisor,
            auto_pair_same_tailnet: Arc::new(AtomicBool::new(
                initial_settings.auto_pair_same_tailnet,
            )),
            listeners: Mutex::new(None),
            listener_generation: AtomicU64::new(0),
        })
    }

    pub fn is_auto_pair_same_tailnet_enabled(&self) -> bool {
        self.auto_pair_same_tailnet.load(Ordering::Relaxed)
    }

    pub fn set_auto_pair_same_tailnet(&self, enabled: bool) {
        self.auto_pair_same_tailnet.store(enabled, Ordering::SeqCst);
        self.privacy.set_auto_pair_same_tailnet(enabled);
    }

    pub fn set_privacy_blackout(
        &self,
        enabled: bool,
        ensure_only_display: Option<bool>,
        headless_mode: Option<bool>,
    ) {
        self.update_privacy_policy(PrivacyPolicyPatch {
            privacy_blackout_enabled: Some(enabled),
            ensure_only_display,
            headless_mode,
            ..Default::default()
        });
    }

    pub fn update_privacy_policy(&self, patch: PrivacyPolicyPatch) {
        let blackout_changed = patch.privacy_blackout_enabled;
        let audio_or_input_changed = patch.mute_host_audio.is_some()
            || patch.mute_prefer_virtual_sink.is_some()
            || patch.block_local_input.is_some();

        let _updated = self.privacy.update_policy(patch);

        // If a remote session is already active, apply live toggles immediately.
        if self.sessions.active_client_count() > 0 {
            let allow_os = self.sessions.hardware_capture_enabled();
            if audio_or_input_changed {
                self.privacy.sync_live_session_audio_and_input(allow_os);
            }
            if let Some(blackout_on) = blackout_changed {
                let (_, capture_change) = self.privacy.apply_remote_privacy_update(
                    crate::privacy::RemotePrivacyParams {
                        blackout: Some(blackout_on),
                        ..Default::default()
                    },
                    self.sessions.active_display_mode(),
                    allow_os,
                );
                if let Some((use_virt, out_name)) = capture_change {
                    self.sessions.update_capture_target(use_virt, out_name);
                }
            }
        }
    }

    /// A previous Windows worker may still own a port during a session change.
    /// Never block management IPC while waiting for the old sockets to close.
    pub async fn boot_streaming_listeners(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let runtime = tokio::runtime::Handle::current();
        self.sessions.set_video_restart_hook(Arc::new(move |previous| {
            let Some(engine) = weak.upgrade() else { return };
            let Some(generation) = engine.retire_stalled_listeners(previous) else { return };
            runtime.spawn(async move {
                // Give the old accept loops time to release their sockets.
                tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                engine.start_with_retry(generation).await;
            });
        }));
        if self.config.auto_start_streaming {
            self.start_with_retry(self.listener_generation.load(Ordering::Acquire)).await;
        }
    }

    fn retire_stalled_listeners(&self, previous: &Arc<stream::SessionTelemetry>) -> Option<u64> {
        let mut listeners = self.listeners.lock().unwrap();
        if !self.sessions.idle_after(previous) {
            return None;
        }
        let old = listeners.take()?;
        let generation = self.listener_generation.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let _ = old.shutdown_tx.send(true);
        self.logs.info("engine", "Restarting streaming listeners after confirmed video stall");
        Some(generation)
    }

    async fn start_with_retry(self: &Arc<Self>, generation: u64) {
        let Err(err) = self.start_listeners_for_generation(generation).await else {
            return;
        };
        self.logs.warn("engine", format!("串流监听启动失败，2 秒后重试: {err}"));
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut delay = 2;
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
                let Some(engine) = weak.upgrade() else { break };
                match engine.start_listeners_for_generation(generation).await {
                    Ok(()) => break,
                    Err(err) => {
                        delay = (delay * 2).min(60);
                        engine.logs.warn("engine", format!("串流监听仍不可用，{delay} 秒后重试: {err}"));
                    }
                }
            }
        });
    }

    /// Starts GameStream HTTP (`47989`), HTTPS (`47984`), and RTSP (`48010`) listeners.
    pub async fn start_streaming_listeners(&self) -> Result<(), String> {
        self.start_listeners_for_generation(self.listener_generation.load(Ordering::Acquire)).await
    }

    async fn start_listeners_for_generation(&self, generation: u64) -> Result<(), String> {
        {
            let guard = self.listeners.lock().expect("listeners mutex poisoned");
            if guard.is_some() || self.listener_generation.load(Ordering::Acquire) != generation {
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
            privacy: self.privacy.clone(),
            sessions: self.sessions.clone(),
            clipboard: self.clipboard.clone(),
            downloads: self.downloads.clone(),
            logs: self.logs.clone(),
            pair_wait_timeout_secs: self.config.pair_wait_timeout_secs,
            auto_pair_same_tailnet: self.auto_pair_same_tailnet.clone(),
            tailscale_verifier: default_tailscale_verifier(),
        };

        // A manual stop or a concurrent start may have won while bind was pending.
        let mut guard = self.listeners.lock().expect("listeners mutex poisoned");
        if guard.is_some() || self.listener_generation.load(Ordering::Acquire) != generation {
            return Ok(());
        }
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
        // Spawn zero-config LAN UDP discovery responder alongside production listeners
        // (skipped when tests bind ephemeral port 0 so parallel test engines never collide on 47988).
        if self.config.https_port != 0 {
            let lan_id = crate::lan_discovery::LanResponderIdentity {
                hostname: self.hostname.clone(),
                unique_id: self.identity.unique_id.clone(),
                cert_fingerprint: self.identity.fingerprint_sha256.clone(),
                https_port: bound_https,
                mac: crate::lan_discovery::detect_primary_mac(),
            };
            let lan_stop_rx = stop_rx.clone();
            let lan_logs = self.logs.clone();
            tokio::spawn(async move {
                match crate::lan_discovery::spawn_lan_discovery_responder(
                    crate::lan_discovery::LAN_DISCOVERY_PORT,
                    lan_id,
                    lan_stop_rx,
                )
                .await
                {
                    Ok((port, _handle)) => {
                        lan_logs.info("engine", format!("LAN UDP discovery responder active on UDP {port}"));
                    }
                    Err(e) => {
                        lan_logs.warn("engine", format!("LAN UDP discovery responder skipped: {e}"));
                    }
                }
            });
        }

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

        *guard = Some(StreamingListenersHandle {
            shutdown_tx: stop_tx,
            bound_http_port: bound_http,
            bound_https_port: bound_https,
            bound_rtsp_port: bound_rtsp,
        });
        Ok(())
    }

    /// Stops GameStream listeners + active sessions and restores physical displays, host audio,
    /// and local input guard in strict teardown order (never locking on `ServiceStopping`).
    pub fn stop_streaming_listeners(&self) {
        let mut guard = self.listeners.lock().expect("listeners mutex poisoned");
        self.listener_generation.fetch_add(1, Ordering::Release);
        if let Some(handle) = guard.take() {
            let _ = handle.shutdown_tx.send(true);
        }
        self.sessions
            .stop_session_with_reason(SessionCleanupReason::ServiceStopping);
        self.privacy.teardown_on_session_end(
            SessionCleanupReason::ServiceStopping,
            self.sessions.hardware_capture_enabled(),
        );
        self.logs.info(
            "engine",
            "Streaming host listeners stopped and display/audio/input privacy state restored",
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

        let settings = self.privacy.settings();
        let audio = self.privacy.audio_snapshot();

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
            active_client: self.sessions.active_client_info(),
            privacy_blackout_enabled: settings.privacy_blackout_enabled,
            auto_pair_same_tailnet: self.is_auto_pair_same_tailnet_enabled(),
            strict_privacy_mode: settings.strict_privacy_mode,
            mute_host_audio: settings.mute_host_audio,
            mute_prefer_virtual_sink: settings.mute_prefer_virtual_sink,
            lock_on_disconnect: settings.lock_on_disconnect,
            lock_on_disconnect_delay_secs: settings.lock_on_disconnect_delay_secs,
            block_local_input: settings.block_local_input,
            local_input_blocked_active: self.privacy.is_input_blocked_active(),
            virtual_audio_detected: audio.virtual_audio_detected,
            virtual_audio_name: audio.virtual_audio_name,
            audio_privacy_active_mode: audio.active_mode.as_str().to_string(),
            client_audio_preserved: audio.client_audio_preserved,
            vda: self.vda.state(),
            encoder_caps: self.encoder_caps.clone(),
            paired_clients: self.pairing.list_paired_clients(),
            pending_pair_requests: self.pairing.list_pending_requests(),
            stream_telemetry: self.sessions.stream_telemetry_snapshot(),
        }
    }
}

impl Drop for HostEngine {
    fn drop(&mut self) {
        self.stop_streaming_listeners();
    }
}
