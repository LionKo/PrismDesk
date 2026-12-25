use crate::audio::WasapiLoopbackCapturer;
use crate::capture::{CaptureStatus, DxgiDesktopCapturer};
use crate::cursor::CursorSyncHub;
use crate::encoder::{EncoderConfig, HostVideoCodec, MftHardwareEncoder, Nv12ScalerScratch};
use crate::enet_server::{EnetEvent, EnetServer};
use crate::fec::{clamp_fec_percentage_for_block, encode_gamestream_rs_parity};
use crate::input::{InputEvent, MonitorBounds, MouseButton, Win32InputInjector};
use crate::ipc::{ActiveClientInfo, HostStreamTelemetry, OutgoingSessionInfo};
use crate::log_ring::HostLogRing;
use crate::stream_crypto::{
    aes128_gcm_decrypt, aes128_gcm_encrypt, control_legacy_gfe_iv, control_v2_iv,
};
use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
use core_opus::{
    OpusEncoder, OPUS_SAMPLE_RATE_48KHZ, OPUS_STEREO_5MS_PCM_LEN, OPUS_STEREO_CHANNELS,
};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::watch;

type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;

/// Moonlight/GameStream RTP & video packet framing constants (byte-for-byte parity with `Video.h`).
pub const VIDEO_RTP_PAYLOAD_TYPE: u8 = 0x00;
pub const AUDIO_RTP_PAYLOAD_TYPE: u8 = 97;
pub const RTP_FLAG_EXTENSION: u8 = 0x10;
pub const FIXED_RTP_HEADER_SIZE: usize = 12;
pub const EXTENDED_RTP_HEADER_SIZE: usize = 16;
pub const NV_VIDEO_PACKET_HEADER_SIZE: usize = 16;
pub const VIDEO_FRAME_HEADER_SIZE: usize = 8;
pub const DEFAULT_VIDEO_PACKET_SIZE: usize = 1024;
pub const MAX_SHARDS_PER_FEC_BLOCK: usize = 255;
/// Default Reed-Solomon FEC parity percentage for multi-packet frames & IDRs (matches Moonlight).
pub const DEFAULT_FEC_PERCENTAGE: u8 = 15;
/// Elevated FEC percentage automatically engaged when client reports packet loss.
pub const LOSS_ADAPTIVE_FEC_PERCENTAGE: u8 = 20;
/// Bounded UDP socket `SO_SNDBUF` (512 KB) — absorbs single IDR bursts without multi-second kernel bufferbloat.
pub const VIDEO_UDP_SNDBUF_BYTES: i32 = 512 * 1024;
/// Minimum cooldown between client-requested forced IDRs to prevent self-sustaining IDR storms.
pub const IDR_DEBOUNCE_MS: u64 = 250;

/// `NV_VIDEO_PACKET.flags` bitmask from `moonlight-common-c/src/Video.h`.
pub const FLAG_CONTAINS_PIC_DATA: u8 = 0x01;
pub const FLAG_EOF: u8 = 0x02;
pub const FLAG_SOF: u8 = 0x04;

/// `ControlStream.c` encrypted & plaintext control packet types.
pub const CTL_ENC_TYPE_STANDARD: u16 = 0x0001;
pub const CTL_ENC_TYPE_JUMBO: u16 = 0x0002;
pub const CTL_PTYPE_PERIODIC_PING: u16 = 0x0200;
pub const CTL_PTYPE_LOSS_STATS: u16 = 0x0201;
pub const CTL_PTYPE_INPUT_GEN7: u16 = 0x0206;
pub const CTL_PTYPE_INPUT_GEN5: u16 = 0x0207;
pub const CTL_PTYPE_INVALIDATE_REF_FRAMES: u16 = 0x0301;
pub const CTL_PTYPE_REQUEST_IDR_GEN7_ENC: u16 = 0x0302;
pub const CTL_PTYPE_START_A_LEGACY: u16 = 0x0305;
pub const CTL_PTYPE_START_B: u16 = 0x0307;
pub const CTL_PTYPE_LTR_FRAME_ACK: u16 = 0x0350;
pub const CTL_PTYPE_FRAME_FEC_STATUS: u16 = 0x5502;
pub const CTRL_CHANNEL_COUNT: u32 = 0x30;

/// Exact Moonlight `NV_INPUT_HEADER.magic` constants from `moonlight-common-c/src/Input.h`.
pub const KEY_DOWN_EVENT_MAGIC: u32 = 0x0000_0003;
pub const KEY_UP_EVENT_MAGIC: u32 = 0x0000_0004;
pub const MOUSE_MOVE_ABS_MAGIC: u32 = 0x0000_0005;
pub const MOUSE_MOVE_REL_MAGIC: u32 = 0x0000_0006;
pub const MOUSE_MOVE_REL_MAGIC_GEN5: u32 = 0x0000_0007;
pub const MOUSE_BUTTON_DOWN_EVENT_MAGIC_GEN5: u32 = 0x0000_0008;
pub const MOUSE_BUTTON_UP_EVENT_MAGIC_GEN5: u32 = 0x0000_0009;
pub const SCROLL_MAGIC_GEN5: u32 = 0x0000_000A;
pub const ENABLE_HAPTICS_MAGIC: u32 = 0x0000_000D;
pub const UTF8_TEXT_EVENT_MAGIC: u32 = 0x0000_0017;
pub const SS_HSCROLL_MAGIC: u32 = 0x5500_0001;
const MODIFIER_EXTENDED_BIT: u8 = 0x10;

/// Callback invoked whenever a Moonlight input event is decoded on the control channel.
pub type InputObserver = Arc<dyn Fn(InputEvent) + Send + Sync>;

/// Generates 16 uppercase hex ASCII characters suitable for `X-SS-Ping-Payload`.
pub fn generate_ss_ping_payload() -> [u8; 16] {
    let mut raw = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut raw);
    let hex_str = hex::encode_upper(raw);
    let mut out = [0u8; 16];
    out.copy_from_slice(&hex_str.as_bytes()[..16]);
    out
}

/// Generates a non-zero 32-bit `X-SS-Connect-Data` token for ENet control authentication.
pub fn generate_control_connect_data() -> u32 {
    let v = rand::thread_rng().next_u32();
    if v == 0 {
        0x5052_4953
    } else {
        v
    }
}

fn default_max_ref_frames() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamSessionConfig {
    #[serde(default)]
    pub initial_derp: bool,
    pub app_id: u32,
    pub app_title: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub packet_size: usize,
    pub codec: HostVideoCodec,
    pub hdr: bool,
    #[serde(default)]
    pub color_range_full: bool,
    #[serde(default = "default_max_ref_frames")]
    pub max_ref_frames: u32,
    pub use_virtual_display: bool,
    /// Optional explicit GDI output name (e.g. `\\.\DISPLAY28`) created by SudoVDA so DXGI
    /// captures the exact newly-mounted 2K virtual monitor even when rendered on the physical GPU.
    pub target_output_name: Option<String>,
    pub rikey: [u8; 16],
    pub rikey_id: u32,
    pub video_port: u16,
    pub control_port: u16,
    pub audio_port: u16,
    pub control_encryption_v2: bool,
    pub audio_encryption_enabled: bool,
    pub video_ping_payload: [u8; 16],
    pub audio_ping_payload: [u8; 16],
    pub control_connect_data: u32,
    /// When false (e.g. automated E2E tests), decoded input events are observed but not
    /// injected into the host OS via Win32 `SendInput`.
    pub inject_os_input: bool,
    /// When false (e.g. headless E2E tests), skips spawning live DXGI/MFT & WASAPI threads.
    pub enable_hardware_capture: bool,
}

impl Default for StreamSessionConfig {
    fn default() -> Self {
        Self {
            initial_derp: false,
            app_id: 1,
            app_title: "Desktop".to_string(),
            width: 2560,
            height: 1440,
            fps: 60,
            bitrate_kbps: 25_000,
            packet_size: DEFAULT_VIDEO_PACKET_SIZE,
            codec: HostVideoCodec::Hevc,
            hdr: false,
            color_range_full: false,
            max_ref_frames: 1,
            use_virtual_display: false,
            target_output_name: None,
            rikey: [0u8; 16],
            rikey_id: 0,
            video_port: 47998,
            control_port: 47999,
            audio_port: 48000,
            control_encryption_v2: true,
            audio_encryption_enabled: true,
            video_ping_payload: generate_ss_ping_payload(),
            audio_ping_payload: generate_ss_ping_payload(),
            control_connect_data: generate_control_connect_data(),
            inject_os_input: true,
            enable_hardware_capture: true,
        }
    }
}

/// Live telemetry counters for the active control & media session (useful for diagnostics & tests).
#[derive(Debug, Default)]
pub struct SessionTelemetry {
    #[cfg(windows)]
    pub displayed_desktop: Mutex<Option<String>>,
    // The cursor long poll advertises recovery only to the current paired controller.
    recovery_due: AtomicBool,
    recovery_offered: AtomicBool,
    pub pending_update: Mutex<Option<(String, Instant)>>,
    pub via_derp: AtomicBool,
    pub enet_peer_connected: AtomicBool,
    pub start_b_received: AtomicBool,
    pub idr_requested: AtomicBool,
    pub idr_request_count: AtomicU64,
    pub periodic_ping_count: AtomicU64,
    pub input_event_count: AtomicU64,
    pub video_peer_discovered: AtomicBool,
    pub audio_peer_discovered: AtomicBool,
    pub video_frames_sent: AtomicU64,
    pub frames_encoded: AtomicU64,
    pub frames_dropped: AtomicU64,
    pub capture_us_ema: AtomicU64,
    pub encode_us_ema: AtomicU64,
    pub capture_fps_x10: AtomicU64,
    pub effective_bitrate_kbps: AtomicU64,
    pub fec_percentage: AtomicU64,
    pub is_hardware_encoder: AtomicBool,
    pub d3d11_zero_copy: AtomicBool,
    pub color_range_full: AtomicBool,
    pub loss_events_pending: AtomicU64,
    pub latest_enet_rtt_ms: AtomicU32,
    pub enet_rtt_sample_seq: AtomicU64,
    pub encoder_name: Mutex<String>,
}

impl SessionTelemetry {
    pub fn announce_update(&self, target: String) {
        if let Ok(mut slot) = self.pending_update.lock() {
            *slot = Some((target, Instant::now()));
        }
    }

    pub fn update_target(&self) -> Option<String> {
        self.pending_update.lock().ok()?.as_ref()
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(20))
            .map(|(version, _)| version.clone())
    }

    pub fn record_capture_us(&self, us: u64) {
        let prev = self.capture_us_ema.load(Ordering::Relaxed);
        let next = if prev == 0 { us } else { (prev * 7 + us) / 8 };
        self.capture_us_ema.store(next, Ordering::Relaxed);
    }

    pub fn record_encode_us(&self, us: u64) {
        let prev = self.encode_us_ema.load(Ordering::Relaxed);
        let next = if prev == 0 { us } else { (prev * 7 + us) / 8 };
        self.encode_us_ema.store(next, Ordering::Relaxed);
    }

    pub fn to_host_stream_telemetry(&self) -> HostStreamTelemetry {
        let encoder_name = self
            .encoder_name
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        HostStreamTelemetry {
            capture_fps: (self.capture_fps_x10.load(Ordering::Relaxed) as f32) / 10.0,
            encode_ms: (self.encode_us_ema.load(Ordering::Relaxed) as f32) / 1000.0,
            capture_ms: (self.capture_us_ema.load(Ordering::Relaxed) as f32) / 1000.0,
            bitrate_kbps: self.effective_bitrate_kbps.load(Ordering::Relaxed) as u32,
            encoder_name,
            is_hardware: self.is_hardware_encoder.load(Ordering::Relaxed),
            color_range_full: self.color_range_full.load(Ordering::Relaxed),
            frames_encoded: self.frames_encoded.load(Ordering::Relaxed),
            frames_dropped: self.frames_dropped.load(Ordering::Relaxed),
            idr_requests: self.idr_request_count.load(Ordering::Relaxed),
        }
    }
}

/// Debounces client-triggered IDR requests so single packet drops cannot create an IDR storm,
/// while still permitting immediate IDRs on new peers, desktop switches, or initial frame.
#[derive(Debug, Clone)]
pub struct IdrDebounceGate {
    min_interval: Duration,
    last_idr_at: Option<Instant>,
}

impl IdrDebounceGate {
    pub fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            last_idr_at: None,
        }
    }

    fn ready(&self, now: Instant) -> bool {
        self.last_idr_at.is_none_or(|t| now.saturating_duration_since(t) >= self.min_interval)
    }

    pub fn should_emit_idr(&mut self, now: Instant, force_immediate: bool) -> bool {
        if force_immediate {
            self.last_idr_at = Some(now);
            return true;
        }
        let allowed = self.ready(now);
        if allowed {
            self.last_idr_at = Some(now);
        }
        allowed
    }
}

/// Track actual encoded output. Static desktops send keepalives and don't need
/// to produce fresh DXGI frames. A keyframe request is fulfilled only on queueing an IDR.
#[derive(Default)]
struct VideoRecovery {
    stalls: u8,
    pending: bool,
    waiting_since: Option<Instant>,
    last_output: Option<Instant>,
    last_retry: Option<Instant>,
}

impl VideoRecovery {
    fn tick(&mut self, now: Instant) -> bool {
        let output = *self.last_output.get_or_insert(now);
        if now.saturating_duration_since(output) >= Duration::from_secs(4)
            || self.waiting_since.is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_secs(4)) {
            *self = Self {
                stalls: self.stalls.saturating_add(1),
                last_output: Some(now),
                ..Self::default()
            };
            return true;
        }
        if self.last_retry.is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_secs(1)) {
            self.pending = true;
        }
        false
    }

    fn requested(&mut self, now: Instant) {
        self.pending = false;
        self.waiting_since.get_or_insert(now);
        self.last_retry = Some(now);
    }

    fn queued(&mut self, now: Instant, idr: bool) {
        self.last_output = Some(now);
        if idr {
            self.stalls = 0;
            self.waiting_since = None;
            self.last_retry = None;
        }
    }
}

/// RAII host sleep/display-off prevention during active streaming sessions.
struct StreamWakeLock;

impl StreamWakeLock {
    fn acquire() -> Self {
        #[cfg(windows)]
        unsafe {
            use windows::Win32::System::Power::{
                SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
            };
            let _ =
                SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        }
        Self
    }
}

impl Drop for StreamWakeLock {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS};
            let _ = SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

/// Sliding-window DXGI failure circuit breaker:
/// If DXGI fails 3 times within 10s (outside a 2s post-reopen grace period), falls back to
/// reusable single-output GDI capture and probes DXGI recovery every 15s.
#[derive(Debug, Clone)]
pub(crate) struct DxgiRecoveryTracker {
    failure_times: std::collections::VecDeque<Instant>,
    grace_until: Option<Instant>,
    gdi_fallback: bool,
    next_dxgi_probe: Option<Instant>,
}

impl Default for DxgiRecoveryTracker {
    fn default() -> Self {
        Self {
            failure_times: std::collections::VecDeque::new(),
            grace_until: None,
            gdi_fallback: false,
            next_dxgi_probe: None,
        }
    }
}

impl DxgiRecoveryTracker {
    const FAILURE_WINDOW: Duration = Duration::from_secs(10);
    const MAX_FAILURES_IN_WINDOW: usize = 3;
    const REOPEN_GRACE: Duration = Duration::from_secs(2);
    const DXGI_PROBE_INTERVAL: Duration = Duration::from_secs(15);

    pub(crate) fn in_gdi_fallback(&self) -> bool {
        self.gdi_fallback
    }

    pub(crate) fn on_dxgi_reopened(&mut self, now: Instant) {
        self.grace_until = Some(now + Self::REOPEN_GRACE);
        self.gdi_fallback = false;
        self.next_dxgi_probe = None;
    }

    pub(crate) fn on_dxgi_frame(&mut self) {
        self.grace_until = None;
        self.failure_times.clear();
        self.gdi_fallback = false;
        self.next_dxgi_probe = None;
    }

    /// Records a DXGI open/capture failure. Returns `true` when the circuit breaker trips into
    /// GDI fallback mode.
    pub(crate) fn record_dxgi_failure(&mut self, now: Instant) -> bool {
        if self.gdi_fallback {
            return true;
        }
        while let Some(&front) = self.failure_times.front() {
            if now.saturating_duration_since(front) > Self::FAILURE_WINDOW {
                self.failure_times.pop_front();
            } else {
                break;
            }
        }
        self.failure_times.push_back(now);
        let in_grace = self.grace_until.is_some_and(|g| now < g);
        if !in_grace && self.failure_times.len() >= Self::MAX_FAILURES_IN_WINDOW {
            self.gdi_fallback = true;
            self.next_dxgi_probe = Some(now + Self::DXGI_PROBE_INTERVAL);
            return true;
        }
        false
    }

