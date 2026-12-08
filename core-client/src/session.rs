//! Native streaming session lifecycle manager wiring GameStream HTTPS + `moonlight-common-c`
//! + Direct3D 11/MFT video decoder + WASAPI audio + native Win32 streaming window.
//!
//! CRITICAL SAFETY RULE:
//! `disconnect_session()` ONLY invokes `LiStopConnection()` locally and closes the local
//! streaming window. It NEVER sends `/cancel` to the remote host.

use crate::audio::WasapiOpusAudioRenderer;
use crate::certs::{random_bytes, ClientIdentity};
use crate::decoder::{has_mft_decoder_for_codec, D3d11MftVideoRenderer, DecoderMetrics};
use crate::ffi;
use crate::gamestream::{
    GameStreamClient, GameStreamError, LaunchParameters, DEFAULT_HTTPS_PORT, DEFAULT_HTTP_PORT,
};
use crate::window::{spawn_stream_window, StreamWindowConfig, StreamWindowHandle, StreamWindowMode};
use chrono::Utc;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientCodec {
    Hevc,
    H264,
}

#[derive(Debug, Clone)]
pub struct NativeConnectRequest {
    pub host_ip: String,
    /// Optional logical peer IP (e.g. `100.64.x.y`) when `host_ip` is a local tunnel (`127.0.0.1`).
    pub logical_host_ip: Option<String>,
    pub host_name: String,
    pub app_name: String,
    pub http_port: u16,
    pub https_port: u16,
    pub rtsp_port_override: Option<u16>,
    pub pinned_server_cert_pem: Option<String>,
    pub certs_dir: PathBuf,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub codec: ClientCodec,
    pub hdr: bool,
    pub yuv444: bool,
    pub vsync: bool,
    pub frame_pacing: bool,
    pub window_mode: StreamWindowMode,
    pub capture_sys_keys: bool,
}

#[derive(Debug, Clone)]
pub struct NativeSessionInfo {
    pub session_id: String,
    pub host_ip: String,
    pub host_name: String,
    pub app_name: String,
    pub started_at: String,
    pub codec: ClientCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

pub type LogCallback = Arc<dyn Fn(&str, &str) + Send + Sync>;

static GLOBAL_LOG_CB: OnceLock<Mutex<Option<LogCallback>>> = OnceLock::new();
static GLOBAL_VIDEO_RENDERER: OnceLock<Mutex<Option<D3d11MftVideoRenderer>>> = OnceLock::new();
static GLOBAL_AUDIO_RENDERER: OnceLock<Mutex<Option<WasapiOpusAudioRenderer>>> = OnceLock::new();
static GLOBAL_ACTIVE_SESSION: OnceLock<Mutex<Option<ActiveNativeSession>>> = OnceLock::new();
static GLOBAL_FORWARD_INPUT: OnceLock<Mutex<Option<Arc<AtomicBool>>>> = OnceLock::new();
static LAST_STAGE_FAILURE: OnceLock<Mutex<Option<(i32, i32)>>> = OnceLock::new();
/// Serializes all `LiStartConnection` / `LiStopConnection` calls (moonlight-common-c uses global non-thread-safe state).
static LIMELIGHT_LIFECYCLE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static LIMELIGHT_CONNECTED: AtomicBool = AtomicBool::new(false);
static GLOBAL_STREAM_ACTIVE: AtomicBool = AtomicBool::new(false);

struct ActiveNativeSession {
    info: NativeSessionInfo,
    window: Arc<StreamWindowHandle>,
    stopping: Arc<AtomicBool>,
}

fn log_sink_slot() -> &'static Mutex<Option<LogCallback>> {
    GLOBAL_LOG_CB.get_or_init(|| Mutex::new(None))
}

fn video_renderer_slot() -> &'static Mutex<Option<D3d11MftVideoRenderer>> {
    GLOBAL_VIDEO_RENDERER.get_or_init(|| Mutex::new(None))
}

fn audio_renderer_slot() -> &'static Mutex<Option<WasapiOpusAudioRenderer>> {
    GLOBAL_AUDIO_RENDERER.get_or_init(|| Mutex::new(None))
}

fn active_session_slot() -> &'static Mutex<Option<ActiveNativeSession>> {
    GLOBAL_ACTIVE_SESSION.get_or_init(|| Mutex::new(None))
}

fn forward_input_slot() -> &'static Mutex<Option<Arc<AtomicBool>>> {
    GLOBAL_FORWARD_INPUT.get_or_init(|| Mutex::new(None))
}

fn last_stage_failure_slot() -> &'static Mutex<Option<(i32, i32)>> {
    LAST_STAGE_FAILURE.get_or_init(|| Mutex::new(None))
}

fn limelight_lock() -> &'static Mutex<()> {
    LIMELIGHT_LIFECYCLE_LOCK.get_or_init(|| Mutex::new(()))
}

fn set_global_forward_input(enabled: bool) {
    if let Ok(guard) = forward_input_slot().lock() {
        if let Some(flag) = guard.as_ref() {
            flag.store(enabled, Ordering::Release);
        }
    }
}

