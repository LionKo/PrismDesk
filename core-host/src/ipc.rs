use crate::cert::{PairedClientRecord, PendingPairRequestInfo};
use crate::encoder::HostEncoderCapabilities;
use crate::log_ring::HostLogEntry;
use crate::privacy::PrivacyPolicyPatch;
use crate::vda::VirtualDisplayState;
use crate::HostEngine;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as TokioBufReader};
use tokio::sync::watch;

/// Canonical ACL-protected local Windows Named Pipe path for PrismDeskHostIPC.
pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\PrismDeskHostIPC";

/// Strict SDDL DACL: Protected ACL granting Generic All to LocalSystem (SY),
/// Built-in Administrators (BA), and owning user (OW), plus Generic Read/Write
/// to the local console Interactive User (IU) so non-admin PrismDesk.exe UI can
/// communicate with the LocalSystem service (remote clients are blocked by
/// PIPE_REJECT_REMOTE_CLIENTS).
pub const PIPE_ACL_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)(A;;GRGW;;;IU)";

fn default_true() -> bool {
    true
}

fn default_audio_privacy_mode() -> String {
    "off".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostStreamTelemetry {
    pub capture_fps: f32,
    pub encode_ms: f32,
    pub capture_ms: f32,
    pub bitrate_kbps: u32,
    pub encoder_name: String,
    pub is_hardware: bool,
    pub color_range_full: bool,
    pub frames_encoded: u64,
    pub frames_dropped: u64,
    pub idr_requests: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveClientInfo {
    pub client_ip: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub cert_fingerprint: String,
    /// Ordered list of upstream PrismDesk host `unique_id` values along the remote-control chain
    /// that initiated this incoming session (used to prevent reverse & multi-hop loops).
    #[serde(default)]
    pub origin_hosts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutgoingSessionInfo {
    pub target_ip: String,
    #[serde(default)]
    pub target_name: String,
    #[serde(default)]
    pub target_unique_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostStatusSnapshot {
    pub service_running: bool,
    pub streaming_host_active: bool,
    pub run_mode: String,
    pub pipe_name: String,
    pub http_port: u16,
    pub https_port: u16,
    pub rtsp_port: u16,
    pub hostname: String,
    pub host_unique_id: String,
    pub host_cert_fingerprint: String,
    pub active_client_count: u32,
    #[serde(default)]
    pub active_client: Option<ActiveClientInfo>,
    pub privacy_blackout_enabled: bool,
    #[serde(default = "default_true")]
    pub auto_pair_same_tailnet: bool,
    #[serde(default)]
    pub strict_privacy_mode: bool,
    #[serde(default)]
    pub mute_host_audio: bool,
    #[serde(default = "default_true")]
    pub mute_prefer_virtual_sink: bool,
    #[serde(default)]
    pub lock_on_disconnect: bool,
    #[serde(default)]
    pub lock_on_disconnect_delay_secs: u32,
    #[serde(default)]
    pub block_local_input: bool,
    #[serde(default)]
    pub local_input_blocked_active: bool,
    #[serde(default)]
    pub virtual_audio_detected: bool,
    #[serde(default)]
    pub virtual_audio_name: Option<String>,
    #[serde(default = "default_audio_privacy_mode")]
    pub audio_privacy_active_mode: String,
    #[serde(default = "default_true")]
    pub client_audio_preserved: bool,
    pub vda: VirtualDisplayState,
    pub encoder_caps: HostEncoderCapabilities,
    pub paired_clients: Vec<PairedClientRecord>,
    pub pending_pair_requests: Vec<PendingPairRequestInfo>,
    #[serde(default)]
    pub stream_telemetry: Option<HostStreamTelemetry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "PascalCase")]
pub enum IpcRequest {
    GetHostStatus,
    StageSignedUpdate {
        proof: String,
        installer_hex: String,
    },
    StartStreamingHost,
    StopStreamingHost,
    ApprovePendingPair {
        request_id: String,
        pin: String,
    },
    RejectPendingPair {
        request_id: String,
    },
    GetPendingPairRequests,
    RevokePairedClient {
        client_id: String,
    },
    ListPairedClients,
    SetPrivacyBlackout {
        enabled: bool,
        ensure_only_display: Option<bool>,
        headless_mode: Option<bool>,
    },
    UpdatePrivacyPolicy {
        #[serde(default)]
        privacy_blackout_enabled: Option<bool>,
        #[serde(default)]
        ensure_only_display: Option<bool>,
        #[serde(default)]
        headless_mode: Option<bool>,
        #[serde(default)]
        strict_privacy_mode: Option<bool>,
        #[serde(default)]
        mute_host_audio: Option<bool>,
        #[serde(default)]
        mute_prefer_virtual_sink: Option<bool>,
        #[serde(default)]
        lock_on_disconnect: Option<bool>,
        #[serde(default)]
        lock_on_disconnect_delay_secs: Option<u32>,
        #[serde(default)]
        block_local_input: Option<bool>,
    },
    SetAutoPairSameTailnet {
        enabled: bool,
    },
    SetEmbeddedTunMode {
        enabled: bool,
        #[serde(default)]
        control_url: Option<String>,
        #[serde(default)]
        seed_state_dir: Option<String>,
        #[serde(default)]
        user_state_dir: Option<String>,
    },
    ShutdownEmbeddedTun,
    GetRecentLogs {
        limit: usize,
    },
    EnsureVirtualDisplay {
        width: u32,
        height: u32,
        refresh_hz: u32,
        exclusive: bool,
    },
    RestorePhysicalDisplays,
    /// Reports the local PrismDesk client's active outgoing remote-control sessions so the
    /// host service can reject reverse-loop `/launch` or `/resume` requests before blacking out displays.
    SetOutgoingSessions {
        owner_pid: u32,
        sessions: Vec<OutgoingSessionInfo>,
    },
    SubscribeEvents,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum IpcResponseData {
    HostStatus(HostStatusSnapshot),
    Bool(bool),
    PairedClients(Vec<PairedClientRecord>),
    PendingPairs(Vec<PendingPairRequestInfo>),
    Logs(Vec<HostLogEntry>),
    VirtualDisplay(VirtualDisplayState),
    Event(IpcEvent),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum IpcEvent {
    PairingPrompt(PendingPairRequestInfo),
    LogEntry(HostLogEntry),
    HostStatusChanged(HostStatusSnapshot),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcEnvelopeRequest {
    pub id: u64,
    #[serde(flatten)]
    pub request: IpcRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcEnvelopeResponse {
    pub id: u64,
    pub ok: bool,
    pub data: Option<IpcResponseData>,
    pub error: Option<String>,
}

impl IpcEnvelopeResponse {
    pub fn ok(id: u64, data: IpcResponseData) -> Self {
        Self {
            id,
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    pub fn err(id: u64, message: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            data: None,
            error: Some(message.into()),
        }
    }
}

/// Runs the ACL-protected Windows Named Pipe NDJSON JSON-RPC server.
#[cfg(windows)]
pub async fn serve_named_pipe(
    pipe_name: String,
    engine: Arc<HostEngine>,
    mut shutdown: watch::Receiver<bool>,
) -> std::io::Result<()> {
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

    let create_instance = |first: bool| -> std::io::Result<NamedPipeServer> {
        let mut opts = ServerOptions::new();
        opts.first_pipe_instance(first)
            .reject_remote_clients(true)
            .in_buffer_size(64 * 1024)
            .out_buffer_size(64 * 1024);

        let sd = win_acl::OwnedSecurityDescriptor::from_sddl(PIPE_ACL_SDDL)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e))?;
        let mut sa = sd.as_security_attributes();
        // SAFETY: `sa` points to a valid Win32 SECURITY_ATTRIBUTES whose descriptor stays alive
        // throughout `create_with_security_attributes_raw`.
        unsafe {
            opts.create_with_security_attributes_raw(
                &pipe_name,
                (&mut sa as *mut windows::Win32::Security::SECURITY_ATTRIBUTES)
                    as *mut std::ffi::c_void,
            )
        }
    };

    let mut server = create_instance(true)?;
    engine.logs.info(
        "ipc",
        format!("Named Pipe IPC listening on {pipe_name} (ACL={PIPE_ACL_SDDL}, reject_remote_clients=true)"),
    );

    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
            conn = server.connect() => {
                conn?;
                let connected = server;
                server = create_instance(false)?;
                let eng = engine.clone();
                let sub_shutdown = shutdown.clone();
                tokio::spawn(async move {
                    handle_pipe_client(connected, eng, sub_shutdown).await;
                });
            }
        }
    }

    Ok(())
}

#[cfg(windows)]
async fn handle_pipe_client(
    pipe: tokio::net::windows::named_pipe::NamedPipeServer,
    engine: Arc<HostEngine>,
    mut shutdown: watch::Receiver<bool>,
) {
    let (read_half, mut write_half) = tokio::io::split(pipe);
    let mut reader = TokioBufReader::new(read_half);
    let mut line = String::new();

    loop {
        line.clear();
        let read_res = tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() { break; }
                continue;
            }
            r = reader.read_line(&mut line) => r,
        };
        let Ok(n) = read_res else {
            break;
        };
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let parsed: Result<IpcEnvelopeRequest, _> = serde_json::from_str(trimmed);
        let env = match parsed {
            Ok(e) => e,
            Err(e) => {
                let resp = IpcEnvelopeResponse::err(0, format!("invalid IPC JSON: {e}"));
                let _ = write_ndjson(&mut write_half, &resp).await;
                continue;
            }
        };

        if matches!(env.request, IpcRequest::SubscribeEvents) {
            let ack = IpcEnvelopeResponse::ok(
                env.id,
                IpcResponseData::HostStatus(engine.status_snapshot()),
            );
            if write_ndjson(&mut write_half, &ack).await.is_err() {
                break;
            }
            let mut pair_rx = engine.pairing.subscribe_prompts();
            let mut log_rx = engine.logs.subscribe();
            let mut pair_open = true;
            let mut log_open = true;
            loop {
                tokio::select! {
                    _ = shutdown.changed() => {
                        if *shutdown.borrow() { break; }
                    }
                    res = pair_rx.recv(), if pair_open => {
                        match res {
                            Ok(prompt) => {
                                let msg = IpcEnvelopeResponse::ok(
                                    0,
                                    IpcResponseData::Event(IpcEvent::PairingPrompt(prompt)),
                                );
                                if write_ndjson(&mut write_half, &msg).await.is_err() {
                                    break;
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                continue;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                pair_open = false;
                                if !log_open {
                                    break;
                                }
                            }
                        }
                    }
                    res = log_rx.recv(), if log_open => {
                        match res {
                            Ok(entry) => {
                                let msg = IpcEnvelopeResponse::ok(
                                    0,
                                    IpcResponseData::Event(IpcEvent::LogEntry(entry)),
                                );
                                if write_ndjson(&mut write_half, &msg).await.is_err() {
                                    break;
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                continue;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                log_open = false;
                                if !pair_open {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            break;
        }

        let response = dispatch_ipc_request(env, &engine).await;
        if write_ndjson(&mut write_half, &response).await.is_err() {
            break;
        }
    }
}

async fn write_ndjson<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    resp: &IpcEnvelopeResponse,
) -> std::io::Result<()> {
    let mut payload = serde_json::to_string(resp)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    payload.push('\n');
    writer.write_all(payload.as_bytes()).await?;
    writer.flush().await
}

pub async fn dispatch_ipc_request(
    env: IpcEnvelopeRequest,
    engine: &Arc<HostEngine>,
) -> IpcEnvelopeResponse {
    let id = env.id;
    match env.request {
        #[cfg(windows)]
        IpcRequest::StageSignedUpdate { proof, installer_hex }
            if engine.config.run_mode == "windows_service_worker" => {
            static STAGING: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let result = tokio::task::spawn_blocking(move || {
                let _guard = STAGING.try_lock().map_err(|_| "update already in progress")?;
                crate::signed_update::stage(&proof, &installer_hex)
            }).await.unwrap_or_else(|_| Err("update verification failed".into()));
            match result {
                Ok(target) => {
                    engine.sessions.telemetry().announce_update(target);
                    IpcEnvelopeResponse::ok(id, IpcResponseData::Bool(true))
                }
                Err(e) => IpcEnvelopeResponse::err(id, e),
            }
        }
        IpcRequest::StageSignedUpdate { .. } => IpcEnvelopeResponse::err(id, "updates require the installed service"),
        IpcRequest::GetHostStatus => {
            IpcEnvelopeResponse::ok(id, IpcResponseData::HostStatus(engine.status_snapshot()))
        }
        IpcRequest::StartStreamingHost => match engine.start_streaming_listeners().await {
            Ok(()) => {
                IpcEnvelopeResponse::ok(id, IpcResponseData::HostStatus(engine.status_snapshot()))
            }
            Err(e) => IpcEnvelopeResponse::err(id, e),
        },
        IpcRequest::StopStreamingHost => {
            engine.stop_streaming_listeners();
            IpcEnvelopeResponse::ok(id, IpcResponseData::HostStatus(engine.status_snapshot()))
        }
        IpcRequest::ApprovePendingPair { request_id, pin } => {
            match engine.pairing.approve_pending_pair(&request_id, &pin) {
                Ok(info) => {
                    engine.logs.info(
                        "ipc",
                        format!(
                            "Approved pair request {} for '{}' (fp={})",
                            info.request_id,
                            info.device_name,
                            &info.client_cert_fingerprint[..16]
                        ),
                    );
                    IpcEnvelopeResponse::ok(id, IpcResponseData::Bool(true))
                }
                Err(e) => IpcEnvelopeResponse::err(id, e.to_string()),
            }
        }
        IpcRequest::RejectPendingPair { request_id } => {
            match engine.pairing.reject_pending_pair(&request_id) {
                Ok(removed) => {
                    engine
                        .logs
                        .info("ipc", format!("Rejected pair request {request_id}"));
                    IpcEnvelopeResponse::ok(id, IpcResponseData::Bool(removed))
                }
                Err(e) => IpcEnvelopeResponse::err(id, e.to_string()),
            }
        }
        IpcRequest::GetPendingPairRequests => IpcEnvelopeResponse::ok(
            id,
            IpcResponseData::PendingPairs(engine.pairing.list_pending_requests()),
        ),
        IpcRequest::RevokePairedClient { client_id } => {
            match engine.pairing.revoke_client(&client_id) {
                Ok(removed) => {
                    engine
                        .logs
                        .info("ipc", format!("Revoked paired client '{client_id}' (removed={removed})"));
                    IpcEnvelopeResponse::ok(id, IpcResponseData::Bool(removed))
                }
                Err(e) => IpcEnvelopeResponse::err(id, e.to_string()),
            }
        }
        IpcRequest::ListPairedClients => IpcEnvelopeResponse::ok(
            id,
            IpcResponseData::PairedClients(engine.pairing.list_paired_clients()),
        ),
        IpcRequest::SetPrivacyBlackout {
            enabled,
            ensure_only_display,
            headless_mode,
        } => {
            engine.set_privacy_blackout(enabled, ensure_only_display, headless_mode);
            IpcEnvelopeResponse::ok(id, IpcResponseData::HostStatus(engine.status_snapshot()))
        }
        IpcRequest::UpdatePrivacyPolicy {
            privacy_blackout_enabled,
            ensure_only_display,
            headless_mode,
            strict_privacy_mode,
            mute_host_audio,
            mute_prefer_virtual_sink,
            lock_on_disconnect,
            lock_on_disconnect_delay_secs,
            block_local_input,
        } => {
            engine.update_privacy_policy(PrivacyPolicyPatch {
                privacy_blackout_enabled,
                ensure_only_display,
                headless_mode,
                strict_privacy_mode,
                mute_host_audio,
                mute_prefer_virtual_sink,
                lock_on_disconnect,
                lock_on_disconnect_delay_secs,
                block_local_input,
            });
            IpcEnvelopeResponse::ok(id, IpcResponseData::HostStatus(engine.status_snapshot()))
        }
        IpcRequest::SetAutoPairSameTailnet { enabled } => {
            engine.set_auto_pair_same_tailnet(enabled);
            IpcEnvelopeResponse::ok(id, IpcResponseData::HostStatus(engine.status_snapshot()))
        }
        IpcRequest::SetEmbeddedTunMode {
            enabled,
            control_url,
            seed_state_dir,
            user_state_dir,
        } => {
            let sup = engine.tun_supervisor.clone();
            let seed = seed_state_dir.map(std::path::PathBuf::from);
            let user = user_state_dir.map(std::path::PathBuf::from);
            match tokio::task::spawn_blocking(move || {
                sup.set_tun_mode(enabled, control_url, seed, user)
            })
            .await
            {
                Ok(Ok(active)) => IpcEnvelopeResponse::ok(id, IpcResponseData::Bool(active)),
                Ok(Err(err)) => IpcEnvelopeResponse::err(id, err),
                Err(e) => {
                    IpcEnvelopeResponse::err(id, format!("SetEmbeddedTunMode task error: {e}"))
                }
            }
        }
        IpcRequest::ShutdownEmbeddedTun => {
            let sup = engine.tun_supervisor.clone();
            match tokio::task::spawn_blocking(move || sup.shutdown()).await {
                Ok(()) => IpcEnvelopeResponse::ok(id, IpcResponseData::Bool(true)),
                Err(e) => {
                    IpcEnvelopeResponse::err(id, format!("ShutdownEmbeddedTun task error: {e}"))
                }
            }
        }
        IpcRequest::GetRecentLogs { limit } => {
            IpcEnvelopeResponse::ok(id, IpcResponseData::Logs(engine.logs.recent(limit)))
        }
        IpcRequest::EnsureVirtualDisplay {
            width,
            height,
            refresh_hz,
            exclusive,
        } => match engine
            .vda
            .ensure_virtual_display(width, height, refresh_hz, exclusive)
        {
            Ok(st) => IpcEnvelopeResponse::ok(id, IpcResponseData::VirtualDisplay(st)),
            Err(e) => IpcEnvelopeResponse::err(id, e.to_string()),
        },
        IpcRequest::RestorePhysicalDisplays => match engine.vda.restore_physical_displays() {
            Ok(st) => IpcEnvelopeResponse::ok(id, IpcResponseData::VirtualDisplay(st)),
            Err(e) => IpcEnvelopeResponse::err(id, e.to_string()),
        },
        IpcRequest::SetOutgoingSessions {
            owner_pid,
            sessions,
        } => {
            engine.sessions.set_outgoing_sessions(owner_pid, sessions);
            IpcEnvelopeResponse::ok(id, IpcResponseData::Bool(true))
        }
        IpcRequest::SubscribeEvents => {
            IpcEnvelopeResponse::err(id, "SubscribeEvents must be handled at stream level")
        }
    }
}

/// Async Named Pipe client for talking to `PrismDeskService`.
#[cfg(windows)]
pub async fn send_ipc_request_async(
    pipe_name: &str,
    request: IpcRequest,
) -> Result<IpcEnvelopeResponse, String> {
    use tokio::net::windows::named_pipe::ClientOptions;

    let mut attempts = 0u32;
    let client = loop {
        match ClientOptions::new().open(pipe_name) {
            Ok(c) => break c,
            Err(e) if e.raw_os_error() == Some(231) && attempts < 10 => {
                // ERROR_PIPE_BUSY: wait briefly for next pipe instance
                attempts += 1;
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            Err(e) => {
                return Err(format!("Failed to connect to Named Pipe {pipe_name}: {e}"));
            }
        }
    };

    let (read_half, mut write_half) = tokio::io::split(client);
    let env = IpcEnvelopeRequest { id: 1, request };
    let mut line = serde_json::to_string(&env).map_err(|e| e.to_string())?;
    line.push('\n');
    write_half
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("Named Pipe write error: {e}"))?;
    write_half
        .flush()
        .await
        .map_err(|e| format!("Named Pipe flush error: {e}"))?;

    let mut reader = TokioBufReader::new(read_half);
    let mut resp_line = String::new();
    reader
        .read_line(&mut resp_line)
        .await
        .map_err(|e| format!("Named Pipe read error: {e}"))?;
    serde_json::from_str::<IpcEnvelopeResponse>(resp_line.trim())
        .map_err(|e| format!("Invalid IPC response JSON: {e}"))
}

/// Synchronous Named Pipe client (ideal for Tauri sync commands, tray callbacks, and CLI tools).
pub fn send_ipc_request_sync(
    pipe_name: &str,
    request: IpcRequest,
) -> Result<IpcEnvelopeResponse, String> {
    let mut attempts = 0u32;
    let mut file = loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(pipe_name)
        {
            Ok(f) => break f,
            Err(e) if e.raw_os_error() == Some(231) && attempts < 10 => {
                // ERROR_PIPE_BUSY: wait briefly for next pipe instance
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => {
                return Err(format!("Named Pipe {pipe_name} unavailable: {e}"));
            }
        }
    };

    let env = IpcEnvelopeRequest { id: 1, request };
    let mut line = serde_json::to_string(&env).map_err(|e| e.to_string())?;
    line.push('\n');
    file.write_all(line.as_bytes())
        .map_err(|e| format!("Named Pipe write error: {e}"))?;
    file.flush()
        .map_err(|e| format!("Named Pipe flush error: {e}"))?;

    let mut reader = BufReader::new(file);
    let mut resp_line = String::new();
    reader
        .read_line(&mut resp_line)
        .map_err(|e| format!("Named Pipe read error: {e}"))?;
    serde_json::from_str::<IpcEnvelopeResponse>(resp_line.trim())
        .map_err(|e| format!("Invalid IPC response JSON: {e}"))
}

#[cfg(windows)]
mod win_acl {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

    pub struct OwnedSecurityDescriptor {
        sd: PSECURITY_DESCRIPTOR,
    }

    impl OwnedSecurityDescriptor {
        pub fn from_sddl(sddl: &str) -> Result<Self, String> {
            let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
            let mut sd = PSECURITY_DESCRIPTOR::default();
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    PCWSTR(wide.as_ptr()),
                    SDDL_REVISION_1,
                    &mut sd,
                    None,
                )
                .map_err(|e| format!("SDDL security descriptor creation failed: {e}"))?;
            }
            Ok(Self { sd })
        }

        pub fn as_security_attributes(&self) -> SECURITY_ATTRIBUTES {
            SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.sd.0,
                bInheritHandle: false.into(),
            }
        }
    }

    impl Drop for OwnedSecurityDescriptor {
        fn drop(&mut self) {
            if !self.sd.0.is_null() {
                unsafe {
                    let _ = LocalFree(Some(HLOCAL(self.sd.0)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HostConfig;
    use uuid::Uuid;

    #[tokio::test]
    async fn named_pipe_acl_ipc_roundtrip_and_pairing_approval() {
        let tmp = std::env::temp_dir().join(format!("prismdesk-ipc-test-{}", Uuid::new_v4()));
        let pipe_name = format!(r"\\.\pipe\PrismDeskHostIPC-Test-{}", Uuid::new_v4().simple());
        let cfg = HostConfig {
            pipe_name: pipe_name.clone(),
            data_dir: tmp.clone(),
            http_port: 0,
            https_port: 0,
            rtsp_port: 0,
            video_port: 0,
            control_port: 0,
            audio_port: 0,
            run_mode: "user_test".into(),
            auto_start_streaming: false,
            pair_wait_timeout_secs: 5,
        };

        let engine = Arc::new(HostEngine::new(cfg).unwrap());
        let (stop_tx, stop_rx) = watch::channel(false);
        let pipe_task = tokio::spawn(serve_named_pipe(pipe_name.clone(), engine.clone(), stop_rx));

        // Wait briefly for server instance creation
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;

        // 1. GetHostStatus roundtrip over ACL-protected Named Pipe
        let resp = send_ipc_request_async(&pipe_name, IpcRequest::GetHostStatus)
            .await
            .unwrap();
        assert!(resp.ok);
        match resp.data.unwrap() {
            IpcResponseData::HostStatus(st) => {
                assert!(st.service_running);
                assert_eq!(st.pipe_name, pipe_name);
                assert_eq!(st.run_mode, "user_test");
                assert!(st.auto_pair_same_tailnet);
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // 2. SetAutoPairSameTailnet roundtrip + persistence
        let resp = send_ipc_request_async(
            &pipe_name,
            IpcRequest::SetAutoPairSameTailnet { enabled: false },
        )
        .await
        .unwrap();
        assert!(resp.ok);
        match resp.data.unwrap() {
            IpcResponseData::HostStatus(st) => {
                assert!(!st.auto_pair_same_tailnet);
            }
            other => panic!("unexpected response: {other:?}"),
        }
        assert!(!engine.is_auto_pair_same_tailnet_enabled());

        // 3. SetPrivacyBlackout roundtrip + backwards-compatible persistence
        let resp = send_ipc_request_async(
            &pipe_name,
            IpcRequest::SetPrivacyBlackout {
                enabled: true,
                ensure_only_display: Some(true),
                headless_mode: Some(true),
            },
        )
        .await
        .unwrap();
        assert!(resp.ok);
        match resp.data.unwrap() {
            IpcResponseData::HostStatus(st) => {
                assert!(st.privacy_blackout_enabled);
                assert!(st.vda.ensure_only_display);
                assert!(st.vda.headless_mode);
                assert!(!st.auto_pair_same_tailnet); // preserved from step 2
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // 3b. UpdatePrivacyPolicy partial update + clamping + persistence
        let resp = send_ipc_request_async(
            &pipe_name,
            IpcRequest::UpdatePrivacyPolicy {
                privacy_blackout_enabled: None,
                ensure_only_display: None,
                headless_mode: Some(false),
                strict_privacy_mode: Some(true),
                mute_host_audio: Some(true),
                mute_prefer_virtual_sink: Some(false),
                lock_on_disconnect: Some(true),
                lock_on_disconnect_delay_secs: Some(120),
                block_local_input: Some(true),
            },
        )
        .await
        .unwrap();
        assert!(resp.ok);
        match resp.data.unwrap() {
            IpcResponseData::HostStatus(st) => {
                assert!(st.privacy_blackout_enabled); // unchanged by None
                assert!(st.vda.ensure_only_display);
                assert!(!st.vda.headless_mode);
                assert!(st.strict_privacy_mode);
                assert!(st.mute_host_audio);
                assert!(!st.mute_prefer_virtual_sink);
                assert!(st.lock_on_disconnect);
                assert_eq!(st.lock_on_disconnect_delay_secs, 60); // clamped 0..=60
                assert!(st.block_local_input);
                assert!(!st.local_input_blocked_active); // idle: never locks local user while no client connected
                assert_eq!(st.audio_privacy_active_mode, "off");
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // Verify persisted settings reload cleanly on a fresh HostEngine instance
        let reloaded_settings = crate::cert::load_host_settings(&tmp);
        assert!(reloaded_settings.privacy_blackout_enabled);
        assert!(!reloaded_settings.headless_mode);
        assert!(reloaded_settings.strict_privacy_mode);
        assert!(reloaded_settings.mute_host_audio);
        assert!(!reloaded_settings.mute_prefer_virtual_sink);
        assert!(reloaded_settings.lock_on_disconnect);
        assert_eq!(reloaded_settings.lock_on_disconnect_delay_secs, 60);
        assert!(reloaded_settings.block_local_input);
        assert!(!reloaded_settings.auto_pair_same_tailnet);

        // 3. GetRecentLogs roundtrip
        let resp = send_ipc_request_async(&pipe_name, IpcRequest::GetRecentLogs { limit: 20 })
            .await
            .unwrap();
        assert!(resp.ok);
        match resp.data.unwrap() {
            IpcResponseData::Logs(logs) => {
                assert!(!logs.is_empty());
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // 4. Synchronous client roundtrip check (used by Tauri sync bridges)
        let pipe_sync = pipe_name.clone();
        let sync_resp = tokio::task::spawn_blocking(move || {
            send_ipc_request_sync(&pipe_sync, IpcRequest::ListPairedClients)
        })
        .await
        .unwrap()
        .unwrap();
        assert!(sync_resp.ok);

        let _ = stop_tx.send(true);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), pipe_task).await;
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn set_embedded_tun_mode_serde_is_backward_compatible_with_optional_user_state_dir() {
        let legacy_json = r#"{"id":7,"method":"SetEmbeddedTunMode","params":{"enabled":false,"control_url":null,"seed_state_dir":null}}"#;
        let parsed: IpcEnvelopeRequest = serde_json::from_str(legacy_json).unwrap();
        match parsed.request {
            IpcRequest::SetEmbeddedTunMode {
                enabled,
                control_url,
                seed_state_dir,
                user_state_dir,
            } => {
                assert!(!enabled);
                assert_eq!(control_url, None);
                assert_eq!(seed_state_dir, None);
                assert_eq!(user_state_dir, None);
            }
            other => panic!("unexpected variant: {other:?}"),
        }

        let new_json = r#"{"id":8,"method":"SetEmbeddedTunMode","params":{"enabled":false,"user_state_dir":"C:\\Users\\Demo\\AppData\\Local\\PrismDesk\\tsnet-state"}}"#;
        let parsed2: IpcEnvelopeRequest = serde_json::from_str(new_json).unwrap();
        match parsed2.request {
            IpcRequest::SetEmbeddedTunMode {
                enabled,
                user_state_dir,
                ..
            } => {
                assert!(!enabled);
                assert_eq!(
                    user_state_dir.as_deref(),
                    Some(r"C:\Users\Demo\AppData\Local\PrismDesk\tsnet-state")
                );
            }
            other => panic!("unexpected variant: {other:?}"),
        }

        let shutdown_json = r#"{"id":9,"method":"ShutdownEmbeddedTun"}"#;
        let parsed3: IpcEnvelopeRequest = serde_json::from_str(shutdown_json).unwrap();
        assert!(matches!(parsed3.request, IpcRequest::ShutdownEmbeddedTun));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn subscribe_events_recovers_from_broadcast_lag_without_stalling() {
        use tokio::net::windows::named_pipe::ClientOptions;

        let tmp = std::env::temp_dir().join(format!("prismdesk-ipc-lag-{}", Uuid::new_v4()));
        let pipe_name = format!(r"\\.\pipe\PrismDeskHostIPC-Lag-{}", Uuid::new_v4().simple());
        let cfg = HostConfig {
            pipe_name: pipe_name.clone(),
            data_dir: tmp.clone(),
            http_port: 0,
            https_port: 0,
            rtsp_port: 0,
            video_port: 0,
            control_port: 0,
            audio_port: 0,
            run_mode: "user_test".into(),
            auto_start_streaming: false,
            pair_wait_timeout_secs: 5,
        };

        let engine = Arc::new(HostEngine::new(cfg).unwrap());
        let (stop_tx, stop_rx) = watch::channel(false);
        let pipe_task = tokio::spawn(serve_named_pipe(pipe_name.clone(), engine.clone(), stop_rx));
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;

        let client = ClientOptions::new().open(&pipe_name).unwrap();
        let (read_half, mut write_half) = tokio::io::split(client);
        let mut reader = TokioBufReader::new(read_half);

        let sub_req = serde_json::to_string(&IpcEnvelopeRequest {
            id: 1,
            request: IpcRequest::SubscribeEvents,
        })
        .unwrap();
        write_half
            .write_all(format!("{sub_req}\n").as_bytes())
            .await
            .unwrap();
        write_half.flush().await.unwrap();

        // Read initial HostStatus ack
        let mut ack_line = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            reader.read_line(&mut ack_line),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(ack_line.contains("\"ok\":true"));

        // Burst > 256 logs (exceeding HostLogRing's 256-slot broadcast buffer) to force RecvError::Lagged
        for i in 0..400 {
            engine.logs.info("burst", format!("burst-entry-{i}"));
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        // Emit a post-lag sentinel log and verify SubscribeEvents keeps delivering without freezing!
        engine.logs.info("sentinel", "post-lag-recovered-sentinel");

        let mut saw_sentinel = false;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            let mut line = String::new();
            match tokio::time::timeout(
                std::time::Duration::from_millis(500),
                reader.read_line(&mut line),
            )
            .await
            {
                Ok(Ok(n)) if n > 0 => {
                    if line.contains("post-lag-recovered-sentinel") {
                        saw_sentinel = true;
                        break;
                    }
                }
                _ => break,
            }
        }
        assert!(
            saw_sentinel,
            "SubscribeEvents must survive broadcast RecvError::Lagged and deliver subsequent logs"
        );

        let _ = stop_tx.send(true);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), pipe_task).await;
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
