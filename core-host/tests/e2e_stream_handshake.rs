//! Live end-to-end streaming integration test wiring real `prismdesk-client`
//! (`GameStreamClient` + statically linked `moonlight-common-c` `LiStartConnection`)
//! directly against `prismdesk-host` (`HostEngine`) on ephemeral ports (`0`) in a temp dir.
//!
//! SAFETY:
//! - Uses exclusively ephemeral ports (`0`) and a unique temp directory & Named Pipe.
//! - Disables OS `SendInput` injection and live DXGI/WASAPI capture via `configure_test_hooks`
//!   so tests never perturb the live desktop, live `ApolloService`, firewall, or drivers.

use prismdesk_client::certs::{random_bytes, ClientIdentity};
use prismdesk_client::ffi;
use prismdesk_client::gamestream::{GameStreamClient, LaunchParameters};
use prismdesk_host::input::{InputEvent, MouseButton};
use prismdesk_host::ipc::{
    send_ipc_request_async, serve_named_pipe, IpcRequest, IpcResponseData,
};
use prismdesk_host::{HostConfig, HostEngine};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

#[derive(Debug, Clone)]
struct CapturedDecodeUnit {
    frame_number: i32,
    frame_type: i32,
    frame_host_processing_latency: u16,
    buffer_types: Vec<i32>,
    full_length: i32,
    payload: Vec<u8>,
}

static CONNECTION_STARTED: AtomicBool = AtomicBool::new(false);
static NEGOTIATED_FORMAT: AtomicI32 = AtomicI32::new(0);
static FAILED_STAGE: AtomicI32 = AtomicI32::new(-1);
static FAILED_CODE: AtomicI32 = AtomicI32::new(0);
static CAPTURED_FRAMES: OnceLock<Mutex<Vec<CapturedDecodeUnit>>> = OnceLock::new();
static ML_LOGS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

fn captured_frames() -> &'static Mutex<Vec<CapturedDecodeUnit>> {
    CAPTURED_FRAMES.get_or_init(|| Mutex::new(Vec::new()))
}

fn ml_logs() -> &'static Mutex<Vec<String>> {
    ML_LOGS.get_or_init(|| Mutex::new(Vec::new()))
}

unsafe extern "C" fn test_ml_log_sink(msg: *const c_char) {
    if msg.is_null() {
        return;
    }
    if let Ok(s) = CStr::from_ptr(msg).to_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            if let Ok(mut logs) = ml_logs().lock() {
                logs.push(trimmed.to_string());
            }
        }
    }
}

unsafe extern "C" fn dr_setup(
    video_format: c_int,
    _width: c_int,
    _height: c_int,
    _redraw_rate: c_int,
    _context: *mut c_void,
    _dr_flags: c_int,
) -> c_int {
    NEGOTIATED_FORMAT.store(video_format, Ordering::SeqCst);
    0
}

unsafe extern "C" fn dr_start() {}
unsafe extern "C" fn dr_stop() {}
unsafe extern "C" fn dr_cleanup() {}

unsafe extern "C" fn dr_submit_decode_unit(du: *mut ffi::DECODE_UNIT) -> c_int {
    if du.is_null() {
        return ffi::DR_OK;
    }
    let unit = &*du;
    let mut buffer_types = Vec::new();
    let mut payload = Vec::new();
    let mut cur = unit.bufferList;
    while !cur.is_null() {
        let entry = &*cur;
        buffer_types.push(entry.bufferType);
        if !entry.data.is_null() && entry.length > 0 {
            let slice = std::slice::from_raw_parts(entry.data as *const u8, entry.length as usize);
            payload.extend_from_slice(slice);
        }
        cur = entry.next;
    }

    if let Ok(mut frames) = captured_frames().lock() {
        frames.push(CapturedDecodeUnit {
            frame_number: unit.frameNumber,
            frame_type: unit.frameType,
            frame_host_processing_latency: unit.frameHostProcessingLatency,
            buffer_types,
            full_length: unit.fullLength,
            payload,
        });
    }
    ffi::DR_OK
}

