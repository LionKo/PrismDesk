use crate::config;
use crate::logger;
use crate::models::{
    ActiveHostClient, AppConfig, AppRole, HostPrivacyPolicyPatch, HostStreamTelemetrySnapshot,
    LogComponent, LogLevel, PairedHost, PendingPairRequest, UnifiedHostStatus, UnifiedLogEntry,
};
use prismdesk_host::audio_privacy::{
    is_virtual_audio_sink_name, AudioPrivacyBackend, WindowsAudioPrivacyBackend,
};
use prismdesk_host::cert::{PairedClientRecord, PendingPairRequestInfo};
use prismdesk_host::ipc::{
    send_ipc_request_sync, ActiveClientInfo, HostStatusSnapshot, HostStreamTelemetry, IpcRequest,
    IpcResponseData, OutgoingSessionInfo, DEFAULT_PIPE_NAME,
};
use prismdesk_host::log_ring::{HostLogEntry, HostLogLevel};
use prismdesk_host::vda::{DisplayTopologyBackend, WindowsDisplayBackend};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const SERVICE_PROBE_TTL: Duration = Duration::from_secs(45);

#[derive(Debug, Clone)]
struct CachedServiceProbes {
    service_installed: bool,
    legacy_conflict: Option<String>,
}

struct TtlCache<T> {
    ttl: Duration,
    slot: Mutex<Option<(Instant, T)>>,
}

impl<T: Clone> TtlCache<T> {
    fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            slot: Mutex::new(None),
        }
    }

    fn get_or_refresh<F>(&self, now: Instant, probe: F) -> T
    where
        F: FnOnce() -> T,
    {
        {
            let guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((fetched_at, ref val)) = *guard {
                if now.saturating_duration_since(fetched_at) < self.ttl {
                    return val.clone();
                }
            }
        }
        let fresh = probe();
        let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some((now, fresh.clone()));
        fresh
    }

    fn invalidate(&self) {
        let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }
}

static SERVICE_PROBE_CACHE: OnceLock<TtlCache<CachedServiceProbes>> = OnceLock::new();
static MANAGED_USER_SERVICE: OnceLock<Mutex<Option<Child>>> = OnceLock::new();

fn service_probe_cache() -> &'static TtlCache<CachedServiceProbes> {
    SERVICE_PROBE_CACHE.get_or_init(|| TtlCache::new(SERVICE_PROBE_TTL))
}

fn get_cached_service_probes() -> CachedServiceProbes {
    service_probe_cache().get_or_refresh(Instant::now(), || CachedServiceProbes {
        service_installed: is_windows_service_installed("PrismDeskService"),
        legacy_conflict: detect_legacy_service_conflict(),
    })
}

fn invalidate_service_probe_cache() {
    service_probe_cache().invalidate();
}

fn managed_child_slot() -> &'static Mutex<Option<Child>> {
    MANAGED_USER_SERVICE.get_or_init(|| Mutex::new(None))
}

fn pipe_name() -> String {
    std::env::var("PRISMDESK_HOST_PIPE").unwrap_or_else(|_| DEFAULT_PIPE_NAME.to_string())
}

fn map_host_log_level(lvl: HostLogLevel) -> LogLevel {
    match lvl {
        HostLogLevel::Debug => LogLevel::Debug,
        HostLogLevel::Info => LogLevel::Info,
        HostLogLevel::Warn => LogLevel::Warn,
        HostLogLevel::Error => LogLevel::Error,
    }
}

fn map_host_log_component(category: &str) -> LogComponent {
    match category.to_ascii_lowercase().as_str() {
        "vda" => LogComponent::Vda,
        "nvhttp" | "rtsp" | "stream" => LogComponent::Network,
        _ => LogComponent::Host,
    }
}

pub fn map_host_log_entry(entry: HostLogEntry) -> UnifiedLogEntry {
    UnifiedLogEntry {
        id: 0,
        timestamp: entry.timestamp,
        level: map_host_log_level(entry.level),
        component: map_host_log_component(&entry.category),
        source: format!("prismdesk-service::{}", entry.category),
        message: entry.message,
    }
}

pub fn map_pending_pair(info: PendingPairRequestInfo) -> PendingPairRequest {
    PendingPairRequest {
        request_id: info.request_id,
        client_name: info.device_name,
        client_ip: info.remote_ip,
        client_cert_fingerprint: info.client_cert_fingerprint,
        pin_hint: None,
        requested_at: info.created_at,
        expires_at: Some(info.expires_at),
    }
}

pub fn map_paired_client(rec: PairedClientRecord) -> PairedHost {
    PairedHost {
        host_ip: rec.last_seen_ip.unwrap_or_else(|| rec.client_id.clone()),
        host_name: rec.device_name,
        cert_fingerprint: rec.cert_fingerprint_sha256,
        paired_at: rec.paired_at,
        role: AppRole::Client,
        app_names: vec![
            "Desktop".to_string(),
            "PrismDesk Virtual Display".to_string(),
        ],
    }
}

/// Read-only check whether Windows SCM has `PrismDeskService` registered.
fn is_windows_service_installed(service_name: &str) -> bool {
    let mut cmd = Command::new("sc.exe");
    cmd.args(["query", service_name])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.status().map(|s| s.success()).unwrap_or(false)
}

/// Read-only check whether a legacy standalone ApolloService or SunshineService is running.
/// Strictly read-only: NEVER modifies or stops any existing service.
fn detect_legacy_service_conflict() -> Option<String> {
    for svc in ["ApolloService", "SunshineService"] {
        let mut cmd = Command::new("sc.exe");
        cmd.args(["query", svc])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                if text.contains("RUNNING") {
                    return Some(format!(
                        "检测到旧版独立服务 {svc} 正在运行（可能占用 47984/47989 端口）；本机测试可切换监听端口或在迁移后停用旧服务。"
                    ));
                }
            }
        }
    }
    None
}

