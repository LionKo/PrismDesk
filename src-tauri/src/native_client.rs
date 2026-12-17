//! Tauri IPC bridge for PrismDesk's Native Embedded Streaming Client (`prismdesk-client`).
//!
//! ZERO external `Moonlight.exe`, ZERO `portable.dat`, ZERO `Moonlight.ini`.
//! All streaming runs natively inside `PrismDesk.exe` using statically compiled
//! `moonlight-common-c`, Direct3D 11 + Media Foundation D3D11VA, WASAPI, and a native Win32 window.

use crate::config;
use crate::logger;
use crate::models::{
    ActiveSession, AppRole, ColorRangeMode, ConnectionType, LocalDisplayProfile, LogComponent,
    LogLevel, PairedHost, PairingSession, PairingStage, QualityPreset, QualityPresetId,
    RemotePowerResult, ShortcutItem, StreamLaunchOptions, StreamTelemetrySnapshot, VideoCodec,
    WindowMode,
};
use chrono::Utc;
use prismdesk_client::certs::{generate_pairing_pin, parse_pem_certificate, ClientIdentity};
use prismdesk_client::gamestream::{
    normalize_remote_power_delay, validate_host, validate_remote_power_action, GameStreamClient,
    GameStreamError, RemoteWallpaperResponse, DEFAULT_REMOTE_POWER_DELAY_SECS,
};
use prismdesk_client::session::{
    self, ClientCodec, NativeConnectRequest, NativeSessionInfo,
};
use prismdesk_client::window::StreamWindowMode;
use prismdesk_host::ipc::{HostStatusSnapshot, OutgoingSessionInfo};
use prismdesk_host::stream::{non_loopback_ips_match, normalize_peer_hostname};
use std::collections::HashMap;
use std::fs;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::thread;
use std::time::Duration;

mod route;
pub(crate) mod resume;
pub(crate) use route::spawn_idle_keepalive;

static LOG_SINK_INIT: Once = Once::new();
// moonlight-common-c has a single process-wide connection, including during retries.
static CONNECT_IN_PROGRESS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static ACTIVE_PAIRING: OnceLock<Mutex<Option<ActivePairingState>>> = OnceLock::new();
static ACTIVE_SESSION_META: OnceLock<Mutex<Option<ActiveSessionMeta>>> = OnceLock::new();
static TUNNEL_GEN_SEQ: AtomicU64 = AtomicU64::new(1);
static TUNNEL_HOST_GEN: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();

#[derive(Debug, Clone)]
struct ActiveSessionMeta {
    session_id: String,
    network_route: Option<ConnectionType>,
    host_ip: String,
    host_name: String,
    preset: QualityPresetId,
    bitrate_kbps: u32,
    transport_mode: String,
    color_range: ColorRangeMode,
    sharpness: u8,
}

fn session_meta_store() -> &'static Mutex<Option<ActiveSessionMeta>> {
    ACTIVE_SESSION_META.get_or_init(|| Mutex::new(None))
}

#[cfg(windows)]
mod win_display {
    use crate::models::LocalDisplayProfile;
    use std::ffi::c_void;

    const ENUM_CURRENT_SETTINGS: u32 = u32::MAX;
    const LOGPIXELSX: i32 = 88;
    const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    const MDT_EFFECTIVE_DPI: i32 = 0;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    pub(super) struct MonitorInfoExW {
        pub cb_size: u32,
        pub rc_monitor: Rect,
        pub rc_work: Rect,
        pub dw_flags: u32,
        pub sz_device: [u16; 32],
    }

    #[repr(C)]
    pub(super) struct DevModeW {
        pub dm_device_name: [u16; 32],
        pub dm_spec_version: u16,
        pub dm_driver_version: u16,
        pub dm_size: u16,
        pub dm_driver_extra: u16,
        pub dm_fields: u32,
        pub dm_position_x: i32,
        pub dm_position_y: i32,
        pub dm_display_orientation: u32,
        pub dm_display_fixed_output: u32,
        pub dm_color: i16,
        pub dm_duplex: i16,
        pub dm_y_resolution: i16,
        pub dm_tt_option: i16,
        pub dm_collate: i16,
        pub dm_form_name: [u16; 32],
        pub dm_log_pixels: u16,
        pub dm_bits_per_pel: u32,
        pub dm_pels_width: u32,
        pub dm_pels_height: u32,
        pub dm_display_flags: u32,
        pub dm_display_frequency: u32,
        pub dm_icm_method: u32,
        pub dm_icm_intent: u32,
        pub dm_media_type: u32,
        pub dm_dither_type: u32,
        pub dm_reserved1: u32,
        pub dm_reserved2: u32,
        pub dm_panning_width: u32,
        pub dm_panning_height: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn EnumDisplaySettingsW(
            lpsz_device_name: *const u16,
            i_mode_num: u32,
            lp_dev_mode: *mut DevModeW,
        ) -> i32;
        fn MonitorFromWindow(hwnd: *mut c_void, dw_flags: u32) -> *mut c_void;
        fn MonitorFromPoint(pt: Point, dw_flags: u32) -> *mut c_void;
        fn GetMonitorInfoW(hmonitor: *mut c_void, lpmi: *mut MonitorInfoExW) -> i32;
        fn IsWindow(hwnd: *mut c_void) -> i32;
        fn IsWindowVisible(hwnd: *mut c_void) -> i32;
        fn IsIconic(hwnd: *mut c_void) -> i32;
        fn GetDC(hwnd: *mut c_void) -> *mut c_void;
        fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn GetDeviceCaps(hdc: *mut c_void, index: i32) -> i32;
    }

    #[link(name = "shcore")]
    extern "system" {
        fn GetDpiForMonitor(
            hmonitor: *mut c_void,
            dpi_type: i32,
            dpi_x: *mut u32,
            dpi_y: *mut u32,
        ) -> i32;
    }

    fn utf16_cstr_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len]).trim().to_string()
    }

    pub fn probe_display_for_hwnd(hwnd_raw: Option<isize>) -> LocalDisplayProfile {
        let hmon = unsafe {
            let from_win = hwnd_raw
                .filter(|&raw| raw != 0)
                .map(|raw| raw as *mut c_void)
                .filter(|&h| IsWindow(h) != 0 && IsWindowVisible(h) != 0 && IsIconic(h) == 0)
                .map(|h| MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST))
                .filter(|m| !m.is_null());
            from_win.unwrap_or_else(|| MonitorFromPoint(Point { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY))
        };

        let mut mi_ex: MonitorInfoExW = unsafe { std::mem::zeroed() };
        mi_ex.cb_size = std::mem::size_of::<MonitorInfoExW>() as u32;
        let has_monitor_info =
            !hmon.is_null() && unsafe { GetMonitorInfoW(hmon, &mut mi_ex) != 0 };
        let monitor_device = if has_monitor_info {
            utf16_cstr_to_string(&mi_ex.sz_device)
        } else {
            String::new()
        };

        let mut dm: DevModeW = unsafe { std::mem::zeroed() };
        dm.dm_size = std::mem::size_of::<DevModeW>() as u16;
        let mut ok = if has_monitor_info && !monitor_device.is_empty() {
            unsafe {
                EnumDisplaySettingsW(mi_ex.sz_device.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm)
            }
        } else {
            0
        };
        if ok == 0 || dm.dm_pels_width < 640 || dm.dm_pels_height < 480 {
            dm = unsafe { std::mem::zeroed() };
            dm.dm_size = std::mem::size_of::<DevModeW>() as u16;
            ok = unsafe { EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut dm) };
        }

        let (width, height, refresh_hz, device_name) =
            if ok != 0 && dm.dm_pels_width >= 640 && dm.dm_pels_height >= 480 {
                let hz = if dm.dm_display_frequency >= 30 && dm.dm_display_frequency <= 360 {
                    dm.dm_display_frequency
                } else {
                    60
                };
                let dm_name = utf16_cstr_to_string(&dm.dm_device_name);
                let resolved_name = if !monitor_device.is_empty() {
                    monitor_device
                } else if !dm_name.is_empty() {
                    dm_name
                } else {
                    "Primary Display".to_string()
                };
                (
                    dm.dm_pels_width.clamp(640, 7680),
                    dm.dm_pels_height.clamp(480, 4320),
                    hz,
                    resolved_name,
                )
            } else {
                (2560, 1440, 60, "Primary Display".to_string())
            };

        let dpi_scale_percent = unsafe {
            let mut dpi_x = 0u32;
            let mut dpi_y = 0u32;
            let hr = if !hmon.is_null() {
                GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y)
            } else {
                -1
            };
            if hr == 0 && (96..=480).contains(&dpi_x) {
                ((dpi_x * 100) + 48) / 96
            } else {
                let hdc = GetDC(std::ptr::null_mut());
                if hdc.is_null() {
                    100
                } else {
                    let dpi = GetDeviceCaps(hdc, LOGPIXELSX);
                    ReleaseDC(std::ptr::null_mut(), hdc);
                    if (96..=480).contains(&dpi) {
                        ((dpi as u32 * 100) + 48) / 96
                    } else {
                        100
                    }
                }
            }
        };

        LocalDisplayProfile {
            width,
            height,
            refresh_hz,
            dpi_scale_percent,
            device_name,
        }
    }
}

pub fn probe_display_profile_for_hwnd(hwnd_raw: Option<isize>) -> LocalDisplayProfile {
    #[cfg(windows)]
    {
        win_display::probe_display_for_hwnd(hwnd_raw)
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd_raw;
        LocalDisplayProfile {
            width: 2560,
            height: 1440,
            refresh_hz: 60,
            dpi_scale_percent: 100,
            device_name: "Primary Display".to_string(),
        }
    }
}

pub fn probe_local_display_profile() -> LocalDisplayProfile {
    probe_display_profile_for_hwnd(None)
}

pub fn normalize_native_fps(refresh_hz: u32) -> u32 {
    if refresh_hz >= 140 {
        144
    } else if refresh_hz >= 115 {
        120
    } else if refresh_hz >= 85 {
        90
    } else {
        60
    }
}

fn webview_window_hwnd_raw(window: &tauri::WebviewWindow) -> Option<isize> {
    #[cfg(windows)]
    {
        window.hwnd().ok().map(|h| h.0 as isize)
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        None
    }
}

pub(crate) fn resolve_effective_stream_params(
    options: &StreamLaunchOptions,
    live_display: Option<&LocalDisplayProfile>,
) -> (u32, u32, u32, u32) {
    if options.match_local_display {
        if let Some(local) = live_display {
            let eff_width = local.width.clamp(1280, 3840);
            let eff_height = local.height.clamp(720, 2160);
            let live_fps = normalize_native_fps(local.refresh_hz);
            let geometry_changed = options.width != eff_width || options.height != eff_height;

            let eff_fps = if options.fps == 0
                || (geometry_changed && options.preset == QualityPresetId::NativeUltra)
            {
                live_fps
            } else {
                options.fps
            };

            let eff_bitrate = if options.preset == QualityPresetId::NativeUltra
                && (geometry_changed || options.fps != eff_fps)
            {
                let prev_recommended = recommended_bitrate_kbps(
                    options.width.max(1280),
                    options.height.max(720),
                    options.fps.max(60),
                );
                if options.bitrate_kbps == 0 || options.bitrate_kbps == prev_recommended {
                    recommended_bitrate_kbps(eff_width, eff_height, eff_fps)
                } else {
                    options.bitrate_kbps
                }
            } else {
                options.bitrate_kbps
            };

            return (eff_width, eff_height, eff_fps, eff_bitrate);
        }
    }

    let eff_width = if options.width == 0 {
        live_display.map(|d| d.width.clamp(1280, 3840)).unwrap_or(2560)
    } else {
        options.width
    };
    let eff_height = if options.height == 0 {
        live_display.map(|d| d.height.clamp(720, 2160)).unwrap_or(1440)
    } else {
        options.height
    };
    let eff_fps = if options.fps == 0 {
        live_display
            .map(|d| normalize_native_fps(d.refresh_hz))
            .unwrap_or(60)
    } else {
        options.fps
    };
    (eff_width, eff_height, eff_fps, options.bitrate_kbps)
}