/// Safely stops an active `moonlight-common-c` connection under `LIMELIGHT_LIFECYCLE_LOCK`,
/// guaranteeing `LiStopConnection()` is never invoked concurrently with `LiStartConnection()`
/// or duplicated after `LiStartConnection()` already failed and rolled back internally.
fn stop_limelight_serialized() {
    unsafe {
        ffi::LiInterruptConnection();
    }
    let _guard = limelight_lock().lock().unwrap_or_else(|e| e.into_inner());
    if LIMELIGHT_CONNECTED.swap(false, Ordering::AcqRel) {
        unsafe {
            ffi::LiStopConnection();
        }
    }
}

/// Registers a global log sink receiving all `core-client` and `moonlight-common-c` logs.
pub fn install_log_sink(cb: LogCallback) {
    if let Ok(mut guard) = log_sink_slot().lock() {
        *guard = Some(cb);
    }
    unsafe {
        ffi::prismdesk_set_ml_log_sink(Some(ml_log_sink_trampoline));
    }
}

pub fn emit_log(level: &str, msg: impl AsRef<str>) {
    if let Ok(guard) = log_sink_slot().lock() {
        if let Some(cb) = guard.as_ref() {
            cb(level, msg.as_ref());
        }
    }
}

unsafe extern "C" fn ml_log_sink_trampoline(msg: *const c_char) {
    if msg.is_null() {
        return;
    }
    if let Ok(s) = CStr::from_ptr(msg).to_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            emit_log("debug", format!("[limelight] {trimmed}"));
        }
    }
}

// --- moonlight-common-c Decoder Callbacks ---

unsafe extern "C" fn dr_setup(
    video_format: c_int,
    width: c_int,
    height: c_int,
    redraw_rate: c_int,
    context: *mut c_void,
    dr_flags: c_int,
) -> c_int {
    let hwnd_raw = context as isize;
    let vsync = (dr_flags & 1) != 0;
    let logger: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|m| emit_log("info", m));

    match D3d11MftVideoRenderer::new(
        hwnd_raw,
        video_format,
        width.max(16) as u32,
        height.max(16) as u32,
        redraw_rate.max(1) as u32,
        vsync,
        logger,
    ) {
        Ok(renderer) => {
            if let Ok(mut slot) = video_renderer_slot().lock() {
                *slot = Some(renderer);
            }
            0
        }
        Err(err) => {
            emit_log("error", format!("视频解码器初始化失败: {err}"));
            -1
        }
    }
}

unsafe extern "C" fn dr_start() {
    emit_log("info", "原生视频解码管线已启动 (D3D11 + Media Foundation)");
}

unsafe extern "C" fn dr_stop() {
    if let Ok(mut slot) = video_renderer_slot().lock() {
        if let Some(r) = slot.as_mut() {
            r.flush();
        }
    }
}

unsafe extern "C" fn dr_cleanup() {
    if let Ok(mut slot) = video_renderer_slot().lock() {
        *slot = None;
    }
}

unsafe extern "C" fn dr_submit_decode_unit(du: *mut ffi::DECODE_UNIT) -> c_int {
    if du.is_null() {
        return ffi::DR_OK;
    }
    let (status, metrics): (c_int, Option<DecoderMetrics>) =
        if let Ok(mut slot) = video_renderer_slot().lock() {
            if let Some(renderer) = slot.as_mut() {
                let st = renderer.submit_decode_unit(&*du);
                let m = renderer.metrics_snapshot();
                (st, Some(m))
            } else {
                (ffi::DR_OK, None)
            }
        } else {
            (ffi::DR_OK, None)
        };

    if let Some(metrics) = metrics {
        if let Ok(active) = active_session_slot().lock() {
            if let Some(sess) = active.as_ref() {
                sess.window.update_metrics(&metrics);
            }
        }
    }
    status
}

// --- moonlight-common-c Audio Callbacks ---

unsafe extern "C" fn ar_init(
    _audio_config: c_int,
    opus_config: *const ffi::OPUS_MULTISTREAM_CONFIGURATION,
    _context: *mut c_void,
    _ar_flags: c_int,
) -> c_int {
    if opus_config.is_null() {
        return -1;
    }
    let logger: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|m| emit_log("info", m));
    match WasapiOpusAudioRenderer::init(&*opus_config, logger) {
        Ok(renderer) => {
            if let Ok(mut slot) = audio_renderer_slot().lock() {
                *slot = Some(renderer);
            }
            0
        }
        Err(err) => {
            emit_log("warn", format!("WASAPI 音频初始化失败（已降级静音）: {err}"));
            0
        }
    }
}

unsafe extern "C" fn ar_start() {
    if let Ok(slot) = audio_renderer_slot().lock() {
        if let Some(r) = slot.as_ref() {
            r.start();
        }
    }
}

unsafe extern "C" fn ar_stop() {
    if let Ok(slot) = audio_renderer_slot().lock() {
        if let Some(r) = slot.as_ref() {
            r.stop();
        }
    }
}

unsafe extern "C" fn ar_cleanup() {
    if let Ok(mut slot) = audio_renderer_slot().lock() {
        *slot = None;
    }
}

unsafe extern "C" fn ar_decode_and_play(sample_data: *mut c_char, sample_len: c_int) {
    let bytes: &[u8] = if sample_data.is_null() || sample_len <= 0 {
        &[]
    } else {
        std::slice::from_raw_parts(sample_data as *const u8, sample_len as usize)
    };
    if let Ok(mut slot) = audio_renderer_slot().lock() {
        if let Some(r) = slot.as_mut() {
            r.decode_and_play(bytes);
        }
    }
}

