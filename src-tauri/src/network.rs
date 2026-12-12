//! Unified NetworkProvider layer for PrismDesk.
//!
//! Decouples device discovery, authentication, peer ping, and transport routing from
//! external system Tailscale so PrismDesk supports multiple login/networking pathways:
//! - `EmbeddedTsnet`: Built-in `prismdesk-net.exe` (`tsnet`) sidecar with in-app OAuth login
//! - `SystemTailscale`: Zero-intrusion reuse of pre-installed system Tailscale (Wintun)
//! - `Headscale`: Built-in `prismdesk-net.exe` pointed at a self-hosted Headscale ControlURL
//! - `DirectLan`: Account-free manual LAN peer connections (standard PIN pairing)

use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::config;
use crate::logger;
use crate::models::{
    ConnectionType, LogComponent, LogLevel, ManualLanPeer, NetworkProviderMode,
    NetworkStartLoginRequest, NetworkStartLoginResult, PingResult, TailscalePeer, TailscaleStatus,
};
use crate::tailscale;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
pub const NET_IPC_PIPE_NAME: &str = r"\\.\pipe\PrismDeskNetIPC";

const DEFAULT_HTTP_PORT: u16 = 47989;
const DEFAULT_HTTPS_PORT: u16 = 47984;
const SERVICE_TUN_GRACE_WINDOW: Duration = Duration::from_secs(12);
const SERVICE_TUN_RECOVERY_COOLDOWN: Duration = Duration::from_secs(5);

static SERVICE_TUN_AWAIT_STARTED: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
static SERVICE_TUN_LAST_RECOVERY: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTransportEndpoint {
    pub transport_host: String,
    pub http_port: u16,
    pub https_port: u16,
    pub rtsp_port_override: Option<u16>,
    pub via_embedded_tunnel: bool,
}

#[derive(Debug, Deserialize)]
struct NetIpcEnvelope {
    ok: bool,
    data: Option<Value>,
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct NetDaemonStatusPayload {
    running: bool,
    logged_in: bool,
    #[serde(default)]
    needs_login: bool,
    #[serde(default)]
    needs_approval: bool,
    #[serde(default)]
    backend_state: String,
    #[serde(default)]
    provider_mode: String,
    #[serde(default)]
    control_url: String,
    #[serde(default)]
    auth_url: Option<String>,
    #[serde(default)]
    account_email: Option<String>,
    #[serde(default)]
    tailnet_name: Option<String>,
    #[serde(default)]
    self_node: Option<TailscalePeer>,
    #[serde(default)]
    peers: Vec<TailscalePeer>,
    #[serde(default)]
    host_relay_active: bool,
    #[serde(default)]
    tun_active: bool,
    #[serde(default)]
    tun_adapter_name: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    tun_capable: bool,
    #[serde(default)]
    tun_blocked_reason: Option<String>,
    #[serde(default)]
    system_tailscale_service_running: bool,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct NetTunnelPayload {
    local_bind_ip: String,
    http_port: u16,
    https_port: u16,
    rtsp_port: u16,
}

/// Locates the bundled `prismdesk-net.exe` sidecar next to `prismdesk.exe`, in dev `core-net/`,
/// or in the standard `Program Files\PrismDesk` installation folder.
pub fn find_net_daemon_exe() -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        "prismdesk-net.exe"
    } else {
        "prismdesk-net"
    };

    if let Ok(cur_exe) = std::env::current_exe() {
        if let Some(dir) = cur_exe.parent() {
            let sibling = dir.join(exe_name);
            if sibling.is_file() {
                return Some(sibling);
            }
            // During `cargo test` / dev runs, binary lives under target/<triple>/<profile>/deps/
            for ancestor in dir.ancestors().take(5) {
                let candidate = ancestor.join("core-net").join(exe_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
                let direct_sibling = ancestor.join(exe_name);
                if direct_sibling.is_file() {
                    return Some(direct_sibling);
                }
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        let dev_candidate = cwd.join("core-net").join(exe_name);
        if dev_candidate.is_file() {
            return Some(dev_candidate);
        }
    }

    #[cfg(windows)]
    {
        for candidate in [
            r"C:\Program Files\PrismDesk\prismdesk-net.exe",
            r"C:\Program Files (x86)\PrismDesk\prismdesk-net.exe",
        ] {
            let p = PathBuf::from(candidate);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    None
}

pub fn has_persisted_embedded_state(control_url: Option<&str>) -> bool {
    let sub = match control_url.map(str::trim).filter(|s| !s.is_empty()) {
        Some(_) => "headscale",
        None => "tailscale",
    };
    config::prismdesk_data_dir()
        .join("tsnet-state")
        .join(sub)
        .join("tailscaled.state")
        .is_file()
}

pub fn default_service_program_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
            .join("PrismDesk")
    }
    #[cfg(not(windows))]
    {
        config::prismdesk_data_dir()
    }
}

/// Read-only check of `%ProgramData%\PrismDesk\net-tun.json` to see if `PrismDeskService`
/// owns Wintun OS-level TUN mode (`prismdesk-net.exe --tun`).
pub fn is_service_tun_configured_in(program_data_dir: &std::path::Path) -> bool {
    let path = program_data_dir.join("net-tun.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    val.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false)
}

pub fn is_service_tun_configured_sync() -> bool {
    is_service_tun_configured_in(&default_service_program_data_dir())
}

/// Returns `true` only when `PrismDesk.exe` is allowed to spawn a user-space `prismdesk-net.exe`
/// backed by `%LOCALAPPDATA%\PrismDesk\tsnet-state`.
/// When Wintun OS-level TUN mode is configured (either in `prismdesk.json` or `%ProgramData%\PrismDesk\net-tun.json`),
/// `PrismDeskService` owns `prismdesk-net.exe --tun` on `%ProgramData%\PrismDesk\tsnet-state`,
/// so `PrismDesk.exe` must NOT race it by spawning a competing user-space daemon.
pub fn should_spawn_userspace_net_daemon(
    cfg: &crate::models::AppConfig,
    service_tun_configured: bool,
) -> bool {
    !cfg.embedded_tun_mode && !service_tun_configured
}

pub fn wait_for_service_tun_ipc_sync(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if is_net_daemon_running() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    is_net_daemon_running()
}

pub(crate) fn is_within_service_tun_grace_window(
    started_at: Instant,
    now: Instant,
    grace: Duration,
) -> bool {
    now.saturating_duration_since(started_at) < grace
}

pub(crate) fn should_attempt_service_tun_recovery(
    last_attempt: Option<Instant>,
    now: Instant,
    cooldown: Duration,
) -> bool {
    match last_attempt {
        None => true,
        Some(prev) => now.saturating_duration_since(prev) >= cooldown,
    }
}

/// Strictly fail-CLOSED decision for whether the tray UI may send `"shutdown"` to `prismdesk-net.exe`
/// on app exit. Only returns `true` when TUN mode is NOT configured (neither `prismdesk.json` nor
/// `net-tun.json`) AND `get_status` explicitly confirmed `tun_active == Some(false)`.
pub(crate) fn should_shutdown_net_daemon_on_app_exit(
    cfg: &crate::models::AppConfig,
    service_tun_configured: bool,
    daemon_tun_active: Option<bool>,
) -> bool {
    if cfg.embedded_tun_mode || service_tun_configured {
        return false;
    }
    matches!(daemon_tun_active, Some(false))
}

fn service_tun_await_slot() -> &'static Mutex<Option<Instant>> {
    SERVICE_TUN_AWAIT_STARTED.get_or_init(|| Mutex::new(None))
}

fn service_tun_recovery_slot() -> &'static Mutex<Option<Instant>> {
    SERVICE_TUN_LAST_RECOVERY.get_or_init(|| Mutex::new(None))
}

fn reset_service_tun_await_window() {
    if let Ok(mut guard) = service_tun_await_slot().lock() {
        *guard = None;
    }
}

fn mark_or_check_service_tun_grace_window() -> bool {
    let now = Instant::now();
    let Ok(mut guard) = service_tun_await_slot().lock() else {
        return false;
    };
    let started = *guard.get_or_insert(now);
    is_within_service_tun_grace_window(started, now, SERVICE_TUN_GRACE_WINDOW)
}

/// Self-heals a missing `prismdesk-net.exe --tun` process by asking the running `PrismDeskService`
/// over `\\.\pipe\PrismDeskHostIPC` (`SetEmbeddedTunMode { enabled: true }`) to (re)start it.
/// Rate-limited by `SERVICE_TUN_RECOVERY_COOLDOWN` unless `force == true`.
pub fn ensure_service_tun_running_via_host_sync(
    control_url: Option<&str>,
    force: bool,
) -> Result<bool, String> {
    if is_net_daemon_running() {
        reset_service_tun_await_window();
        return Ok(true);
    }

    let now = Instant::now();
    {
        let mut last_guard = service_tun_recovery_slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !force
            && !should_attempt_service_tun_recovery(
                *last_guard,
                now,
                SERVICE_TUN_RECOVERY_COOLDOWN,
            )
        {
            return Ok(false);
        }
        *last_guard = Some(now);
    }

    if force {
        if let Ok(mut await_guard) = service_tun_await_slot().lock() {
            *await_guard = Some(now);
        }
    }

    let seed_dir = config::prismdesk_data_dir().join("tsnet-state");
    let seed_str = seed_dir
        .is_dir()
        .then(|| seed_dir.to_string_lossy().to_string());
    let cleaned_ctrl = control_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    match crate::host_ipc::try_delegate_embedded_tun_to_service_sync(
        true,
        cleaned_ctrl,
        seed_str,
        None,
    ) {
        Ok(Some(_)) => {
            if wait_for_service_tun_ipc_sync(Duration::from_secs(4)) {
                reset_service_tun_await_window();
                logger::log_entry(
                    LogLevel::Info,
                    LogComponent::Network,
                    "prismdesk::network",
                    "已通过 PrismDeskService 自动恢复系统级 Wintun 组网引擎 (prismdesk-net --tun)",
                );
                Ok(true)
            } else {
                Err("PrismDeskService 已收到拉起指令，但 prismdesk-net IPC 在 4 秒内未就绪".to_string())
            }
        }
        Ok(None) => Err(
            "PrismDeskService 系统服务当前未运行，无法自动拉起系统级 Wintun 组网引擎".to_string(),
        ),
        Err(err) => Err(err),
    }
}

/// Strictly validates an OAuth/login browser URL returned by `core-net` / Headscale before passing
/// it to `rundll32 url.dll,FileProtocolHandler`, blocking `file://`, UNC paths, and arbitrary schemes.
pub fn validate_auth_browser_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("登录授权链接为空".to_string());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace() || c == '"' || c == '\'') {
        return Err("安全拦截：登录授权链接包含非法字符".to_string());
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| "安全拦截：无效的登录授权链接格式".to_string())?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err(format!(
            "安全拦截：拒绝打开非 HTTP(S) 登录链接（scheme={}）",
            parsed.scheme()
        ));
    }
    if parsed.host_str().is_none() {
        return Err("安全拦截：登录授权链接缺少有效主机名".to_string());
    }
    Ok(trimmed.to_string())
}

