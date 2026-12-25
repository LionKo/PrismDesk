//! Native streaming session lifecycle manager wiring GameStream HTTPS + `moonlight-common-c`
//! + Direct3D 11/MFT video decoder + WASAPI audio + native Win32 streaming window.
//!
//! CRITICAL SAFETY RULE:
//! `disconnect_session()` ONLY invokes `LiStopConnection()` locally and closes the local
//! streaming window. It NEVER sends `/cancel` to the remote host.

use crate::audio::WasapiOpusAudioRenderer;
use crate::certs::{random_bytes, ClientIdentity};
use crate::decoder::{
    elevate_current_thread_for_video, has_mft_decoder_for_codec, D3d11MftVideoRenderer,
    DecoderConfig, DecoderMetrics, DeferredResizeState,
};
use crate::ffi;
use crate::gamestream::{
    GameStreamClient, GameStreamError, LaunchParameters, DEFAULT_HTTPS_PORT, DEFAULT_HTTP_PORT,
};
use crate::window::{
    spawn_stream_window, StreamWindowCallbacks, StreamWindowConfig, StreamWindowHandle,
    StreamWindowMode,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientCodec {
    Hevc,
    H264,
}

#[derive(Debug, Clone)]
pub struct NativeConnectRequest {
    /// Only a manual connection may start a video recovery cycle.
    pub allow_video_recovery: bool,
    pub initial_derp: bool,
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
    pub color_range_full: bool,
    /// Text sharpening strength (`0..=100`, clamped on use).
    pub sharpness: u8,
    pub low_latency_mode: bool,
    pub show_perf_hud: bool,
    pub absolute_mouse: bool,
    pub window_mode: StreamWindowMode,
    pub capture_sys_keys: bool,
    /// Matches PrismDesk dashboard light/dark theme (`false` = Light Fluent, `true` = Dark).
    pub dark_mode: bool,
    /// Local host `unique_id` (if PrismDeskService is running locally) used to prevent self-connection
    /// and advertise this host in `prismdesk_origin_hosts`.
    pub local_host_unique_id: Option<String>,
    /// Upstream host `unique_id` values currently controlling this machine (propagated to prevent
    /// reverse and multi-hop remote-control loops).
    pub origin_hosts: Vec<String>,
    /// Optional Win32 `HWND` of the PrismDesk main window so the streaming window opens on the same monitor.
    pub target_monitor_hwnd: Option<isize>,
}

impl Default for NativeConnectRequest {
    fn default() -> Self {
        Self {
            allow_video_recovery: false,
            initial_derp: false,
            host_ip: String::new(),
            logical_host_ip: None,
            host_name: String::new(),
            app_name: "Desktop".to_string(),
            http_port: DEFAULT_HTTP_PORT,
            https_port: DEFAULT_HTTPS_PORT,
            rtsp_port_override: None,
            pinned_server_cert_pem: None,
            certs_dir: PathBuf::new(),
            width: 2560,
            height: 1440,
            fps: 60,
            bitrate_kbps: 40_000,
            codec: ClientCodec::Hevc,
            hdr: false,
            yuv444: false,
            vsync: false,
            frame_pacing: false,
            color_range_full: false,
            sharpness: 20,
            low_latency_mode: true,
            show_perf_hud: false,
            absolute_mouse: true,
            window_mode: StreamWindowMode::Windowed,
            capture_sys_keys: false,
            dark_mode: false,
            local_host_unique_id: None,
            origin_hosts: Vec::new(),
            target_monitor_hwnd: None,
        }
    }
}

/// Live client-side streaming telemetry snapshot exposed to Tauri UI & diagnostics.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClientTelemetrySnapshot {
    pub live_fps: f32,
    pub rtt_ms: f32,
    pub host_processing_ms: f32,
    pub queue_ms: f32,
    pub decode_ms: f32,
    pub render_ms: f32,
    pub pending_frames: u32,
    pub received_bitrate_kbps: u32,
    pub frames_decoded: u64,
    pub frames_rendered: u64,
    pub frames_skipped_present: u64,
    pub frames_dropped: u64,
    pub rtp_packets_lost: u64,
    pub codec_label: String,
    pub color_range_full: bool,
    pub sharpness: u8,
    pub hardware_accelerated: bool,
}

/// Builds a `ClientTelemetrySnapshot` from `DecoderMetrics`, estimated RTT, and RTP video stats.
pub fn build_client_telemetry_snapshot(
    metrics: &DecoderMetrics,
    rtt_ms: Option<u32>,
    rtp_stats: &ffi::RTP_VIDEO_STATS,
) -> ClientTelemetrySnapshot {
    let rtp_lost = (rtp_stats.packetCountFecFailed as u64)
        .saturating_add(rtp_stats.packetCountInvalid as u64);
    ClientTelemetrySnapshot {
        live_fps: metrics.current_fps as f32,
        rtt_ms: rtt_ms.map(|r| r as f32).unwrap_or(0.0),
        host_processing_ms: metrics.host_processing_ms,
        queue_ms: metrics.queue_ms,
        decode_ms: metrics.decode_ms,
        render_ms: metrics.render_ms,
        pending_frames: metrics.pending_frames,
        received_bitrate_kbps: metrics.received_bitrate_kbps,
        frames_decoded: metrics.frames_decoded,
        frames_rendered: metrics.frames_rendered,
        frames_skipped_present: metrics.frames_skipped_present,
        frames_dropped: metrics.frames_dropped,
        rtp_packets_lost: rtp_lost,
        codec_label: metrics.codec_label.clone(),
        color_range_full: metrics.color_range_full,
        sharpness: metrics.sharpness,
        hardware_accelerated: metrics.hardware_accelerated,
    }
}

#[derive(Debug, Clone)]
pub struct NativeSessionInfo {
    /// Session discriminator for the optional authenticated route extension.
    pub route_launch_id: Option<u32>,
    pub session_id: String,
    pub host_ip: String,
    pub host_name: String,
    pub app_name: String,
    pub started_at: String,
    pub codec: ClientCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub server_unique_id: String,
}

pub type LogCallback = Arc<dyn Fn(&str, &str) + Send + Sync>;

static GLOBAL_LOG_CB: OnceLock<Mutex<Option<LogCallback>>> = OnceLock::new();
static GLOBAL_VIDEO_RENDERER: OnceLock<Mutex<Option<D3d11MftVideoRenderer>>> = OnceLock::new();
static GLOBAL_DECODER_CONFIG: OnceLock<Mutex<DecoderConfig>> = OnceLock::new();
static GLOBAL_DEFERRED_RESIZE: OnceLock<DeferredResizeState> = OnceLock::new();
static GLOBAL_VIDEO_DECODE_THREAD: OnceLock<Mutex<Option<JoinHandle<()>>>> = OnceLock::new();
static GLOBAL_LATEST_TELEMETRY: OnceLock<Mutex<Option<ClientTelemetrySnapshot>>> = OnceLock::new();
static VIDEO_DECODE_STOP: AtomicBool = AtomicBool::new(false);
static GLOBAL_AUDIO_RENDERER: OnceLock<Mutex<Option<WasapiOpusAudioRenderer>>> = OnceLock::new();
static GLOBAL_ACTIVE_SESSION: OnceLock<Mutex<Option<ActiveNativeSession>>> = OnceLock::new();
static GLOBAL_FORWARD_INPUT: OnceLock<Mutex<Option<Arc<AtomicBool>>>> = OnceLock::new();
static LAST_STAGE_FAILURE: OnceLock<Mutex<Option<(i32, i32)>>> = OnceLock::new();
/// Serializes all `LiStartConnection` / `LiStopConnection` calls (moonlight-common-c uses global non-thread-safe state).
static LIMELIGHT_LIFECYCLE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static LIMELIGHT_CONNECTED: AtomicBool = AtomicBool::new(false);
static GLOBAL_STREAM_ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Debug, PartialEq, Eq)]
pub enum RemoteRestart {
    Update(String),
    VideoStall,
}