pub fn recommended_bitrate_kbps(width: u32, height: u32, fps: u32) -> u32 {
    let pixels = (width as u64) * (height as u64);
    let base_60 = if pixels >= 3840 * 2160 {
        95_000
    } else if pixels >= 2560 * 1440 {
        50_000
    } else {
        30_000
    };
    let scaled = if fps >= 140 {
        (base_60 as f64 * 1.65) as u32
    } else if fps >= 110 {
        (base_60 as f64 * 1.45) as u32
    } else if fps >= 85 {
        (base_60 as f64 * 1.25) as u32
    } else {
        base_60
    };
    (((scaled + 500) / 1000) * 1000).clamp(15_000, 140_000)
}

#[tauri::command]
pub fn get_local_display_profile(window: tauri::WebviewWindow) -> Result<LocalDisplayProfile, String> {
    Ok(probe_display_profile_for_hwnd(webview_window_hwnd_raw(&window)))
}

struct ActivePairingState {
    session: PairingSession,
    cancelled: Arc<AtomicBool>,
}

fn pairing_store() -> &'static Mutex<Option<ActivePairingState>> {
    ACTIVE_PAIRING.get_or_init(|| Mutex::new(None))
}

/// Installs the unified `prismdesk-client` -> `crate::logger` log sink once.
pub fn ensure_client_log_sink() {
    LOG_SINK_INIT.call_once(|| {
        session::install_log_sink(Arc::new(|level_str, msg| {
            let level = match level_str {
                "trace" => LogLevel::Trace,
                "debug" => LogLevel::Debug,
                "warn" => LogLevel::Warn,
                "error" => LogLevel::Error,
                _ => LogLevel::Info,
            };
            logger::log_entry(level, LogComponent::Client, "prismdesk::client", msg);
        }));
    });
}

fn sanitize_host_filename(host: &str) -> String {
    host.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn pinned_host_cert_path(host_ip: &str) -> PathBuf {
    config::certs_dir_path()
        .join("hosts")
        .join(format!("{}.pem", sanitize_host_filename(host_ip)))
}

fn load_pinned_host_cert(host_ip: &str) -> Option<String> {
    let path = pinned_host_cert_path(host_ip);
    fs::read_to_string(path).ok()
}

fn save_pinned_host_cert(host_ip: &str, cert_pem: &str) -> Result<PathBuf, String> {
    let path = pinned_host_cert_path(host_ip);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建宿主证书目录失败 ({}): {e}", parent.display()))?;
    }
    fs::write(&path, cert_pem)
        .map_err(|e| format!("保存宿主证书失败 ({}): {e}", path.display()))?;
    Ok(path)
}

/// Returns true if `ip_str` is a Tailscale IPv4 (`100.64.0.0/10`) or IPv6 (`fd7a:115c:a1e0::/48`) address.
pub fn is_tailscale_ip(ip_str: &str) -> bool {
    match ip_str.trim().parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => {
            let octets = v4.octets();
            octets[0] == 100 && (octets[1] & 0b1100_0000) == 64
        }
        Ok(IpAddr::V6(v6)) => {
            let segs = v6.segments();
            segs[0] == 0xfd7a && segs[1] == 0x115c && segs[2] == 0xa1e0
        }
        Err(_) => false,
    }
}

fn local_client_hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "PrismDesk-Client".to_string())
}

fn normalize_cert_fingerprint(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("SHA256:")
        .or_else(|| trimmed.strip_prefix("sha256:"))
        .unwrap_or(trimmed);
    format!("SHA256:{}", stripped.to_ascii_uppercase())
}

fn is_transient_network_timeout(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    let is_auth_or_cert = lower.contains("invalidcertificate")
        || lower.contains("certificate")
        || lower.contains("unpaired")
        || lower.contains("not paired")
        || lower.contains("status 401")
        || lower.contains("status 403")
        || lower.contains("unauthorized")
        || lower.contains("forbidden");
    if is_auth_or_cert {
        return false;
    }
    let is_hard_refused = lower.contains("connection refused")
        || lower.contains("os error 10061")
        || lower.contains("os error 10065")
        || lower.contains("os error 10051");
    if is_hard_refused {
        return false;
    }

    lower.contains("os error 10060")
        || lower.contains("os error 10054")
        || lower.contains("timed out")
        || lower.contains("timedout")
        || lower.contains("wouldblock")
        || lower.contains("connection reset")
        || err.contains("超时")
        || err.contains("没有正确答复")
        || err.contains("连接尝试失败")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectFailureAction {
    WarmupRetry,
    AutopairRetry,
    Fail,
}

fn decide_connect_retry_action(
    err: &str,
    is_ts_peer: bool,
    did_autopair: bool,
) -> ConnectFailureAction {
    // A failed RTSP SETUP can surface only as -1. Manual cancellation is
    // reported separately by the client after closing the handshake window.
    if err == "建立原生串流通道失败：RTSP handshake (code=-1)" || is_transient_network_timeout(err) {
        return ConnectFailureAction::WarmupRetry;
    }
    if err.starts_with("建立原生串流通道失败：") {
        return ConnectFailureAction::Fail;
    }
    if !did_autopair && is_ts_peer && should_retry_with_autopair(err) {
        return ConnectFailureAction::AutopairRetry;
    }
    ConnectFailureAction::Fail
}

/// Returns `true` when we should run a bounded Disco warmup probe before opening TCP/mTLS
/// to a Tailscale peer. Skips ONLY when the peer is already confirmed both `Direct` AND
/// recently `active` (WireGuard traffic within ~2m), so idle peers with stale cached `CurAddr`
/// endpoints always wake up DERP / punch NAT before `TcpStream::connect_timeout`.
fn should_run_preconnect_disco_warmup(
    is_ts_peer: bool,
    known_link: Option<(ConnectionType, bool)>,
) -> bool {
    is_ts_peer && known_link != Some((ConnectionType::Direct, true))
}

fn should_retry_with_autopair(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    let is_loop_or_conflict = lower.contains("409")
        || lower.contains("loopback remote control blocked")
        || err.contains("禁止反向")
        || err.contains("禁止远控本机")
        || err.contains("正在远控本机");
    if is_loop_or_conflict {
        return false;
    }
    let is_unreachable = lower.contains("network/socket error: connect")
        || lower.contains("network/socket error: resolve")
        || lower.contains("connection refused")
        || lower.contains("timed out")
        || lower.contains("os error 10060")
        || lower.contains("os error 10061")
        || lower.contains("os error 10065")
        || lower.contains("os error 10051")
        || err.contains("连接尝试失败")
        || err.contains("没有正确答复")
        || err.contains("超时");
    if is_unreachable {
        return false;
    }
    lower.contains("certificate")
        || lower.contains("status 401")
        || lower.contains("unauthorized")
        || lower.contains("unpaired")
        || lower.contains("not paired")
}

fn tunnel_host_gen_map() -> &'static Mutex<HashMap<String, u64>> {
    TUNNEL_HOST_GEN.get_or_init(|| Mutex::new(HashMap::new()))
}

fn normalize_tunnel_host_key(host_ip: &str) -> String {
    host_ip.trim().to_ascii_lowercase()
}

fn bump_tunnel_gen(host_ip: &str) -> u64 {
    let next = TUNNEL_GEN_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    if let Ok(mut map) = tunnel_host_gen_map().lock() {
        map.insert(normalize_tunnel_host_key(host_ip), next);
    }
    next
}

fn current_tunnel_gen(host_ip: &str) -> u64 {
    tunnel_host_gen_map()
        .lock()
        .ok()
        .and_then(|map| map.get(&normalize_tunnel_host_key(host_ip)).copied())
        .unwrap_or(0)
}

fn is_host_session_active(host_ip: &str) -> bool {
    session::list_active_sessions()
        .iter()
        .any(|s| s.host_ip.eq_ignore_ascii_case(host_ip))
}

fn should_close_embedded_tunnel(
    host_ip: &str,
    expected_gen: Option<u64>,
    is_active_session: fn(&str) -> bool,
) -> bool {
    if is_active_session(host_ip) {
        return false;
    }
    if let Some(expected) = expected_gen {
        if current_tunnel_gen(host_ip) != expected {
            return false;
        }
    }
    true
}

struct EmbeddedTunnelGuard {
    host_ip: String,
    active: bool,
    expected_gen: Option<u64>,
    is_active_session: fn(&str) -> bool,
    on_close: fn(&str),
}

impl EmbeddedTunnelGuard {
    fn new(host_ip: String, via_embedded_tunnel: bool) -> Self {
        let gen = current_tunnel_gen(&host_ip);
        Self::with_hooks(
            host_ip,
            via_embedded_tunnel,
            Some(gen),
            is_host_session_active,
            crate::network::close_embedded_tunnel_if_open,
        )
    }

    fn new_for_gen(host_ip: String, via_embedded_tunnel: bool, expected_gen: u64) -> Self {
        Self::with_hooks(
            host_ip,
            via_embedded_tunnel,
            Some(expected_gen),
            is_host_session_active,
            crate::network::close_embedded_tunnel_if_open,
        )
    }