pub fn format_socket_addr_for_host_port(host_ip: &str, port: u16) -> Result<SocketAddr, String> {
    let ip: IpAddr = host_ip
        .trim()
        .parse()
        .map_err(|e| format!("无效的目标 IP 地址 {host_ip}: {e}"))?;
    Ok(SocketAddr::new(ip, port))
}

#[cfg(windows)]
pub fn call_net_ipc(method: &str, params: Option<Value>) -> Result<Value, String> {
    let mut last_err = String::new();
    for attempt in 0..5 {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(NET_IPC_PIPE_NAME)
        {
            Ok(mut pipe) => {
                let req = match params.as_ref() {
                    Some(p) => json!({ "method": method, "params": p }),
                    None => json!({ "method": method }),
                };
                let mut payload = serde_json::to_string(&req)
                    .map_err(|e| format!("序列化 prismdesk-net IPC 请求失败: {e}"))?;
                payload.push('\n');

                pipe.write_all(payload.as_bytes())
                    .and_then(|_| pipe.flush())
                    .map_err(|e| format!("写入 prismdesk-net IPC 失败: {e}"))?;

                let mut line = String::new();
                let mut reader = BufReader::new(pipe);
                reader
                    .read_line(&mut line)
                    .map_err(|e| format!("读取 prismdesk-net IPC 响应失败: {e}"))?;

                let env: NetIpcEnvelope = serde_json::from_str(line.trim())
                    .map_err(|e| format!("解析 prismdesk-net IPC 响应失败: {e}"))?;
                if !env.ok {
                    return Err(env
                        .error
                        .unwrap_or_else(|| "prismdesk-net 返回未知错误".to_string()));
                }
                return Ok(env.data.unwrap_or(Value::Null));
            }
            Err(e) => {
                last_err = e.to_string();
                // ERROR_PIPE_BUSY (231): brief retry
                if e.raw_os_error() == Some(231) && attempt < 4 {
                    std::thread::sleep(Duration::from_millis(40 * (attempt + 1) as u64));
                    continue;
                }
                break;
            }
        }
    }
    Err(format!("prismdesk-net IPC 不可达: {last_err}"))
}

#[cfg(not(windows))]
pub fn call_net_ipc(_method: &str, _params: Option<Value>) -> Result<Value, String> {
    Err("prismdesk-net Named Pipe IPC 仅支持 Windows".to_string())
}

pub fn is_net_daemon_running() -> bool {
    call_net_ipc("ping", None).is_ok()
}

/// Ensures `prismdesk-net.exe` is running in the background and accepting Named Pipe IPC.
pub fn ensure_net_daemon_running_sync(
    control_url: Option<&str>,
    auto_start_tsnet: bool,
    enable_host_relay: bool,
) -> Result<(), String> {
    if is_net_daemon_running() {
        return Ok(());
    }

    // Never race PrismDeskService by spawning a competing user-space prismdesk-net.exe on
    // %LOCALAPPDATA% while service-managed Wintun TUN mode is configured; wait briefly for boot
    // IPC and then actively ask PrismDeskService to (re)start prismdesk-net --tun.
    let cfg = config::get_config_snapshot();
    if !should_spawn_userspace_net_daemon(&cfg, is_service_tun_configured_sync()) {
        if wait_for_service_tun_ipc_sync(Duration::from_millis(1200)) {
            reset_service_tun_await_window();
            return Ok(());
        }
        match ensure_service_tun_running_via_host_sync(control_url, true) {
            Ok(true) => return Ok(()),
            Ok(false) => {
                return Err(
                    "系统级 Wintun 组网服务正在启动或未就绪，请稍候 2–3 秒重试（或确认 PrismDeskService 服务已运行）。"
                        .to_string(),
                );
            }
            Err(err) => {
                return Err(format!(
                    "系统级 Wintun 组网引擎未就绪，自动恢复失败（{err}）。请确认 PrismDeskService 服务已启动，或在组网设置中暂时关闭整机虚拟网卡模式。"
                ));
            }
        }
    }

    let exe = find_net_daemon_exe().ok_or_else(|| {
        "未找到内置组网组件 prismdesk-net.exe，请先运行 core-net/build.ps1 或重新安装 PrismDesk。"
            .to_string()
    })?;

    let mut cmd = Command::new(&exe);
    let state_root = config::prismdesk_data_dir().join("tsnet-state");
    cmd.arg("--state-dir").arg(&state_root);
    if let Some(url) = control_url.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("--control-url").arg(url);
    }
    if auto_start_tsnet {
        cmd.arg("--autostart");
    }
    if enable_host_relay {
        cmd.arg("--host-relay");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    cmd.spawn()
        .map_err(|e| format!("启动内置组网引擎 {} 失败: {e}", exe.display()))?;

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if is_net_daemon_running() {
            logger::log_entry(
                LogLevel::Info,
                LogComponent::Network,
                "prismdesk::network",
                format!("已启动内置组网引擎 ({})", exe.display()),
            );
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(80));
    }

    Err("启动 prismdesk-net.exe 后等待 IPC 就绪超时".to_string())
}

pub fn shutdown_net_daemon_if_running() {
    let cfg = config::get_config_snapshot();
    let service_tun_configured = is_service_tun_configured_sync();
    // Preserve OS-level Wintun daemon whenever service/TUN mode is configured (fail-closed:
    // PrismDeskService owns prismdesk-net --tun, so tray quit must NEVER kill it).
    if cfg.embedded_tun_mode || service_tun_configured {
        return;
    }
    if !is_net_daemon_running() {
        return;
    }
    let daemon_tun_active = query_embedded_tun_active_strict();
    if !should_shutdown_net_daemon_on_app_exit(&cfg, service_tun_configured, daemon_tun_active) {
        return;
    }
    let _ = call_net_ipc("shutdown", None);
}