fn find_service_executable() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("prismdesk-service.exe");
            if sibling.exists() {
                return Some(sibling);
            }
            let alt = dir.join("PrismDeskService.exe");
            if alt.exists() {
                return Some(alt);
            }
        }
    }
    let program_files = PathBuf::from(r"C:\Program Files\PrismDesk\PrismDeskService.exe");
    if program_files.exists() {
        return Some(program_files);
    }
    None
}

fn map_host_stream_telemetry(t: HostStreamTelemetry) -> HostStreamTelemetrySnapshot {
    HostStreamTelemetrySnapshot {
        capture_fps: t.capture_fps,
        encode_ms: t.encode_ms,
        capture_ms: t.capture_ms,
        bitrate_kbps: t.bitrate_kbps,
        encoder_name: t.encoder_name,
        is_hardware: t.is_hardware,
        color_range_full: t.color_range_full,
        frames_encoded: t.frames_encoded,
        frames_dropped: t.frames_dropped,
        idr_requests: t.idr_requests,
    }
}

fn map_active_host_client(c: ActiveClientInfo) -> ActiveHostClient {
    ActiveHostClient {
        client_ip: c.client_ip,
        device_name: c.device_name,
        cert_fingerprint: c.cert_fingerprint,
        origin_hosts: c.origin_hosts,
    }
}

pub fn map_snapshot_to_unified_status(
    snap: HostStatusSnapshot,
    service_installed: bool,
    legacy_conflict: Option<String>,
) -> UnifiedHostStatus {
    let vda_status = if snap.vda.sudovda_ok {
        if snap.vda.exclusive_active {
            "SudoVDA 已就绪（独占隐私虚拟屏激活中）".to_string()
        } else {
            "SudoVDA 已就绪".to_string()
        }
    } else {
        "未检测到 SudoVDA 虚拟屏适配器".to_string()
    };

    UnifiedHostStatus {
        service_installed,
        service_running: snap.service_running && snap.streaming_host_active,
        ipc_connected: true,
        pipe_name: snap.pipe_name,
        run_mode: snap.run_mode,
        vda_status,
        vda_ok: snap.vda.sudovda_ok,
        ensure_only_display: snap.vda.ensure_only_display,
        headless_mode: snap.vda.headless_mode,
        privacy_blackout_enabled: snap.privacy_blackout_enabled,
        privacy_mode_ready: snap.vda.privacy_mode_ready,
        strict_privacy_mode: snap.strict_privacy_mode,
        mute_host_audio: snap.mute_host_audio,
        mute_prefer_virtual_sink: snap.mute_prefer_virtual_sink,
        lock_on_disconnect: snap.lock_on_disconnect,
        lock_on_disconnect_delay_secs: snap.lock_on_disconnect_delay_secs,
        block_local_input: snap.block_local_input,
        local_input_blocked_active: snap.local_input_blocked_active,
        virtual_audio_detected: snap.virtual_audio_detected,
        virtual_audio_name: snap.virtual_audio_name,
        audio_privacy_active_mode: snap.audio_privacy_active_mode,
        client_audio_preserved: snap.client_audio_preserved,
        auto_pair_same_tailnet: snap.auto_pair_same_tailnet,
        active_client_count: snap.active_client_count,
        active_client: snap.active_client.map(map_active_host_client),
        paired_clients: snap
            .paired_clients
            .into_iter()
            .map(map_paired_client)
            .collect(),
        pending_pair_requests: snap
            .pending_pair_requests
            .into_iter()
            .map(map_pending_pair)
            .collect(),
        listen_port: snap.http_port,
        legacy_conflict,
        last_error: None,
        stream_telemetry: snap.stream_telemetry.map(map_host_stream_telemetry),
    }
}

/// Strictly read-only probe of active Windows render endpoints so the UI can show
/// virtual audio sink readiness even while `PrismDeskService` is stopped.
fn probe_virtual_audio_readonly() -> (bool, Option<String>) {
    match WindowsAudioPrivacyBackend.list_render_endpoints() {
        Ok(endpoints) => {
            if let Some(ep) = endpoints
                .into_iter()
                .find(|ep| ep.is_virtual || is_virtual_audio_sink_name(&ep.friendly_name))
            {
                (true, Some(ep.friendly_name))
            } else {
                (false, None)
            }
        }
        Err(_) => (false, None),
    }
}

fn build_offline_status_with_probes(
    cfg: &AppConfig,
    service_installed: bool,
    vda_ok: bool,
    virtual_audio_detected: bool,
    virtual_audio_name: Option<String>,
    legacy_conflict: Option<String>,
    last_error: Option<String>,
) -> UnifiedHostStatus {
    let privacy_ready = vda_ok && cfg.host_ensure_only_display && cfg.host_headless_mode;
    UnifiedHostStatus {
        service_installed,
        service_running: false,
        ipc_connected: false,
        pipe_name: pipe_name(),
        run_mode: "stopped".to_string(),
        vda_status: if vda_ok {
            "SudoVDA 已就绪（宿主服务未运行）".to_string()
        } else {
            "未检测到 SudoVDA 虚拟屏适配器".to_string()
        },
        vda_ok,
        ensure_only_display: cfg.host_ensure_only_display,
        headless_mode: cfg.host_headless_mode,
        privacy_blackout_enabled: cfg.host_privacy_blackout,
        privacy_mode_ready: privacy_ready,
        strict_privacy_mode: cfg.host_strict_privacy_mode,
        mute_host_audio: cfg.host_mute_audio,
        mute_prefer_virtual_sink: cfg.host_mute_prefer_virtual_sink,
        lock_on_disconnect: cfg.host_lock_on_disconnect,
        lock_on_disconnect_delay_secs: cfg.host_lock_on_disconnect_delay_secs.min(60),
        block_local_input: cfg.host_block_local_input,
        local_input_blocked_active: false,
        virtual_audio_detected,
        virtual_audio_name,
        audio_privacy_active_mode: "off".to_string(),
        client_audio_preserved: true,
        auto_pair_same_tailnet: cfg.auto_pair_same_tailnet,
        active_client_count: 0,
        active_client: None,
        paired_clients: Vec::new(),
        pending_pair_requests: Vec::new(),
        listen_port: cfg.host_listen_port,
        legacy_conflict,
        last_error,
        stream_telemetry: None,
    }
}