fn accepts_video_restart(launch: Option<u32>, header: Option<&str>, status: u16) -> bool {
    matches!(status, 200 | 204) && launch.is_some()
        && header.and_then(|v| v.parse::<u32>().ok()) == launch
}

// Closing the window or using Disconnect never arms a reconnect.
static REMOTE_RESTART: Mutex<Option<(String, RemoteRestart, Instant)>> = Mutex::new(None);

pub fn take_remote_restart(session_id: &str) -> Option<RemoteRestart> {
    let mut slot = REMOTE_RESTART.lock().ok()?;
    if slot.as_ref()?.0 != session_id { return None; }
    let (_, target, when) = slot.take()?;
    (when.elapsed() < Duration::from_secs(30)).then_some(target)
}

struct ActiveNativeSession {
    restart: Option<(String, Instant)>,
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

fn decoder_config_slot() -> &'static Mutex<DecoderConfig> {
    GLOBAL_DECODER_CONFIG.get_or_init(|| Mutex::new(DecoderConfig::default()))
}

fn deferred_resize_state() -> &'static DeferredResizeState {
    GLOBAL_DEFERRED_RESIZE.get_or_init(DeferredResizeState::new)
}

fn video_decode_thread_slot() -> &'static Mutex<Option<JoinHandle<()>>> {
    GLOBAL_VIDEO_DECODE_THREAD.get_or_init(|| Mutex::new(None))
}

fn latest_telemetry_slot() -> &'static Mutex<Option<ClientTelemetrySnapshot>> {
    GLOBAL_LATEST_TELEMETRY.get_or_init(|| Mutex::new(None))
}

/// Live-syncs light/dark theme into the currently open native streaming window, if any.
pub fn set_active_session_dark_mode(dark: bool) {
    if let Ok(guard) = active_session_slot().lock() {
        if let Some(active) = guard.as_ref() {
            active.window.set_dark_mode(dark);
        }
    }
}

