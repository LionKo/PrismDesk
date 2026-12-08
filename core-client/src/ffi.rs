//! Direct Rust FFI bindings to statically linked `moonlight-common-c` (`Limelight.h`).
//!
//! All struct layouts and constant values match `vendor/moonlight-common-c/src/Limelight.h` 1-to-1.

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use std::ffi::{c_char, c_int, c_short, c_uchar, c_uint, c_ushort, c_void, CStr};

// Streaming locality
pub const STREAM_CFG_LOCAL: c_int = 0;
pub const STREAM_CFG_REMOTE: c_int = 1;
pub const STREAM_CFG_AUTO: c_int = 2;

// Color space & range
pub const COLORSPACE_REC_601: c_int = 0;
pub const COLORSPACE_REC_709: c_int = 1;
pub const COLORSPACE_REC_2020: c_int = 2;

pub const COLOR_RANGE_LIMITED: c_int = 0;
pub const COLOR_RANGE_FULL: c_int = 1;

// Encryption flags
pub const ENCFLG_NONE: c_int = 0x0000_0000;
pub const ENCFLG_AUDIO: c_int = 0x0000_0001;
pub const ENCFLG_VIDEO: c_int = 0x0000_0002;
pub const ENCFLG_ALL: c_int = -1; // 0xFFFFFFFF

// Buffer / Frame types
pub const BUFFER_TYPE_PICDATA: c_int = 0x00;
pub const BUFFER_TYPE_SPS: c_int = 0x01;
pub const BUFFER_TYPE_PPS: c_int = 0x02;
pub const BUFFER_TYPE_VPS: c_int = 0x03;

pub const FRAME_TYPE_PFRAME: c_int = 0x00;
pub const FRAME_TYPE_IDR: c_int = 0x01;

// Audio configs
pub const AUDIO_CONFIGURATION_MAX_CHANNEL_COUNT: usize = 8;

pub const fn make_audio_configuration(channel_count: c_int, channel_mask: c_int) -> c_int {
    ((channel_mask) << 16) | ((channel_count) << 8) | 0xCA
}

pub const AUDIO_CONFIGURATION_STEREO: c_int = make_audio_configuration(2, 0x3);
pub const AUDIO_CONFIGURATION_51_SURROUND: c_int = make_audio_configuration(6, 0x3F);

pub const fn surround_audio_info_from_config(audio_cfg: c_int) -> u32 {
    let channels = ((audio_cfg >> 8) & 0xFF) as u32;
    let mask = ((audio_cfg >> 16) & 0xFFFF) as u32;
    (mask << 16) | channels
}

// Video formats
pub const VIDEO_FORMAT_H264: c_int = 0x0000_0001;
pub const VIDEO_FORMAT_H264_HIGH8_444: c_int = 0x0000_0004;
pub const VIDEO_FORMAT_H265: c_int = 0x0000_0100;
pub const VIDEO_FORMAT_H265_MAIN10: c_int = 0x0000_0200;
pub const VIDEO_FORMAT_H265_REXT8_444: c_int = 0x0000_0400;
pub const VIDEO_FORMAT_H265_REXT10_444: c_int = 0x0000_0800;
pub const VIDEO_FORMAT_AV1_MAIN8: c_int = 0x0000_1000;
pub const VIDEO_FORMAT_AV1_MAIN10: c_int = 0x0000_2000;

pub const VIDEO_FORMAT_MASK_H264: c_int = 0x0000_000F;
pub const VIDEO_FORMAT_MASK_H265: c_int = 0x0000_0F00;
pub const VIDEO_FORMAT_MASK_AV1: c_int = 0x0000_F000;
pub const VIDEO_FORMAT_MASK_10BIT: c_int = 0x0000_AA00;
pub const VIDEO_FORMAT_MASK_YUV444: c_int = 0x0000_CC04;

