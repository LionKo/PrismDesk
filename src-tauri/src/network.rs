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
    needs_approval: bool,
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
    if is_net_daemon_running() {
        let _ = call_net_ipc("shutdown", None);
    }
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

    // Auto-launch background daemon if user already signed in previously so devices appear immediately.
    if embedded_available && !is_net_daemon_running() && persisted {
        let cfg = config::get_config_snapshot();
        let _ = ensure_net_daemon_running_sync(control_url, true, cfg.allow_remote_control);
    }

    if !is_net_daemon_running() {
        return TailscaleStatus {
            installed: embedded_available,
            running: false,
            logged_in: false,
            needs_approval: false,
            unattended_enabled: Some(true),
            tailnet_name: None,
            self_node: None,
            peers: Vec::new(),
            error: Some(if embedded_available {
                "尚未登录内置 Tailscale，点击下方「使用 Tailscale 登录」即可免装外部软件一键接入。"
                    .to_string()
            } else {
                "未找到内置组网组件 prismdesk-net.exe，可切换为系统级 Tailscale 或局域网直连。"
                    .to_string()
            }),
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
        };
    }

    match call_net_ipc("get_status", None)
        .and_then(|val| serde_json::from_value::<NetDaemonStatusPayload>(val).map_err(|e| e.to_string()))
    {
        Ok(mut payload) => {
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
            }
        }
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
                && (is_net_daemon_running() || has_persisted_embedded_state(None))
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
        let addr_str = format!("{host_ip}:{port}");
        if let Ok(sock_addr) = addr_str.parse::<SocketAddr>() {
            match TcpStream::connect_timeout(&sock_addr, Duration::from_millis(1200)) {
                Ok(_) => {
                    reachable = true;
                    detail = format!("TCP {addr_str} connected");
                    break;
                }
                Err(e) => {
                    detail = format!("TCP {addr_str}: {e}");
                }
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
    let validated = tailscale::validate_tailscale_target(host_ip)?;
    let cfg = config::get_config_snapshot();
    let effective = resolve_effective_provider_sync(&cfg);

    match effective {
        NetworkProviderMode::EmbeddedTsnet | NetworkProviderMode::Headscale => {
            if !is_net_daemon_running() {
                return Err("内置 Tailscale 引擎尚未启动，请先登录。".to_string());
            }
            let val = call_net_ipc("ping_peer", Some(json!({ "target": validated })))?;
            let result: PingResult = serde_json::from_value(val)
                .map_err(|e| format!("解析内置 Ping 结果失败: {e}"))?;
            Ok(result)
        }
        NetworkProviderMode::DirectLan => Ok(ping_direct_lan_sync(&validated)),
        NetworkProviderMode::SystemTailscale | NetworkProviderMode::Auto => {
            let cli_path = tailscale::find_trusted_tailscale_cli().ok_or_else(|| {
                "未检测到系统级 Tailscale 可执行文件，无法执行 Tailscale Ping。".to_string()
            })?;
            let output = tailscale::run_command_with_timeout(
                &cli_path,
                &["ping", "--c", "1", "--timeout", "2s", &validated],
                Duration::from_secs(5),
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

    tokio::task::spawn_blocking(query_network_status_sync)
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

                let val = call_net_ipc(
                    "start_login",
                    Some(json!({
                        "control_url": control_url.unwrap_or_default(),
                        "auth_key": auth_key.unwrap_or_default(),
                        "open_browser": open_browser,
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
    }
}