// --- moonlight-common-c Connection Listener Callbacks ---

unsafe extern "C" fn cl_stage_starting(stage: c_int) {
    emit_log("debug", format!("串流阶段开始: {}", ffi::stage_name(stage)));
}

unsafe extern "C" fn cl_stage_complete(stage: c_int) {
    emit_log("debug", format!("串流阶段完成: {}", ffi::stage_name(stage)));
}

unsafe extern "C" fn cl_stage_failed(stage: c_int, error_code: c_int) {
    if let Ok(mut slot) = last_stage_failure_slot().lock() {
        *slot = Some((stage, error_code));
    }
    emit_log(
        "error",
        format!(
            "串流阶段失败: {} (error_code={})",
            ffi::stage_name(stage),
            error_code
        ),
    );
}

unsafe extern "C" fn cl_connection_started() {
    GLOBAL_STREAM_ACTIVE.store(true, Ordering::Release);
    set_global_forward_input(true);
    emit_log("info", "moonlight-common-c 串流通道已建立，开始原生硬解渲染");
    if let Ok(active) = active_session_slot().lock() {
        if let Some(sess) = active.as_ref() {
            sess.window.update_status("已连接 · 等待首帧画面...");
        }
    }
}

unsafe extern "C" fn cl_connection_terminated(error_code: c_int) {
    GLOBAL_STREAM_ACTIVE.store(false, Ordering::Release);
    set_global_forward_input(false);
    emit_log(
        if error_code == 0 { "info" } else { "warn" },
        format!("远端串流会话结束 (error_code={error_code})"),
    );
    if let Ok(active) = active_session_slot().lock() {
        if let Some(sess) = active.as_ref() {
            sess.window.request_close();
        }
    }
}

unsafe extern "C" fn cl_connection_status_update(status: c_int) {
    if status == ffi::CONN_STATUS_POOR {
        emit_log("warn", "当前网络抖动或丢包较高，建议检查 Tailscale 直连状态");
    }
}

/// Computes `STREAM_CONFIGURATION.supportedVideoFormats` matching honest PrismDesk GPU matrix.
/// Always includes `VIDEO_FORMAT_H264` as fallback alongside HEVC so RTSP codec negotiation
/// succeeds even when a remote host only supports H.264.
pub fn build_supported_video_formats(codec: ClientCodec, hdr: bool, yuv444: bool) -> i32 {
    match codec {
        ClientCodec::Hevc => {
            let mut mask = ffi::VIDEO_FORMAT_H265 | ffi::VIDEO_FORMAT_H264;
            if hdr {
                mask |= ffi::VIDEO_FORMAT_H265_MAIN10;
            }
            if yuv444 {
                mask |= ffi::VIDEO_FORMAT_H265_REXT8_444;
                if hdr {
                    mask |= ffi::VIDEO_FORMAT_H265_REXT10_444;
                }
            }
            mask
        }
        ClientCodec::H264 => {
            let mut mask = ffi::VIDEO_FORMAT_H264;
            if yuv444 {
                mask |= ffi::VIDEO_FORMAT_H264_HIGH8_444;
            }
            mask
        }
    }
}

/// Resolves the effective client video codec & `supportedVideoFormats` mask based on
/// whether the local machine has a usable HEVC Media Foundation decoder MFT.
pub fn resolve_effective_codec_and_formats(
    requested: ClientCodec,
    hdr: bool,
    yuv444: bool,
    hevc_mft_available: bool,
) -> (ClientCodec, i32) {
    let effective = if requested == ClientCodec::Hevc && !hevc_mft_available {
        ClientCodec::H264
    } else {
        requested
    };
    let effective_hdr = hdr && effective == ClientCodec::Hevc;
    let mask = build_supported_video_formats(effective, effective_hdr, yuv444);
    (effective, mask)
}

