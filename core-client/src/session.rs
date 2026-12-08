//! Native streaming session lifecycle manager wiring GameStream HTTPS + `moonlight-common-c`
//! + Direct3D 11/MFT video decoder + WASAPI audio + native Win32 streaming window.
//!
//! CRITICAL SAFETY RULE:
//! `disconnect_session()` ONLY invokes `LiStopConnection()` locally and closes the local
//! streaming window. It NEVER sends `/cancel` to the remote host.

use crate::audio::WasapiOpusAudioRenderer;
use crate::certs::{random_bytes, ClientIdentity};
use crate::decoder::D3d11MftVideoRenderer;
use crate::ffi;
use crate::gamestream::{
    GameStreamClient, LaunchParameters, DEFAULT_HTTP_PORT, DEFAULT_HTTPS_PORT,
};
use crate::window::{spawn_stream_window, StreamWindowConfig, StreamWindowHandle, StreamWindowMode};
use chrono::Utc;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientCodec {
    Hevc,
    H264,
}

#[derive(Debug, Clone)]
pub struct NativeConnectRequest {
    pub host_ip: String,
    pub host_name: String,
    pub app_name: String,
    pub http_port: u16,
    pub https_port: u16,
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
    pub absolute_mouse: bool,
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
    if let Ok(mut slot) = video_renderer_slot().lock() {
        if let Some(renderer) = slot.as_mut() {
            let status = renderer.submit_decode_unit(&*du);
            let metrics = renderer.metrics_snapshot();
            if let Ok(active) = active_session_slot().lock() {
                if let Some(sess) = active.as_ref() {
                    sess.window.update_metrics(&metrics);
                }
            }
            return status;
        }
    }
    ffi::DR_OK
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
    emit_log("info", "moonlight-common-c 串流通道已建立，开始原生硬解渲染");
    if let Ok(active) = active_session_slot().lock() {
        if let Some(sess) = active.as_ref() {
            sess.window.update_status("已连接");
        }
    }
}

unsafe extern "C" fn cl_connection_terminated(error_code: c_int) {
    GLOBAL_STREAM_ACTIVE.store(false, Ordering::Release);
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
pub fn build_supported_video_formats(codec: ClientCodec, hdr: bool, yuv444: bool) -> i32 {
    match codec {
        ClientCodec::Hevc => {
            let mut mask = ffi::VIDEO_FORMAT_H265;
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

/// Starts a native embedded streaming session inside `PrismDesk.exe`.
pub fn start_native_session(req: NativeConnectRequest) -> Result<NativeSessionInfo, String> {
    // Stop any previous active local session cleanly (moonlight-common-c uses global connection state)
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

    let gs = GameStreamClient::new(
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

    // 1. Fetch serverinfo over HTTPS (fallback HTTP if needed)
    let server_info = gs
        .get_server_info_https()
        .or_else(|_| gs.get_server_info_http())
        .map_err(|e| format!("查询目标主机 /serverinfo 失败: {e}"))?;

    // 2. Resolve target app ID from /applist (default to Desktop / id=1)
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
        Err(err) => {
            emit_log(
                "warn",
                format!("读取 /applist 失败，回退默认桌面 app_id=1: {err}"),
            );
            1
        }
    };

    // 3. Generate session AES key/IV and call /launch or /resume
    let rikey: [u8; 16] = random_bytes();
    let rikey_id_bytes: [u8; 4] = random_bytes();
    let rikey_id = u32::from_be_bytes(rikey_id_bytes);

    let launch_params = LaunchParameters {
        app_id,
        width: req.width,
        height: req.height,
        fps: req.fps,
        bitrate_kbps: req.bitrate_kbps,
        hdr: req.hdr,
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

    // 4. Create the native Win32 streaming window owned by PrismDesk.exe
    let codec_label = match (req.codec, req.hdr) {
        (ClientCodec::Hevc, true) => "HEVC Main10",
        (ClientCodec::Hevc, false) => "HEVC 8-bit",
        (ClientCodec::H264, _) => "H.264",
    }
    .to_string();

    let stopping = Arc::new(AtomicBool::new(false));
    let forward_input = Arc::new(AtomicBool::new(false));
    let stopping_for_cb = stopping.clone();

    let window = Arc::new(spawn_stream_window(
        StreamWindowConfig {
            title: format!("PrismDesk — {} ({})", req.host_name, req.app_name),
            host_name: req.host_name.clone(),
            codec_label,
            width: req.width,
            height: req.height,
            fps: req.fps,
            window_mode: req.window_mode,
            absolute_mouse: req.absolute_mouse,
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
                thread::spawn(|| unsafe {
                    ffi::LiInterruptConnection();
                    ffi::LiStopConnection();
                });
                if let Ok(mut active) = active_session_slot().lock() {
                    *active = None;
                }
            }
        }),
        Arc::new(|m| emit_log("info", m)),
    )?);

    let session_id = format!(
        "native-{}-{}",
        req.host_ip.replace('.', "-"),
        Utc::now().timestamp_millis()
    );
    let session_info = NativeSessionInfo {
        session_id,
        host_ip: req.host_ip.clone(),
        host_name: req.host_name.clone(),
        app_name: req.app_name.clone(),
        started_at: Utc::now().to_rfc3339(),
        codec: req.codec,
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

    // 5. Start moonlight-common-c connection on background worker thread
    let hwnd_raw = window.hwnd_raw();
    let host_ip_c = CString::new(req.host_ip.clone()).map_err(|e| e.to_string())?;
    let app_ver_c = CString::new(server_info.app_version.clone()).map_err(|e| e.to_string())?;
    let gfe_ver_c = CString::new(server_info.gfe_version.clone()).map_err(|e| e.to_string())?;
    let rtsp_url_c = CString::new(launch_resp.session_url.clone()).map_err(|e| e.to_string())?;
    let server_codec_support = server_info.server_codec_mode_support;
    let supported_video_formats = build_supported_video_formats(req.codec, req.hdr, req.yuv444);
    let vsync_flag = if req.vsync { 1 } else { 0 };

    thread::Builder::new()
        .name("prismdesk-limelight-conn".to_string())
        .spawn(move || unsafe {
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
            stream_cfg.colorSpace = if req.hdr {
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
                emit_log(
                    "error",
                    format!("LiStartConnection 返回错误码 {rc}，正在清理本地串流窗口"),
                );
                forward_input.store(false, Ordering::Release);
                window.request_close();
                if let Ok(mut active) = active_session_slot().lock() {
                    *active = None;
                }
            } else {
                forward_input.store(true, Ordering::Release);
            }
        })
        .map_err(|e| format!("failed to spawn limelight connection thread: {e}"))?;

    Ok(session_info)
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

/// Stops all local embedded sessions cleanly (called by system tray Quit).
pub fn stop_all_local_sessions() {
    let taken = if let Ok(mut guard) = active_session_slot().lock() {
        guard.take()
    } else {
        None
    };
    if let Some(sess) = taken {
        stop_session_handle(sess);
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
        unsafe {
            ffi::LiInterruptConnection();
            ffi::LiStopConnection();
        }
        sess.window.request_close();
    }
}
