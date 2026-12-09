//! End-to-end mock-backed integration tests for the UU-style Remote Privacy Suite
//! (Phase 1 + Phase 2) in `prismdesk-host`.
//!
//! SAFETY: Every test uses deterministic mock backends for displays, audio endpoints,
//! low-level input hooks, and power actions — NEVER mutating the developer's live displays,
//! audio mute, input hooks, or locking the workstation.

use prismdesk_client::certs::ClientIdentity;
use prismdesk_client::gamestream::{
    query_remote_privacy, set_remote_privacy, RemotePrivacyUpdate,
};
use prismdesk_host::audio_privacy::{AudioEndpointInfo, AudioPrivacyBackend, AudioPrivacyManager};
use prismdesk_host::cert::load_host_settings;
use prismdesk_host::input_guard::{EscapeCallback, InputGuardBackend, LocalInputGuard};
use prismdesk_host::nvhttp::{
    build_tls_acceptor, dispatch_gamestream_request, serve_http, serve_https, NvHttpState,
};
use prismdesk_host::power::{PowerAction, PowerExecutionOutcome, PowerExecutor};
use prismdesk_host::privacy::PrivacyPolicyPatch;
use prismdesk_host::stream::SessionCleanupReason;
use prismdesk_host::vda::{
    DisplayPathSummary, DisplayTopologyBackend, DisplayTopologySnapshot, VdaDetectionReport,
    VdaError, VirtualDisplayManager,
};
use prismdesk_host::{HostConfig, HostEngine};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use uuid::Uuid;

struct MockDisplay {
    sudovda_present: AtomicBool,
    fail_apply: AtomicBool,
    primary_width: u32,
    primary_height: u32,
    applied_modes: Mutex<Vec<(u32, u32, u32, bool)>>,
    events: Arc<Mutex<Vec<String>>>,
}

impl MockDisplay {
    fn new(sudovda_present: bool, primary_w: u32, primary_h: u32, events: Arc<Mutex<Vec<String>>>) -> Self {
        Self {
            sudovda_present: AtomicBool::new(sudovda_present),
            fail_apply: AtomicBool::new(false),
            primary_width: primary_w,
            primary_height: primary_h,
            applied_modes: Mutex::new(Vec::new()),
            events,
        }
    }
}

impl DisplayTopologyBackend for MockDisplay {
    fn detect_sudovda(&self) -> VdaDetectionReport {
        let ok = self.sudovda_present.load(Ordering::SeqCst);
        VdaDetectionReport {
            sudovda_detected: ok,
            sudovda_device_path: ok.then(|| r"\\?\root#sudovda#mock".to_string()),
            active_displays: vec![DisplayPathSummary {
                adapter_name: "Mock GPU".into(),
                output_name: r"\\.\DISPLAY1".into(),
                width: self.primary_width,
                height: self.primary_height,
                refresh_hz: 60,
                is_virtual: false,
                active: true,
            }],
            notes: "mock".into(),
        }
    }

    fn snapshot_topology(&self) -> Result<DisplayTopologySnapshot, VdaError> {
        Ok(DisplayTopologySnapshot {
            captured_at: "2026-12-08T00:00:00Z".into(),
            displays: self.detect_sudovda().active_displays,
            raw_path_count: 1,
        })
    }

    fn apply_virtual_only(
        &self,
        width: u32,
        height: u32,
        refresh_hz: u32,
        exclusive: bool,
    ) -> Result<(), VdaError> {
        if self.fail_apply.load(Ordering::SeqCst) {
            return Err(VdaError::TopologyError("simulated VDA failure".into()));
        }
        self.applied_modes
            .lock()
            .unwrap()
            .push((width, height, refresh_hz, exclusive));
        self.events
            .lock()
            .unwrap()
            .push(format!("vda_apply(exclusive={exclusive})"));
        Ok(())
    }

    fn restore_topology(&self, _snapshot: &DisplayTopologySnapshot) -> Result<(), VdaError> {
        self.events.lock().unwrap().push("vda_restore".to_string());
        Ok(())
    }

    fn fallback_extend_all(&self) -> Result<(), VdaError> {
        self.events
            .lock()
            .unwrap()
            .push("vda_fallback_extend".to_string());
        Ok(())
    }

    fn active_virtual_output_name(&self) -> Option<String> {
        Some(r"\\.\DISPLAY99".to_string())
    }
}

struct MockAudio {
    endpoints: Mutex<Vec<AudioEndpointInfo>>,
    default_id: Mutex<Option<String>>,
    muted: Mutex<bool>,
    events: Arc<Mutex<Vec<String>>>,
}