#[cfg(windows)]
pub fn is_official_tailscale_service_running_sync() -> bool {
    let sc = std::path::Path::new(r"C:\Windows\System32\sc.exe");
    if !sc.is_file() {
        return false;
    }
    let mut cmd = Command::new(sc);
    cmd.args(["query", "Tailscale"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let Ok(out) = cmd.output() else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout).to_ascii_uppercase();
    text.contains("RUNNING") || text.contains("START_PENDING")
}

#[cfg(not(windows))]
pub fn is_official_tailscale_service_running_sync() -> bool {
    false
}

pub fn has_wintun_dll_for_net_daemon() -> bool {
    find_net_daemon_exe()
        .and_then(|p| p.parent().map(|d| d.join("wintun.dll")))
        .map(|p| p.is_file())
        .unwrap_or(false)
}

pub(crate) fn query_embedded_tun_active_strict() -> Option<bool> {
    call_net_ipc("get_status", None)
        .ok()
        .and_then(|v| v.get("tun_active").and_then(|b| b.as_bool()))
}

pub fn is_embedded_tun_active_sync() -> bool {
    query_embedded_tun_active_strict().unwrap_or(false)
}

/// Read only the selected provider. Never start an engine or prompt for login for a keepalive.
pub(crate) fn online_peers(cfg: &crate::models::AppConfig) -> Option<Vec<TailscalePeer>> {
    match resolve_effective_provider_sync(cfg) {
        NetworkProviderMode::EmbeddedTsnet | NetworkProviderMode::Headscale => {
            let payload: NetDaemonStatusPayload =
                serde_json::from_value(call_net_ipc("get_status", None).ok()?).ok()?;
            (payload.running && payload.logged_in && !payload.needs_approval).then_some(payload.peers)
        }
        NetworkProviderMode::SystemTailscale => {
            let status = tailscale::query_tailscale_status_sync();
            (status.running && status.logged_in && !status.needs_approval).then_some(status.peers)
        }
        _ => None,
    }
}

pub fn query_peer_link_state_sync(host_ip: &str) -> Option<(ConnectionType, bool)> {
    let target = host_ip.trim();
    online_peers(&config::get_config_snapshot())?
        .into_iter()
        .find(|p| p.online && !p.is_self && p.tailscale_ip.eq_ignore_ascii_case(target))
        .map(|p| (p.connection_type, p.active))
}

/// Fast best-effort collection of this machine's own non-loopback IP addresses
/// (embedded Tailscale `self_node` IP + primary LAN IP) for self-connection prevention.
pub fn query_local_known_ips_sync() -> Vec<String> {
    let mut ips = Vec::new();
    if is_net_daemon_running() {
        if let Ok(val) = call_net_ipc("get_status", None) {
            if let Ok(payload) = serde_json::from_value::<NetDaemonStatusPayload>(val) {
                if let Some(self_ip) = payload
                    .self_node
                    .map(|n| n.tailscale_ip.trim().to_string())
                    .filter(|s| !s.is_empty())
                {
                    ips.push(self_ip);
                }
            }
        }
    }
    let lan_ip = detect_local_lan_ip();
    if !lan_ip.is_empty()
        && lan_ip != "127.0.0.1"
        && !ips.iter().any(|existing| existing.eq_ignore_ascii_case(&lan_ip))
    {
        ips.push(lan_ip);
    }
    ips
}

/// Synchronizes host inbound relay state (`tsnet -> 127.0.0.1:core-host`) whenever the embedded
/// daemon is running and `allow_remote_control` changes.
pub fn sync_embedded_host_relay_sync(allow_remote: bool, listen_port: u16) {
    if !is_net_daemon_running() {
        return;
    }
    let http_port = if listen_port == 0 {
        DEFAULT_HTTP_PORT
    } else {
        listen_port
    };
    let https_port = http_port.saturating_sub(5);
    let _ = call_net_ipc(
        "set_host_relay",
        Some(json!({
            "enabled": allow_remote,
            "target_host": "127.0.0.1",
            "http_port": http_port,
            "https_port": https_port,
            "rtsp_port": 48010,
            "video_port": 47998,
            "control_port": 47999,
            "audio_port": 48000,
        })),
    );
}

fn enrich_paired_flags(peers: &mut [TailscalePeer], paired_ips: &[String]) {
    for peer in peers.iter_mut() {
        peer.paired = !peer.tailscale_ip.is_empty()
            && paired_ips
                .iter()
                .any(|ip| ip.eq_ignore_ascii_case(&peer.tailscale_ip));
    }
}

fn detect_local_lan_ip() -> String {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("192.0.2.1:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                if !addr.ip().is_loopback() && !addr.ip().is_unspecified() {
                    return addr.ip().to_string();
                }
            }
        }
    }
    "127.0.0.1".to_string()
}

fn local_computer_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "This-PC".to_string())
}

fn map_daemon_status_payload_to_tailscale_status(
    mut payload: NetDaemonStatusPayload,
    configured: NetworkProviderMode,
    control_url: Option<&str>,
    sys_installed: bool,
    sys_logged_in: bool,
    paired_ips: &[String],
    has_wintun: bool,
) -> TailscaleStatus {
    enrich_paired_flags(&mut payload.peers, paired_ips);
    if let Some(ref mut sn) = payload.self_node {
        sn.is_self = true;
    }
    let active_mode = if payload.provider_mode == "headscale"
        || !payload.control_url.trim().is_empty()
    {
        NetworkProviderMode::Headscale
    } else {
        NetworkProviderMode::EmbeddedTsnet
    };
    let ui_tun_capable = !payload.system_tailscale_service_running && has_wintun;
    let ui_tun_blocked = if payload.system_tailscale_service_running {
        payload.tun_blocked_reason.clone().or_else(|| {
            Some(
                "检测到官方 Tailscale 系统服务正在运行，请先退出/停止（或卸载）后再启用整机虚拟网卡模式。"
                    .to_string(),
            )
        })
    } else if !has_wintun {
        Some("未找到官方签名 wintun.dll，无法创建 Wintun 整机虚拟网卡。".to_string())
    } else {
        None
    };
    let trimmed_backend = payload.backend_state.trim().to_string();
    let backend_state = if trimmed_backend.is_empty() {
        None
    } else {
        Some(trimmed_backend.clone())
    };
    let needs_login = payload.needs_login || trimmed_backend == "NeedsLogin";

    TailscaleStatus {
        installed: true,
        running: payload.running,
        logged_in: payload.logged_in,
        needs_approval: payload.needs_approval,
        unattended_enabled: Some(true),
        tailnet_name: payload.tailnet_name,
        self_node: payload.self_node,
        peers: payload.peers,
        error: payload.error,
        active_provider: active_mode,
        configured_provider: configured,
        embedded_available: true,
        embedded_running: true,
        system_tailscale_installed: sys_installed,
        system_tailscale_logged_in: sys_logged_in,
        auth_url: payload.auth_url,
        account_email: payload.account_email,
        control_url: if payload.control_url.trim().is_empty() {
            control_url.map(ToOwned::to_owned)
        } else {
            Some(payload.control_url)
        },
        host_relay_active: payload.host_relay_active,
        tun_active: payload.tun_active,
        tun_adapter_name: payload.tun_adapter_name,
        tun_capable: ui_tun_capable,
        tun_blocked_reason: ui_tun_blocked,
        system_tailscale_service_running: payload.system_tailscale_service_running,
        backend_state,
        needs_login,
    }
}

