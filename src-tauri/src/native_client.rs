//! Tauri IPC bridge for PrismDesk's Native Embedded Streaming Client (`prismdesk-client`).
//!
//! ZERO external `Moonlight.exe`, ZERO `portable.dat`, ZERO `Moonlight.ini`.
//! All streaming runs natively inside `PrismDesk.exe` using statically compiled
//! `moonlight-common-c`, Direct3D 11 + Media Foundation D3D11VA, WASAPI, and a native Win32 window.

use crate::config;
use crate::logger;
use crate::models::{
    ActiveSession, AppRole, LogComponent, LogLevel, PairedHost, PairingSession, PairingStage,
    QualityPreset, QualityPresetId, RemotePowerResult, ShortcutItem, StreamLaunchOptions,
    VideoCodec, WindowMode,
};
use chrono::Utc;
use prismdesk_client::certs::{generate_pairing_pin, parse_pem_certificate, ClientIdentity};
use prismdesk_client::gamestream::{
    normalize_remote_power_delay, validate_host, validate_remote_power_action, GameStreamClient,
    GameStreamError, DEFAULT_REMOTE_POWER_DELAY_SECS,
};
use prismdesk_client::session::{
    self, ClientCodec, NativeConnectRequest, NativeSessionInfo,
};
use prismdesk_client::window::StreamWindowMode;
use std::fs;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::thread;
use std::time::Duration;

static LOG_SINK_INIT: Once = Once::new();
static ACTIVE_PAIRING: OnceLock<Mutex<Option<ActivePairingState>>> = OnceLock::new();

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

fn should_retry_with_autopair(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    let is_unreachable = lower.contains("network/socket error: connect")
        || lower.contains("network/socket error: resolve")
        || lower.contains("connection refused")
        || lower.contains("timed out");
    if is_unreachable {
        return false;
    }
    lower.contains("tls error")
        || lower.contains("certificate")
        || lower.contains("401")
        || lower.contains("403")
        || lower.contains("unpaired")
        || lower.contains("not paired")
        || lower.contains("远端主机启动/恢复会话失败")
        || lower.contains("查询目标主机 /serverinfo 失败")
        || lower.contains("查询目标主机 /applist 失败")
}

fn attempt_tailscale_autopair(
    host_ip: &str,
    fallback_host_name: &str,
    identity: ClientIdentity,
) -> Result<(String, String), String> {
    let ep = crate::network::resolve_transport_endpoint_sync(host_ip)?;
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
    if info.height <= 1080 {
        QualityPresetId::Saver1080p
    } else if info.fps >= 100 {
        QualityPresetId::Smooth1440p120
    } else {
        QualityPresetId::Office1440p60
    }
}

fn to_active_session(info: NativeSessionInfo, preset_override: Option<QualityPresetId>) -> ActiveSession {
    let preset = preset_override.unwrap_or_else(|| infer_preset(&info));
    ActiveSession {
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
    }
}