fn build_offline_status(last_error: Option<String>) -> UnifiedHostStatus {
    let cfg = config::get_config_snapshot();
    let vda_probe = WindowsDisplayBackend.detect_sudovda();
    let (virtual_audio_detected, virtual_audio_name) = probe_virtual_audio_readonly();
    let probes = get_cached_service_probes();
    build_offline_status_with_probes(
        &cfg,
        probes.service_installed,
        vda_probe.sudovda_detected,
        virtual_audio_detected,
        virtual_audio_name,
        probes.legacy_conflict,
        last_error,
    )
}

fn query_status_over_pipe() -> Result<UnifiedHostStatus, String> {
    let resp = send_ipc_request_sync(&pipe_name(), IpcRequest::GetHostStatus)?;
    if !resp.ok {
        return Err(resp.error.unwrap_or_else(|| "IPC returned error".to_string()));
    }
    match resp.data {
        Some(IpcResponseData::HostStatus(snap)) => {
            let probes = get_cached_service_probes();
            Ok(map_snapshot_to_unified_status(
                snap,
                probes.service_installed,
                probes.legacy_conflict,
            ))
        }
        _ => Err("Unexpected IPC payload for GetHostStatus".to_string()),
    }
}

/// Best-effort synchronous read of the raw `HostStatusSnapshot` from local `PrismDeskService`
/// (used by the native client to inspect active incoming controllers and host `unique_id`).
pub fn query_host_status_snapshot_sync() -> Option<HostStatusSnapshot> {
    let resp = send_ipc_request_sync(&pipe_name(), IpcRequest::GetHostStatus).ok()?;
    if !resp.ok {
        return None;
    }
    match resp.data {
        Some(IpcResponseData::HostStatus(snap)) => Some(snap),
        _ => None,
    }
}

/// Best-effort notification to local `PrismDeskService` listing this client process's currently
/// active outgoing remote-control targets so the host can reject reverse-loop `/launch` requests.
pub fn sync_outgoing_sessions_to_host_sync(sessions: Vec<OutgoingSessionInfo>) {
    let _ = send_ipc_request_sync(
        &pipe_name(),
        IpcRequest::SetOutgoingSessions {
            owner_pid: std::process::id(),
            sessions,
        },
    );
}

pub fn get_unified_host_status_sync() -> Result<UnifiedHostStatus, String> {
    match query_status_over_pipe() {
        Ok(status) => Ok(status),
        Err(err) => Ok(build_offline_status(Some(err))),
    }
}

#[tauri::command]
pub async fn get_unified_host_status() -> Result<UnifiedHostStatus, String> {
    tokio::task::spawn_blocking(get_unified_host_status_sync)
        .await
        .map_err(|e| format!("查询宿主服务状态任务异常: {e}"))?
}