fn query_embedded_status_sync(
    configured: NetworkProviderMode,
    effective: NetworkProviderMode,
    control_url: Option<&str>,
    sys_installed: bool,
    sys_logged_in: bool,
    paired_ips: &[String],
) -> TailscaleStatus {
    let embedded_available = find_net_daemon_exe().is_some();
    let persisted = has_persisted_embedded_state(control_url);
    let cfg = config::get_config_snapshot();
    let service_tun_configured = is_service_tun_configured_sync();
    let allow_userspace_spawn = should_spawn_userspace_net_daemon(&cfg, service_tun_configured);

    if is_net_daemon_running() {
        reset_service_tun_await_window();
    } else if embedded_available {
        if allow_userspace_spawn && persisted {
            let _ = ensure_net_daemon_running_sync(control_url, true, cfg.allow_remote_control);
        } else if !allow_userspace_spawn {
            // Wintun TUN mode is managed by PrismDeskService; wait briefly for boot IPC and
            // attempt rate-limited self-healing via PrismDeskService if prismdesk-net --tun is absent.
            if !wait_for_service_tun_ipc_sync(Duration::from_millis(500))
                && !is_official_tailscale_service_running_sync()
            {
                let _ = ensure_service_tun_running_via_host_sync(control_url, false);
            }
        }
    }

    if !is_net_daemon_running() {
        let sys_svc_running = is_official_tailscale_service_running_sync();
        let has_wintun = has_wintun_dll_for_net_daemon();
        let (tun_capable, tun_blocked_reason) = if sys_svc_running {
            (
                false,
                Some("检测到官方 Tailscale 系统服务正在运行，请先退出/停止（或卸载）后再启用整机虚拟网卡模式。".to_string()),
            )
        } else if !has_wintun {
            (
                false,
                Some("未找到官方签名 wintun.dll，无法创建 Wintun 整机虚拟网卡。".to_string()),
            )
        } else {
            (embedded_available, None)
        };
        let service_tun_expected = embedded_available && !allow_userspace_spawn && !sys_svc_running;
        let awaiting_service_tun = service_tun_expected && mark_or_check_service_tun_grace_window();
        let service_tun_timed_out = service_tun_expected && !awaiting_service_tun;
        return TailscaleStatus {
            installed: embedded_available,
            running: awaiting_service_tun,
            logged_in: false,
            needs_approval: false,
            unattended_enabled: Some(true),
            tailnet_name: None,
            self_node: None,
            peers: Vec::new(),
            error: if awaiting_service_tun {
                None
            } else if service_tun_timed_out {
                Some(
                    "系统级 Wintun 组网引擎 (prismdesk-net) 未启动或连接超时。请点击下方按钮重试自动拉起，或确认 PrismDeskService 服务正在运行。"
                        .to_string(),
                )
            } else {
                Some(if embedded_available {
                    "尚未登录内置 Tailscale，点击下方「使用 Tailscale 登录」即可免装外部软件一键接入。"
                        .to_string()
                } else {
                    "未找到内置组网组件 prismdesk-net.exe，可切换为系统级 Tailscale 或局域网直连。"
                        .to_string()
                })
            },
            active_provider: effective,
            configured_provider: configured,
            embedded_available,
            embedded_running: false,
            system_tailscale_installed: sys_installed,
            system_tailscale_logged_in: sys_logged_in,
            auth_url: None,
            account_email: None,
            control_url: control_url.map(ToOwned::to_owned),
            host_relay_active: false,
            tun_active: false,
            tun_adapter_name: None,
            tun_capable,
            tun_blocked_reason,
            system_tailscale_service_running: sys_svc_running,
            backend_state: Some(if awaiting_service_tun {
                "Starting".to_string()
            } else if service_tun_timed_out {
                "Error".to_string()
            } else {
                "Stopped".to_string()
            }),
            needs_login: !awaiting_service_tun && embedded_available,
        };
    }

    match call_net_ipc("get_status", None)
        .and_then(|val| serde_json::from_value::<NetDaemonStatusPayload>(val).map_err(|e| e.to_string()))
    {
        Ok(payload) => map_daemon_status_payload_to_tailscale_status(
            payload,
            configured,
            control_url,
            sys_installed,
            sys_logged_in,
            paired_ips,
            has_wintun_dll_for_net_daemon(),
        ),
        Err(err) => TailscaleStatus {
            installed: embedded_available,
            running: false,
            logged_in: false,
            needs_approval: false,
            unattended_enabled: Some(true),
            tailnet_name: None,
            self_node: None,
            peers: Vec::new(),
            error: Some(format!("查询内置组网状态失败: {err}")),
            active_provider: effective,
            configured_provider: configured,
            embedded_available,
            embedded_running: false,
            system_tailscale_installed: sys_installed,
            system_tailscale_logged_in: sys_logged_in,
            auth_url: None,
            account_email: None,
            control_url: control_url.map(ToOwned::to_owned),
            host_relay_active: false,
            tun_active: false,
            tun_adapter_name: None,
            tun_capable: false,
            tun_blocked_reason: None,
            system_tailscale_service_running: is_official_tailscale_service_running_sync(),
            backend_state: Some("Error".to_string()),
            needs_login: false,
        },
    }
}

fn query_direct_lan_status_sync(
    configured: NetworkProviderMode,
    lan_peers: &[ManualLanPeer],
    sys_installed: bool,
    sys_logged_in: bool,
    paired_ips: &[String],
) -> TailscaleStatus {
    let embedded_available = find_net_daemon_exe().is_some();
    let embedded_running = is_net_daemon_running();
    let local_ip = detect_local_lan_ip();
    let local_host = local_computer_name();

    let self_node = TailscalePeer {
        id: "lan-self".to_string(),
        hostname: local_host,
        dns_name: String::new(),
        tailscale_ip: local_ip,
        os: "windows".to_string(),
        online: true,
        active: true,
        connection_type: ConnectionType::Direct,
        relay: None,
        tailscale_rtt_ms: Some(0.0),
        is_self: true,
        taildrop_capable: false,
        paired: false,
        last_seen: None,
    };

    let mut peers: Vec<TailscalePeer> = lan_peers
        .iter()
        .map(|entry| TailscalePeer {
            id: entry.id.clone(),
            hostname: entry.hostname.clone(),
            dns_name: entry.notes.clone().unwrap_or_default(),
            tailscale_ip: entry.ip.clone(),
            os: "lan".to_string(),
            online: true,
            active: true,
            connection_type: ConnectionType::Direct,
            relay: None,
            tailscale_rtt_ms: None,
            is_self: false,
            taildrop_capable: false,
            paired: false,
            last_seen: None,
        })
        .collect();
    enrich_paired_flags(&mut peers, paired_ips);

    TailscaleStatus {
        installed: true,
        running: true,
        logged_in: true,
        needs_approval: false,
        unattended_enabled: Some(true),
        tailnet_name: Some("局域网直连（免登录）".to_string()),
        self_node: Some(self_node),
        peers,
        error: None,
        active_provider: NetworkProviderMode::DirectLan,
        configured_provider: configured,
        embedded_available,
        embedded_running,
        system_tailscale_installed: sys_installed,
        system_tailscale_logged_in: sys_logged_in,
        auth_url: None,
        account_email: None,
        control_url: None,
        host_relay_active: false,
        tun_active: false,
        tun_adapter_name: None,
        tun_capable: false,
        tun_blocked_reason: None,
        system_tailscale_service_running: is_official_tailscale_service_running_sync(),
        backend_state: Some("Running".to_string()),
        needs_login: false,
    }
}

/// Resolves which concrete provider is active for `Auto` mode:
/// 1. If embedded `tsnet` is already running/logged-in or has saved credentials -> `EmbeddedTsnet`
/// 2. Else if system Tailscale is installed & logged in -> `SystemTailscale` (zero disruption)
/// 3. Else if `prismdesk-net.exe` is bundled -> `EmbeddedTsnet` (single-app login experience)
/// 4. Else -> `SystemTailscale`
pub fn resolve_effective_provider_sync(cfg: &crate::models::AppConfig) -> NetworkProviderMode {
    match cfg.network_provider {
        NetworkProviderMode::Auto => {
            let embedded_available = find_net_daemon_exe().is_some();
            if embedded_available
                && (is_net_daemon_running()
                    || has_persisted_embedded_state(None)
                    || cfg.embedded_tun_mode
                    || is_service_tun_configured_sync())
            {
                return NetworkProviderMode::EmbeddedTsnet;
            }
            if tailscale::find_trusted_tailscale_cli().is_some() {
                let sys = tailscale::query_tailscale_status_sync();
                if sys.running && sys.logged_in {
                    return NetworkProviderMode::SystemTailscale;
                }
            }
            if embedded_available {
                NetworkProviderMode::EmbeddedTsnet
            } else {
                NetworkProviderMode::SystemTailscale
            }
        }
        explicit => explicit,
    }
}