impl MockAudio {
    fn new_with_virtual_sink(events: Arc<Mutex<Vec<String>>>) -> Self {
        Self {
            endpoints: Mutex::new(vec![
                AudioEndpointInfo {
                    id: "{speakers}".into(),
                    friendly_name: "Speakers (Realtek)".into(),
                    is_virtual: false,
                },
                AudioEndpointInfo {
                    id: "{vbcable}".into(),
                    friendly_name: "CABLE Input (VB-Audio Virtual Cable)".into(),
                    is_virtual: true,
                },
            ]),
            default_id: Mutex::new(Some("{speakers}".into())),
            muted: Mutex::new(false),
            events,
        }
    }
}

impl AudioPrivacyBackend for MockAudio {
    fn list_render_endpoints(&self) -> Result<Vec<AudioEndpointInfo>, String> {
        Ok(self.endpoints.lock().unwrap().clone())
    }

    fn get_default_render_endpoint_id(&self) -> Result<Option<String>, String> {
        Ok(self.default_id.lock().unwrap().clone())
    }

    fn set_default_render_endpoint(&self, device_id: &str) -> Result<(), String> {
        *self.default_id.lock().unwrap() = Some(device_id.to_string());
        self.events
            .lock()
            .unwrap()
            .push(format!("audio_switch({device_id})"));
        Ok(())
    }

    fn get_default_render_mute(&self) -> Result<bool, String> {
        Ok(*self.muted.lock().unwrap())
    }

    fn set_default_render_mute(&self, muted: bool) -> Result<(), String> {
        *self.muted.lock().unwrap() = muted;
        self.events
            .lock()
            .unwrap()
            .push(format!("audio_mute({muted})"));
        Ok(())
    }
}

struct MockInputGuard {
    active: AtomicBool,
    escape_cb: Mutex<Option<EscapeCallback>>,
    events: Arc<Mutex<Vec<String>>>,
}

impl MockInputGuard {
    fn new(events: Arc<Mutex<Vec<String>>>) -> Self {
        Self {
            active: AtomicBool::new(false),
            escape_cb: Mutex::new(None),
            events,
        }
    }

    fn simulate_emergency_escape(&self) {
        self.active.store(false, Ordering::SeqCst);
        let cb = self.escape_cb.lock().unwrap().take();
        if let Some(f) = cb {
            f();
        }
    }
}

impl InputGuardBackend for MockInputGuard {
    fn activate(&self, on_escape: EscapeCallback) -> Result<(), String> {
        self.active.store(true, Ordering::SeqCst);
        *self.escape_cb.lock().unwrap() = Some(on_escape);
        self.events
            .lock()
            .unwrap()
            .push("input_activate".to_string());
        Ok(())
    }

    fn deactivate(&self) -> Result<(), String> {
        if self.active.swap(false, Ordering::SeqCst) {
            self.events
                .lock()
                .unwrap()
                .push("input_deactivate".to_string());
        }
        *self.escape_cb.lock().unwrap() = None;
        Ok(())
    }

    fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }
}

fn make_mock_engine(
    tmp: &std::path::Path,
    sudovda_present: bool,
    primary_w: u32,
    primary_h: u32,
) -> (
    Arc<HostEngine>,
    Arc<MockDisplay>,
    Arc<MockAudio>,
    Arc<MockInputGuard>,
    Arc<Mutex<Vec<(PowerAction, u32)>>>,
    Arc<Mutex<Vec<String>>>,
) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let disp = Arc::new(MockDisplay::new(
        sudovda_present,
        primary_w,
        primary_h,
        events.clone(),
    ));
    let audio_backend = Arc::new(MockAudio::new_with_virtual_sink(events.clone()));
    let input_backend = Arc::new(MockInputGuard::new(events.clone()));

    let locks: Arc<Mutex<Vec<(PowerAction, u32)>>> = Arc::new(Mutex::new(Vec::new()));
    let locks_clone = locks.clone();
    let events_power = events.clone();
    let power_exec: PowerExecutor = Arc::new(move |action, delay| {
        locks_clone.lock().unwrap().push((action, delay));
        events_power
            .lock()
            .unwrap()
            .push(format!("power_{}", action.as_str()));
        PowerExecutionOutcome {
            accepted: true,
            delay_secs: delay,
            message: format!("mock {}", action.as_str()),
        }
    });

    let vda = Arc::new(VirtualDisplayManager::new(disp.clone()));
    let audio_mgr = Arc::new(AudioPrivacyManager::new(audio_backend.clone()));
    let input_guard = Arc::new(LocalInputGuard::new(input_backend.clone()));

    let cfg = HostConfig {
        pipe_name: format!(r"\\.\pipe\PrismDeskPrivacyTest-{}", Uuid::new_v4().simple()),
        data_dir: tmp.to_path_buf(),
        http_port: 0,
        https_port: 0,
        rtsp_port: 0,
        video_port: 0,
        control_port: 0,
        audio_port: 0,
        run_mode: "privacy_test".into(),
        auto_start_streaming: false,
        pair_wait_timeout_secs: 5,
    };

    let engine = Arc::new(
        HostEngine::new_with_mock_privacy(cfg, vda, audio_mgr, input_guard, power_exec).unwrap(),
    );
    engine.sessions.configure_test_hooks(false, false, None);
    (engine, disp, audio_backend, input_backend, locks, events)
}