    fn with_hooks(
        host_ip: String,
        via_embedded_tunnel: bool,
        expected_gen: Option<u64>,
        is_active_session: fn(&str) -> bool,
        on_close: fn(&str),
    ) -> Self {
        Self {
            host_ip,
            active: via_embedded_tunnel,
            expected_gen,
            is_active_session,
            on_close,
        }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for EmbeddedTunnelGuard {
    fn drop(&mut self) {
        if self.active
            && should_close_embedded_tunnel(&self.host_ip, self.expected_gen, self.is_active_session)
        {
            (self.on_close)(&self.host_ip);
        }
    }
}

fn is_loopback_or_unspecified_target(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    match unbracketed.parse::<IpAddr>() {
        Ok(ip) => ip.is_loopback() || ip.is_unspecified(),
        Err(_) => false,
    }
}

/// Validates before any network handshake that connecting to `(target_ip, target_name)` will NOT:
/// 1. Connect to this machine itself (loopback or local Tailscale/LAN IP), OR
/// 2. Connect back to the machine currently remote-controlling this host (reverse loop -> dual blackout).
fn check_preconnect_loop_guard(
    target_ip: &str,
    target_name: &str,
    local_ips: &[String],
    host_snap: Option<&HostStatusSnapshot>,
) -> Result<(), String> {
    if is_loopback_or_unspecified_target(target_ip)
        || local_ips
            .iter()
            .any(|self_ip| non_loopback_ips_match(target_ip, self_ip))
    {
        return Err(
            "禁止远控本机：目标地址属于当前设备自身，自连会导致显示器黑屏死锁。".to_string(),
        );
    }

    if let Some(snap) = host_snap {
        if snap.active_client_count > 0 {
            if let Some(ref active) = snap.active_client {
                let ip_match = non_loopback_ips_match(target_ip, &active.client_ip);
                let name_match = match (
                    normalize_peer_hostname(target_name),
                    normalize_peer_hostname(&active.device_name),
                ) {
                    (Some(a), Some(b)) => a == b,
                    _ => false,
                };
                if ip_match || name_match {
                    let controller_label = if !active.device_name.trim().is_empty() {
                        format!("{} ({})", active.device_name.trim(), active.client_ip)
                    } else {
                        active.client_ip.clone()
                    };
                    return Err(format!(
                        "禁止反向远控：设备 {controller_label} 正在远控本机，反向连接会导致双方显示器黑屏死锁。请先断开当前远控会话。"
                    ));
                }
            }
        }
    }

    Ok(())
}

fn collect_active_outgoing_sessions_for_host() -> Vec<OutgoingSessionInfo> {
    session::list_active_sessions()
        .into_iter()
        .map(|s| OutgoingSessionInfo {
            target_ip: s.host_ip,
            target_name: s.host_name,
            target_unique_id: s.server_unique_id,
        })
        .collect()
}

fn sync_active_outgoing_sessions_to_host() {
    crate::host_ipc::sync_outgoing_sessions_to_host_sync(
        collect_active_outgoing_sessions_for_host(),
    );
}

struct PendingOutgoingSessionGuard {
    active: bool,
}

impl PendingOutgoingSessionGuard {
    fn register_pending(target_ip: &str, target_name: &str) -> Self {
        let mut sessions = collect_active_outgoing_sessions_for_host();
        if !sessions
            .iter()
            .any(|s| s.target_ip.eq_ignore_ascii_case(target_ip))
        {
            sessions.push(OutgoingSessionInfo {
                target_ip: target_ip.to_string(),
                target_name: target_name.to_string(),
                target_unique_id: String::new(),
            });
        }
        crate::host_ipc::sync_outgoing_sessions_to_host_sync(sessions);
        Self { active: true }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for PendingOutgoingSessionGuard {
    fn drop(&mut self) {
        if self.active {
            sync_active_outgoing_sessions_to_host();
        }
    }
}

fn spawn_session_lifecycle_reaper(host_ip: String, via_embedded_tunnel: bool, expected_gen: u64) {
    let _ = thread::Builder::new()
        .name("prismdesk-session-reaper".to_string())
        .spawn(move || {
            loop {
                thread::sleep(Duration::from_millis(500));
                if current_tunnel_gen(&host_ip) != expected_gen {
                    // A newer connection attempt for this host took ownership of lifecycle tracking.
                    break;
                }
                if !is_host_session_active(&host_ip) {
                    if should_close_embedded_tunnel(
                        &host_ip,
                        Some(expected_gen),
                        is_host_session_active,
                    ) {
                        if via_embedded_tunnel {
                            crate::network::close_embedded_tunnel_if_open(&host_ip);
                        }
                        if let Ok(mut slot) = session_meta_store().lock() {
                            if slot
                                .as_ref()
                                .is_some_and(|m| m.host_ip.eq_ignore_ascii_case(&host_ip))
                            {
                                *slot = None;
                            }
                        }
                        sync_active_outgoing_sessions_to_host();
                    }
                    break;
                }
            }
        });
}

fn attempt_tailscale_autopair(
    host_ip: &str,
    fallback_host_name: &str,
    identity: ClientIdentity,
) -> Result<(String, String), String> {
    let ep = crate::network::resolve_transport_endpoint_sync(host_ip)?;
    let mut tunnel_guard = EmbeddedTunnelGuard::new(host_ip.to_string(), ep.via_embedded_tunnel);
    let mut client = GameStreamClient::new(
        &ep.transport_host,
        ep.http_port,
        ep.https_port,
        identity,
        None,
    )
    .map_err(|e| format!("初始化免 PIN 自动配对客户端失败: {e}"))?;

    let client_name = local_client_hostname();
    match client.try_prismdesk_autopair(&client_name) {
        Ok(result) => {
            save_pinned_host_cert(host_ip, &result.server_cert_pem)?;

            let app_names = client
                .get_app_list()
                .ok()
                .map(|apps| apps.into_iter().map(|a| a.title).collect::<Vec<_>>())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| vec!["Desktop".to_string()]);

            let resolved_host_name = if result.host_name.trim().is_empty() {
                fallback_host_name.to_string()
            } else {
                result.host_name.trim().to_string()
            };

            let paired = PairedHost {
                host_ip: host_ip.to_string(),
                host_name: resolved_host_name.clone(),
                cert_fingerprint: normalize_cert_fingerprint(&result.server_cert_fingerprint),
                paired_at: Utc::now().to_rfc3339(),
                role: AppRole::Host,
                app_names,
            };

            config::upsert_paired_host(paired)
                .map_err(|e| format!("免 PIN 自动配对成功但写入 prismdesk.json 失败: {e}"))?;

            logger::log_entry(
                LogLevel::Info,
                LogComponent::Client,
                "prismdesk::autopair",
                format!(
                    "Tailscale 同账号免 PIN 自动配对成功 -> {} ({})",
                    resolved_host_name, host_ip
                ),
            );

            tunnel_guard.disarm();
            Ok((result.server_cert_pem, resolved_host_name))
        }
        Err(err) => {
            logger::log_entry(
                LogLevel::Warn,
                LogComponent::Client,
                "prismdesk::autopair",
                format!(
                    "Tailscale 同账号免 PIN 自动配对失败 ({}): {}",
                    host_ip, err
                ),
            );
            let friendly = match err {
                GameStreamError::Protocol(reason) => format!(
                    "无法完成 Tailscale 同账号免 PIN 自动配对（{reason}）。若目标设备属于其他账号、已关闭「同账号免 PIN」或运行第三方宿主，请点击设备卡片上的「PIN 配对」完成手动配对。"
                ),
                GameStreamError::Network(_) | GameStreamError::Tls(_) => format!(
                    "免 PIN 自动配对连接失败（{err}）。请确认目标设备已启动 PrismDesk 被控服务，或点击「PIN 配对」完成手动配对。"
                ),
                other => format!(
                    "免 PIN 自动配对失败（{other}），请点击设备卡片上的「PIN 配对」完成手动配对。"
                ),
            };
            Err(friendly)
        }
    }
}

fn ensure_client_identity() -> Result<ClientIdentity, String> {
    let certs_dir = config::certs_dir_path();
    let identity = ClientIdentity::load_or_generate_in(&certs_dir)
        .map_err(|e| format!("初始化 PrismDesk 客户端证书失败: {e}"))?;

    let cert_path_str = certs_dir.join("client.pem").to_string_lossy().to_string();
    let key_path_str = certs_dir.join("client.key").to_string_lossy().to_string();
    let cfg = config::get_config_snapshot();
    if cfg.client_cert_path.as_deref() != Some(cert_path_str.as_str())
        || cfg.client_key_path.as_deref() != Some(key_path_str.as_str())
    {
        let _ = config::mutate_config(|c| {
            c.client_cert_path = Some(cert_path_str);
            c.client_key_path = Some(key_path_str);
        });
    }

    Ok(identity)
}

fn validate_app_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok("Desktop".to_string());
    }
    if trimmed.len() > 128 {
        return Err("远端应用名称过长（上限 128 字符）".to_string());
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err("远端应用名称包含非法控制字符".to_string());
    }
    Ok(trimmed.to_string())
}

fn map_codec_to_client(codec: VideoCodec) -> ClientCodec {
    match codec {
        VideoCodec::Hevc => ClientCodec::Hevc,
        VideoCodec::H264 => ClientCodec::H264,
    }
}

fn map_codec_from_client(codec: ClientCodec) -> VideoCodec {
    match codec {
        ClientCodec::Hevc => VideoCodec::Hevc,
        ClientCodec::H264 => VideoCodec::H264,
    }
}

fn map_window_mode(mode: WindowMode) -> StreamWindowMode {
    match mode {
        WindowMode::Windowed => StreamWindowMode::Windowed,
        WindowMode::Borderless => StreamWindowMode::Borderless,
        WindowMode::Fullscreen => StreamWindowMode::Fullscreen,
    }
}

fn infer_preset(info: &NativeSessionInfo) -> QualityPresetId {
    if info.width >= 3840 || info.height >= 2160 {
        QualityPresetId::Ultra4k60
    } else if info.fps >= 140 {
        QualityPresetId::EsportsLowLatency
    } else if info.height <= 1080 {
        QualityPresetId::Saver1080p
    } else if info.fps >= 100 {
        QualityPresetId::Smooth1440p120
    } else {
        QualityPresetId::Office1440p60
    }
}

fn to_active_session(info: NativeSessionInfo, preset_override: Option<QualityPresetId>) -> ActiveSession {
    let meta = session_meta_store()
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .filter(|m| m.session_id == info.session_id);
    let preset = preset_override
        .or_else(|| meta.as_ref().map(|m| m.preset))
        .unwrap_or_else(|| infer_preset(&info));
    ActiveSession {
        network_route: meta.as_ref().and_then(|m| m.network_route),
        session_id: info.session_id,
        host_ip: info.host_ip,
        host_name: info.host_name,
        app_name: info.app_name,
        preset,
        started_at: info.started_at,
        codec: map_codec_from_client(info.codec),
        width: info.width,
        height: info.height,
        fps: info.fps,
        native_embedded: true,
        bitrate_kbps: meta.as_ref().map(|m| m.bitrate_kbps).unwrap_or(0),
        transport_mode: meta
            .as_ref()
            .map(|m| m.transport_mode.clone())
            .unwrap_or_else(|| "direct".to_string()),
        color_range: meta
            .as_ref()
            .map(|m| m.color_range)
            .unwrap_or(ColorRangeMode::Limited),
        sharpness: meta.as_ref().map(|m| m.sharpness).unwrap_or(0),
    }
}

#[tauri::command]
pub async fn connect_native_session(
    window: tauri::WebviewWindow,
    options: StreamLaunchOptions,
) -> Result<ActiveSession, String> {
    resume::cancel_update_reconnect();
    let _attempt = CONNECT_IN_PROGRESS
        .try_lock()
        .map_err(|_| "正在建立另一个串流连接，请稍后再试。".to_string())?;
    ensure_client_log_sink();
    let target_hwnd = webview_window_hwnd_raw(&window);
    let target_ip = options.host_ip.trim().to_string();
    let target_name = if options.host_name.trim().is_empty() {
        target_ip.clone()
    } else {
        options.host_name.trim().to_string()
    };

    let generation = resume::generation();
    match connect_native_session_inner(options.clone(), target_hwnd, None, false).await {
        Ok(session) => {
            resume::watch(window, options, &session, generation);
            Ok(session)
        },
        Err(err) => {
            logger::log_entry(
                LogLevel::Error,
                LogComponent::Client,
                "prismdesk::native_client",
                format!("连接 {} ({}) 失败: {}", target_name, target_ip, err),
            );
            Err(err)
        }
    }
}

async fn connect_native_session_inner(
    options: StreamLaunchOptions,
    target_hwnd: Option<isize>,
    resume_pin: Option<&str>,
    recovering_video: bool,
) -> Result<ActiveSession, String> {
    let host_ip = validate_host(&options.host_ip).map_err(|e| format!("目标地址非法: {e}"))?;
    let app_name = validate_app_name(&options.app_name)?;
    let local_display = if options.match_local_display
        || options.width == 0
        || options.height == 0
        || options.fps == 0
    {
        Some(probe_display_profile_for_hwnd(target_hwnd))
    } else {
        None
    };
    let (eff_width, eff_height, eff_fps, eff_bitrate) =
        resolve_effective_stream_params(&options, local_display.as_ref());
    if options.match_local_display
        && (eff_width != options.width
            || eff_height != options.height
            || eff_fps != options.fps
            || eff_bitrate != options.bitrate_kbps)
    {
        if let Some(ref d) = local_display {
            logger::log_entry(
                LogLevel::Info,
                LogComponent::Client,
                "prismdesk::native_client",
                format!(
                    "实时匹配本机显示器 {}: 前端传入 {}x{} @{}fps ({}kbps) -> 修正为 {}x{} @{}fps ({}kbps)",
                    d.device_name,
                    options.width,
                    options.height,
                    options.fps,
                    options.bitrate_kbps,
                    eff_width,
                    eff_height,
                    eff_fps,
                    eff_bitrate
                ),
            );
        }
    }
    let eff_sharpness = options.sharpness.min(100);
    let color_range_full = options.color_range == ColorRangeMode::Full;

    if !(320..=7680).contains(&eff_width) || !(240..=4320).contains(&eff_height) {
        return Err(format!(
            "分辨率超出支持范围: {}x{}",
            eff_width, eff_height
        ));
    }
    if !(15..=240).contains(&eff_fps) {
        return Err(format!("帧率超出支持范围: {}fps", eff_fps));
    }
    if !(500..=150_000).contains(&eff_bitrate) {
        return Err(format!("码率超出支持范围: {}kbps", eff_bitrate));
    }

    let identity = ensure_client_identity()?;
    let is_ts_peer = is_tailscale_ip(&host_ip);
    let mut pinned_cert = load_pinned_host_cert(&host_ip)
        .filter(|pem| !pem.trim().is_empty() && parse_pem_certificate(pem).is_ok());
    let has_valid_pair = config::is_host_paired_in_config(&host_ip) && pinned_cert.is_some();
    if resume_pin.is_some() && (!has_valid_pair || pinned_cert.as_deref() != resume_pin) {
        return Err("配对信息已变化，已取消自动重连".into());
    }
    let mut host_name = if options.host_name.trim().is_empty() {
        host_ip.clone()
    } else {
        options.host_name.trim().to_string()
    };

    // Pre-connect self & reverse-control loop guard: query local known IPs and local host IPC
    // snapshot BEFORE opening any network tunnel, autopair, or stream session.
    let (local_known_ips, local_host_snap) = tokio::task::spawn_blocking(|| {
        (
            crate::network::query_local_known_ips_sync(),
            crate::host_ipc::query_host_status_snapshot_sync(),
        )
    })
    .await
    .map_err(|e| format!("查询本机远控状态任务异常: {e}"))?;

    check_preconnect_loop_guard(
        &host_ip,
        &host_name,
        &local_known_ips,
        local_host_snap.as_ref(),
    )?;

    let local_host_unique_id = local_host_snap
        .as_ref()
        .map(|s| s.host_unique_id.trim().to_string())
        .filter(|s| !s.is_empty());
    let upstream_origin_hosts = local_host_snap
        .as_ref()
        .filter(|s| s.active_client_count > 0)
        .and_then(|s| s.active_client.as_ref())
        .map(|c| c.origin_hosts.clone())
        .unwrap_or_default();

    let mut lan_ip = if is_ts_peer && has_valid_pair {
        route::verified_lan(&host_ip, &local_known_ips, &identity, pinned_cert.as_deref()).await
    } else {
        None
    };
    let mut network_route = if let Some(ref ip) = lan_ip {
        check_preconnect_loop_guard(ip, &host_name, &local_known_ips, local_host_snap.as_ref())?;
        ConnectionType::Direct
    } else if is_ts_peer {
        route::warmup(&host_ip, false).await
    } else {
        ConnectionType::Direct
    };

    let mut did_autopair = false;
    if !has_valid_pair && is_ts_peer {
        logger::log_entry(
            LogLevel::Info,
            LogComponent::Client,
            "prismdesk::autopair",
            format!(
                "检测到未配对的 Tailscale 设备，正在尝试同账号免 PIN 自动配对 -> {} ({})",
                host_name, host_ip
            ),
        );
        let ap_ip = host_ip.clone();
        let ap_name = host_name.clone();
        let ap_id = identity.clone();
        let (new_pem, resolved_name) =
            tokio::task::spawn_blocking(move || attempt_tailscale_autopair(&ap_ip, &ap_name, ap_id))
                .await
                .map_err(|e| format!("执行免 PIN 自动配对任务异常: {e}"))??;
        pinned_cert = Some(new_pem);
        host_name = resolved_name;
        did_autopair = true;
    }

    let connect_gen = bump_tunnel_gen(&host_ip);
    let ep_host_ip = lan_ip.clone().unwrap_or_else(|| host_ip.clone());
    let mut endpoint = tokio::task::spawn_blocking(move || {
        crate::network::resolve_transport_endpoint_sync(&ep_host_ip)
    })
    .await
    .map_err(|e| format!("解析网络隧道任务异常: {e}"))??;
    let mut connect_tunnel_guard =
        EmbeddedTunnelGuard::new_for_gen(host_ip.clone(), endpoint.via_embedded_tunnel, connect_gen);

    let transport_mode = |lan: bool, tunnel: bool| {
        if lan { "lan" } else if tunnel { "embedded_tunnel" } else { "direct" }
    };

    let mut req = NativeConnectRequest {
        allow_video_recovery: resume_pin.is_none(),
        initial_derp: network_route == ConnectionType::Derp,
        host_ip: endpoint.transport_host.clone(),
        logical_host_ip: Some(host_ip.clone()),
        host_name: host_name.clone(),
        app_name: app_name.clone(),
        http_port: endpoint.http_port,
        https_port: endpoint.https_port,
        rtsp_port_override: endpoint.rtsp_port_override,
        pinned_server_cert_pem: pinned_cert,
        certs_dir: config::certs_dir_path(),
        width: eff_width,
        height: eff_height,
        fps: eff_fps,
        bitrate_kbps: eff_bitrate,
        codec: map_codec_to_client(options.codec),
        hdr: options.hdr,
        yuv444: options.yuv444,
        vsync: options.vsync,
        frame_pacing: options.frame_pacing,
        window_mode: map_window_mode(options.window_mode),
        capture_sys_keys: options.capture_sys_keys,
        dark_mode: crate::current_app_dark_mode(),
        color_range_full,
        sharpness: eff_sharpness,
        low_latency_mode: options.low_latency_mode,
        show_perf_hud: options.show_perf_hud,
        absolute_mouse: options.absolute_mouse,
        local_host_unique_id,
        origin_hosts: upstream_origin_hosts,
        target_monitor_hwnd: target_hwnd,
    };

    // Register this outgoing target with local PrismDeskService BEFORE /launch so even during
    // handshake (or if the remote runs an older client), reverse-loop /launch requests are rejected.
    let reg_ip = host_ip.clone();
    let reg_name = host_name.clone();
    let mut pending_outgoing_guard = tokio::task::spawn_blocking(move || {
        PendingOutgoingSessionGuard::register_pending(&reg_ip, &reg_name)
    })
    .await
    .map_err(|e| format!("登记本机传出会话状态异常: {e}"))?;

    logger::log_entry(
        LogLevel::Info,
        LogComponent::Client,
        "prismdesk::native_client",
        format!(
            "启动内置原生串流窗口 -> {} ({}) [{}x{} @{}fps, {}kbps, {:?}, range={}, sharp={}, low_lat={}, transport={}]",
            host_name,
            host_ip,
            eff_width,
            eff_height,
            eff_fps,
            eff_bitrate,
            options.codec,
            if color_range_full { "full" } else { "limited" },
            eff_sharpness,
            options.low_latency_mode,
            transport_mode(lan_ip.is_some(), endpoint.via_embedded_tunnel),
        ),
    );

    let preset = options.preset;
    let first_req = req.clone();
    let mut attempt = tokio::task::spawn_blocking(move || session::start_native_session(first_req))
        .await
        .map_err(|e| format!("启动串流任务异常: {e}"))?;

    if let Err(ref first_err) = attempt {
        if !recovering_video && (decide_connect_retry_action(first_err, is_ts_peer, did_autopair)
            == ConnectFailureAction::WarmupRetry
            || (lan_ip.is_some() && route::lan_unavailable(first_err)))
        {
            logger::log_entry(
                LogLevel::Warn,
                LogComponent::Client,
                "prismdesk::native_client",
                format!(
                    "初次连接 {} ({}) 遇到网络或握手错误（{}），正在自动重试一次...",
                    host_name, host_ip, first_err
                ),
            );
            // Let the host release sockets from a partially completed SETUP.
            tokio::time::sleep(Duration::from_millis(500)).await;
            if is_ts_peer {
                lan_ip = None;
                network_route = route::warmup(&host_ip, true).await;
                // The sidecar may have restarted, invalidating all loopback ports.
                let target = host_ip.clone();
                endpoint = tokio::task::spawn_blocking(move || {
                    crate::network::resolve_transport_endpoint_sync(&target)
                }).await.map_err(|e| format!("重新解析网络隧道失败: {e}"))??;
                connect_tunnel_guard.active = endpoint.via_embedded_tunnel;
                req.host_ip = endpoint.transport_host.clone();
                req.http_port = endpoint.http_port;
                req.https_port = endpoint.https_port;
                req.rtsp_port_override = endpoint.rtsp_port_override;
                req.initial_derp = network_route == ConnectionType::Derp;
            }
            let retry_req = req.clone();
            attempt = tokio::task::spawn_blocking(move || session::start_native_session(retry_req))
                .await
                .map_err(|e| format!("重试启动串流任务异常: {e}"))?;
        }
    }

    let info = match attempt {
        Ok(session_info) => session_info,
        Err(first_err)
            if resume_pin.is_none() && lan_ip.is_none() && decide_connect_retry_action(&first_err, is_ts_peer, did_autopair)
                == ConnectFailureAction::AutopairRetry =>
        {
            logger::log_entry(
                LogLevel::Warn,
                LogComponent::Client,
                "prismdesk::autopair",
                format!(
                    "已缓存证书连接 {} ({}) 失败（{}），正在通过 Tailscale 同账号免 PIN 自动重新配对并重连...",
                    host_name, host_ip, first_err
                ),
            );
            let ap_ip = host_ip.clone();
            let ap_name = host_name.clone();
            let ap_id = identity.clone();
            match tokio::task::spawn_blocking(move || {
                attempt_tailscale_autopair(&ap_ip, &ap_name, ap_id)
            })
            .await
            .map_err(|e| format!("执行免 PIN 重新配对任务异常: {e}"))?
            {
                Ok((new_pem, resolved_name)) => {
                    req.pinned_server_cert_pem = Some(new_pem);
                    req.host_name = resolved_name;
                    let retry = req.clone();
                    tokio::task::spawn_blocking(move || session::start_native_session(retry))
                        .await
                        .map_err(|e| format!("重连串流任务异常: {e}"))??
                }
                Err(autopair_err) => {
                    return Err(format!("{autopair_err}（原连接错误：{first_err}）"));
                }
            }
        }
        Err(first_err) => return Err(first_err),
    };

    connect_tunnel_guard.disarm();
    pending_outgoing_guard.disarm();
    tokio::task::spawn_blocking(sync_active_outgoing_sessions_to_host)
        .await
        .ok();
    spawn_session_lifecycle_reaper(host_ip.clone(), endpoint.via_embedded_tunnel, connect_gen);

    if let Ok(mut slot) = session_meta_store().lock() {
        *slot = Some(ActiveSessionMeta {
            session_id: info.session_id.clone(),
            network_route: is_ts_peer.then_some(network_route),
            host_ip: host_ip.clone(),
            host_name: info.host_name.clone(),
            preset,
            bitrate_kbps: eff_bitrate,
            transport_mode: transport_mode(lan_ip.is_some(), endpoint.via_embedded_tunnel).into(),
            color_range: options.color_range,
            sharpness: eff_sharpness,
        });
    }

    if is_ts_peer && lan_ip.is_none() {
        route::monitor(&info, &req, identity, network_route);
    }
    let _ = config::record_recent_host(&host_ip);
    Ok(to_active_session(info, Some(preset)))
}

#[tauri::command]
pub async fn disconnect_native_session(host_ip: String) -> Result<bool, String> {
    resume::cancel_update_reconnect();
    ensure_client_log_sink();
    let target = validate_host(&host_ip).map_err(|e| format!("目标地址非法: {e}"))?;
    let target_for_log = target.clone();
    let target_for_tunnel = target.clone();
    let stopped = tokio::task::spawn_blocking(move || {
        let res = session::disconnect_local_session(&target);
        crate::network::close_embedded_tunnel_if_open(&target_for_tunnel);
        sync_active_outgoing_sessions_to_host();
        res
    })
    .await
    .map_err(|e| format!("断开本地串流会话任务异常: {e}"))?;
    if let Ok(mut slot) = session_meta_store().lock() {
        if slot
            .as_ref()
            .is_some_and(|m| m.host_ip.eq_ignore_ascii_case(&target_for_log))
        {
            *slot = None;
        }
    }
    logger::log_entry(
        LogLevel::Info,
        LogComponent::Client,
        "prismdesk::native_client",
        format!(
            "本地安全断开会话 {}（stopped={}，已清理本地隧道且未向远端发送 /cancel）",
            target_for_log, stopped
        ),
    );
    Ok(stopped)
}

#[tauri::command]
pub fn get_active_sessions() -> Result<Vec<ActiveSession>, String> {
    let sessions = session::list_active_sessions()
        .into_iter()
        .map(|s| to_active_session(s, None))
        .collect();
    Ok(sessions)
}

#[tauri::command]
pub fn get_session_telemetry() -> Result<Option<StreamTelemetrySnapshot>, String> {
    let Some(snap) = prismdesk_client::get_active_session_telemetry() else {
        return Ok(None);
    };
    let active_info = session::list_active_sessions().into_iter().next();
    let meta = session_meta_store().lock().ok().and_then(|g| g.clone());
    let host_ip = active_info
        .as_ref()
        .map(|a| a.host_ip.clone())
        .or_else(|| meta.as_ref().map(|m| m.host_ip.clone()))
        .unwrap_or_default();
    let host_name = active_info
        .as_ref()
        .map(|a| a.host_name.clone())
        .or_else(|| meta.as_ref().map(|m| m.host_name.clone()))
        .unwrap_or_else(|| host_ip.clone());
    let transport_mode = meta
        .as_ref()
        .map(|m| m.transport_mode.clone())
        .unwrap_or_else(|| "direct".to_string());

    Ok(Some(StreamTelemetrySnapshot {
        host_ip,
        host_name,
        live_fps: snap.live_fps,
        rtt_ms: snap.rtt_ms,
        host_processing_ms: snap.host_processing_ms,
        queue_ms: snap.queue_ms,
        decode_ms: snap.decode_ms,
        render_ms: snap.render_ms,
        pending_frames: snap.pending_frames,
        received_bitrate_kbps: snap.received_bitrate_kbps,
        frames_decoded: snap.frames_decoded,
        frames_rendered: snap.frames_rendered,
        frames_skipped_present: snap.frames_skipped_present,
        frames_dropped: snap.frames_dropped,
        rtp_packets_lost: snap.rtp_packets_lost,
        codec_label: snap.codec_label,
        color_range_full: snap.color_range_full,
        sharpness: snap.sharpness,
        hardware_accelerated: snap.hardware_accelerated,
        transport_mode,
    }))
}

fn format_remote_power_error(host_ip: &str, err: GameStreamError) -> String {
    match err {
        GameStreamError::Http {
            status: 401 | 403,
            message,
        } => format!(
            "目标主机 {host_ip} 拒绝了远程电源请求（未配对或证书未授权：{message}），请先完成设备配对。"
        ),
        GameStreamError::Http { status: 404, .. } => format!(
            "目标主机 {host_ip} 不支持远程电源接口（请确认目标设备运行最新版本的 PrismDesk 被控服务）。"
        ),
        GameStreamError::Http { status, message } => {
            format!("目标主机 {host_ip} 返回错误（HTTP {status}）：{message}")
        }
        GameStreamError::Tls(detail) => format!(
            "与目标主机 {host_ip} 建立 mTLS 安全连接失败（{detail}），请检查证书配对状态或重新配对。"
        ),
        GameStreamError::Network(detail) => format!(
            "无法连接目标主机 {host_ip}（{detail}），请确认目标设备在线且 PrismDesk 被控服务正在运行。"
        ),
        other => format!("向目标主机 {host_ip} 发送远程电源指令失败：{other}"),
    }
}

#[tauri::command]
pub async fn remote_power_action(
    host_ip: String,
    action: String,
) -> Result<RemotePowerResult, String> {
    ensure_client_log_sink();

    let target_ip = validate_host(&host_ip).map_err(|e| format!("目标主机地址非法: {e}"))?;
    let canonical_action =
        validate_remote_power_action(&action).map_err(|e| format!("不支持的远程电源操作: {e}"))?;
    let delay_secs =
        normalize_remote_power_delay(canonical_action, DEFAULT_REMOTE_POWER_DELAY_SECS);

    let identity = ensure_client_identity()?;
    let pinned_cert = load_pinned_host_cert(&target_ip)
        .filter(|pem| !pem.trim().is_empty() && parse_pem_certificate(pem).is_ok());

    logger::log_entry(
        LogLevel::Info,
        LogComponent::Client,
        "prismdesk::power",
        format!(
            "发起远程电源操作 -> {} (action={}, delay={}s)",
            target_ip, canonical_action, delay_secs
        ),
    );

    let req_ip = target_ip.clone();
    let req_action = canonical_action.to_string();
    let resp = tokio::task::spawn_blocking(move || {
        let ep = crate::network::resolve_transport_endpoint_sync(&req_ip)?;
        let _tunnel_guard = EmbeddedTunnelGuard::new(req_ip.clone(), ep.via_embedded_tunnel);
        let client = GameStreamClient::new(
            &ep.transport_host,
            ep.http_port,
            ep.https_port,
            identity,
            pinned_cert.as_deref(),
        )
        .map_err(|e| format_remote_power_error(&req_ip, e))?;
        client
            .remote_power_action(&req_action, delay_secs)
            .map_err(|e| format_remote_power_error(&req_ip, e))
    })
    .await
    .map_err(|e| format!("执行远程电源操作任务异常: {e}"))??;

    let result = RemotePowerResult {
        host_ip: target_ip.clone(),
        action: resp.action,
        accepted: resp.accepted,
        delay_secs: resp.delay_secs,
        message: resp.message,
    };

    logger::log_entry(
        if result.accepted {
            LogLevel::Info
        } else {
            LogLevel::Warn
        },
        LogComponent::Client,
        "prismdesk::power",
        format!(
            "远程电源操作结果 -> {} (action={}, accepted={}, delay={}s): {}",
            result.host_ip, result.action, result.accepted, result.delay_secs, result.message
        ),
    );

    Ok(result)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PeerWallpaperResult {
    pub host_ip: String,
    pub etag: String,
    pub not_modified: bool,
    pub data_url: Option<String>,
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Fetches a paired remote host's current desktop/lock-screen wallpaper thumbnail.
/// Returns `Ok(None)` quietly when the host is offline, unpaired, or runs an older version.
#[tauri::command]
pub async fn get_peer_wallpaper(
    host_ip: String,
    known_etag: Option<String>,
) -> Result<Option<PeerWallpaperResult>, String> {
    let Ok(target_ip) = validate_host(&host_ip) else {
        return Ok(None);
    };
    let Ok(identity) = ensure_client_identity() else {
        return Ok(None);
    };
    let pinned_cert = load_pinned_host_cert(&target_ip)
        .filter(|pem| !pem.trim().is_empty() && parse_pem_certificate(pem).is_ok());

    let req_ip = target_ip.clone();
    let res = tokio::task::spawn_blocking(move || -> Option<PeerWallpaperResult> {
        let ep = crate::network::resolve_transport_endpoint_sync(&req_ip).ok()?;
        let _tunnel_guard = EmbeddedTunnelGuard::new(req_ip.clone(), ep.via_embedded_tunnel);
        let client = GameStreamClient::new(
            &ep.transport_host,
            ep.http_port,
            ep.https_port,
            identity,
            pinned_cert.as_deref(),
        )
        .ok()?;
        match client.get_remote_wallpaper(known_etag.as_deref()) {
            Ok(RemoteWallpaperResponse::NotModified { etag }) => Some(PeerWallpaperResult {
                host_ip: req_ip,
                etag,
                not_modified: true,
                data_url: None,
            }),
            Ok(RemoteWallpaperResponse::Image {
                etag,
                content_type,
                bytes,
            }) => {
                if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
                    return None;
                }
                let mime = if content_type.starts_with("image/") {
                    content_type
                        .split(';')
                        .next()
                        .unwrap_or("image/jpeg")
                        .trim()
                } else {
                    "image/jpeg"
                };
                let b64 = encode_base64(&bytes);
                Some(PeerWallpaperResult {
                    host_ip: req_ip,
                    etag,
                    not_modified: false,
                    data_url: Some(format!("data:{mime};base64,{b64}")),
                })
            }
            Err(_) => None,
        }
    })
    .await
    .ok()
    .flatten();

    Ok(res)
}

/// Internal cleanup hook called by `tray.rs` when quitting PrismDesk cleanly.
pub fn stop_all_local_sessions_silent() {
    let active_hosts: Vec<String> = session::list_active_sessions()
        .into_iter()
        .map(|s| s.host_ip)
        .collect();
    session::stop_all_local_sessions();
    for ip in active_hosts {
        crate::network::close_embedded_tunnel_if_open(&ip);
    }
    if let Ok(mut slot) = session_meta_store().lock() {
        if let Some(meta) = slot.take() {
            crate::network::close_embedded_tunnel_if_open(&meta.host_ip);
        }
    }
    sync_active_outgoing_sessions_to_host();
}

#[tauri::command]
pub async fn start_native_pairing(
    host_ip: String,
    host_name: String,
) -> Result<PairingSession, String> {
    ensure_client_log_sink();
    let target_ip = validate_host(&host_ip).map_err(|e| format!("目标主机地址非法: {e}"))?;
    let display_name = if host_name.trim().is_empty() {
        target_ip.clone()
    } else {
        host_name.trim().to_string()
    };

    // Cancel any previous in-flight pairing cleanly
    let _ = cancel_native_pairing();

    let identity = ensure_client_identity()?;
    let pin = generate_pairing_pin();
    let fp_short = format!("SHA256:{}", &identity.fingerprint_sha256[..16].to_ascii_uppercase());
    let granted_baseline = vec![
        "原生 mTLS 客户端 RSA-2048 证书绑定".to_string(),
        "桌面视频流 & WASAPI 音频".to_string(),
        "1:1 绝对坐标鼠标与标准键盘输入".to_string(),
        "远端宿主端原子审批（无 47990 WebUI）".to_string(),
    ];

    let initial_session = PairingSession {
        host_ip: target_ip.clone(),
        host_name: display_name.clone(),
        pin: Some(pin.clone()),
        client_cert_fingerprint: Some(fp_short.clone()),
        stage: PairingStage::WaitingHostConfirm,
        message: format!(
            "已向 {} ({}) 发起原生配对请求，请在被控端 PrismDesk 弹窗中输入 PIN 码 {} 并批准。",
            display_name, target_ip, pin
        ),
        granted_baseline: granted_baseline.clone(),
    };

    let cancelled = Arc::new(AtomicBool::new(false));
    {
        let mut guard = pairing_store().lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(ActivePairingState {
            session: initial_session.clone(),
            cancelled: cancelled.clone(),
        });
    }

    logger::log_entry(
        LogLevel::Info,
        LogComponent::Client,
        "prismdesk::pairing",
        format!(
            "发起原生 GameStream 配对 -> {} ({})，客户端指纹={}",
            display_name, target_ip, fp_short
        ),
    );

    let bg_ip = target_ip.clone();
    let bg_name = display_name.clone();
    let bg_pin = pin.clone();
    let bg_cancelled = cancelled.clone();

    thread::Builder::new()
        .name("prismdesk-native-pair".to_string())
        .spawn(move || {
            let ep = match crate::network::resolve_transport_endpoint_sync(&bg_ip) {
                Ok(e) => e,
                Err(e) => {
                    update_pairing_outcome(
                        &bg_ip,
                        PairingStage::Failed,
                        format!("建立内置组网隧道失败: {e}"),
                    );
                    return;
                }
            };
            let _tunnel_guard = EmbeddedTunnelGuard::new(bg_ip.clone(), ep.via_embedded_tunnel);

            let mut client = match GameStreamClient::new(
                &ep.transport_host,
                ep.http_port,
                ep.https_port,
                identity,
                None,
            ) {
                Ok(c) => c,
                Err(e) => {
                    update_pairing_outcome(
                        &bg_ip,
                        PairingStage::Failed,
                        format!("初始化配对客户端失败: {e}"),
                    );
                    return;
                }
            };

            match client.pair_with_pin(&bg_pin, Duration::from_secs(120)) {
                Ok(result) => {
                    if bg_cancelled.load(Ordering::Acquire) {
                        client.unpair_best_effort();
                        return;
                    }

                    if let Err(err) = save_pinned_host_cert(&bg_ip, &result.server_cert_pem) {
                        logger::log_entry(
                            LogLevel::Warn,
                            LogComponent::Client,
                            "prismdesk::pairing",
                            err,
                        );
                    }

                    let app_names = client
                        .get_app_list()
                        .ok()
                        .map(|apps| apps.into_iter().map(|a| a.title).collect::<Vec<_>>())
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| vec!["Desktop".to_string()]);

                    let paired = PairedHost {
                        host_ip: bg_ip.clone(),
                        host_name: if result.host_name.trim().is_empty() {
                            bg_name.clone()
                        } else {
                            result.host_name
                        },
                        cert_fingerprint: format!(
                            "SHA256:{}",
                            result.server_cert_fingerprint_sha256.to_ascii_uppercase()
                        ),
                        paired_at: Utc::now().to_rfc3339(),
                        role: AppRole::Host,
                        app_names,
                    };

                    if let Err(err) = config::upsert_paired_host(paired) {
                        update_pairing_outcome(
                            &bg_ip,
                            PairingStage::Failed,
                            format!("配对成功但写入 prismdesk.json 失败: {err}"),
                        );
                        return;
                    }

                    logger::log_entry(
                        LogLevel::Info,
                        LogComponent::Client,
                        "prismdesk::pairing",
                        format!("原生配对成功并已绑定宿主证书: {} ({})", bg_name, bg_ip),
                    );
                    update_pairing_outcome(
                        &bg_ip,
                        PairingStage::Paired,
                        format!("已与 {} ({}) 完成原生证书配对，可直接一键直连。", bg_name, bg_ip),
                    );
                }
                Err(err) => {
                    if bg_cancelled.load(Ordering::Acquire) {
                        return;
                    }
                    logger::log_entry(
                        LogLevel::Warn,
                        LogComponent::Client,
                        "prismdesk::pairing",
                        format!("与 {} ({}) 配对失败: {}", bg_name, bg_ip, err),
                    );
                    update_pairing_outcome(
                        &bg_ip,
                        PairingStage::Failed,
                        format!("配对失败: {err}"),
                    );
                }
            }
        })
        .map_err(|e| format!("启动配对线程失败: {e}"))?;

    Ok(initial_session)
}

fn update_pairing_outcome(host_ip: &str, stage: PairingStage, message: String) {
    if let Ok(mut guard) = pairing_store().lock() {
        if let Some(state) = guard.as_mut() {
            if state.session.host_ip.eq_ignore_ascii_case(host_ip) {
                state.session.stage = stage;
                state.session.message = message;
            }
        }
    }
}

#[tauri::command]
pub fn get_pairing_status() -> Result<Option<PairingSession>, String> {
    let guard = pairing_store().lock().unwrap_or_else(|e| e.into_inner());
    Ok(guard.as_ref().map(|state| state.session.clone()))
}

#[tauri::command]
pub fn cancel_native_pairing() -> Result<bool, String> {
    let prev = {
        let mut guard = pairing_store().lock().unwrap_or_else(|e| e.into_inner());
        guard.take()
    };
    if let Some(state) = prev {
        state.cancelled.store(true, Ordering::Release);
        logger::log_entry(
            LogLevel::Info,
            LogComponent::Client,
            "prismdesk::pairing",
            format!("已取消与 {} 的原生配对流程", state.session.host_ip),
        );
        Ok(true)
    } else {
        Ok(false)
    }
}

#[tauri::command]
pub fn list_paired_hosts() -> Result<Vec<PairedHost>, String> {
    Ok(config::list_paired_hosts_from_config())
}

#[tauri::command]
pub fn revoke_paired_host(host_ip: String) -> Result<bool, String> {
    ensure_client_log_sink();
    let target = host_ip.trim().to_string();
    if target.is_empty()
        || target.len() > 253
        || target
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | '\0'))
    {
        return Err(format!("目标主机或客户端标识非法: {host_ip}"));
    }

    let removed = config::remove_paired_host(&target)?;
    let cert_path = pinned_host_cert_path(&target);
    if cert_path.exists() {
        let _ = fs::remove_file(&cert_path);
    }
    let host_revoked = crate::host_ipc::revoke_host_paired_client_silent(&target);

    logger::log_entry(
        LogLevel::Info,
        LogComponent::Client,
        "prismdesk::pairing",
        format!(
            "已撤销配对凭证 {} (client_config_removed={}, host_service_revoked={})",
            target, removed, host_revoked
        ),
    );
    Ok(removed || host_revoked)
}