unsafe extern "C" fn ar_init(
    _audio_cfg: c_int,
    _opus_cfg: *const ffi::OPUS_MULTISTREAM_CONFIGURATION,
    _ctx: *mut c_void,
    _flags: c_int,
) -> c_int {
    0
}
unsafe extern "C" fn ar_start() {}
unsafe extern "C" fn ar_stop() {}
unsafe extern "C" fn ar_cleanup() {}
unsafe extern "C" fn ar_decode_and_play(_data: *mut c_char, _len: c_int) {}

unsafe extern "C" fn cl_stage_starting(_stage: c_int) {}
unsafe extern "C" fn cl_stage_complete(_stage: c_int) {}
unsafe extern "C" fn cl_stage_failed(stage: c_int, error_code: c_int) {
    FAILED_STAGE.store(stage, Ordering::SeqCst);
    FAILED_CODE.store(error_code, Ordering::SeqCst);
}
unsafe extern "C" fn cl_connection_started() {
    CONNECTION_STARTED.store(true, Ordering::SeqCst);
}
unsafe extern "C" fn cl_connection_terminated(_error_code: c_int) {}

/// Builds a synthetic multi-packet Annex-B IDR frame matching the negotiated codec
/// so `moonlight-common-c`'s `VideoDepacketizer.c` validates SPS/PPS(/VPS) + PICDATA!
fn build_synthetic_idr_frame(video_format: i32) -> Vec<u8> {
    let mut buf = Vec::with_capacity(2600);
    if (video_format & ffi::VIDEO_FORMAT_MASK_H265) != 0 {
        // HEVC VPS (type 32 -> 0x40, 0x01)
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0C, 0x01, 0xFF, 0xFF]);
        // HEVC SPS (type 33 -> 0x42, 0x01)
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x42, 0x01, 0x01, 0x01, 0x60, 0x00]);
        // HEVC PPS (type 34 -> 0x44, 0x01)
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x44, 0x01, 0xC1, 0x72, 0xB4, 0x62]);
        // HEVC IDR_W_RADL slice (type 19 -> 0x26, 0x01) spanning multiple RTP packets (> 2500 bytes)
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x26, 0x01]);
        buf.extend(std::iter::repeat_n(0x5Au8, 2500));
    } else {
        // H.264 SPS (type 7 -> 0x67)
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0xC0, 0x1F, 0xD9, 0x00]);
        // H.264 PPS (type 8 -> 0x68)
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x68, 0xCE, 0x38, 0x80]);
        // H.264 IDR slice (type 5 -> 0x65) spanning multiple RTP packets (> 2500 bytes)
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21]);
        buf.extend(std::iter::repeat_n(0xA5u8, 2500));
    }
    buf
}