#[tauri::command]
pub async fn connect_native_session(options: StreamLaunchOptions) -> Result<ActiveSession, String> {
    ensure_client_log_sink();

    let host_ip = validate_host(&options.host_ip).map_err(|e| format!("目标地址非法: {e}"))?;
    let app_name = validate_app_name(&options.app_name)?;
    if !(320..=7680).contains(&options.width) || !(240..=4320).contains(&options.height) {
        return Err(format!(
            "分辨率超出支持范围: {}x{}",
            options.width, options.height
        ));
    }
    if !(15..=240).contains(&options.fps) {
        return Err(format!("帧率超出支持范围: {}fps", options.fps));
    }
    if !(500..=150_000).contains(&options.bitrate_kbps) {
        return Err(format!("码率超出支持范围: {}kbps", options.bitrate_kbps));
    }

    let identity = ensure_client_identity()?;
    let is_ts_peer = is_tailscale_ip(&host_ip);
    let mut pinned_cert = load_pinned_host_cert(&host_ip)
        .filter(|pem| !pem.trim().is_empty() && parse_pem_certificate(pem).is_ok());
    let has_valid_pair = config::is_host_paired_in_config(&host_ip) && pinned_cert.is_some();
    let mut host_name = if options.host_name.trim().is_empty() {
        host_ip.clone()
    } else {
        options.host_name.trim().to_string()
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

    let ep_host_ip = host_ip.clone();
    let endpoint = tokio::task::spawn_blocking(move || {
        crate::network::resolve_transport_endpoint_sync(&ep_host_ip)
    })
    .await
    .map_err(|e| format!("解析网络隧道任务异常: {e}"))??;

    let mut req = NativeConnectRequest {
        host_ip: endpoint.transport_host.clone(),
        logical_host_ip: Some(host_ip.clone()),
        host_name: host_name.clone(),
        app_name: app_name.clone(),
        http_port: endpoint.http_port,
        https_port: endpoint.https_port,
        rtsp_port_override: endpoint.rtsp_port_override,
        pinned_server_cert_pem: pinned_cert,
        certs_dir: config::certs_dir_path(),
        width: options.width,
        height: options.height,
        fps: options.fps,
        bitrate_kbps: options.bitrate_kbps,
        codec: map_codec_to_client(options.codec),
        hdr: options.hdr,
        yuv444: options.yuv444,
        vsync: options.vsync,
        frame_pacing: options.frame_pacing,
        window_mode: map_window_mode(options.window_mode),
        capture_sys_keys: options.capture_sys_keys,
    };

    logger::log_entry(
        LogLevel::Info,
        LogComponent::Client,
        "prismdesk::native_client",
        format!(
            "启动内置原生串流窗口 -> {} ({}) [{}x{} @{}fps, {:?}]",
            host_name,
            host_ip,
            options.width,
            options.height,
            options.fps,
            options.codec,
        ),
    );

    let preset = options.preset;
    let first_req = req.clone();
    let first_attempt = tokio::task::spawn_blocking(move || session::start_native_session(first_req))
        .await
        .map_err(|e| format!("启动串流任务异常: {e}"))?;

    let info = match first_attempt {
        Ok(session_info) => session_info,
        Err(first_err)
            if !did_autopair && is_ts_peer && should_retry_with_autopair(&first_err) =>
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
                    tokio::task::spawn_blocking(move || session::start_native_session(req))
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

    let _ = config::record_recent_host(&host_ip);
    Ok(to_active_session(info, Some(preset)))
}

#[tauri::command]
pub async fn disconnect_native_session(host_ip: String) -> Result<bool, String> {
    ensure_client_log_sink();
    let target = validate_host(&host_ip).map_err(|e| format!("目标地址非法: {e}"))?;
    let target_for_log = target.clone();
    let stopped = tokio::task::spawn_blocking(move || session::disconnect_local_session(&target))
        .await
        .map_err(|e| format!("断开本地串流会话任务异常: {e}"))?;
    logger::log_entry(
        LogLevel::Info,
        LogComponent::Client,
        "prismdesk::native_client",
        format!(
            "本地安全断开会话 {}（stopped={}，未向远端发送 /cancel）",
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

/// Internal cleanup hook called by `tray.rs` when quitting PrismDesk cleanly.
pub fn stop_all_local_sessions_silent() {
    session::stop_all_local_sessions();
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

#[tauri::command]
pub fn get_quality_presets() -> Result<Vec<QualityPreset>, String> {
    Ok(vec![
        QualityPreset {
            id: QualityPresetId::Office1440p60,
            name: "办公极清 2K 60fps".to_string(),
            tagline: "原生 2560×1440 · 点对点锐利文字 · 默认推荐".to_string(),
            description: "2560×1440 @ 60fps · 40 Mbps HEVC 8-bit (SDR) · 默认无边框全屏实现 2K 物理像素 1:1 清晰显示，按 Left Ctrl+Alt+Shift+X 可切窗口化。".to_string(),
            width: 2560,
            height: 1440,
            fps: 60,
            bitrate_kbps: 40_000,
            codec: VideoCodec::Hevc,
            hdr: false,
            yuv444: false,
            vsync: false,
            frame_pacing: false,
            window_mode: WindowMode::Borderless,
            absolute_mouse: true,
            capture_sys_keys: false,
            badges: vec![
                "默认 2K".to_string(),
                "HEVC 8-bit SDR".to_string(),
                "无边框全屏".to_string(),
            ],
            capability_note: "诚实标注：SDR 默认 HEVC 8-bit（BT.709）；被控端自动启用 2K 原生/虚拟屏输出，开启 HDR 时自动协商 HEVC Main10（10-bit）。".to_string(),
            is_default: true,
        },
        QualityPreset {
            id: QualityPresetId::Smooth1440p120,
            name: "丝滑高刷 1440p120".to_string(),
            tagline: "高刷桌面 / 顺滑拖拽与视频回放".to_string(),
            description: "2560×1440 @ 120fps · 65 Mbps HEVC 8-bit · 配合 Tailscale 直连与零缓冲 Flip-Discard 呈现实现极低延迟。".to_string(),
            width: 2560,
            height: 1440,
            fps: 120,
            bitrate_kbps: 65_000,
            codec: VideoCodec::Hevc,
            hdr: false,
            yuv444: false,
            vsync: false,
            frame_pacing: false,
            window_mode: WindowMode::Borderless,
            absolute_mouse: true,
            capture_sys_keys: false,
            badges: vec![
                "120Hz 高刷".to_string(),
                "低延迟直出".to_string(),
                "无边框全屏".to_string(),
            ],
            capability_note: "需 Tailscale Direct 直连且双方 GPU 支持 HEVC 1440p120 硬件编解码。".to_string(),
            is_default: false,
        },
        QualityPreset {
            id: QualityPresetId::Saver1080p,
            name: "省流 1080p".to_string(),
            tagline: "弱网 / 移动热点 / DERP 中继保底".to_string(),
            description: "1920×1080 @ 60fps · 15 Mbps HEVC 8-bit · 在外出热点或中继环境下保持稳定清晰与低卡顿。".to_string(),
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 15_000,
            codec: VideoCodec::Hevc,
            hdr: false,
            yuv444: false,
            vsync: false,
            frame_pacing: false,
            window_mode: WindowMode::Windowed,
            absolute_mouse: true,
            capture_sys_keys: false,
            badges: vec![
                "省流稳连".to_string(),
                "15 Mbps".to_string(),
                "热点友好".to_string(),
            ],
            capability_note: "如外出网络丢包严重，可在此基础上切换为 H.264 兼容编码。".to_string(),
            is_default: false,
        },
    ])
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
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_enforce_honest_defaults_and_1to1_mouse() {
        let presets = get_quality_presets().expect("presets");
        assert_eq!(presets.len(), 3);
        let default_preset = presets.iter().find(|p| p.is_default).expect("default preset");
        assert_eq!(default_preset.id, QualityPresetId::Office1440p60);
        assert_eq!(default_preset.width, 2560);
        assert_eq!(default_preset.height, 1440);
        assert_eq!(default_preset.fps, 60);
        assert!(!default_preset.hdr);
        assert!(!default_preset.vsync);
        assert!(!default_preset.frame_pacing);
        assert!(default_preset.absolute_mouse);
        assert!(!default_preset.capture_sys_keys);
    }

    #[test]
    fn shortcuts_cover_all_four_chord_actions_including_privacy() {
        let items = get_shortcut_cheatsheet().expect("shortcuts");
        assert_eq!(items.len(), 4);
        assert!(items.iter().all(|s| s.keys.starts_with("Ctrl + Alt + Shift + ")));
        assert!(items.iter().any(|s| s.keys == "Ctrl + Alt + Shift + P"));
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
}