pub fn start_host_service_sync() -> Result<UnifiedHostStatus, String> {
    invalidate_service_probe_cache();
    let pipe = pipe_name();
    // 1. If PrismDeskService is already reachable over Named Pipe, start streaming listeners directly.
    if let Ok(resp) = send_ipc_request_sync(&pipe, IpcRequest::StartStreamingHost) {
        if resp.ok {
            if let Some(IpcResponseData::HostStatus(snap)) = resp.data {
                logger::log_entry(
                    LogLevel::Info,
                    LogComponent::Host,
                    "prismdesk::host_ipc",
                    format!(
                        "已通过 Named Pipe 启动被控宿主监听（端口 {}）",
                        snap.http_port
                    ),
                );
                return Ok(map_snapshot_to_unified_status(
                    snap,
                    is_windows_service_installed("PrismDeskService"),
                    detect_legacy_service_conflict(),
                ));
            }
        }
    }

    // 2. Otherwise start Windows Service if registered, else launch user-mode background process.
    let installed = is_windows_service_installed("PrismDeskService");
    let mut sc_start_err: Option<String> = None;
    if installed {
        let mut cmd = Command::new("sc.exe");
        cmd.args(["start", "PrismDeskService"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        match cmd.output() {
            Ok(out) if !out.status.success() => {
                let stdout_s = String::from_utf8_lossy(&out.stdout);
                let stderr_s = String::from_utf8_lossy(&out.stderr);
                let detail = format!("{} {}", stdout_s.trim(), stderr_s.trim()).trim().to_string();
                let lower = detail.to_ascii_lowercase();
                // 1056 = ERROR_SERVICE_ALREADY_RUNNING (not an error)
                if !lower.contains("1056") && !lower.contains("already running") {
                    let msg = if lower.contains("5") || lower.contains("access is denied") || detail.contains("拒绝访问") {
                        "启动系统服务 PrismDeskService 需要管理员权限（拒绝访问），请以管理员身份运行或通过服务管理器启动".to_string()
                    } else if detail.is_empty() {
                        format!("sc.exe start PrismDeskService 失败（退出码 {:?}）", out.status.code())
                    } else {
                        format!("sc.exe start PrismDeskService 失败：{detail}")
                    };
                    logger::log_entry(LogLevel::Warn, LogComponent::Host, "prismdesk::host_ipc", &msg);
                    sc_start_err = Some(msg);
                }
            }
            Err(e) => {
                let msg = format!("执行 sc.exe start PrismDeskService 失败：{e}");
                logger::log_entry(LogLevel::Warn, LogComponent::Host, "prismdesk::host_ipc", &msg);
                sc_start_err = Some(msg);
            }
            _ => {}
        }
        if let Some(err_msg) = sc_start_err {
            return Err(err_msg);
        }
    } else if let Some(exe) = find_service_executable() {
        let cfg = config::get_config_snapshot();
        let http_port = cfg.host_listen_port;
        let https_port = http_port.saturating_sub(5);
        let rtsp_port = http_port.saturating_add(21);
        let mut cmd = Command::new(&exe);
        cmd.args([
            "--foreground",
            "--pipe-name",
            &pipe,
            "--http-port",
            &http_port.to_string(),
            "--https-port",
            &https_port.to_string(),
            "--rtsp-port",
            &rtsp_port.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("无法启动 PrismDeskService ({}): {}", exe.display(), e))?;
        let mut guard = managed_child_slot().lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(child);
        logger::log_entry(
            LogLevel::Info,
            LogComponent::Host,
            "prismdesk::host_ipc",
            format!("已以用户态后台模式启动 {}", exe.display()),
        );
    } else {
        return Err("未找到 prismdesk-service.exe，请先完成构建或部署".to_string());
    }

    // Wait briefly for the Named Pipe to come online, and activate streaming listeners if idle.
    for _ in 0..25 {
        std::thread::sleep(std::time::Duration::from_millis(120));
        if let Ok(status) = query_status_over_pipe() {
            if !status.service_running {
                if let Ok(resp) = send_ipc_request_sync(&pipe, IpcRequest::StartStreamingHost) {
                    if resp.ok {
                        if let Some(IpcResponseData::HostStatus(snap)) = resp.data {
                            return Ok(map_snapshot_to_unified_status(
                                snap,
                                is_windows_service_installed("PrismDeskService"),
                                detect_legacy_service_conflict(),
                            ));
                        }
                    }
                }
            }
            return Ok(status);
        }
    }

    Ok(build_offline_status(Some(
        "宿主服务进程已拉起，等待 Named Pipe 就绪超时".to_string(),
    )))
}

#[tauri::command]
pub async fn start_host_service() -> Result<UnifiedHostStatus, String> {
    tokio::task::spawn_blocking(start_host_service_sync)
        .await
        .map_err(|e| format!("启动宿主服务任务异常: {e}"))?
}

pub fn stop_host_service_sync() -> Result<UnifiedHostStatus, String> {
    invalidate_service_probe_cache();
    let pipe = pipe_name();
    let stop_resp = send_ipc_request_sync(&pipe, IpcRequest::StopStreamingHost);
    logger::log_entry(
        LogLevel::Info,
        LogComponent::Host,
        "prismdesk::host_ipc",
        "已请求停止本机被控宿主监听并校验物理显示器恢复状态",
    );

    if let Ok(mut guard) = managed_child_slot().lock() {
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    match stop_resp {
        Ok(resp) if resp.ok => {
            if let Some(IpcResponseData::HostStatus(snap)) = resp.data {
                return Ok(map_snapshot_to_unified_status(
                    snap,
                    is_windows_service_installed("PrismDeskService"),
                    detect_legacy_service_conflict(),
                ));
            }
            Ok(build_offline_status(None))
        }
        _ => Ok(build_offline_status(None)),
    }
}

#[tauri::command]
pub async fn stop_host_service() -> Result<UnifiedHostStatus, String> {
    tokio::task::spawn_blocking(stop_host_service_sync)
        .await
        .map_err(|e| format!("停止宿主服务任务异常: {e}"))?
}

pub fn approve_incoming_pair_sync(request_id: String, pin: String) -> Result<bool, String> {
    if pin.len() != 4 || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err("PIN 必须是 4 位数字".to_string());
    }
    let resp = send_ipc_request_sync(
        &pipe_name(),
        IpcRequest::ApprovePendingPair {
            request_id: request_id.clone(),
            pin,
        },
    )?;
    if !resp.ok {
        return Err(resp
            .error
            .unwrap_or_else(|| "配对确认失败".to_string()));
    }
    logger::log_entry(
        LogLevel::Info,
        LogComponent::Host,
        "prismdesk::host_ipc",
        format!("已在应用内批准远端配对请求 {}", request_id),
    );
    Ok(true)
}

#[tauri::command]
pub async fn approve_incoming_pair(request_id: String, pin: String) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || approve_incoming_pair_sync(request_id, pin))
        .await
        .map_err(|e| format!("批准配对任务异常: {e}"))?
}

#[tauri::command]
pub async fn reject_incoming_pair(request_id: String) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || {
        let resp = send_ipc_request_sync(
            &pipe_name(),
            IpcRequest::RejectPendingPair {
                request_id: request_id.clone(),
            },
        )?;
        if !resp.ok {
            return Err(resp
                .error
                .unwrap_or_else(|| "拒绝配对请求失败".to_string()));
        }
        logger::log_entry(
            LogLevel::Warn,
            LogComponent::Host,
            "prismdesk::host_ipc",
            format!("已拒绝远端配对请求 {}", request_id),
        );
        Ok(matches!(resp.data, Some(IpcResponseData::Bool(true))))
    })
    .await
    .map_err(|e| format!("拒绝配对任务异常: {e}"))?
}

#[tauri::command]
pub async fn get_pending_pair_requests() -> Result<Vec<PendingPairRequest>, String> {
    tokio::task::spawn_blocking(|| {
        let Ok(resp) = send_ipc_request_sync(&pipe_name(), IpcRequest::GetPendingPairRequests) else {
            return Ok(Vec::new());
        };
        if !resp.ok {
            return Ok(Vec::new());
        }
        match resp.data {
            Some(IpcResponseData::PendingPairs(list)) => {
                Ok(list.into_iter().map(map_pending_pair).collect())
            }
            _ => Ok(Vec::new()),
        }
    })
    .await
    .map_err(|e| format!("查询待审批配对任务异常: {e}"))?
}