/// Returns a live telemetry snapshot for the currently active native streaming session, if any.
pub fn get_active_session_telemetry() -> Option<ClientTelemetrySnapshot> {
    if !GLOBAL_STREAM_ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    latest_telemetry_slot()
        .lock()
        .ok()
        .and_then(|g| g.clone())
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

// --- moonlight-common-c Pull-Renderer Decoder Callbacks ---

unsafe extern "C" fn dr_setup(
    video_format: c_int,
    width: c_int,
    height: c_int,
    redraw_rate: c_int,
    context: *mut c_void,
    dr_flags: c_int,
) -> c_int {
    let hwnd_raw = context as isize;
    let mut dec_cfg = decoder_config_slot()
        .lock()
        .map(|g| *g)
        .unwrap_or_default();
    dec_cfg.vsync = (dr_flags & 1) != 0;
    let logger: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|m| emit_log("info", m));

    match D3d11MftVideoRenderer::new(
        hwnd_raw,
        video_format,
        width.max(16) as u32,
        height.max(16) as u32,
        redraw_rate.max(1) as u32,
        dec_cfg,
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
    VIDEO_DECODE_STOP.store(false, Ordering::Release);
    emit_log(
        "info",
        "原生视频解码管线已启动 (独立 Pull 解码渲染线程 + D3D11/MFT 零积压管线)",
    );

    let handle = thread::Builder::new()
        .name("prismdesk-video-decode".to_string())
        .spawn(|| {
            elevate_current_thread_for_video();
            let mut last_hud_push = Instant::now() - Duration::from_secs(1);

            while !VIDEO_DECODE_STOP.load(Ordering::Acquire) {
                let mut frame_handle: ffi::VIDEO_FRAME_HANDLE = std::ptr::null_mut();
                let mut du: *mut ffi::DECODE_UNIT = std::ptr::null_mut();
                let ok = unsafe { ffi::LiWaitForNextVideoFrame(&mut frame_handle, &mut du) };
                if !ok {
                    break;
                }
                if du.is_null() {
                    unsafe {
                        ffi::LiCompleteVideoFrame(frame_handle, ffi::DR_OK);
                    }
                    continue;
                }

                let pending = ffi::pending_video_frames();
                let resize_state = deferred_resize_state();
                let minimized = resize_state.is_minimized();

                let (status, metrics_opt): (c_int, Option<DecoderMetrics>) =
                    if let Ok(mut slot) = video_renderer_slot().lock() {
                        if let Some(renderer) = slot.as_mut() {
                            renderer.apply_deferred_resize(resize_state);
                            let st =
                                unsafe { renderer.submit_decode_unit(&*du, pending, minimized) };
                            (st, Some(renderer.metrics_snapshot()))
                        } else {
                            (ffi::DR_OK, None)
                        }
                    } else {
                        (ffi::DR_OK, None)
                    };

                unsafe {
                    ffi::LiCompleteVideoFrame(frame_handle, status);
                }

                if let Some(metrics) = metrics_opt {
                    let rtt = ffi::estimated_rtt_ms().map(|(r, _)| r);
                    let rtp_stats = ffi::rtp_video_stats();
                    let snap = build_client_telemetry_snapshot(&metrics, rtt, &rtp_stats);
                    if let Ok(mut tslot) = latest_telemetry_slot().lock() {
                        *tslot = Some(snap);
                    }

                    // Push immediately for first 3 frames (hides GDI backdrop on frame 1),
                    // then throttle HUD mutex updates to <=30Hz to eliminate lock traffic at 120/144fps.
                    if metrics.frames_rendered <= 3
                        || last_hud_push.elapsed() >= Duration::from_millis(33)
                    {
                        last_hud_push = Instant::now();
                        if let Ok(active) = active_session_slot().lock() {
                            if let Some(sess) = active.as_ref() {
                                sess.window.update_metrics(&metrics);
                            }
                        }
                    }
                }
            }
        });

    match handle {
        Ok(jh) => {
            if let Ok(mut slot) = video_decode_thread_slot().lock() {
                *slot = Some(jh);
            }
        }
        Err(e) => {
            emit_log("error", format!("启动独立视频解码线程失败: {e}"));
        }
    }
}

unsafe extern "C" fn dr_stop() {
    VIDEO_DECODE_STOP.store(true, Ordering::Release);
    ffi::LiWakeWaitForVideoFrame();
    let taken = video_decode_thread_slot()
        .lock()
        .ok()
        .and_then(|mut g| g.take());
    if let Some(jh) = taken {
        let _ = jh.join();
    }
    if let Ok(mut slot) = video_renderer_slot().lock() {
        if let Some(r) = slot.as_mut() {
            r.flush();
        }
    }
}

unsafe extern "C" fn dr_cleanup() {
    if let Ok(mut tslot) = latest_telemetry_slot().lock() {
        *tslot = None;
    }
    if let Ok(mut slot) = video_renderer_slot().lock() {
        *slot = None;
    }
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
    let (progress, label) = crate::hud::stage_progress_and_label(stage);
    if let Ok(active) = active_session_slot().lock() {
        if let Some(sess) = active.as_ref() {
            sess.window.update_connection_stage(progress, label);
        }
    }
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
            sess.window
                .update_connection_stage(0.92, "已连接 · 正在等待首帧画面…");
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
            if !sess.stopping.load(Ordering::Acquire) && !sess.window.is_closed() {
                if let Some((version, at)) = &sess.restart {
                    if at.elapsed() < Duration::from_secs(30) {
                        if let Ok(mut slot) = REMOTE_RESTART.lock() {
                            *slot = Some((sess.info.session_id.clone(), RemoteRestart::Update(version.clone()), *at));
                        }
                    }
                }
            }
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
    // propagate accurately (enabling auto-pair retry) while network timeouts surface cleanly
    // as network errors without triggering bogus TLS/cert diagnostics or double-waiting on HTTP.
    let server_info = match gs.get_server_info_https() {
        Ok(info) => info,
        Err(https_err) => {
            if matches!(https_err, GameStreamError::Tls(_))
                && req.pinned_server_cert_pem.is_some()
            {
                return Err(format!(
                    "查询目标主机 /serverinfo 失败 (TLS 校验异常): {https_err}"
                ));
            }
            if https_err.is_network_timeout() && req.pinned_server_cert_pem.is_some() {
                return Err(format!(
                    "查询目标主机 /serverinfo 失败 (网络超时): {https_err}"
                ));
            }
            gs.get_server_info_http().map_err(|e| {
                format!("查询目标主机 /serverinfo 失败 (网络连接异常): {e} (HTTPS: {https_err})")
            })?
        }
    };
    // Only adopt server-advertised https_port when caller used default ports (not a dynamic local tunnel).
    if server_info.https_port > 0 && https_port == DEFAULT_HTTPS_PORT {
        gs.https_port = server_info.https_port;
    }

    // 1b. Guard against self-connection and reverse/multi-hop remote-control loops BEFORE /launch!
    let remote_uid = server_info.unique_id.trim();
    if !remote_uid.is_empty() {
        if req
            .local_host_unique_id
            .as_deref()
            .map(str::trim)
            .is_some_and(|local_uid| !local_uid.is_empty() && local_uid.eq_ignore_ascii_case(remote_uid))
        {
            return Err(
                "禁止远控本机：目标主机与本机为同一台设备，自连会导致显示器黑屏死锁。".to_string(),
            );
        }
        if req
            .origin_hosts
            .iter()
            .any(|upstream| upstream.trim().eq_ignore_ascii_case(remote_uid))
        {
            let target_label = if !server_info.hostname.trim().is_empty() {
                server_info.hostname.trim()
            } else {
                req.host_name.as_str()
            };
            return Err(format!(
                "禁止反向/循环远控：目标主机「{target_label}」处于当前远控链路的上游（正在远控本机），反向连接会导致双方显示器黑屏死锁。请先断开现有远控会话。"
            ));
        }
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

    let mut launch_origin_hosts = req.origin_hosts.clone();
    if let Some(local_uid) = req
        .local_host_unique_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !launch_origin_hosts
            .iter()
            .any(|id| id.trim().eq_ignore_ascii_case(local_uid))
        {
            launch_origin_hosts.push(local_uid.to_string());
        }
    }

    let launch_params = LaunchParameters {
        initial_derp: req.initial_derp,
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
        origin_hosts: launch_origin_hosts,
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

    let sas_in_flight = Arc::new(AtomicBool::new(false));
    let sas_host_ip = req.host_ip.clone();
    let sas_host_name = req.host_name.clone();
    let sas_https_port = gs.https_port;
    let sas_identity = gs.identity.clone();
    let sas_pinned_cert = req.pinned_server_cert_pem.clone();

    let disp_in_flight = Arc::new(AtomicBool::new(false));
    let disp_host_ip = req.host_ip.clone();
    let disp_host_name = req.host_name.clone();
    let disp_https_port = gs.https_port;
    let disp_identity = gs.identity.clone();
    let disp_pinned_cert = req.pinned_server_cert_pem.clone();

    let refresh_disp_in_flight = Arc::new(AtomicBool::new(false));
    let refresh_disp_host_ip = req.host_ip.clone();
    let refresh_disp_https_port = gs.https_port;
    let refresh_disp_identity = gs.identity.clone();
    let refresh_disp_pinned_cert = req.pinned_server_cert_pem.clone();

    let add_vdisp_in_flight = Arc::new(AtomicBool::new(false));
    let add_vdisp_host_ip = req.host_ip.clone();
    let add_vdisp_host_name = req.host_name.clone();
    let add_vdisp_https_port = gs.https_port;
    let add_vdisp_identity = gs.identity.clone();
    let add_vdisp_pinned_cert = req.pinned_server_cert_pem.clone();
    let add_vdisp_width = req.width;
    let add_vdisp_height = req.height;
    let add_vdisp_fps = req.fps;

    let rem_vdisp_in_flight = Arc::new(AtomicBool::new(false));
    let rem_vdisp_host_ip = req.host_ip.clone();
    let rem_vdisp_host_name = req.host_name.clone();
    let rem_vdisp_https_port = gs.https_port;
    let rem_vdisp_identity = gs.identity.clone();
    let rem_vdisp_pinned_cert = req.pinned_server_cert_pem.clone();

    let upload_in_flight = Arc::new(AtomicBool::new(false));
    let upload_host_ip = req.host_ip.clone();
    let upload_host_name = req.host_name.clone();
    let upload_https_port = gs.https_port;
    let upload_identity = gs.identity.clone();
    let upload_pinned_cert = req.pinned_server_cert_pem.clone();

    let download_in_flight = Arc::new(AtomicBool::new(false));
    let download_host_ip = req.host_ip.clone();
    let download_host_name = req.host_name.clone();
    let download_https_port = gs.https_port;
    let download_identity = gs.identity.clone();
    let download_pinned_cert = req.pinned_server_cert_pem.clone();

    let bg_host_ip = req.host_ip.clone();
    let bg_host_name = req.host_name.clone();
    let bg_https_port = gs.https_port;
    let bg_identity = gs.identity.clone();
    let bg_pinned_cert = req.pinned_server_cert_pem.clone();

    let window = Arc::new(spawn_stream_window(
        StreamWindowConfig {
            title: req.host_name.clone(),
            host_name: req.host_name.clone(),
            codec_label,
            width: req.width,
            height: req.height,
            fps: req.fps,
            window_mode: req.window_mode,
            capture_sys_keys: req.capture_sys_keys,
            show_perf_hud: req.show_perf_hud,
            absolute_mouse: req.absolute_mouse,
            dark_mode: req.dark_mode,
            target_monitor_hwnd: req.target_monitor_hwnd,
        },
        forward_input.clone(),
        StreamWindowCallbacks {
            on_resize: Arc::new(|w, h| {
                // Lock-free deferred resize consumed on the video decode thread (zero UI/decode contention)
                deferred_resize_state().request_resize(w, h);
            }),
            on_disconnect: Arc::new(move || {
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
            on_toggle_privacy: Arc::new(move |target_enable: bool| {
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
                        // Privacy blackout adds/removes physical monitors on the host via SetDisplayConfig;
                        // refresh /prismdesk/displays after a short settle delay so HUD display tabs stay accurate.
                        if active_opt.is_some() {
                            thread::sleep(Duration::from_millis(450));
                            if let Ok(disp_resp) = crate::gamestream::list_remote_displays(
                                &host_ip,
                                https_port,
                                &identity,
                                pinned_cert.as_deref(),
                            ) {
                                if let Ok(active) = active_session_slot().lock() {
                                    if let Some(sess) = active.as_ref() {
                                        sess.window.update_remote_displays(
                                            disp_resp.active_output,
                                            disp_resp.displays,
                                            disp_resp.can_add_virtual,
                                        );
                                    }
                                }
                            }
                        }
                        in_flight.store(false, Ordering::Release);
                    })
                    .ok();
            }),
            on_remote_lock: Arc::new(move || {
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
            on_remote_shutdown: Arc::new(move || {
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
            on_remote_sas: Arc::new(move || {
                if sas_in_flight.swap(true, Ordering::AcqRel) {
                    return;
                }
                let in_flight = sas_in_flight.clone();
                let host_ip = sas_host_ip.clone();
                let host_name = sas_host_name.clone();
                let identity = sas_identity.clone();
                let pinned_cert = sas_pinned_cert.clone();
                let https_port = sas_https_port;

                thread::Builder::new()
                    .name("prismdesk-hud-remote-sas".to_string())
                    .spawn(move || {
                        let ok = match crate::gamestream::send_remote_power(
                            &host_ip,
                            https_port,
                            &identity,
                            pinned_cert.as_deref(),
                            "sas",
                            0,
                        ) {
                            Ok(resp) => {
                                emit_log(
                                    "info",
                                    format!(
                                        "已向 {} ({}) 发送 Ctrl+Alt+Del (SAS): {}",
                                        host_name, host_ip, resp.message
                                    ),
                                );
                                resp.accepted
                            }
                            Err(err) => {
                                emit_log(
                                    "error",
                                    format!("向 {} ({}) 发送 Ctrl+Alt+Del 失败: {err}", host_name, host_ip),
                                );
                                false
                            }
                        };
                        if let Ok(active) = active_session_slot().lock() {
                            if let Some(sess) = active.as_ref() {
                                sess.window.show_action_feedback(
                                    if ok { "已发CAD" } else { "CAD失败" },
                                    !ok,
                                );
                            }
                        }
                        in_flight.store(false, Ordering::Release);
                    })
                    .ok();
            }),
            on_select_display: Arc::new(move |output_name: String| {
                if disp_in_flight.swap(true, Ordering::AcqRel) {
                    return;
                }
                let in_flight = disp_in_flight.clone();
                let host_ip = disp_host_ip.clone();
                let host_name = disp_host_name.clone();
                let identity = disp_identity.clone();
                let pinned_cert = disp_pinned_cert.clone();
                let https_port = disp_https_port;

                thread::Builder::new()
                    .name("prismdesk-hud-select-display".to_string())
                    .spawn(move || {
                        match crate::gamestream::select_remote_display(
                            &host_ip,
                            https_port,
                            &identity,
                            pinned_cert.as_deref(),
                            &output_name,
                        ) {
                            Ok(resp) => {
                                let total = resp.displays.len();
                                let switched_label = resp
                                    .active_output
                                    .as_deref()
                                    .and_then(|act| {
                                        resp.displays
                                            .iter()
                                            .find(|d| d.output_name.eq_ignore_ascii_case(act))
                                    })
                                    .map(|d| {
                                        if total <= 1 {
                                            if d.is_virtual_display {
                                                "虚拟屏".to_string()
                                            } else {
                                                "物理屏".to_string()
                                            }
                                        } else if d.is_virtual_display {
                                            format!("虚拟{}", d.index)
                                        } else {
                                            format!("物理{}", d.index)
                                        }
                                    })
                                    .unwrap_or_else(|| "已切屏".to_string());
                                emit_log(
                                    "info",
                                    format!(
                                        "已切换远端 {} ({}) 采集显示器为 {} ({})",
                                        host_name, host_ip, output_name, switched_label
                                    ),
                                );
                                if let Ok(active) = active_session_slot().lock() {
                                    if let Some(sess) = active.as_ref() {
                                        sess.window
                                            .update_remote_displays(
                                                resp.active_output,
                                                resp.displays,
                                                resp.can_add_virtual,
                                            );
                                        sess.window
                                            .show_action_feedback(&switched_label, false);
                                    }
                                }
                            }
                            Err(err) => {
                                emit_log(
                                    "error",
                                    format!("切换远端显示器失败: {err}"),
                                );
                                if let Ok(active) = active_session_slot().lock() {
                                    if let Some(sess) = active.as_ref() {
                                        sess.window.show_action_feedback("切屏失败", true);
                                    }
                                }
                            }
                        }
                        in_flight.store(false, Ordering::Release);
                    })
                    .ok();
            }),
            on_refresh_displays: Arc::new(move || {
                if refresh_disp_in_flight.swap(true, Ordering::AcqRel) {
                    return;
                }
                let in_flight = refresh_disp_in_flight.clone();
                let host_ip = refresh_disp_host_ip.clone();
                let identity = refresh_disp_identity.clone();
                let pinned_cert = refresh_disp_pinned_cert.clone();
                let https_port = refresh_disp_https_port;

                thread::Builder::new()
                    .name("prismdesk-hud-refresh-displays".to_string())
                    .spawn(move || {
                        match crate::gamestream::list_remote_displays(
                            &host_ip,
                            https_port,
                            &identity,
                            pinned_cert.as_deref(),
                        ) {
                            Ok(resp) => {
                                let count = resp.displays.len();
                                if let Ok(active) = active_session_slot().lock() {
                                    if let Some(sess) = active.as_ref() {
                                        sess.window.update_remote_displays(
                                            resp.active_output,
                                            resp.displays,
                                            resp.can_add_virtual,
                                        );
                                        sess.window.show_action_feedback(
                                            &format!("{count}块屏"),
                                            false,
                                        );
                                    }
                                }
                            }
                            Err(err) => {
                                emit_log("warn", format!("刷新远端显示器列表失败: {err}"));
                                if let Ok(active) = active_session_slot().lock() {
                                    if let Some(sess) = active.as_ref() {
                                        sess.window.show_action_feedback("刷新失败", true);
                                    }
                                }
                            }
                        }
                        in_flight.store(false, Ordering::Release);
                    })
                    .ok();
            }),
            on_add_virtual_display: Arc::new(move || {
                if add_vdisp_in_flight.swap(true, Ordering::AcqRel) {
                    return;
                }
                let in_flight = add_vdisp_in_flight.clone();
                let host_ip = add_vdisp_host_ip.clone();
                let host_name = add_vdisp_host_name.clone();
                let identity = add_vdisp_identity.clone();
                let pinned_cert = add_vdisp_pinned_cert.clone();
                let https_port = add_vdisp_https_port;

                thread::Builder::new()
                    .name("prismdesk-hud-add-virtual-display".to_string())
                    .spawn(move || {
                        match crate::gamestream::add_remote_virtual_display(
                            &host_ip,
                            https_port,
                            &identity,
                            pinned_cert.as_deref(),
                            add_vdisp_width,
                            add_vdisp_height,
                            add_vdisp_fps,
                        ) {
                            Ok(resp) => {
                                let total = resp.displays.len();
                                emit_log(
                                    "info",
                                    format!(
                                        "已在 {host_name} 新增虚拟扩展屏 {:?}（当前共 {total} 块屏）",
                                        resp.added_output
                                    ),
                                );
                                if let Ok(active) = active_session_slot().lock() {
                                    if let Some(sess) = active.as_ref() {
                                        sess.window.update_remote_displays(
                                            resp.active_output,
                                            resp.displays,
                                            resp.can_add_virtual,
                                        );
                                        sess.window.show_action_feedback(
                                            &format!("已加扩展屏({total}屏)"),
                                            false,
                                        );
                                    }
                                }
                            }
                            Err(err) => {
                                emit_log(
                                    "warn",
                                    format!("在 {host_name} 新增虚拟扩展屏失败: {err}"),
                                );
                                if let Ok(active) = active_session_slot().lock() {
                                    if let Some(sess) = active.as_ref() {
                                        sess.window.show_action_feedback("新增失败", true);
                                    }
                                }
                            }
                        }
                        in_flight.store(false, Ordering::Release);
                    })
                    .ok();
            }),
            on_remove_virtual_display: Arc::new(move |output_name: String| {
                if rem_vdisp_in_flight.swap(true, Ordering::AcqRel) {
                    return;
                }
                let in_flight = rem_vdisp_in_flight.clone();
                let host_ip = rem_vdisp_host_ip.clone();
                let host_name = rem_vdisp_host_name.clone();
                let identity = rem_vdisp_identity.clone();
                let pinned_cert = rem_vdisp_pinned_cert.clone();
                let https_port = rem_vdisp_https_port;

                thread::Builder::new()
                    .name("prismdesk-hud-remove-virtual-display".to_string())
                    .spawn(move || {
                        match crate::gamestream::remove_remote_virtual_display(
                            &host_ip,
                            https_port,
                            &identity,
                            pinned_cert.as_deref(),
                            Some(&output_name),
                        ) {
                            Ok(resp) => {
                                let total = resp.displays.len();
                                emit_log(
                                    "info",
                                    format!(
                                        "已在 {host_name} 移除虚拟扩展屏 {output_name}（当前剩余 {total} 块屏）"
                                    ),
                                );
                                if let Ok(active) = active_session_slot().lock() {
                                    if let Some(sess) = active.as_ref() {
                                        sess.window.update_remote_displays(
                                            resp.active_output,
                                            resp.displays,
                                            resp.can_add_virtual,
                                        );
                                        sess.window.show_action_feedback("已移除扩展屏", false);
                                    }
                                }
                            }
                            Err(err) => {
                                emit_log(
                                    "warn",
                                    format!("在 {host_name} 移除虚拟扩展屏 {output_name} 失败: {err}"),
                                );
                                if let Ok(active) = active_session_slot().lock() {
                                    if let Some(sess) = active.as_ref() {
                                        sess.window.show_action_feedback("移除失败", true);
                                    }
                                }
                            }
                        }
                        in_flight.store(false, Ordering::Release);
                    })
                    .ok();
            }),
            on_upload_files: Arc::new(move |paths: Vec<PathBuf>| {
                if paths.is_empty() || upload_in_flight.swap(true, Ordering::AcqRel) {
                    return;
                }
                let in_flight = upload_in_flight.clone();
                let host_ip = upload_host_ip.clone();
                let host_name = upload_host_name.clone();
                let identity = upload_identity.clone();
                let pinned_cert = upload_pinned_cert.clone();
                let https_port = upload_https_port;

                thread::Builder::new()
                    .name("prismdesk-file-upload".to_string())
                    .spawn(move || {
                        let total = paths.len();
                        let mut ok_count = 0usize;
                        for path in &paths {
                            match crate::gamestream::upload_file_to_remote(
                                &host_ip,
                                https_port,
                                &identity,
                                pinned_cert.as_deref(),
                                path,
                            ) {
                                Ok(res) => {
                                    ok_count += 1;
                                    emit_log(
                                        "info",
                                        format!(
                                            "文件已发送至 {} ({}): {} ({} bytes) -> {}",
                                            host_name, host_ip, res.saved_name, res.size, res.saved_path
                                        ),
                                    );
                                }
                                Err(err) => {
                                    emit_log(
                                        "error",
                                        format!("发送文件 {} 失败: {err}", path.display()),
                                    );
                                }
                            }
                        }
                        if let Ok(active) = active_session_slot().lock() {
                            if let Some(sess) = active.as_ref() {
                                if ok_count == total {
                                    sess.window
                                        .show_action_feedback(&format!("已传{ok_count}件"), false);
                                } else if ok_count > 0 {
                                    sess.window.show_action_feedback(
                                        &format!("传{ok_count}/{total}"),
                                        true,
                                    );
                                } else {
                                    sess.window.show_action_feedback("传输失败", true);
                                }
                            }
                        }
                        in_flight.store(false, Ordering::Release);
                    })
                    .ok();
            }),
            on_download_copied_files: Arc::new(move || {
                if download_in_flight.swap(true, Ordering::AcqRel) {
                    return;
                }
                let in_flight = download_in_flight.clone();
                let host_ip = download_host_ip.clone();
                let host_name = download_host_name.clone();
                let identity = download_identity.clone();
                let pinned_cert = download_pinned_cert.clone();
                let https_port = download_https_port;

                thread::Builder::new()
                    .name("prismdesk-file-download".to_string())
                    .spawn(move || {
                        let dest_dir = dirs::download_dir()
                            .or_else(dirs::desktop_dir)
                            .unwrap_or_else(|| PathBuf::from("."))
                            .join("PrismDesk接收");
                        match crate::gamestream::list_remote_copied_files(
                            &host_ip,
                            https_port,
                            &identity,
                            pinned_cert.as_deref(),
                        ) {
                            Ok(files) if files.is_empty() => {
                                emit_log("info", "远端剪贴板中当前没有已复制的文件（请先在远端资源管理器中 Ctrl+C 复制文件）");
                                if let Ok(active) = active_session_slot().lock() {
                                    if let Some(sess) = active.as_ref() {
                                        sess.window.show_action_feedback("无文件", false);
                                    }
                                }
                            }
                            Ok(files) => {
                                let total = files.len();
                                let mut ok_count = 0usize;
                                for f in &files {
                                    match crate::gamestream::download_remote_copied_file(
                                        &host_ip,
                                        https_port,
                                        &identity,
                                        pinned_cert.as_deref(),
                                        &f.id,
                                        &f.name,
                                        &dest_dir,
                                    ) {
                                        Ok(saved) => {
                                            ok_count += 1;
                                            emit_log(
                                                "info",
                                                format!(
                                                    "已从 {} ({}) 接收文件: {}",
                                                    host_name,
                                                    host_ip,
                                                    saved.display()
                                                ),
                                            );
                                        }
                                        Err(err) => {
                                            emit_log(
                                                "error",
                                                format!("接收远端文件 {} 失败: {err}", f.name),
                                            );
                                        }
                                    }
                                }
                                if let Ok(active) = active_session_slot().lock() {
                                    if let Some(sess) = active.as_ref() {
                                        if ok_count == total {
                                            sess.window.show_action_feedback(
                                                &format!("已收{ok_count}件"),
                                                false,
                                            );
                                        } else {
                                            sess.window.show_action_feedback("接收失败", true);
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                emit_log("error", format!("查询远端复制文件失败: {err}"));
                                if let Ok(active) = active_session_slot().lock() {
                                    if let Some(sess) = active.as_ref() {
                                        sess.window.show_action_feedback("接收失败", true);
                                    }
                                }
                            }
                        }
                        in_flight.store(false, Ordering::Release);
                    })
                    .ok();
            }),
            log_fn: Arc::new(|m| emit_log("info", m)),
        },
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
        route_launch_id: launch_resp.route_updates.then_some(rikey_id),
        session_id,
        host_ip: logical_ip,
        host_name: req.host_name.clone(),
        app_name: req.app_name.clone(),
        started_at: Utc::now().to_rfc3339(),
        codec: effective_codec,
        width: req.width,
        height: req.height,
        fps: req.fps,
        server_unique_id: server_info.unique_id.clone(),
    };

    if let Ok(mut slot) = active_session_slot().lock() {
        *slot = Some(ActiveNativeSession {
            restart: None,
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
            stream_cfg.colorRange = if req.color_range_full {
                ffi::COLOR_RANGE_FULL
            } else {
                ffi::COLOR_RANGE_LIMITED
            };
            stream_cfg.encryptionFlags = ffi::ENCFLG_ALL;

            if let Ok(mut cfg_slot) = decoder_config_slot().lock() {
                *cfg_slot = DecoderConfig {
                    vsync: req.vsync,
                    frame_pacing: req.frame_pacing,
                    color_range_full: req.color_range_full,
                    sharpness: req.sharpness.min(100),
                    low_latency_mode: req.low_latency_mode,
                };
            }
            deferred_resize_state().set_minimized(false);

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
            dr_cbs.submitDecodeUnit = None;
            dr_cbs.capabilities = ffi::CAPABILITY_PULL_RENDERER;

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
                // Detect if the user already closed/disconnected the stream window during handshake
                // (which calls LiInterruptConnection() and makes moonlight-common-c fail with code=-1).
                let cancelled_by_user = stopping_for_conn.swap(true, Ordering::AcqRel);
                let err_msg = if cancelled_by_user {
                    emit_log("info", "握手期间已手动取消连接，已清理本地串流窗口");
                    "已取消建立串流连接".to_string()
                } else {
                    let stage_detail = last_stage_failure_slot()
                        .lock()
                        .ok()
                        .and_then(|g| *g)
                        .map(|(st, code)| format!("{} (code={})", ffi::stage_name(st), code))
                        .unwrap_or_else(|| format!("error_code={rc}"));
                    let msg = format!("建立原生串流通道失败：{stage_detail}");
                    emit_log("error", format!("{msg}，已清理本地串流窗口"));
                    msg
                };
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
            // Spawn background workers for displays list, live remote cursor shapes, and bidirectional clipboard sync.
            spawn_session_sync_workers(
                window.clone(),
                stopping.clone(),
                bg_host_ip,
                bg_host_name,
                bg_https_port,
                bg_identity,
                bg_pinned_cert,
                (req.allow_video_recovery && req.pinned_server_cert_pem.is_some()).then_some(rikey_id),
            );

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

const INITIAL_DISPLAY_POLL_DELAYS_MS: [u64; 2] = [250, 1_000];
const PERIODIC_DISPLAY_POLL_INTERVAL_MS: u64 = 5_000;
const DISPLAY_POLL_SLEEP_SLICE_MS: u64 = 250;

#[derive(Debug, Clone, PartialEq, Eq)]
struct RemoteDisplaysSnapshot {
    active_output: Option<String>,
    displays: Vec<crate::gamestream::RemoteDisplayInfo>,
    can_add_virtual: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DisplayPollDecision {
    UpdateAndContinue,
    UnchangedContinue,
    StopUnsupported,
}

fn next_display_poll_delay_ms(poll_index: usize) -> u64 {
    INITIAL_DISPLAY_POLL_DELAYS_MS
        .get(poll_index)
        .copied()
        .unwrap_or(PERIODIC_DISPLAY_POLL_INTERVAL_MS)
}

fn evaluate_remote_displays_poll(
    last_snapshot: &mut Option<RemoteDisplaysSnapshot>,
    result: &Result<crate::gamestream::RemoteDisplaysResponse, GameStreamError>,
) -> DisplayPollDecision {
    match result {
        Ok(resp) => {
            let next = RemoteDisplaysSnapshot {
                active_output: resp.active_output.clone(),
                displays: resp.displays.clone(),
                can_add_virtual: resp.can_add_virtual,
            };
            if last_snapshot.as_ref() == Some(&next) {
                DisplayPollDecision::UnchangedContinue
            } else {
                *last_snapshot = Some(next);
                DisplayPollDecision::UpdateAndContinue
            }
        }
        Err(err) if err.is_not_found() => DisplayPollDecision::StopUnsupported,
        Err(_) => DisplayPollDecision::UnchangedContinue,
    }
}

fn sleep_interruptible(total_ms: u64, slice_ms: u64, should_stop: impl Fn() -> bool) -> bool {
    let mut remaining = total_ms;
    let step = slice_ms.max(1);
    while remaining > 0 {
        if should_stop() {
            return false;
        }
        let chunk = remaining.min(step);
        thread::sleep(Duration::from_millis(chunk));
        remaining -= chunk;
    }
    !should_stop()
}

/// Spawns lightweight background workers for:
/// 1. Remote display list query (`/prismdesk/displays`) for HUD multi-monitor switching
/// 2. Live remote cursor shape long-poll (`/prismdesk/cursor` over persistent keep-alive mTLS)
/// 3. Bidirectional Win32 clipboard sync (`/prismdesk/clipboard` with SHA-256 loop prevention)
///
/// All workers exit gracefully on session close or HTTP 404 (legacy Apollo/Sunshine hosts).
fn spawn_session_sync_workers(
    window: Arc<StreamWindowHandle>,
    stopping: Arc<AtomicBool>,
    host_ip: String,
    host_name: String,
    https_port: u16,
    identity: ClientIdentity,
    pinned_cert: Option<String>,
    recovery_launch: Option<u32>,
) {
    // 1. Remote displays list sync (fast initial checks + lightweight periodic 5s sync)
    {
        let win = window.clone();
        let stop = stopping.clone();
        let ip = host_ip.clone();
        let id = identity.clone();
        let cert = pinned_cert.clone();
        thread::Builder::new()
            .name("prismdesk-displays-query".to_string())
            .spawn(move || {
                let mut last_snapshot: Option<RemoteDisplaysSnapshot> = None;
                let mut poll_index: usize = 0;
                loop {
                    let delay_ms = next_display_poll_delay_ms(poll_index);
                    poll_index = poll_index.saturating_add(1);
                    if !sleep_interruptible(delay_ms, DISPLAY_POLL_SLEEP_SLICE_MS, || {
                        win.is_closed() || stop.load(Ordering::Acquire)
                    }) {
                        return;
                    }
                    let result = crate::gamestream::list_remote_displays(
                        &ip,
                        https_port,
                        &id,
                        cert.as_deref(),
                    );
                    match evaluate_remote_displays_poll(&mut last_snapshot, &result) {
                        DisplayPollDecision::UpdateAndContinue => {
                            if let Ok(resp) = result {
                                win.update_remote_displays(
                                    resp.active_output,
                                    resp.displays,
                                    resp.can_add_virtual,
                                );
                            }
                        }
                        DisplayPollDecision::UnchangedContinue => {}
                        DisplayPollDecision::StopUnsupported => {
                            emit_log(
                                "debug",
                                "远端不支持 /prismdesk/displays 显示器同步（旧版主机），停止轮询",
                            );
                            return;
                        }
                    }
                }
            })
            .ok();
    }

    // 2. Real-time remote cursor shape sync worker (persistent mTLS keep-alive long-poll)
    {
        let win = window.clone();
        let stop = stopping.clone();
        let ip = host_ip.clone();
        let hname = host_name.clone();
        let id = identity.clone();
        let cert = pinned_cert.clone();
        thread::Builder::new()
            .name("prismdesk-cursor-sync".to_string())
            .spawn(move || {
                let Ok(mut sess) = crate::gamestream::PersistentMtlsSession::new(
                    &ip,
                    https_port,
                    id,
                    cert.as_deref(),
                ) else {
                    return;
                };
                let mut since_seq: u64 = 0;
                let recover = recovery_launch.map(|id| format!("&recover={id}")).unwrap_or_default();
                while !win.is_closed() && !stop.load(Ordering::Acquire) {
                    let path = format!("/prismdesk/cursor?since={since_seq}&timeout_ms=2000&ref=1{recover}");
                    let result = sess.request_binary("GET", &path, &[], &[], Duration::from_secs(6));
                    if let Ok(resp) = &result {
                        if accepts_video_restart(recovery_launch,
                            resp.headers.get("x-prismdesk-video-restart").map(String::as_str), resp.status)
                        {
                            // Serialize against Disconnect and reject long polls from an old window.
                            if let Ok(slot) = active_session_slot().lock() {
                                if let Some(active) = slot.as_ref().filter(|s| Arc::ptr_eq(&s.window, &win)
                                    && !stop.load(Ordering::Acquire) && !win.is_closed() && s.restart.is_none())
                                {
                                    if let Ok(mut notice) = REMOTE_RESTART.lock() {
                                        *notice = Some((active.info.session_id.clone(), RemoteRestart::VideoStall, Instant::now()));
                                        win.request_close();
                                        break;
                                    }
                                }
                            }
                        }
                        if let Some(target) = resp.headers.get("x-prismdesk-update")
                            .filter(|v| cert.is_some() && matches!(resp.status, 200 | 204) && v.len() < 32
                                && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')) {
                            if let Ok(mut slot) = active_session_slot().lock() {
                                if let Some(active) = slot.as_mut().filter(|s| Arc::ptr_eq(&s.window, &win)) {
                                    active.restart = Some((target.clone(), Instant::now()));
                                }
                            }
                        }
                    }
                    match result {
                        Ok(resp) if resp.status == 200 => {
                            if let Ok(snap) =
                                crate::cursor::RemoteCursorSnapshot::decode_wire(&resp.body)
                            {
                                since_seq = snap.seq;
                                win.update_remote_cursor(snap);
                            }
                        }
                        Ok(resp) if resp.status == 204 => {
                            // Long-poll timeout, no cursor change
                        }
                        Ok(resp) if resp.status == 404 => {
                            emit_log(
                                "debug",
                                format!("远端 {hname} 不支持 /prismdesk/cursor 光标同步（旧版主机）"),
                            );
                            break;
                        }
                        Ok(_) => {
                            thread::sleep(Duration::from_millis(500));
                        }
                        Err(_) => {
                            if win.is_closed() || stop.load(Ordering::Acquire) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(400));
                        }
                    }
                }
            })
            .ok();
    }

    // 3. Bidirectional clipboard sync workers (Host -> Client pull + Client -> Host push)
    let last_synced_hash: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let clipboard_enabled = window.clipboard_sync_flag();
    let clipboard_supported = Arc::new(AtomicBool::new(true));

    // 3a. Host -> Client clipboard long-poll
    {
        let win = window.clone();
        let stop = stopping.clone();
        let ip = host_ip.clone();
        let id = identity.clone();
        let cert = pinned_cert.clone();
        let hash_slot = last_synced_hash.clone();
        let enabled = clipboard_enabled.clone();
        let supported = clipboard_supported.clone();
        thread::Builder::new()
            .name("prismdesk-clipboard-pull".to_string())
            .spawn(move || {
                let Ok(mut sess) = crate::gamestream::PersistentMtlsSession::new(
                    &ip,
                    https_port,
                    id,
                    cert.as_deref(),
                ) else {
                    return;
                };
                while !win.is_closed()
                    && !stop.load(Ordering::Acquire)
                    && supported.load(Ordering::Acquire)
                {
                    if !enabled.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(300));
                        continue;
                    }
                    let since = hash_slot.lock().ok().and_then(|g| g.clone());
                    let path = match since {
                        Some(ref h) => format!(
                            "/prismdesk/clipboard?since_hash={}&timeout_ms=6000",
                            crate::gamestream::url_encode(h)
                        ),
                        None => "/prismdesk/clipboard?timeout_ms=6000".to_string(),
                    };
                    match sess.request_binary("GET", &path, &[], &[], Duration::from_secs(12)) {
                        Ok(resp) if resp.status == 200 => {
                            let kind = resp
                                .headers
                                .get("x-clipboard-kind")
                                .map(|s| s.as_str())
                                .unwrap_or("text");
                            let remote_hash = resp
                                .headers
                                .get("x-clipboard-hash")
                                .cloned()
                                .unwrap_or_default();
                            let already_same = hash_slot
                                .lock()
                                .ok()
                                .and_then(|g| g.as_ref().map(|h| *h == remote_hash))
                                .unwrap_or(false);
                            if !already_same && !resp.body.is_empty() {
                                if let Ok(mut g) = hash_slot.lock() {
                                    if !remote_hash.is_empty() {
                                        *g = Some(remote_hash.clone());
                                    }
                                }
                                if let Ok(applied_hash) =
                                    crate::clipboard::write_local_clipboard(kind, &resp.body)
                                {
                                    if let Ok(mut g) = hash_slot.lock() {
                                        *g = Some(applied_hash);
                                    }
                                }
                            }
                        }
                        Ok(resp) if resp.status == 204 => {}
                        Ok(resp) if resp.status == 404 => {
                            supported.store(false, Ordering::Release);
                            break;
                        }
                        Ok(_) | Err(_) => {
                            if win.is_closed() || stop.load(Ordering::Acquire) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(500));
                        }
                    }
                }
            })
            .ok();
    }

    // 3b. Client -> Host clipboard push watcher
    {
        let win = window;
        let stop = stopping;
        let ip = host_ip;
        let id = identity;
        let cert = pinned_cert;
        let hash_slot = last_synced_hash;
        let enabled = clipboard_enabled;
        let supported = clipboard_supported;
        thread::Builder::new()
            .name("prismdesk-clipboard-push".to_string())
            .spawn(move || {
                let Ok(mut sess) = crate::gamestream::PersistentMtlsSession::new(
                    &ip,
                    https_port,
                    id,
                    cert.as_deref(),
                ) else {
                    return;
                };
                // Event-driven clipboard push watcher woken immediately by WM_CLIPBOARDUPDATE
                // (with a 1s fallback timeout so shutdown & non-Windows targets stay responsive).
                let wakeup = win.clipboard_wakeup();
                let mut last_seq = crate::clipboard::local_clipboard_sequence_number();
                let mut seen_wakeup_gen = wakeup.0.lock().map(|g| *g).unwrap_or(0);
                while !win.is_closed()
                    && !stop.load(Ordering::Acquire)
                    && supported.load(Ordering::Acquire)
                {
                    if let Ok(guard) = wakeup.0.lock() {
                        if *guard == seen_wakeup_gen {
                            let (after, _) = wakeup
                                .1
                                .wait_timeout(guard, Duration::from_millis(1000))
                                .unwrap_or_else(|e| e.into_inner());
                            seen_wakeup_gen = *after;
                        } else {
                            seen_wakeup_gen = *guard;
                        }
                    } else {
                        thread::sleep(Duration::from_millis(250));
                    }
                    if win.is_closed() || stop.load(Ordering::Acquire) {
                        break;
                    }
                    let cur_seq = crate::clipboard::local_clipboard_sequence_number();
                    if cur_seq == last_seq {
                        continue;
                    }
                    last_seq = cur_seq;
                    if !enabled.load(Ordering::Acquire) {
                        continue;
                    }
                    let Some(item) = crate::clipboard::read_local_clipboard() else {
                        continue;
                    };
                    let already_synced = hash_slot
                        .lock()
                        .ok()
                        .and_then(|g| g.as_ref().map(|h| *h == item.hash))
                        .unwrap_or(false);
                    if already_synced {
                        continue;
                    }
                    if let Ok(mut g) = hash_slot.lock() {
                        *g = Some(item.hash.clone());
                    }
                    let path = format!("/prismdesk/clipboard?kind={}", item.kind);
                    match sess.request_binary(
                        "POST",
                        &path,
                        &[("Content-Type", "application/octet-stream")],
                        &item.wire_data,
                        Duration::from_secs(12),
                    ) {
                        Ok(resp) if resp.status == 404 => {
                            supported.store(false, Ordering::Release);
                            break;
                        }
                        _ => {}
                    }
                }
            })
            .ok();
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
    #[test]
    fn video_restart_requires_an_opted_in_matching_launch_and_success() {
        use super::accepts_video_restart;
        assert!(accepts_video_restart(Some(13), Some("13"), 204));
        assert!(accepts_video_restart(Some(13), Some("13"), 200));
        assert!(!accepts_video_restart(None, Some("13"), 200));
        assert!(!accepts_video_restart(None, None, 200));
        assert!(!accepts_video_restart(Some(14), Some("13"), 200));
        assert!(!accepts_video_restart(Some(13), Some("13"), 403));
    }

    #[test]
    fn remote_update_notice_is_session_bound_single_use_and_expires() {
        use super::{take_remote_restart, RemoteRestart, REMOTE_RESTART};
        use std::time::{Duration, Instant};
        *REMOTE_RESTART.lock().unwrap() = Some(("first".into(), RemoteRestart::Update("0.1.16".into()), Instant::now()));
        assert!(take_remote_restart("other").is_none());
        assert_eq!(take_remote_restart("first"), Some(RemoteRestart::Update("0.1.16".into())));
        assert!(take_remote_restart("first").is_none());
        *REMOTE_RESTART.lock().unwrap() = Some(("old".into(), RemoteRestart::Update("0.1.16".into()), Instant::now() - Duration::from_secs(31)));
        assert!(take_remote_restart("old").is_none());
    }

    use super::{
        build_client_telemetry_snapshot, get_active_session_telemetry, rewrite_rtsp_url_port,
        NativeConnectRequest,
    };
    use crate::decoder::DecoderMetrics;
    use crate::ffi::RTP_VIDEO_STATS;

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

    #[test]
    fn native_connect_request_defaults_and_telemetry_snapshot_aggregation() {
        let req = NativeConnectRequest::default();
        assert!(!req.color_range_full);
        assert!(req.low_latency_mode);
        assert!(!req.show_perf_hud);
        assert!(req.absolute_mouse);
        assert!(req.sharpness <= 100);

        // No active session -> telemetry returns None cleanly
        assert!(get_active_session_telemetry().is_none());

        let metrics = DecoderMetrics {
            frames_submitted: 120,
            frames_decoded: 118,
            frames_rendered: 115,
            frames_skipped_present: 3,
            frames_dropped: 2,
            current_fps: 119.5,
            host_processing_ms: 2.4,
            queue_ms: 1.1,
            decode_ms: 1.3,
            render_ms: 0.7,
            pending_frames: 1,
            received_bitrate_kbps: 42_500,
            codec_label: "HEVC 8-bit".to_string(),
            color_range_full: true,
            sharpness: 30,
            hardware_accelerated: true,
            decoded_width: 2560,
            decoded_height: 1440,
            target_width: 2560,
            target_height: 1440,
            last_diagnostic: None,
        };
        let rtp = RTP_VIDEO_STATS {
            packetCountFecFailed: 4,
            packetCountInvalid: 1,
            ..Default::default()
        };
        let snap = build_client_telemetry_snapshot(&metrics, Some(7), &rtp);
        assert!((snap.live_fps - 119.5).abs() < 1e-3);
        assert!((snap.rtt_ms - 7.0).abs() < 1e-3);
        assert!((snap.host_processing_ms - 2.4).abs() < 1e-3);
        assert!((snap.queue_ms - 1.1).abs() < 1e-3);
        assert!((snap.decode_ms - 1.3).abs() < 1e-3);
        assert!((snap.render_ms - 0.7).abs() < 1e-3);
        assert_eq!(snap.pending_frames, 1);
        assert_eq!(snap.received_bitrate_kbps, 42_500);
        assert_eq!(snap.frames_decoded, 118);
        assert_eq!(snap.frames_rendered, 115);
        assert_eq!(snap.frames_skipped_present, 3);
        assert_eq!(snap.frames_dropped, 2);
        assert_eq!(snap.rtp_packets_lost, 5);
        assert_eq!(snap.codec_label, "HEVC 8-bit");
        assert!(snap.color_range_full);
        assert_eq!(snap.sharpness, 30);
        assert!(snap.hardware_accelerated);
    }

    #[test]
    fn remote_displays_poll_detects_snapshot_changes_and_stops_on_404() {
        use super::{
            evaluate_remote_displays_poll, next_display_poll_delay_ms, DisplayPollDecision,
            RemoteDisplaysSnapshot,
        };
        use crate::gamestream::{GameStreamError, RemoteDisplayInfo, RemoteDisplaysResponse};

        assert_eq!(next_display_poll_delay_ms(0), 250);
        assert_eq!(next_display_poll_delay_ms(1), 1_000);
        assert_eq!(next_display_poll_delay_ms(2), 5_000);
        assert_eq!(next_display_poll_delay_ms(10), 5_000);

        let virt_display = RemoteDisplayInfo {
            index: 0,
            output_name: r"\\.\DISPLAY28".into(),
            adapter_name: "SudoMaker Virtual Display Adapter".into(),
            monitor_name: "PrismDesk2K".into(),
            width: 2560,
            height: 1440,
            left: 0,
            top: 0,
            is_virtual_display: true,
            is_primary: true,
            is_removable_virtual: false,
        };
        let phys_display = RemoteDisplayInfo {
            index: 1,
            output_name: r"\\.\DISPLAY1".into(),
            adapter_name: "AMD Radeon RX 6700 XT".into(),
            monitor_name: "DELL U2414H".into(),
            width: 1920,
            height: 1080,
            left: 2560,
            top: 0,
            is_virtual_display: false,
            is_primary: false,
            is_removable_virtual: false,
        };

        let resp1 = RemoteDisplaysResponse {
            active_output: Some(r"\\.\DISPLAY28".into()),
            can_add_virtual: true,
            added_output: None,
            removed_output: None,
            displays: vec![virt_display.clone()],
        };
        let mut last: Option<RemoteDisplaysSnapshot> = None;

        // First poll updates UI
        assert_eq!(
            evaluate_remote_displays_poll(&mut last, &Ok(resp1.clone())),
            DisplayPollDecision::UpdateAndContinue
        );
        // Identical poll skips redundant UI update
        assert_eq!(
            evaluate_remote_displays_poll(&mut last, &Ok(resp1.clone())),
            DisplayPollDecision::UnchangedContinue
        );
        // Transient network error preserves last snapshot and continues polling
        let net_err = Err(GameStreamError::Network("timed out".into()));
        assert_eq!(
            evaluate_remote_displays_poll(&mut last, &net_err),
            DisplayPollDecision::UnchangedContinue
        );
        // Adding a display or changing active_output / can_add_virtual triggers UI update
        let resp2 = RemoteDisplaysResponse {
            displays: vec![virt_display, phys_display],
            ..resp1.clone()
        };
        assert_eq!(
            evaluate_remote_displays_poll(&mut last, &Ok(resp2.clone())),
            DisplayPollDecision::UpdateAndContinue
        );
        assert_eq!(
            evaluate_remote_displays_poll(&mut last, &Ok(resp2)),
            DisplayPollDecision::UnchangedContinue
        );
        // HTTP 404 (legacy host) stops polling immediately
        let legacy_404 = Err(GameStreamError::Http {
            status: 404,
            message: "not found".into(),
        });
        assert_eq!(
            evaluate_remote_displays_poll(&mut last, &legacy_404),
            DisplayPollDecision::StopUnsupported
        );
    }
}