/// Starts a native embedded streaming session inside `PrismDesk.exe`.
pub fn start_native_session(req: NativeConnectRequest) -> Result<NativeSessionInfo, String> {
    // Stop any previous active local session cleanly and wait for Limelight teardown
    // before opening new sockets or calling LiStartConnection().
    stop_all_local_sessions();

    let identity = ClientIdentity::load_or_generate_in(&req.certs_dir)
        .map_err(|e| format!("加载 PrismDesk 客户端证书失败: {e}"))?;

    let http_port = if req.http_port == 0 {
        DEFAULT_HTTP_PORT
    } else {
        req.http_port
    };
    let https_port = if req.https_port == 0 {
        DEFAULT_HTTPS_PORT
    } else {
        req.https_port
    };

    let mut gs = GameStreamClient::new(
        &req.host_ip,
        http_port,
        https_port,
        identity,
        req.pinned_server_cert_pem.as_deref(),
    )
    .map_err(|e| format!("初始化 GameStream 客户端失败: {e}"))?;

    emit_log(
        "info",
        format!(
            "正在连接 {} ({}) [{}x{} @{}fps, {}kbps]...",
            req.host_name, req.host_ip, req.width, req.height, req.fps, req.bitrate_kbps
        ),
    );

    // 1. Fetch /serverinfo: prefer HTTPS when a server cert is pinned so TLS/cert errors
    // propagate accurately (enabling auto-pair retry); update gs.https_port from host response.
    let server_info = match gs.get_server_info_https() {
        Ok(info) => info,
        Err(https_err) => {
            if matches!(https_err, GameStreamError::Tls(_))
                && req.pinned_server_cert_pem.is_some()
            {
                return Err(format!("查询目标主机 /serverinfo 失败: {https_err}"));
            }
            gs.get_server_info_http()
                .map_err(|e| format!("查询目标主机 /serverinfo 失败: {e} (HTTPS: {https_err})"))?
        }
    };
    // Only adopt server-advertised https_port when caller used default ports (not a dynamic local tunnel).
    if server_info.https_port > 0 && https_port == DEFAULT_HTTPS_PORT {
        gs.https_port = server_info.https_port;
    }

    // 2. Resolve target app ID from /applist (propagate auth/TLS errors; fallback id=1 only on parse/missing)
    let app_id = match gs.get_app_list() {
        Ok(apps) => apps
            .iter()
            .find(|a| a.title.eq_ignore_ascii_case(req.app_name.trim()))
            .or_else(|| {
                apps.iter()
                    .find(|a| a.title.to_ascii_lowercase().contains("desktop"))
            })
            .or_else(|| apps.first())
            .map(|a| a.id)
            .unwrap_or(1),
        Err(err @ GameStreamError::Tls(_)) => {
            return Err(format!("查询目标主机 /applist 失败: {err}"));
        }
        Err(err @ GameStreamError::Http { status: 401 | 403, .. }) => {
            return Err(format!("查询目标主机 /applist 失败: {err}"));
        }
        Err(err) => {
            emit_log(
                "warn",
                format!("读取 /applist 失败，回退默认桌面 app_id=1: {err}"),
            );
            1
        }
    };

    // 3. Probe local client HEVC MFT availability so we never negotiate HEVC without a decoder
    let hevc_mft_available = if req.codec == ClientCodec::Hevc {
        has_mft_decoder_for_codec(true)
    } else {
        true
    };
    let (effective_codec, supported_video_formats) =
        resolve_effective_codec_and_formats(req.codec, req.hdr, req.yuv444, hevc_mft_available);
    let effective_hdr = req.hdr && effective_codec == ClientCodec::Hevc;
    if req.codec == ClientCodec::Hevc && effective_codec == ClientCodec::H264 {
        emit_log(
            "warn",
            "本机未检测到 Windows HEVC 解码器 MFT，已自动降级协商 H.264 硬解以避免白屏",
        );
    }

    // 4. Generate session AES key/IV and call /launch or /resume
    let rikey: [u8; 16] = random_bytes();
    let rikey_id_bytes: [u8; 4] = random_bytes();
    let rikey_id = u32::from_be_bytes(rikey_id_bytes);

    let launch_params = LaunchParameters {
        app_id,
        width: req.width,
        height: req.height,
        fps: req.fps,
        bitrate_kbps: req.bitrate_kbps,
        hdr: effective_hdr,
        local_audio: false,
        audio_configuration: ffi::AUDIO_CONFIGURATION_STEREO,
        rikey,
        rikey_id,
    };

    let launch_resp = gs
        .launch_or_resume(&server_info, &launch_params)
        .map_err(|e| format!("远端主机启动/恢复会话失败: {e}"))?;

    emit_log(
        "info",
        format!(
            "GameStream {} 成功: rtsp={}",
            if launch_resp.resumed {
                "/resume"
            } else {
                "/launch"
            },
            launch_resp.session_url
        ),
    );

    // 5. Create the native Win32 streaming window owned by PrismDesk.exe
    let codec_label = match (effective_codec, effective_hdr) {
        (ClientCodec::Hevc, true) => "HEVC Main10",
        (ClientCodec::Hevc, false) => "HEVC 8-bit",
        (ClientCodec::H264, _) => "H.264",
    }
    .to_string();

    let stopping = Arc::new(AtomicBool::new(false));
    let forward_input = Arc::new(AtomicBool::new(false));
    if let Ok(mut slot) = forward_input_slot().lock() {
        *slot = Some(forward_input.clone());
    }
    let stopping_for_cb = stopping.clone();
    let forward_for_cb = forward_input.clone();

    let shutdown_in_flight = Arc::new(AtomicBool::new(false));
    let shutdown_host_ip = req.host_ip.clone();
    let shutdown_host_name = req.host_name.clone();
    let shutdown_https_port = gs.https_port;
    let shutdown_identity = gs.identity.clone();
    let shutdown_pinned_cert = req.pinned_server_cert_pem.clone();

    let privacy_in_flight = Arc::new(AtomicBool::new(false));
    let privacy_host_ip = req.host_ip.clone();
    let privacy_host_name = req.host_name.clone();
    let privacy_https_port = gs.https_port;
    let privacy_identity = gs.identity.clone();
    let privacy_pinned_cert = req.pinned_server_cert_pem.clone();

    let lock_in_flight = Arc::new(AtomicBool::new(false));
    let lock_host_ip = req.host_ip.clone();
    let lock_host_name = req.host_name.clone();
    let lock_https_port = gs.https_port;
    let lock_identity = gs.identity.clone();
    let lock_pinned_cert = req.pinned_server_cert_pem.clone();

    let initial_privacy_host_ip = req.host_ip.clone();
    let initial_privacy_host_name = req.host_name.clone();
    let initial_privacy_https_port = gs.https_port;
    let initial_privacy_identity = gs.identity.clone();
    let initial_privacy_pinned_cert = req.pinned_server_cert_pem.clone();

    let window = Arc::new(spawn_stream_window(
        StreamWindowConfig {
            title: format!("PrismDesk — {} ({})", req.host_name, req.app_name),
            host_name: req.host_name.clone(),
            codec_label,
            width: req.width,
            height: req.height,
            fps: req.fps,
            window_mode: req.window_mode,
            capture_sys_keys: req.capture_sys_keys,
        },
        forward_input.clone(),
        Arc::new(|w, h| {
            if let Ok(mut slot) = video_renderer_slot().lock() {
                if let Some(r) = slot.as_mut() {
                    r.resize(w, h);
                }
            }
        }),
        Arc::new(move || {
            if !stopping_for_cb.swap(true, Ordering::AcqRel) {
                emit_log("info", "串流窗口关闭，执行本地安全断开 LiStopConnection（保留远端桌面）");
                GLOBAL_STREAM_ACTIVE.store(false, Ordering::Release);
                forward_for_cb.store(false, Ordering::Release);
                if let Ok(mut active) = active_session_slot().lock() {
                    *active = None;
                }
                // Run LiStopConnection serialized under LIMELIGHT_LIFECYCLE_LOCK off the UI thread
                thread::Builder::new()
                    .name("prismdesk-limelight-stop".to_string())
                    .spawn(stop_limelight_serialized)
                    .ok();
            }
        }),
        Arc::new(move |target_enable: bool| {
            if privacy_in_flight.swap(true, Ordering::AcqRel) {
                return;
            }
            let in_flight = privacy_in_flight.clone();
            let host_ip = privacy_host_ip.clone();
            let host_name = privacy_host_name.clone();
            let identity = privacy_identity.clone();
            let pinned_cert = privacy_pinned_cert.clone();
            let https_port = privacy_https_port;

            thread::Builder::new()
                .name("prismdesk-hud-remote-privacy".to_string())
                .spawn(move || {
                    let update = crate::gamestream::RemotePrivacyUpdate::all(target_enable);
                    let result = crate::gamestream::set_remote_privacy(
                        &host_ip,
                        https_port,
                        &identity,
                        pinned_cert.as_deref(),
                        &update,
                    );
                    let (active_opt, supported) = match result {
                        Ok(resp) => {
                            emit_log(
                                "info",
                                format!(
                                    "远端 {} ({}) 隐私模式已{}: blackout={}, mute_mode={}, input_blocked={} ({})",
                                    host_name,
                                    host_ip,
                                    if resp.privacy_active { "开启" } else { "关闭" },
                                    resp.blackout_active,
                                    resp.mute_mode,
                                    resp.input_blocked,
                                    resp.message
                                ),
                            );
                            (Some(resp.privacy_active), true)
                        }
                        Err(err) if err.is_not_found() => {
                            emit_log(
                                "warn",
                                format!(
                                    "远端 {} ({}) 不支持 /privacy 隐私控制接口: {err}",
                                    host_name, host_ip
                                ),
                            );
                            (None, false)
                        }
                        Err(err) => {
                            emit_log(
                                "error",
                                format!(
                                    "向 {} ({}) 切换远端隐私模式失败: {err}",
                                    host_name, host_ip
                                ),
                            );
                            (None, true)
                        }
                    };
                    if let Ok(active) = active_session_slot().lock() {
                        if let Some(sess) = active.as_ref() {
                            sess.window.notify_privacy_toggle_result(active_opt, supported);
                        }
                    }
                    in_flight.store(false, Ordering::Release);
                })
                .ok();
        }),
        Arc::new(move || {
            if lock_in_flight.swap(true, Ordering::AcqRel) {
                return;
            }
            let in_flight = lock_in_flight.clone();
            let host_ip = lock_host_ip.clone();
            let host_name = lock_host_name.clone();
            let identity = lock_identity.clone();
            let pinned_cert = lock_pinned_cert.clone();
            let https_port = lock_https_port;

            thread::Builder::new()
                .name("prismdesk-hud-remote-lock".to_string())
                .spawn(move || {
                    let result = crate::gamestream::send_remote_power(
                        &host_ip,
                        https_port,
                        &identity,
                        pinned_cert.as_deref(),
                        "lock",
                        0,
                    );
                    let ok = match result {
                        Ok(resp) => {
                            emit_log(
                                "info",
                                format!(
                                    "已向 {} ({}) 发送远端锁屏指令: {}",
                                    host_name, host_ip, resp.message
                                ),
                            );
                            resp.accepted
                        }
                        Err(err) => {
                            emit_log(
                                "error",
                                format!("向 {} ({}) 发送远端锁屏指令失败: {err}", host_name, host_ip),
                            );
                            false
                        }
                    };
                    if let Ok(active) = active_session_slot().lock() {
                        if let Some(sess) = active.as_ref() {
                            sess.window.notify_lock_result(ok);
                        }
                    }
                    in_flight.store(false, Ordering::Release);
                })
                .ok();
        }),
        Arc::new(move || {
            if shutdown_in_flight.swap(true, Ordering::AcqRel) {
                return;
            }
            let in_flight = shutdown_in_flight.clone();
            let host_ip = shutdown_host_ip.clone();
            let host_name = shutdown_host_name.clone();
            let identity = shutdown_identity.clone();
            let pinned_cert = shutdown_pinned_cert.clone();
            let https_port = shutdown_https_port;

            thread::Builder::new()
                .name("prismdesk-hud-remote-power".to_string())
                .spawn(move || {
                    let result = crate::gamestream::send_remote_power(
                        &host_ip,
                        https_port,
                        &identity,
                        pinned_cert.as_deref(),
                        "shutdown",
                        5,
                    );
                    let ok = match result {
                        Ok(resp) => {
                            emit_log(
                                "info",
                                format!(
                                    "已向 {} ({}) 发送远程关机指令（{}秒后关机）: {}",
                                    host_name, host_ip, resp.delay_secs, resp.message
                                ),
                            );
                            resp.accepted
                        }
                        Err(err) => {
                            emit_log(
                                "error",
                                format!("向 {} ({}) 发送远程关机指令失败: {err}", host_name, host_ip),
                            );
                            false
                        }
                    };
                    if let Ok(active) = active_session_slot().lock() {
                        if let Some(sess) = active.as_ref() {
                            sess.window.notify_shutdown_result(ok);
                        }
                    }
                    in_flight.store(false, Ordering::Release);
                })
                .ok();
        }),
        Arc::new(|m| emit_log("info", m)),
    )?);

    let logical_ip = req
        .logical_host_ip
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| req.host_ip.clone());
    let session_id = format!(
        "native-{}-{}",
        logical_ip.replace(['.', ':'], "-"),
        Utc::now().timestamp_millis()
    );
    let session_info = NativeSessionInfo {
        session_id,
        host_ip: logical_ip,
        host_name: req.host_name.clone(),
        app_name: req.app_name.clone(),
        started_at: Utc::now().to_rfc3339(),
        codec: effective_codec,
        width: req.width,
        height: req.height,
        fps: req.fps,
    };

    if let Ok(mut slot) = active_session_slot().lock() {
        *slot = Some(ActiveNativeSession {
            info: session_info.clone(),
            window: window.clone(),
            stopping: stopping.clone(),
        });
    }

    // 6. Start moonlight-common-c connection under LIMELIGHT_LIFECYCLE_LOCK and wait for
    // handshake + stream start result before returning Ok to Tauri!
    let hwnd_raw = window.hwnd_raw();
    let host_ip_c = CString::new(req.host_ip.clone()).map_err(|e| e.to_string())?;
    let app_ver_c = CString::new(server_info.app_version.clone()).map_err(|e| e.to_string())?;
    let effective_rtsp_url = match req.rtsp_port_override {
        Some(port) if port > 0 => rewrite_rtsp_url_port(&launch_resp.session_url, &req.host_ip, port),
        _ => launch_resp.session_url.clone(),
    };
    let gfe_ver_c = CString::new(server_info.gfe_version.clone()).map_err(|e| e.to_string())?;
    let rtsp_url_c = CString::new(effective_rtsp_url).map_err(|e| e.to_string())?;
    let server_codec_support = server_info.server_codec_mode_support;
    let vsync_flag = if req.vsync { 1 } else { 0 };
    let (conn_tx, conn_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let window_for_conn = window.clone();
    let stopping_for_conn = stopping.clone();

    thread::Builder::new()
        .name("prismdesk-limelight-conn".to_string())
        .spawn(move || unsafe {
            let _lifecycle = limelight_lock().lock().unwrap_or_else(|e| e.into_inner());

            // Ensure any lingering previous connection is completely stopped before starting anew
            if LIMELIGHT_CONNECTED.swap(false, Ordering::AcqRel) {
                ffi::LiStopConnection();
            }
            if let Ok(mut slot) = last_stage_failure_slot().lock() {
                *slot = None;
            }

            let mut srv_info: ffi::SERVER_INFORMATION = std::mem::zeroed();
            ffi::LiInitializeServerInformation(&mut srv_info);
            srv_info.address = host_ip_c.as_ptr();
            srv_info.serverInfoAppVersion = app_ver_c.as_ptr();
            srv_info.serverInfoGfeVersion = gfe_ver_c.as_ptr();
            srv_info.rtspSessionUrl = rtsp_url_c.as_ptr();
            srv_info.serverCodecModeSupport = server_codec_support;

            let mut stream_cfg: ffi::STREAM_CONFIGURATION = std::mem::zeroed();
            ffi::LiInitializeStreamConfiguration(&mut stream_cfg);
            stream_cfg.width = req.width as c_int;
            stream_cfg.height = req.height as c_int;
            stream_cfg.fps = req.fps as c_int;
            stream_cfg.bitrate = req.bitrate_kbps as c_int;
            stream_cfg.packetSize = 1024;
            stream_cfg.streamingRemotely = ffi::STREAM_CFG_AUTO;
            stream_cfg.audioConfiguration = ffi::AUDIO_CONFIGURATION_STEREO;
            stream_cfg.supportedVideoFormats = supported_video_formats;
            stream_cfg.clientRefreshRateX100 = (req.fps * 100) as c_int;
            stream_cfg.colorSpace = if effective_hdr {
                ffi::COLORSPACE_REC_2020
            } else {
                ffi::COLORSPACE_REC_709
            };
            stream_cfg.colorRange = ffi::COLOR_RANGE_LIMITED;
            stream_cfg.encryptionFlags = ffi::ENCFLG_ALL;

            for i in 0..16 {
                stream_cfg.remoteInputAesKey[i] = rikey[i] as c_char;
            }
            let iv_be = rikey_id.to_be_bytes();
            for i in 0..4 {
                stream_cfg.remoteInputAesIv[i] = iv_be[i] as c_char;
            }

            let mut dr_cbs = ffi::DECODER_RENDERER_CALLBACKS::default();
            ffi::LiInitializeVideoCallbacks(&mut dr_cbs);
            dr_cbs.setup = Some(dr_setup);
            dr_cbs.start = Some(dr_start);
            dr_cbs.stop = Some(dr_stop);
            dr_cbs.cleanup = Some(dr_cleanup);
            dr_cbs.submitDecodeUnit = Some(dr_submit_decode_unit);
            dr_cbs.capabilities = ffi::CAPABILITY_DIRECT_SUBMIT;

            let mut ar_cbs = ffi::AUDIO_RENDERER_CALLBACKS::default();
            ffi::LiInitializeAudioCallbacks(&mut ar_cbs);
            ar_cbs.init = Some(ar_init);
            ar_cbs.start = Some(ar_start);
            ar_cbs.stop = Some(ar_stop);
            ar_cbs.cleanup = Some(ar_cleanup);
            ar_cbs.decodeAndPlaySample = Some(ar_decode_and_play);
            ar_cbs.capabilities = ffi::CAPABILITY_SUPPORTS_ARBITRARY_AUDIO_DURATION;

            let mut cl_cbs = ffi::CONNECTION_LISTENER_CALLBACKS::default();
            ffi::LiInitializeConnectionCallbacks(&mut cl_cbs);
            cl_cbs.stageStarting = Some(cl_stage_starting);
            cl_cbs.stageComplete = Some(cl_stage_complete);
            cl_cbs.stageFailed = Some(cl_stage_failed);
            cl_cbs.connectionStarted = Some(cl_connection_started);
            cl_cbs.connectionTerminated = Some(cl_connection_terminated);
            cl_cbs.connectionStatusUpdate = Some(cl_connection_status_update);
            cl_cbs.logMessage = ffi::prismdesk_get_ml_log_callback();

            let rc = ffi::LiStartConnection(
                &mut srv_info,
                &mut stream_cfg,
                &mut cl_cbs,
                &mut dr_cbs,
                &mut ar_cbs,
                hwnd_raw as *mut c_void,
                vsync_flag,
                std::ptr::null_mut(),
                0,
            );

            if rc != 0 {
                // Note: Connection.c:549 ALREADY called LiStopConnection() before returning rc != 0.
                LIMELIGHT_CONNECTED.store(false, Ordering::Release);
                GLOBAL_STREAM_ACTIVE.store(false, Ordering::Release);
                forward_input.store(false, Ordering::Release);
                // Mark stopping=true before closing window so WM_CLOSE does NOT invoke a duplicate stop
                stopping_for_conn.store(true, Ordering::Release);
                let stage_detail = last_stage_failure_slot()
                    .lock()
                    .ok()
                    .and_then(|g| *g)
                    .map(|(st, code)| format!("{} (code={})", ffi::stage_name(st), code))
                    .unwrap_or_else(|| format!("error_code={rc}"));
                let err_msg = format!("建立原生串流通道失败：{stage_detail}");
                emit_log("error", format!("{err_msg}，已清理本地串流窗口"));
                if let Ok(mut active) = active_session_slot().lock() {
                    *active = None;
                }
                window_for_conn.request_close();
                let _ = conn_tx.send(Err(err_msg));
            } else {
                LIMELIGHT_CONNECTED.store(true, Ordering::Release);
                forward_input.store(true, Ordering::Release);
                let _ = conn_tx.send(Ok(()));
            }
        })
        .map_err(|e| format!("failed to spawn limelight connection thread: {e}"))?;

    match conn_rx.recv_timeout(Duration::from_secs(25)) {
        Ok(Ok(())) => {
            // Best-effort non-blocking initial /privacy status sync so HUD reflects active host privacy immediately.
            let window_for_privacy = window.clone();
            thread::Builder::new()
                .name("prismdesk-hud-privacy-query".to_string())
                .spawn(move || {
                    thread::sleep(Duration::from_millis(150));
                    if window_for_privacy.is_closed() {
                        return;
                    }
                    match crate::gamestream::query_remote_privacy(
                        &initial_privacy_host_ip,
                        initial_privacy_https_port,
                        &initial_privacy_identity,
                        initial_privacy_pinned_cert.as_deref(),
                    ) {
                        Ok(resp) => {
                            window_for_privacy
                                .sync_initial_privacy_state(resp.privacy_active, true);
                            if resp.privacy_active {
                                emit_log(
                                    "info",
                                    format!(
                                        "检测到 {} ({}) 已处于隐私防窥模式 (blackout={}, mute_mode={}, input_blocked={})",
                                        initial_privacy_host_name,
                                        initial_privacy_host_ip,
                                        resp.blackout_active,
                                        resp.mute_mode,
                                        resp.input_blocked
                                    ),
                                );
                            }
                        }
                        Err(err) if err.is_not_found() => {
                            window_for_privacy.sync_initial_privacy_state(false, false);
                            emit_log(
                                "debug",
                                format!(
                                    "远端 {} ({}) 未提供 /privacy 接口（旧版主机）",
                                    initial_privacy_host_name, initial_privacy_host_ip
                                ),
                            );
                        }
                        Err(err) => {
                            emit_log(
                                "debug",
                                format!(
                                    "查询 {} ({}) 初始隐私状态失败（已忽略）: {err}",
                                    initial_privacy_host_name, initial_privacy_host_ip
                                ),
                            );
                        }
                    }
                })
                .ok();
            Ok(session_info)
        }
        Ok(Err(err)) => {
            window.join();
            Err(err)
        }
        Err(_) => {
            emit_log("error", "等待原生串流握手超时（>25s），正在中断连接");
            stop_all_local_sessions();
            Err("连接远端串流超时（>25s），请检查目标主机网络与防火墙端口（TCP 48010 / UDP 47998-48000）".to_string())
        }
    }
}