/// Applies a partial `HostPrivacyPolicyPatch` onto `AppConfig`, clamping
/// `lock_on_disconnect_delay_secs` to `0..=60`.
pub fn apply_privacy_policy_patch_to_config(
    cfg: &mut AppConfig,
    policy: &HostPrivacyPolicyPatch,
) {
    if let Some(v) = policy.privacy_blackout_enabled {
        cfg.host_privacy_blackout = v;
    }
    if let Some(v) = policy.ensure_only_display {
        cfg.host_ensure_only_display = v;
    }
    if let Some(v) = policy.headless_mode {
        cfg.host_headless_mode = v;
    }
    if let Some(v) = policy.strict_privacy_mode {
        cfg.host_strict_privacy_mode = v;
    }
    if let Some(v) = policy.mute_host_audio {
        cfg.host_mute_audio = v;
    }
    if let Some(v) = policy.mute_prefer_virtual_sink {
        cfg.host_mute_prefer_virtual_sink = v;
    }
    if let Some(v) = policy.lock_on_disconnect {
        cfg.host_lock_on_disconnect = v;
    }
    if let Some(v) = policy.lock_on_disconnect_delay_secs {
        cfg.host_lock_on_disconnect_delay_secs = v.min(60);
    }
    if let Some(v) = policy.block_local_input {
        cfg.host_block_local_input = v;
    }
}

/// Converts a `HostPrivacyPolicyPatch` into the corresponding Named Pipe `IpcRequest`,
/// clamping `lock_on_disconnect_delay_secs` to `0..=60`.
pub fn build_update_privacy_policy_ipc_request(policy: &HostPrivacyPolicyPatch) -> IpcRequest {
    IpcRequest::UpdatePrivacyPolicy {
        privacy_blackout_enabled: policy.privacy_blackout_enabled,
        ensure_only_display: policy.ensure_only_display,
        headless_mode: policy.headless_mode,
        strict_privacy_mode: policy.strict_privacy_mode,
        mute_host_audio: policy.mute_host_audio,
        mute_prefer_virtual_sink: policy.mute_prefer_virtual_sink,
        lock_on_disconnect: policy.lock_on_disconnect,
        lock_on_disconnect_delay_secs: policy.lock_on_disconnect_delay_secs.map(|d| d.min(60)),
        block_local_input: policy.block_local_input,
    }
}

fn summarize_privacy_policy_patch(policy: &HostPrivacyPolicyPatch) -> String {
    let mut parts = Vec::new();
    if let Some(v) = policy.privacy_blackout_enabled {
        parts.push(format!("blackout={v}"));
    }
    if let Some(v) = policy.ensure_only_display {
        parts.push(format!("only_display={v}"));
    }
    if let Some(v) = policy.headless_mode {
        parts.push(format!("headless={v}"));
    }
    if let Some(v) = policy.strict_privacy_mode {
        parts.push(format!("strict={v}"));
    }
    if let Some(v) = policy.mute_host_audio {
        parts.push(format!("mute={v}"));
    }
    if let Some(v) = policy.mute_prefer_virtual_sink {
        parts.push(format!("prefer_virtual_sink={v}"));
    }
    if let Some(v) = policy.lock_on_disconnect {
        parts.push(format!("lock_on_disconnect={v}"));
    }
    if let Some(v) = policy.lock_on_disconnect_delay_secs {
        parts.push(format!("lock_delay={}s", v.min(60)));
    }
    if let Some(v) = policy.block_local_input {
        parts.push(format!("block_input={v}"));
    }
    if parts.is_empty() {
        "no_changes".to_string()
    } else {
        parts.join(", ")
    }
}

#[tauri::command]
pub async fn update_host_privacy_policy(
    policy: HostPrivacyPolicyPatch,
) -> Result<UnifiedHostStatus, String> {
    tokio::task::spawn_blocking(move || {
        if let Err(err) = config::mutate_config(|cfg| {
            apply_privacy_policy_patch_to_config(cfg, &policy);
        }) {
            logger::log_entry(
                LogLevel::Warn,
                LogComponent::Host,
                "prismdesk::host_ipc",
                format!("写入 prismdesk.json 远程隐私策略失败：{err}"),
            );
        }

        let summary = summarize_privacy_policy_patch(&policy);
        let req = build_update_privacy_policy_ipc_request(&policy);
        match send_ipc_request_sync(&pipe_name(), req) {
            Ok(resp) if resp.ok => {
                logger::log_entry(
                    LogLevel::Info,
                    LogComponent::Host,
                    "prismdesk::host_ipc",
                    format!("已更新宿主远程隐私防窥策略（{summary}）"),
                );
                if let Some(IpcResponseData::HostStatus(snap)) = resp.data {
                    let probes = get_cached_service_probes();
                    return Ok(map_snapshot_to_unified_status(
                        snap,
                        probes.service_installed,
                        probes.legacy_conflict,
                    ));
                }
                Ok(build_offline_status(None))
            }
            Ok(resp) => Err(resp
                .error
                .unwrap_or_else(|| "更新宿主远程隐私策略失败".to_string())),
            Err(_) => {
                logger::log_entry(
                    LogLevel::Info,
                    LogComponent::Host,
                    "prismdesk::host_ipc",
                    format!("已保存远程隐私防窥策略至 prismdesk.json（宿主服务当前离线：{summary}）"),
                );
                Ok(build_offline_status(None))
            }
        }
    })
    .await
    .map_err(|e| format!("更新远程隐私策略任务异常: {e}"))?
}