pub fn build_quality_presets_for_display(local: &LocalDisplayProfile) -> Vec<QualityPreset> {
    let native_w = local.width.clamp(1280, 3840);
    let native_h = local.height.clamp(720, 2160);
    let native_fps = normalize_native_fps(local.refresh_hz);
    let native_bitrate = recommended_bitrate_kbps(native_w, native_h, native_fps);
    let esports_w = native_w.min(2560);
    let esports_h = native_h.min(1440);
    let esports_bitrate = recommended_bitrate_kbps(esports_w, esports_h, 144).max(85_000);

    vec![
        QualityPreset {
            id: QualityPresetId::NativeUltra,
            name: "原画 1:1 匹配本机".to_string(),
            tagline: format!(
                "自动匹配本机 {}×{} @{}Hz · 全范围色彩 + 锐化 · 默认推荐",
                native_w, native_h, native_fps
            ),
            description: format!(
                "自动同步本机物理分辨率 {}×{} 与 {}fps 刷新率 · {} Mbps HEVC 8-bit 全范围色彩 (BT.709 Full) + 轻度 CAS 文字锐化，点对点零模糊。",
                native_w,
                native_h,
                native_fps,
                native_bitrate / 1000
            ),
            width: native_w,
            height: native_h,
            fps: native_fps,
            bitrate_kbps: native_bitrate,
            codec: VideoCodec::Hevc,
            hdr: false,
            yuv444: false,
            vsync: false,
            frame_pacing: false,
            window_mode: WindowMode::Windowed,
            absolute_mouse: true,
            capture_sys_keys: false,
            color_range: ColorRangeMode::Full,
            sharpness: 20,
            low_latency_mode: true,
            match_local_display: true,
            show_perf_hud: false,
            badges: vec![
                "默认原画".to_string(),
                format!("{}×{} {}Hz", native_w, native_h, native_fps),
                "Full 色彩 · 零缓冲".to_string(),
            ],
            capability_note: "自动匹配本机显示器点对点分辨率与高刷，启用 BT.709 Full 色彩与低延迟直出；当前宿主支持 HEVC 8-bit / H.264 硬编（YUV 4:4:4 与 AV1 宿主硬编尚未开放）。".to_string(),
            is_default: true,
        },
        QualityPreset {
            id: QualityPresetId::Office1440p60,
            name: "办公极清 2K 60fps".to_string(),
            tagline: "固定 2560×1440 · 代码/文档锐利文字".to_string(),
            description: "2560×1440 @ 60fps · 45 Mbps HEVC 8-bit (BT.709 Full) · CAS 锐度 25% 强化代码与小字边缘，默认窗口化全屏。".to_string(),
            width: 2560,
            height: 1440,
            fps: 60,
            bitrate_kbps: 45_000,
            codec: VideoCodec::Hevc,
            hdr: false,
            yuv444: false,
            vsync: false,
            frame_pacing: false,
            window_mode: WindowMode::Windowed,
            absolute_mouse: true,
            capture_sys_keys: false,
            color_range: ColorRangeMode::Full,
            sharpness: 25,
            low_latency_mode: true,
            match_local_display: false,
            show_perf_hud: false,
            badges: vec![
                "2K 锐利文字".to_string(),
                "45 Mbps HEVC".to_string(),
                "BT.709 Full".to_string(),
            ],
            capability_note: "适合 2K 办公/编码场景；默认 SDR HEVC 8-bit 4:2:0 + Full 色彩，开启 HDR 时自动协商 HEVC Main10（10-bit）。".to_string(),
            is_default: false,
        },
        QualityPreset {
            id: QualityPresetId::Smooth1440p120,
            name: "丝滑高刷 2K 120fps".to_string(),
            tagline: "120Hz 高刷桌面 / 顺滑滚动与拖拽".to_string(),
            description: "2560×1440 @ 120fps · 75 Mbps HEVC 8-bit · 配合直连链路、ALLOW_TEARING 零缓冲呈现与低延迟编码实现丝滑操控。".to_string(),
            width: 2560,
            height: 1440,
            fps: 120,
            bitrate_kbps: 75_000,
            codec: VideoCodec::Hevc,
            hdr: false,
            yuv444: false,
            vsync: false,
            frame_pacing: false,
            window_mode: WindowMode::Windowed,
            absolute_mouse: true,
            capture_sys_keys: false,
            color_range: ColorRangeMode::Full,
            sharpness: 20,
            low_latency_mode: true,
            match_local_display: false,
            show_perf_hud: false,
            badges: vec![
                "120Hz 高刷".to_string(),
                "75 Mbps".to_string(),
                "极速低延迟".to_string(),
            ],
            capability_note: "推荐局域网或 Tailscale Direct 直连且双端支持 HEVC 1440p120 硬件编解码。".to_string(),
            is_default: false,
        },
        QualityPreset {
            id: QualityPresetId::EsportsLowLatency,
            name: "极速电竞 144fps".to_string(),
            tagline: "144Hz 极限低延迟 · 零缓冲直出".to_string(),
            description: format!(
                "{}×{} @ 144fps · {} Mbps HEVC 8-bit · 关闭 V-Sync 与帧平滑，最小化端到端操作延迟。",
                esports_w,
                esports_h,
                esports_bitrate / 1000
            ),
            width: esports_w,
            height: esports_h,
            fps: 144,
            bitrate_kbps: esports_bitrate,
            codec: VideoCodec::Hevc,
            hdr: false,
            yuv444: false,
            vsync: false,
            frame_pacing: false,
            window_mode: WindowMode::Windowed,
            absolute_mouse: true,
            capture_sys_keys: false,
            color_range: ColorRangeMode::Full,
            sharpness: 15,
            low_latency_mode: true,
            match_local_display: false,
            show_perf_hud: false,
            badges: vec![
                "144Hz 极速".to_string(),
                format!("{} Mbps", esports_bitrate / 1000),
                "零队列直出".to_string(),
            ],
            capability_note: "需 Direct 直连与 144Hz 显示器；若中转链路丢包严重，请切回「省流 1080p」。".to_string(),
            is_default: false,
        },
        QualityPreset {
            id: QualityPresetId::Ultra4k60,
            name: "4K 超清原画 60fps".to_string(),
            tagline: "3840×2160 · 设计审图 / 4K 大屏原画".to_string(),
            description: "3840×2160 @ 60fps · 100 Mbps HEVC 8-bit (BT.709 Full) · 高码率保留 4K 画面细节与细腻渐变。".to_string(),
            width: 3840,
            height: 2160,
            fps: 60,
            bitrate_kbps: 100_000,
            codec: VideoCodec::Hevc,
            hdr: false,
            yuv444: false,
            vsync: false,
            frame_pacing: false,
            window_mode: WindowMode::Windowed,
            absolute_mouse: true,
            capture_sys_keys: false,
            color_range: ColorRangeMode::Full,
            sharpness: 20,
            low_latency_mode: true,
            match_local_display: false,
            show_perf_hud: false,
            badges: vec![
                "4K 原画".to_string(),
                "100 Mbps".to_string(),
                "BT.709 Full".to_string(),
            ],
            capability_note: "推荐千兆局域网或高速 Direct 直连（上行带宽 ≥ 100 Mbps）；高级设置最高支持 150 Mbps。".to_string(),
            is_default: false,
        },
        QualityPreset {
            id: QualityPresetId::Saver1080p,
            name: "省流稳连 1080p".to_string(),
            tagline: "弱网 / 移动热点 / DERP 中继保底".to_string(),
            description: "1920×1080 @ 60fps · 16 Mbps HEVC 8-bit · 在外出热点或 DERP 中继环境下优先保证低延迟与稳定不卡顿。".to_string(),
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 16_000,
            codec: VideoCodec::Hevc,
            hdr: false,
            yuv444: false,
            vsync: false,
            frame_pacing: false,
            window_mode: WindowMode::Windowed,
            absolute_mouse: true,
            capture_sys_keys: false,
            color_range: ColorRangeMode::Limited,
            sharpness: 15,
            low_latency_mode: true,
            match_local_display: false,
            show_perf_hud: false,
            badges: vec![
                "省流稳连".to_string(),
                "16 Mbps".to_string(),
                "中继友好".to_string(),
            ],
            capability_note: "DERP 中继或外出热点首选；如仍遇丢包可在高级参数下调码率至 8–10 Mbps 或切换 H.264。".to_string(),
            is_default: false,
        },
    ]
}