    pub(crate) fn should_probe_dxgi(&mut self, now: Instant) -> bool {
        if !self.gdi_fallback {
            return false;
        }
        if self.next_dxgi_probe.is_none_or(|t| now >= t) {
            self.next_dxgi_probe = Some(now + Self::DXGI_PROBE_INTERVAL);
            true
        } else {
            false
        }
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Tracks consecutive MFT encode failures so broken hardware MFTs are blacklisted immediately
/// rather than spinning in a 4s stall loop.
#[derive(Debug, Default)]
pub(crate) struct EncoderFailureTracker {
    has_produced_frame: bool,
    consecutive_errors: u8,
}

impl EncoderFailureTracker {
    pub(crate) fn on_new_encoder(&mut self) {
        self.has_produced_frame = false;
        self.consecutive_errors = 0;
    }

    pub(crate) fn on_success(&mut self, produced_frames: usize) {
        self.consecutive_errors = 0;
        if produced_frames > 0 {
            self.has_produced_frame = true;
        }
    }

    /// Returns `true` when the active MFT should be blacklisted and replaced immediately.
    pub(crate) fn on_error(&mut self) -> bool {
        self.consecutive_errors = self.consecutive_errors.saturating_add(1);
        let threshold = if self.has_produced_frame { 3 } else { 2 };
        self.consecutive_errors >= threshold
    }
}

/// 20-sample congestion-resistant baseline RTT tracker.
/// Immediately adopts lower RTTs, and only drifts baseline upward slowly when the recent
/// half-window floor stops climbing (preventing bufferbloat queues from polluting baseline).
#[derive(Debug, Clone)]
pub struct RttBaselineTracker {
    window: VecDeque<u32>,
    baseline_ms: Option<u32>,
}

impl Default for RttBaselineTracker {
    fn default() -> Self {
        Self {
            window: VecDeque::with_capacity(20),
            baseline_ms: None,
        }
    }
}

impl RttBaselineTracker {
    const WINDOW_SAMPLES: usize = 20;

    /// Records a new RTT sample (ms) and returns the estimated queuing excess delay (`rtt - baseline`).
    pub fn record(&mut self, rtt_ms: u32) -> u32 {
        let clamped = rtt_ms.clamp(1, 10_000);
        if self.window.len() >= Self::WINDOW_SAMPLES {
            self.window.pop_front();
        }
        self.window.push_back(clamped);

        match self.baseline_ms {
            None => {
                self.baseline_ms = Some(clamped);
            }
            Some(base) if clamped < base => {
                self.baseline_ms = Some(clamped);
            }
            Some(base) if self.window.len() == Self::WINDOW_SAMPLES => {
                let half = Self::WINDOW_SAMPLES / 2;
                let older_min = self.window.iter().take(half).copied().min().unwrap_or(base);
                let recent_min = self.window.iter().skip(half).copied().min().unwrap_or(base);
                // Only drift baseline up if the floor is stable (not still climbing from congestion).
                if recent_min <= older_min.saturating_add(10) && recent_min > base {
                    let step = ((recent_min - base) / 2).clamp(1, 50);
                    self.baseline_ms = Some(base.saturating_add(step));
                }
            }
            _ => {}
        }

        let baseline = self.baseline_ms.unwrap_or(clamped);
        clamped.saturating_sub(baseline)
    }

    pub fn baseline_ms(&self) -> Option<u32> {
        self.baseline_ms
    }
}

/// Dynamic bitrate, FEC & congestion-adaptive FPS controller driven by both client packet loss
/// (`CTL_PTYPE_LOSS_STATS` / `CTL_PTYPE_FRAME_FEC_STATUS`) and ENet RTT excess queuing delay.
#[derive(Debug, Clone)]
pub struct AdaptiveBitrateController {
    configured_kbps: u32,
    ceiling_kbps: u32,
    recovering_route: bool,
    current_kbps: u32,
    fec_percentage: u8,
    last_loss_at: Option<Instant>,
    last_step_at: Instant,
    // Dual-loop RTT excess delay & motion-gated ramp state:
    rtt_baseline: RttBaselineTracker,
    configured_fps: u32,
    effective_fps: u32,
    fps_before_congestion: Option<u32>,
    consecutive_high_excess: u8,
    consecutive_severe_excess: u8,
    consecutive_clean_rtt: u8,
    restore_guard_samples: u8,
    last_delay_step_at: Instant,
    motion_window_start: Instant,
    active_frames_in_window: u32,
    recent_active_frames: u32,
}

impl AdaptiveBitrateController {
    pub fn new(configured_kbps: u32, now: Instant) -> Self {
        Self::with_fps(configured_kbps, 60, now)
    }

    pub fn with_fps(configured_kbps: u32, configured_fps: u32, now: Instant) -> Self {
        let clamped = configured_kbps.clamp(500, 150_000);
        let fps = configured_fps.clamp(15, 240);
        Self {
            configured_kbps: clamped,
            ceiling_kbps: clamped,
            recovering_route: false,
            current_kbps: clamped,
            fec_percentage: DEFAULT_FEC_PERCENTAGE,
            last_loss_at: None,
            last_step_at: now,
            rtt_baseline: RttBaselineTracker::default(),
            configured_fps: fps,
            effective_fps: fps,
            fps_before_congestion: None,
            consecutive_high_excess: 0,
            consecutive_severe_excess: 0,
            consecutive_clean_rtt: 0,
            restore_guard_samples: 0,
            last_delay_step_at: now - Duration::from_secs(5),
            motion_window_start: now,
            active_frames_in_window: 0,
            recent_active_frames: 0,
        }
    }

    pub fn current_kbps(&self) -> u32 {
        self.current_kbps
    }

    pub fn effective_fps(&self) -> u32 {
        self.effective_fps
    }

    /// Records a real captured desktop frame (excluding static refine/keepalive) for motion-gated ABR.
    pub fn record_active_frame(&mut self, now: Instant) {
        if now.saturating_duration_since(self.motion_window_start) >= Duration::from_secs(3) {
            self.recent_active_frames = self.active_frames_in_window;
            self.active_frames_in_window = 0;
            self.motion_window_start = now;
        }
        self.active_frames_in_window = self.active_frames_in_window.saturating_add(1);
    }

    pub fn has_recent_motion(&self, now: Instant) -> bool {
        if now.saturating_duration_since(self.motion_window_start) >= Duration::from_secs(6) {
            return false;
        }
        self.active_frames_in_window >= 6 || self.recent_active_frames >= 6
    }

    /// Preserve the negotiated target, including manual low-rate settings.
    /// This ceiling applies only while the client confirms a public DERP path.
    fn set_derp(&mut self, relayed: bool, now: Instant) {
        let ceiling = if relayed { self.configured_kbps.min(12_000) } else { self.configured_kbps };
        if ceiling != self.ceiling_kbps {
            self.recovering_route = ceiling > self.ceiling_kbps;
            self.ceiling_kbps = ceiling;
            self.current_kbps = self.current_kbps.min(ceiling);
            self.last_step_at = now;
        }
    }

    pub fn fec_percentage(&self) -> u8 {
        self.fec_percentage
    }

    fn floor_kbps(&self) -> u32 {
        (self.ceiling_kbps / 4).max(2_000).min(self.current_kbps)
    }

    /// Reacts to an ENet RTT sample (ms) to catch bufferbloat before packet loss occurs.
    /// Applies bitrate-first reduction with single-spike immunity, falling back to temporary FPS
    /// reduction with restore-guard anti-oscillation only under sustained severe queuing delay.
    pub fn on_rtt_sample(&mut self, rtt_ms: u32, now: Instant) -> (Option<u32>, Option<u32>) {
        let excess = self.rtt_baseline.record(rtt_ms);
        let mut bitrate_changed = None;
        let mut fps_changed = None;

        // If inside restore guard window and congestion returns, roll back and cap recovery at 75%.
        if self.restore_guard_samples > 0 {
            if excess >= 200 {
                self.restore_guard_samples = 0;
                let reduced_fps = ((self.effective_fps as u32 * 3) / 4).max(15);
                if reduced_fps < self.effective_fps {
                    self.effective_fps = reduced_fps;
                    self.fps_before_congestion = Some(reduced_fps);
                    fps_changed = Some(self.effective_fps);
                }
            } else {
                self.restore_guard_samples -= 1;
            }
        }

        if excess >= 120 {
            self.consecutive_high_excess = self.consecutive_high_excess.saturating_add(1);
            self.consecutive_clean_rtt = 0;
            if excess >= 250 {
                self.consecutive_severe_excess = self.consecutive_severe_excess.saturating_add(1);
            } else {
                self.consecutive_severe_excess = 0;
            }

            // Require >=2 consecutive bad samples (ignore single-packet Wi-Fi/jitter spikes).
            if self.consecutive_high_excess >= 2
                && now.saturating_duration_since(self.last_delay_step_at)
                    >= Duration::from_millis(1200)
            {
                self.recovering_route = false;
                self.last_loss_at = Some(now);
                self.last_delay_step_at = now;
                let scale_pct: u64 = if excess >= 400 {
                    65
                } else if excess >= 220 {
                    80
                } else {
                    90
                };
                let floor = self.floor_kbps();
                let next = ((self.current_kbps as u64 * scale_pct) / 100) as u32;
                let clamped = next.max(floor);
                if clamped < self.current_kbps {
                    self.current_kbps = clamped;
                    self.last_step_at = now;
                    bitrate_changed = Some(self.current_kbps);
                }

                // Bitrate-first rule: only drop FPS when bitrate is near floor or extreme excess (>=600ms).
                let near_floor = self.current_kbps <= (floor.saturating_mul(110) / 100);
                let should_drop_fps = (near_floor && self.consecutive_severe_excess >= 3)
                    || (excess >= 600 && self.consecutive_high_excess >= 2);
                if should_drop_fps && self.effective_fps > 15 {
                    self.fps_before_congestion.get_or_insert(self.effective_fps);
                    let next_fps = ((self.effective_fps * 4) / 5).max(15);
                    if next_fps < self.effective_fps {
                        self.effective_fps = next_fps;
                        fps_changed = Some(self.effective_fps);
                    }
                }
            }
        } else {
            self.consecutive_high_excess = 0;
            self.consecutive_severe_excess = 0;
            if excess < 40 {
                self.consecutive_clean_rtt = self.consecutive_clean_rtt.saturating_add(1);
                if self.consecutive_clean_rtt >= 2 && self.effective_fps < self.configured_fps {
                    let target = self
                        .fps_before_congestion
                        .take()
                        .unwrap_or(self.configured_fps)
                        .min(self.configured_fps);
                    if target > self.effective_fps {
                        self.effective_fps = target;
                        self.restore_guard_samples = 5;
                        fps_changed = Some(self.effective_fps);
                    } else if self.effective_fps < self.configured_fps {
                        let next_fps = (self.effective_fps + 15).min(self.configured_fps);
                        self.effective_fps = next_fps;
                        self.restore_guard_samples = 5;
                        fps_changed = Some(self.effective_fps);
                    }
                    self.consecutive_clean_rtt = 0;
                }
            } else {
                self.consecutive_clean_rtt = 0;
            }
        }

        (bitrate_changed, fps_changed)
    }

    /// Reacts to a client packet-loss or FEC-recovery signal: bumps FEC immediately and steps
    /// bitrate down by 20% (at most once per 500ms) down to 25% of configured bitrate.
    pub fn on_loss(&mut self, now: Instant) -> Option<u32> {
        self.recovering_route = false;
        self.last_loss_at = Some(now);
        self.fec_percentage = LOSS_ADAPTIVE_FEC_PERCENTAGE;
        if now.saturating_duration_since(self.last_step_at) < Duration::from_millis(500) {
            return None;
        }
        let floor_kbps = self.floor_kbps();
        let next = ((self.current_kbps as u64 * 80) / 100) as u32;
        let next_clamped = next.max(floor_kbps);
        self.last_step_at = now;
        if next_clamped != self.current_kbps {
            self.current_kbps = next_clamped;
            Some(self.current_kbps)
        } else {
            None
        }
    }

    /// Motion-gated bitrate recovery used in the live video loop: prevents silently inflating
    /// bitrate on a completely static desktop (while still permitting immediate DERP->Direct ramp).
    pub fn tick_clean_gated(&mut self, now: Instant) -> Option<u32> {
        if !self.recovering_route && !self.has_recent_motion(now) {
            // Still restore default FEC after 6s of clean transmission even on static screens.
            let since_loss = self
                .last_loss_at
                .map(|t| now.saturating_duration_since(t))
                .unwrap_or(Duration::from_secs(60));
            if since_loss >= Duration::from_secs(6) {
                self.fec_percentage = DEFAULT_FEC_PERCENTAGE;
            }
            return None;
        }
        self.tick_clean(now)
    }

    /// Smoothly ramps bitrate back up (+10% every 2s of clean transmission) and restores default FEC.
    pub fn tick_clean(&mut self, now: Instant) -> Option<u32> {
        let since_loss = self
            .last_loss_at
            .map(|t| now.saturating_duration_since(t))
            .unwrap_or(Duration::from_secs(60));
        if since_loss < Duration::from_secs(2) {
            return None;
        }
        let interval = if self.recovering_route { 1 } else { 2 };
        if now.saturating_duration_since(self.last_step_at) < Duration::from_secs(interval) {
            return None;
        }
        self.last_step_at = now;
        if since_loss >= Duration::from_secs(6) {
            self.fec_percentage = DEFAULT_FEC_PERCENTAGE;
        }
        if self.current_kbps < self.ceiling_kbps {
            let percent = if self.recovering_route { 150 } else { 110 };
            let next = (self.current_kbps * percent / 100).max(self.current_kbps + 500);
            self.current_kbps = next.min(self.ceiling_kbps);
            self.recovering_route &= self.current_kbps < self.ceiling_kbps;
            return Some(self.current_kbps);
        }
        None
    }
}

/// Pacing & static-to-active transition state machine for the host capture/encode loop.
///
/// Prevents:
/// - 120/144/240Hz DWM bursts from exceeding `target_fps` (coalescing excess frames cleanly).
/// - Final post-minimize frame from getting stuck in an async MFT when desktop turns static
///   (triggers 2 fast settle drains).
/// - Blurry post-scroll text on low-bitrate links (optional bounded <=30fps static refinement
///   followed by ultra-low-frequency 1500ms keepalive to save idle power & DERP bandwidth).
#[derive(Debug, Clone)]
pub struct CapturePacer {
    frame_interval: Duration,
    keepalive_interval: Duration,
    last_encoded_at: Option<Instant>,
    settle_drains_remaining: u8,
    static_refine_budget: u16,
    static_refine_remaining: u16,
    static_refine_started_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaticStepAction {
    Idle,
    DrainMftOnly,
    EncodeKeepalive,
}

impl CapturePacer {
    pub fn new(target_fps: u32) -> Self {
        let fps = target_fps.clamp(15, 240);
        Self {
            frame_interval: Duration::from_micros(1_000_000 / (fps as u64)),
            keepalive_interval: Duration::from_millis(200),
            last_encoded_at: None,
            settle_drains_remaining: 0,
            static_refine_budget: 0,
            static_refine_remaining: 0,
            static_refine_started_at: None,
        }
    }

    /// Enables bounded static-screen progressive refinement (re-encoding the cached last frame at
    /// <=30fps for `refine_budget` frames after 100ms of stillness so compressed text converges
    /// crisp, then dropping to 1500ms ultra-low-frequency keepalive).
    pub fn with_static_refine(target_fps: u32, refine_budget: u16) -> Self {
        let mut p = Self::new(target_fps);
        p.static_refine_budget = refine_budget;
        p.keepalive_interval = Duration::from_millis(1500);
        p
    }

    pub fn set_target_fps(&mut self, target_fps: u32) {
        let fps = target_fps.clamp(15, 240);
        self.frame_interval = Duration::from_micros(1_000_000 / (fps as u64));
    }

    pub fn acquire_timeout_ms(&self) -> u32 {
        (self.frame_interval.as_millis() as u32).clamp(4, 16)
    }

    /// Returns `Some(wait_duration)` if the capture loop is ahead of `target_fps` pacing and
    /// should wait/coalesce before encoding the next live frame.
    pub fn pace_delay(&self, now: Instant) -> Option<Duration> {
        let last = self.last_encoded_at?;
        let elapsed = now.saturating_duration_since(last);
        // Allow small 15% jitter tolerance so 60Hz VSync frames aligned to ~16.6ms never skip.
        let min_gap = self.frame_interval.mul_f32(0.85);
        if elapsed < min_gap {
            Some(min_gap - elapsed)
        } else {
            None
        }
    }

    /// Marks that a real captured desktop frame was submitted to the encoder.
    pub fn mark_active_frame_encoded(&mut self, now: Instant) {
        self.last_encoded_at = Some(now);
        // Schedule up to 2 immediate settle checks if the screen turns static right after this frame
        // (e.g. immediately after minimizing an app back to desktop).
        self.settle_drains_remaining = 2;
        self.static_refine_remaining = self.static_refine_budget;
        self.static_refine_started_at = Some(now);
    }

    /// Marks that a static keepalive or refinement frame was emitted.
    pub fn mark_keepalive_encoded(&mut self, now: Instant) {
        self.last_encoded_at = Some(now);
        self.settle_drains_remaining = 0;
    }

    /// Decides what to do when DXGI returns `Timeout` or `PureCursor` (static desktop).
    pub fn on_static_tick(
        &mut self,
        now: Instant,
        stream_start: Instant,
        idr_pending: bool,
        mft_in_flight: usize,
    ) -> StaticStepAction {
        if idr_pending {
            self.settle_drains_remaining = 0;
            return StaticStepAction::EncodeKeepalive;
        }
        if self.settle_drains_remaining > 0 && mft_in_flight > 0 {
            self.settle_drains_remaining -= 1;
            return StaticStepAction::DrainMftOnly;
        }
        // Bounded static refinement phase: wait 100ms after last active frame, then emit up to
        // `static_refine_budget` frames at <=30fps (respecting QoS FPS) to crisp up static text.
        if self.static_refine_remaining > 0 {
            let static_age = self
                .static_refine_started_at
                .map(|t| now.saturating_duration_since(t))
                .unwrap_or_default();
            if static_age >= Duration::from_millis(100) {
                let refine_interval = self.frame_interval.max(Duration::from_millis(33));
                let refine_due = self
                    .last_encoded_at
                    .map(|t| now.saturating_duration_since(t) >= refine_interval)
                    .unwrap_or(true);
                if refine_due {
                    self.static_refine_remaining -= 1;
                    return StaticStepAction::EncodeKeepalive;
                }
            }
            return StaticStepAction::Idle;
        }
        let keepalive_due = self
            .last_encoded_at
            .map(|t| now.saturating_duration_since(t) >= self.keepalive_interval)
            .unwrap_or_else(|| now.saturating_duration_since(stream_start) >= Duration::from_millis(120));
        if keepalive_due {
            StaticStepAction::EncodeKeepalive
        } else {
            StaticStepAction::Idle
        }
    }
}

/// Parses Moonlight `CTL_PTYPE_LOSS_STATS` (0x0201) or `CTL_PTYPE_FRAME_FEC_STATUS` (0x5502)
/// payload and returns `true` when packet loss or FEC recovery was reported by the client.
pub fn control_packet_indicates_loss(packet_type: u16, payload: &[u8]) -> bool {
    match packet_type {
        // NV_LOSS_STATS: u32 LE count of lost packets in the last window (bytes 0..4)
        CTL_PTYPE_LOSS_STATS if payload.len() >= 4 => {
            let lost = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
            lost > 0
        }
        // SS_FRAME_FEC_STATUS (Video.h:58-70, big-endian):
        // bytes 8..10: missingPacketsBeforeHighestReceived
        // bytes 10..12: totalDataPackets, 14..16: receivedDataPackets
        CTL_PTYPE_FRAME_FEC_STATUS if payload.len() >= 18 => {
            let missing = u16::from_be_bytes([payload[8], payload[9]]);
            let total_data = u16::from_be_bytes([payload[10], payload[11]]);
            let recv_data = u16::from_be_bytes([payload[14], payload[15]]);
            missing > 0 || recv_data < total_data
        }
        _ => false,
    }
}

// Moonlight reports both recoveries and dropped frames. Tolerate one repaired
// data packet in isolation, but react to sustained repairs or any larger loss.
#[derive(Default)]
struct FecLossFilter {
    last_repair: Option<Instant>,
}

impl FecLossFilter {
    fn needs_backoff(&mut self, payload: &[u8], now: Instant) -> bool {
        if !control_packet_indicates_loss(CTL_PTYPE_FRAME_FEC_STATUS, payload) {
            return false;
        }
        let total = u16::from_be_bytes([payload[10], payload[11]]);
        let received = u16::from_be_bytes([payload[14], payload[15]]);
        let parity = u16::from_be_bytes([payload[16], payload[17]]);
        if total.checked_sub(received) != Some(1) || parity == 0 {
            return true;
        }
        self.last_repair.replace(now).is_some_and(|previous| {
            now.saturating_duration_since(previous) <= Duration::from_millis(500)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedControlMessage {
    pub packet_type: u16,
    pub payload: Vec<u8>,
    pub was_encrypted: bool,
}

/// Decodes a Moonlight ENet control packet (encrypted `0x0001`/`0x0002` or plaintext V1).
///
/// Supports both Sunshine `SS_ENC_CONTROL_V2` (12-byte GCM IV) and legacy Nvidia GFE (16-byte GCM IV).
pub fn decode_control_packet(
    raw: &[u8],
    rikey: &[u8; 16],
    prefer_v2_iv: bool,
) -> Option<DecodedControlMessage> {
    if raw.len() < 2 {
        return None;
    }
    let header_type = u16::from_le_bytes([raw[0], raw[1]]);

    match header_type {
        CTL_ENC_TYPE_STANDARD => {
            // NVCTL_ENCRYPTED_PACKET_HEADER: type(2) + length(2) + seq(4) + tag(16) + ciphertext(>=4)
            if raw.len() < 28 {
                return None;
            }
            let enc_len = u16::from_le_bytes([raw[2], raw[3]]) as usize;
            let expected_total = 4usize.checked_add(enc_len)?;
            if raw.len() < expected_total || enc_len < 4 + 16 + 4 {
                return None;
            }
            let seq = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
            let mut tag = [0u8; 16];
            tag.copy_from_slice(&raw[8..24]);
            let ct = &raw[24..expected_total];

            let plaintext = decrypt_control_with_fallback(rikey, seq, &tag, ct, prefer_v2_iv)?;
            if plaintext.len() < 4 {
                return None;
            }
            let ptype = u16::from_le_bytes([plaintext[0], plaintext[1]]);
            let paylen = u16::from_le_bytes([plaintext[2], plaintext[3]]) as usize;
            let end = 4usize.checked_add(paylen)?;
            if end > plaintext.len() {
                return None;
            }
            Some(DecodedControlMessage {
                packet_type: ptype,
                payload: plaintext[4..end].to_vec(),
                was_encrypted: true,
            })
        }
        CTL_ENC_TYPE_JUMBO => {
            // NVCTL_ENCRYPTED_PACKET_HEADER_JUMBO: type(2) + length(4) + seq(4) + tag(16) + ciphertext(>=2)
            if raw.len() < 28 {
                return None;
            }
            let enc_len = u32::from_le_bytes([raw[2], raw[3], raw[4], raw[5]]) as usize;
            let expected_total = 6usize.checked_add(enc_len)?;
            if raw.len() < expected_total || enc_len < 4 + 16 + 2 {
                return None;
            }
            let seq = u32::from_le_bytes([raw[6], raw[7], raw[8], raw[9]]);
            let mut tag = [0u8; 16];
            tag.copy_from_slice(&raw[10..26]);
            let ct = &raw[26..expected_total];

            let plaintext = decrypt_control_with_fallback(rikey, seq, &tag, ct, prefer_v2_iv)?;
            if plaintext.len() < 2 {
                return None;
            }
            let ptype = u16::from_le_bytes([plaintext[0], plaintext[1]]);
            Some(DecodedControlMessage {
                packet_type: ptype,
                payload: plaintext[2..].to_vec(),
                was_encrypted: true,
            })
        }
        _ => Some(DecodedControlMessage {
            packet_type: header_type,
            payload: raw[2..].to_vec(),
            was_encrypted: false,
        }),
    }
}

fn decrypt_control_with_fallback(
    rikey: &[u8; 16],
    seq: u32,
    tag: &[u8; 16],
    ct: &[u8],
    prefer_v2_iv: bool,
) -> Option<Vec<u8>> {
    let iv12 = control_v2_iv(seq, true);
    let iv16 = control_legacy_gfe_iv(seq);
    if prefer_v2_iv {
        aes128_gcm_decrypt(rikey, &iv12, tag, ct)
            .or_else(|| aes128_gcm_decrypt(rikey, &iv16, tag, ct))
    } else {
        aes128_gcm_decrypt(rikey, &iv16, tag, ct)
            .or_else(|| aes128_gcm_decrypt(rikey, &iv12, tag, ct))
    }
}

/// Encodes a host-to-client encrypted `NVCTL_ENCRYPTED_PACKET_HEADER` (type `0x0001`).
pub fn encode_encrypted_control_packet(
    rikey: &[u8; 16],
    seq: u32,
    packet_type: u16,
    payload: &[u8],
    use_v2_iv: bool,
) -> Vec<u8> {
    let mut plaintext = Vec::with_capacity(4 + payload.len());
    plaintext.extend_from_slice(&packet_type.to_le_bytes());
    plaintext.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    plaintext.extend_from_slice(payload);

    let (ct, tag) = if use_v2_iv {
        let iv = control_v2_iv(seq, false);
        aes128_gcm_encrypt(rikey, &iv, &plaintext)
    } else {
        let iv = control_legacy_gfe_iv(seq);
        aes128_gcm_encrypt(rikey, &iv, &plaintext)
    };

    let enc_len = (4 + 16 + ct.len()) as u16;
    let mut out = Vec::with_capacity(8 + 16 + ct.len());
    out.extend_from_slice(&CTL_ENC_TYPE_STANDARD.to_le_bytes());
    out.extend_from_slice(&enc_len.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&tag);
    out.extend_from_slice(&ct);
    out
}

/// Builds Moonlight-compatible `RTP_PACKET` (16B with `FLAG_EXTENSION`) + `NV_VIDEO_PACKET` (16B)
/// + 8-byte `FRAME_HEADER` + Annex-B bitstream packets matching `RtpVideoQueue.c` & `VideoDepacketizer.c`
/// byte-for-byte for Gen7 (`7.1.415..7.1.446`, including `7.1.431.-1`).
///
/// - `frame_index` MUST be >= 1 and monotonically increasing.
/// - `start_seq` is the RTP sequence number (monotonically increasing across frames).
/// - `stream_packet_index` is the 24-bit monotonic stream packet counter across frames.
pub fn packetize_video_frame(
    frame_index: u32,
    is_idr: bool,
    start_seq: &mut u16,
    stream_packet_index: &mut u32,
    timestamp_90khz: u32,
    packet_size: usize,
    annex_b: &[u8],
) -> Vec<Vec<u8>> {
    packetize_video_frame_ex(
        frame_index,
        is_idr,
        start_seq,
        stream_packet_index,
        timestamp_90khz,
        packet_size,
        annex_b,
        0,
        0,
    )
}

/// Extended Gen7 Moonlight video packetizer supporting:
/// - `host_processing_latency_100us`: real host capture-to-encode latency in 0.1ms units (clamped to `0xFFFE`)
///   embedded into 8-byte `FRAME_HEADER[1..3]` and parsed by `moonlight-common-c` `VideoDepacketizer.c:994`.
/// - `fec_percentage`: Moonlight GF(2^8) Reed-Solomon parity percentage (`0..=50`); automatically clamped
///   per block so `data_shards + parity_shards <= 255` (`RtpVideoQueue.c` limit).
#[allow(clippy::too_many_arguments)]
pub fn packetize_video_frame_ex(
    frame_index: u32,
    is_idr: bool,
    start_seq: &mut u16,
    stream_packet_index: &mut u32,
    timestamp_90khz: u32,
    packet_size: usize,
    annex_b: &[u8],
    host_processing_latency_100us: u16,
    fec_percentage: u8,
) -> Vec<Vec<u8>> {
    // packet_size is the payload size after the 16-byte extended RTP header (i.e. NV_VIDEO_PACKET + data)
    let aligned_pkt_size = (packet_size.max(64) / 16) * 16;
    let receive_size = EXTENDED_RTP_HEADER_SIZE + aligned_pkt_size;
    let max_data_per_pkt = aligned_pkt_size - NV_VIDEO_PACKET_HEADER_SIZE;

    let total_payload_len = VIDEO_FRAME_HEADER_SIZE + annex_b.len();
    let last_rem = total_payload_len % max_data_per_pkt;
    let last_pkt_payload_len = if last_rem == 0 {
        max_data_per_pkt
    } else {
        last_rem
    };

    // Build 8-byte Gen7 [7.1.415, 7.1.446) FRAME_HEADER + Annex-B bitstream
    // Byte 0: 0x01 (8-byte header marker)
    // Bytes 1..3: hostProcessingLatency (LE u16, 0.1ms units, clamped <= 0xFFFE)
    // Byte 3: frameType (2 = IDR, 1 = normal P-frame)
    // Bytes 4..6: lastPacketPayloadLength (LE u16)
    // Bytes 6..8: reserved (0x00, 0x00)
    let clamped_host_lat = host_processing_latency_100us.min(0xFFFE);
    let mut frame_buf = Vec::with_capacity(total_payload_len);
    frame_buf.push(0x01);
    frame_buf.extend_from_slice(&clamped_host_lat.to_le_bytes());
    frame_buf.push(if is_idr { 2 } else { 1 });
    frame_buf.extend_from_slice(&(last_pkt_payload_len as u16).to_le_bytes());
    frame_buf.extend_from_slice(&[0u8, 0u8]);
    frame_buf.extend_from_slice(annex_b);

    let all_chunks: Vec<&[u8]> = frame_buf.chunks(max_data_per_pkt).collect();
    if all_chunks.is_empty() {
        return Vec::new();
    }

    // Keep each FEC block <= 200 data shards when FEC is enabled so data + parity <= 255.
    let target_block_max = if fec_percentage > 0 { 200 } else { MAX_SHARDS_PER_FEC_BLOCK };
    let total_blocks = all_chunks.len().div_ceil(target_block_max).clamp(1, 4);
    let last_block_idx = (total_blocks.saturating_sub(1)) as u8;
    let shards_per_block = all_chunks.len().div_ceil(total_blocks).min(1023);

    let mut packets = Vec::with_capacity(all_chunks.len() + all_chunks.len() / 4 + 4);

    for (block_idx, block_chunks) in all_chunks.chunks(shards_per_block).take(4).enumerate() {
        let nr_data_shards = block_chunks.len().min(1023);
        let cur_block_idx = (block_idx as u8).min(last_block_idx);
        let multi_fec_blocks = ((last_block_idx << 2) | cur_block_idx) << 4;

        // Enable RS FEC parity on IDRs and all multi-packet frames (>= 2 shards) when requested.
        let (eff_fec_pct, nr_parity_shards) =
            if fec_percentage > 0 && (is_idr || nr_data_shards >= 2) {
                clamp_fec_percentage_for_block(nr_data_shards, fec_percentage)
            } else {
                (0, 0)
            };

        let block_start_pkt_idx = packets.len();
        for (shard_idx, chunk) in block_chunks.iter().enumerate() {
            let mut flags = FLAG_CONTAINS_PIC_DATA;
            if shard_idx == 0 {
                flags |= FLAG_SOF;
            }
            if shard_idx + 1 == nr_data_shards {
                flags |= FLAG_EOF;
            }

            let seq = *start_seq;
            *start_seq = start_seq.wrapping_add(1);

            let spi = *stream_packet_index & 0x00FF_FFFF;
            *stream_packet_index = stream_packet_index.wrapping_add(1) & 0x00FF_FFFF;

            // fecInfo layout (RtpVideoQueue.c:709-711):
            // bits 22..31: bufferDataPackets (10 bits)
            // bits 12..21: fecIndex / shard index within block (10 bits)
            // bits  4..11: fecPercentage (8 bits)
            let fec_info: u32 = ((nr_data_shards as u32 & 0x3FF) << 22)
                | ((shard_idx as u32 & 0x3FF) << 12)
                | ((eff_fec_pct as u32 & 0xFF) << 4);

            let mut pkt =
                Vec::with_capacity(EXTENDED_RTP_HEADER_SIZE + NV_VIDEO_PACKET_HEADER_SIZE + chunk.len());
            // 16-byte RTP header with FLAG_EXTENSION (0x10) set
            pkt.push(0x80 | RTP_FLAG_EXTENSION); // V=2, X=1 -> 0x90
            pkt.push(VIDEO_RTP_PAYLOAD_TYPE);
            pkt.extend_from_slice(&seq.to_be_bytes());
            pkt.extend_from_slice(&timestamp_90khz.to_be_bytes());
            pkt.extend_from_slice(&0x5052_534Du32.to_be_bytes()); // SSRC "PRSM"
            pkt.extend_from_slice(&[0u8; 4]); // 4-byte RTP extension header

            // 16-byte NV_VIDEO_PACKET header (little-endian fields)
            pkt.extend_from_slice(&(spi << 8).to_le_bytes()); // streamPacketIndex (24-bit << 8)
            pkt.extend_from_slice(&frame_index.to_le_bytes()); // frameIndex (>= 1)
            pkt.push(flags);
            pkt.push(0); // extraFlags
            pkt.push(0x10); // multiFecFlags
            pkt.push(multi_fec_blocks);
            pkt.extend_from_slice(&fec_info.to_le_bytes());
            pkt.extend_from_slice(chunk);

            packets.push(pkt);
        }

        if nr_parity_shards > 0 {
            let data_refs: Vec<&[u8]> = packets[block_start_pkt_idx..]
                .iter()
                .map(|p| p.as_slice())
                .collect();
            if let Some(parity_shards) =
                encode_gamestream_rs_parity(&data_refs, nr_parity_shards, receive_size)
            {
                for (j, mut parity) in parity_shards.into_iter().enumerate() {
                    let parity_seq = *start_seq;
                    *start_seq = start_seq.wrapping_add(1);
                    let parity_shard_idx = nr_data_shards + j;
                    let parity_fec_info: u32 = ((nr_data_shards as u32 & 0x3FF) << 22)
                        | ((parity_shard_idx as u32 & 0x3FF) << 12)
                        | ((eff_fec_pct as u32 & 0xFF) << 4);

                    // Write parity RTP header (bytes 0..16) and routing-only NV_VIDEO_PACKET fields
                    // (frameIndex, multiFecBlocks, fecInfo), preserving RS parity bytes in
                    // streamPacketIndex (16..20), flags/extraFlags/multiFecFlags (24..27), and
                    // payload (32..receive_size) so RtpVideoQueue.c recovers dropped packets verbatim!
                    parity[0] = 0x80 | RTP_FLAG_EXTENSION;
                    parity[1] = VIDEO_RTP_PAYLOAD_TYPE;
                    parity[2..4].copy_from_slice(&parity_seq.to_be_bytes());
                    parity[4..8].copy_from_slice(&timestamp_90khz.to_be_bytes());
                    parity[8..12].copy_from_slice(&0x5052_534Du32.to_be_bytes());
                    parity[12..16].copy_from_slice(&[0u8; 4]);
                    parity[20..24].copy_from_slice(&frame_index.to_le_bytes());
                    parity[27] = multi_fec_blocks;
                    parity[28..32].copy_from_slice(&parity_fec_info.to_le_bytes());
                    packets.push(parity);
                }
            }
        }
    }

    packets
}

/// Convenience wrapper preserving the previous function signature for single-frame packetization.
pub fn packetize_video_frame_with_fec(
    frame_index: u32,
    start_seq: &mut u16,
    timestamp_90khz: u32,
    annex_b: &[u8],
) -> Vec<Vec<u8>> {
    let mut spi = 0u32;
    let is_idr = annex_b_looks_like_idr(annex_b);
    packetize_video_frame(
        frame_index.max(1),
        is_idr,
        start_seq,
        &mut spi,
        timestamp_90khz,
        DEFAULT_VIDEO_PACKET_SIZE,
        annex_b,
    )
}

/// Scans all Annex-B NAL units (`0x00 0x00 0x01` or `0x00 0x00 0x00 0x01`) in `annex_b`
/// and returns `true` if any NAL unit is an IDR / CRA / SPS / VPS keyframe unit for `codec`.
///
/// Correctly handles AUD/SEI prefix NALUs emitted by AMD AMF and NVIDIA NVENC, and avoids
/// cross-codec false positives (e.g. H.264 P-frame `0x41` having HEVC bits == 32).
pub fn annex_b_is_idr_for_codec(annex_b: &[u8], codec: HostVideoCodec) -> bool {
    let len = annex_b.len();
    let mut i = 0usize;
    while i + 3 < len {
        let sc_len = if annex_b[i] == 0 && annex_b[i + 1] == 0 {
            if annex_b[i + 2] == 1 {
                3
            } else if i + 4 < len && annex_b[i + 2] == 0 && annex_b[i + 3] == 1 {
                4
            } else {
                0
            }
        } else {
            0
        };

        if sc_len > 0 {
            let nal_pos = i + sc_len;
            if let Some(&nal_hdr) = annex_b.get(nal_pos) {
                let is_key = match codec {
                    HostVideoCodec::Hevc => {
                        let hevc_type = (nal_hdr & 0x7E) >> 1;
                        // HEVC IDR_W_RADL(19), IDR_N_LP(20), CRA_NUT(21), VPS(32)
                        matches!(hevc_type, 19 | 20 | 21 | 32)
                    }
                    HostVideoCodec::H264 => {
                        let h264_type = nal_hdr & 0x1F;
                        // H.264 IDR slice(5), SPS(7)
                        matches!(h264_type, 5 | 7)
                    }
                };
                if is_key {
                    return true;
                }
            }
            i = nal_pos + 1;
        } else {
            i += 1;
        }
    }
    false
}

/// Inspects an Annex-B bitstream (codec-agnostic fallback) to determine whether it starts
/// with an H.264/HEVC IDR/SPS/VPS NALU.
pub fn annex_b_looks_like_idr(annex_b: &[u8]) -> bool {
    let offset = if annex_b.starts_with(&[0, 0, 0, 1]) {
        4
    } else if annex_b.starts_with(&[0, 0, 1]) {
        3
    } else {
        return false;
    };
    let Some(&nal_hdr) = annex_b.get(offset) else {
        return false;
    };
    let h264_type = nal_hdr & 0x1F;
    let hevc_type = (nal_hdr & 0x7E) >> 1;
    // H.264 SPS(7)/PPS(8)/IDR(5) or HEVC VPS(32)/SPS(33)/PPS(34)/IDR(19,20,21)
    matches!(h264_type, 5 | 7 | 8) || matches!(hevc_type, 19 | 20 | 21 | 32 | 33 | 34)
}

/// Builds a clean dark-obsidian placeholder NV12 frame (`Y=20`, neutral `U=128, V=128`) so
/// `moonlight-common-c` stays alive even before the first DXGI desktop paint arrives.
fn build_obsidian_placeholder_nv12(width: usize, height: usize) -> Vec<u8> {
    let y_len = width * height;
    let uv_len = (width / 2) * (height / 2) * 2;
    let mut nv12 = vec![0u8; y_len + uv_len];
    nv12[..y_len].fill(20);
    nv12[y_len..].fill(128);
    nv12
}

/// Checks whether a received UDP datagram on the video or audio socket is a valid Moonlight ping.
///
/// Strict session binding:
/// - When `expected_ss_payload` is non-zero (standard Gen7 Sunshine/PrismDesk RTSP `X-SS-Ping-Payload`),
///   ONLY an exact 20-byte `SS_PING` matching `expected_ss_payload` is accepted. This prevents stale
///   sockets from previous sessions or stray legacy `"PING"` probes from hijacking the UDP media peer.
/// - When `expected_ss_payload` is all zeros (legacy non-SS mode), accepts 4-byte `"PING"` or `0x00000004`.
pub fn is_valid_udp_ping(datagram: &[u8], expected_ss_payload: &[u8; 16]) -> bool {
    let has_ss_payload = expected_ss_payload.iter().any(|&b| b != 0);
    if has_ss_payload {
        return datagram.len() == 20 && &datagram[..16] == expected_ss_payload;
    }
    if datagram.len() >= 4 && &datagram[..4] == b"PING" {
        return true;
    }
    if datagram.len() == 4
        && (datagram == [0x00, 0x00, 0x00, 0x04] || datagram == [0x04, 0x00, 0x00, 0x00])
    {
        return true;
    }
    false
}

/// Bounded FIFO capacity between the capture/encode thread and UDP video sender.
/// Kept intentionally small (2 frames) so stale frames can never pile up into multi-second lag.
pub const VIDEO_FRAME_QUEUE_CAPACITY: usize = 2;

/// Packet micro-pacing parameters for very large video frames (e.g. 2K/4K IDR bursts).
/// Uses high-resolution busy-wait pacing capped strictly at `max_frame_budget_us` instead of
/// OS millisecond sleeps (`tokio::time::sleep`), which quantize to ~15.6ms on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoBurstPacing {
    pub batch_packets: usize,
    pub batch_interval_us: u64,
    pub max_frame_budget_us: u64,
}

/// Computes optional micro-pacing for a single encoded video frame's UDP packet burst.
///
/// - Normal frames (`<= 64` packets, ~64 KB) return `None` and transmit immediately into the
///   2 MB UDP `SO_SNDBUF` with zero artificial delay.
/// - Oversized frames / IDR bursts (`> 64` packets) pace every 16 packets by 40µs, strictly
///   capped at 1.5ms total per frame so Tailscale WireGuard queues stay smooth without stalling.
pub fn compute_video_burst_pacing(packet_count: usize) -> Option<VideoBurstPacing> {
    if packet_count <= 64 {
        return None;
    }
    Some(VideoBurstPacing {
        batch_packets: 16,
        batch_interval_us: 40,
        max_frame_budget_us: 1_500,
    })
}

/// Computes adaptive smooth burst pacing for the dedicated OS UDP sender thread.
///
/// Spreads oversized bursts (> 32 packets) gently across up to `min(35% of frame interval, 3.5ms)`
/// so Tailscale/Wi-Fi queues absorb large scene-change IDRs without packet loss or stalling.
pub fn compute_adaptive_frame_pacing(packet_count: usize, fps: u32) -> Option<VideoBurstPacing> {
    if packet_count <= 32 {
        return None;
    }
    let frame_us = 1_000_000u64 / (fps.clamp(15, 240) as u64);
    let max_budget_us = ((frame_us * 35) / 100).clamp(800, 3_500);
    let batch_packets = 8usize;
    let batches = (packet_count / batch_packets).max(1) as u64;
    let batch_interval_us = (max_budget_us / batches).clamp(25, 120);
    Some(VideoBurstPacing {
        batch_packets,
        batch_interval_us,
        max_frame_budget_us: max_budget_us,
    })
}

/// Elevates the current OS thread priority (`THREAD_PRIORITY_ABOVE_NORMAL`) so Windows 11
/// background scheduling cannot starve capture, encode, UDP pacing, or ENet input threads
/// when GPU-heavy foreground apps (e.g. Electron/Chromium) open or minimize.
pub fn elevate_realtime_thread_priority() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentThread() -> *mut std::ffi::c_void;
            fn SetThreadPriority(h_thread: *mut std::ffi::c_void, n_priority: i32) -> i32;
        }
        const THREAD_PRIORITY_ABOVE_NORMAL: i32 = 1;
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        }
    }
}

/// RAII guard raising Windows process timer resolution to 1ms and opting out of BOTH Windows 11
/// background timer-resolution throttling AND EcoQoS execution-speed throttling for the session.
pub struct HighResTimerGuard {
    #[cfg(windows)]
    active: bool,
}

impl HighResTimerGuard {
    pub fn acquire() -> Self {
        #[cfg(windows)]
        {
            #[repr(C)]
            struct ProcessPowerThrottlingState {
                version: u32,
                control_mask: u32,
                state_mask: u32,
            }
            const PROCESS_POWER_THROTTLING: u32 = 4;
            const PROCESS_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
            const PROCESS_POWER_THROTTLING_EXECUTION_SPEED: u32 = 0x1;
            const PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION: u32 = 0x4;

            #[link(name = "kernel32")]
            extern "system" {
                fn GetCurrentProcess() -> *mut std::ffi::c_void;
                fn SetProcessInformation(
                    h_process: *mut std::ffi::c_void,
                    process_information_class: u32,
                    process_information: *const std::ffi::c_void,
                    process_information_size: u32,
                ) -> i32;
            }
            #[link(name = "winmm")]
            extern "system" {
                fn timeBeginPeriod(u_period: u32) -> u32;
            }

            unsafe {
                // Opt out of BOTH EcoQoS E-core execution throttling AND timer-resolution throttling
                // so headless Session 1 SYSTEM worker threads maintain sub-ms responsiveness.
                let state = ProcessPowerThrottlingState {
                    version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                    control_mask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED
                        | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
                    state_mask: 0,
                };
                let _ = SetProcessInformation(
                    GetCurrentProcess(),
                    PROCESS_POWER_THROTTLING,
                    &state as *const _ as *const std::ffi::c_void,
                    std::mem::size_of::<ProcessPowerThrottlingState>() as u32,
                );
                let rc = timeBeginPeriod(1);
                Self { active: rc == 0 }
            }
        }
        #[cfg(not(windows))]
        {
            Self {}
        }
    }
}

impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.active {
            #[link(name = "winmm")]
            extern "system" {
                fn timeEndPeriod(u_period: u32) -> u32;
            }
            unsafe {
                let _ = timeEndPeriod(1);
            }
            self.active = false;
        }
    }
}