fn make_nv_state_from_engine(engine: &HostEngine, http_port: u16, https_port: u16) -> NvHttpState {
    NvHttpState {
        hostname: engine.hostname.clone(),
        http_port,
        https_port,
        rtsp_port: 48010,
        video_port: 0,
        control_port: 0,
        audio_port: 0,
        identity: engine.identity.clone(),
        pairing: engine.pairing.clone(),
        encoder_caps: engine.encoder_caps.clone(),
        vda: engine.vda.clone(),
        privacy: engine.privacy.clone(),
        sessions: engine.sessions.clone(),
        clipboard: engine.clipboard.clone(),
        downloads: engine.downloads.clone(),
        logs: engine.logs.clone(),
        pair_wait_timeout_secs: 5,
        auto_pair_same_tailnet: Arc::new(AtomicBool::new(false)),
        tailscale_verifier: prismdesk_host::nvhttp::default_tailscale_verifier(),
    }
}

#[tokio::test]
async fn launch_respects_privacy_blackout_flag_and_strict_privacy_mode_403() {
    let tmp = std::env::temp_dir().join(format!("prismdesk-privacy-launch-{}", Uuid::new_v4()));
    let (engine, disp, _audio, _input, _locks, _events) =
        make_mock_engine(&tmp, true, 2560, 1440);

    let client = ClientIdentity::generate_in(&tmp.join("client")).unwrap();
    engine
        .pairing
        .auto_pair_client_cert(
            &client.unique_id,
            "ClientA",
            &client.cert_pem,
            &client.fingerprint_sha256,
            "127.0.0.1",
        )
        .unwrap();

    let nv_state = make_nv_state_from_engine(&engine, 47989, 47984);
    let peer: SocketAddr = "127.0.0.1:50000".parse().unwrap();
    let local_ip = "127.0.0.1".parse().unwrap();

    // 1a. Default Smart Exclusive Virtual Display policy (ensure_only_display=true & headless_mode=true):
    //     launching Desktop (appid=1) activates ONE sole exclusive virtual display matching client mode!
    let mut q = HashMap::new();
    q.insert("appid".into(), "1".into());
    q.insert("mode".into(), "2560x1440x60".into());
    let (code, body) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200, "body={body}");
    assert_eq!(
        disp.applied_modes.lock().unwrap().last().copied(),
        Some((2560, 1440, 60, true))
    );
    assert!(engine.vda.state().exclusive_active);

    // 1b. Opting out of ensure_only_display -> appid=1 with physical display present does NOT silently
    //     append a second virtual display, whereas explicit appid=2 attaches non-exclusively (exclusive=false).
    engine.vda.restore_physical_displays().unwrap();
    disp.applied_modes.lock().unwrap().clear();
    engine.update_privacy_policy(PrivacyPolicyPatch {
        privacy_blackout_enabled: Some(false),
        ensure_only_display: Some(false),
        headless_mode: Some(true),
        strict_privacy_mode: Some(false),
        ..Default::default()
    });
    let (code, body) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200, "body={body}");
    assert!(
        disp.applied_modes.lock().unwrap().is_empty(),
        "must not silently spawn extra virtual display when ensure_only_display=false and physical display exists"
    );

    q.insert("appid".into(), "2".into());
    let (code, body) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200, "body={body}");
    assert_eq!(
        disp.applied_modes.lock().unwrap().last().copied(),
        Some((2560, 1440, 60, false))
    );
    assert!(!engine.vda.state().exclusive_active);

    // 2. Enable privacy_blackout_enabled + ensure_only_display -> exclusive blackout MUST engage!
    engine.update_privacy_policy(PrivacyPolicyPatch {
        privacy_blackout_enabled: Some(true),
        ensure_only_display: Some(true),
        headless_mode: Some(true),
        strict_privacy_mode: Some(false),
        ..Default::default()
    });
    q.insert("appid".into(), "1".into());
    let (code, body) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200, "body={body}");
    assert_eq!(
        disp.applied_modes.lock().unwrap().last().copied(),
        Some((2560, 1440, 60, true))
    );
    assert!(engine.vda.state().exclusive_active);

    // 3. Strict privacy mode + SudoVDA unavailable -> MUST return HTTP 403 XML error!
    engine.update_privacy_policy(PrivacyPolicyPatch {
        privacy_blackout_enabled: Some(true),
        strict_privacy_mode: Some(true),
        ..Default::default()
    });
    disp.sudovda_present.store(false, Ordering::SeqCst);
    let (code, body) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 403, "expected 403 when SudoVDA unavailable, got: {body}");
    assert!(body.contains(r#"status_code="403""#));
    assert_eq!(engine.sessions.active_client_count(), 0);

    // 4. Strict privacy mode + SudoVDA apply failure -> MUST return HTTP 403 XML error!
    disp.sudovda_present.store(true, Ordering::SeqCst);
    disp.fail_apply.store(true, Ordering::SeqCst);
    let (code, body) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 403, "expected 403 when VDA apply fails, got: {body}");
    assert!(body.contains(r#"status_code="403""#));
    assert_eq!(engine.sessions.active_client_count(), 0);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn mtls_privacy_endpoint_live_controls_and_emergency_escape() {
    let tmp = std::env::temp_dir().join(format!("prismdesk-privacy-mtls-{}", Uuid::new_v4()));
    let (engine, disp, audio, input, _locks, _events) =
        make_mock_engine(&tmp, true, 1920, 1080);

    let paired_client = ClientIdentity::generate_in(&tmp.join("paired")).unwrap();
    let unpaired_client = ClientIdentity::generate_in(&tmp.join("unpaired")).unwrap();
    engine
        .pairing
        .auto_pair_client_cert(
            &paired_client.unique_id,
            "PairedClient",
            &paired_client.cert_pem,
            &paired_client.fingerprint_sha256,
            "127.0.0.1",
        )
        .unwrap();

    let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let https_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let https_addr = https_listener.local_addr().unwrap();

    let nv_state = make_nv_state_from_engine(&engine, http_addr.port(), https_addr.port());
    let acceptor = build_tls_acceptor(&engine.identity).unwrap();
    let (tx, rx) = watch::channel(false);
    let http_srv = tokio::spawn(serve_http(http_listener, nv_state.clone(), rx.clone()));
    let https_srv = tokio::spawn(serve_https(https_listener, acceptor, nv_state.clone(), rx));

    // 1. Plain HTTP /privacy MUST be rejected with 403
    let mut raw = TcpStream::connect(http_addr).await.unwrap();
    raw.write_all(b"GET /privacy?all=1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .await
        .unwrap();
    let mut http_resp = String::new();
    raw.read_to_string(&mut http_resp).await.unwrap();
    assert!(http_resp.contains("403 Forbidden"), "got: {http_resp}");

    // 2. Unpaired mTLS client MUST be rejected with 403
    let host_pem = engine.identity.cert_pem.clone();
    let https_port = https_addr.port();
    let err = tokio::task::spawn_blocking(move || {
        query_remote_privacy("127.0.0.1", https_port, &unpaired_client, Some(&host_pem))
    })
    .await
    .unwrap()
    .expect_err("unpaired client must be rejected");
    assert!(err.to_string().contains("403"), "unexpected err: {err}");

    // 3. Paired mTLS client queries & toggles full privacy suite via real `prismdesk-client` API!
    let host_pem = engine.identity.cert_pem.clone();
    let client_for_ops = paired_client.clone();
    let (st_initial, st_all_on, st_blackout_off, st_lock_on, st_all_off) =
        tokio::task::spawn_blocking(move || {
            let s0 = query_remote_privacy("127.0.0.1", https_port, &client_for_ops, Some(&host_pem))
                .unwrap();

            let s1 = set_remote_privacy(
                "127.0.0.1",
                https_port,
                &client_for_ops,
                Some(&host_pem),
                &RemotePrivacyUpdate {
                    all: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();

            let s2 = set_remote_privacy(
                "127.0.0.1",
                https_port,
                &client_for_ops,
                Some(&host_pem),
                &RemotePrivacyUpdate {
                    blackout: Some(false),
                    ..Default::default()
                },
            )
            .unwrap();

            let s3 = set_remote_privacy(
                "127.0.0.1",
                https_port,
                &client_for_ops,
                Some(&host_pem),
                &RemotePrivacyUpdate {
                    lock_on_disconnect: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();

            let s4 = set_remote_privacy(
                "127.0.0.1",
                https_port,
                &client_for_ops,
                Some(&host_pem),
                &RemotePrivacyUpdate {
                    all: Some(false),
                    ..Default::default()
                },
            )
            .unwrap();

            (s0, s1, s2, s3, s4)
        })
        .await
        .unwrap();

    // Verify initial status
    assert!(!st_initial.privacy_active);
    assert!(!st_initial.blackout_active);
    assert!(st_initial.blackout_ready);
    assert!(!st_initial.mute_active);
    assert_eq!(st_initial.mute_mode, "off");
    assert!(st_initial.client_audio_preserved);
    assert!(!st_initial.input_blocked);
    assert!(!st_initial.lock_on_disconnect);

    // Verify all=1 engaged blackout + virtual_sink audio (client preserved!) + input guard
    assert!(st_all_on.privacy_active);
    assert!(st_all_on.blackout_active);
    assert!(st_all_on.mute_active);
    assert_eq!(st_all_on.mute_mode, "virtual_sink");
    assert!(st_all_on.client_audio_preserved);
    assert!(st_all_on.input_blocked);

    // Verify live blackout=0 turned off display blackout while mute & input guard stayed active
    assert!(st_blackout_off.privacy_active);
    assert!(!st_blackout_off.blackout_active);
    assert!(st_blackout_off.mute_active);
    assert!(st_blackout_off.input_blocked);

    // Verify lock_on_disconnect=1 persisted
    assert!(st_lock_on.lock_on_disconnect);
    assert!(load_host_settings(&tmp).lock_on_disconnect);

    // Verify all=0 disengaged blackout, mute, and input guard while preserving lock_on_disconnect
    assert!(!st_all_off.privacy_active);
    assert!(!st_all_off.blackout_active);
    assert!(!st_all_off.mute_active);
    assert_eq!(st_all_off.mute_mode, "off");
    assert!(!st_all_off.input_blocked);
    assert!(st_all_off.lock_on_disconnect);
    assert_eq!(
        audio.default_id.lock().unwrap().as_deref(),
        Some("{speakers}")
    );

    // 4. Re-engage all=1 and simulate physical Ctrl+Alt+Esc emergency escape!
    let host_pem = engine.identity.cert_pem.clone();
    let s_re = tokio::task::spawn_blocking(move || {
        set_remote_privacy(
            "127.0.0.1",
            https_port,
            &paired_client,
            Some(&host_pem),
            &RemotePrivacyUpdate {
                all: Some(true),
                ..Default::default()
            },
        )
        .unwrap()
    })
    .await
    .unwrap();
    assert!(s_re.blackout_active && s_re.mute_active && s_re.input_blocked);
    assert!(!disp.applied_modes.lock().unwrap().is_empty());

    input.simulate_emergency_escape();
    let after_escape = engine.privacy.remote_privacy_status("after escape");
    assert!(!after_escape.privacy_active);
    assert!(!after_escape.blackout_active);
    assert!(!after_escape.mute_active);
    assert!(!after_escape.input_blocked);
    assert_eq!(
        audio.default_id.lock().unwrap().as_deref(),
        Some("{speakers}")
    );
    assert!(engine
        .logs
        .recent(50)
        .iter()
        .any(|e| e.category == "privacy" && e.message.contains("Ctrl+Alt+Esc")));

    let _ = tx.send(true);
    let _ = http_srv.await;
    let _ = https_srv.await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn disconnect_autolock_enforces_strict_teardown_order_reason_filter_and_cancellable_delay() {
    let tmp = std::env::temp_dir().join(format!("prismdesk-privacy-lock-{}", Uuid::new_v4()));
    let (engine, _disp, _audio, _input, locks, events) =
        make_mock_engine(&tmp, true, 1920, 1080);

    let client = ClientIdentity::generate_in(&tmp.join("client")).unwrap();
    engine
        .pairing
        .auto_pair_client_cert(
            &client.unique_id,
            "ClientLock",
            &client.cert_pem,
            &client.fingerprint_sha256,
            "127.0.0.1",
        )
        .unwrap();

    // Enable full privacy suite + immediate disconnect auto-lock
    engine.update_privacy_policy(PrivacyPolicyPatch {
        privacy_blackout_enabled: Some(true),
        ensure_only_display: Some(true),
        headless_mode: Some(true),
        mute_host_audio: Some(true),
        mute_prefer_virtual_sink: Some(true),
        block_local_input: Some(true),
        lock_on_disconnect: Some(true),
        lock_on_disconnect_delay_secs: Some(0),
        ..Default::default()
    });

    let nv_state = make_nv_state_from_engine(&engine, 47989, 47984);
    let peer: SocketAddr = "127.0.0.1:51000".parse().unwrap();
    let local_ip = "127.0.0.1".parse().unwrap();
    let mut q = HashMap::new();
    q.insert("appid".into(), "1".into());
    q.insert("mode".into(), "1920x1080x60".into());

    // 1. Launch session -> blackout, virtual sink audio, and input guard all engage
    let (code, _) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200);
    assert!(engine.vda.state().exclusive_active);
    assert!(engine.privacy.is_input_blocked_active());

    // 2. Replace with a second /launch (ReplacedByNewSession) -> MUST NOT lock!
    let (code, _) = dispatch_gamestream_request(
        "/resume",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200);
    assert!(
        locks.lock().unwrap().is_empty(),
        "ReplacedByNewSession must NEVER trigger auto-lock"
    );

    // 3. Explicit /cancel (Cancelled) -> strict teardown order:
    //    vda_restore -> audio_switch({speakers}) -> input_deactivate -> power_lock!
    events.lock().unwrap().clear();
    let (code, _) = dispatch_gamestream_request(
        "/cancel",
        &HashMap::new(),
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(
        events.lock().unwrap().as_slice(),
        &[
            "vda_restore".to_string(),
            "audio_switch({speakers})".to_string(),
            "input_deactivate".to_string(),
            "power_lock".to_string(),
        ]
    );
    assert_eq!(locks.lock().unwrap().as_slice(), &[(PowerAction::Lock, 0)]);

    // 4. AbandonedBeforeConnect & ServiceStopping MUST NOT lock!
    locks.lock().unwrap().clear();
    let (code, _) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200);
    engine
        .sessions
        .stop_session_with_reason_async(SessionCleanupReason::AbandonedBeforeConnect)
        .await;
    assert!(
        locks.lock().unwrap().is_empty(),
        "AbandonedBeforeConnect must NEVER trigger auto-lock"
    );

    let (code, _) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200);
    engine.stop_streaming_listeners();
    assert!(
        locks.lock().unwrap().is_empty(),
        "ServiceStopping must NEVER trigger auto-lock"
    );

    // 5. ClientDisconnected triggers lock immediately when delay == 0
    let (code, _) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200);
    engine
        .sessions
        .stop_session_with_reason_async(SessionCleanupReason::ClientDisconnected)
        .await;
    assert_eq!(locks.lock().unwrap().len(), 1);

    // 6. Delayed disconnect auto-lock (1s): cancelled if a new session launches before deadline!
    locks.lock().unwrap().clear();
    engine.update_privacy_policy(PrivacyPolicyPatch {
        lock_on_disconnect_delay_secs: Some(1),
        ..Default::default()
    });
    let (code, _) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200);
    let (code, _) = dispatch_gamestream_request(
        "/cancel",
        &HashMap::new(),
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200);
    assert!(locks.lock().unwrap().is_empty(), "must wait for 1s delay");

    // Reconnect after 150ms -> must cancel pending lock timer!
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (code, _) = dispatch_gamestream_request(
        "/resume",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200);
    tokio::time::sleep(Duration::from_millis(1150)).await;
    assert!(
        locks.lock().unwrap().is_empty(),
        "pending delayed lock must be cancelled when new session starts"
    );

    // Now cancel without reconnecting -> delayed lock fires after ~1s!
    let (code, _) = dispatch_gamestream_request(
        "/cancel",
        &HashMap::new(),
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200);
    assert!(locks.lock().unwrap().is_empty());
    tokio::time::sleep(Duration::from_millis(1250)).await;
    assert_eq!(
        locks.lock().unwrap().as_slice(),
        &[(PowerAction::Lock, 0)],
        "delayed disconnect auto-lock must fire after 1s when not cancelled"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn abandoned_launch_without_rtsp_auto_restores_privacy_and_never_locks() {
    let tmp = std::env::temp_dir().join(format!("prismdesk-privacy-abandon-{}", Uuid::new_v4()));
    let (engine, _disp, audio, _input, locks, events) =
        make_mock_engine(&tmp, true, 1920, 1080);

    let client = ClientIdentity::generate_in(&tmp.join("client")).unwrap();
    engine
        .pairing
        .auto_pair_client_cert(
            &client.unique_id,
            "ClientAbandon",
            &client.cert_pem,
            &client.fingerprint_sha256,
            "127.0.0.1",
        )
        .unwrap();

    // Enable full privacy suite + lock_on_disconnect, with short 200ms launch watchdog timeout
    engine.sessions.set_launch_abandonment_timeout(Duration::from_millis(200));
    engine.update_privacy_policy(PrivacyPolicyPatch {
        privacy_blackout_enabled: Some(true),
        ensure_only_display: Some(true),
        headless_mode: Some(true),
        mute_host_audio: Some(true),
        mute_prefer_virtual_sink: Some(true),
        block_local_input: Some(true),
        lock_on_disconnect: Some(true),
        lock_on_disconnect_delay_secs: Some(0),
        ..Default::default()
    });

    let nv_state = make_nv_state_from_engine(&engine, 47989, 47984);
    let peer: SocketAddr = "127.0.0.1:52000".parse().unwrap();
    let local_ip = "127.0.0.1".parse().unwrap();
    let mut q = HashMap::new();
    q.insert("appid".into(), "1".into());
    q.insert("mode".into(), "1920x1080x60".into());

    // 1. Call /launch -> blackout, virtual sink audio, and local input guard all engage.
    //    Client NEVER connects to RTSP!
    let (code, _) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200);
    assert!(engine.vda.state().exclusive_active);
    assert!(engine.privacy.is_input_blocked_active());
    assert_eq!(
        audio.default_id.lock().unwrap().as_deref(),
        Some("{vbcable}")
    );

    // 2. Wait for launch abandonment watchdog to auto-restore everything!
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if !engine.vda.state().exclusive_active && !engine.privacy.is_input_blocked_active() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    assert!(
        !engine.vda.state().exclusive_active,
        "abandoned /launch must auto-restore physical displays"
    );
    assert!(
        !engine.privacy.is_input_blocked_active(),
        "abandoned /launch must auto-deactivate local input guard"
    );
    assert_eq!(
        audio.default_id.lock().unwrap().as_deref(),
        Some("{speakers}"),
        "abandoned /launch must auto-restore host audio endpoint"
    );
    assert_eq!(engine.sessions.active_client_count(), 0);
    assert!(
        locks.lock().unwrap().is_empty(),
        "AbandonedBeforeConnect must NOT lock workstation"
    );
    let evs = events.lock().unwrap().clone();
    assert!(evs.contains(&"vda_restore".to_string()));
    assert!(evs.contains(&"input_deactivate".to_string()));

    // 3. Launch again and immediately bind RTSP SETUP -> launch watchdog MUST be handed off
    //    (must NOT prematurely tear down after 200ms!).
    let (code, _) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200);
    let _ports = engine.sessions.ensure_transport_bound().await.unwrap();
    tokio::time::sleep(Duration::from_millis(320)).await;
    assert!(
        engine.vda.state().exclusive_active,
        "launch watchdog must be cancelled/handed off once RTSP SETUP binds transport"
    );
    assert!(engine.privacy.is_input_blocked_active());

    engine.stop_streaming_listeners();
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn rtsp_teardown_triggers_lock_on_disconnect_and_restores_privacy() {
    let tmp = std::env::temp_dir().join(format!("prismdesk-privacy-rtsp-td-{}", Uuid::new_v4()));
    let (engine, _disp, audio, _input, locks, _events) =
        make_mock_engine(&tmp, true, 1920, 1080);

    let client = ClientIdentity::generate_in(&tmp.join("client")).unwrap();
    engine
        .pairing
        .auto_pair_client_cert(
            &client.unique_id,
            "ClientRtspTd",
            &client.cert_pem,
            &client.fingerprint_sha256,
            "127.0.0.1",
        )
        .unwrap();

    engine.update_privacy_policy(PrivacyPolicyPatch {
        privacy_blackout_enabled: Some(true),
        ensure_only_display: Some(true),
        headless_mode: Some(true),
        mute_host_audio: Some(true),
        mute_prefer_virtual_sink: Some(true),
        block_local_input: Some(true),
        lock_on_disconnect: Some(true),
        lock_on_disconnect_delay_secs: Some(0),
        ..Default::default()
    });

    let rtsp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rtsp_addr = rtsp_listener.local_addr().unwrap();
    let (stop_tx, stop_rx) = watch::channel(false);
    let rtsp_srv = tokio::spawn(prismdesk_host::rtsp::serve_rtsp(
        rtsp_listener,
        0,
        0,
        0,
        engine.sessions.clone(),
        engine.logs.clone(),
        stop_rx,
    ));

    let nv_state = make_nv_state_from_engine(&engine, 47989, 47984);
    let peer: SocketAddr = "127.0.0.1:52100".parse().unwrap();
    let local_ip = "127.0.0.1".parse().unwrap();
    let mut q = HashMap::new();
    q.insert("appid".into(), "1".into());
    q.insert("mode".into(), "1920x1080x60".into());

    let (code, _) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200);
    assert!(engine.vda.state().exclusive_active);
    assert!(engine.privacy.is_input_blocked_active());

    // Send real RTSP TEARDOWN over TCP
    let mut tcp = TcpStream::connect(rtsp_addr).await.unwrap();
    tcp.write_all(b"TEARDOWN / RTSP/1.0\r\nCSeq: 9\r\nSession: PRISMDESK01\r\n\r\n")
        .await
        .unwrap();
    let mut resp = String::new();
    tcp.read_to_string(&mut resp).await.unwrap();
    assert!(resp.contains("RTSP/1.0 200 OK"), "got: {resp}");

    // Verify displays, audio, and input guard are restored AND lock_on_disconnect fired!
    assert!(!engine.vda.state().exclusive_active);
    assert!(!engine.privacy.is_input_blocked_active());
    assert_eq!(
        audio.default_id.lock().unwrap().as_deref(),
        Some("{speakers}")
    );
    assert_eq!(
        locks.lock().unwrap().as_slice(),
        &[(PowerAction::Lock, 0)],
        "RTSP TEARDOWN must use ClientDisconnected so lock_on_disconnect fires"
    );

    let _ = stop_tx.send(true);
    let _ = rtsp_srv.await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn enet_service_error_restores_all_privacy_state_in_privacy_suite() {
    let tmp = std::env::temp_dir().join(format!("prismdesk-privacy-enet-err-{}", Uuid::new_v4()));
    let (engine, _disp, audio, _input, locks, events) =
        make_mock_engine(&tmp, true, 1920, 1080);

    let client = ClientIdentity::generate_in(&tmp.join("client")).unwrap();
    engine
        .pairing
        .auto_pair_client_cert(
            &client.unique_id,
            "ClientEnetErr",
            &client.cert_pem,
            &client.fingerprint_sha256,
            "127.0.0.1",
        )
        .unwrap();

    engine.update_privacy_policy(PrivacyPolicyPatch {
        privacy_blackout_enabled: Some(true),
        ensure_only_display: Some(true),
        headless_mode: Some(true),
        mute_host_audio: Some(true),
        mute_prefer_virtual_sink: Some(true),
        block_local_input: Some(true),
        lock_on_disconnect: Some(true),
        lock_on_disconnect_delay_secs: Some(0),
        ..Default::default()
    });

    let nv_state = make_nv_state_from_engine(&engine, 47989, 47984);
    let peer: SocketAddr = "127.0.0.1:52200".parse().unwrap();
    let local_ip = "127.0.0.1".parse().unwrap();
    let mut q = HashMap::new();
    q.insert("appid".into(), "1".into());
    q.insert("mode".into(), "1920x1080x60".into());

    let (code, _) = dispatch_gamestream_request(
        "/launch",
        &q,
        peer,
        local_ip,
        true,
        Some(&client.fingerprint_sha256),
        Some(&client.cert_der),
        &nv_state,
    )
    .await;
    assert_eq!(code, 200);
    let _ports = engine.sessions.ensure_transport_bound().await.unwrap();
    assert!(engine.vda.state().exclusive_active);
    assert!(engine.privacy.is_input_blocked_active());

    events.lock().unwrap().clear();
    engine.sessions.trigger_simulated_enet_error_for_test();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if !engine.vda.state().exclusive_active && !engine.privacy.is_input_blocked_active() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert!(
        !engine.vda.state().exclusive_active,
        "ENet service error must restore physical displays"
    );
    assert!(
        !engine.privacy.is_input_blocked_active(),
        "ENet service error must deactivate local input guard"
    );
    assert_eq!(
        audio.default_id.lock().unwrap().as_deref(),
        Some("{speakers}"),
        "ENet service error must restore host audio"
    );
    // No ENet peer had connected yet -> AbandonedBeforeConnect -> must NOT lock!
    assert!(locks.lock().unwrap().is_empty());
    assert_eq!(
        events.lock().unwrap().as_slice(),
        &[
            "vda_restore".to_string(),
            "audio_switch({speakers})".to_string(),
            "input_deactivate".to_string(),
        ]
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