/// Unified network status query used by both UI (`get_tailscale_status`) and diagnostics.
pub fn query_network_status_sync() -> TailscaleStatus {
    let cfg = config::get_config_snapshot();
    let paired_ips =
        tailscale::paired_host_ips_from_config_entries(&config::list_paired_hosts_from_config());
    let embedded_available = find_net_daemon_exe().is_some();
    let sys_installed = tailscale::find_trusted_tailscale_cli().is_some();

    let effective = resolve_effective_provider_sync(&cfg);
    match effective {
        NetworkProviderMode::DirectLan => query_direct_lan_status_sync(
            cfg.network_provider,
            &cfg.manual_lan_peers,
            sys_installed,
            false,
            &paired_ips,
        ),
        NetworkProviderMode::EmbeddedTsnet => query_embedded_status_sync(
            cfg.network_provider,
            NetworkProviderMode::EmbeddedTsnet,
            None,
            sys_installed,
            false,
            &paired_ips,
        ),
        NetworkProviderMode::Headscale => query_embedded_status_sync(
            cfg.network_provider,
            NetworkProviderMode::Headscale,
            cfg.headscale_control_url.as_deref(),
            sys_installed,
            false,
            &paired_ips,
        ),
        NetworkProviderMode::SystemTailscale | NetworkProviderMode::Auto => {
            let mut status = tailscale::query_tailscale_status_sync();
            status.active_provider = NetworkProviderMode::SystemTailscale;
            status.configured_provider = cfg.network_provider;
            status.embedded_available = embedded_available;
            status.embedded_running = is_net_daemon_running();
            status.system_tailscale_installed = status.installed;
            status.system_tailscale_logged_in = status.logged_in;
            status.system_tailscale_service_running = is_official_tailscale_service_running_sync();
            status.tun_capable = !status.system_tailscale_service_running
                && embedded_available
                && has_wintun_dll_for_net_daemon();
            status
        }
    }
}

/// Probes TCP reachability for `DirectLan` peers.
fn ping_direct_lan_sync(host_ip: &str) -> PingResult {
    let start = Instant::now();
    let mut reachable = false;
    let mut detail = String::new();
    for port in [DEFAULT_HTTP_PORT, DEFAULT_HTTPS_PORT] {
        match format_socket_addr_for_host_port(host_ip, port) {
            Ok(sock_addr) => match TcpStream::connect_timeout(&sock_addr, Duration::from_millis(1200)) {
                Ok(_) => {
                    reachable = true;
                    detail = format!("TCP {sock_addr} connected");
                    break;
                }
                Err(e) => {
                    detail = format!("TCP {sock_addr}: {e}");
                }
            },
            Err(e) => {
                detail = e;
            }
        }
    }
    let rtt = (start.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
    PingResult {
        host_ip: host_ip.to_string(),
        reachable,
        tailscale_rtt_ms: if reachable { Some(rtt) } else { None },
        connection_type: if reachable {
            ConnectionType::Direct
        } else {
            ConnectionType::Unknown
        },
        relay: None,
        raw_output: detail.clone(),
        error: if reachable {
            None
        } else {
            Some(format!("局域网主机端口不可达（{detail}）"))
        },
    }
}

pub fn ping_network_peer_sync(host_ip: &str) -> Result<PingResult, String> {
    probe_peer_sync(host_ip, false)
}

pub(crate) fn probe_peer_sync(host_ip: &str, single: bool) -> Result<PingResult, String> {
    let validated = tailscale::validate_tailscale_target(host_ip)?;
    let cfg = config::get_config_snapshot();
    let effective = resolve_effective_provider_sync(&cfg);

    match effective {
        NetworkProviderMode::EmbeddedTsnet | NetworkProviderMode::Headscale => {
            if !is_net_daemon_running() {
                return Err("内置 Tailscale 引擎尚未启动，请先登录。".to_string());
            }
            let val = call_net_ipc("ping_peer", Some(json!({ "target": validated, "single": single })))?;
            let result: PingResult = serde_json::from_value(val)
                .map_err(|e| format!("解析内置 Ping 结果失败: {e}"))?;
            Ok(result)
        }
        // A LAN TCP check cannot tell us which route Tailscale is using.
        NetworkProviderMode::DirectLan if single => Err("局域网模式下不探测 Tailscale 线路".into()),
        NetworkProviderMode::DirectLan => Ok(ping_direct_lan_sync(&validated)),
        NetworkProviderMode::SystemTailscale | NetworkProviderMode::Auto => {
            let cli_path = tailscale::find_trusted_tailscale_cli().ok_or_else(|| {
                "未检测到系统级 Tailscale 可执行文件，无法执行 Tailscale Ping。".to_string()
            })?;
            let (count, timeout, deadline) = if single { ("1", "2s", 3) } else { ("3", "3s", 8) };
            let output = tailscale::run_command_with_timeout(
                &cli_path,
                &["ping", "--c", count, "--timeout", timeout, &validated],
                Duration::from_secs(deadline),
            )?;
            Ok(tailscale::parse_tailscale_ping_output(
                &validated,
                &output.stdout,
                &output.stderr,
                output.success,
                output.timed_out,
            ))
        }
    }
}

fn is_tailscale_ip_str(ip_str: &str) -> bool {
    match ip_str.trim().parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => {
            let o = v4.octets();
            o[0] == 100 && (o[1] & 0xC0) == 64
        }
        Ok(IpAddr::V6(v6)) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
        Err(_) => false,
    }
}

/// Resolves the socket transport endpoint for a logical peer IP.
/// - In `EmbeddedTsnet` / `Headscale` mode for Tailscale peer IPs: opens/reuses a dynamic local
///   loopback tunnel on `prismdesk-net.exe` and returns `127.0.0.1` + ephemeral HTTP/HTTPS/RTSP ports.
/// - In `SystemTailscale` / `DirectLan` mode: returns the peer IP directly with standard ports.
pub fn resolve_transport_endpoint_sync(
    logical_host_ip: &str,
) -> Result<ResolvedTransportEndpoint, String> {
    let trimmed = logical_host_ip.trim();
    let cfg = config::get_config_snapshot();
    let effective = resolve_effective_provider_sync(&cfg);

    if matches!(
        effective,
        NetworkProviderMode::EmbeddedTsnet | NetworkProviderMode::Headscale
    ) && is_tailscale_ip_str(trimmed)
    {
        let ctrl_url = if effective == NetworkProviderMode::Headscale {
            cfg.headscale_control_url.as_deref()
        } else {
            None
        };
        ensure_net_daemon_running_sync(ctrl_url, true, cfg.allow_remote_control)?;

        // When Wintun OS-level TUN is active, Windows natively routes 100.64.0.0/10 —
        // bypass the local loopback proxy completely for zero-overhead direct streaming!
        if is_embedded_tun_active_sync() {
            return Ok(ResolvedTransportEndpoint {
                transport_host: trimmed.to_string(),
                http_port: DEFAULT_HTTP_PORT,
                https_port: DEFAULT_HTTPS_PORT,
                rtsp_port_override: None,
                via_embedded_tunnel: false,
            });
        }

        let val = call_net_ipc("open_tunnel", Some(json!({ "peer_ip": trimmed })))?;
        let tun: NetTunnelPayload = serde_json::from_value(val)
            .map_err(|e| format!("解析内置隧道地址失败: {e}"))?;
        logger::log_entry(
            LogLevel::Info,
            LogComponent::Network,
            "prismdesk::network",
            format!(
                "已通过内置 tsnet 建立隧道 {} -> {} (http={}, https={}, rtsp={})",
                trimmed, tun.local_bind_ip, tun.http_port, tun.https_port, tun.rtsp_port
            ),
        );
        return Ok(ResolvedTransportEndpoint {
            transport_host: tun.local_bind_ip,
            http_port: tun.http_port,
            https_port: tun.https_port,
            rtsp_port_override: Some(tun.rtsp_port),
            via_embedded_tunnel: true,
        });
    }

    Ok(ResolvedTransportEndpoint {
        transport_host: trimmed.to_string(),
        http_port: DEFAULT_HTTP_PORT,
        https_port: DEFAULT_HTTPS_PORT,
        rtsp_port_override: None,
        via_embedded_tunnel: false,
    })
}

pub fn close_embedded_tunnel_if_open(logical_host_ip: &str) {
    if is_net_daemon_running() && is_tailscale_ip_str(logical_host_ip) {
        let _ = call_net_ipc(
            "close_tunnel",
            Some(json!({ "peer_ip": logical_host_ip.trim() })),
        );
    }
}

pub fn validate_headscale_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("Headscale 服务器地址不能为空".to_string());
    }
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err("Headscale 地址必须以 https:// 或 http:// 开头".to_string());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Headscale 地址不能包含空白或控制字符".to_string());
    }
    Ok(trimmed.to_string())
}