#[tauri::command]
pub fn get_quality_presets(window: tauri::WebviewWindow) -> Result<Vec<QualityPreset>, String> {
    let local = probe_display_profile_for_hwnd(webview_window_hwnd_raw(&window));
    Ok(build_quality_presets_for_display(&local))
}

#[tauri::command]
pub fn get_shortcut_cheatsheet() -> Result<Vec<ShortcutItem>, String> {
    Ok(vec![
        ShortcutItem {
            keys: "Ctrl + Alt + Shift + Q".to_string(),
            action: "安全断开本地会话".to_string(),
            description: "仅调用 LiStopConnection 断开本地串流窗口，绝不关闭远端电脑正在运行的应用（左右修饰键均可）。".to_string(),
        },
        ShortcutItem {
            keys: "Ctrl + Alt + Shift + X".to_string(),
            action: "切换窗口 / 无边框全屏".to_string(),
            description: "在独立窗口与无边框全屏之间瞬时切换，顶部悬浮状态栏同步更新。".to_string(),
        },
        ShortcutItem {
            keys: "Ctrl + Alt + Shift + K".to_string(),
            action: "切换系统键捕获 (Alt+Tab / Win)".to_string(),
            description: "默认关闭，确保本地切窗顺手；开启后可将 Alt+Tab 与 Win 键发送至远端主机（也可在顶部状态栏右键菜单切换）。".to_string(),
        },
        ShortcutItem {
            keys: "Ctrl + Alt + Shift + P".to_string(),
            action: "远程隐私防窥开关（黑屏 / 静音 / 键鼠锁定）".to_string(),
            description: "一键切换远端物理屏防窥黑屏、被控端静音与本地键鼠输入拦截；物理端可随时按 Ctrl+Alt+Esc 或 Ctrl+Alt+Del 紧急解锁。".to_string(),
        },
        ShortcutItem {
            keys: "Ctrl + Alt + Shift + D".to_string(),
            action: "切换实时性能监控 HUD".to_string(),
            description: "在顶部悬浮条实时显示 RTT / 解码耗时 / 帧率 / 码率 / 队列深度，便于验证低延迟与流畅度。".to_string(),
        },
        ShortcutItem {
            keys: "Ctrl + Alt + Shift + N".to_string(),
            action: "快速切换下一块显示器".to_string(),
            description: "在远端物理屏与虚拟屏之间循环切换；也支持 Ctrl+Alt+Shift+1~4 直接跳转，或在顶部 HUD 栏一键点击切换。".to_string(),
        },
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_enforce_honest_defaults_and_1to1_mouse() {
        let local = probe_local_display_profile();
        let presets = build_quality_presets_for_display(&local);
        assert_eq!(presets.len(), 6);
        let default_preset = presets.iter().find(|p| p.is_default).expect("default preset");
        assert_eq!(default_preset.id, QualityPresetId::NativeUltra);
        assert!(default_preset.width >= 1280 && default_preset.height >= 720);
        assert!(default_preset.fps >= 60);
        assert!(default_preset.match_local_display);
        assert!(default_preset.low_latency_mode);
        assert_eq!(default_preset.color_range, ColorRangeMode::Full);
        assert!(!default_preset.hdr);
        assert!(!default_preset.vsync);
        assert!(!default_preset.frame_pacing);
        assert_eq!(default_preset.window_mode, WindowMode::Windowed);
        assert!(default_preset.absolute_mouse);
        assert!(!default_preset.capture_sys_keys);

        let ultra4k = presets
            .iter()
            .find(|p| p.id == QualityPresetId::Ultra4k60)
            .expect("ultra 4k preset");
        assert_eq!((ultra4k.width, ultra4k.height, ultra4k.fps), (3840, 2160, 60));
        assert!(ultra4k.bitrate_kbps >= 80_000);

        let esports = presets
            .iter()
            .find(|p| p.id == QualityPresetId::EsportsLowLatency)
            .expect("esports preset");
        assert_eq!(esports.fps, 144);
        assert!(esports.low_latency_mode);
    }

    #[test]
    fn local_display_profile_and_recommended_bitrate_return_sane_geometry() {
        #[cfg(windows)]
        {
            assert_eq!(
                std::mem::size_of::<win_display::DevModeW>(),
                220,
                "Win32 DEVMODEW struct size must be exactly 220 bytes"
            );
            assert_eq!(
                std::mem::size_of::<win_display::MonitorInfoExW>(),
                104,
                "Win32 MONITORINFOEXW struct size must be exactly 104 bytes"
            );
        }

        let profile = probe_local_display_profile();
        assert!(profile.width >= 640 && profile.width <= 7680);
        assert!(profile.height >= 480 && profile.height <= 4320);
        assert!(profile.refresh_hz >= 30 && profile.refresh_hz <= 360);
        assert!(profile.dpi_scale_percent >= 100 && profile.dpi_scale_percent <= 500);
        assert!(!profile.device_name.is_empty());

        assert_eq!(recommended_bitrate_kbps(1920, 1080, 60), 30_000);
        assert_eq!(recommended_bitrate_kbps(2560, 1440, 60), 50_000);
        assert!(recommended_bitrate_kbps(2560, 1440, 120) >= 70_000);
        assert!(recommended_bitrate_kbps(3840, 2160, 60) >= 90_000);
        assert!(recommended_bitrate_kbps(3840, 2160, 144) <= 140_000);
    }

    #[test]
    fn resolve_effective_stream_params_reprobes_stale_native_ultra_and_respects_manual_overrides() {
        let live_2k165 = LocalDisplayProfile {
            width: 2560,
            height: 1440,
            refresh_hz: 165,
            dpi_scale_percent: 100,
            device_name: r"\\.\DISPLAY2".to_string(),
        };

        let mut stale_native = StreamLaunchOptions {
            host_ip: "100.98.34.107".to_string(),
            host_name: "READYTOWORK".to_string(),
            app_name: "Desktop".to_string(),
            preset: QualityPresetId::NativeUltra,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 30_000,
            codec: VideoCodec::Hevc,
            hdr: false,
            yuv444: false,
            vsync: false,
            frame_pacing: false,
            window_mode: WindowMode::Borderless,
            absolute_mouse: true,
            capture_sys_keys: false,
            color_range: ColorRangeMode::Full,
            sharpness: 20,
            low_latency_mode: true,
            match_local_display: true,
            show_perf_hud: false,
        };

        // Stale startup snapshot (1080p@60 30Mbps) must live-upgrade to 2K@144 83Mbps.
        assert_eq!(
            resolve_effective_stream_params(&stale_native, Some(&live_2k165)),
            (2560, 1440, 144, recommended_bitrate_kbps(2560, 1440, 144))
        );

        // User-customized bitrate on stale NativeUltra must keep custom bitrate while upgrading geometry/fps.
        stale_native.bitrate_kbps = 22_000;
        assert_eq!(
            resolve_effective_stream_params(&stale_native, Some(&live_2k165)),
            (2560, 1440, 144, 22_000)
        );

        // NativeUltra already matching live geometry with manual 60fps keeps 60fps and bitrate.
        let manual_fps = StreamLaunchOptions {
            width: 2560,
            height: 1440,
            fps: 60,
            bitrate_kbps: 45_000,
            ..stale_native.clone()
        };
        assert_eq!(
            resolve_effective_stream_params(&manual_fps, Some(&live_2k165)),
            (2560, 1440, 60, 45_000)
        );

        // Fixed resolution (match_local_display = false) is never overridden by live display.
        let fixed_1080p = StreamLaunchOptions {
            preset: QualityPresetId::Saver1080p,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 16_000,
            match_local_display: false,
            ..stale_native
        };
        assert_eq!(
            resolve_effective_stream_params(&fixed_1080p, Some(&live_2k165)),
            (1920, 1080, 60, 16_000)
        );
    }

    #[test]
    fn shortcuts_cover_all_five_chord_actions_including_privacy_and_hud() {
        let items = get_shortcut_cheatsheet().expect("shortcuts");
        assert_eq!(items.len(), 6);
        assert!(items.iter().all(|s| s.keys.starts_with("Ctrl + Alt + Shift + ")));
        assert!(items.iter().any(|s| s.keys == "Ctrl + Alt + Shift + P"));
        assert!(items.iter().any(|s| s.keys == "Ctrl + Alt + Shift + D"));
        assert!(items.iter().any(|s| s.keys == "Ctrl + Alt + Shift + N"));
        assert!(!items.iter().any(|s| s.keys == "Ctrl + Alt + Shift + M"));
        assert!(!items.iter().any(|s| s.keys == "Ctrl + Alt + Shift + S"));
    }

    #[test]
    fn tailscale_ip_and_autopair_retry_helpers_work() {
        assert!(is_tailscale_ip("100.64.0.1"));
        assert!(is_tailscale_ip("100.127.255.254"));
        assert!(is_tailscale_ip("fd7a:115c:a1e0::1"));
        assert!(!is_tailscale_ip("100.63.255.255"));
        assert!(!is_tailscale_ip("100.128.0.1"));
        assert!(!is_tailscale_ip("192.168.1.10"));
        assert!(!is_tailscale_ip("not-an-ip"));

        assert_eq!(normalize_cert_fingerprint("aabbcc"), "SHA256:AABBCC");
        assert_eq!(normalize_cert_fingerprint("SHA256:aabbcc"), "SHA256:AABBCC");

        assert!(should_retry_with_autopair(
            "远端主机启动/恢复会话失败: TLS error: InvalidCertificate"
        ));
        assert!(should_retry_with_autopair(
            "远端主机启动/恢复会话失败: HTTP protocol error (status 401): Unauthorized"
        ));
        assert!(should_retry_with_autopair(
            "查询目标主机 /applist 失败: HTTP protocol error (status 403): Client certificate not paired"
        ));
        assert!(!should_retry_with_autopair(
            "查询目标主机 /serverinfo 失败: network/socket error: connect 100.64.0.20:47989: connection refused"
        ));
        assert!(!should_retry_with_autopair(
            "查询目标主机 /serverinfo 失败: TLS error: HTTPS write: 由于连接方在一段时间后没有正确答复或连接的主机没有反应，连接尝试失败。 (os error 10060)"
        ));
    }

    #[test]
    fn pairing_status_tracks_stage_updates_and_cancellation() {
        let _ = cancel_native_pairing();
        assert_eq!(get_pairing_status().unwrap(), None);

        {
            let mut guard = pairing_store().lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(ActivePairingState {
                session: PairingSession {
                    host_ip: "100.64.0.77".into(),
                    host_name: "Test-Host".into(),
                    pin: Some("1234".into()),
                    client_cert_fingerprint: Some("SHA256:ABCDEF".into()),
                    stage: PairingStage::WaitingHostConfirm,
                    message: "waiting".into(),
                    granted_baseline: vec![],
                },
                cancelled: Arc::new(AtomicBool::new(false)),
            });
        }

        let s1 = get_pairing_status().unwrap().expect("active pairing");
        assert_eq!(s1.stage, PairingStage::WaitingHostConfirm);

        update_pairing_outcome("100.64.0.77", PairingStage::Paired, "ok".into());
        let s2 = get_pairing_status().unwrap().expect("paired");
        assert_eq!(s2.stage, PairingStage::Paired);
        assert_eq!(s2.message, "ok");

        assert!(cancel_native_pairing().unwrap());
        assert_eq!(get_pairing_status().unwrap(), None);
    }

    #[test]
    fn remote_power_error_formatting_and_result_serialization_match_contract() {
        let auth_err = format_remote_power_error(
            "100.64.0.10",
            GameStreamError::Http {
                status: 403,
                message: "Client certificate not paired".into(),
            },
        );
        assert!(auth_err.contains("拒绝了远程电源请求"));
        assert!(auth_err.contains("配对"));

        let not_found_err = format_remote_power_error(
            "100.64.0.10",
            GameStreamError::Http {
                status: 404,
                message: "Not Found".into(),
            },
        );
        assert!(not_found_err.contains("不支持远程电源接口"));

        let res = RemotePowerResult {
            host_ip: "100.64.0.10".into(),
            action: "shutdown".into(),
            accepted: true,
            delay_secs: 5,
            message: "已计划在 5 秒后关闭远端主机".into(),
        };
        let json = serde_json::to_string(&res).unwrap();
        assert!(json.contains("\"host_ip\":\"100.64.0.10\""));
        assert!(json.contains("\"action\":\"shutdown\""));
        assert!(json.contains("\"accepted\":true"));
        assert!(json.contains("\"delay_secs\":5"));
        assert!(json.contains("\"message\":"));
    }

    #[test]
    fn embedded_tunnel_guard_closes_on_drop_unless_disarmed() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CLOSE_COUNT: AtomicUsize = AtomicUsize::new(0);
        fn mock_close(_ip: &str) {
            CLOSE_COUNT.fetch_add(1, Ordering::SeqCst);
        }
        fn never_active(_ip: &str) -> bool {
            false
        }
        fn always_active(_ip: &str) -> bool {
            true
        }
        CLOSE_COUNT.store(0, Ordering::SeqCst);

        let host = "100.64.0.10";
        let gen1 = bump_tunnel_gen(host);

        // Matching generation + no active session -> closes on drop
        {
            let _guard = EmbeddedTunnelGuard::with_hooks(
                host.into(),
                true,
                Some(gen1),
                never_active,
                mock_close,
            );
        }
        assert_eq!(CLOSE_COUNT.load(Ordering::SeqCst), 1);

        // Disarmed -> never closes
        {
            let mut guard = EmbeddedTunnelGuard::with_hooks(
                host.into(),
                true,
                Some(gen1),
                never_active,
                mock_close,
            );
            guard.disarm();
        }
        assert_eq!(CLOSE_COUNT.load(Ordering::SeqCst), 1);

        // Non-tunnel endpoint -> never closes
        {
            let _guard = EmbeddedTunnelGuard::with_hooks(
                host.into(),
                false,
                Some(gen1),
                never_active,
                mock_close,
            );
        }
        assert_eq!(CLOSE_COUNT.load(Ordering::SeqCst), 1);

        // Active streaming session on same host (e.g. remote_power_action while streaming) -> skips close
        {
            let _guard = EmbeddedTunnelGuard::with_hooks(
                host.into(),
                true,
                Some(gen1),
                always_active,
                mock_close,
            );
        }
        assert_eq!(CLOSE_COUNT.load(Ordering::SeqCst), 1);

        // Stale generation (rapid reconnect bumped tunnel gen before old reaper/guard dropped) -> skips close
        {
            let _stale_guard = EmbeddedTunnelGuard::with_hooks(
                host.into(),
                true,
                Some(gen1),
                never_active,
                mock_close,
            );
            let gen2 = bump_tunnel_gen(host);
            assert!(gen2 > gen1);
            assert!(!should_close_embedded_tunnel(host, Some(gen1), never_active));
            assert!(should_close_embedded_tunnel(host, Some(gen2), never_active));
        }
        assert_eq!(CLOSE_COUNT.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn transient_network_timeout_and_connect_retry_decision_are_accurate() {
        let rtsp_error = "建立原生串流通道失败：RTSP handshake (code=-1)";
        assert_eq!(
            decide_connect_retry_action(rtsp_error, true, true),
            ConnectFailureAction::WarmupRetry
        );
        for msg in [
            "已取消建立串流连接",
            "远端主机启动/恢复会话失败: HTTP protocol error (status 403): strict privacy mode",
            "远端主机启动/恢复会话失败: HTTP protocol error (status 500): display unavailable",
            "查询目标主机 /serverinfo 失败: network/socket error: unexpected EOF",
            "建立原生串流通道失败：RTSP handshake (code=403)",
            "建立原生串流通道失败：Video stream initialization (code=-1)",
        ] {
            assert_eq!(decide_connect_retry_action(msg, true, false), ConnectFailureAction::Fail);
        }
        let cold_derp_timeout = "查询目标主机 /serverinfo 失败: TLS error: HTTPS write: 由于连接方在一段时间后没有正确答复或连接的主机没有反应，连接尝试失败。 (os error 10060)";
        assert!(is_transient_network_timeout(cold_derp_timeout));
        assert!(!should_retry_with_autopair(cold_derp_timeout));
        assert_eq!(
            decide_connect_retry_action(cold_derp_timeout, true, false),
            ConnectFailureAction::WarmupRetry
        );

        let net_timeout = "查询目标主机 /serverinfo 失败: network/socket error: HTTPS read timed out";
        assert!(is_transient_network_timeout(net_timeout));
        assert_eq!(
            decide_connect_retry_action(net_timeout, true, true),
            ConnectFailureAction::WarmupRetry
        );

        let cert_err = "远端主机启动/恢复会话失败: TLS error: InvalidCertificate";
        assert!(!is_transient_network_timeout(cert_err));
        assert_eq!(
            decide_connect_retry_action(cert_err, true, false),
            ConnectFailureAction::AutopairRetry
        );
        assert_eq!(
            decide_connect_retry_action(cert_err, true, true),
            ConnectFailureAction::Fail
        );

        let forbidden_err =
            "远端主机启动/恢复会话失败: HTTP protocol error (status 403): Client certificate not paired";
        assert!(!is_transient_network_timeout(forbidden_err));
        assert_eq!(
            decide_connect_retry_action(forbidden_err, true, false),
            ConnectFailureAction::AutopairRetry
        );

        let refused_err =
            "查询目标主机 /serverinfo 失败: network/socket error: connect 100.64.0.20:47989: connection refused (os error 10061)";
        assert!(!is_transient_network_timeout(refused_err));
        assert_eq!(
            decide_connect_retry_action(refused_err, true, false),
            ConnectFailureAction::Fail
        );
    }

    #[test]
    fn preconnect_disco_warmup_skips_active_direct_peers_and_warms_idle_or_derp_peers() {
        assert!(!should_run_preconnect_disco_warmup(false, None));
        assert!(!should_run_preconnect_disco_warmup(
            false,
            Some((ConnectionType::Derp, false))
        ));
        // Only genuinely active direct peers skip pre-connect warmup
        assert!(!should_run_preconnect_disco_warmup(
            true,
            Some((ConnectionType::Direct, true))
        ));
        // Idle peers with a stale cached CurAddr (Direct + active=false) MUST still warm up
        assert!(should_run_preconnect_disco_warmup(
            true,
            Some((ConnectionType::Direct, false))
        ));
        assert!(should_run_preconnect_disco_warmup(true, None));
        assert!(should_run_preconnect_disco_warmup(
            true,
            Some((ConnectionType::Derp, true))
        ));
        assert!(should_run_preconnect_disco_warmup(
            true,
            Some((ConnectionType::Derp, false))
        ));
        assert!(should_run_preconnect_disco_warmup(
            true,
            Some((ConnectionType::Unknown, false))
        ));
    }

    #[test]
    fn preconnect_loop_guard_blocks_self_and_active_controller_and_skips_autopair_on_409() {
        use prismdesk_host::encoder::HostEncoderCapabilities;
        use prismdesk_host::ipc::{ActiveClientInfo, DEFAULT_PIPE_NAME};
        use prismdesk_host::vda::VirtualDisplayState;

        let local_ips = vec!["100.64.0.10".to_string(), "192.168.1.20".to_string()];
        let snap = HostStatusSnapshot {
            service_running: true,
            streaming_host_active: true,
            run_mode: "service".into(),
            pipe_name: DEFAULT_PIPE_NAME.into(),
            http_port: 47989,
            https_port: 47984,
            rtsp_port: 48010,
            hostname: "READYTOWORK".into(),
            host_unique_id: "uid-work".into(),
            host_cert_fingerprint: "fp-work".into(),
            active_client_count: 1,
            active_client: Some(ActiveClientInfo {
                client_ip: "100.64.0.55".into(),
                device_name: "KNIGHT".into(),
                cert_fingerprint: "fp-knight".into(),
                origin_hosts: vec!["uid-knight".into()],
            }),
            privacy_blackout_enabled: true,
            auto_pair_same_tailnet: true,
            strict_privacy_mode: true,
            mute_host_audio: true,
            mute_prefer_virtual_sink: true,
            lock_on_disconnect: true,
            lock_on_disconnect_delay_secs: 0,
            block_local_input: false,
            local_input_blocked_active: false,
            virtual_audio_detected: false,
            virtual_audio_name: None,
            audio_privacy_active_mode: "off".into(),
            client_audio_preserved: true,
            vda: VirtualDisplayState {
                sudovda_ok: true,
                ensure_only_display: true,
                headless_mode: true,
                privacy_mode_ready: true,
                exclusive_active: true,
                active_mode: Some((2560, 1440, 60)),
                has_restore_snapshot: true,
                device_path: None,
            },
            encoder_caps: HostEncoderCapabilities {
                adapter_name: "Test".into(),
                vendor: "Test".into(),
                h264_hw: true,
                hevc_8bit: true,
                hevc_10bit_hdr: false,
                hevc_444: false,
                av1_encode: false,
                server_codec_mode_support: 1,
                mft_encoders: Vec::new(),
                notes: String::new(),
            },
            paired_clients: Vec::new(),
            pending_pair_requests: Vec::new(),
            stream_telemetry: None,
        };

        // 1. Self-connection blocked (loopback + self Tailscale IP + self LAN IP)
        assert!(check_preconnect_loop_guard("127.0.0.1", "self", &local_ips, Some(&snap)).is_err());
        assert!(check_preconnect_loop_guard("localhost", "self", &local_ips, Some(&snap)).is_err());
        assert!(check_preconnect_loop_guard("100.64.0.10", "self", &local_ips, Some(&snap)).is_err());
        assert!(check_preconnect_loop_guard("192.168.1.20", "self", &local_ips, Some(&snap)).is_err());

        // 2. Reverse-control back to KNIGHT blocked by IP AND by normalized hostname
        assert!(
            check_preconnect_loop_guard("100.64.0.55", "any-name", &local_ips, Some(&snap)).is_err()
        );
        assert!(
            check_preconnect_loop_guard("192.168.1.99", "prismdesk-knight", &local_ips, Some(&snap))
                .is_err()
        );

        // 3. Unrelated peer is allowed
        assert!(
            check_preconnect_loop_guard("100.64.0.77", "DEV-BOX", &local_ips, Some(&snap)).is_ok()
        );

        // 4. HTTP 409 loop-conflict error NEVER retries autopair
        let conflict_err = "远端主机启动/恢复会话失败: HTTP protocol error (status 409): Loopback remote control blocked";
        assert_eq!(
            decide_connect_retry_action(conflict_err, true, false),
            ConnectFailureAction::Fail
        );
    }
}