// Renderer capabilities
pub const CAPABILITY_DIRECT_SUBMIT: c_int = 0x1;
pub const CAPABILITY_REFERENCE_FRAME_INVALIDATION_AVC: c_int = 0x2;
pub const CAPABILITY_REFERENCE_FRAME_INVALIDATION_HEVC: c_int = 0x4;
pub const CAPABILITY_SLOW_OPUS_DECODER: c_int = 0x8;
pub const CAPABILITY_SUPPORTS_ARBITRARY_AUDIO_DURATION: c_int = 0x10;
pub const CAPABILITY_PULL_RENDERER: c_int = 0x20;

// Decode return codes
pub const DR_OK: c_int = 0;
pub const DR_NEED_IDR: c_int = -1;

// Mouse buttons & actions
pub const BUTTON_ACTION_PRESS: c_char = 0x07;
pub const BUTTON_ACTION_RELEASE: c_char = 0x08;
pub const BUTTON_LEFT: c_int = 0x01;
pub const BUTTON_MIDDLE: c_int = 0x02;
pub const BUTTON_RIGHT: c_int = 0x03;
pub const BUTTON_X1: c_int = 0x04;
pub const BUTTON_X2: c_int = 0x05;

// Keyboard actions & modifiers
pub const KEY_ACTION_DOWN: c_char = 0x03;
pub const KEY_ACTION_UP: c_char = 0x04;
pub const MODIFIER_SHIFT: c_char = 0x01;
pub const MODIFIER_CTRL: c_char = 0x02;
pub const MODIFIER_ALT: c_char = 0x04;
pub const MODIFIER_META: c_char = 0x08;
pub const MODIFIER_EXTENDED: c_char = 0x10;
pub const SS_KBE_FLAG_NON_NORMALIZED: c_char = 0x01;

// Connection status & errors
pub const CONN_STATUS_OKAY: c_int = 0;
pub const CONN_STATUS_POOR: c_int = 1;
pub const ML_ERROR_GRACEFUL_TERMINATION: c_int = 0;
pub const ML_ERROR_NO_VIDEO_TRAFFIC: c_int = -100;
pub const ML_ERROR_NO_VIDEO_FRAME: c_int = -101;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct STREAM_CONFIGURATION {
    pub width: c_int,
    pub height: c_int,
    pub fps: c_int,
    pub bitrate: c_int,
    pub packetSize: c_int,
    pub streamingRemotely: c_int,
    pub audioConfiguration: c_int,
    pub supportedVideoFormats: c_int,
    pub clientRefreshRateX100: c_int,
    pub colorSpace: c_int,
    pub colorRange: c_int,
    pub encryptionFlags: c_int,
    pub remoteInputAesKey: [c_char; 16],
    pub remoteInputAesIv: [c_char; 16],
}

#[repr(C)]
#[derive(Debug)]
pub struct LENTRY {
    pub next: *mut LENTRY,
    pub data: *mut c_char,
    pub length: c_int,
    pub bufferType: c_int,
}