/// Reusable Windows high-resolution waitable timer (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`)
/// providing sub-millisecond (~0.5ms) kernel wakeups without burning CPU or suffering 15.6ms
/// default tick quantization.
pub(crate) struct HighResWaitableTimer {
    #[cfg(windows)]
    handle: *mut std::ffi::c_void,
}

#[cfg(windows)]
unsafe impl Send for HighResWaitableTimer {}

impl HighResWaitableTimer {
    pub fn new() -> Self {
        #[cfg(windows)]
        {
            const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x0000_0002;
            const SYNCHRONIZE_AND_MODIFY: u32 = 0x0010_0002;

            #[link(name = "kernel32")]
            extern "system" {
                fn CreateWaitableTimerExW(
                    lp_timer_attributes: *const std::ffi::c_void,
                    lp_timer_name: *const u16,
                    dw_flags: u32,
                    dw_desired_access: u32,
                ) -> *mut std::ffi::c_void;
            }

            let handle = unsafe {
                CreateWaitableTimerExW(
                    std::ptr::null(),
                    std::ptr::null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    SYNCHRONIZE_AND_MODIFY,
                )
            };
            Self { handle }
        }
        #[cfg(not(windows))]
        {
            Self {}
        }
    }

    pub fn sleep(&self, duration: Duration) {
        if duration.is_zero() {
            return;
        }
        #[cfg(windows)]
        if !self.handle.is_null() {
            #[link(name = "kernel32")]
            extern "system" {
                fn SetWaitableTimer(
                    h_timer: *mut std::ffi::c_void,
                    lp_due_time: *const i64,
                    l_period: i32,
                    pfn_completion_routine: *const std::ffi::c_void,
                    lp_arg_to_completion_routine: *const std::ffi::c_void,
                    f_resume: i32,
                ) -> i32;
                fn WaitForSingleObject(
                    h_handle: *mut std::ffi::c_void,
                    dw_milliseconds: u32,
                ) -> u32;
            }
            const INFINITE: u32 = 0xFFFF_FFFF;
            let ticks_100ns = (duration.as_nanos() / 100).clamp(1, i64::MAX as u128) as i64;
            let due_time = -ticks_100ns;
            let ok = unsafe {
                SetWaitableTimer(
                    self.handle,
                    &due_time,
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                )
            };
            if ok != 0 {
                unsafe {
                    let _ = WaitForSingleObject(self.handle, INFINITE);
                }
                return;
            }
        }
        std::thread::sleep(duration);
    }
}

impl Drop for HighResWaitableTimer {
    fn drop(&mut self) {
        #[cfg(windows)]
        if !self.handle.is_null() {
            #[link(name = "kernel32")]
            extern "system" {
                fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
            }
            unsafe {
                let _ = CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

/// Best-effort tuning of raw UDP socket `SO_SNDBUF` (bounded to avoid kernel bufferbloat).
#[cfg(windows)]
fn tune_std_udp_send_buffer(sock: &std::net::UdpSocket, buf_bytes: i32) {
    use std::os::windows::io::AsRawSocket;
    extern "system" {
        fn setsockopt(
            s: usize,
            level: i32,
            optname: i32,
            optval: *const u8,
            optlen: i32,
        ) -> i32;
    }
    const SOL_SOCKET: i32 = 0xFFFF;
    const SO_SNDBUF: i32 = 0x1001;
    let raw = sock.as_raw_socket() as usize;
    unsafe {
        let _ = setsockopt(
            raw,
            SOL_SOCKET,
            SO_SNDBUF,
            &buf_bytes as *const i32 as *const u8,
            std::mem::size_of::<i32>() as i32,
        );
    }
}

#[cfg(not(windows))]
fn tune_std_udp_send_buffer(_sock: &std::net::UdpSocket, _buf_bytes: i32) {}

/// Builds an RTP audio packet (optionally AES-128-CBC encrypted using Moonlight's `rikey` + derived IV).
pub fn packetize_audio(
    seq: u16,
    timestamp_48khz: u32,
    rikey: &[u8; 16],
    rikey_id: u32,
    encrypt: bool,
    audio_payload: &[u8],
) -> Vec<u8> {
    let body = if encrypt {
        let mut iv = [0u8; 16];
        let iv_val = rikey_id.wrapping_add(seq as u32);
        iv[0..4].copy_from_slice(&iv_val.to_be_bytes());

        let mut buf = vec![0u8; audio_payload.len() + 16];
        buf[..audio_payload.len()].copy_from_slice(audio_payload);
        Aes128CbcEnc::new(rikey.into(), &iv.into())
            .encrypt_padded_mut::<Pkcs7>(&mut buf, audio_payload.len())
            .map(|s| s.to_vec())
            .unwrap_or_else(|_| audio_payload.to_vec())
    } else {
        audio_payload.to_vec()
    };

    let mut pkt = Vec::with_capacity(FIXED_RTP_HEADER_SIZE + body.len());
    pkt.push(0x80);
    pkt.push(AUDIO_RTP_PAYLOAD_TYPE);
    pkt.extend_from_slice(&seq.to_be_bytes());
    pkt.extend_from_slice(&timestamp_48khz.to_be_bytes());
    pkt.extend_from_slice(&0x4155_4449u32.to_be_bytes()); // SSRC "AUDI"
    pkt.extend_from_slice(&body);
    pkt
}

/// Builds an RTP audio packet encrypted with AES-128-CBC using Moonlight's `rikey` + derived IV.
pub fn packetize_encrypted_audio(
    seq: u16,
    timestamp_48khz: u32,
    rikey: &[u8; 16],
    rikey_id: u32,
    audio_payload: &[u8],
) -> Vec<u8> {
    packetize_audio(seq, timestamp_48khz, rikey, rikey_id, true, audio_payload)
}

/// Downmixes interleaved multi-channel PCM (`1..=8` channels) to stereo without dropping
/// center-channel dialogue on 5.1/7.1 surround endpoints.
pub fn downmix_to_stereo_i16(pcm_i16: &[i16], channels: u16, out: &mut Vec<i16>) {
    out.clear();
    let ch = channels.max(1) as usize;
    match ch {
        1 => {
            out.reserve(pcm_i16.len() * 2);
            for &s in pcm_i16 {
                out.push(s);
                out.push(s);
            }
        }
        2 => {
            out.extend_from_slice(pcm_i16);
        }
        3 => {
            // FL, FR, FC
            const C_GAIN: f32 = 0.707_106_78;
            const NORM: f32 = 1.0 / (1.0 + C_GAIN);
            out.reserve((pcm_i16.len() / 3) * 2);
            for f in pcm_i16.chunks_exact(3) {
                let c = f[2] as f32 * C_GAIN;
                let l = ((f[0] as f32 + c) * NORM).round().clamp(-32768.0, 32767.0) as i16;
                let r = ((f[1] as f32 + c) * NORM).round().clamp(-32768.0, 32767.0) as i16;
                out.push(l);
                out.push(r);
            }
        }
        4 => {
            // FL, FR, RL, RR
            const SURR: f32 = 0.707_106_78;
            const NORM: f32 = 1.0 / (1.0 + SURR);
            out.reserve((pcm_i16.len() / 4) * 2);
            for f in pcm_i16.chunks_exact(4) {
                let l = ((f[0] as f32 + f[2] as f32 * SURR) * NORM)
                    .round()
                    .clamp(-32768.0, 32767.0) as i16;
                let r = ((f[1] as f32 + f[3] as f32 * SURR) * NORM)
                    .round()
                    .clamp(-32768.0, 32767.0) as i16;
                out.push(l);
                out.push(r);
            }
        }
        5 | 6 => {
            // 5.1 standard Windows layout: FL, FR, FC, LFE, BL/SL, BR/SR
            const C_GAIN: f32 = 0.707_106_78;
            const S_GAIN: f32 = 0.5;
            const NORM: f32 = 1.0 / (1.0 + C_GAIN + S_GAIN);
            out.reserve((pcm_i16.len() / ch) * 2);
            for f in pcm_i16.chunks_exact(ch) {
                let c = f[2] as f32 * C_GAIN;
                let sl = if ch == 6 { f[4] as f32 } else { f[3] as f32 } * S_GAIN;
                let sr = if ch == 6 { f[5] as f32 } else { f[4] as f32 } * S_GAIN;
                let l = ((f[0] as f32 + c + sl) * NORM)
                    .round()
                    .clamp(-32768.0, 32767.0) as i16;
                let r = ((f[1] as f32 + c + sr) * NORM)
                    .round()
                    .clamp(-32768.0, 32767.0) as i16;
                out.push(l);
                out.push(r);
            }
        }
        _ => {
            // 7.1+ Windows layout: FL, FR, FC, LFE, BL, BR, SL, SR
            const C_GAIN: f32 = 0.707_106_78;
            const S_GAIN: f32 = 0.5;
            const NORM: f32 = 1.0 / (1.0 + C_GAIN + S_GAIN * 2.0);
            out.reserve((pcm_i16.len() / ch) * 2);
            for f in pcm_i16.chunks_exact(ch) {
                let c = f[2] as f32 * C_GAIN;
                let bl = f[4] as f32 * S_GAIN;
                let br = f[5] as f32 * S_GAIN;
                let sl = f[6] as f32 * S_GAIN;
                let sr = if ch >= 8 { f[7] as f32 * S_GAIN } else { 0.0 };
                let l = ((f[0] as f32 + c + bl + sl) * NORM)
                    .round()
                    .clamp(-32768.0, 32767.0) as i16;
                let r = ((f[1] as f32 + c + br + sr) * NORM)
                    .round()
                    .clamp(-32768.0, 32767.0) as i16;
                out.push(l);
                out.push(r);
            }
        }
    }
}

/// Accumulates arbitrary WASAPI PCM chunks into exact 5ms stereo frames (240 samples/ch = 480 i16)
/// and encodes each frame using `core_opus::OpusEncoder` (`48000 Hz`, stereo, `128 kbps`, low-delay).
/// Maintains continuous fractional resampling phase across chunk boundaries to prevent periodic
/// boundary distortion on non-48kHz audio endpoints (e.g. 44.1kHz).
pub struct OpusAudioFramer {
    encoder: OpusEncoder,
    pending_stereo: Vec<i16>,
    stereo_scratch: Vec<i16>,
    resample_phase: f64,
    prev_stereo: [i16; 2],
    has_prev_stereo: bool,
    last_input_rate: u32,
}

impl OpusAudioFramer {
    pub fn new_48khz_stereo(bitrate_bps: i32) -> Result<Self, String> {
        let encoder = OpusEncoder::new(OPUS_SAMPLE_RATE_48KHZ, OPUS_STEREO_CHANNELS, bitrate_bps)?;
        Ok(Self {
            encoder,
            pending_stereo: Vec::with_capacity(OPUS_STEREO_5MS_PCM_LEN * 4),
            stereo_scratch: Vec::with_capacity(OPUS_STEREO_5MS_PCM_LEN * 4),
            resample_phase: 0.0,
            prev_stereo: [0, 0],
            has_prev_stereo: false,
            last_input_rate: OPUS_SAMPLE_RATE_48KHZ,
        })
    }

    /// Pushes interleaved PCM samples (`channels` >= 1) at 48kHz and returns all complete 5ms Opus frames.
    pub fn push_pcm_and_encode(&mut self, pcm_i16: &[i16], channels: u16) -> Vec<Vec<u8>> {
        self.push_pcm_with_rate_and_encode(pcm_i16, channels, OPUS_SAMPLE_RATE_48KHZ)
    }

    /// Pushes interleaved PCM samples (`channels` >= 1, arbitrary `sample_rate`), downmixing
    /// multi-channel audio cleanly and applying continuous-phase linear resampling to 48kHz
    /// when `sample_rate != 48_000`, then returns all complete 5ms Opus frames.
    pub fn push_pcm_with_rate_and_encode(
        &mut self,
        pcm_i16: &[i16],
        channels: u16,
        sample_rate: u32,
    ) -> Vec<Vec<u8>> {
        let ch = channels.max(1);
        let stereo_slice: &[i16] = if ch == 2 {
            pcm_i16
        } else {
            downmix_to_stereo_i16(pcm_i16, ch, &mut self.stereo_scratch);
            &self.stereo_scratch
        };

        let in_frames = stereo_slice.len() / 2;
        if in_frames == 0 {
            return Vec::new();
        }

        let effective_rate = if sample_rate == 0 {
            OPUS_SAMPLE_RATE_48KHZ
        } else {
            sample_rate
        };
        if effective_rate != self.last_input_rate {
            self.resample_phase = 0.0;
            self.has_prev_stereo = false;
            self.last_input_rate = effective_rate;
        }

        if effective_rate == OPUS_SAMPLE_RATE_48KHZ {
            self.pending_stereo.extend_from_slice(&stereo_slice[..in_frames * 2]);
            let last_idx = (in_frames - 1) * 2;
            self.prev_stereo = [stereo_slice[last_idx], stereo_slice[last_idx + 1]];
            self.has_prev_stereo = true;
        } else {
            // Continuous-phase linear resampler across chunk boundaries:
            // Virtual sample index `-1` is `prev_stereo`, `0..in_frames` are current chunk frames.
            let step = (effective_rate as f64) / (OPUS_SAMPLE_RATE_48KHZ as f64);
            let mut pos = self.resample_phase;
            let limit = in_frames as f64;
            let est_out = (((limit - pos).max(0.0) / step).ceil() as usize).saturating_add(2);
            self.pending_stereo.reserve(est_out * 2);

            while pos < limit {
                let (l0, r0, l1, r1, frac) = if pos < 0.0 {
                    let prev = if self.has_prev_stereo {
                        self.prev_stereo
                    } else {
                        [stereo_slice[0], stereo_slice[1]]
                    };
                    (
                        prev[0] as f64,
                        prev[1] as f64,
                        stereo_slice[0] as f64,
                        stereo_slice[1] as f64,
                        pos + 1.0,
                    )
                } else {
                    let idx0 = (pos.floor() as usize).min(in_frames - 1);
                    let idx1 = (idx0 + 1).min(in_frames - 1);
                    let frac = pos - (idx0 as f64);
                    (
                        stereo_slice[idx0 * 2] as f64,
                        stereo_slice[idx0 * 2 + 1] as f64,
                        stereo_slice[idx1 * 2] as f64,
                        stereo_slice[idx1 * 2 + 1] as f64,
                        frac,
                    )
                };
                let l = (l0 + (l1 - l0) * frac).round().clamp(-32768.0, 32767.0) as i16;
                let r = (r0 + (r1 - r0) * frac).round().clamp(-32768.0, 32767.0) as i16;
                self.pending_stereo.push(l);
                self.pending_stereo.push(r);
                pos += step;
            }
            // Carry exact fractional phase into next chunk (may sit slightly negative in [-1, 0)
            // if the next sample interpolates between this chunk's final sample and next chunk's 0).
            self.resample_phase = pos - limit;
            let last_idx = (in_frames - 1) * 2;
            self.prev_stereo = [stereo_slice[last_idx], stereo_slice[last_idx + 1]];
            self.has_prev_stereo = true;
        }

        let mut encoded_frames = Vec::new();
        while self.pending_stereo.len() >= OPUS_STEREO_5MS_PCM_LEN {
            let frame_pcm: Vec<i16> = self.pending_stereo.drain(..OPUS_STEREO_5MS_PCM_LEN).collect();
            if let Ok(opus_pkt) = self.encoder.encode_i16(&frame_pcm) {
                if !opus_pkt.is_empty() {
                    encoded_frames.push(opus_pkt);
                }
            }
        }
        encoded_frames
    }
}

/// Parses a Moonlight `NV_INPUT_HEADER` + input struct payload (exact `Input.h` / `InputStream.c` wire format).
pub fn parse_moonlight_input_packet(payload: &[u8]) -> Option<InputEvent> {
    if payload.len() < 8 {
        return None;
    }
    let pkt_len = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
    let magic = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    match magic {
        // NV_KEYBOARD_PACKET: header(8) + flags(1) + keyCode(LE i16) + modifiers(1) + zero2(2) = 14B
        KEY_DOWN_EVENT_MAGIC | KEY_UP_EVENT_MAGIC if payload.len() >= 12 => {
            let mut vk_code = u16::from_le_bytes([payload[9], payload[10]]) & 0x00FF;
            let modifiers = payload[11];
            if (modifiers & MODIFIER_EXTENDED_BIT) != 0 {
                vk_code = match vk_code {
                    0x11 => 0xA3, // VK_CONTROL + extended -> VK_RCONTROL
                    0x12 => 0xA5, // VK_MENU + extended -> VK_RMENU
                    other => other,
                };
            }
            Some(InputEvent::Key {
                vk_code,
                pressed: magic == KEY_DOWN_EVENT_MAGIC,
            })
        }
        // NV_UNICODE_PACKET (UTF8_TEXT_EVENT_MAGIC = 0x00000017): header(8) + utf8[..=32]
        UTF8_TEXT_EVENT_MAGIC if payload.len() > 8 => {
            let text_max = pkt_len.saturating_sub(4).min(payload.len() - 8).min(32);
            let raw_text = &payload[8..8 + text_max];
            let trimmed_len = raw_text
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(raw_text.len());
            if trimmed_len == 0 {
                return None;
            }
            let mut buf = [0u8; 32];
            buf[..trimmed_len].copy_from_slice(&raw_text[..trimmed_len]);
            Some(InputEvent::UnicodeText {
                buf,
                len: trimmed_len as u8,
            })
        }
        // NV_ABS_MOUSE_MOVE_PACKET: header(8) + x(BE i16) + y(BE i16) + unused(2) + width(BE i16) + height(BE i16) = 18B
        MOUSE_MOVE_ABS_MAGIC if payload.len() >= 18 => {
            let x = i16::from_be_bytes([payload[8], payload[9]]) as i32;
            let y = i16::from_be_bytes([payload[10], payload[11]]) as i32;
            // InputStream.c sends (referenceWidth - 1, referenceHeight - 1); restore full dimensions
            let raw_w = i16::from_be_bytes([payload[14], payload[15]]).max(0) as u32;
            let raw_h = i16::from_be_bytes([payload[16], payload[17]]).max(0) as u32;
            Some(InputEvent::MouseMoveAbsolute {
                x,
                y,
                ref_width: raw_w.saturating_add(1).max(1),
                ref_height: raw_h.saturating_add(1).max(1),
            })
        }
        // NV_REL_MOUSE_MOVE_PACKET: header(8) + deltaX(BE i16) + deltaY(BE i16) = 12B
        MOUSE_MOVE_REL_MAGIC | MOUSE_MOVE_REL_MAGIC_GEN5 if payload.len() >= 12 => {
            let dx = i16::from_be_bytes([payload[8], payload[9]]) as i32;
            let dy = i16::from_be_bytes([payload[10], payload[11]]) as i32;
            Some(InputEvent::MouseMoveRelative { dx, dy })
        }
        // NV_MOUSE_BUTTON_PACKET: header(8) + button(1) = 9B
        MOUSE_BUTTON_DOWN_EVENT_MAGIC_GEN5 if payload.len() >= 9 => {
            parse_mouse_button(payload[8], true)
        }
        // 0x09 is MOUSE_BUTTON_UP_EVENT_MAGIC_GEN5 (9B) or legacy Gen4 SCROLL_MAGIC (14B)
        MOUSE_BUTTON_UP_EVENT_MAGIC_GEN5 => {
            if payload.len() == 9 {
                parse_mouse_button(payload[8], false)
            } else if payload.len() >= 14 {
                let delta = i16::from_be_bytes([payload[8], payload[9]]);
                Some(InputEvent::MouseScrollVertical { delta })
            } else {
                None
            }
        }
        // NV_SCROLL_PACKET (Gen5+): header(8) + scrollAmt1(BE i16) + scrollAmt2(BE i16) + zero3(2) = 14B
        SCROLL_MAGIC_GEN5 if payload.len() >= 10 => {
            let delta = i16::from_be_bytes([payload[8], payload[9]]);
            Some(InputEvent::MouseScrollVertical { delta })
        }
        // SS_HSCROLL_PACKET: header(8) + scrollAmount(BE i16) = 10B
        SS_HSCROLL_MAGIC if payload.len() >= 10 => {
            let delta = i16::from_be_bytes([payload[8], payload[9]]);
            Some(InputEvent::MouseScrollHorizontal { delta })
        }
        // ENABLE_HAPTICS_MAGIC and other non-desktop events are ignored cleanly
        ENABLE_HAPTICS_MAGIC => None,
        _ => None,
    }
}

fn parse_mouse_button(code: u8, pressed: bool) -> Option<InputEvent> {
    let button = match code {
        1 => MouseButton::Left,
        2 => MouseButton::Middle,
        3 => MouseButton::Right,
        4 => MouseButton::X1,
        5 => MouseButton::X2,
        _ => return None,
    };
    Some(InputEvent::MouseButton { button, pressed })
}

#[derive(Debug, Clone)]
pub struct VideoFrameUnit {
    pub annex_b: Vec<u8>,
    pub is_idr: bool,
    /// Host capture-to-encode-done processing latency in 0.1ms units (clamped <= 0xFFFE).
    pub host_processing_latency_100us: u16,
    /// Monotonic 90 kHz RTP presentation timestamp derived from wall-clock elapsed time.
    pub rtp_timestamp_90khz: u32,
    /// Reed-Solomon FEC parity percentage to apply to this frame's blocks.
    pub fec_percentage: u8,
}

/// Reason a streaming session ended — used to safely filter disconnect auto-lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionCleanupReason {
    ClientDisconnected,
    Cancelled,
    AbandonedBeforeConnect,
    ReplacedByNewSession,
    ServiceStopping,
}

impl SessionCleanupReason {
    /// Only an actual client disconnect or explicit `/cancel` qualifies for disconnect auto-lock.
    /// Reconnects (`ReplacedByNewSession`), abandoned handshakes (`AbandonedBeforeConnect`), and
    /// service shutdown (`ServiceStopping`) must NEVER unexpectedly lock the workstation.
    pub fn should_trigger_auto_lock(&self) -> bool {
        matches!(self, Self::ClientDisconnected | Self::Cancelled)
    }
}

/// Determines whether it is safe to encode a synthetic obsidian placeholder frame.
/// Once at least one real desktop frame has been captured (`has_real_frame == true`), we must
/// NEVER inject `&placeholder_nv12` during transient `AccessLost`/reopen recovery or GPU->CPU
/// fallback, because doing so causes visible mid-stream black frame flashes.
pub fn should_encode_placeholder_keepalive(
    has_real_frame: bool,
    has_gpu_tex: bool,
    has_cpu_nv12: bool,
) -> bool {
    !has_real_frame && !has_gpu_tex && !has_cpu_nv12
}

/// Maps an ENet control `service()` failure to the appropriate session cleanup reason:
/// if a client peer was already connected, treat it as `ClientDisconnected` (honoring
/// `lock_on_disconnect`); if no peer ever connected, treat it as `AbandonedBeforeConnect`.
pub fn cleanup_reason_for_enet_error(ever_connected: bool) -> SessionCleanupReason {
    if ever_connected {
        SessionCleanupReason::ClientDisconnected
    } else {
        SessionCleanupReason::AbandonedBeforeConnect
    }
}

/// Default timeout between HTTPS `/launch` and `RTSP SETUP` before an abandoned launch
/// automatically restores VDA blackout, host audio privacy, and local input guard.
pub const DEFAULT_LAUNCH_ABANDONMENT_TIMEOUT_SECS: u64 = 25;

/// Manages the active streaming session (real ENet control + UDP video/audio pipelines + capture/encode/input).
#[derive(Clone)]
pub struct StreamingSessionManager {
    inner: Arc<Mutex<ActiveStreamState>>,
    logs: HostLogRing,
}

/// Normalizes a peer hostname (e.g. `prismdesk-readytowork.tail123.ts.net.` or `READYTOWORK`)
/// into a canonical lowercase machine name (`readytowork`) for cross-IP loop detection.
/// Returns `None` for IP literals or generic placeholder names.
pub fn normalize_peer_hostname(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        return None;
    }
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if unbracketed.parse::<IpAddr>().is_ok() {
        return None;
    }
    let short = trimmed.split('.').next().unwrap_or(trimmed).trim();
    if short.is_empty() {
        return None;
    }
    let lower = short.to_ascii_lowercase();
    let stripped = lower
        .strip_prefix("prismdesk-")
        .or_else(|| lower.strip_prefix("pd-"))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(&lower);
    if matches!(
        stripped,
        "" | "localhost" | "client" | "host" | "desktop" | "unknown"
    ) || lower == "prismdesk-client"
        || lower == "prismdesk-host"
        || lower == "pd-client"
        || lower == "pd-host"
        || lower.starts_with("moonlight-")
        || lower.starts_with("peer-")
    {
        return None;
    }
    Some(stripped.to_string())
}

/// Returns true when two string IP addresses parse to the exact same non-loopback, non-unspecified IP.
pub fn non_loopback_ips_match(a: &str, b: &str) -> bool {
    let parse_ip = |s: &str| -> Option<IpAddr> {
        let t = s.trim();
        let unbracketed = t
            .strip_prefix('[')
            .and_then(|x| x.strip_suffix(']'))
            .unwrap_or(t);
        unbracketed.parse::<IpAddr>().ok()
    };
    match (parse_ip(a), parse_ip(b)) {
        (Some(ip_a), Some(ip_b)) => {
            !ip_a.is_loopback() && !ip_a.is_unspecified() && ip_a == ip_b
        }
        _ => false,
    }
}

fn is_owner_pid_alive(pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() {
        return true;
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, STILL_ACTIVE};
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(handle) => {
                    let mut exit_code = 0u32;
                    let alive = GetExitCodeProcess(handle, &mut exit_code).is_ok()
                        && exit_code == STILL_ACTIVE.0 as u32;
                    let _ = CloseHandle(handle);
                    alive
                }
                Err(err) => err.code() == ERROR_ACCESS_DENIED.to_hresult(),
            }
        }
    }
    #[cfg(not(windows))]
    {
        true
    }
}

struct ActiveStreamState {
    session_gen: u64,
    launch_gen: u64,
    launch_abandonment_timeout: Duration,
    launch_watchdog_task: Option<tokio::task::JoinHandle<()>>,
    simulate_enet_error: Arc<AtomicBool>,
    active_config: Option<StreamSessionConfig>,
    active_client: Option<ActiveClientInfo>,
    outgoing_sessions: HashMap<u32, Vec<OutgoingSessionInfo>>,
    rtsp_session_id: String,
    client_video_addr: Option<SocketAddr>,
    client_audio_addr: Option<SocketAddr>,
    bound_ports: Option<(u16, u16, u16)>,
    media_started: bool,
    shutdown_tx: Option<watch::Sender<bool>>,
    running: Arc<AtomicBool>,
    idr_requested: Arc<AtomicBool>,
    desktop_switched: Arc<AtomicBool>,
    capture_reopen_requested: Arc<AtomicBool>,
    capture_target: Arc<Mutex<(bool, Option<String>)>>,
    active_output_name: Arc<Mutex<Option<String>>>,
    active_monitor_bounds: Arc<Mutex<Option<MonitorBounds>>>,
    cursor_hub: CursorSyncHub,
    video_tx: Option<tokio::sync::mpsc::Sender<VideoFrameUnit>>,
    audio_tx: Option<tokio::sync::mpsc::Sender<Vec<u8>>>,
    control_thread: Option<std::thread::JoinHandle<()>>,
    media_threads: Vec<std::thread::JoinHandle<()>>,
    async_tasks: Vec<tokio::task::JoinHandle<()>>,
    telemetry: Arc<SessionTelemetry>,
    input_observer: Option<InputObserver>,
    on_video_restart: Option<Arc<dyn Fn(&Arc<SessionTelemetry>) + Send + Sync>>,
    on_session_cleanup: Option<Arc<dyn Fn(SessionCleanupReason) + Send + Sync>>,
    default_inject_os_input: bool,
    default_enable_hardware_capture: bool,
}