#[tauri::command]
pub async fn set_network_provider(
    provider: NetworkProviderMode,
    headscale_control_url: Option<String>,
) -> Result<TailscaleStatus, String> {
    let cleaned_url = match headscale_control_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(url) => Some(validate_headscale_url(url)?),
        None => None,
    };

    if provider == NetworkProviderMode::Headscale && cleaned_url.is_none() {
        return Err("选择 Headscale 模式时请提供有效的服务器 ControlURL。".to_string());
    }

    config::mutate_config(|cfg| {
        cfg.network_provider = provider;
        if let Some(ref url) = cleaned_url {
            cfg.headscale_control_url = Some(url.clone());
        }
    })?;

    logger::log_entry(
        LogLevel::Info,
        LogComponent::Network,
        "prismdesk::network",
        format!("已切换组网与登录途径 -> {:?}", provider),
    );

    let cleaned_url_for_bg = cleaned_url.clone();
    tokio::task::spawn_blocking(move || {
        let cfg = config::get_config_snapshot();
        let user_state_root = config::prismdesk_data_dir().join("tsnet-state");
        let user_state_str = Some(user_state_root.to_string_lossy().to_string());

        match provider {
            NetworkProviderMode::DirectLan | NetworkProviderMode::SystemTailscale => {
                // Stop stale embedded daemon / TUN / host relay so old provider doesn't stay active
                if is_embedded_tun_active_sync() || cfg.embedded_tun_mode || is_service_tun_configured_sync() {
                    let _ = config::mutate_config(|c| {
                        c.embedded_tun_mode = false;
                    });
                    let _ = crate::host_ipc::try_delegate_embedded_tun_to_service_sync(
                        false,
                        None,
                        None,
                        user_state_str,
                    );
                }
                if is_net_daemon_running() {
                    let _ = call_net_ipc("shutdown", None);
                    let wait_dl = Instant::now() + Duration::from_secs(3);
                    while Instant::now() < wait_dl && is_net_daemon_running() {
                        std::thread::sleep(Duration::from_millis(80));
                    }
                }
            }
            NetworkProviderMode::EmbeddedTsnet | NetworkProviderMode::Headscale => {
                let target_ctrl = if provider == NetworkProviderMode::Headscale {
                    cleaned_url_for_bg
                        .as_deref()
                        .or(cfg.headscale_control_url.as_deref())
                        .unwrap_or("")
                        .trim()
                        .to_string()
                } else {
                    String::new()
                };
                let ctrl_opt = if target_ctrl.is_empty() {
                    None
                } else {
                    Some(target_ctrl.as_str())
                };
                let daemon_running = is_net_daemon_running();
                let tun_mode = is_embedded_tun_active_sync()
                    || cfg.embedded_tun_mode
                    || is_service_tun_configured_sync();
                let cur_ctrl = if daemon_running {
                    call_net_ipc("get_status", None)
                        .ok()
                        .and_then(|v| {
                            v.get("control_url")
                                .and_then(|c| c.as_str())
                                .map(|s| s.trim().to_string())
                        })
                        .unwrap_or_default()
                } else {
                    String::new()
                };

                if tun_mode {
                    if !daemon_running || cur_ctrl != target_ctrl {
                        let delegated = matches!(
                            crate::host_ipc::try_delegate_embedded_tun_to_service_sync(
                                true,
                                ctrl_opt.map(ToString::to_string),
                                user_state_str.clone(),
                                None,
                            ),
                            Ok(Some(_))
                        );
                        if !delegated && daemon_running {
                            let _ = call_net_ipc(
                                "set_tun_mode",
                                Some(json!({
                                    "enabled": true,
                                    "control_url": target_ctrl,
                                })),
                            );
                        }
                    }
                } else if daemon_running && cur_ctrl != target_ctrl {
                    let _ = call_net_ipc("shutdown", None);
                    let wait_dl = Instant::now() + Duration::from_secs(3);
                    while Instant::now() < wait_dl && is_net_daemon_running() {
                        std::thread::sleep(Duration::from_millis(80));
                    }
                    if find_net_daemon_exe().is_some()
                        && has_persisted_embedded_state(ctrl_opt)
                    {
                        let _ = ensure_net_daemon_running_sync(
                            ctrl_opt,
                            true,
                            cfg.allow_remote_control,
                        );
                        sync_embedded_host_relay_sync(
                            cfg.allow_remote_control,
                            cfg.host_listen_port,
                        );
                    }
                }
            }
            NetworkProviderMode::Auto => {}
        }

        query_network_status_sync()
    })
    .await
    .map_err(|e| format!("刷新网络状态异常: {e}"))
}

#[tauri::command]
pub async fn start_network_login(
    request: NetworkStartLoginRequest,
) -> Result<NetworkStartLoginResult, String> {
    let provider = request.provider;
    let open_browser = request.open_browser;
    let auth_key = request.auth_key.clone();

    match provider {
        NetworkProviderMode::SystemTailscale => {
            config::mutate_config(|cfg| {
                cfg.network_provider = NetworkProviderMode::SystemTailscale;
            })?;
            let msg = tailscale::open_tailscale_login().await?;
            Ok(NetworkStartLoginResult {
                provider,
                already_logged_in: false,
                auth_url: None,
                backend_state: "NeedsLogin".to_string(),
                message: msg,
            })
        }
        NetworkProviderMode::DirectLan => {
            config::mutate_config(|cfg| {
                cfg.network_provider = NetworkProviderMode::DirectLan;
            })?;
            Ok(NetworkStartLoginResult {
                provider,
                already_logged_in: true,
                auth_url: None,
                backend_state: "Running".to_string(),
                message: "已切换到局域网直连模式（免账号登录），可直接添加局域网 IP 进行配对连接。"
                    .to_string(),
            })
        }
        NetworkProviderMode::EmbeddedTsnet
        | NetworkProviderMode::Headscale
        | NetworkProviderMode::Auto => {
            let effective = if provider == NetworkProviderMode::Headscale {
                NetworkProviderMode::Headscale
            } else {
                NetworkProviderMode::EmbeddedTsnet
            };

            let control_url = if effective == NetworkProviderMode::Headscale {
                let raw = request
                    .control_url
                    .or_else(|| config::get_config_snapshot().headscale_control_url)
                    .ok_or_else(|| "请填写 Headscale ControlURL 后再登录。".to_string())?;
                Some(validate_headscale_url(&raw)?)
            } else {
                None
            };

            config::mutate_config(|cfg| {
                cfg.network_provider = effective;
                if let Some(ref url) = control_url {
                    cfg.headscale_control_url = Some(url.clone());
                }
            })?;

            let cfg_snap = config::get_config_snapshot();
            tokio::task::spawn_blocking(move || {
                ensure_net_daemon_running_sync(
                    control_url.as_deref(),
                    false,
                    cfg_snap.allow_remote_control,
                )?;
                sync_embedded_host_relay_sync(
                    cfg_snap.allow_remote_control,
                    cfg_snap.host_listen_port,
                );

                // Always open the OAuth browser from the interactive user process (PrismDesk.exe)
                // rather than from prismdesk-net.exe, because in Wintun TUN mode prismdesk-net.exe
                // runs as LocalSystem under PrismDeskService and cannot open the user's browser profile.
                let val = call_net_ipc(
                    "start_login",
                    Some(json!({
                        "control_url": control_url.unwrap_or_default(),
                        "auth_key": auth_key.unwrap_or_default(),
                        "open_browser": false,
                    })),
                )?;

                let already = val
                    .get("already_logged_in")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let auth_url = val
                    .get("auth_url")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                if open_browser && !already {
                    if let Some(ref url) = auth_url {
                        match validate_auth_browser_url(url) {
                            Ok(safe_url) => {
                                #[cfg(windows)]
                                {
                                    let mut cmd = Command::new("rundll32");
                                    cmd.args(["url.dll,FileProtocolHandler", &safe_url])
                                        .stdin(Stdio::null())
                                        .stdout(Stdio::null())
                                        .stderr(Stdio::null())
                                        .creation_flags(CREATE_NO_WINDOW);
                                    let _ = cmd.spawn();
                                }
                            }
                            Err(err) => {
                                logger::log_entry(
                                    LogLevel::Warn,
                                    LogComponent::Network,
                                    "prismdesk::network",
                                    format!("已阻止打开异常登录链接：{err}"),
                                );
                            }
                        }
                    }
                }
                let backend_state = val
                    .get("backend_state")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Starting")
                    .to_string();
                let message = val
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("已发起内置 Tailscale 登录")
                    .to_string();

                logger::log_entry(
                    LogLevel::Info,
                    LogComponent::Network,
                    "prismdesk::network",
                    format!(
                        "内置 {:?} 登录流程状态: already_logged_in={}, state={}, has_auth_url={}",
                        effective,
                        already,
                        backend_state,
                        auth_url.is_some()
                    ),
                );

                Ok(NetworkStartLoginResult {
                    provider: effective,
                    already_logged_in: already,
                    auth_url,
                    backend_state,
                    message,
                })
            })
            .await
            .map_err(|e| format!("启动内置登录任务异常: {e}"))?
        }
    }
}