/// Lists currently active embedded sessions (filters out any closed windows).
pub fn list_active_sessions() -> Vec<NativeSessionInfo> {
    if let Ok(mut guard) = active_session_slot().lock() {
        if let Some(sess) = guard.as_ref() {
            if sess.window.is_closed() {
                *guard = None;
                return Vec::new();
            }
            return vec![sess.info.clone()];
        }
    }
    Vec::new()
}

/// Locally disconnects the matching session via `LiStopConnection()` + closing its Win32 window.
/// NEVER invokes `/cancel` on the remote host.
pub fn disconnect_local_session(host_ip: &str) -> bool {
    let taken = if let Ok(mut guard) = active_session_slot().lock() {
        let matches = guard
            .as_ref()
            .map(|s| s.info.host_ip.eq_ignore_ascii_case(host_ip.trim()))
            .unwrap_or(false);
        if matches {
            guard.take()
        } else {
            None
        }
    } else {
        None
    };

    if let Some(sess) = taken {
        stop_session_handle(sess);
        true
    } else {
        false
    }
}

/// Stops all local embedded sessions cleanly (called by system tray Quit or before reconnect).
pub fn stop_all_local_sessions() {
    let taken = if let Ok(mut guard) = active_session_slot().lock() {
        guard.take()
    } else {
        None
    };
    if let Some(sess) = taken {
        stop_session_handle(sess);
    } else {
        // Also wait for any in-flight WM_CLOSE teardown thread holding LIMELIGHT_LIFECYCLE_LOCK
        // so stale video/audio sockets are 100% closed before returning!
        stop_limelight_serialized();
    }
}