impl StreamingSessionManager {
    pub fn new(logs: HostLogRing) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ActiveStreamState {
                session_gen: 0,
                launch_gen: 0,
                launch_abandonment_timeout: Duration::from_secs(
                    DEFAULT_LAUNCH_ABANDONMENT_TIMEOUT_SECS,
                ),
                launch_watchdog_task: None,
                simulate_enet_error: Arc::new(AtomicBool::new(false)),
                active_config: None,
                active_client: None,
                outgoing_sessions: HashMap::new(),
                rtsp_session_id: "PRISMDESK01".to_string(),
                client_video_addr: None,
                client_audio_addr: None,
                bound_ports: None,
                media_started: false,
                shutdown_tx: None,
                running: Arc::new(AtomicBool::new(false)),
                idr_requested: Arc::new(AtomicBool::new(false)),
                desktop_switched: Arc::new(AtomicBool::new(false)),
                capture_reopen_requested: Arc::new(AtomicBool::new(false)),
                capture_target: Arc::new(Mutex::new((false, None))),
                active_output_name: Arc::new(Mutex::new(None)),
                active_monitor_bounds: Arc::new(Mutex::new(None)),
                cursor_hub: CursorSyncHub::new(),
                video_tx: None,
                audio_tx: None,
                control_thread: None,
                media_threads: Vec::new(),
                async_tasks: Vec::new(),
                telemetry: Arc::new(SessionTelemetry::default()),
                input_observer: None,
                on_video_restart: None,
                on_session_cleanup: None,
                default_inject_os_input: true,
                default_enable_hardware_capture: true,
            })),
            logs,
        }
    }

    /// Registers a cleanup callback (e.g. restoring physical displays, host audio, input guard,
    /// and conditional disconnect auto-lock) invoked strictly AFTER stream threads stop.
    pub fn set_cleanup_hook(&self, hook: Arc<dyn Fn(SessionCleanupReason) + Send + Sync>) {
        let mut guard = self.inner.lock().expect("stream mutex poisoned");
        guard.on_session_cleanup = Some(hook);
    }

    pub(crate) fn set_video_restart_hook(
        &self, hook: Arc<dyn Fn(&Arc<SessionTelemetry>) + Send + Sync>,
    ) {
        self.inner.lock().unwrap().on_video_restart = Some(hook);
    }

    pub(crate) fn idle_after(&self, expected: &Arc<SessionTelemetry>) -> bool {
        let g = self.inner.lock().unwrap();
        Arc::ptr_eq(expected, &g.telemetry) && g.active_config.is_none()
            && !g.running.load(Ordering::Acquire) && g.bound_ports.is_none()
    }

    pub(crate) fn offer_video_restart(&self, launch: u32, fp: &str, t: &Arc<SessionTelemetry>) -> bool {
        let g = self.inner.lock().unwrap();
        if fp.is_empty() || !Arc::ptr_eq(t, &g.telemetry)
            || !g.active_config.as_ref().is_some_and(|c| c.rikey_id == launch)
            || !g.active_client.as_ref().is_some_and(|c| c.cert_fingerprint == fp)
            || !t.recovery_due.load(Ordering::Acquire)
        {
            return false;
        }
        t.recovery_offered.store(true, Ordering::Release);
        true
    }

    /// Returns the shared live cursor synchronization hub updated by DXGI capture.
    pub fn cursor_hub(&self) -> CursorSyncHub {
        self.inner
            .lock()
            .expect("stream mutex poisoned")
            .cursor_hub
            .clone()
    }

    /// Returns the GDI output device name (e.g. `\\.\DISPLAY1`) currently being captured.
    pub fn active_output_name(&self) -> Option<String> {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.active_output_name.lock().ok().and_then(|o| o.clone()))
    }

    /// Returns the active session's `(width, height, fps)` if a session is currently active.
    pub fn active_display_mode(&self) -> Option<(u32, u32, u32)> {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.active_config.as_ref().map(|c| (c.width, c.height, c.fps)))
    }

    /// Returns a snapshot of the active `StreamSessionConfig` (used by `/resume` to preserve
    /// resolution/FPS/app/HDR when query parameters are omitted).
    pub fn active_session_config(&self) -> Option<StreamSessionConfig> {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.active_config.clone())
    }

    /// Overrides the launch-to-RTSP abandonment watchdog timeout (used by automated tests).
    pub fn set_launch_abandonment_timeout(&self, timeout: Duration) {
        let mut guard = self.inner.lock().expect("stream mutex poisoned");
        guard.launch_abandonment_timeout = timeout;
    }

    /// Signals the active ENet control loop to simulate an `enet_control.service()` error
    /// (used by automated integration tests to verify teardown + stuck-key release).
    pub fn trigger_simulated_enet_error_for_test(&self) {
        let guard = self.inner.lock().expect("stream mutex poisoned");
        guard.simulate_enet_error.store(true, Ordering::SeqCst);
    }

    /// Arms a launch-level abandonment watchdog immediately after `/launch` or `/resume`
    /// activates privacy/VDA/audio/input-guard. Cancelled automatically when `RTSP SETUP`
    /// binds transport (`ensure_transport_bound`) or when the session is stopped/replaced.
    pub fn arm_launch_abandonment_watchdog(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut guard = self.inner.lock().expect("stream mutex poisoned");
        if let Some(prev) = guard.launch_watchdog_task.take() {
            prev.abort();
        }
        let watch_launch_gen = guard.launch_gen;
        let timeout = guard.launch_abandonment_timeout;
        let mgr = self.clone();
        let task = handle.spawn(async move {
            tokio::time::sleep(timeout).await;
            let still_abandoned = {
                let g = mgr.inner.lock().expect("stream mutex poisoned");
                g.launch_gen == watch_launch_gen
                    && g.bound_ports.is_none()
                    && g.active_config.is_some()
            };
            if still_abandoned {
                mgr.logs.warn(
                    "stream",
                    format!(
                        "No RTSP SETUP received within {}ms after /launch; auto-restoring displays/audio/input",
                        timeout.as_millis()
                    ),
                );
                mgr.stop_session_if_launch_gen_matches_async(
                    watch_launch_gen,
                    SessionCleanupReason::AbandonedBeforeConnect,
                )
                .await;
            }
        });
        guard.launch_watchdog_task = Some(task);
    }

    async fn stop_session_if_launch_gen_matches_async(
        &self,
        expected_launch_gen: u64,
        reason: SessionCleanupReason,
    ) {
        let handles = {
            let mut guard = self.inner.lock().expect("stream mutex poisoned");
            if guard.launch_gen != expected_launch_gen || guard.bound_ports.is_some() {
                None
            } else {
                // Atomically check `launch_gen` / `bound_ports` and extract teardown handles
                // under the same mutex lock (zero TOCTOU window against concurrent RTSP SETUP).
                // Pass `abort_launch_watchdog = false` because this function runs inside the
                // watchdog task itself and must not self-abort before `cleanup_hook` finishes.
                Some(Self::take_teardown_handles_locked(&mut guard, true, false))
            }
        };
        let Some((was_active, os_threads, async_tasks, cleanup_hook)) = handles else {
            return;
        };
        for t in async_tasks {
            let _ = tokio::time::timeout(Duration::from_millis(500), t).await;
        }
        if !os_threads.is_empty() {
            let _ = tokio::task::spawn_blocking(move || {
                for h in os_threads {
                    let _ = h.join();
                }
            })
            .await;
        }
        if was_active {
            if let Some(hook) = cleanup_hook {
                let _ = tokio::task::spawn_blocking(move || hook(reason)).await;
            }
        }
    }

    /// Updates the live DXGI capture target (e.g. during `/privacy?blackout=0|1`) so the video
    /// capture thread safely reopens Desktop Duplication on the switched monitor without crashing.
    pub fn update_capture_target(
        &self,
        use_virtual_display: bool,
        target_output_name: Option<String>,
    ) {
        let guard = self.inner.lock().expect("stream mutex poisoned");
        if let Ok(mut target) = guard.capture_target.lock() {
            *target = (use_virtual_display, target_output_name);
        }
        guard.desktop_switched.store(true, Ordering::Release);
        guard.idr_requested.store(true, Ordering::Release);
        guard
            .capture_reopen_requested
            .store(true, Ordering::Release);
    }

    pub fn hardware_capture_enabled(&self) -> bool {
        self.inner
            .lock()
            .map(|g| g.default_enable_hardware_capture)
            .unwrap_or(true)
    }

    /// Configures test-safe mode (disables OS `SendInput` & live DXGI/WASAPI threads, installs an input observer).
    pub fn configure_test_hooks(
        &self,
        inject_os_input: bool,
        enable_hardware_capture: bool,
        observer: Option<InputObserver>,
    ) {
        let mut guard = self.inner.lock().expect("stream mutex poisoned");
        guard.default_inject_os_input = inject_os_input;
        guard.default_enable_hardware_capture = enable_hardware_capture;
        guard.input_observer = observer;
        if let Some(cfg) = guard.active_config.as_mut() {
            cfg.inject_os_input = inject_os_input;
            cfg.enable_hardware_capture = enable_hardware_capture;
        }
    }

    pub fn telemetry(&self) -> Arc<SessionTelemetry> {
        self.inner
            .lock()
            .expect("stream mutex poisoned")
            .telemetry
            .clone()
    }

    /// Returns live host capture/encode telemetry when a streaming session is active.
    pub fn stream_telemetry_snapshot(&self) -> Option<HostStreamTelemetry> {
        let guard = self.inner.lock().ok()?;
        if !guard.running.load(Ordering::Relaxed) && guard.active_config.is_none() {
            return None;
        }
        Some(guard.telemetry.to_host_stream_telemetry())
    }

    fn take_teardown_handles_locked(
        guard: &mut ActiveStreamState,
        clear_config: bool,
        abort_launch_watchdog: bool,
    ) -> (
        bool,
        Vec<std::thread::JoinHandle<()>>,
        Vec<tokio::task::JoinHandle<()>>,
        Option<Arc<dyn Fn(SessionCleanupReason) + Send + Sync>>,
    ) {
        let was_active = guard.running.load(Ordering::SeqCst)
            || guard.active_config.is_some()
            || guard.bound_ports.is_some();
        guard.session_gen = guard.session_gen.wrapping_add(1);
        guard.launch_gen = guard.launch_gen.wrapping_add(1);
        if let Some(wd) = guard.launch_watchdog_task.take() {
            if abort_launch_watchdog {
                wd.abort();
            }
        }
        guard.simulate_enet_error.store(false, Ordering::SeqCst);
        if let Some(prev) = guard.shutdown_tx.take() {
            let _ = prev.send(true);
        }
        guard.running.store(false, Ordering::SeqCst);
        guard.idr_requested = Arc::new(AtomicBool::new(false));
        guard.desktop_switched = Arc::new(AtomicBool::new(false));
        guard.capture_reopen_requested = Arc::new(AtomicBool::new(false));
        guard.capture_target = Arc::new(Mutex::new((false, None)));
        guard.active_output_name = Arc::new(Mutex::new(None));
        guard.active_monitor_bounds = Arc::new(Mutex::new(None));
        guard.bound_ports = None;
        guard.media_started = false;
        guard.video_tx = None;
        guard.audio_tx = None;
        guard.client_video_addr = None;
        guard.client_audio_addr = None;
        if clear_config {
            guard.active_config = None;
            guard.active_client = None;
        }
        let mut os_threads = std::mem::take(&mut guard.media_threads);
        if let Some(ctrl) = guard.control_thread.take() {
            os_threads.push(ctrl);
        }
        let async_tasks = std::mem::take(&mut guard.async_tasks);
        let cleanup_hook = guard.on_session_cleanup.clone();
        (was_active, os_threads, async_tasks, cleanup_hook)
    }

    fn take_teardown_handles(
        &self,
        clear_config: bool,
    ) -> (
        bool,
        Vec<std::thread::JoinHandle<()>>,
        Vec<tokio::task::JoinHandle<()>>,
        Option<Arc<dyn Fn(SessionCleanupReason) + Send + Sync>>,
    ) {
        let mut guard = self.inner.lock().expect("stream mutex poisoned");
        Self::take_teardown_handles_locked(&mut guard, clear_config, true)
    }

    pub fn install_session_config(&self, mut config: StreamSessionConfig) {
        let mut guard = self.inner.lock().expect("stream mutex poisoned");
        guard.launch_gen = guard.launch_gen.wrapping_add(1);
        if let Some(wd) = guard.launch_watchdog_task.take() {
            wd.abort();
        }
        guard.simulate_enet_error.store(false, Ordering::SeqCst);
        guard.telemetry = Arc::new(SessionTelemetry::default());
        guard.telemetry.via_derp.store(config.initial_derp, Ordering::Release);
        config.inject_os_input = guard.default_inject_os_input && config.inject_os_input;
        config.enable_hardware_capture =
            guard.default_enable_hardware_capture && config.enable_hardware_capture;
        if config.video_ping_payload == [0u8; 16] {
            config.video_ping_payload = generate_ss_ping_payload();
        }
        if config.audio_ping_payload == [0u8; 16] {
            config.audio_ping_payload = generate_ss_ping_payload();
        }
        if config.control_connect_data == 0 {
            config.control_connect_data = generate_control_connect_data();
        }
        if let Ok(mut target) = guard.capture_target.lock() {
            *target = (config.use_virtual_display, config.target_output_name.clone());
        }
        guard.active_config = Some(config);
    }

    /// Cleanly tears down any previous session (joining OS threads & waiting for UDP/ENet sockets
    /// to close so fixed ports `47998/47999/48000` never hit `WSAEADDRINUSE`) and installs `config`.
    pub async fn prepare_session_async(&self, config: StreamSessionConfig) {
        self.stop_session_with_reason_async(SessionCleanupReason::ReplacedByNewSession)
            .await;
        self.install_session_config(config);
    }

    pub fn prepare_session(&self, config: StreamSessionConfig) {
        self.stop_session_with_reason(SessionCleanupReason::ReplacedByNewSession);
        self.install_session_config(config);
    }

    /// Ensures an active `StreamSessionConfig` exists (initializing defaults if RTSP arrives without `/launch`)
    /// and returns a clone of it along with the RTSP session ID.
    pub fn ensure_session_config(
        &self,
        video_port: u16,
        control_port: u16,
        audio_port: u16,
    ) -> (String, StreamSessionConfig) {
        let mut guard = self.inner.lock().expect("stream mutex poisoned");
        if guard.active_config.is_none() {
            let cfg = StreamSessionConfig {
                video_port,
                control_port,
                audio_port,
                inject_os_input: guard.default_inject_os_input,
                enable_hardware_capture: guard.default_enable_hardware_capture,
                ..Default::default()
            };
            guard.active_config = Some(cfg);
        }
        (
            guard.rtsp_session_id.clone(),
            guard.active_config.clone().unwrap(),
        )
    }

    /// Mutates the active `StreamSessionConfig` in place (used by RTSP `ANNOUNCE` so `/launch`'s
    /// `rikey`, `rikey_id`, ping payloads, connect data, and bound ports are preserved!).
    pub fn update_active_config<F>(&self, f: F) -> StreamSessionConfig
    where
        F: FnOnce(&mut StreamSessionConfig),
    {
        let mut guard = self.inner.lock().expect("stream mutex poisoned");
        let default_inject = guard.default_inject_os_input;
        let default_cap = guard.default_enable_hardware_capture;
        let cfg = guard.active_config.get_or_insert_with(|| StreamSessionConfig {
            inject_os_input: default_inject,
            enable_hardware_capture: default_cap,
            ..Default::default()
        });
        f(cfg);
        cfg.clone()
    }

    pub fn current_app_id(&self) -> u32 {
        self.inner
            .lock()
            .expect("stream mutex poisoned")
            .active_config
            .as_ref()
            .map(|c| c.app_id)
            .unwrap_or(0)
    }

    pub fn active_client_count(&self) -> u32 {
        let guard = self.inner.lock().expect("stream mutex poisoned");
        if guard.running.load(Ordering::Relaxed) || guard.active_config.is_some() {
            1
        } else {
            0
        }
    }

    // A late POST from a previous connection must never throttle its successor.
    pub fn update_derp_route(&self, launch_id: u32, fingerprint: &str, derp: bool) -> bool {
        let guard = self.inner.lock().expect("stream mutex poisoned");
        if fingerprint.is_empty()
            || !guard.active_config.as_ref().is_some_and(|cfg| cfg.rikey_id == launch_id)
            || !guard.active_client.as_ref().is_some_and(|client| client.cert_fingerprint == fingerprint)
        {
            return false;
        }
        guard.telemetry.via_derp.store(derp, Ordering::Release);
        true
    }

    pub fn set_active_client(&self, info: ActiveClientInfo) {
        let mut guard = self.inner.lock().expect("stream mutex poisoned");
        guard.active_client = Some(info);
    }

    pub fn active_client_info(&self) -> Option<ActiveClientInfo> {
        let guard = self.inner.lock().expect("stream mutex poisoned");
        if guard.running.load(Ordering::Relaxed) || guard.active_config.is_some() {
            guard.active_client.clone()
        } else {
            None
        }
    }

    pub fn set_outgoing_sessions(&self, owner_pid: u32, sessions: Vec<OutgoingSessionInfo>) {
        let mut guard = self.inner.lock().expect("stream mutex poisoned");
        guard
            .outgoing_sessions
            .retain(|&pid, list| pid == owner_pid || (!list.is_empty() && is_owner_pid_alive(pid)));
        if sessions.is_empty() {
            guard.outgoing_sessions.remove(&owner_pid);
        } else {
            guard.outgoing_sessions.insert(owner_pid, sessions);
        }
    }

    pub fn active_outgoing_sessions(&self) -> Vec<OutgoingSessionInfo> {
        let mut guard = self.inner.lock().expect("stream mutex poisoned");
        guard
            .outgoing_sessions
            .retain(|&pid, list| !list.is_empty() && is_owner_pid_alive(pid));
        guard
            .outgoing_sessions
            .values()
            .flat_map(|v| v.iter().cloned())
            .collect()
    }

    /// Checks whether accepting an incoming `/launch` or `/resume` from `(client_ip, client_device_name)`
    /// with `incoming_origin_hosts` would create a self-connection or remote-control loop (e.g. A -> B -> A
    /// or A -> B -> C -> A), which would black out both machines' physical displays.
    pub fn check_incoming_loop_conflict(
        &self,
        self_unique_id: &str,
        client_ip: &str,
        client_device_name: &str,
        incoming_origin_hosts: &[String],
    ) -> Option<String> {
        let self_uid = self_unique_id.trim();
        if !self_uid.is_empty()
            && incoming_origin_hosts
                .iter()
                .any(|id| id.trim().eq_ignore_ascii_case(self_uid))
        {
            let label = if client_device_name.trim().is_empty() {
                client_ip
            } else {
                client_device_name.trim()
            };
            return Some(format!(
                "Loopback remote control blocked: this host is already an upstream controller in the active session chain from {label} ({client_ip}). Disconnect the existing remote session first."
            ));
        }

        let outgoing = self.active_outgoing_sessions();
        let req_norm_name = normalize_peer_hostname(client_device_name);
        for out in outgoing {
            let ip_match = non_loopback_ips_match(client_ip, &out.target_ip);
            let name_match = match (&req_norm_name, normalize_peer_hostname(&out.target_name)) {
                (Some(a), Some(b)) => a == &b,
                _ => false,
            };
            let uid_match = !out.target_unique_id.trim().is_empty()
                && incoming_origin_hosts
                    .iter()
                    .any(|id| id.trim().eq_ignore_ascii_case(out.target_unique_id.trim()));
            if ip_match || name_match || uid_match {
                let target_label = if out.target_name.trim().is_empty() {
                    out.target_ip.as_str()
                } else {
                    out.target_name.trim()
                };
                return Some(format!(
                    "Loopback remote control blocked: this host is currently controlling {target_label} ({}). Reverse remote control would black out both displays.",
                    out.target_ip
                ));
            }
        }
        None
    }

    pub fn set_client_endpoints(&self, video: Option<SocketAddr>, audio: Option<SocketAddr>) {
        let mut guard = self.inner.lock().expect("stream mutex poisoned");
        if let Some(v) = video {
            guard.client_video_addr = Some(v);
        }
        if let Some(a) = audio {
            guard.client_audio_addr = Some(a);
        }
    }

    /// Injects an encoded Annex-B video frame into the active UDP video pipeline (useful for live E2E tests).
    pub fn push_video_frame(&self, annex_b: Vec<u8>, is_idr: bool) -> bool {
        self.push_video_frame_with_meta(annex_b, is_idr, 10, DEFAULT_FEC_PERCENTAGE)
    }

    /// Injects an encoded Annex-B video frame with explicit `host_processing_latency_100us` and
    /// `fec_percentage` into the active UDP video pipeline (useful for live E2E & FEC tests).
    pub fn push_video_frame_with_meta(
        &self,
        annex_b: Vec<u8>,
        is_idr: bool,
        host_processing_latency_100us: u16,
        fec_percentage: u8,
    ) -> bool {
        let tx = self
            .inner
            .lock()
            .expect("stream mutex poisoned")
            .video_tx
            .clone();
        if let Some(tx) = tx {
            tx.try_send(VideoFrameUnit {
                annex_b,
                is_idr,
                host_processing_latency_100us,
                rtp_timestamp_90khz: 0,
                fec_percentage,
            })
            .is_ok()
        } else {
            false
        }
    }

    /// Ensures the UDP video/audio sockets and real ENet control server are bound and listening.
    ///
    /// Called during RTSP `SETUP` so `SETUP` always returns the exact bound ephemeral/static
    /// `server_port` and captures early audio UDP pings sent before `PLAY`.
    pub async fn ensure_transport_bound(&self) -> Result<(u16, u16, u16), std::io::Error> {
        {
            let guard = self.inner.lock().expect("stream mutex poisoned");
            if let Some(ports) = guard.bound_ports {
                if guard.running.load(Ordering::Relaxed) {
                    return Ok(ports);
                }
            }
        }

        // Drain any leftover finished/stopping OS threads or UDP tasks before binding ports.
        let (stale_threads, stale_tasks) = {
            let mut guard = self.inner.lock().expect("stream mutex poisoned");
            if let Some(prev) = guard.shutdown_tx.take() {
                let _ = prev.send(true);
            }
            guard.running.store(false, Ordering::SeqCst);
            guard.bound_ports = None;
            guard.media_started = false;
            guard.video_tx = None;
            guard.audio_tx = None;
            let mut threads = std::mem::take(&mut guard.media_threads);
            if let Some(ctrl) = guard.control_thread.take() {
                threads.push(ctrl);
            }
            (threads, std::mem::take(&mut guard.async_tasks))
        };
        for t in stale_tasks {
            let _ = tokio::time::timeout(Duration::from_millis(500), t).await;
        }
        if !stale_threads.is_empty() {
            let _ = tokio::task::spawn_blocking(move || {
                for h in stale_threads {
                    let _ = h.join();
                }
            })
            .await;
        }

        let (
            session_gen,
            cfg,
            video_target,
            audio_target,
            stop_rx,
            running_flag,
            idr_requested_flag,
            desktop_switched_flag,
            monitor_bounds_arc,
            telemetry,
            observer,
            cleanup_hook,
            simulate_enet_error_flag,
        ) = {
            let mut guard = self.inner.lock().expect("stream mutex poisoned");
            guard.session_gen = guard.session_gen.wrapping_add(1);
            let default_inject = guard.default_inject_os_input;
            let default_cap = guard.default_enable_hardware_capture;
            let cfg = guard
                .active_config
                .get_or_insert_with(|| StreamSessionConfig {
                    inject_os_input: default_inject,
                    enable_hardware_capture: default_cap,
                    ..Default::default()
                })
                .clone();
            let (tx, rx) = watch::channel(false);
            guard.shutdown_tx = Some(tx);
            guard.running = Arc::new(AtomicBool::new(true));
            guard.simulate_enet_error = Arc::new(AtomicBool::new(false));
            guard.idr_requested = Arc::new(AtomicBool::new(false));
            guard.desktop_switched = Arc::new(AtomicBool::new(false));
            guard.capture_reopen_requested = Arc::new(AtomicBool::new(false));
            guard.capture_target = Arc::new(Mutex::new((
                cfg.use_virtual_display,
                cfg.target_output_name.clone(),
            )));
            guard.active_output_name = Arc::new(Mutex::new(None));
            guard.active_monitor_bounds = Arc::new(Mutex::new(None));
            (
                guard.session_gen,
                cfg,
                guard.client_video_addr,
                guard.client_audio_addr,
                rx,
                guard.running.clone(),
                guard.idr_requested.clone(),
                guard.desktop_switched.clone(),
                guard.active_monitor_bounds.clone(),
                guard.telemetry.clone(),
                guard.input_observer.clone(),
                guard.on_session_cleanup.clone(),
                guard.simulate_enet_error.clone(),
            )
        };

        let std_video_sock = std::net::UdpSocket::bind(("0.0.0.0", cfg.video_port))?;
        tune_std_udp_send_buffer(&std_video_sock, VIDEO_UDP_SNDBUF_BYTES);
        let std_video_tx_sock = std_video_sock.try_clone()?;
        std_video_sock.set_nonblocking(true)?;
        let video_sock = UdpSocket::from_std(std_video_sock)?;
        let audio_sock = UdpSocket::bind(("0.0.0.0", cfg.audio_port)).await?;
        let mut enet_control = EnetServer::bind(cfg.control_port, 4, CTRL_CHANNEL_COUNT)?;

        let vport = video_sock.local_addr()?.port();
        let cport = enet_control.local_port();
        let aport = audio_sock.local_addr()?.port();

        let (vid_tx, mut vid_rx) =
            tokio::sync::mpsc::channel::<VideoFrameUnit>(VIDEO_FRAME_QUEUE_CAPACITY);
        let (aud_tx, mut aud_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(32);

        {
            let mut guard = self.inner.lock().expect("stream mutex poisoned");
            guard.bound_ports = Some((vport, cport, aport));
            guard.video_tx = Some(vid_tx);
            guard.audio_tx = Some(aud_tx);
        }

        self.logs.info(
            "stream",
            format!(
                "Streaming transport bound (UDP video={vport}, ENet control={cport}, UDP audio={aport}, {}x{}@{} {:?})",
                cfg.width, cfg.height, cfg.fps, cfg.codec
            ),
        );

        // 1. Spawn dedicated OS thread for real ENet Control/Input server
        let ctrl_running = running_flag.clone();
        let ctrl_idr_requested = idr_requested_flag.clone();
        let ctrl_desktop_switched = desktop_switched_flag;
        let ctrl_monitor_bounds = monitor_bounds_arc;
        let ctrl_logs = self.logs.clone();
        let ctrl_telemetry = telemetry.clone();
        let ctrl_state_arc = self.inner.clone();
        let ctrl_cleanup_hook = cleanup_hook;
        let restart_hook = self.inner.lock().unwrap().on_video_restart.clone();
        let ctrl_sim_enet_err = simulate_enet_error_flag;
        let ctrl_default_inject_os = cfg.inject_os_input;
        let ctrl_handle = std::thread::Builder::new()
            .name("prismdesk-enet-control".to_string())
            .spawn(move || {
                elevate_realtime_thread_priority();
                let mut injector = Win32InputInjector::new();
                // Proactively attach control thread to the active input desktop on startup.
                injector.sync_input_desktop(true);

                let session_started_at = Instant::now();
                let mut ever_connected = false;
                let mut last_inject_os = ctrl_default_inject_os;
                let mut first_input_logged = false;
                let mut last_input_err_log: Option<Instant> = None;
                let mut suppressed_input_errs: u64 = 0;
                let mut last_decrypt_err_log: Option<Instant> = None;
                let mut last_parse_err_log: Option<Instant> = None;
                let mut fec_loss = FecLossFilter::default();

                let release_stuck_inputs =
                    |inj: &mut Win32InputInjector, inject_os: bool| {
                        let releases = if inject_os {
                            inj.release_all_held()
                        } else {
                            inj.take_release_events()
                        };
                        if !releases.is_empty() {
                            ctrl_logs.info(
                                "input",
                                format!(
                                    "Released {} held key/mouse input(s) on session teardown",
                                    releases.len()
                                ),
                            );
                            if let Some(ref obs) = observer {
                                for ev in releases {
                                    obs(ev);
                                }
                            }
                        }
                    };

                let trigger_auto_teardown =
                    |inj: &mut Win32InputInjector,
                     inject_os: bool,
                     reason_msg: &str,
                     cleanup_reason: SessionCleanupReason| {
                        release_stuck_inputs(inj, inject_os);
                        ctrl_logs.info("control", reason_msg);
                        let mut should_run_hook = false;
                        let mut media_to_join = Vec::new();
                        let mut tasks_to_abort = Vec::new();
                        if let Ok(mut guard) = ctrl_state_arc.lock() {
                            if guard.session_gen == session_gen {
                                if let Some(tx) = guard.shutdown_tx.take() {
                                    let _ = tx.send(true);
                                }
                                guard.running.store(false, Ordering::SeqCst);
                                guard.bound_ports = None;
                                guard.media_started = false;
                                guard.video_tx = None;
                                guard.audio_tx = None;
                                guard.active_config = None;
                                guard.client_video_addr = None;
                                guard.client_audio_addr = None;
                                media_to_join = std::mem::take(&mut guard.media_threads);
                                tasks_to_abort = std::mem::take(&mut guard.async_tasks);
                                should_run_hook = true;
                            }
                        }
                        // Strict teardown order: stop stream tasks & DXGI/WASAPI threads FIRST,
                        // then run cleanup hook (displays -> audio -> input guard -> optional lock).
                        for t in tasks_to_abort {
                            t.abort();
                        }
                        for h in media_to_join {
                            let _ = h.join();
                        }
                        if should_run_hook {
                            if let Some(ref hook) = ctrl_cleanup_hook {
                                hook(cleanup_reason);
                            }
                            // Let normal disconnect cleanup release media, privacy and lock first.
                            if matches!(cleanup_reason, SessionCleanupReason::ClientDisconnected)
                                && ctrl_telemetry.recovery_offered.swap(false, Ordering::AcqRel)
                            {
                                if let Some(hook) = &restart_hook {
                                    hook(&ctrl_telemetry);
                                }
                            }
                        }
                    };

                let mut active_peer_id: Option<u32> = None;
                let mut last_rtt_poll = Instant::now();
                let mut last_stale_key_check = Instant::now();

                while ctrl_running.load(Ordering::Relaxed) {
                    if last_stale_key_check.elapsed() >= Duration::from_secs(30) {
                        last_stale_key_check = Instant::now();
                        let stale = injector.take_stale_key_releases(Duration::from_secs(180));
                        if last_inject_os {
                            for ev in stale {
                                let _ = injector.inject_with_bounds(ev, None, false);
                            }
                        }
                    }
                    if let Some(pid) = active_peer_id {
                        if last_rtt_poll.elapsed() >= Duration::from_millis(500) {
                            last_rtt_poll = Instant::now();
                            if let Some(rtt_ms) = enet_control.peer_rtt_ms(pid) {
                                ctrl_telemetry
                                    .latest_enet_rtt_ms
                                    .store(rtt_ms, Ordering::Relaxed);
                                ctrl_telemetry
                                    .enet_rtt_sample_seq
                                    .fetch_add(1, Ordering::Release);
                            }
                        }
                    }

                    if !ever_connected
                        && session_started_at.elapsed() >= Duration::from_secs(25)
                    {
                        trigger_auto_teardown(
                            &mut injector,
                            last_inject_os,
                            "No ENet control peer connected within 25s; tearing down abandoned session",
                            SessionCleanupReason::AbandonedBeforeConnect,
                        );
                        break;
                    }

                    let service_res = if ctrl_sim_enet_err.swap(false, Ordering::SeqCst) {
                        Err(std::io::Error::new(
                            std::io::ErrorKind::ConnectionReset,
                            "simulated ENet control service error",
                        ))
                    } else {
                        enet_control.service(10)
                    };

                    let ev = match service_res {
                        Ok(Some(ev)) => ev,
                        Ok(None) => continue,
                        Err(e) => {
                            ctrl_telemetry
                                .enet_peer_connected
                                .store(false, Ordering::Release);
                            let reason = cleanup_reason_for_enet_error(ever_connected);
                            trigger_auto_teardown(
                                &mut injector,
                                last_inject_os,
                                &format!(
                                    "ENet control service error: {e}; tearing down active session ({reason:?})"
                                ),
                                reason,
                            );
                            break;
                        }
                    };

                    match ev {
                        EnetEvent::Connect {
                            peer_id,
                            peer_addr,
                            connect_data,
                        } => {
                            ever_connected = true;
                            active_peer_id = Some(peer_id);
                            last_rtt_poll = Instant::now();
                            let expected = ctrl_state_arc
                                .lock()
                                .ok()
                                .and_then(|g| g.active_config.as_ref().map(|c| c.control_connect_data))
                                .unwrap_or(0);
                            if expected != 0 && connect_data != 0 && connect_data != expected {
                                ctrl_logs.warn(
                                    "control",
                                    format!(
                                        "ENet control peer {peer_id} ({peer_addr}) connect_data mismatch: got {connect_data:#x}, expected {expected:#x}"
                                    ),
                                );
                            }
                            ctrl_telemetry
                                .enet_peer_connected
                                .store(true, Ordering::Release);
                            ctrl_logs.info(
                                "control",
                                format!("ENet control peer {peer_id} connected from {peer_addr}"),
                            );
                        }
                        EnetEvent::Disconnect {
                            peer_id,
                            peer_addr,
                            ..
                        } => {
                            ctrl_telemetry
                                .enet_peer_connected
                                .store(false, Ordering::Release);
                            trigger_auto_teardown(
                                &mut injector,
                                last_inject_os,
                                &format!(
                                    "ENet control peer {peer_id} disconnected ({peer_addr}); stopping active stream session"
                                ),
                                SessionCleanupReason::ClientDisconnected,
                            );
                            break;
                        }
                        EnetEvent::Receive {
                            peer_id: _,
                            peer_addr: _,
                            channel_id: _,
                            payload,
                        } => {
                            let (rikey, prefer_v2, inject_os) = {
                                let guard = ctrl_state_arc.lock().expect("stream mutex poisoned");
                                let c = guard.active_config.as_ref();
                                (
                                    c.map(|x| x.rikey).unwrap_or([0u8; 16]),
                                    c.map(|x| x.control_encryption_v2).unwrap_or(true),
                                    c.map(|x| x.inject_os_input).unwrap_or(true),
                                )
                            };

                            let Some(msg) = decode_control_packet(&payload, &rikey, prefer_v2) else {
                                let should_log = last_decrypt_err_log
                                    .map(|t| t.elapsed() >= Duration::from_secs(3))
                                    .unwrap_or(true);
                                if should_log {
                                    ctrl_logs.warn(
                                        "control",
                                        format!(
                                            "Failed to decode/decrypt ENet control packet ({} bytes, enc_v2={prefer_v2})",
                                            payload.len()
                                        ),
                                    );
                                    last_decrypt_err_log = Some(Instant::now());
                                }
                                continue;
                            };

                            match msg.packet_type {
                                CTL_PTYPE_REQUEST_IDR_GEN7_ENC | CTL_PTYPE_START_A_LEGACY => {
                                    ctrl_idr_requested.store(true, Ordering::Release);
                                    ctrl_telemetry.idr_requested.store(true, Ordering::Release);
                                    ctrl_telemetry
                                        .idr_request_count
                                        .fetch_add(1, Ordering::Relaxed);
                                }
                                CTL_PTYPE_START_B => {
                                    ctrl_telemetry
                                        .start_b_received
                                        .store(true, Ordering::Release);
                                }
                                CTL_PTYPE_PERIODIC_PING => {
                                    ctrl_telemetry
                                        .periodic_ping_count
                                        .fetch_add(1, Ordering::Relaxed);
                                }
                                CTL_PTYPE_LOSS_STATS => {
                                    ctrl_telemetry
                                        .periodic_ping_count
                                        .fetch_add(1, Ordering::Relaxed);
                                    if control_packet_indicates_loss(msg.packet_type, &msg.payload)
                                    {
                                        ctrl_telemetry
                                            .loss_events_pending
                                            .fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                                CTL_PTYPE_INVALIDATE_REF_FRAMES => {
                                    ctrl_idr_requested.store(true, Ordering::Release);
                                    ctrl_telemetry.idr_requested.store(true, Ordering::Release);
                                    ctrl_telemetry
                                        .idr_request_count
                                        .fetch_add(1, Ordering::Relaxed);
                                }
                                CTL_PTYPE_INPUT_GEN7 | CTL_PTYPE_INPUT_GEN5 => {
                                    if let Some(input_ev) =
                                        parse_moonlight_input_packet(&msg.payload)
                                    {
                                        ctrl_telemetry
                                            .input_event_count
                                            .fetch_add(1, Ordering::Relaxed);
                                        if !first_input_logged {
                                            first_input_logged = true;
                                            let bounds = ctrl_monitor_bounds
                                                .lock()
                                                .ok()
                                                .and_then(|g| *g);
                                            ctrl_logs.info(
                                                "input",
                                                format!(
                                                    "First client input event received: {input_ev:?} (inject_os={inject_os}, monitor_bounds={bounds:?})"
                                                ),
                                            );
                                        }
                                        if let Some(ref obs) = observer {
                                            obs(input_ev);
                                        }
                                        last_inject_os = inject_os;
                                        if inject_os {
                                            let bounds = ctrl_monitor_bounds
                                                .lock()
                                                .ok()
                                                .and_then(|g| *g);
                                            let switched = ctrl_desktop_switched
                                                .swap(false, Ordering::AcqRel);
                                            #[cfg(windows)]
                                            let checked = ctrl_telemetry.displayed_desktop.lock().ok()
                                                .and_then(|d| d.clone());
                                            #[cfg(windows)]
                                            let injected = injector.verify_displayed_desktop(checked.as_deref(), switched, input_ev)
                                                .and_then(|_| injector.inject_with_bounds(input_ev, bounds, false));
                                            #[cfg(not(windows))]
                                            let injected = injector.inject_with_bounds(input_ev, bounds, switched);
                                            if let Err(e) = injected {
                                                let should_log = last_input_err_log
                                                    .map(|t| t.elapsed() >= Duration::from_secs(3))
                                                    .unwrap_or(true);
                                                if should_log {
                                                    let suffix = if suppressed_input_errs > 0 {
                                                        format!(" (+{suppressed_input_errs} suppressed)")
                                                    } else {
                                                        String::new()
                                                    };
                                                    ctrl_logs.warn(
                                                        "input",
                                                        format!("SendInput skipped: {e}{suffix}"),
                                                    );
                                                    last_input_err_log = Some(Instant::now());
                                                    suppressed_input_errs = 0;
                                                } else {
                                                    suppressed_input_errs += 1;
                                                }
                                            }
                                        } else {
                                            // Still track pressed keys/buttons in non-OS test mode
                                            // so teardown releases are observable & verified.
                                            injector.record_event_state(input_ev);
                                        }
                                    } else if msg.payload.len() >= 8 {
                                        let magic = u32::from_le_bytes([
                                            msg.payload[4],
                                            msg.payload[5],
                                            msg.payload[6],
                                            msg.payload[7],
                                        ]);
                                        if magic != ENABLE_HAPTICS_MAGIC {
                                            let should_log = last_parse_err_log
                                                .map(|t| t.elapsed() >= Duration::from_secs(5))
                                                .unwrap_or(true);
                                            if should_log {
                                                ctrl_logs.warn(
                                                    "input",
                                                    format!(
                                                        "Ignored unrecognized/short Moonlight input packet (magic={magic:#010x}, len={})",
                                                        msg.payload.len()
                                                    ),
                                                );
                                                last_parse_err_log = Some(Instant::now());
                                            }
                                        }
                                    }
                                }
                                CTL_PTYPE_FRAME_FEC_STATUS => {
                                    if fec_loss.needs_backoff(&msg.payload, Instant::now()) {
                                        ctrl_telemetry
                                            .loss_events_pending
                                            .fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                                CTL_PTYPE_LTR_FRAME_ACK => {}
                                other => {
                                    ctrl_logs.debug(
                                        "control",
                                        format!("Unhandled control packet type {other:#06x}"),
                                    );
                                }
                            }
                        }
                    }
                }
                // Always release any remaining held keys/mouse buttons when the control loop exits
                // (e.g. external /cancel, RTSP TEARDOWN, or ServiceStopping).
                release_stuck_inputs(&mut injector, last_inject_os);
            })
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;

        // 2a. Async UDP video ping peer discovery task (never blocks Tokio workers with spin pacing)
        let shared_video_peer: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(video_target));
        let mut vid_stop = stop_rx.clone();
        let vid_state_arc = self.inner.clone();
        let vid_telemetry = telemetry.clone();
        let vid_peer_idr = idr_requested_flag;
        let vid_peer_logs = self.logs.clone();
        let vid_peer_slot_rx = shared_video_peer.clone();
        let vid_ping_task = tokio::spawn(async move {
            let mut ping_buf = [0u8; 64];
            let mut last_bad_ping_log: Option<Instant> = None;

            loop {
                tokio::select! {
                    _ = vid_stop.changed() => {
                        if *vid_stop.borrow() { break; }
                    }
                    Ok((n, from)) = video_sock.recv_from(&mut ping_buf) => {
                        let expected_ping = vid_state_arc
                            .lock()
                            .ok()
                            .and_then(|g| g.active_config.as_ref().map(|c| c.video_ping_payload))
                            .unwrap_or([0u8; 16]);
                        if is_valid_udp_ping(&ping_buf[..n], &expected_ping) {
                            let is_new_peer = vid_peer_slot_rx
                                .lock()
                                .map(|mut slot| {
                                    let changed = *slot != Some(from);
                                    *slot = Some(from);
                                    changed
                                })
                                .unwrap_or(false);
                            vid_telemetry.video_peer_discovered.store(true, Ordering::Release);
                            if is_new_peer {
                                vid_peer_idr.store(true, Ordering::Release);
                                vid_peer_logs.info(
                                    "stream",
                                    format!("Video UDP peer discovered: {from} (requested fresh IDR)"),
                                );
                            }
                        } else if last_bad_ping_log.map(|t| t.elapsed() >= Duration::from_secs(5)).unwrap_or(true) {
                            vid_peer_logs.warn(
                                "stream",
                                format!("Rejected mismatched/stale video UDP ping from {from} ({n} bytes)"),
                            );
                            last_bad_ping_log = Some(Instant::now());
                        }
                    }
                }
            }
        });

        // 2b. Dedicated real-time OS thread for packetization, RS FEC, and smooth microsecond UDP pacing
        let vid_tx_state_arc = self.inner.clone();
        let vid_tx_telemetry = telemetry.clone();
        let vid_tx_peer_slot = shared_video_peer;
        let vid_tx_handle = std::thread::Builder::new()
            .name("prismdesk-udp-video-tx".to_string())
            .spawn(move || {
                let _high_res_timer = HighResTimerGuard::acquire();
                elevate_realtime_thread_priority();
                let pace_timer = HighResWaitableTimer::new();
                let tx_start = Instant::now();
                let mut seq: u16 = 1;
                let mut spi: u32 = 0;
                let mut frame_idx: u32 = 0;

                while let Some(frame) = vid_rx.blocking_recv() {
                    let dst_opt = vid_tx_peer_slot.lock().ok().and_then(|g| *g);
                    let Some(dst) = dst_opt else { continue };
                    let (fps, packet_size) = vid_tx_state_arc
                        .lock()
                        .ok()
                        .and_then(|g| g.active_config.as_ref().map(|c| (c.fps.max(1), c.packet_size)))
                        .unwrap_or((60, DEFAULT_VIDEO_PACKET_SIZE));

                    frame_idx = frame_idx.wrapping_add(1);
                    if frame_idx == 0 {
                        frame_idx = 1;
                    }
                    // Prefer real wall-clock 90kHz RTP timestamp stamped at capture/encode; fallback to tx clock.
                    let ts = if frame.rtp_timestamp_90khz != 0 {
                        frame.rtp_timestamp_90khz
                    } else {
                        ((tx_start.elapsed().as_micros() * 90) / 1000) as u32
                    };
                    let pkts = packetize_video_frame_ex(
                        frame_idx,
                        frame.is_idr,
                        &mut seq,
                        &mut spi,
                        ts,
                        packet_size,
                        &frame.annex_b,
                        frame.host_processing_latency_100us,
                        frame.fec_percentage,
                    );
                    let pacing = compute_adaptive_frame_pacing(pkts.len(), fps);
                    let send_start = Instant::now();
                    for (idx, p) in pkts.iter().enumerate() {
                        let _ = std_video_tx_sock.send_to(p, dst);
                        if let Some(pace) = pacing {
                            if (idx + 1) % pace.batch_packets == 0 && idx + 1 < pkts.len() {
                                let batch_num = ((idx + 1) / pace.batch_packets) as u64;
                                let target_us = batch_num
                                    .saturating_mul(pace.batch_interval_us)
                                    .min(pace.max_frame_budget_us);
                                let target = Duration::from_micros(target_us);
                                let elapsed = send_start.elapsed();
                                if target > elapsed {
                                    let rem = target - elapsed;
                                    if rem >= Duration::from_micros(400) {
                                        pace_timer.sleep(rem);
                                    } else {
                                        while send_start.elapsed() < target {
                                            std::hint::spin_loop();
                                        }
                                    }
                                }
                            }
                        }
                    }
                    vid_tx_telemetry
                        .video_frames_sent
                        .fetch_add(1, Ordering::Relaxed);
                }
            })
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;

        // 3. Spawn async UDP audio sender + strict ping peer discovery task
        let mut aud_stop = stop_rx;
        let aud_state_arc = self.inner.clone();
        let aud_telemetry = telemetry;
        let aud_peer_logs = self.logs.clone();
        let aud_task = tokio::spawn(async move {
            let mut peer = audio_target;
            let mut ping_buf = [0u8; 64];
            let mut seq: u16 = 1;
            let mut ts: u32 = 0;
            let mut last_bad_ping_log: Option<Instant> = None;

            loop {
                tokio::select! {
                    _ = aud_stop.changed() => {
                        if *aud_stop.borrow() { break; }
                    }
                    Ok((n, from)) = audio_sock.recv_from(&mut ping_buf) => {
                        let expected_ping = aud_state_arc
                            .lock()
                            .ok()
                            .and_then(|g| g.active_config.as_ref().map(|c| c.audio_ping_payload))
                            .unwrap_or([0u8; 16]);
                        if is_valid_udp_ping(&ping_buf[..n], &expected_ping) {
                            let is_new_peer = peer != Some(from);
                            peer = Some(from);
                            aud_telemetry.audio_peer_discovered.store(true, Ordering::Release);
                            if is_new_peer {
                                aud_peer_logs.info(
                                    "audio",
                                    format!("Audio UDP peer discovered: {from}"),
                                );
                            }
                        } else if last_bad_ping_log.map(|t| t.elapsed() >= Duration::from_secs(5)).unwrap_or(true) {
                            aud_peer_logs.warn(
                                "audio",
                                format!("Rejected mismatched/stale audio UDP ping from {from} ({n} bytes)"),
                            );
                            last_bad_ping_log = Some(Instant::now());
                        }
                    }
                    Some(audio_bytes) = aud_rx.recv() => {
                        let Some(dst) = peer else { continue; };
                        let (rikey, rikey_id, enc_audio) = aud_state_arc
                            .lock()
                            .ok()
                            .and_then(|g| {
                                g.active_config
                                    .as_ref()
                                    .map(|c| (c.rikey, c.rikey_id, c.audio_encryption_enabled))
                            })
                            .unwrap_or(([0u8; 16], 0, true));
                        let rtp = packetize_audio(seq, ts, &rikey, rikey_id, enc_audio, &audio_bytes);
                        seq = seq.wrapping_add(1);
                        ts = ts.wrapping_add(240);
                        let _ = audio_sock.send_to(&rtp, dst).await;
                    }
                }
            }
        });

        {
            let mut guard = self.inner.lock().expect("stream mutex poisoned");
            // Hand off launch-level abandonment watchdog to the ENet control thread now that
            // transport sockets and ENet server are bound and running.
            guard.launch_gen = guard.launch_gen.wrapping_add(1);
            if let Some(wd) = guard.launch_watchdog_task.take() {
                wd.abort();
            }
            guard.control_thread = Some(ctrl_handle);
            guard.media_threads.push(vid_tx_handle);
            guard.async_tasks.push(vid_ping_task);
            guard.async_tasks.push(aud_task);
        }

        Ok((vport, cport, aport))
    }

    /// Starts transport (if not already bound during `SETUP`) and launches the DXGI/MFT video
    /// and WASAPI loopback audio capture threads (when `enable_hardware_capture == true`).
    pub async fn start_transport(&self) -> Result<(u16, u16, u16), std::io::Error> {
        let ports = self.ensure_transport_bound().await?;

        let (
            should_spawn_media,
            cfg,
            running_flag,
            idr_requested_flag,
            desktop_switched_flag,
            capture_reopen_flag,
            capture_target_arc,
            active_output_name_arc,
            monitor_bounds_arc,
            cursor_hub,
            vid_tx,
            aud_tx,
        ) = {
            let mut guard = self.inner.lock().expect("stream mutex poisoned");
            if guard.media_started {
                return Ok(ports);
            }
            guard.media_started = true;
            let cfg = guard.active_config.clone().unwrap_or_default();
            (
                cfg.enable_hardware_capture,
                cfg,
                guard.running.clone(),
                guard.idr_requested.clone(),
                guard.desktop_switched.clone(),
                guard.capture_reopen_requested.clone(),
                guard.capture_target.clone(),
                guard.active_output_name.clone(),
                guard.active_monitor_bounds.clone(),
                guard.cursor_hub.clone(),
                guard.video_tx.clone(),
                guard.audio_tx.clone(),
            )
        };

        if !should_spawn_media {
            return Ok(ports);
        }

        let mut spawned_handles = Vec::new();

        // Dedicated OS thread for DXGI capture + MFT hardware encode
        if let Some(vid_tx) = vid_tx {
            let vid_thread_stop = running_flag.clone();
            let vid_idr_requested = idr_requested_flag;
            let vid_desktop_switched = desktop_switched_flag;
            let vid_capture_reopen = capture_reopen_flag;
            let vid_capture_target = capture_target_arc;
            let vid_active_output_name = active_output_name_arc;
            let vid_monitor_bounds = monitor_bounds_arc;
            let vid_cursor_hub = cursor_hub;
            let vid_thread_logs = self.logs.clone();
            let vid_thread_cfg = cfg.clone();
            let vid_telemetry = self.telemetry();
            #[cfg(windows)]
            let paired_controller = self.active_client_info()
                .is_some_and(|client| !client.cert_fingerprint.is_empty());
            let spawn_res = std::thread::Builder::new()
                .name("prismdesk-video-cap-enc".to_string())
                .spawn(move || {
                    let _high_res_timer = HighResTimerGuard::acquire();
                    let _wake_lock = StreamWakeLock::acquire();
                    elevate_realtime_thread_priority();
                    let wait_timer = HighResWaitableTimer::new();

                    let (init_use_virtual, init_target_output) = vid_capture_target
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or((
                            vid_thread_cfg.use_virtual_display,
                            vid_thread_cfg.target_output_name.clone(),
                        ));
                    #[cfg(windows)]
                    let mut topology_guard = crate::vda::ExclusiveTopologyGuard::new();
                    #[cfg(windows)]
                    let mut last_topology_check = Instant::now();
                    #[cfg(windows)]
                    let try_reconcile_exclusive_topology =
                        |guard: &mut crate::vda::ExclusiveTopologyGuard, reason: &str| -> bool {
                            let is_virtual =
                                vid_capture_target.lock().map(|g| g.0).unwrap_or(false);
                            if !is_virtual {
                                return false;
                            }
                            let now = Instant::now();
                            if !guard.can_reapply(now) {
                                match crate::vda::probe_exclusive_virtual_topology_intact() {
                                    Some(true) => guard.record_intact(now),
                                    Some(false) => guard.record_drift(),
                                    None => {}
                                }
                                return false;
                            }
                            match crate::vda::reconcile_exclusive_virtual_topology() {
                                Ok(crate::vda::ExclusiveTopologyReconcileOutcome::NotExclusive) => {
                                    false
                                }
                                Ok(crate::vda::ExclusiveTopologyReconcileOutcome::Intact) => {
                                    guard.record_intact(now);
                                    false
                                }
                                Ok(crate::vda::ExclusiveTopologyReconcileOutcome::Reapplied {
                                    primary_output_name,
                                    prev_active_paths,
                                    prev_primary_pos,
                                }) => {
                                    guard.record_reapply(now);
                                    if let Ok(mut target) = vid_capture_target.lock() {
                                        if target.0 && !primary_output_name.is_empty() {
                                            target.1 = Some(primary_output_name.clone());
                                        }
                                    }
                                    vid_thread_logs.warn(
                                        "vda",
                                        format!(
                                            "Exclusive virtual display topology drifted ({reason}: prev_active_paths={prev_active_paths}, prev_primary_pos=({}, {})); reapplied exclusive primary on {primary_output_name}",
                                            prev_primary_pos.0, prev_primary_pos.1
                                        ),
                                    );
                                    true
                                }
                                Ok(crate::vda::ExclusiveTopologyReconcileOutcome::Recreated {
                                    primary_output_name,
                                }) => {
                                    guard.record_reapply(now);
                                    if let Ok(mut target) = vid_capture_target.lock() {
                                        if target.0 && !primary_output_name.is_empty() {
                                            target.1 = Some(primary_output_name.clone());
                                        }
                                    }
                                    vid_thread_logs.warn(
                                        "vda",
                                        format!(
                                            "Exclusive virtual display missing from active paths ({reason}); recreated exclusive primary on {primary_output_name}"
                                        ),
                                    );
                                    true
                                }
                                Err(e) => {
                                    guard.record_reapply(now);
                                    vid_thread_logs.warn(
                                        "vda",
                                        format!(
                                            "Exclusive virtual display topology reconcile failed ({reason}): {e}"
                                        ),
                                    );
                                    false
                                }
                            }
                        };

                    let mut capturer: Option<DxgiDesktopCapturer> = match DxgiDesktopCapturer::open_with_target(
                        init_use_virtual,
                        init_target_output.as_deref(),
                    ) {
                            Ok(cap) => {
                                let info = cap.active_output();
                                #[cfg(windows)]
                                let healed_off_origin = init_use_virtual
                                    && (info.left != 0 || info.top != 0)
                                    && try_reconcile_exclusive_topology(
                                        &mut topology_guard,
                                        "initial-open-off-origin",
                                    );
                                #[cfg(not(windows))]
                                let healed_off_origin = false;
                                if healed_off_origin {
                                    vid_capture_reopen.store(true, Ordering::Release);
                                    None
                                } else {
                                    if let Ok(mut b) = vid_monitor_bounds.lock() {
                                        *b = Some(info.monitor_bounds());
                                    }
                                    if let Ok(mut o) = vid_active_output_name.lock() {
                                        *o = Some(info.output_name.clone());
                                    }
                                    vid_desktop_switched.store(true, Ordering::Release);
                                    vid_thread_logs.info(
                                        "capture",
                                        format!(
                                            "DXGI Desktop Duplication opened: {} ({}x{} at ({},{}) on {})",
                                            info.output_name,
                                            info.width,
                                            info.height,
                                            info.left,
                                            info.top,
                                            info.adapter_name
                                        ),
                                    );
                                    Some(cap)
                                }
                            }
                            Err(e) => {
                                #[cfg(windows)]
                                if init_use_virtual
                                    && matches!(e, crate::capture::CaptureError::NoOutputFound)
                                    && try_reconcile_exclusive_topology(
                                        &mut topology_guard,
                                        "initial-open-no-output",
                                    )
                                {
                                    vid_capture_reopen.store(true, Ordering::Release);
                                }
                                vid_thread_logs.error(
                                    "capture",
                                    format!(
                                        "DxgiDesktopCapturer::open failed (retrying with fast backoff): {e}"
                                    ),
                                );
                                None
                            }
                        };

                    // Pixel-exact capture rule: never upscale a smaller host desktop (e.g. 1920x1080)
                    // up to a larger preset (e.g. 2560x1440), which destroys ClearType text and
                    // wastes WAN bandwidth. Encode at native capture pixels instead so the client gets
                    // a razor-sharp 1:1 source stream.
                    let (encode_w, encode_h) = if let Some(ref cap) = capturer {
                        let info = cap.active_output();
                        let cw = info.width & !1;
                        let ch = info.height & !1;
                        if cw >= 640
                            && ch >= 360
                            && cw <= vid_thread_cfg.width
                            && ch <= vid_thread_cfg.height
                            && (cw != vid_thread_cfg.width || ch != vid_thread_cfg.height)
                        {
                            vid_thread_logs.info(
                                "encoder",
                                format!(
                                    "Matching native capture {}x{} (requested {}x{}): skipping upscaling for pixel-exact text clarity",
                                    cw, ch, vid_thread_cfg.width, vid_thread_cfg.height
                                ),
                            );
                            (cw, ch)
                        } else {
                            (vid_thread_cfg.width & !1, vid_thread_cfg.height & !1)
                        }
                    } else {
                        (vid_thread_cfg.width & !1, vid_thread_cfg.height & !1)
                    };

                    let mut abr = AdaptiveBitrateController::with_fps(
                        vid_thread_cfg.bitrate_kbps,
                        vid_thread_cfg.fps,
                        Instant::now(),
                    );
                    abr.set_derp(vid_telemetry.via_derp.load(Ordering::Acquire), Instant::now());
                    let enc_cfg = EncoderConfig {
                        codec: vid_thread_cfg.codec,
                        width: encode_w.max(2),
                        height: encode_h.max(2),
                        fps: vid_thread_cfg.fps,
                        bitrate_kbps: abr.current_kbps(),
                        hdr_10bit: vid_thread_cfg.hdr,
                        color_range_full: vid_thread_cfg.color_range_full,
                        max_ref_frames: vid_thread_cfg.max_ref_frames,
                    };
                    let dst_w = (enc_cfg.width as usize).max(2);
                    let dst_h = (enc_cfg.height as usize).max(2);
                    let placeholder_nv12 = build_obsidian_placeholder_nv12(dst_w, dst_h);
                    let mut bgra_scratch = Vec::new();
                    let mut nv12_scratch = Vec::new();
                    let mut scaler_scratch = Nv12ScalerScratch::new();
                    #[cfg(windows)]
                    let start_bootstrap = |cap: &DxgiDesktopCapturer| {
                        let target = vid_capture_target.lock().ok()?;
                        if !target.0 { return None; }
                        let state = crate::lock_screen::Bootstrap::start(cap.active_output(), target.1.as_deref());
                        if state.is_some() {
                            vid_thread_logs.info("capture", "Requested Winlogon repaint on selected virtual display");
                        }
                        state
                    };
                    #[cfg(windows)]
                    let mut bootstrap = capturer.as_ref().and_then(start_bootstrap);
                    #[cfg(windows)]
                    let mut last_bootstrap_error = None;
                    #[cfg(windows)]
                    let mut wake = crate::lock_screen::FirstFrameWake::default();
                    let mut has_real_frame = false;
                    #[cfg(windows)]
                    let mut last_gpu_nv12: Option<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D> = None;
                    let mut gpu_path_failed = false;

                    let mut blocked_mfts: std::collections::HashSet<String> =
                        std::collections::HashSet::new();
                    let mut enc_failures = EncoderFailureTracker::default();
                    let mut dxgi_tracker = DxgiRecoveryTracker::default();
                    #[cfg(windows)]
                    let mut gdi_fallback_cap: Option<crate::capture::GdiDesktopCapturer> = None;

                    let open_encoder = |cap_opt: &Option<DxgiDesktopCapturer>,
                                        rate: u32,
                                        excluded: &mut std::collections::HashSet<String>|
                     -> Result<MftHardwareEncoder, crate::encoder::EncoderError> {
                        #[cfg(windows)]
                        {
                            let d3d_dev = cap_opt.as_ref().map(|c| c.d3d11_device());
                            let mut config = enc_cfg.clone();
                            config.bitrate_kbps = rate;
                            match MftHardwareEncoder::open_with_d3d11_excluding(
                                config.clone(),
                                d3d_dev.as_ref(),
                                excluded,
                            ) {
                                Ok(enc) => Ok(enc),
                                Err(_) if !excluded.is_empty() => {
                                    // All candidates were exhausted; clear blacklist once as last resort.
                                    excluded.clear();
                                    MftHardwareEncoder::open_with_d3d11(config, d3d_dev.as_ref())
                                }
                                Err(e) => Err(e),
                            }
                        }
                        #[cfg(not(windows))]
                        {
                            let _ = (cap_opt, rate, excluded);
                            MftHardwareEncoder::open(enc_cfg.clone())
                        }
                    };

                    let mut encoder: Option<MftHardwareEncoder> =
                        match open_encoder(&capturer, abr.current_kbps(), &mut blocked_mfts) {
                        Ok(enc) => {
                            if let Ok(mut name_slot) = vid_telemetry.encoder_name.lock() {
                                *name_slot = enc.friendly_name().to_string();
                            }
                            vid_telemetry
                                .is_hardware_encoder
                                .store(enc.is_hardware(), Ordering::Relaxed);
                            vid_telemetry
                                .d3d11_zero_copy
                                .store(enc.is_d3d11_zero_copy(), Ordering::Relaxed);
                            vid_telemetry
                                .color_range_full
                                .store(enc_cfg.color_range_full, Ordering::Relaxed);
                            vid_telemetry
                                .effective_bitrate_kbps
                                .store(enc_cfg.bitrate_kbps as u64, Ordering::Relaxed);
                            vid_telemetry
                                .fec_percentage
                                .store(DEFAULT_FEC_PERCENTAGE as u64, Ordering::Relaxed);

                            let msg = format!(
                                "Activated MFT encoder: '{}' (hw={}, d3d11_zero_copy={}, async={}, {:?} {}x{}@{} {}kbps full_range={} refs={})",
                                enc.friendly_name(),
                                enc.is_hardware(),
                                enc.is_d3d11_zero_copy(),
                                enc.is_async(),
                                enc_cfg.codec,
                                enc_cfg.width,
                                enc_cfg.height,
                                enc_cfg.fps,
                                enc_cfg.bitrate_kbps,
                                enc_cfg.color_range_full,
                                enc_cfg.max_ref_frames,
                            );
                            if enc.is_hardware() {
                                vid_thread_logs.info("encoder", msg);
                            } else {
                                vid_thread_logs.warn(
                                    "encoder",
                                    format!("SOFTWARE FALLBACK ACTIVE — {msg}"),
                                );
                            }
                            Some(enc)
                        }
                        Err(e) => {
                            vid_thread_logs.error(
                                "encoder",
                                format!(
                                    "MftHardwareEncoder::open failed ({:?} {}x{}@{}): {e}",
                                    enc_cfg.codec, enc_cfg.width, enc_cfg.height, enc_cfg.fps
                                ),
                            );
                            None
                        }
                    };

                    let stream_start = Instant::now();
                    let refine_budget = if vid_thread_cfg.bitrate_kbps >= 25_000 { 16 } else { 36 };
                    let mut pacer = CapturePacer::with_static_refine(vid_thread_cfg.fps, refine_budget);
                    let mut last_rtt_seq: u64 = 0;
                    let mut idr_gate = IdrDebounceGate::new(Duration::from_millis(IDR_DEBOUNCE_MS));
                    let mut bitrate_retry_at = stream_start;
                    let mut cap_retry_backoff_ms: u64 = 20;
                    let mut last_cap_retry = Instant::now();
                    let mut last_enc_retry = Instant::now();
                    let mut last_enc_err_log: Option<Instant> = None;
                    let mut recovery = VideoRecovery::default();
                    #[cfg(windows)]
                    let mut desktop_check = Instant::now();
                    let mut peer_seen_live = false;
                    let mut force_idr_immediate = false;
                    let mut fps_window_start = Instant::now();
                    let mut fps_window_frames: u64 = 0;
                    let sleep_ms = (1000 / vid_thread_cfg.fps.max(1)).clamp(4, 16) as u64;

                    while vid_thread_stop.load(Ordering::Relaxed) {
                        let now = Instant::now();
                        let stalled = vid_telemetry.video_peer_discovered.load(Ordering::Acquire)
                            && recovery.tick(now);
                        #[cfg(windows)]
                        let desktop_changed = if desktop_check.elapsed() >= Duration::from_millis(150) {
                            desktop_check = now;
                            let active = crate::input::windows_impl::input_desktop(false).ok();
                            (capturer.is_some() || encoder.is_some()) &&
                                (active.is_none() || active != crate::input::windows_impl::thread_desktop_name())
                        } else { false };
                        #[cfg(not(windows))]
                        let desktop_changed = false;
                        #[cfg(windows)]
                        if last_topology_check.elapsed() >= Duration::from_secs(2) {
                            last_topology_check = now;
                            if try_reconcile_exclusive_topology(&mut topology_guard, "periodic-2s") {
                                vid_capture_reopen.store(true, Ordering::Release);
                            }
                        }
                        if vid_capture_reopen.swap(false, Ordering::AcqRel) || stalled || desktop_changed {
                            #[cfg(windows)]
                            if let Ok(mut name) = vid_telemetry.displayed_desktop.lock() { *name = None; }
                            encoder = None;
                            capturer = None;
                            #[cfg(windows)]
                            {
                                gdi_fallback_cap = None;
                            }
                            if desktop_changed {
                                dxgi_tracker.reset();
                            }
                            gpu_path_failed = false;
                            nv12_scratch.clear();
                            last_enc_retry = now - Duration::from_secs(3);
                            vid_desktop_switched.store(true, Ordering::Release);
                            if !stalled {
                                recovery = VideoRecovery::default();
                                vid_telemetry.recovery_due.store(false, Ordering::Release);
                                vid_telemetry.recovery_offered.store(false, Ordering::Release);
                            } else if recovery.stalls == 2 {
                                #[cfg(windows)]
                                if vid_capture_target.lock().is_ok_and(|target| target.0) {
                                    match crate::vda::refresh_exclusive_virtual_display() {
                                        Ok(()) => vid_thread_logs.info("capture", "8s stall: reapplied exclusive virtual display"),
                                        Err(e) => vid_thread_logs.warn("capture", format!("Skipped virtual display refresh: {e}")),
                                    }
                                }
                            } else if recovery.stalls == 3 {
                                vid_thread_logs.warn("capture", "12s stall: offering one stream restart to paired controller");
                                vid_telemetry.recovery_due.store(true, Ordering::Release);
                            }
                            #[cfg(windows)]
                            {
                                last_gpu_nv12 = None;
                            }
                            cap_retry_backoff_ms = 20;
                            last_cap_retry = Instant::now() - Duration::from_secs(1);
                            force_idr_immediate = true;
                            vid_thread_logs.info(
                                "capture",
                                format!("Reopening capture and encoder (video stalled={stalled}, desktop changed={desktop_changed})"),
                            );
                        }

                        // Fast exponential backoff DXGI capture reopen (20ms -> 50ms -> 100ms -> 250ms -> 500ms).
                        // When DXGI circuit breaker trips into GDI fallback, probe DXGI recovery every 15s.
                        let want_dxgi_open = capturer.is_none()
                            && ((!dxgi_tracker.in_gdi_fallback()
                                && last_cap_retry.elapsed()
                                    >= Duration::from_millis(cap_retry_backoff_ms))
                                || dxgi_tracker.should_probe_dxgi(now));
                        if want_dxgi_open {
                            last_cap_retry = Instant::now();
                            let (use_virtual, target_output) = vid_capture_target
                                .lock()
                                .map(|g| g.clone())
                                .unwrap_or((
                                    vid_thread_cfg.use_virtual_display,
                                    vid_thread_cfg.target_output_name.clone(),
                                ));
                            match DxgiDesktopCapturer::open_with_target(
                                use_virtual,
                                target_output.as_deref(),
                            ) {
                                Ok(cap) => {
                                    let info = cap.active_output();
                                    #[cfg(windows)]
                                    if use_virtual
                                        && (info.left != 0 || info.top != 0)
                                        && try_reconcile_exclusive_topology(
                                            &mut topology_guard,
                                            "dxgi-reopen-off-origin",
                                        )
                                    {
                                        last_topology_check = Instant::now();
                                        drop(cap);
                                        vid_capture_reopen.store(true, Ordering::Release);
                                        continue;
                                    }
                                    cap_retry_backoff_ms = 20;
                                    dxgi_tracker.on_dxgi_reopened(Instant::now());
                                    #[cfg(windows)]
                                    {
                                        gdi_fallback_cap = None;
                                    }
                                    if let Ok(mut b) = vid_monitor_bounds.lock() {
                                        *b = Some(info.monitor_bounds());
                                    }
                                    if let Ok(mut o) = vid_active_output_name.lock() {
                                        *o = Some(info.output_name.clone());
                                    }
                                    #[cfg(windows)]
                                    if let Some(ref mut enc) = encoder {
                                        if enc.is_d3d11_zero_copy() {
                                            gpu_path_failed = !enc.rebind_d3d11_device(&cap.d3d11_device());
                                            vid_telemetry.d3d11_zero_copy.store(!gpu_path_failed, Ordering::Relaxed);
                                            if !gpu_path_failed {
                                                // A CPU fallback frame may belong to a previous desktop.
                                                nv12_scratch.clear();
                                            }
                                        }
                                    }
                                    vid_desktop_switched.store(true, Ordering::Release);
                                    vid_idr_requested.store(true, Ordering::Release);
                                    force_idr_immediate = true;
                                    vid_thread_logs.info(
                                        "capture",
                                        format!(
                                            "DXGI Desktop Duplication recovered: {} ({}x{} at ({},{}) on {}; requested fresh IDR)",
                                            info.output_name,
                                            info.width,
                                            info.height,
                                            info.left,
                                            info.top,
                                            info.adapter_name
                                        ),
                                    );
                                    #[cfg(windows)]
                                    { bootstrap = start_bootstrap(&cap); }
                                    capturer = Some(cap);
                                }
                                Err(e) => {
                                    #[cfg(windows)]
                                    if use_virtual
                                        && matches!(e, crate::capture::CaptureError::NoOutputFound)
                                        && try_reconcile_exclusive_topology(
                                            &mut topology_guard,
                                            "dxgi-open-no-output",
                                        )
                                    {
                                        last_topology_check = Instant::now();
                                        dxgi_tracker.reset();
                                        cap_retry_backoff_ms = 20;
                                        last_cap_retry = Instant::now() - Duration::from_secs(1);
                                        vid_capture_reopen.store(true, Ordering::Release);
                                        continue;
                                    }
                                    cap_retry_backoff_ms = match cap_retry_backoff_ms {
                                        0..=20 => 50,
                                        21..=50 => 100,
                                        51..=100 => 250,
                                        _ => 500,
                                    };
                                    let tripped = dxgi_tracker.record_dxgi_failure(Instant::now());
                                    if tripped {
                                        vid_thread_logs.warn(
                                            "capture",
                                            format!(
                                                "DXGI open tripped circuit breaker ({e}); activating general GDI fallback capture"
                                            ),
                                        );
                                    } else {
                                        vid_thread_logs.error(
                                            "capture",
                                            format!(
                                                "DxgiDesktopCapturer::open retry failed (next in {cap_retry_backoff_ms}ms): {e}"
                                            ),
                                        );
                                    }
                                }
                            }
                        }

                        // Retry MFT encoder open every 2s (or immediately after blacklisting a broken MFT)
                        let has_capture_source = capturer.is_some() || dxgi_tracker.in_gdi_fallback();
                        if encoder.is_none()
                            && has_capture_source
                            && last_enc_retry.elapsed() >= Duration::from_secs(2)
                        {
                            last_enc_retry = Instant::now();
                            match open_encoder(&capturer, abr.current_kbps(), &mut blocked_mfts) {
                                Ok(enc) => {
                                    enc_failures.on_new_encoder();
                                    if let Ok(mut name_slot) = vid_telemetry.encoder_name.lock() {
                                        *name_slot = enc.friendly_name().to_string();
                                    }
                                    vid_telemetry
                                        .is_hardware_encoder
                                        .store(enc.is_hardware(), Ordering::Relaxed);
                                    vid_telemetry
                                        .d3d11_zero_copy
                                        .store(enc.is_d3d11_zero_copy(), Ordering::Relaxed);
                                    vid_idr_requested.store(true, Ordering::Release);
                                    force_idr_immediate = true;
                                    vid_thread_logs.info(
                                        "encoder",
                                        format!(
                                            "Activated MFT encoder on retry: '{}' (hw={}, zero_copy={}, async={})",
                                            enc.friendly_name(),
                                            enc.is_hardware(),
                                            enc.is_d3d11_zero_copy(),
                                            enc.is_async()
                                        ),
                                    );
                                    encoder = Some(enc);
                                }
                                Err(e) => {
                                    vid_thread_logs.error(
                                        "encoder",
                                        format!("MftHardwareEncoder::open retry failed: {e}"),
                                    );
                                }
                            }
                        }

                        // Apply dual-loop adaptive bitrate, FEC & congestion FPS control driven by
                        // client LOSS_STATS / FEC_STATUS plus ENet RTT queuing excess delay.
                        let now_loop = Instant::now();
                        let loss_events =
                            vid_telemetry.loss_events_pending.swap(0, Ordering::AcqRel);
                        let old_rate = abr.current_kbps();
                        abr.set_derp(vid_telemetry.via_derp.load(Ordering::Acquire), now_loop);

                        let cur_rtt_seq =
                            vid_telemetry.enet_rtt_sample_seq.load(Ordering::Acquire);
                        if cur_rtt_seq != last_rtt_seq {
                            last_rtt_seq = cur_rtt_seq;
                            let rtt_ms = vid_telemetry.latest_enet_rtt_ms.load(Ordering::Relaxed);
                            if rtt_ms > 0 {
                                let (_, fps_changed) = abr.on_rtt_sample(rtt_ms, now_loop);
                                if let Some(new_fps) = fps_changed {
                                    pacer.set_target_fps(new_fps);
                                    vid_thread_logs.info(
                                        "qos",
                                        format!(
                                            "RTT congestion control adjusted pacing FPS to {new_fps} (rtt={rtt_ms}ms, target={}kbps)",
                                            abr.current_kbps()
                                        ),
                                    );
                                }
                            }
                        }

                        if loss_events > 0 {
                            abr.on_loss(now_loop);
                        } else {
                            abr.tick_clean_gated(now_loop);
                        }
                        if let Some(ref mut enc) = encoder {
                            let target = abr.current_kbps();
                            if enc.config().bitrate_kbps != target
                                && (target != old_rate || now_loop >= bitrate_retry_at)
                            {
                                if !enc.update_bitrate_kbps(target) {
                                    bitrate_retry_at = now_loop + Duration::from_secs(2);
                                }
                            }
                            vid_telemetry.effective_bitrate_kbps.store(
                                enc.config().bitrate_kbps as u64, Ordering::Relaxed,
                            );
                        }
                        let active_fec_pct = abr.fec_percentage();
                        vid_telemetry
                            .fec_percentage
                            .store(active_fec_pct as u64, Ordering::Relaxed);

                        let peer_ready =
                            vid_telemetry.video_peer_discovered.load(Ordering::Acquire);
                        // Consume both signals even on forced frames; retain a coalesced
                        // request across debounce, empty captures and queue backpressure.
                        recovery.pending |= vid_idr_requested.swap(false, Ordering::AcqRel);
                        recovery.pending |= vid_telemetry.idr_requested.swap(false, Ordering::AcqRel);
                        let idr_pending = force_idr_immediate || (recovery.pending && idr_gate.ready(now_loop));

                        // Pace capture/encode to configured target FPS (coalesce excess 120/144/240Hz frames)
                        if peer_ready && !idr_pending {
                            if let Some(delay) = pacer.pace_delay(Instant::now()) {
                                wait_timer.sleep(delay);
                            }
                        }

                        let frame_started = Instant::now();
                        let timeout_ms = pacer.acquire_timeout_ms();
                        let use_gpu_zero_copy = !gpu_path_failed
                            && encoder.as_ref().is_some_and(|e| e.is_d3d11_zero_copy());

                        let mut is_new_real_frame = false;
                        let mut should_encode = false;
                        let mut should_drain_only = false;
                        let mut was_pure_cursor = false;
                        let mut drop_capturer = false;

                        if let Some(ref mut cap) = capturer {
                            let cap_t0 = Instant::now();
                            #[cfg(windows)]
                            let gpu_handled = if use_gpu_zero_copy {
                                match cap.poll_gpu_nv12(
                                    timeout_ms,
                                    enc_cfg.width,
                                    enc_cfg.height,
                                    enc_cfg.color_range_full,
                                    Some(&vid_cursor_hub),
                                ) {
                                    Ok(crate::capture::GpuCaptureOutcome::Frame {
                                        nv12_texture,
                                        ..
                                    }) => {
                                        dxgi_tracker.on_dxgi_frame();
                                        vid_telemetry
                                            .record_capture_us(cap_t0.elapsed().as_micros() as u64);
                                        nv12_scratch.clear();
                                        last_gpu_nv12 = Some(nv12_texture);
                                        if !has_real_frame {
                                            has_real_frame = true;
                                            vid_idr_requested.store(true, Ordering::Release);
                                            force_idr_immediate = true;
                                        }
                                        is_new_real_frame = true;
                                        should_encode = true;
                                        true
                                    }
                                    Ok(crate::capture::GpuCaptureOutcome::PureCursor) => {
                                        was_pure_cursor = true;
                                        true
                                    }
                                    Ok(crate::capture::GpuCaptureOutcome::Timeout) => true,
                                    Err(crate::capture::CaptureError::AccessLost) => {
                                        let tripped = dxgi_tracker.record_dxgi_failure(Instant::now());
                                        vid_thread_logs.warn(
                                            "capture",
                                            if tripped {
                                                "DXGI GPU capture access lost repeatedly; switching to general GDI fallback"
                                            } else {
                                                "DXGI GPU capture access lost; reopening with fast backoff"
                                            },
                                        );
                                        vid_desktop_switched.store(true, Ordering::Release);
                                        drop_capturer = true;
                                        last_gpu_nv12 = None;
                                        last_cap_retry = Instant::now();
                                        force_idr_immediate = true;
                                        true
                                    }
                                    Err(e) => {
                                        vid_thread_logs.warn(
                                            "capture",
                                            format!(
                                                "GPU VideoProcessor NV12 path unavailable ({e}); falling back to CPU NV12"
                                            ),
                                        );
                                        gpu_path_failed = true;
                                        last_gpu_nv12 = None;
                                        vid_telemetry
                                            .d3d11_zero_copy
                                            .store(false, Ordering::Relaxed);
                                        false
                                    }
                                }
                            } else {
                                false
                            };
                            #[cfg(not(windows))]
                            let gpu_handled = false;

                            if !gpu_handled {
                                match cap.acquire_frame_detailed_into(
                                    timeout_ms,
                                    &mut bgra_scratch,
                                    Some(&vid_cursor_hub),
                                ) {
                                    Ok(CaptureStatus::Frame {
                                        width: fw,
                                        height: fh,
                                        recovered_from_access_lost,
                                        ..
                                    }) => {
                                        dxgi_tracker.on_dxgi_frame();
                                        scaler_scratch.convert_into_with_range(
                                            &bgra_scratch,
                                            fw as usize,
                                            fh as usize,
                                            dst_w,
                                            dst_h,
                                            enc_cfg.color_range_full,
                                            &mut nv12_scratch,
                                        );
                                        vid_telemetry
                                            .record_capture_us(cap_t0.elapsed().as_micros() as u64);
                                        if recovered_from_access_lost {
                                            let info = cap.active_output();
                                            #[cfg(windows)]
                                            if (info.left != 0 || info.top != 0)
                                                && try_reconcile_exclusive_topology(
                                                    &mut topology_guard,
                                                    "cpu-access-lost-off-origin",
                                                )
                                            {
                                                last_topology_check = Instant::now();
                                                drop_capturer = true;
                                                vid_capture_reopen.store(true, Ordering::Release);
                                            }
                                            if let Ok(mut b) = vid_monitor_bounds.lock() {
                                                *b = Some(info.monitor_bounds());
                                            }
                                            if let Ok(mut o) = vid_active_output_name.lock() {
                                                *o = Some(info.output_name.clone());
                                            }
                                            vid_desktop_switched.store(true, Ordering::Release);
                                            vid_idr_requested.store(true, Ordering::Release);
                                            force_idr_immediate = true;
                                        }
                                        if !has_real_frame {
                                            has_real_frame = true;
                                            vid_idr_requested.store(true, Ordering::Release);
                                            force_idr_immediate = true;
                                        }
                                        is_new_real_frame = true;
                                        should_encode = true;
                                    }
                                    Ok(CaptureStatus::PureCursor) => {
                                        was_pure_cursor = true;
                                    }
                                    Ok(CaptureStatus::Timeout) => {}
                                    Err(e) => {
                                        let tripped = dxgi_tracker.record_dxgi_failure(Instant::now());
                                        vid_thread_logs.warn(
                                            "capture",
                                            format!(
                                                "DXGI capture error ({}): {e}",
                                                if tripped {
                                                    "tripped circuit breaker -> GDI fallback"
                                                } else {
                                                    "reopening with fast backoff"
                                                }
                                            ),
                                        );
                                        vid_desktop_switched.store(true, Ordering::Release);
                                        drop_capturer = true;
                                        last_cap_retry = Instant::now();
                                        force_idr_immediate = true;
                                    }
                                }
                            }
                        } else if dxgi_tracker.in_gdi_fallback() {
                            #[cfg(windows)]
                            {
                                let cap_t0 = Instant::now();
                                if gdi_fallback_cap.is_none() {
                                    let (use_virtual, target_output) = vid_capture_target
                                        .lock()
                                        .map(|g| g.clone())
                                        .unwrap_or((
                                            vid_thread_cfg.use_virtual_display,
                                            vid_thread_cfg.target_output_name.clone(),
                                        ));
                                    if let Ok(outputs) = crate::capture::enumerate_dxgi_outputs() {
                                        if let Some(chosen) = crate::capture::select_capture_output_with_target(
                                            &outputs,
                                            use_virtual,
                                            target_output.as_deref(),
                                        ) {
                                            if let Ok(gdi) = crate::capture::GdiDesktopCapturer::open(
                                                &chosen.output_name,
                                                chosen.width,
                                                chosen.height,
                                            ) {
                                                if let Ok(mut b) = vid_monitor_bounds.lock() {
                                                    *b = Some(chosen.monitor_bounds());
                                                }
                                                if let Ok(mut o) = vid_active_output_name.lock() {
                                                    *o = Some(chosen.output_name.clone());
                                                }
                                                vid_thread_logs.info(
                                                    "capture",
                                                    format!(
                                                        "General GDI fallback opened on {} ({}x{})",
                                                        chosen.output_name, chosen.width, chosen.height
                                                    ),
                                                );
                                                gdi_fallback_cap = Some(gdi);
                                            }
                                        }
                                    }
                                }
                                if let Some(ref mut gdi) = gdi_fallback_cap {
                                    match gdi.capture_if_changed(&mut bgra_scratch) {
                                        Ok(true) => {
                                            let (gw, gh) = gdi.dimensions();
                                            scaler_scratch.convert_into_with_range(
                                                &bgra_scratch,
                                                gw as usize,
                                                gh as usize,
                                                dst_w,
                                                dst_h,
                                                enc_cfg.color_range_full,
                                                &mut nv12_scratch,
                                            );
                                            vid_telemetry.record_capture_us(
                                                cap_t0.elapsed().as_micros() as u64,
                                            );
                                            last_gpu_nv12 = None;
                                            if !has_real_frame {
                                                has_real_frame = true;
                                                vid_idr_requested.store(true, Ordering::Release);
                                                force_idr_immediate = true;
                                            }
                                            is_new_real_frame = true;
                                            should_encode = true;
                                        }
                                        Ok(false) => {
                                            wait_timer.sleep(Duration::from_millis(sleep_ms));
                                        }
                                        Err(_) => {
                                            gdi_fallback_cap = None;
                                            wait_timer.sleep(Duration::from_millis(sleep_ms));
                                        }
                                    }
                                } else {
                                    wait_timer.sleep(Duration::from_millis(sleep_ms));
                                }
                            }
                            #[cfg(not(windows))]
                            {
                                wait_timer.sleep(Duration::from_millis(sleep_ms));
                            }
                        } else {
                            // Capture unavailable temporarily (e.g. UAC / desktop transition): keep stream alive
                            wait_timer.sleep(Duration::from_millis(sleep_ms));
                        }
                        if drop_capturer {
                            #[cfg(windows)]
                            {
                                last_gpu_nv12 = None;
                                if let Ok(mut name) = vid_telemetry.displayed_desktop.lock() { *name = None; }
                            }
                            nv12_scratch.clear();
                            encoder = None;
                            capturer = None;
                            gpu_path_failed = false;
                            last_enc_retry = Instant::now() - Duration::from_secs(3);
                            continue;
                        }

                        #[cfg(windows)]
                        if is_new_real_frame {
                            if bootstrap.take().is_some() {
                                vid_thread_logs.info("capture", "Winlogon DXGI delivered a real frame");
                            }
                        } else if let (Some(state), Some(cap)) = (&mut bootstrap, &capturer) {
                            let info = cap.active_output();
                            let first = !state.streaming;
                            let started = Instant::now();
                            match state.poll(info, &mut bgra_scratch) {
                                Ok(true) => {
                                    scaler_scratch.convert_into_with_range(
                                        &bgra_scratch, info.width as usize, info.height as usize,
                                        dst_w, dst_h, enc_cfg.color_range_full, &mut nv12_scratch,
                                    );
                                    vid_telemetry.record_capture_us(started.elapsed().as_micros() as u64);
                                    if first {
                                        vid_thread_logs.info("capture", "Winlogon GDI supplied first frame; continuing DXGI polling");
                                        force_idr_immediate = true;
                                        vid_idr_requested.store(true, Ordering::Release);
                                    }
                                    last_gpu_nv12 = None;
                                    has_real_frame = true;
                                    is_new_real_frame = true;
                                    should_encode = true;
                                }
                                Ok(false) => {}
                                Err(reason) => {
                                    if last_bootstrap_error != Some(reason) {
                                        vid_thread_logs.warn("capture", format!("Winlogon fallback rejected: {reason}"));
                                        last_bootstrap_error = Some(reason);
                                    }
                                    if state.streaming {
                                        nv12_scratch.clear();
                                        state.streaming = false;
                                        if let Ok(mut name) = vid_telemetry.displayed_desktop.lock() { *name = None; }
                                    }
                                }
                            }
                        }

                        #[cfg(windows)]
                        if !has_real_frame
                            && paired_controller
                            && peer_ready
                            && vid_telemetry.enet_peer_connected.load(Ordering::Acquire)
                            && vid_thread_stop.load(Ordering::Acquire)
                        {
                            let capture_ready = capturer.as_ref().is_some_and(|cap| {
                                let output = &cap.active_output().output_name;
                                vid_capture_target.lock().ok().is_some_and(|target| {
                                    crate::lock_screen::capture_target_allows_first_frame_wake(
                                        output,
                                        target.0,
                                        target.1.as_deref(),
                                        crate::vda::is_exclusive_virtual_output,
                                    )
                                })
                            });
                            if capture_ready {
                                if let Some(attempt) = wake.due(Instant::now()) {
                                    let attempt_no = match attempt {
                                        crate::lock_screen::WakeAttempt::Initial => 1,
                                        crate::lock_screen::WakeAttempt::Retry => 2,
                                    };
                                    match crate::lock_screen::wake_stalled_first_frame(attempt) {
                                        Ok(crate::lock_screen::WakeOutcome::WokeMouse {
                                            desktop,
                                            locked,
                                            redraw,
                                        }) => {
                                            let locked_str = match locked {
                                                Some(true) => "true",
                                                Some(false) => "false",
                                                None => "unknown",
                                            };
                                            let action = if redraw {
                                                "sent 1px relative mouse wake + desktop redraw"
                                            } else {
                                                "sent 1px relative mouse wake"
                                            };
                                            vid_thread_logs.info(
                                                "capture",
                                                format!(
                                                    "First-frame wake (attempt {attempt_no}, desktop={desktop}, locked={locked_str}): {action}"
                                                ),
                                            );
                                        }
                                        Ok(crate::lock_screen::WakeOutcome::DismissedScreensaver) => {
                                            vid_thread_logs.info(
                                                "capture",
                                                format!(
                                                    "First-frame wake (attempt {attempt_no}): dismissed active screensaver desktop"
                                                ),
                                            );
                                        }
                                        Ok(crate::lock_screen::WakeOutcome::SkippedInactiveSession) => {
                                            vid_thread_logs.info(
                                                "capture",
                                                format!(
                                                    "Skipped first-frame wake (attempt {attempt_no}): session is not active interactive"
                                                ),
                                            );
                                        }
                                        Ok(crate::lock_screen::WakeOutcome::SkippedDesktopMismatch {
                                            thread,
                                            active,
                                        }) => {
                                            vid_thread_logs.info(
                                                "capture",
                                                format!(
                                                    "Skipped first-frame wake (attempt {attempt_no}): desktop mismatch (thread={thread:?}, active={active:?})"
                                                ),
                                            );
                                        }
                                        Err(e) => vid_thread_logs.warn(
                                            "capture",
                                            format!("First-frame wake (attempt {attempt_no}) failed: {e}"),
                                        ),
                                    }
                                }
                            }
                        }
                        #[cfg(windows)]
                        if is_new_real_frame && wake.record_frame() {
                            vid_thread_logs.info("capture", "First real frame received after display wake");
                        }

                        // Handle static desktop / pure-cursor wakeups without spinning CPU or trapping MFT frames
                        if peer_ready && !should_encode {
                            let mft_in_flight =
                                encoder.as_ref().map(|e| e.in_flight_frames()).unwrap_or(0);
                            match pacer.on_static_tick(
                                Instant::now(),
                                stream_start,
                                idr_pending,
                                mft_in_flight,
                            ) {
                                StaticStepAction::EncodeKeepalive => {
                                    should_encode = true;
                                }
                                StaticStepAction::DrainMftOnly => {
                                    should_drain_only = true;
                                }
                                StaticStepAction::Idle => {
                                    if was_pure_cursor {
                                        // Prevent 1000Hz mouse-move busy spin while desktop pixels are static
                                        wait_timer.sleep(Duration::from_millis(2));
                                    }
                                }
                            }
                        }

                        // Wait until UDP video peer is discovered before clearing initial idr_requested
                        // so the very first frame transmitted to the client is always a fresh IDR!
                        if !peer_ready || (!should_encode && !should_drain_only) {
                            continue;
                        }

                        if let Some(ref mut enc) = encoder {
                            #[cfg(windows)]
                            let has_gpu_tex = !gpu_path_failed
                                && enc.is_d3d11_zero_copy()
                                && last_gpu_nv12.is_some();
                            #[cfg(not(windows))]
                            let has_gpu_tex = false;
                            let has_cpu_nv12 =
                                has_real_frame && nv12_scratch.len() == placeholder_nv12.len();

                            // Never inject obsidian black `&placeholder_nv12` frames once at least
                            // one real desktop frame has been captured (prevents black-frame flashes
                            // during transient DXGI AccessLost / display-switch recovery).
                            if should_encode
                                && !should_drain_only
                                && !has_gpu_tex
                                && !has_cpu_nv12
                                && !should_encode_placeholder_keepalive(
                                    has_real_frame,
                                    has_gpu_tex,
                                    has_cpu_nv12,
                                )
                            {
                                continue;
                            }

                            let first_after_peer = !peer_seen_live;
                            peer_seen_live = true;

                            let immediate_idr = first_after_peer || force_idr_immediate;
                            recovery.pending |= immediate_idr;
                            if should_encode && vid_tx.capacity() == 0 {
                                vid_telemetry.frames_dropped.fetch_add(1, Ordering::Relaxed);
                                wait_timer.sleep(Duration::from_millis(2));
                                continue;
                            }
                            if !should_drain_only && recovery.pending &&
                                idr_gate.should_emit_idr(Instant::now(), immediate_idr) {
                                force_idr_immediate = false;
                                recovery.requested(Instant::now());
                                if !matches!(enc.request_keyframe(), Ok(true)) {
                                    vid_thread_logs.warn("encoder", "MFT rejected keyframe request; waiting for IDR before retry");
                                }
                            }

                            let pts_100ns = (stream_start.elapsed().as_nanos() / 100) as i64;
                            let enc_t0 = Instant::now();

                            let enc_result = if should_drain_only {
                                enc.drain_ready_outputs(Duration::from_millis(4))
                            } else {
                                #[cfg(windows)]
                                let gpu_tex_opt = if has_gpu_tex {
                                    last_gpu_nv12.as_ref()
                                } else {
                                    None
                                };
                                #[cfg(windows)]
                                {
                                    if let Some(tex) = gpu_tex_opt {
                                        match enc.encode_d3d11_nv12_all(tex, pts_100ns) {
                                            Ok(frames) => Ok(frames),
                                            Err(e) => {
                                                vid_thread_logs.warn(
                                                    "encoder",
                                                    format!(
                                                        "D3D11 zero-copy encode failed ({e}); switching to CPU NV12 path"
                                                    ),
                                                );
                                                gpu_path_failed = true;
                                                last_gpu_nv12 = None;
                                                vid_telemetry
                                                    .d3d11_zero_copy
                                                    .store(false, Ordering::Relaxed);
                                                if has_cpu_nv12 {
                                                    enc.encode_nv12_all(
                                                        nv12_scratch.as_slice(),
                                                        pts_100ns,
                                                    )
                                                } else if should_encode_placeholder_keepalive(
                                                    has_real_frame,
                                                    false,
                                                    false,
                                                ) {
                                                    enc.encode_nv12_all(
                                                        &placeholder_nv12,
                                                        pts_100ns,
                                                    )
                                                } else {
                                                    force_idr_immediate = true;
                                                    Ok(Vec::new())
                                                }
                                            }
                                        }
                                    } else if has_cpu_nv12 {
                                        enc.encode_nv12_all(nv12_scratch.as_slice(), pts_100ns)
                                    } else if should_encode_placeholder_keepalive(
                                        has_real_frame,
                                        false,
                                        false,
                                    ) {
                                        enc.encode_nv12_all(&placeholder_nv12, pts_100ns)
                                    } else {
                                        Ok(Vec::new())
                                    }
                                }
                                #[cfg(not(windows))]
                                {
                                    if has_cpu_nv12 {
                                        enc.encode_nv12_all(nv12_scratch.as_slice(), pts_100ns)
                                    } else if should_encode_placeholder_keepalive(
                                        has_real_frame,
                                        false,
                                        false,
                                    ) {
                                        enc.encode_nv12_all(&placeholder_nv12, pts_100ns)
                                    } else {
                                        Ok(Vec::new())
                                    }
                                }
                            };

                            let mut blacklist_broken_mft: Option<String> = None;
                            match enc_result {
                                Ok(frames) => {
                                    enc_failures.on_success(frames.len());
                                    if !should_drain_only {
                                        vid_telemetry
                                            .record_encode_us(enc_t0.elapsed().as_micros() as u64);
                                        if is_new_real_frame {
                                            let enc_now = Instant::now();
                                            pacer.mark_active_frame_encoded(enc_now);
                                            abr.record_active_frame(enc_now);
                                        } else {
                                            pacer.mark_keepalive_encoded(Instant::now());
                                        }
                                    }
                                    let host_proc_100us =
                                        ((frame_started.elapsed().as_micros() / 100) as u32)
                                            .min(0xFFFE) as u16;
                                    let rtp_ts_90khz =
                                        ((stream_start.elapsed().as_micros() * 90) / 1000) as u32;

                                    for nal in frames {
                                        vid_telemetry
                                            .frames_encoded
                                            .fetch_add(1, Ordering::Relaxed);
                                        fps_window_frames += 1;
                                        let is_idr =
                                            annex_b_is_idr_for_codec(&nal, vid_thread_cfg.codec);
                                        if vid_tx
                                            .try_send(VideoFrameUnit {
                                                annex_b: nal,
                                                is_idr,
                                                host_processing_latency_100us: host_proc_100us,
                                                rtp_timestamp_90khz: rtp_ts_90khz,
                                                fec_percentage: active_fec_pct,
                                            })
                                            .is_err()
                                        {
                                            vid_telemetry
                                                .frames_dropped
                                                .fetch_add(1, Ordering::Relaxed);
                                            // Sending dropped an already-encoded frame; request a debounced IDR.
                                            vid_idr_requested.store(true, Ordering::Release);
                                        } else if has_gpu_tex || has_cpu_nv12 {
                                            recovery.queued(Instant::now(), is_idr);
                                            if is_idr {
                                                vid_telemetry.recovery_due.store(false, Ordering::Release);
                                                vid_telemetry.recovery_offered.store(false, Ordering::Release);
                                            }
                                            #[cfg(windows)]
                                            if is_idr {
                                                if let Ok(mut name) = vid_telemetry.displayed_desktop.lock() {
                                                    *name = crate::input::windows_impl::thread_desktop_name();
                                                }
                                            }
                                        }
                                    }

                                    let fps_elapsed = fps_window_start.elapsed();
                                    if fps_elapsed >= Duration::from_millis(500) {
                                        let fps_x10 = ((fps_window_frames as f64 * 10.0)
                                            / fps_elapsed.as_secs_f64())
                                        .round()
                                            as u64;
                                        vid_telemetry
                                            .capture_fps_x10
                                            .store(fps_x10, Ordering::Relaxed);
                                        fps_window_start = Instant::now();
                                        fps_window_frames = 0;
                                    }
                                }
                                Err(e) => {
                                    let should_log = last_enc_err_log
                                        .map(|t| t.elapsed() >= Duration::from_secs(2))
                                        .unwrap_or(true);
                                    if should_log {
                                        vid_thread_logs.error(
                                            "encoder",
                                            format!("MFT encode error: {e}"),
                                        );
                                        last_enc_err_log = Some(Instant::now());
                                    }
                                    if enc_failures.on_error() {
                                        blacklist_broken_mft = Some(enc.friendly_name().to_string());
                                    }
                                }
                            }
                            if let Some(bad_name) = blacklist_broken_mft {
                                vid_thread_logs.warn(
                                    "encoder",
                                    format!(
                                        "Blacklisting repeatedly failing MFT encoder '{}' and failing over immediately",
                                        bad_name
                                    ),
                                );
                                blocked_mfts.insert(bad_name);
                                encoder = None;
                                gpu_path_failed = false;
                                last_enc_retry = Instant::now() - Duration::from_secs(5);
                                force_idr_immediate = true;
                                vid_idr_requested.store(true, Ordering::Release);
                            }
                        } else {
                            wait_timer.sleep(Duration::from_millis(sleep_ms));
                        }
                    }
                });
            match spawn_res {
                Ok(h) => spawned_handles.push(h),
                Err(e) => {
                    self.logs.error(
                        "stream",
                        format!("Failed to spawn video capture/encode thread: {e}"),
                    );
                }
            }
        }

        // Dedicated OS thread for WASAPI loopback capture + real 5ms Opus encoding
        if let Some(aud_tx) = aud_tx {
            let aud_thread_stop = running_flag;
            let aud_thread_logs = self.logs.clone();
            let spawn_res = std::thread::Builder::new()
                .name("prismdesk-wasapi-loopback".to_string())
                .spawn(move || {
                    let mut capturer: Option<WasapiLoopbackCapturer> =
                        match WasapiLoopbackCapturer::open() {
                            Ok(cap) => {
                                aud_thread_logs.info(
                                    "audio",
                                    format!(
                                        "WASAPI loopback opened ({}Hz, {}ch, {}bit, float={})",
                                        cap.format.sample_rate,
                                        cap.format.channels,
                                        cap.format.bits_per_sample,
                                        cap.format.is_float
                                    ),
                                );
                                Some(cap)
                            }
                            Err(e) => {
                                aud_thread_logs.error(
                                    "audio",
                                    format!(
                                        "WasapiLoopbackCapturer::open failed (retrying every 1s): {e}"
                                    ),
                                );
                                None
                            }
                        };
                    let mut opus_framer = match OpusAudioFramer::new_48khz_stereo(128_000) {
                        Ok(f) => {
                            aud_thread_logs.info(
                                "audio",
                                format!(
                                    "WASAPI loopback Opus encoder initialized ({}, 48kHz stereo, 5ms/128kbps)",
                                    core_opus::libopus_version()
                                ),
                            );
                            Some(f)
                        }
                        Err(err) => {
                            aud_thread_logs.error(
                                "audio",
                                format!("Failed to initialize Opus encoder: {err}"),
                            );
                            None
                        }
                    };
                    let mut last_audio_retry = Instant::now();
                    let mut last_endpoint_check = Instant::now();
                    let audio_timer = HighResWaitableTimer::new();
                    while aud_thread_stop.load(Ordering::Relaxed) {
                        // Periodically track default render endpoint ID so when AudioPrivacyManager
                        // switches default output to/from a virtual sink, WASAPI loopback reopens
                        // automatically on the new default endpoint within <= 500ms.
                        if capturer.is_some()
                            && last_endpoint_check.elapsed() >= Duration::from_millis(500)
                        {
                            last_endpoint_check = Instant::now();
                            if let Some(current_ep_id) = crate::audio::get_default_render_endpoint_id() {
                                let open_ep_id =
                                    capturer.as_ref().and_then(|c| c.endpoint_id.as_deref());
                                if open_ep_id != Some(current_ep_id.as_str()) {
                                    aud_thread_logs.info(
                                        "audio",
                                        "Default render audio endpoint changed; reopening WASAPI loopback capturer",
                                    );
                                    capturer = None;
                                    last_audio_retry = Instant::now() - Duration::from_secs(2);
                                }
                            }
                        }

                        if capturer.is_none()
                            && last_audio_retry.elapsed() >= Duration::from_millis(500)
                        {
                            last_audio_retry = Instant::now();
                            match WasapiLoopbackCapturer::open() {
                                Ok(cap) => {
                                    aud_thread_logs.info(
                                        "audio",
                                        format!(
                                            "WASAPI loopback recovered ({}Hz, {}ch)",
                                            cap.format.sample_rate, cap.format.channels
                                        ),
                                    );
                                    capturer = Some(cap);
                                    last_endpoint_check = Instant::now();
                                }
                                Err(e) => {
                                    aud_thread_logs.error(
                                        "audio",
                                        format!("WasapiLoopbackCapturer::open retry failed: {e}"),
                                    );
                                }
                            }
                        }

                        if let (Some(ref cap), Some(ref mut framer)) =
                            (capturer.as_ref(), opus_framer.as_mut())
                        {
                            let mut failed = false;
                            loop {
                                match cap.read_pcm_i16() {
                                    Ok(Some(pkt)) => {
                                        for opus_frame in framer.push_pcm_with_rate_and_encode(
                                            &pkt.pcm_i16,
                                            pkt.channels,
                                            pkt.sample_rate,
                                        ) {
                                            let _ = aud_tx.try_send(opus_frame);
                                        }
                                    }
                                    Ok(None) => break,
                                    Err(e) => {
                                        aud_thread_logs.warn(
                                            "audio",
                                            format!(
                                                "WASAPI read_pcm_i16 error (reopening in 1s): {e}"
                                            ),
                                        );
                                        failed = true;
                                        break;
                                    }
                                }
                            }
                            if failed {
                                capturer = None;
                                last_audio_retry = Instant::now();
                            }
                        }
                        audio_timer.sleep(Duration::from_millis(4));
                    }
                });
            match spawn_res {
                Ok(h) => spawned_handles.push(h),
                Err(e) => {
                    self.logs.error(
                        "audio",
                        format!("Failed to spawn WASAPI audio thread: {e}"),
                    );
                }
            }
        }

        if !spawned_handles.is_empty() {
            let mut guard = self.inner.lock().expect("stream mutex poisoned");
            guard.media_threads.extend(spawned_handles);
        }

        Ok(ports)
    }

    /// Asynchronously stops the active session with an explicit `SessionCleanupReason`,
    /// joining all OS threads & async UDP tasks FIRST, then invoking the cleanup hook if a
    /// session was active.
    pub async fn stop_session_with_reason_async(&self, reason: SessionCleanupReason) {
        let (was_active, os_threads, async_tasks, cleanup_hook) = self.take_teardown_handles(true);
        for t in async_tasks {
            let _ = tokio::time::timeout(Duration::from_millis(500), t).await;
        }
        if !os_threads.is_empty() {
            let _ = tokio::task::spawn_blocking(move || {
                for h in os_threads {
                    let _ = h.join();
                }
            })
            .await;
        }
        if was_active {
            if let Some(hook) = cleanup_hook {
                let _ = tokio::task::spawn_blocking(move || hook(reason)).await;
            }
        }
    }

    /// Asynchronously stops the active session and joins all OS threads & async UDP tasks
    /// so sockets (`47998/47999/48000`) and DXGI/MFT handles are 100% released before returning.
    pub async fn stop_session_async(&self) {
        self.stop_session_with_reason_async(SessionCleanupReason::ServiceStopping)
            .await;
    }

    pub fn stop_session_with_reason(&self, reason: SessionCleanupReason) {
        let (was_active, os_threads, async_tasks, cleanup_hook) = self.take_teardown_handles(true);
        for t in async_tasks {
            t.abort();
        }
        for h in os_threads {
            let _ = h.join();
        }
        if was_active {
            if let Some(hook) = cleanup_hook {
                hook(reason);
            }
        }
    }

    pub fn stop_session(&self) {
        self.stop_session_with_reason(SessionCleanupReason::ServiceStopping);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packetizes_video_frame_matching_moonlight_rtp_nv_header_and_frame_header() {
        let mut annex_b = vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1E];
        annex_b.extend(vec![0xABu8; 2048]);
        let mut seq = 10u16;
        let mut spi = 5u32;
        let pkts = packetize_video_frame(1, true, &mut seq, &mut spi, 9000, 1024, &annex_b);

        // (8 + 2056) = 2064 bytes -> ceil(2064 / 1008) = 3 data packets
        assert_eq!(pkts.len(), 3);
        assert_eq!(seq, 13);
        assert_eq!(spi, 8);

        // Non-EOF packets must have exact size: 16 (RTP+ext) + 1024 (StreamConfig.packetSize)
        assert_eq!(pkts[0].len(), 16 + 1024);
        assert_eq!(pkts[1].len(), 16 + 1024);

        // RTP header has FLAG_EXTENSION (0x90)
        assert_eq!(pkts[0][0], 0x90);
        // streamPacketIndex = spi << 8
        assert_eq!(
            u32::from_le_bytes([pkts[0][16], pkts[0][17], pkts[0][18], pkts[0][19]]),
            5u32 << 8
        );
        // frameIndex = 1
        assert_eq!(
            u32::from_le_bytes([pkts[0][20], pkts[0][21], pkts[0][22], pkts[0][23]]),
            1
        );
        // Flags: SOF|PIC on pkt 0, PIC on pkt 1, EOF|PIC on pkt 2
        assert_eq!(pkts[0][24], FLAG_SOF | FLAG_CONTAINS_PIC_DATA);
        assert_eq!(pkts[1][24], FLAG_CONTAINS_PIC_DATA);
        assert_eq!(pkts[2][24], FLAG_EOF | FLAG_CONTAINS_PIC_DATA);
        // fecInfo: data_shards=3 (bits 22..31), shard_idx (bits 12..21), fecPct=0 (bits 4..11)
        let fec0 = u32::from_le_bytes([pkts[0][28], pkts[0][29], pkts[0][30], pkts[0][31]]);
        assert_eq!((fec0 & 0xFFC0_0000) >> 22, 3);
        assert_eq!((fec0 & 0x003F_F000) >> 12, 0);
        assert_eq!((fec0 & 0x0000_0FF0) >> 4, 0);

        // 8-byte FRAME_HEADER at offset 32 of pkt 0: 0x01, ..., frameType=2 (IDR)
        assert_eq!(pkts[0][32], 0x01);
        assert_eq!(pkts[0][35], 2);
        // Annex-B starts immediately at offset 40
        assert_eq!(&pkts[0][40..44], &[0x00, 0x00, 0x00, 0x01]);
    }

    #[test]
    fn parses_exact_moonlight_input_h_wire_packets() {
        // NV_ABS_MOUSE_MOVE_PACKET (18 bytes including 2-byte unused gap at [12..14])
        let mut abs = Vec::new();
        abs.extend_from_slice(&14u32.to_be_bytes());
        abs.extend_from_slice(&MOUSE_MOVE_ABS_MAGIC.to_le_bytes());
        abs.extend_from_slice(&1280i16.to_be_bytes());
        abs.extend_from_slice(&720i16.to_be_bytes());
        abs.extend_from_slice(&0u16.to_be_bytes()); // unused
        abs.extend_from_slice(&2559i16.to_be_bytes()); // referenceWidth - 1
        abs.extend_from_slice(&1439i16.to_be_bytes()); // referenceHeight - 1
        assert_eq!(
            parse_moonlight_input_packet(&abs),
            Some(InputEvent::MouseMoveAbsolute {
                x: 1280,
                y: 720,
                ref_width: 2560,
                ref_height: 1440,
            })
        );

        // NV_KEYBOARD_PACKET (14 bytes: magic=0x03 down, flags=0, keyCode=0x8041 LE, modifiers=0, zero2=0)
        let mut key = Vec::new();
        key.extend_from_slice(&10u32.to_be_bytes());
        key.extend_from_slice(&KEY_DOWN_EVENT_MAGIC.to_le_bytes());
        key.push(0x00); // flags
        key.extend_from_slice(&0x8041u16.to_le_bytes()); // VK_A with 0x8000 flag
        key.push(0x00); // modifiers
        key.extend_from_slice(&0u16.to_le_bytes()); // zero2
        assert_eq!(
            parse_moonlight_input_packet(&key),
            Some(InputEvent::Key {
                vk_code: 0x41,
                pressed: true,
            })
        );

        // NV_REL_MOUSE_MOVE_PACKET (Gen5: magic=0x07, dx/dy BE16)
        let mut rel = Vec::new();
        rel.extend_from_slice(&8u32.to_be_bytes());
        rel.extend_from_slice(&MOUSE_MOVE_REL_MAGIC_GEN5.to_le_bytes());
        rel.extend_from_slice(&(-12i16).to_be_bytes());
        rel.extend_from_slice(&34i16.to_be_bytes());
        assert_eq!(
            parse_moonlight_input_packet(&rel),
            Some(InputEvent::MouseMoveRelative { dx: -12, dy: 34 })
        );

        // NV_MOUSE_BUTTON_PACKET (Gen5 down=0x08, up=0x09)
        let mut btn = Vec::new();
        btn.extend_from_slice(&5u32.to_be_bytes());
        btn.extend_from_slice(&MOUSE_BUTTON_DOWN_EVENT_MAGIC_GEN5.to_le_bytes());
        btn.push(1); // Left
        assert_eq!(
            parse_moonlight_input_packet(&btn),
            Some(InputEvent::MouseButton {
                button: MouseButton::Left,
                pressed: true,
            })
        );

        // NV_SCROLL_PACKET (Gen5=0x0A, 14 bytes)
        let mut scr = Vec::new();
        scr.extend_from_slice(&10u32.to_be_bytes());
        scr.extend_from_slice(&SCROLL_MAGIC_GEN5.to_le_bytes());
        scr.extend_from_slice(&120i16.to_be_bytes());
        scr.extend_from_slice(&120i16.to_be_bytes());
        scr.extend_from_slice(&0u16.to_be_bytes());
        assert_eq!(
            parse_moonlight_input_packet(&scr),
            Some(InputEvent::MouseScrollVertical { delta: 120 })
        );

        // SS_HSCROLL_PACKET (0x55000001, 10 bytes)
        let mut hscr = Vec::new();
        hscr.extend_from_slice(&6u32.to_be_bytes());
        hscr.extend_from_slice(&SS_HSCROLL_MAGIC.to_le_bytes());
        hscr.extend_from_slice(&(-60i16).to_be_bytes());
        assert_eq!(
            parse_moonlight_input_packet(&hscr),
            Some(InputEvent::MouseScrollHorizontal { delta: -60 })
        );

        // Extended Right Ctrl via generic VK_CONTROL + MODIFIER_EXTENDED
        let mut rctrl = Vec::new();
        rctrl.extend_from_slice(&10u32.to_be_bytes());
        rctrl.extend_from_slice(&KEY_DOWN_EVENT_MAGIC.to_le_bytes());
        rctrl.push(0x00);
        rctrl.extend_from_slice(&0x8011u16.to_le_bytes()); // VK_CONTROL
        rctrl.push(MODIFIER_EXTENDED_BIT);
        rctrl.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(
            parse_moonlight_input_packet(&rctrl),
            Some(InputEvent::Key {
                vk_code: 0xA3, // VK_RCONTROL
                pressed: true,
            })
        );

        // UTF8_TEXT_EVENT_MAGIC (0x00000017) with Chinese UTF-8 text
        let text = "你好";
        let mut uni = Vec::new();
        uni.extend_from_slice(&((4 + text.len()) as u32).to_be_bytes());
        uni.extend_from_slice(&UTF8_TEXT_EVENT_MAGIC.to_le_bytes());
        uni.extend_from_slice(text.as_bytes());
        assert_eq!(
            parse_moonlight_input_packet(&uni),
            Some(InputEvent::unicode_text(text))
        );
    }

    #[test]
    fn decodes_encrypted_gen7_control_v2_and_legacy_packets() {
        let key = [0x99u8; 16];
        let mut plaintext = Vec::new();
        plaintext.extend_from_slice(&CTL_PTYPE_START_B.to_le_bytes());
        plaintext.extend_from_slice(&1u16.to_le_bytes());
        plaintext.push(0x00);

        // Simulate client->host SS_ENC_CONTROL_V2 (12B IV with 'C','C')
        let iv12 = control_v2_iv(1, true);
        let (ct, tag) = aes128_gcm_encrypt(&key, &iv12, &plaintext);
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&CTL_ENC_TYPE_STANDARD.to_le_bytes());
        pkt.extend_from_slice(&((4 + 16 + ct.len()) as u16).to_le_bytes());
        pkt.extend_from_slice(&1u32.to_le_bytes());
        pkt.extend_from_slice(&tag);
        pkt.extend_from_slice(&ct);

        let decoded = decode_control_packet(&pkt, &key, true).expect("decrypt v2");
        assert_eq!(decoded.packet_type, CTL_PTYPE_START_B);
        assert_eq!(decoded.payload, vec![0x00]);
        assert!(decoded.was_encrypted);

        // Simulate client->host legacy GFE (16B IV)
        let iv16 = control_legacy_gfe_iv(2);
        let (ct16, tag16) = aes128_gcm_encrypt(&key, &iv16, &plaintext);
        let mut pkt16 = Vec::new();
        pkt16.extend_from_slice(&CTL_ENC_TYPE_STANDARD.to_le_bytes());
        pkt16.extend_from_slice(&((4 + 16 + ct16.len()) as u16).to_le_bytes());
        pkt16.extend_from_slice(&2u32.to_le_bytes());
        pkt16.extend_from_slice(&tag16);
        pkt16.extend_from_slice(&ct16);

        let decoded16 = decode_control_packet(&pkt16, &key, true).expect("decrypt legacy fallback");
        assert_eq!(decoded16.packet_type, CTL_PTYPE_START_B);
        assert!(decoded16.was_encrypted);
    }

    #[test]
    fn validates_ss_ping_and_legacy_udp_pings() {
        let expected = *b"0123456789ABCDEF";
        let mut ss_ping = Vec::new();
        ss_ping.extend_from_slice(&expected);
        ss_ping.extend_from_slice(&1u32.to_be_bytes());
        assert!(is_valid_udp_ping(&ss_ping, &expected));
        // When an active session has X-SS-Ping-Payload, stale/legacy pings MUST be rejected
        assert!(!is_valid_udp_ping(b"PING", &expected));
        assert!(!is_valid_udp_ping(&[0, 0, 0, 4], &expected));
        assert!(!is_valid_udp_ping(b"WRONG_PAYLOAD_001234", &expected));

        // Legacy fallback only applies when expected_ss_payload is all zeros
        let zero_expected = [0u8; 16];
        assert!(is_valid_udp_ping(b"PING", &zero_expected));
        assert!(is_valid_udp_ping(&[0, 0, 0, 4], &zero_expected));
        assert!(!is_valid_udp_ping(b"NOPE", &zero_expected));
    }

    #[tokio::test]
    async fn session_teardown_and_immediate_rebind_on_same_ports_never_hits_addr_in_use() {
        let logs = HostLogRing::new(64, None);
        let mgr = StreamingSessionManager::new(logs);
        mgr.configure_test_hooks(false, false, None);

        // Bind once on ephemeral ports to discover 3 free ports, then rebind those EXACT ports twice!
        let cfg1 = StreamSessionConfig {
            video_port: 0,
            control_port: 0,
            audio_port: 0,
            ..Default::default()
        };
        mgr.prepare_session_async(cfg1).await;
        let (vp, cp, ap) = mgr.ensure_transport_bound().await.expect("initial bind");
        assert_ne!(vp, 0);
        assert_ne!(cp, 0);
        assert_ne!(ap, 0);

        // Immediately prepare_session_async + rebind on the EXACT same ports (simulating rapid /resume reconnect)
        for _ in 0..3 {
            let cfg_next = StreamSessionConfig {
                video_port: vp,
                control_port: cp,
                audio_port: ap,
                ..Default::default()
            };
            mgr.prepare_session_async(cfg_next).await;
            let (vp2, cp2, ap2) = mgr
                .ensure_transport_bound()
                .await
                .expect("rebind on identical ports after teardown must succeed without AddrInUse");
            assert_eq!((vp2, cp2, ap2), (vp, cp, ap));
        }

        mgr.stop_session_async().await;
        assert_eq!(mgr.current_app_id(), 0);
        assert_eq!(mgr.active_client_count(), 0);
    }

    #[test]
    fn opus_audio_framer_accumulates_5ms_stereo_frames_and_packetizes_encrypted_audio() {
        let mut framer = OpusAudioFramer::new_48khz_stereo(128_000).expect("create OpusAudioFramer");

        // Push 200 stereo samples (< 480): should not emit yet
        let part1 = vec![1000i16; 200];
        assert!(framer.push_pcm_and_encode(&part1, 2).is_empty());

        // Push 800 more stereo samples (total 1000 => 2 full 480-sample frames, 40 leftover)
        let mut part2 = Vec::with_capacity(800);
        for i in 0..400usize {
            let t = (i as f32) / 48_000.0;
            let s = ((std::f32::consts::TAU * 440.0 * t).sin() * 14_000.0) as i16;
            part2.push(s);
            part2.push(s);
        }
        let frames = framer.push_pcm_and_encode(&part2, 2);
        assert_eq!(frames.len(), 2);

        let rikey = [0x5Au8; 16];
        for (idx, opus_frame) in frames.iter().enumerate() {
            assert!(!opus_frame.is_empty());
            assert!(opus_frame.len() < 300);
            let rtp = packetize_encrypted_audio(
                (idx + 1) as u16,
                (idx as u32) * 240,
                &rikey,
                100,
                opus_frame,
            );
            assert_eq!(rtp[0], 0x80);
            assert_eq!(rtp[1], AUDIO_RTP_PAYLOAD_TYPE);
            // Encrypted AES-CBC PKCS7 body is a non-zero multiple of 16 bytes after 12-byte RTP header
            let body_len = rtp.len() - FIXED_RTP_HEADER_SIZE;
            assert!(body_len >= 16 && body_len % 16 == 0);
        }
    }

    #[test]
    fn detects_codec_specific_idr_nalus_including_aud_prefixed_frames() {
        // HEVC AUD (type 35 = 0x46) followed by VPS (type 32 = 0x40) + IDR_W_RADL (type 19 = 0x26)
        let hevc_aud_idr = [
            0x00, 0x00, 0x00, 0x01, 0x46, 0x01, 0x10, 0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0C,
            0x00, 0x00, 0x01, 0x26, 0x01, 0xAA,
        ];
        assert!(annex_b_is_idr_for_codec(&hevc_aud_idr, HostVideoCodec::Hevc));

        // HEVC CRA_NUT (type 21 = 0x2A)
        let hevc_cra = [0x00, 0x00, 0x00, 0x01, 0x2A, 0x01, 0xBB];
        assert!(annex_b_is_idr_for_codec(&hevc_cra, HostVideoCodec::Hevc));

        // HEVC TRAIL_R P-frame (type 1 = 0x02) must NOT be IDR
        let hevc_p = [0x00, 0x00, 0x00, 0x01, 0x02, 0x01, 0xCC];
        assert!(!annex_b_is_idr_for_codec(&hevc_p, HostVideoCodec::Hevc));

        // H.264 non-IDR P-frame (0x41: h264 type=1, though HEVC bits would be 32!) must NOT be IDR
        let h264_p = [0x00, 0x00, 0x00, 0x01, 0x41, 0x9A, 0x24];
        assert!(!annex_b_is_idr_for_codec(&h264_p, HostVideoCodec::H264));

        // H.264 AUD (type 9 = 0x09) followed by SPS (0x67) + IDR (0x65) MUST be IDR
        let h264_aud_idr = [
            0x00, 0x00, 0x00, 0x01, 0x09, 0x10, 0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x00,
            0x01, 0x65, 0x88,
        ];
        assert!(annex_b_is_idr_for_codec(&h264_aud_idr, HostVideoCodec::H264));

        // Obsidian placeholder NV12 has exact 4:2:0 dimensions
        let ph = build_obsidian_placeholder_nv12(1280, 720);
        assert_eq!(ph.len(), 1280 * 720 * 3 / 2);
        assert_eq!(ph[0], 20);
        assert_eq!(ph[1280 * 720], 128);
    }

    #[test]
    fn video_burst_pacing_skips_normal_frames_and_strictly_caps_large_idrs() {
        assert_eq!(VIDEO_FRAME_QUEUE_CAPACITY, 2);
        assert_eq!(compute_video_burst_pacing(1), None);
        assert_eq!(compute_video_burst_pacing(16), None);
        assert_eq!(compute_video_burst_pacing(64), None);

        let pace = compute_video_burst_pacing(83).expect("large frame should micro-pace");
        assert!(pace.batch_packets >= 16);
        assert!(pace.batch_interval_us <= 100);
        assert!(
            pace.max_frame_budget_us <= 2_000,
            "per-frame pacing budget must stay <= 2ms, got {}us",
            pace.max_frame_budget_us
        );
    }

    #[test]
    fn update_notice_expires_without_a_restart() {
        let telemetry = SessionTelemetry::default();
        telemetry.announce_update("0.1.16".into());
        assert!(telemetry.update_target().is_some());
        telemetry.pending_update.lock().unwrap().as_mut().unwrap().1 -= Duration::from_secs(21);
        assert!(telemetry.update_target().is_none());
    }

    #[test]
    fn consecutive_stalls_escalate_and_real_keyframe_resets_the_counter() {
        let t = Instant::now();
        let mut recovery = VideoRecovery::default();
        assert!(!recovery.tick(t));
        for n in 1..=3 {
            let at = t + Duration::from_secs(n * 4);
            assert!(!recovery.tick(at - Duration::from_millis(1)));
            assert!(recovery.tick(at));
            assert_eq!(recovery.stalls, n as u8);
        }
        recovery.queued(t + Duration::from_secs(13), true);
        assert_eq!(recovery.stalls, 0);
        assert!(!recovery.tick(t + Duration::from_secs(16)));
        assert!(recovery.tick(t + Duration::from_secs(17)));
        assert_eq!(recovery.stalls, 1);
    }

    #[tokio::test]
    async fn stalled_peer_disconnect_rebinds_listeners_and_respects_manual_stop() {
        use crate::{HostConfig, HostEngine};
        let tmp = std::env::temp_dir().join(format!("prismdesk-recovery-{}", uuid::Uuid::new_v4()));
        let engine = Arc::new(HostEngine::new(HostConfig {
            data_dir: tmp.clone(), http_port: 0, https_port: 0, rtsp_port: 0,
            video_port: 0, control_port: 0, audio_port: 0, ..Default::default()
        }).unwrap());
        let sessions = &engine.sessions;
        sessions.configure_test_hooks(false, false, None);
        engine.boot_streaming_listeners().await;
        sessions.install_session_config(StreamSessionConfig {
            rikey_id: 8, control_port: 0, video_port: 0, audio_port: 0, ..Default::default()
        });
        sessions.set_active_client(ActiveClientInfo {
            client_ip: "127.0.0.1".into(), device_name: "test".into(),
            cert_fingerprint: "paired".into(), origin_hosts: vec![],
        });
        let (_, port, _) = sessions.ensure_transport_bound().await.unwrap();
        let t = sessions.telemetry();
        t.recovery_due.store(true, Ordering::Release);
        assert!(sessions.offer_video_restart(8, "paired", &t));
        let peer = t.clone();
        tokio::task::spawn_blocking(move || {
            let mut client = EnetServer::create_client(CTRL_CHANNEL_COUNT).unwrap();
            let id = client.connect_ipv4("127.0.0.1", port, CTRL_CHANNEL_COUNT, 0).unwrap();
            for _ in 0..200 {
                if let Some(EnetEvent::Connect { .. }) = client.service(10).unwrap() {
                    // The client sees CONNECT before the host has processed the final ACK.
                    for _ in 0..200 {
                        if peer.enet_peer_connected.load(Ordering::Acquire) { break; }
                        let _ = client.service(10).unwrap();
                    }
                    assert!(peer.enet_peer_connected.load(Ordering::Acquire));
                    client.disconnect_peer(id, 0);
                    client.flush();
                    for _ in 0..20 { let _ = client.service(10); }
                    return;
                }
            }
            panic!("test controller did not connect");
        }).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while engine.listener_generation.load(Ordering::Acquire) == 0
                || engine.listeners.lock().unwrap().is_none()
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap();
        let generation = engine.listener_generation.load(Ordering::Acquire);
        assert_eq!(generation, 1);
        let port = engine.listeners.lock().unwrap().as_ref().unwrap().bound_http_port;
        tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        engine.stop_streaming_listeners();
        engine.start_listeners_for_generation(generation).await.unwrap();
        assert!(engine.listeners.lock().unwrap().is_none());
        drop(engine);
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn recovery_notice_is_bound_to_controller_launch_and_telemetry() {
        let sessions = StreamingSessionManager::new(HostLogRing::new(10, None));
        let cfg = StreamSessionConfig { rikey_id: 42, ..Default::default() };
        sessions.install_session_config(cfg.clone());
        sessions.set_active_client(ActiveClientInfo {
            client_ip: "127.0.0.1".into(), device_name: "test".into(),
            cert_fingerprint: "paired".into(), origin_hosts: vec![],
        });
        let t = sessions.telemetry();
        assert!(!sessions.offer_video_restart(42, "paired", &t));
        t.recovery_due.store(true, Ordering::Release);
        assert!(!sessions.offer_video_restart(42, "other", &t));
        assert!(!sessions.offer_video_restart(43, "paired", &t));
        assert!(sessions.offer_video_restart(42, "paired", &t));
        assert!(!sessions.idle_after(&t));
        sessions.install_session_config(cfg);
        assert!(!sessions.offer_video_restart(42, "paired", &t));
        sessions.stop_session();
        assert!(!sessions.idle_after(&t));
        assert!(sessions.idle_after(&sessions.telemetry()));
    }

    #[test]
    fn keyframe_recovery_retries_unsatisfied_requests_and_rebuilds_only_on_stall() {
        let t = Instant::now();
        let mut r = VideoRecovery::default();
        let mut gate = IdrDebounceGate::new(Duration::from_millis(250));
        assert!(gate.should_emit_idr(t, true));
        r.requested(t);
        r.pending = true;
        assert!(!gate.ready(t + Duration::from_millis(80)));
        assert!(r.pending && gate.ready(t + Duration::from_millis(250)));
        r.requested(t + Duration::from_millis(250));
        let later = t + Duration::from_millis(1300);
        r.queued(later, false);
        assert!(!r.tick(later) && r.pending);
        r.requested(later);
        r.queued(t + Duration::from_secs(4), false);
        assert!(r.tick(t + Duration::from_secs(4)));
        r.requested(t + Duration::from_secs(5));
        for i in 5..20 {
            let now = t + Duration::from_secs(i);
            r.queued(now, i == 5);
            assert!(!r.tick(now) && !r.pending);
        }
        assert!(r.tick(t + Duration::from_secs(23)));
        assert!(!r.tick(t + Duration::from_secs(24)));
    }

    #[test]
    fn high_res_waitable_timer_avoids_15ms_windows_tick_quantization() {
        let _guard = HighResTimerGuard::acquire();
        let timer = HighResWaitableTimer::new();
        let start = Instant::now();
        for _ in 0..10 {
            timer.sleep(Duration::from_micros(500));
        }
        let elapsed = start.elapsed();
        // Without high-res timer, 10 sleeps on Windows default 15.6ms tick take ~156ms.
        assert!(
            elapsed < Duration::from_millis(60),
            "10x 500us high-res sleeps should finish well under 60ms, took {elapsed:?}"
        );
    }

    #[test]
    fn packetize_ex_embeds_host_processing_latency_and_recovers_dropped_packets_via_rs_fec() {
        // Multi-packet IDR (~6.5 KB -> 7 data shards + 2 parity shards at 20% FEC)
        let mut annex_b = vec![0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0C, 0x01];
        for i in 0..6_500usize {
            annex_b.push(((i * 31 + 17) & 0xFF) as u8);
        }

        let mut seq = 100u16;
        let mut spi = 50u32;
        let latency_100us: u16 = 47; // 4.7ms
        let pkts = packetize_video_frame_ex(
            7,
            true,
            &mut seq,
            &mut spi,
            90_000,
            DEFAULT_VIDEO_PACKET_SIZE,
            &annex_b,
            latency_100us,
            20,
        );

        // Verify hostProcessingLatency at FRAME_HEADER[1..3] (offset 33..35 of packet 0)
        assert_eq!(pkts[0][32], 0x01);
        assert_eq!(u16::from_le_bytes([pkts[0][33], pkts[0][34]]), latency_100us);
        assert_eq!(pkts[0][35], 2); // IDR

        // Inspect fecInfo on packet 0
        let fec0 = u32::from_le_bytes([pkts[0][28], pkts[0][29], pkts[0][30], pkts[0][31]]);
        let ds = ((fec0 & 0xFFC0_0000) >> 22) as usize;
        let pct = ((fec0 & 0x0000_0FF0) >> 4) as u8;
        let ps = crate::fec::moonlight_parity_count(ds, pct);
        assert_eq!(pct, 20);
        assert_eq!(ds, 7);
        assert_eq!(ps, 2);
        assert_eq!(pkts.len(), ds + ps);
        assert_eq!(seq, 100 + (ds + ps) as u16);
        assert_eq!(spi, 50 + ds as u32); // parity shards do NOT increment streamPacketIndex

        // Zero-pad all packets to receive_size (16 + 1024 = 1040) exactly like RtpVideoQueue.c,
        // drop data packets 0 (SOF) and ds-1 (EOF), and recover them via RS erasure decoding!
        let receive_size = EXTENDED_RTP_HEADER_SIZE + DEFAULT_VIDEO_PACKET_SIZE;
        let mut padded: Vec<Vec<u8>> = pkts
            .iter()
            .map(|p| {
                let mut v = p.clone();
                v.resize(receive_size, 0);
                v
            })
            .collect();
        let orig_sof = padded[0].clone();
        let orig_eof = padded[ds - 1].clone();

        let mut present = vec![true; ds + ps];
        present[0] = false;
        present[ds - 1] = false;
        padded[0].fill(0);
        padded[ds - 1].fill(0);

        crate::fec::decode_gamestream_rs_erasures(&mut padded, &present, ds, ps)
            .expect("RS FEC must recover dropped SOF + EOF data packets");

        // Bytes 16..20 (streamPacketIndex), 24..27 (flags/extraFlags/multiFecFlags), and 32.. (payload)
        // must match the original dropped packets byte-for-byte!
        assert_eq!(&padded[0][16..20], &orig_sof[16..20]);
        assert_eq!(&padded[0][24..27], &orig_sof[24..27]);
        assert_eq!(&padded[0][32..], &orig_sof[32..]);

        assert_eq!(&padded[ds - 1][16..20], &orig_eof[16..20]);
        assert_eq!(&padded[ds - 1][24..27], &orig_eof[24..27]);
        assert_eq!(&padded[ds - 1][32..], &orig_eof[32..]);

        // Verify clamping of hostProcessingLatency > 0xFFFE
        let mut s2 = 1u16;
        let mut spi2 = 0u32;
        let pkts_clamp = packetize_video_frame_ex(
            1,
            false,
            &mut s2,
            &mut spi2,
            1500,
            DEFAULT_VIDEO_PACKET_SIZE,
            &[0, 0, 0, 1, 0x41, 0x9A],
            0xFFFF,
            0,
        );
        assert_eq!(
            u16::from_le_bytes([pkts_clamp[0][33], pkts_clamp[0][34]]),
            0xFFFE
        );
    }

    #[test]
    fn burst_slow_consumer_anti_backlog_and_idr_debounce_bound_latency() {
        // Simulate a 120-frame burst (e.g. T3code minimize repaint storm) against a stalled UDP consumer
        let (tx, mut rx) = tokio::sync::mpsc::channel::<VideoFrameUnit>(VIDEO_FRAME_QUEUE_CAPACITY);
        let mut dropped_before_encode = 0usize;
        let mut encoded_queued = 0usize;

        for idx in 0..120u32 {
            let is_idr = idx == 0;
            // Pre-encode backpressure policy used by capture/encode thread:
            if !is_idr && tx.capacity() == 0 {
                dropped_before_encode += 1;
                continue;
            }
            if tx
                .try_send(VideoFrameUnit {
                    annex_b: vec![0xAA; 1024],
                    is_idr,
                    host_processing_latency_100us: 15,
                    rtp_timestamp_90khz: idx * 1500,
                    fec_percentage: DEFAULT_FEC_PERCENTAGE,
                })
                .is_ok()
            {
                encoded_queued += 1;
            }
        }
        // Queue depth MUST stay strictly bounded at VIDEO_FRAME_QUEUE_CAPACITY (2 frames), never 120!
        assert_eq!(encoded_queued, VIDEO_FRAME_QUEUE_CAPACITY);
        assert_eq!(dropped_before_encode, 120 - VIDEO_FRAME_QUEUE_CAPACITY);

        // Drain 2 frames -> channel immediately accepts fresh frames again
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_err());

        // Verify IdrDebounceGate suppresses rapid client IDR storms while honoring immediate peer/switch IDRs
        let t0 = Instant::now();
        let mut gate = IdrDebounceGate::new(Duration::from_millis(IDR_DEBOUNCE_MS));
        assert!(gate.should_emit_idr(t0, false));
        assert!(!gate.should_emit_idr(t0 + Duration::from_millis(50), false));
        assert!(!gate.should_emit_idr(t0 + Duration::from_millis(200), false));
        assert!(gate.should_emit_idr(t0 + Duration::from_millis(260), false));
        // Immediate override (new peer / desktop switch) bypasses cooldown
        assert!(gate.should_emit_idr(t0 + Duration::from_millis(270), true));

        // Verify AdaptiveBitrateController reacts to LOSS_STATS / FEC_STATUS and recovers cleanly
        let mut abr = AdaptiveBitrateController::new(40_000, t0);
        assert_eq!(abr.current_kbps(), 40_000);
        assert_eq!(abr.fec_percentage(), DEFAULT_FEC_PERCENTAGE);
        assert!(control_packet_indicates_loss(
            CTL_PTYPE_LOSS_STATS,
            &5u32.to_le_bytes()
        ));
        assert!(!control_packet_indicates_loss(
            CTL_PTYPE_LOSS_STATS,
            &0u32.to_le_bytes()
        ));
        let stepped = abr.on_loss(t0 + Duration::from_millis(600)).unwrap();
        assert_eq!(stepped, 32_000);
        assert_eq!(abr.fec_percentage(), LOSS_ADAPTIVE_FEC_PERCENTAGE);
        // After 2.5s clean, ramps back up
        let ramped = abr.tick_clean(t0 + Duration::from_millis(3_000)).unwrap();
        assert!(ramped > 32_000 && ramped <= 40_000);
    }

    #[test]
    fn route_limit_respects_manual_rates_and_loss_while_recovering() {
        let now = Instant::now();
        let mut abr = AdaptiveBitrateController::new(83_000, now);
        abr.set_derp(true, now);
        assert_eq!(abr.current_kbps(), 12_000);
        assert_eq!(abr.tick_clean(now + Duration::from_secs(3)), None);
        abr.set_derp(false, now + Duration::from_secs(4));
        assert_eq!(abr.tick_clean(now + Duration::from_secs(5)), Some(18_000));
        abr.on_loss(now + Duration::from_secs(6));
        assert!(abr.current_kbps() <= 18_000);
        abr.set_derp(true, now + Duration::from_secs(7));
        abr.set_derp(false, now + Duration::from_secs(8));
        for sec in 9..=15 {
            abr.tick_clean(now + Duration::from_secs(sec));
        }
        assert_eq!(abr.current_kbps(), 83_000);
        for rate in [500, 8_000] {
            let mut low = AdaptiveBitrateController::new(rate, now);
            low.set_derp(true, now);
            low.set_derp(false, now);
            assert_eq!(low.current_kbps(), rate);
        }
    }

    #[test]
    fn isolated_repairs_preserve_quality_but_bursts_and_drops_back_off() {
        let mut filter = FecLossFilter::default();
        let now = Instant::now();
        let mut status = [0u8; 21];
        status[11] = 10;
        status[15] = 9;
        status[17] = 1;
        assert!(!filter.needs_backoff(&[], now));
        assert!(!filter.needs_backoff(&status, now));
        assert!(!filter.needs_backoff(&status, now + Duration::from_secs(1)));
        assert!(filter.needs_backoff(&status, now + Duration::from_millis(1100)));
        status[17] = 0;
        assert!(filter.needs_backoff(&status, now + Duration::from_secs(3)));
        status[15] = 8;
        status[17] = 2;
        assert!(filter.needs_backoff(&status, now + Duration::from_secs(4)));
    }

    #[test]
    fn static_to_active_transition_pacer_flushes_mft_and_paces_high_fps() {
        let start = Instant::now();
        let mut pacer = CapturePacer::new(60);
        assert_eq!(pacer.acquire_timeout_ms(), 16);

        // 144fps pacer uses tight <= 6ms acquire timeout
        let pacer144 = CapturePacer::new(144);
        assert!(pacer144.acquire_timeout_ms() <= 7);

        // Active frame encoded at t=100ms
        let t_active = start + Duration::from_millis(100);
        pacer.mark_active_frame_encoded(t_active);

        // Excess 240Hz frame arriving 4ms later is paced/coalesced
        assert!(pacer.pace_delay(t_active + Duration::from_millis(4)).is_some());
        // Frame arriving at 16ms passes immediately
        assert!(pacer.pace_delay(t_active + Duration::from_millis(16)).is_none());

        // Transition to static desktop (e.g. T3code minimized) with 1 frame still in MFT:
        // First 2 ticks drain MFT immediately (instead of trapping frame for 150ms!), then idle until 200ms keepalive
        assert_eq!(
            pacer.on_static_tick(t_active + Duration::from_millis(18), start, false, 1),
            StaticStepAction::DrainMftOnly
        );
        assert_eq!(
            pacer.on_static_tick(t_active + Duration::from_millis(22), start, false, 1),
            StaticStepAction::DrainMftOnly
        );
        assert_eq!(
            pacer.on_static_tick(t_active + Duration::from_millis(50), start, false, 0),
            StaticStepAction::Idle
        );
        assert_eq!(
            pacer.on_static_tick(t_active + Duration::from_millis(210), start, false, 0),
            StaticStepAction::EncodeKeepalive
        );
        // Forced IDR wakes static desktop immediately
        assert_eq!(
            pacer.on_static_tick(t_active + Duration::from_millis(25), start, true, 0),
            StaticStepAction::EncodeKeepalive
        );
    }

    #[test]
    fn placeholder_keepalive_is_never_encoded_after_real_frame_and_enet_error_reason_maps_cleanly() {
        // Before any real desktop frame has ever arrived, placeholder keepalive is allowed.
        assert!(should_encode_placeholder_keepalive(false, false, false));
        // Once a real frame has been captured, placeholder MUST NEVER be injected even when
        // both GPU texture and CPU NV12 scratch are temporarily unavailable (e.g. AccessLost recovery).
        assert!(!should_encode_placeholder_keepalive(true, false, false));
        assert!(!should_encode_placeholder_keepalive(true, true, false));
        assert!(!should_encode_placeholder_keepalive(true, false, true));
        assert!(!should_encode_placeholder_keepalive(false, true, false));
        assert!(!should_encode_placeholder_keepalive(false, false, true));

        assert_eq!(
            cleanup_reason_for_enet_error(true),
            SessionCleanupReason::ClientDisconnected
        );
        assert_eq!(
            cleanup_reason_for_enet_error(false),
            SessionCleanupReason::AbandonedBeforeConnect
        );
    }

    #[tokio::test]
    async fn enet_service_error_triggers_auto_teardown_and_releases_stuck_keys_and_buttons() {
        let logs = HostLogRing::new(64, None);
        let sessions = StreamingSessionManager::new(logs);

        let observed: Arc<Mutex<Vec<InputEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let observed_cb = observed.clone();
        sessions.configure_test_hooks(
            false,
            false,
            Some(Arc::new(move |ev| {
                observed_cb.lock().unwrap().push(ev);
            })),
        );

        let cleanup_reasons: Arc<Mutex<Vec<SessionCleanupReason>>> =
            Arc::new(Mutex::new(Vec::new()));
        let reasons_cb = cleanup_reasons.clone();
        sessions.set_cleanup_hook(Arc::new(move |reason| {
            reasons_cb.lock().unwrap().push(reason);
        }));

        let mut cfg = StreamSessionConfig::default();
        cfg.video_port = 0;
        cfg.control_port = 0;
        cfg.audio_port = 0;
        cfg.control_encryption_v2 = false;
        sessions.install_session_config(cfg);

        let (_vp, cport, _ap) = sessions.ensure_transport_bound().await.unwrap();

        // Connect a real ENet control peer, press LControl + Left Mouse Button without releasing
        let client_task = tokio::task::spawn_blocking(move || {
            let mut client = EnetServer::create_client(CTRL_CHANNEL_COUNT).unwrap();
            let peer_id = client
                .connect_ipv4("127.0.0.1", cport, CTRL_CHANNEL_COUNT, 0)
                .unwrap();
            let mut connected = false;
            for _ in 0..200 {
                if let Some(EnetEvent::Connect { .. }) = client.service(10).unwrap() {
                    connected = true;
                    break;
                }
            }
            assert!(connected, "ENet control test client should connect");

            // Build plaintext V1 control packet: [ptype: u16 LE, payload...]
            let build_input_pkt = |payload: &[u8]| -> Vec<u8> {
                let mut pkt = Vec::with_capacity(2 + payload.len());
                pkt.extend_from_slice(&CTL_PTYPE_INPUT_GEN7.to_le_bytes());
                pkt.extend_from_slice(payload);
                pkt
            };

            // KeyDown LControl (VK 0xA2): len(BE 10) + magic(LE 0x03) + flags(0) + keyCode(LE 0xA2) + mod(0) + zero(2)
            let mut key_down = Vec::with_capacity(14);
            key_down.extend_from_slice(&10u32.to_be_bytes());
            key_down.extend_from_slice(&KEY_DOWN_EVENT_MAGIC.to_le_bytes());
            key_down.push(0);
            key_down.extend_from_slice(&0x00A2u16.to_le_bytes());
            key_down.push(0);
            key_down.extend_from_slice(&[0, 0]);

            // MouseButtonDown Left (button=1): len(BE 5) + magic(LE 0x08) + button(1)
            let mut btn_down = Vec::with_capacity(9);
            btn_down.extend_from_slice(&5u32.to_be_bytes());
            btn_down.extend_from_slice(&MOUSE_BUTTON_DOWN_EVENT_MAGIC_GEN5.to_le_bytes());
            btn_down.push(1);

            client
                .send(peer_id, 0, &build_input_pkt(&key_down), true)
                .unwrap();
            client
                .send(peer_id, 0, &build_input_pkt(&btn_down), true)
                .unwrap();
            client.flush();

            // Pump briefly so reliable packets are ACKed by server
            for _ in 0..20 {
                let _ = client.service(10);
            }
            // Keep client alive until server triggers simulated ENet error
            client
        });

        let _enet_client = client_task.await.unwrap();

        // Wait until both press events are observed by host
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            if observed.lock().unwrap().len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(
            observed.lock().unwrap().contains(&InputEvent::Key {
                vk_code: 0xA2,
                pressed: true
            }),
            "expected KeyDown LControl to be observed"
        );
        assert!(
            observed.lock().unwrap().contains(&InputEvent::MouseButton {
                button: MouseButton::Left,
                pressed: true
            }),
            "expected MouseButtonDown Left to be observed"
        );

        // Simulate an ENet control `service()` error mid-session!
        sessions.trigger_simulated_enet_error_for_test();

        let teardown_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < teardown_deadline {
            if !cleanup_reasons.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        // Verify trigger_auto_teardown ran with ClientDisconnected AND released both stuck inputs!
        assert_eq!(
            cleanup_reasons.lock().unwrap().as_slice(),
            &[SessionCleanupReason::ClientDisconnected]
        );
        assert_eq!(sessions.active_client_count(), 0);
        let all_events = observed.lock().unwrap().clone();
        assert!(
            all_events.contains(&InputEvent::Key {
                vk_code: 0xA2,
                pressed: false
            }),
            "stuck LControl key must be auto-released on ENet error teardown; got {all_events:?}"
        );
        assert!(
            all_events.contains(&InputEvent::MouseButton {
                button: MouseButton::Left,
                pressed: false
            }),
            "stuck Left mouse button must be auto-released on ENet error teardown; got {all_events:?}"
        );
    }

    #[test]
    fn normalize_peer_hostname_handles_tailscale_prefix_fqdn_and_placeholders() {
        assert_eq!(
            normalize_peer_hostname("prismdesk-readytowork.tail1234.ts.net."),
            Some("readytowork".to_string())
        );
        assert_eq!(
            normalize_peer_hostname("READYTOWORK"),
            Some("readytowork".to_string())
        );
        assert_eq!(
            normalize_peer_hostname("prismdesk-knight"),
            Some("knight".to_string())
        );
        assert_eq!(
            normalize_peer_hostname("pd-readytowork.tail1234.ts.net."),
            Some("readytowork".to_string())
        );
        assert_eq!(
            normalize_peer_hostname("pd-knight"),
            Some("knight".to_string())
        );
        assert_eq!(normalize_peer_hostname("100.98.34.107"), None);
        assert_eq!(normalize_peer_hostname("PrismDesk-Client"), None);
        assert_eq!(normalize_peer_hostname("pd-client"), None);
        assert_eq!(normalize_peer_hostname("Moonlight-100.98.34.107"), None);
        assert_eq!(normalize_peer_hostname("localhost"), None);
    }

    #[test]
    fn check_incoming_loop_conflict_blocks_reverse_and_multihop_cycles() {
        let mgr = StreamingSessionManager::new(HostLogRing::new(32, None));
        mgr.set_outgoing_sessions(
            0,
            vec![OutgoingSessionInfo {
                target_ip: "100.98.34.107".to_string(),
                target_name: "prismdesk-readytowork".to_string(),
                target_unique_id: "uid-work".to_string(),
            }],
        );

        // 1. Direct reverse loop by IP (work -> knight while knight -> work)
        let by_ip = mgr.check_incoming_loop_conflict("uid-knight", "100.98.34.107", "", &[]);
        assert!(by_ip.is_some(), "reverse loop by IP must be blocked");

        // 2. Direct reverse loop over a different IP (e.g. LAN) matched by normalized hostname
        let by_name = mgr.check_incoming_loop_conflict(
            "uid-knight",
            "192.168.1.55",
            "READYTOWORK",
            &[],
        );
        assert!(
            by_name.is_some(),
            "reverse loop by normalized hostname (READYTOWORK vs prismdesk-readytowork) must be blocked"
        );

        // 3. Multi-hop cycle (A -> B -> C -> A) matched via prismdesk_origin_hosts
        let by_origin = mgr.check_incoming_loop_conflict(
            "uid-knight",
            "100.64.0.99",
            "OTHER-PC",
            &["uid-knight".to_string(), "uid-work".to_string()],
        );
        assert!(by_origin.is_some(), "multi-hop origin chain cycle must be blocked");

        // 4. Unrelated third-party peer with clean origin chain is allowed
        let unrelated = mgr.check_incoming_loop_conflict(
            "uid-knight",
            "100.64.0.88",
            "LAPTOP-PRO",
            &["uid-laptop".to_string()],
        );
        assert!(unrelated.is_none(), "unrelated client must be allowed");
    }

    #[test]
    fn dxgi_recovery_tracker_trips_after_3_failures_and_respects_grace_window() {
        let mut t = DxgiRecoveryTracker::default();
        let t0 = Instant::now();
        assert!(!t.in_gdi_fallback());
        // Within grace window right after reopen: even 3 failures should not trip prematurely
        t.on_dxgi_reopened(t0);
        assert!(!t.record_dxgi_failure(t0 + Duration::from_millis(500)));
        assert!(!t.record_dxgi_failure(t0 + Duration::from_millis(1000)));
        assert!(!t.record_dxgi_failure(t0 + Duration::from_millis(1500)));
        assert!(!t.in_gdi_fallback());

        // After 2s grace window expires, next failure inside 10s window trips circuit breaker
        assert!(t.record_dxgi_failure(t0 + Duration::from_millis(2500)));
        assert!(t.in_gdi_fallback());
        assert!(!t.should_probe_dxgi(t0 + Duration::from_secs(5)));
        assert!(t.should_probe_dxgi(t0 + Duration::from_secs(18)));

        // Receiving a real DXGI frame resets fallback and failure history
        t.on_dxgi_frame();
        assert!(!t.in_gdi_fallback());
    }

    #[test]
    fn encoder_failure_tracker_blacklists_fast_before_first_frame_and_after_3_errors() {
        let mut f = EncoderFailureTracker::default();
        f.on_new_encoder();
        assert!(!f.on_error());
        assert!(f.on_error(), "2 consecutive errors before first frame must trigger failover");

        f.on_new_encoder();
        f.on_success(1);
        assert!(!f.on_error());
        assert!(!f.on_error());
        assert!(f.on_error(), "3 consecutive errors after first frame must trigger failover");

        f.on_success(0);
        assert!(!f.on_error(), "success resets consecutive error counter");
    }

    #[test]
    fn rtt_baseline_tracker_ignores_bufferbloat_and_computes_excess_delay() {
        let mut tracker = RttBaselineTracker::default();
        assert_eq!(tracker.record(20), 0);
        assert_eq!(tracker.record(12), 0);
        assert_eq!(tracker.baseline_ms(), Some(12));
        // Bufferbloat spike should NOT pollute baseline
        for i in 0..18 {
            let excess = tracker.record(100 + i * 20);
            assert!(excess >= 88, "excess should remain high during rising queue: {excess}");
        }
        assert_eq!(tracker.baseline_ms(), Some(12));
    }

    #[test]
    fn abr_dual_loop_reacts_to_excess_delay_gates_static_ramp_and_guards_fps_recovery() {
        let t0 = Instant::now();
        let mut abr = AdaptiveBitrateController::with_fps(40_000, 60, t0);
        // Establish 10ms baseline
        assert_eq!(abr.on_rtt_sample(10, t0), (None, None));
        // Single Wi-Fi spike must be ignored
        assert_eq!(
            abr.on_rtt_sample(280, t0 + Duration::from_secs(2)),
            (None, None)
        );
        // Second consecutive bad sample triggers bitrate reduction while preserving FPS (bitrate-first)
        let (rate_drop, fps_drop) = abr.on_rtt_sample(280, t0 + Duration::from_secs(3));
        assert!(rate_drop.is_some() && rate_drop.unwrap() < 40_000);
        assert!(fps_drop.is_none(), "bitrate-first should keep FPS on moderate excess");

        // Static desktop (no active frames recorded): tick_clean_gated must NOT blindly inflate bitrate
        let reduced = abr.current_kbps();
        assert_eq!(abr.tick_clean_gated(t0 + Duration::from_secs(10)), None);
        assert_eq!(abr.current_kbps(), reduced);

        // Once motion resumes (>=6 active frames), tick_clean_gated ramps up
        let t_move = t0 + Duration::from_secs(11);
        for i in 0..6 {
            abr.record_active_frame(t_move + Duration::from_millis(i * 16));
        }
        assert!(abr.tick_clean_gated(t_move + Duration::from_secs(3)).is_some());

        // Extreme queuing excess (>=600ms x2) drops FPS; 2 clean samples restore with guard
        let t_sev = t_move + Duration::from_secs(10);
        abr.on_rtt_sample(700, t_sev);
        let (_, fps1) = abr.on_rtt_sample(700, t_sev + Duration::from_secs(2));
        assert!(fps1.is_some() && abr.effective_fps() < 60);
        let dropped_fps = abr.effective_fps();

        abr.on_rtt_sample(12, t_sev + Duration::from_secs(3));
        let (_, fps_restored) = abr.on_rtt_sample(12, t_sev + Duration::from_secs(4));
        assert_eq!(fps_restored, Some(60));
        // Congestion returning during 5-sample restore guard immediately rolls back FPS to 75%
        let (_, fps_guarded) = abr.on_rtt_sample(260, t_sev + Duration::from_secs(5));
        assert!(fps_guarded.is_some() && abr.effective_fps() <= 45 && dropped_fps < 60);
    }

    #[test]
    fn capture_pacer_bounded_static_refine_converges_then_drops_to_slow_keepalive() {
        let t0 = Instant::now();
        let mut pacer = CapturePacer::with_static_refine(60, 2);
        pacer.mark_active_frame_encoded(t0);
        // Before 100ms stillness threshold: idle
        assert_eq!(
            pacer.on_static_tick(t0 + Duration::from_millis(50), t0, false, 0),
            StaticStepAction::Idle
        );
        // At 120ms: emits refine frame #1
        assert_eq!(
            pacer.on_static_tick(t0 + Duration::from_millis(120), t0, false, 0),
            StaticStepAction::EncodeKeepalive
        );
        pacer.mark_keepalive_encoded(t0 + Duration::from_millis(120));
        // At 160ms (>=33ms later): emits refine frame #2 (exhausts budget)
        assert_eq!(
            pacer.on_static_tick(t0 + Duration::from_millis(160), t0, false, 0),
            StaticStepAction::EncodeKeepalive
        );
        pacer.mark_keepalive_encoded(t0 + Duration::from_millis(160));
        // At 500ms: budget exhausted and <1500ms keepalive interval -> Idle!
        assert_eq!(
            pacer.on_static_tick(t0 + Duration::from_millis(500), t0, false, 0),
            StaticStepAction::Idle
        );
        // At 1700ms (>=1500ms after last frame): emits slow keepalive
        assert_eq!(
            pacer.on_static_tick(t0 + Duration::from_millis(1700), t0, false, 0),
            StaticStepAction::EncodeKeepalive
        );
    }

    #[test]
    fn opus_audio_framer_preserves_center_channel_and_continuous_phase_at_44100hz() {
        // 5.1 surround with audio ONLY in center channel (index 2) must downmix to audible stereo
        let surround_5_1: Vec<i16> = (0..60).flat_map(|_| [0, 0, 20_000, 0, 0, 0]).collect();
        let mut stereo = Vec::new();
        downmix_to_stereo_i16(&surround_5_1, 6, &mut stereo);
        assert_eq!(stereo.len(), 120);
        assert!(stereo[0] > 5_000 && stereo[0] == stereo[1]);

        // Continuous-phase 44.1kHz -> 48kHz across 100 chunks (1s) produces ~200 5ms Opus frames
        let mut framer = OpusAudioFramer::new_48khz_stereo(128_000).unwrap();
        let mut total_packets = 0usize;
        for chunk_idx in 0..100 {
            let mut pcm = Vec::with_capacity(441 * 2);
            for i in 0..441 {
                let n = (chunk_idx * 441 + i) as f64;
                let s = ((n * 440.0 * std::f64::consts::TAU / 44_100.0).sin() * 12_000.0) as i16;
                pcm.push(s);
                pcm.push(s);
            }
            total_packets += framer
                .push_pcm_with_rate_and_encode(&pcm, 2, 44_100)
                .len();
        }
        assert!(
            (198..=202).contains(&total_packets),
            "1.0s of 44.1kHz audio must yield ~200 5ms 48kHz Opus frames, got {total_packets}"
        );
    }
}