#[tauri::command]
pub async fn set_host_privacy_mode(enabled: bool) -> Result<UnifiedHostStatus, String> {
    tokio::task::spawn_blocking(move || {
        let _ = config::mutate_config(|cfg| {
            cfg.host_privacy_blackout = enabled;
        });

        let cfg = config::get_config_snapshot();
        match send_ipc_request_sync(
            &pipe_name(),
            IpcRequest::SetPrivacyBlackout {
                enabled,
                ensure_only_display: Some(cfg.host_ensure_only_display),
                headless_mode: Some(cfg.host_headless_mode),
            },
        ) {
            Ok(resp) if resp.ok => {
                if let Some(IpcResponseData::HostStatus(snap)) = resp.data {
                    logger::log_entry(
                        LogLevel::Info,
                        LogComponent::Vda,
                        "prismdesk::host_ipc",
                        format!("已更新宿主隐私黑屏策略：enabled={enabled}"),
                    );
                    let probes = get_cached_service_probes();
                    return Ok(map_snapshot_to_unified_status(
                        snap,
                        probes.service_installed,
                        probes.legacy_conflict,
                    ));
                }
                Ok(build_offline_status(None))
            }
            Ok(resp) => Err(resp.error.unwrap_or_else(|| "更新隐私黑屏策略失败".to_string())),
            Err(_) => Ok(build_offline_status(None)),
        }
    })
    .await
    .map_err(|e| format!("更新隐私黑屏策略任务异常: {e}"))?
}

#[tauri::command]
pub async fn set_host_auto_pair_same_tailnet(enabled: bool) -> Result<UnifiedHostStatus, String> {
    tokio::task::spawn_blocking(move || {
        let _ = config::mutate_config(|cfg| {
            cfg.auto_pair_same_tailnet = enabled;
        });

        match send_ipc_request_sync(
            &pipe_name(),
            IpcRequest::SetAutoPairSameTailnet { enabled },
        ) {
            Ok(resp) if resp.ok => {
                if let Some(IpcResponseData::HostStatus(snap)) = resp.data {
                    logger::log_entry(
                        LogLevel::Info,
                        LogComponent::Host,
                        "prismdesk::host_ipc",
                        format!("已更新同账号 Tailscale 免 PIN 自动配对策略：enabled={enabled}"),
                    );
                    let probes = get_cached_service_probes();
                    return Ok(map_snapshot_to_unified_status(
                        snap,
                        probes.service_installed,
                        probes.legacy_conflict,
                    ));
                }
                Ok(build_offline_status(None))
            }
            Ok(resp) => Err(resp
                .error
                .unwrap_or_else(|| "更新同账号 Tailscale 免 PIN 自动配对策略失败".to_string())),
            Err(_) => Ok(build_offline_status(None)),
        }
    })
    .await
    .map_err(|e| format!("更新自动配对策略任务异常: {e}"))?
}