fn build_synthetic_p_frame(video_format: i32) -> Vec<u8> {
    let mut buf = Vec::with_capacity(600);
    if (video_format & ffi::VIDEO_FORMAT_MASK_H265) != 0 {
        // HEVC TRAIL_R slice (type 1 -> 0x02, 0x01)
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x02, 0x01]);
    } else {
        // H.264 non-IDR slice (type 1 -> 0x41)
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x41, 0x9A, 0x24, 0x6C]);
    }
    buf.extend(std::iter::repeat_n(0x33u8, 512));
    buf
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_moonlight_common_c_full_pair_rtsp_enet_video_and_input_e2e() {
    CONNECTION_STARTED.store(false, Ordering::SeqCst);
    NEGOTIATED_FORMAT.store(0, Ordering::SeqCst);
    FAILED_STAGE.store(-1, Ordering::SeqCst);
    FAILED_CODE.store(0, Ordering::SeqCst);
    captured_frames().lock().unwrap().clear();
    ml_logs().lock().unwrap().clear();

    let tmp = std::env::temp_dir().join(format!("prismdesk-e2e-stream-{}", Uuid::new_v4()));
    let pipe_name = format!(
        r"\\.\pipe\PrismDeskHostIPC-E2E-Stream-{}",
        Uuid::new_v4().simple()
    );

    let cfg = HostConfig {
        pipe_name: pipe_name.clone(),
        data_dir: tmp.join("host_data"),
        http_port: 0,
        https_port: 0,
        rtsp_port: 0,
        video_port: 0,
        control_port: 0,
        audio_port: 0,
        run_mode: "e2e_stream_test".into(),
        auto_start_streaming: false,
        pair_wait_timeout_secs: 15,
    };

    let engine = Arc::new(HostEngine::new(cfg).unwrap());
    let observed_inputs: Arc<Mutex<Vec<InputEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let observer_clone = observed_inputs.clone();
    engine.sessions.configure_test_hooks(
        false, // never touch OS SendInput during automated tests
        false, // deterministic video injection instead of live DXGI capture
        Some(Arc::new(move |ev| {
            observer_clone.lock().unwrap().push(ev);
        })),
    );

    let (stop_tx, stop_rx) = watch::channel(false);
    let pipe_task = tokio::spawn(serve_named_pipe(pipe_name.clone(), engine.clone(), stop_rx));
    tokio::time::sleep(Duration::from_millis(60)).await;

    // 1. Start GameStream listeners via Named Pipe IPC on ephemeral ports
    let start_resp = send_ipc_request_async(&pipe_name, IpcRequest::StartStreamingHost)
        .await
        .unwrap();
    assert!(start_resp.ok);
    let status = match start_resp.data.unwrap() {
        IpcResponseData::HostStatus(s) => s,
        other => panic!("unexpected start payload: {other:?}"),
    };
    let http_port = status.http_port;
    let https_port = status.https_port;
    let rtsp_port = status.rtsp_port;
    assert_ne!(http_port, 0);
    assert_ne!(https_port, 0);
    assert_ne!(rtsp_port, 0);

    // 2. Pair real `prismdesk-client::GameStreamClient` with `core-host` via Named Pipe PIN approval
    let client_certs_dir = tmp.join("client_certs");
    let client_identity = ClientIdentity::load_or_generate_in(&client_certs_dir).unwrap();
    let gs =
        GameStreamClient::new("127.0.0.1", http_port, https_port, client_identity, None).unwrap();

    let (mut gs, server_info_pre) = tokio::task::spawn_blocking(move || {
        let info = gs.get_server_info_http().unwrap();
        (gs, info)
    })
    .await
    .unwrap();
    assert_eq!(server_info_pre.app_version, "7.1.431.-1");
    assert_eq!(server_info_pre.https_port, https_port);

    let pin = "4291";
    let pipe_for_approve = pipe_name.clone();
    let approve_task = tokio::spawn(async move {
        for _ in 0..80 {
            let resp = send_ipc_request_async(&pipe_for_approve, IpcRequest::GetPendingPairRequests)
                .await
                .unwrap();
            if let Some(IpcResponseData::PendingPairs(list)) = resp.data {
                if let Some(first) = list.first() {
                    let approve = send_ipc_request_async(
                        &pipe_for_approve,
                        IpcRequest::ApprovePendingPair {
                            request_id: first.request_id.clone(),
                            pin: pin.to_string(),
                        },
                    )
                    .await
                    .unwrap();
                    assert!(approve.ok);
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("timed out waiting for pending pair request on Named Pipe");
    });

    let gs_paired = tokio::task::spawn_blocking(move || {
        let pair_res = gs
            .pair_with_pin(pin, Duration::from_secs(10))
            .expect("full 5-step Gen7 pairing with core-host must succeed");
        (gs, pair_res)
    })
    .await
    .unwrap();
    approve_task.await.unwrap();
    let (gs, pair_res) = gs_paired;
    assert_eq!(pair_res.https_port, https_port);
    let mut route_client = prismdesk_client::gamestream::PersistentMtlsSession::new(
        "127.0.0.1", https_port, gs.identity.clone(), Some(&pair_res.server_cert_pem),
    ).unwrap();

    // 3. Query /applist and call /launch over mTLS HTTPS
    let rikey: [u8; 16] = random_bytes();
    let rikey_id: u32 = u32::from_be_bytes(random_bytes());

    let (server_info, launch_resp) = tokio::task::spawn_blocking(move || {
        let info = gs.get_server_info_https().expect("HTTPS /serverinfo");
        assert!(info.pair_status, "client must be reported as paired over mTLS");
        assert_eq!(info.prismdesk_version.as_deref(), Some(env!("CARGO_PKG_VERSION")));

        let apps = gs.get_app_list().expect("HTTPS /applist");
        assert!(apps.iter().any(|a| a.id == 1 && a.title == "Desktop"));
        assert!(apps.iter().any(|a| a.id == 2));

        let launch_params = LaunchParameters {
            initial_derp: true,
            app_id: 1,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 20_000,
            hdr: false,
            local_audio: false,
            audio_configuration: ffi::AUDIO_CONFIGURATION_STEREO,
            rikey,
            rikey_id,
            origin_hosts: Vec::new(),
        };
        let launch = gs
            .launch_or_resume(&info, &launch_params)
            .expect("HTTPS /launch");
        (info, launch)
    })
    .await
    .unwrap();

    assert_eq!(
        launch_resp.session_url,
        format!("rtsp://127.0.0.1:{rtsp_port}")
    );

    // 4. Connect REAL `moonlight-common-c` `LiStartConnection` to `core-host`!
    let app_ver = server_info.app_version.clone();
    let gfe_ver = server_info.gfe_version.clone();
    let rtsp_url = launch_resp.session_url.clone();
    let codec_support = server_info.server_codec_mode_support;

    let rc = tokio::task::spawn_blocking(move || unsafe {
        ffi::prismdesk_set_ml_log_sink(Some(test_ml_log_sink));

        let host_c = CString::new("127.0.0.1").unwrap();
        let app_ver_c = CString::new(app_ver).unwrap();
        let gfe_ver_c = CString::new(gfe_ver).unwrap();
        let rtsp_url_c = CString::new(rtsp_url).unwrap();

        let mut srv_info: ffi::SERVER_INFORMATION = std::mem::zeroed();
        ffi::LiInitializeServerInformation(&mut srv_info);
        srv_info.address = host_c.as_ptr();
        srv_info.serverInfoAppVersion = app_ver_c.as_ptr();
        srv_info.serverInfoGfeVersion = gfe_ver_c.as_ptr();
        srv_info.rtspSessionUrl = rtsp_url_c.as_ptr();
        srv_info.serverCodecModeSupport = codec_support;

        let mut stream_cfg: ffi::STREAM_CONFIGURATION = std::mem::zeroed();
        ffi::LiInitializeStreamConfiguration(&mut stream_cfg);
        stream_cfg.width = 1920;
        stream_cfg.height = 1080;
        stream_cfg.fps = 60;
        stream_cfg.bitrate = 20_000;
        stream_cfg.packetSize = 1024;
        stream_cfg.streamingRemotely = ffi::STREAM_CFG_LOCAL;
        stream_cfg.audioConfiguration = ffi::AUDIO_CONFIGURATION_STEREO;
        stream_cfg.supportedVideoFormats = ffi::VIDEO_FORMAT_H265 | ffi::VIDEO_FORMAT_H264;
        stream_cfg.clientRefreshRateX100 = 6000;
        stream_cfg.colorSpace = ffi::COLORSPACE_REC_709;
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

        let mut cl_cbs = ffi::CONNECTION_LISTENER_CALLBACKS::default();
        ffi::LiInitializeConnectionCallbacks(&mut cl_cbs);
        cl_cbs.stageStarting = Some(cl_stage_starting);
        cl_cbs.stageComplete = Some(cl_stage_complete);
        cl_cbs.stageFailed = Some(cl_stage_failed);
        cl_cbs.connectionStarted = Some(cl_connection_started);
        cl_cbs.connectionTerminated = Some(cl_connection_terminated);
        cl_cbs.logMessage = ffi::prismdesk_get_ml_log_callback();

        ffi::LiStartConnection(
            &mut srv_info,
            &mut stream_cfg,
            &mut cl_cbs,
            &mut dr_cbs,
            &mut ar_cbs,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
        )
    })
    .await
    .unwrap();

    if rc != 0 {
        let stage = FAILED_STAGE.load(Ordering::SeqCst);
        let code = FAILED_CODE.load(Ordering::SeqCst);
        let logs = ml_logs().lock().unwrap().join("\n");
        panic!(
            "LiStartConnection failed: rc={rc}, stage={} ({stage}), code={code}\n--- limelight logs ---\n{logs}",
            if stage >= 0 { ffi::stage_name(stage) } else { "none" }
        );
    }

    assert!(CONNECTION_STARTED.load(Ordering::SeqCst));
    assert!(launch_resp.route_updates);
    assert!(engine.sessions.telemetry().via_derp.load(Ordering::Acquire));
    assert!(!engine.sessions.update_derp_route(rikey_id, "different-client", false));
    assert!(engine.sessions.telemetry().update_target().is_none());
    engine.sessions.telemetry().announce_update("0.1.16".to_owned());
    tokio::task::spawn_blocking(move || {
        let notice = route_client.request_binary("GET", "/prismdesk/cursor?since=0&timeout_ms=50",
            &[], &[], Duration::from_secs(2)).unwrap();
        assert!(matches!(notice.status, 200 | 204));
        assert_eq!(notice.headers.get("x-prismdesk-update").map(String::as_str), Some("0.1.16"));
        assert!(route_client.report_stream_route(rikey_id.wrapping_add(1), false).is_err());
        route_client.report_stream_route(rikey_id, false).unwrap();
    }).await.unwrap();
    assert!(!engine.sessions.telemetry().via_derp.load(Ordering::Acquire));
    let negotiated_fmt = NEGOTIATED_FORMAT.load(Ordering::SeqCst);
    assert_ne!(negotiated_fmt, 0, "video codec must be negotiated");

    // 5. Verify ENet Control handshake (Connect + START_A/IDR + START_B + periodic ping)
    let telemetry = engine.sessions.telemetry();
    for _ in 0..40 {
        if telemetry.enet_peer_connected.load(Ordering::Acquire)
            && telemetry.start_b_received.load(Ordering::Acquire)
            && telemetry.video_peer_discovered.load(Ordering::Acquire)
            && telemetry.audio_peer_discovered.load(Ordering::Acquire)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        telemetry.enet_peer_connected.load(Ordering::Acquire),
        "ENet control peer must connect"
    );
    assert!(
        telemetry.start_b_received.load(Ordering::Acquire),
        "START_B must be decrypted and processed on ENet control channel"
    );
    assert!(
        telemetry.idr_request_count.load(Ordering::Relaxed) >= 1,
        "START_A/IDR request must be received"
    );
    assert!(
        telemetry.video_peer_discovered.load(Ordering::Acquire),
        "Video UDP SS_PING must discover client endpoint"
    );
    assert!(
        telemetry.audio_peer_discovered.load(Ordering::Acquire),
        "Audio UDP SS_PING must discover client endpoint"
    );

    // 6. Push multi-packet Annex-B IDR + P-frame from core-host and verify REAL moonlight-common-c
    //    RtpVideoQueue + VideoDepacketizer reassembles and validates BOTH frames cleanly!
    let idr_annex_b = build_synthetic_idr_frame(negotiated_fmt);
    let p_annex_b = build_synthetic_p_frame(negotiated_fmt);
    assert!(engine.sessions.push_video_frame(idr_annex_b.clone(), true));
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert!(engine.sessions.push_video_frame(p_annex_b.clone(), false));

    for _ in 0..40 {
        if captured_frames().lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    {
        let frames = captured_frames().lock().unwrap();
        assert!(
            frames.len() >= 2,
            "expected >= 2 reassembled video frames in moonlight-common-c, got {}",
            frames.len()
        );
        assert_eq!(frames[0].frame_number, 1);
        assert_eq!(frames[0].frame_type, ffi::FRAME_TYPE_IDR);
        assert_eq!(
            frames[0].frame_host_processing_latency, 10,
            "hostProcessingLatency (0.1ms units) must roundtrip through Gen7 FRAME_HEADER into moonlight-common-c"
        );
        if (negotiated_fmt & ffi::VIDEO_FORMAT_MASK_H265) != 0 {
            assert_eq!(
                &frames[0].buffer_types[..4],
                &[
                    ffi::BUFFER_TYPE_VPS,
                    ffi::BUFFER_TYPE_SPS,
                    ffi::BUFFER_TYPE_PPS,
                    ffi::BUFFER_TYPE_PICDATA
                ]
            );
            assert!(
                frames[0].buffer_types[4..]
                    .iter()
                    .all(|&t| t == ffi::BUFFER_TYPE_PICDATA),
                "continuation fragments must all be BUFFER_TYPE_PICDATA: {:?}",
                frames[0].buffer_types
            );
        } else {
            assert_eq!(
                &frames[0].buffer_types[..3],
                &[
                    ffi::BUFFER_TYPE_SPS,
                    ffi::BUFFER_TYPE_PPS,
                    ffi::BUFFER_TYPE_PICDATA
                ]
            );
            assert!(
                frames[0].buffer_types[3..]
                    .iter()
                    .all(|&t| t == ffi::BUFFER_TYPE_PICDATA),
                "continuation fragments must all be BUFFER_TYPE_PICDATA: {:?}",
                frames[0].buffer_types
            );
        }
        assert_eq!(frames[0].payload, idr_annex_b);
        assert_eq!(frames[0].full_length as usize, idr_annex_b.len());

        assert_eq!(frames[1].frame_number, 2);
        assert_eq!(frames[1].frame_type, ffi::FRAME_TYPE_PFRAME);
        assert_eq!(frames[1].buffer_types, vec![ffi::BUFFER_TYPE_PICDATA]);
        assert_eq!(frames[1].payload, p_annex_b);
    }

    // 7. Send real encrypted ENet input packets + IDR request via moonlight-common-c APIs
    let idr_before = telemetry.idr_request_count.load(Ordering::Relaxed);
    tokio::task::spawn_blocking(|| unsafe {
        assert_eq!(ffi::LiSendMousePositionEvent(1280, 720, 2560, 1440), 0);
        assert_eq!(
            ffi::LiSendMouseButtonEvent(ffi::BUTTON_ACTION_PRESS, ffi::BUTTON_LEFT),
            0
        );
        assert_eq!(
            ffi::LiSendMouseButtonEvent(ffi::BUTTON_ACTION_RELEASE, ffi::BUTTON_LEFT),
            0
        );
        assert_eq!(
            ffi::LiSendKeyboardEvent(0x8041u16 as i16, ffi::KEY_ACTION_DOWN, 0),
            0
        );
        assert_eq!(
            ffi::LiSendKeyboardEvent(0x8041u16 as i16, ffi::KEY_ACTION_UP, 0),
            0
        );
        assert_eq!(ffi::LiSendHighResScrollEvent(120), 0);
        assert_eq!(ffi::LiSendHighResHScrollEvent(-60), 0);
        ffi::LiRequestIdrFrame();
    })
    .await
    .unwrap();

    for _ in 0..80 {
        let count = observed_inputs.lock().unwrap().len();
        let idr_now = telemetry.idr_request_count.load(Ordering::Relaxed);
        let pings = telemetry.periodic_ping_count.load(Ordering::Relaxed);
        if count >= 7 && idr_now > idr_before && pings >= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    {
        let events = observed_inputs.lock().unwrap();
        assert!(
            events.contains(&InputEvent::MouseMoveAbsolute {
                x: 1280,
                y: 720,
                ref_width: 2560,
                ref_height: 1440,
            }),
            "missing absolute mouse event in {events:?}"
        );
        assert!(
            events.contains(&InputEvent::MouseButton {
                button: MouseButton::Left,
                pressed: true,
            }),
            "missing mouse button press in {events:?}"
        );
        assert!(
            events.contains(&InputEvent::MouseButton {
                button: MouseButton::Left,
                pressed: false,
            }),
            "missing mouse button release in {events:?}"
        );
        assert!(
            events.contains(&InputEvent::Key {
                vk_code: 0x41,
                pressed: true,
            }),
            "missing key down in {events:?}"
        );
        assert!(
            events.contains(&InputEvent::Key {
                vk_code: 0x41,
                pressed: false,
            }),
            "missing key up in {events:?}"
        );
        assert!(
            events.contains(&InputEvent::MouseScrollVertical { delta: 120 }),
            "missing vertical scroll in {events:?}"
        );
        assert!(
            events.contains(&InputEvent::MouseScrollHorizontal { delta: -60 }),
            "missing horizontal scroll in {events:?}"
        );
    }
    assert!(
        telemetry.idr_request_count.load(Ordering::Relaxed) > idr_before,
        "LiRequestIdrFrame must be decrypted and counted by host"
    );
    assert!(
        telemetry.periodic_ping_count.load(Ordering::Relaxed) >= 1,
        "ControlStream periodic ping must be received by host"
    );

    // 8. Cleanly tear down moonlight-common-c connection & host engine
    tokio::task::spawn_blocking(|| unsafe {
        ffi::LiInterruptConnection();
        ffi::LiStopConnection();
    })
    .await
    .unwrap();

    let stop_resp = send_ipc_request_async(&pipe_name, IpcRequest::StopStreamingHost)
        .await
        .unwrap();
    assert!(stop_resp.ok);

    let _ = stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(2), pipe_task).await;
    let _ = std::fs::remove_dir_all(&tmp);
}