#[cfg(windows)]
fn launch_net_daemon_tun_elevated_uac(
    exe: &std::path::Path,
    state_dir: &std::path::Path,
    control_url: Option<&str>,
) -> Result<(), String> {
    let ps = std::path::Path::new(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut arg_list = vec![
        "'--tun'".to_string(),
        "'--autostart'".to_string(),
        "'--state-dir'".to_string(),
        format!("'{}'", state_dir.to_string_lossy().replace('\'', "''")),
    ];
    if let Some(url) = control_url.map(str::trim).filter(|s| !s.is_empty()) {
        arg_list.push("'--control-url'".to_string());
        arg_list.push(format!("'{}'", url.replace('\'', "''")));
    }
    let exe_escaped = exe.to_string_lossy().replace('\'', "''");
    let script = format!(
        "Start-Process -FilePath '{exe_escaped}' -ArgumentList @({}) -Verb RunAs -WindowStyle Hidden",
        arg_list.join(",")
    );

    let mut cmd = Command::new(ps);
    cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    let out = cmd
        .output()
        .map_err(|e| format!("拉起管理员权限确认 (UAC) 失败: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            "管理员权限授权已取消或失败，无法启用 Wintun 整机虚拟网卡模式。".to_string()
        } else {
            format!("启用 Wintun 整机模式需要管理员权限：{stderr}")
        });
    }
    Ok(())
}

#[tauri::command]
pub async fn set_embedded_tun_mode(enabled: bool) -> Result<TailscaleStatus, String> {
    let cfg = config::get_config_snapshot();
    let control_url = if cfg.network_provider == NetworkProviderMode::Headscale {
        cfg.headscale_control_url.clone()
    } else {
        None
    };

    tokio::task::spawn_blocking(move || {
        let user_state_root = config::prismdesk_data_dir().join("tsnet-state");
        let seed_str = Some(user_state_root.to_string_lossy().to_string());

        if enabled {
            if is_official_tailscale_service_running_sync() {
                return Err(
                    "检测到官方 Tailscale 系统服务正在运行。为防止虚拟网卡与 100.64.0.0/10 路由冲突，请先退出/停止（或卸载）官方 Tailscale 后再开启整机虚拟网卡模式。"
                        .to_string(),
                );
            }
            let exe = find_net_daemon_exe().ok_or_else(|| {
                "未找到内置组网组件 prismdesk-net.exe，请先重新安装或构建 PrismDesk。"
                    .to_string()
            })?;
            if !has_wintun_dll_for_net_daemon() {
                return Err(
                    "未在程序目录找到官方签名 wintun.dll，无法创建 Wintun 整机虚拟网卡。"
                        .to_string(),
                );
            }

            // 1. Preferred: delegate to elevated PrismDeskService (zero UAC prompt, survives reboot!)
            match crate::host_ipc::try_delegate_embedded_tun_to_service_sync(
                true,
                control_url.clone(),
                seed_str,
                None,
            )? {
                Some(true) => {
                    // Verify/boot the Wintun engine synchronously so any OS router/Wintun error is
                    // surfaced immediately instead of leaving tun_active=false.
                    if let Err(err) = call_net_ipc(
                        "set_tun_mode",
                        Some(json!({
                            "enabled": true,
                            "control_url": control_url.clone().unwrap_or_default(),
                        })),
                    ) {
                        let _ = crate::host_ipc::try_delegate_embedded_tun_to_service_sync(
                            false,
                            control_url.clone(),
                            None,
                            None,
                        );
                        return Err(format!("启用 Wintun 整机虚拟网卡失败：{err}"));
                    }
                    logger::log_entry(
                        LogLevel::Info,
                        LogComponent::Network,
                        "prismdesk::network",
                        "已通过 PrismDeskService 系统服务启用 Wintun 整机虚拟网卡模式（免 UAC，支持开机自启）",
                    );
                }
                _ => {
                    // 2. Fallback: elevate prismdesk-net.exe --tun directly via UAC (dev / portable / client-only)
                    if is_net_daemon_running() {
                        let _ = call_net_ipc("shutdown", None);
                        let wait_dl = Instant::now() + Duration::from_secs(3);
                        while Instant::now() < wait_dl && is_net_daemon_running() {
                            std::thread::sleep(Duration::from_millis(80));
                        }
                    }
                    #[cfg(windows)]
                    {
                        launch_net_daemon_tun_elevated_uac(
                            &exe,
                            &user_state_root,
                            control_url.as_deref(),
                        )?;
                    }
                    let ready_dl = Instant::now() + Duration::from_secs(8);
                    let mut ready = false;
                    while Instant::now() < ready_dl {
                        if is_net_daemon_running() {
                            ready = true;
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(120));
                    }
                    if !ready {
                        return Err(
                            "已尝试以管理员权限启动 Wintun 整机虚拟网卡模式，但等待本地 IPC 超时。"
                                .to_string(),
                        );
                    }
                    // Ensure Wintun engine actually boots (even if no prior state existed yet)
                    let _ = call_net_ipc(
                        "set_tun_mode",
                        Some(json!({
                            "enabled": true,
                            "control_url": control_url.clone().unwrap_or_default(),
                        })),
                    )?;
                    logger::log_entry(
                        LogLevel::Info,
                        LogComponent::Network,
                        "prismdesk::network",
                        "已通过 UAC 提权启动 Wintun 整机虚拟网卡模式（支持全系统访问 NAS/SMB）",
                    );
                }
            }

            config::mutate_config(|c| {
                c.embedded_tun_mode = true;
                if matches!(
                    c.network_provider,
                    NetworkProviderMode::Auto
                        | NetworkProviderMode::SystemTailscale
                        | NetworkProviderMode::DirectLan
                ) {
                    c.network_provider = NetworkProviderMode::EmbeddedTsnet;
                }
            })?;
        } else {
            config::mutate_config(|c| {
                c.embedded_tun_mode = false;
            })?;

            let _ = crate::host_ipc::try_delegate_embedded_tun_to_service_sync(
                false,
                control_url.clone(),
                None,
                seed_str,
            );
            if is_net_daemon_running() {
                let _ = call_net_ipc("shutdown", None);
                let wait_dl = Instant::now() + Duration::from_secs(3);
                while Instant::now() < wait_dl && is_net_daemon_running() {
                    std::thread::sleep(Duration::from_millis(80));
                }
            }
            // Restore lightweight user-space tsnet immediately so user remains connected
            if find_net_daemon_exe().is_some()
                && has_persisted_embedded_state(control_url.as_deref())
            {
                let _ = ensure_net_daemon_running_sync(
                    control_url.as_deref(),
                    true,
                    cfg.allow_remote_control,
                );
            }
            logger::log_entry(
                LogLevel::Info,
                LogComponent::Network,
                "prismdesk::network",
                "已关闭 Wintun 整机虚拟网卡模式，已恢复应用隔离模式",
            );
        }

        Ok::<TailscaleStatus, String>(query_network_status_sync())
    })
    .await
    .map_err(|e| format!("切换 Wintun 整机虚拟网卡模式任务异常: {e}"))?
}

#[tauri::command]
pub async fn logout_network_account() -> Result<TailscaleStatus, String> {
    tokio::task::spawn_blocking(|| {
        if is_net_daemon_running() {
            call_net_ipc("logout", None)?;
            logger::log_entry(
                LogLevel::Info,
                LogComponent::Network,
                "prismdesk::network",
                "已退出内置 Tailscale 账号登录态",
            );
        }
        Ok::<TailscaleStatus, String>(query_network_status_sync())
    })
    .await
    .map_err(|e| format!("退出登录任务异常: {e}"))?
}

#[tauri::command]
pub async fn add_manual_lan_peer(
    hostname: String,
    ip: String,
    notes: Option<String>,
) -> Result<TailscaleStatus, String> {
    let clean_ip = ip.trim();
    if clean_ip.parse::<IpAddr>().is_err() {
        return Err(format!("无效的局域网 IP 地址：{clean_ip}"));
    }
    let clean_name = if hostname.trim().is_empty() {
        clean_ip.to_string()
    } else {
        hostname.trim().to_string()
    };
    let clean_notes = notes
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    config::mutate_config(|cfg| {
        cfg.manual_lan_peers
            .retain(|p| !p.ip.eq_ignore_ascii_case(clean_ip));
        cfg.manual_lan_peers.push(ManualLanPeer {
            id: format!("lan-{}", clean_ip.replace(['.', ':'], "-")),
            hostname: clean_name,
            ip: clean_ip.to_string(),
            notes: clean_notes,
        });
    })?;

    tokio::task::spawn_blocking(query_network_status_sync)
        .await
        .map_err(|e| format!("刷新设备列表失败: {e}"))
}