/// Internal helper called by `native_client::revoke_paired_host` to also revoke a paired
/// remote client on the local `PrismDeskService` over Named Pipe IPC (matching `client_id`,
/// `cert_fingerprint_sha256`, or `last_seen_ip`).
/// Delegates Wintun OS-level TUN supervision (`prismdesk-net.exe --tun`) to the elevated
/// `PrismDeskService` Windows service when running in `windows_service` / `windows_service_worker` mode.
/// Returns `Ok(Some(active))` if `PrismDeskService` handled it, `Ok(None)` if no elevated service is reachable.
pub fn try_delegate_embedded_tun_to_service_sync(
    enabled: bool,
    control_url: Option<String>,
    seed_state_dir: Option<String>,
    user_state_dir: Option<String>,
) -> Result<Option<bool>, String> {
    let status = match send_ipc_request_sync(&pipe_name(), IpcRequest::GetHostStatus) {
        Ok(resp) if resp.ok => match resp.data {
            Some(IpcResponseData::HostStatus(snap)) => snap,
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };

    // Only delegate to PrismDeskService when it is running as a real elevated Windows Service;
    // user_background mode does not hold LocalSystem rights to create Wintun adapters.
    let is_elevated_service = status.run_mode == "windows_service"
        || status.run_mode == "windows_service_worker";
    if !is_elevated_service {
        return Ok(None);
    }

    match send_ipc_request_sync(
        &pipe_name(),
        IpcRequest::SetEmbeddedTunMode {
            enabled,
            control_url,
            seed_state_dir,
            user_state_dir,
        },
    ) {
        Ok(resp) if resp.ok => {
            let active = matches!(resp.data, Some(IpcResponseData::Bool(true)));
            Ok(Some(active))
        }
        Ok(resp) => Err(resp
            .error
            .unwrap_or_else(|| "PrismDeskService 切换 Wintun 模式失败".to_string())),
        Err(err) => Err(format!("通过宿主服务切换 Wintun 模式失败: {err}")),
    }
}

pub fn revoke_host_paired_client_silent(identifier: &str) -> bool {
    let trimmed = identifier.trim();
    if trimmed.is_empty() {
        return false;
    }
    match send_ipc_request_sync(
        &pipe_name(),
        IpcRequest::RevokePairedClient {
            client_id: trimmed.to_string(),
        },
    ) {
        Ok(resp) if resp.ok => {
            let revoked = matches!(resp.data, Some(IpcResponseData::Bool(true)));
            if revoked {
                logger::log_entry(
                    LogLevel::Warn,
                    LogComponent::Host,
                    "prismdesk::host_ipc",
                    format!("已通过 Named Pipe 在宿主服务撤销客户端授权：{}", trimmed),
                );
            }
            revoked
        }
        _ => false,
    }
}

/// Internal silent helper called by `logger.rs` to merge `PrismDeskService` logs into the unified log center.
pub fn fetch_host_recent_logs_silent(limit: usize) -> Result<Vec<UnifiedLogEntry>, String> {
    let resp = send_ipc_request_sync(&pipe_name(), IpcRequest::GetRecentLogs { limit })?;
    if !resp.ok {
        return Err(resp.error.unwrap_or_else(|| "IPC GetRecentLogs failed".to_string()));
    }
    match resp.data {
        Some(IpcResponseData::Logs(entries)) => {
            Ok(entries.into_iter().map(map_host_log_entry).collect())
        }
        _ => Ok(Vec::new()),
    }
}

/// Cleanly stops any user-mode `PrismDeskService` child spawned directly by this UI process
/// so quitting or closing the window never leaves orphaned background processes.
pub fn shutdown_managed_user_service_if_running() {
    let has_child = managed_child_slot()
        .lock()
        .map(|g| g.is_some())
        .unwrap_or(false);
    if !has_child {
        return;
    }
    let _ = send_ipc_request_sync(&pipe_name(), IpcRequest::StopStreamingHost);
    if let Ok(mut guard) = managed_child_slot().lock() {
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Internal helper called by `tray.rs` when user clicks "切换本机被控宿主服务" in the tray menu.
pub fn toggle_host_service_from_tray() -> String {
    match query_status_over_pipe() {
        Ok(st) if st.service_running => match stop_host_service_sync() {
            Ok(_) => "已停止本机被控宿主服务".to_string(),
            Err(e) => format!("停止失败：{e}"),
        },
        _ => match start_host_service_sync() {
            Ok(st) if st.service_running => {
                format!("已启动本机被控宿主服务（端口 {}）", st.listen_port)
            }
            Ok(_) => "宿主服务启动中，请在主界面查看状态".to_string(),
            Err(e) => format!("启动失败：{e}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_host_log_categories_to_unified_components() {
        let vda_log = map_host_log_entry(HostLogEntry {
            seq: 1,
            timestamp: "2026-12-07T00:00:00Z".into(),
            level: HostLogLevel::Warn,
            category: "vda".into(),
            message: "restored display".into(),
        });
        assert_eq!(vda_log.component, LogComponent::Vda);
        assert_eq!(vda_log.level, LogLevel::Warn);

        let net_log = map_host_log_entry(HostLogEntry {
            seq: 2,
            timestamp: "2026-12-07T00:00:01Z".into(),
            level: HostLogLevel::Info,
            category: "rtsp".into(),
            message: "RTSP PLAY".into(),
        });
        assert_eq!(net_log.component, LogComponent::Network);
    }

    #[test]
    fn rejects_invalid_pin_before_ipc() {
        assert!(approve_incoming_pair_sync("req-1".into(), "12ab".into()).is_err());
        assert!(approve_incoming_pair_sync("req-1".into(), "123".into()).is_err());
    }

    #[test]
    fn pending_pair_mapping_leaves_pin_hint_none() {
        let mapped = map_pending_pair(PendingPairRequestInfo {
            request_id: "req-42".into(),
            client_unique_id: "cid-1".into(),
            device_name: "Desktop-A".into(),
            remote_ip: "100.64.0.9".into(),
            client_cert_fingerprint: "abcdef0123456789".into(),
            created_at: "2026-12-07T00:00:00Z".into(),
            expires_at: "2026-12-07T00:02:00Z".into(),
        });
        assert_eq!(mapped.pin_hint, None);
        assert_eq!(mapped.client_ip, "100.64.0.9");
    }

    #[test]
    fn maps_host_status_snapshot_privacy_fields_end_to_end() {
        use prismdesk_host::encoder::HostEncoderCapabilities;
        use prismdesk_host::vda::VirtualDisplayState;

        let snap = HostStatusSnapshot {
            service_running: true,
            streaming_host_active: true,
            run_mode: "service".into(),
            pipe_name: DEFAULT_PIPE_NAME.into(),
            http_port: 47989,
            https_port: 47984,
            rtsp_port: 48010,
            hostname: "Workstation-A".into(),
            host_unique_id: "uid-1".into(),
            host_cert_fingerprint: "fp-1".into(),
            active_client_count: 1,
            active_client: None,
            privacy_blackout_enabled: true,
            auto_pair_same_tailnet: true,
            strict_privacy_mode: true,
            mute_host_audio: true,
            mute_prefer_virtual_sink: true,
            lock_on_disconnect: true,
            lock_on_disconnect_delay_secs: 15,
            block_local_input: true,
            local_input_blocked_active: true,
            virtual_audio_detected: true,
            virtual_audio_name: Some("Steam Streaming Speakers".into()),
            audio_privacy_active_mode: "virtual_sink".into(),
            client_audio_preserved: true,
            vda: VirtualDisplayState {
                sudovda_ok: true,
                ensure_only_display: true,
                headless_mode: true,
                privacy_mode_ready: true,
                exclusive_active: true,
                active_mode: Some((2560, 1440, 60)),
                has_restore_snapshot: true,
                device_path: Some(r"\\?\root#sudomaker#sudovda".into()),
            },
            encoder_caps: HostEncoderCapabilities {
                adapter_name: "Test GPU".into(),
                vendor: "Test".into(),
                h264_hw: true,
                hevc_8bit: true,
                hevc_10bit_hdr: true,
                hevc_444: false,
                av1_encode: false,
                server_codec_mode_support: 0x0301,
                mft_encoders: Vec::new(),
                notes: "test".into(),
            },
            paired_clients: Vec::new(),
            pending_pair_requests: Vec::new(),
            stream_telemetry: Some(HostStreamTelemetry {
                capture_fps: 119.5,
                encode_ms: 2.4,
                capture_ms: 0.8,
                bitrate_kbps: 65_000,
                encoder_name: "NVIDIA NVENC HEVC".into(),
                is_hardware: true,
                color_range_full: true,
                frames_encoded: 1200,
                frames_dropped: 1,
                idr_requests: 2,
            }),
        };

        let unified = map_snapshot_to_unified_status(snap, true, None);
        assert!(unified.service_running);
        let telem = unified.stream_telemetry.as_ref().expect("host telemetry mapped");
        assert!(telem.is_hardware);
        assert!(telem.color_range_full);
        assert_eq!(telem.bitrate_kbps, 65_000);
        assert_eq!(telem.frames_encoded, 1200);
        assert!(unified.privacy_blackout_enabled);
        assert!(unified.strict_privacy_mode);
        assert!(unified.mute_host_audio);
        assert!(unified.mute_prefer_virtual_sink);
        assert!(unified.lock_on_disconnect);
        assert_eq!(unified.lock_on_disconnect_delay_secs, 15);
        assert!(unified.block_local_input);
        assert!(unified.local_input_blocked_active);
        assert!(unified.virtual_audio_detected);
        assert_eq!(
            unified.virtual_audio_name.as_deref(),
            Some("Steam Streaming Speakers")
        );
        assert_eq!(unified.audio_privacy_active_mode, "virtual_sink");
        assert!(unified.client_audio_preserved);
    }

    #[test]
    fn offline_status_reflects_config_and_probes_safely() {
        let mut cfg = AppConfig::default();
        cfg.host_privacy_blackout = true;
        cfg.host_strict_privacy_mode = true;
        cfg.host_mute_audio = true;
        cfg.host_mute_prefer_virtual_sink = false;
        cfg.host_lock_on_disconnect = true;
        cfg.host_lock_on_disconnect_delay_secs = 99;
        cfg.host_block_local_input = true;

        let offline = build_offline_status_with_probes(
            &cfg,
            true,
            true,
            true,
            Some("VB-Audio Virtual Cable".into()),
            None,
            None,
        );
        assert!(!offline.service_running);
        assert!(!offline.ipc_connected);
        assert!(offline.privacy_blackout_enabled);
        assert!(offline.strict_privacy_mode);
        assert!(offline.mute_host_audio);
        assert!(!offline.mute_prefer_virtual_sink);
        assert!(offline.lock_on_disconnect);
        assert_eq!(offline.lock_on_disconnect_delay_secs, 60);
        assert!(offline.block_local_input);
        assert!(!offline.local_input_blocked_active);
        assert!(offline.virtual_audio_detected);
        assert_eq!(
            offline.virtual_audio_name.as_deref(),
            Some("VB-Audio Virtual Cable")
        );
        assert_eq!(offline.audio_privacy_active_mode, "off");
        assert!(offline.client_audio_preserved);
    }

    #[test]
    fn privacy_policy_patch_updates_config_and_ipc_request_with_delay_clamp() {
        let mut cfg = AppConfig::default();
        let patch: HostPrivacyPolicyPatch = serde_json::from_str(
            r#"{
                "privacy_blackout_enabled": true,
                "strict_privacy_mode": true,
                "mute_host_audio": true,
                "mute_prefer_virtual_sink": false,
                "lock_on_disconnect": true,
                "lock_on_disconnect_delay_secs": 180,
                "block_local_input": true
            }"#,
        )
        .expect("deserialize patch");

        apply_privacy_policy_patch_to_config(&mut cfg, &patch);
        assert!(cfg.host_privacy_blackout);
        assert!(cfg.host_ensure_only_display); // untouched default
        assert!(cfg.host_headless_mode); // untouched default
        assert!(cfg.host_strict_privacy_mode);
        assert!(cfg.host_mute_audio);
        assert!(!cfg.host_mute_prefer_virtual_sink);
        assert!(cfg.host_lock_on_disconnect);
        assert_eq!(cfg.host_lock_on_disconnect_delay_secs, 60);
        assert!(cfg.host_block_local_input);

        let req = build_update_privacy_policy_ipc_request(&patch);
        match req {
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
                assert_eq!(privacy_blackout_enabled, Some(true));
                assert_eq!(ensure_only_display, None);
                assert_eq!(headless_mode, None);
                assert_eq!(strict_privacy_mode, Some(true));
                assert_eq!(mute_host_audio, Some(true));
                assert_eq!(mute_prefer_virtual_sink, Some(false));
                assert_eq!(lock_on_disconnect, Some(true));
                assert_eq!(lock_on_disconnect_delay_secs, Some(60));
                assert_eq!(block_local_input, Some(true));
            }
            other => panic!("unexpected IPC request variant: {:?}", other),
        }
    }

    #[test]
    fn ttl_probe_cache_avoids_redundant_sc_spawns_within_ttl() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = TtlCache::new(Duration::from_secs(45));
        let calls = AtomicUsize::new(0);
        let t0 = Instant::now();

        let v1 = cache.get_or_refresh(t0, || calls.fetch_add(1, Ordering::SeqCst) + 1);
        let v2 = cache.get_or_refresh(t0 + Duration::from_secs(3), || {
            calls.fetch_add(1, Ordering::SeqCst) + 1
        });
        let v3 = cache.get_or_refresh(t0 + Duration::from_secs(44), || {
            calls.fetch_add(1, Ordering::SeqCst) + 1
        });
        assert_eq!((v1, v2, v3), (1, 1, 1));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // After TTL expires, probe runs again
        let v4 = cache.get_or_refresh(t0 + Duration::from_secs(46), || {
            calls.fetch_add(1, Ordering::SeqCst) + 1
        });
        assert_eq!(v4, 2);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Manual invalidation forces immediate refresh
        cache.invalidate();
        let v5 = cache.get_or_refresh(t0 + Duration::from_secs(47), || {
            calls.fetch_add(1, Ordering::SeqCst) + 1
        });
        assert_eq!(v5, 3);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }
}