fn stop_session_handle(sess: ActiveNativeSession) {
    if !sess.stopping.swap(true, Ordering::AcqRel) {
        emit_log(
            "info",
            format!(
                "正在本地断开 {} ({})（调用 LiStopConnection，不发送 /cancel）",
                sess.info.host_name, sess.info.host_ip
            ),
        );
        GLOBAL_STREAM_ACTIVE.store(false, Ordering::Release);
        set_global_forward_input(false);
        stop_limelight_serialized();
        sess.window.request_close();
        sess.window.join();
    } else {
        // Already stopping via WM_CLOSE; wait until serialized teardown finishes.
        stop_limelight_serialized();
    }
}

/// Rewrites the host and port in an RTSP URL (preserving scheme `rtsp://` or `rtspenc://` and any path)
/// so `moonlight-common-c` connects through a dynamic local loopback tunnel port.
pub fn rewrite_rtsp_url_port(url: &str, new_host: &str, new_port: u16) -> String {
    let trimmed = url.trim();
    let (scheme, rest) = if let Some((s, r)) = trimmed.split_once("://") {
        (s, r)
    } else {
        ("rtsp", trimmed)
    };
    let path_suffix = match rest.find('/') {
        Some(idx) => &rest[idx..],
        None => "",
    };
    let host_part = if new_host.contains(':') && !new_host.starts_with('[') {
        format!("[{new_host}]")
    } else {
        new_host.to_string()
    };
    format!("{scheme}://{host_part}:{new_port}{path_suffix}")
}

#[cfg(test)]
mod rtsp_rewrite_tests {
    use super::rewrite_rtsp_url_port;

    #[test]
    fn rewrites_rtsp_and_rtspenc_urls_cleanly() {
        assert_eq!(
            rewrite_rtsp_url_port("rtsp://100.64.0.10:48010", "127.0.0.1", 5230),
            "rtsp://127.0.0.1:5230"
        );
        assert_eq!(
            rewrite_rtsp_url_port("rtspenc://100.64.0.10:48010/stream", "127.0.0.1", 5230),
            "rtspenc://127.0.0.1:5230/stream"
        );
        assert_eq!(
            rewrite_rtsp_url_port("rtsp://[fd7a:115c:a1e0::1]:48010", "127.0.0.1", 6000),
            "rtsp://127.0.0.1:6000"
        );
    }
}