#[tauri::command]
pub async fn remove_manual_lan_peer(ip: String) -> Result<TailscaleStatus, String> {
    let target = ip.trim().to_string();
    config::mutate_config(|cfg| {
        cfg.manual_lan_peers
            .retain(|p| !p.ip.eq_ignore_ascii_case(&target));
    })?;

    tokio::task::spawn_blocking(query_network_status_sync)
        .await
        .map_err(|e| format!("刷新设备列表失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_headscale_control_urls() {
        assert_eq!(
            validate_headscale_url("https://hs.example.com/").unwrap(),
            "https://hs.example.com"
        );
        assert_eq!(
            validate_headscale_url("http://192.168.1.10:8080").unwrap(),
            "http://192.168.1.10:8080"
        );
        assert!(validate_headscale_url("").is_err());
        assert!(validate_headscale_url("hs.example.com").is_err());
        assert!(validate_headscale_url("https://hs.example.com --evil").is_err());
    }

    #[test]
    fn detects_tailscale_ips_accurately() {
        assert!(is_tailscale_ip_str("100.64.0.1"));
        assert!(is_tailscale_ip_str("100.127.255.254"));
        assert!(is_tailscale_ip_str("fd7a:115c:a1e0::1"));
        assert!(!is_tailscale_ip_str("192.168.1.20"));
        assert!(!is_tailscale_ip_str("127.0.0.1"));
    }

    #[test]
    fn direct_lan_status_includes_manual_peers_and_paired_flag() {
        let peers = vec![ManualLanPeer {
            id: "lan-192-168-1-88".into(),
            hostname: "Office-PC".into(),
            ip: "192.168.1.88".into(),
            notes: Some("千兆内网".into()),
        }];
        let status = query_direct_lan_status_sync(
            NetworkProviderMode::DirectLan,
            &peers,
            false,
            false,
            &["192.168.1.88".to_string()],
        );
        assert!(status.running);
        assert!(status.logged_in);
        assert_eq!(status.active_provider, NetworkProviderMode::DirectLan);
        assert_eq!(status.peers.len(), 1);
        assert_eq!(status.peers[0].hostname, "Office-PC");
        assert!(status.peers[0].paired);
        assert_eq!(status.backend_state.as_deref(), Some("Running"));
        assert!(!status.needs_login);
    }

    #[test]
    fn guards_userspace_daemon_spawn_when_service_tun_is_configured() {
        let mut cfg = crate::models::AppConfig::default();
        assert!(should_spawn_userspace_net_daemon(&cfg, false));
        assert!(!should_spawn_userspace_net_daemon(&cfg, true));

        cfg.embedded_tun_mode = true;
        assert!(!should_spawn_userspace_net_daemon(&cfg, false));
        assert!(!should_spawn_userspace_net_daemon(&cfg, true));

        let tmp = std::env::temp_dir().join(format!(
            "prismdesk-net-tun-cfg-test-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        assert!(!is_service_tun_configured_in(&tmp));
        std::fs::write(tmp.join("net-tun.json"), r#"{"enabled": true}"#).unwrap();
        assert!(is_service_tun_configured_in(&tmp));
        std::fs::write(tmp.join("net-tun.json"), r#"{"enabled": false}"#).unwrap();
        assert!(!is_service_tun_configured_in(&tmp));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn maps_daemon_backend_state_distinguishing_starting_from_needs_login() {
        let starting_payload: NetDaemonStatusPayload = serde_json::from_value(json!({
            "running": true,
            "logged_in": false,
            "needs_login": false,
            "backend_state": "Starting",
            "provider_mode": "embedded_tsnet",
            "tun_active": true,
            "tun_adapter_name": "PrismDesk"
        }))
        .unwrap();
        let starting = map_daemon_status_payload_to_tailscale_status(
            starting_payload,
            NetworkProviderMode::EmbeddedTsnet,
            None,
            false,
            false,
            &[],
            true,
        );
        assert!(starting.running);
        assert!(!starting.logged_in);
        assert!(!starting.needs_login);
        assert_eq!(starting.backend_state.as_deref(), Some("Starting"));

        let needs_login_payload: NetDaemonStatusPayload = serde_json::from_value(json!({
            "running": true,
            "logged_in": false,
            "needs_login": true,
            "backend_state": "NeedsLogin",
            "provider_mode": "embedded_tsnet"
        }))
        .unwrap();
        let needs_login = map_daemon_status_payload_to_tailscale_status(
            needs_login_payload,
            NetworkProviderMode::EmbeddedTsnet,
            None,
            false,
            false,
            &[],
            true,
        );
        assert!(needs_login.needs_login);
        assert_eq!(needs_login.backend_state.as_deref(), Some("NeedsLogin"));
    }

    #[test]
    fn validates_auth_browser_urls_and_formats_ipv6_socket_addrs() {
        assert!(validate_auth_browser_url("https://login.tailscale.com/a/123456").is_ok());
        assert!(validate_auth_browser_url("http://127.0.0.1:8080/register/abc").is_ok());
        assert!(validate_auth_browser_url("file:///C:/Windows/System32/calc.exe").is_err());
        assert!(validate_auth_browser_url(r"\\evil-server\share\payload.exe").is_err());
        assert!(validate_auth_browser_url("javascript:alert(1)").is_err());
        assert!(validate_auth_browser_url("https://login.tailscale.com/a/123 --evil").is_err());

        let v4 = format_socket_addr_for_host_port("192.168.1.50", 47989).unwrap();
        assert_eq!(v4.to_string(), "192.168.1.50:47989");
        let v6 = format_socket_addr_for_host_port("fd7a:115c:a1e0::1", 47989).unwrap();
        assert_eq!(v6.to_string(), "[fd7a:115c:a1e0::1]:47989");
        assert!(format_socket_addr_for_host_port("not-an-ip", 47989).is_err());
    }

    #[test]
    fn shutdown_net_daemon_is_strictly_fail_closed_for_service_tun() {
        let mut cfg = crate::models::AppConfig::default();

        // Confirmed user-space non-TUN daemon -> allowed to shut down on app exit
        assert!(should_shutdown_net_daemon_on_app_exit(&cfg, false, Some(false)));

        // Fail-closed when get_status fails (None) or TUN is active (Some(true))
        assert!(!should_shutdown_net_daemon_on_app_exit(&cfg, false, None));
        assert!(!should_shutdown_net_daemon_on_app_exit(&cfg, false, Some(true)));

        // Never shut down when service net-tun.json is enabled
        assert!(!should_shutdown_net_daemon_on_app_exit(&cfg, true, Some(false)));
        assert!(!should_shutdown_net_daemon_on_app_exit(&cfg, true, None));

        // Never shut down when prismdesk.json embedded_tun_mode is enabled
        cfg.embedded_tun_mode = true;
        assert!(!should_shutdown_net_daemon_on_app_exit(&cfg, false, Some(false)));
        assert!(!should_shutdown_net_daemon_on_app_exit(&cfg, true, Some(true)));
    }

    #[test]
    fn service_tun_grace_window_and_recovery_cooldown_prevent_infinite_spinner() {
        let t0 = Instant::now();
        let grace = Duration::from_secs(12);
        assert!(is_within_service_tun_grace_window(t0, t0, grace));
        assert!(is_within_service_tun_grace_window(
            t0,
            t0 + Duration::from_secs(11),
            grace
        ));
        assert!(!is_within_service_tun_grace_window(
            t0,
            t0 + Duration::from_secs(12),
            grace
        ));
        assert!(!is_within_service_tun_grace_window(
            t0,
            t0 + Duration::from_secs(60),
            grace
        ));

        let cooldown = Duration::from_secs(5);
        assert!(should_attempt_service_tun_recovery(None, t0, cooldown));
        assert!(!should_attempt_service_tun_recovery(
            Some(t0),
            t0 + Duration::from_secs(2),
            cooldown
        ));
        assert!(should_attempt_service_tun_recovery(
            Some(t0),
            t0 + Duration::from_secs(5),
            cooldown
        ));
    }
}