#[repr(C)]
#[derive(Debug)]
pub struct DECODE_UNIT {
    pub frameNumber: c_int,
    pub frameType: c_int,
    pub frameHostProcessingLatency: u16,
    pub receiveTimeUs: u64,
    pub enqueueTimeUs: u64,
    pub presentationTimeUs: u64,
    pub rtpTimestamp: u32,
    pub fullLength: c_int,
    pub bufferList: *mut LENTRY,
    pub hdrActive: bool,
    pub colorspace: u8,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct OPUS_MULTISTREAM_CONFIGURATION {
    pub sampleRate: c_int,
    pub channelCount: c_int,
    pub streams: c_int,
    pub coupledStreams: c_int,
    pub samplesPerFrame: c_int,
    pub mapping: [c_uchar; AUDIO_CONFIGURATION_MAX_CHANNEL_COUNT],
}

pub type DecoderRendererSetup = Option<
    unsafe extern "C" fn(
        videoFormat: c_int,
        width: c_int,
        height: c_int,
        redrawRate: c_int,
        context: *mut c_void,
        drFlags: c_int,
    ) -> c_int,
>;
pub type DecoderRendererStart = Option<unsafe extern "C" fn()>;
pub type DecoderRendererStop = Option<unsafe extern "C" fn()>;
pub type DecoderRendererCleanup = Option<unsafe extern "C" fn()>;
pub type DecoderRendererSubmitDecodeUnit =
    Option<unsafe extern "C" fn(decodeUnit: *mut DECODE_UNIT) -> c_int>;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DECODER_RENDERER_CALLBACKS {
    pub setup: DecoderRendererSetup,
    pub start: DecoderRendererStart,
    pub stop: DecoderRendererStop,
    pub cleanup: DecoderRendererCleanup,
    pub submitDecodeUnit: DecoderRendererSubmitDecodeUnit,
    pub capabilities: c_int,
}

pub type AudioRendererInit = Option<
    unsafe extern "C" fn(
        audioConfiguration: c_int,
        opusConfig: *const OPUS_MULTISTREAM_CONFIGURATION,
        context: *mut c_void,
        arFlags: c_int,
    ) -> c_int,
>;
pub type AudioRendererStart = Option<unsafe extern "C" fn()>;
pub type AudioRendererStop = Option<unsafe extern "C" fn()>;
pub type AudioRendererCleanup = Option<unsafe extern "C" fn()>;
pub type AudioRendererDecodeAndPlaySample =
    Option<unsafe extern "C" fn(sampleData: *mut c_char, sampleLength: c_int)>;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AUDIO_RENDERER_CALLBACKS {
    pub init: AudioRendererInit,
    pub start: AudioRendererStart,
    pub stop: AudioRendererStop,
    pub cleanup: AudioRendererCleanup,
    pub decodeAndPlaySample: AudioRendererDecodeAndPlaySample,
    pub capabilities: c_int,
}

pub type ConnListenerStageStarting = Option<unsafe extern "C" fn(stage: c_int)>;
pub type ConnListenerStageComplete = Option<unsafe extern "C" fn(stage: c_int)>;
pub type ConnListenerStageFailed = Option<unsafe extern "C" fn(stage: c_int, errorCode: c_int)>;
pub type ConnListenerConnectionStarted = Option<unsafe extern "C" fn()>;
pub type ConnListenerConnectionTerminated = Option<unsafe extern "C" fn(errorCode: c_int)>;
pub type ConnListenerLogMessage = Option<unsafe extern "C" fn(format: *const c_char, ...)>;
pub type ConnListenerRumble =
    Option<unsafe extern "C" fn(controllerNumber: c_ushort, lowFreqMotor: c_ushort, highFreqMotor: c_ushort)>;
pub type ConnListenerConnectionStatusUpdate = Option<unsafe extern "C" fn(connectionStatus: c_int)>;
pub type ConnListenerSetHdrMode = Option<unsafe extern "C" fn(hdrEnabled: bool)>;
pub type ConnListenerRumbleTriggers = Option<
    unsafe extern "C" fn(controllerNumber: u16, leftTriggerMotor: u16, rightTriggerMotor: u16),
>;
pub type ConnListenerSetMotionEventState =
    Option<unsafe extern "C" fn(controllerNumber: u16, motionType: u8, reportRateHz: u16)>;
pub type ConnListenerSetControllerLED =
    Option<unsafe extern "C" fn(controllerNumber: u16, r: u8, g: u8, b: u8)>;
pub type ConnListenerSetAdaptiveTriggers = Option<
    unsafe extern "C" fn(
        controllerNumber: u16,
        eventFlags: u8,
        typeLeft: u8,
        typeRight: u8,
        left: *mut u8,
        right: *mut u8,
    ),
>;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CONNECTION_LISTENER_CALLBACKS {
    pub stageStarting: ConnListenerStageStarting,
    pub stageComplete: ConnListenerStageComplete,
    pub stageFailed: ConnListenerStageFailed,
    pub connectionStarted: ConnListenerConnectionStarted,
    pub connectionTerminated: ConnListenerConnectionTerminated,
    pub logMessage: ConnListenerLogMessage,
    pub rumble: ConnListenerRumble,
    pub connectionStatusUpdate: ConnListenerConnectionStatusUpdate,
    pub setHdrMode: ConnListenerSetHdrMode,
    pub rumbleTriggers: ConnListenerRumbleTriggers,
    pub setMotionEventState: ConnListenerSetMotionEventState,
    pub setControllerLED: ConnListenerSetControllerLED,
    pub setAdaptiveTriggers: ConnListenerSetAdaptiveTriggers,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SERVER_INFORMATION {
    pub address: *const c_char,
    pub serverInfoAppVersion: *const c_char,
    pub serverInfoGfeVersion: *const c_char,
    pub rtspSessionUrl: *const c_char,
    pub serverCodecModeSupport: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct RTP_VIDEO_STATS {
    pub packetCountVideo: u32,
    pub packetCountFec: u32,
    pub packetCountFecRecovered: u32,
    pub packetCountFecFailed: u32,
    pub packetCountOOS: u32,
    pub packetCountInvalid: u32,
    pub packetCountFecInvalid: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct RTP_AUDIO_STATS {
    pub packetCountAudio: u32,
    pub packetCountFec: u32,
    pub packetCountFecRecovered: u32,
    pub packetCountFecFailed: u32,
    pub packetCountOOS: u32,
    pub packetCountInvalid: u32,
    pub packetCountFecInvalid: u32,
}

pub type PrismDeskLogSinkFn = Option<unsafe extern "C" fn(message: *const c_char)>;
pub type VIDEO_FRAME_HANDLE = *mut c_void;

extern "C" {
    pub fn LiGetLaunchUrlQueryParameters() -> *const c_char;
    pub fn LiInitializeStreamConfiguration(streamConfig: *mut STREAM_CONFIGURATION);
    pub fn LiInitializeVideoCallbacks(drCallbacks: *mut DECODER_RENDERER_CALLBACKS);
    pub fn LiInitializeAudioCallbacks(arCallbacks: *mut AUDIO_RENDERER_CALLBACKS);
    pub fn LiInitializeConnectionCallbacks(clCallbacks: *mut CONNECTION_LISTENER_CALLBACKS);
    pub fn LiInitializeServerInformation(serverInfo: *mut SERVER_INFORMATION);

    pub fn LiStartConnection(
        serverInfo: *mut SERVER_INFORMATION,
        streamConfig: *mut STREAM_CONFIGURATION,
        clCallbacks: *mut CONNECTION_LISTENER_CALLBACKS,
        drCallbacks: *mut DECODER_RENDERER_CALLBACKS,
        arCallbacks: *mut AUDIO_RENDERER_CALLBACKS,
        renderContext: *mut c_void,
        drFlags: c_int,
        audioContext: *mut c_void,
        arFlags: c_int,
    ) -> c_int;

    pub fn LiStopConnection();
    pub fn LiInterruptConnection();
    pub fn LiGetStageName(stage: c_int) -> *const c_char;
    pub fn LiGetEstimatedRttInfo(
        estimatedRtt: *mut u32,
        estimatedRttVariance: *mut u32,
    ) -> bool;

    pub fn LiWaitForNextVideoFrame(
        frameHandle: *mut VIDEO_FRAME_HANDLE,
        decodeUnit: *mut *mut DECODE_UNIT,
    ) -> bool;
    pub fn LiPollNextVideoFrame(
        frameHandle: *mut VIDEO_FRAME_HANDLE,
        decodeUnit: *mut *mut DECODE_UNIT,
    ) -> bool;
    pub fn LiWakeWaitForVideoFrame();
    pub fn LiCompleteVideoFrame(handle: VIDEO_FRAME_HANDLE, drStatus: c_int);

    pub fn LiSendMouseMoveEvent(deltaX: c_short, deltaY: c_short) -> c_int;
    pub fn LiSendMousePositionEvent(
        x: c_short,
        y: c_short,
        referenceWidth: c_short,
        referenceHeight: c_short,
    ) -> c_int;
    pub fn LiSendMouseButtonEvent(action: c_char, button: c_int) -> c_int;
    pub fn LiSendKeyboardEvent(keyCode: c_short, keyAction: c_char, modifiers: c_char) -> c_int;
    pub fn LiSendKeyboardEvent2(
        keyCode: c_short,
        keyAction: c_char,
        modifiers: c_char,
        flags: c_char,
    ) -> c_int;
    pub fn LiSendUtf8TextEvent(text: *const c_char, length: c_uint) -> c_int;
    pub fn LiSendScrollEvent(scrollClicks: i8) -> c_int;
    pub fn LiSendHighResScrollEvent(scrollAmount: c_short) -> c_int;
    pub fn LiSendHScrollEvent(scrollClicks: i8) -> c_int;
    pub fn LiSendHighResHScrollEvent(scrollAmount: c_short) -> c_int;

    pub fn LiGetMicroseconds() -> u64;
    pub fn LiGetMillis() -> u64;
    pub fn LiGetPendingVideoFrames() -> c_int;
    pub fn LiGetPendingAudioFrames() -> c_int;
    pub fn LiGetPendingAudioDuration() -> c_int;
    pub fn LiGetRTPVideoStats(stats: *mut RTP_VIDEO_STATS);
    pub fn LiGetRTPAudioStats(stats: *mut RTP_AUDIO_STATS);
    pub fn LiRequestIdrFrame();
    pub fn LiGetHostFeatureFlags() -> u32;

    // Our C log trampoline in csrc/limelight_bridge.c
    pub fn prismdesk_set_ml_log_sink(sink: PrismDeskLogSinkFn);
    pub fn prismdesk_get_ml_log_callback() -> ConnListenerLogMessage;
}

/// Safe helper returning `LiGetLaunchUrlQueryParameters()` as a Rust `&'static str`.
pub fn launch_url_query_parameters() -> &'static str {
    unsafe {
        let ptr = LiGetLaunchUrlQueryParameters();
        if ptr.is_null() {
            ""
        } else {
            CStr::from_ptr(ptr).to_str().unwrap_or("")
        }
    }
}

/// Safe helper returning the human-readable stage name from `LiGetStageName(stage)`.
pub fn stage_name(stage: i32) -> &'static str {
    unsafe {
        let ptr = LiGetStageName(stage);
        if ptr.is_null() {
            "unknown"
        } else {
            CStr::from_ptr(ptr).to_str().unwrap_or("unknown")
        }
    }
}

/// Safe wrapper for `LiGetEstimatedRttInfo`.
pub fn estimated_rtt_ms() -> Option<(u32, u32)> {
    let mut rtt = 0u32;
    let mut variance = 0u32;
    let ok = unsafe { LiGetEstimatedRttInfo(&mut rtt, &mut variance) };
    if ok {
        Some((rtt, variance))
    } else {
        None
    }
}

/// Safe wrapper for `LiGetPendingVideoFrames`.
pub fn pending_video_frames() -> u32 {
    unsafe { LiGetPendingVideoFrames().max(0) as u32 }
}

/// Safe wrapper for `LiGetRTPVideoStats`.
pub fn rtp_video_stats() -> RTP_VIDEO_STATS {
    let mut stats = RTP_VIDEO_STATS::default();
    unsafe {
        LiGetRTPVideoStats(&mut stats);
    }
    stats
}
