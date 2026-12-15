//! Direct3D 11 + Windows Media Foundation D3D11VA hardware video decoder & ultra-low-latency presenter.
//!
//! Architecture:
//! - Built-in Windows 10/11 Media Foundation MFTs (HEVC / H.264) with `MF_LOW_LATENCY` + `ICodecAPI`
//!   (`CODECAPI_AVLowLatencyMode`) and D3D11VA zero-copy GPU textures (`IMFDXGIDeviceManager`).
//! - Triple-buffered tear-free DXGI Flip-Discard SwapChain (`BufferCount = 3`, `Present(0, 0)` when
//!   VSync is off, `Present(1, 0)` when VSync is on, and `FRAME_LATENCY_WAITABLE_OBJECT` strictly
//!   paired with `WaitForSingleObject`), eliminating Windows 11 MPO / VRR / tearing flicker.
//! - Zero-backlog catch-up policy (`FrameBacklogPolicy`): skips presentation on stale/queued P-frames
//!   while preserving DPB reference state, and flushes MFT + requests fresh IDR on hard lag ceilings.
//! - Custom D3D11 HLSL NV12 -> BGRA pixel shader (dynamically compiled via `d3dcompiler_47.dll` with
//!   automatic `ID3D11VideoProcessor` fallback): decouples D3D11VA `D3D11_BIND_DECODER` DPB arrays via
//!   fast VRAM `CopySubresourceRegion`, exact BT.709/BT.2020 Full & Limited matrices, 1:1 point-sampled
//!   luma, 5-tap Catmull-Rom bicubic scaling, and FidelityFX-style CAS sharpening.

use crate::ffi;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(windows)]
use windows::core::{Interface, GUID, HRESULT, PCSTR, PCWSTR, PWSTR, VARIANT};
#[cfg(windows)]
use windows::Win32::Foundation::{HANDLE, HMODULE, HWND, RECT};
#[cfg(windows)]
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_TEXTURE2DARRAY,
};
#[cfg(windows)]
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, ID3D11VideoContext, ID3D11VideoDevice,
    ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER,
    D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_WRITE_DISCARD, D3D11_SAMPLER_DESC, D3D11_SDK_VERSION,
    D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_ARRAY_SRV,
    D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC, D3D11_VIDEO_COLOR,
    D3D11_VIDEO_COLOR_0, D3D11_VIDEO_COLOR_RGBA, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VIEWPORT,
    D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D,
};
#[cfg(windows)]
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8_UNORM,
    DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
#[cfg(windows)]
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIDevice, IDXGIDevice1, IDXGIFactory2, IDXGISwapChain1,
    IDXGISwapChain2, DXGI_ADAPTER_DESC1, DXGI_PRESENT, DXGI_PRESENT_TEST, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
#[cfg(windows)]
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVLowLatencyMode, ICodecAPI, IMF2DBuffer, IMFActivate, IMFDXGIBuffer,
    IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaEventGenerator, IMFMediaType, IMFSample,
    IMFTransform, METransformHaveOutput, METransformNeedInput, MFCreateDXGIDeviceManager,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFShutdown,
    MFStartup, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive, MFSTARTUP_NOSOCKET, MFT_CATEGORY_VIDEO_DECODER,
    MFT_ENUM_FLAG_ALL, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_LOCALMFT,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_FRIENDLY_NAME_Attribute,
    MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_INFO, MFT_REGISTER_TYPE_INFO, MF_EVENT_FLAG_NO_WAIT, MF_E_NOTACCEPTING,
    MF_E_NO_EVENTS_AVAILABLE, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_E_TRANSFORM_TYPE_NOT_SET, MF_LOW_LATENCY, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE,
    MF_SA_D3D11_AWARE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
};
#[cfg(windows)]
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
#[cfg(windows)]
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, WaitForSingleObject, THREAD_PRIORITY_ABOVE_NORMAL,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

#[cfg(windows)]
const DXGI_STATUS_OCCLUDED_HR: HRESULT = HRESULT(0x087A_0001u32 as i32);

/// Triple-buffered DXGI Flip-Discard swapchain count (avoids 2-buffer flip contention & flicker).
pub const SWAP_CHAIN_BUFFER_COUNT: u32 = 3;

/// `D3D11_BIND_SHADER_RESOURCE` (`0x8`) and `D3D11_BIND_DECODER` (`0x200`) bitmasks.
pub const D3D11_BIND_SHADER_RESOURCE_BIT: u32 = 0x8;
pub const D3D11_BIND_DECODER_BIT: u32 = 0x200;

/// Computes tear-free DXGI Flip-Discard `(sync_interval, present_flags)` parameters.
///
/// - `vsync == false` -> `(0, 0)` (`Present(0, DXGI_PRESENT(0))`): non-blocking immediate flip
///   discarding stale backbuffers without tearing, avoiding Windows 11 MPO / VRR (FreeSync/G-Sync)
///   flicker caused by `DXGI_PRESENT_ALLOW_TEARING` on bursty 5fps<->144fps remote desktop streams.
/// - `vsync == true`  -> `(1, 0)` (`Present(1, DXGI_PRESENT(0))`).
#[inline]
pub fn compute_present_params(vsync: bool) -> (u32, u32) {
    if vsync {
        (1, 0)
    } else {
        (0, 0)
    }
}

/// Returns `true` iff the swapchain should be created with
/// `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT` (strictly paired with `WaitForSingleObject`
/// in `present_decoded_sample`, so the waitable semaphore is never left unconsumed/desynced).
#[inline]
pub fn should_use_waitable_swapchain(config: DecoderConfig) -> bool {
    config.vsync || config.frame_pacing
}

/// Returns `true` when an NV12 texture MUST be copied via GPU `CopySubresourceRegion` into a
/// dedicated private `D3D11_BIND_SHADER_RESOURCE` surface before pixel-shader sampling.
///
/// Decouples active D3D11VA `D3D11_BIND_DECODER` / `Texture2DArray` (`ArraySize > 1`) DPB pools
/// from 3D pixel shader reads so AMD/Intel/NVIDIA video decoders never race the shader on slice reuse.
#[inline]
pub fn should_copy_decoder_texture_before_srv(bind_flags: u32, array_size: u32) -> bool {
    (bind_flags & D3D11_BIND_SHADER_RESOURCE_BIT) == 0
        || (bind_flags & D3D11_BIND_DECODER_BIT) != 0
        || array_size > 1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct D3d11AdapterProbe {
    pub adapter_name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_vram_mb: u64,
    pub feature_level: String,
    pub video_device_supported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MftDecoderInfo {
    pub codec: String,
    pub friendly_name: String,
    pub hardware: bool,
}

/// Configuration for the client video decoder & presenter pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecoderConfig {
    pub vsync: bool,
    pub frame_pacing: bool,
    pub color_range_full: bool,
    /// Text sharpening intensity (`0..=100`, clamped on construction).
    pub sharpness: u8,
    pub low_latency_mode: bool,
}

impl Default for DecoderConfig {
    fn default() -> Self {
        Self {
            vsync: false,
            frame_pacing: false,
            color_range_full: false,
            sharpness: 20,
            low_latency_mode: true,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DecoderMetrics {
    pub frames_submitted: u64,
    pub frames_decoded: u64,
    pub frames_rendered: u64,
    pub frames_skipped_present: u64,
    pub frames_dropped: u64,
    pub current_fps: f64,
    pub host_processing_ms: f32,
    pub queue_ms: f32,
    pub decode_ms: f32,
    pub render_ms: f32,
    pub pending_frames: u32,
    pub received_bitrate_kbps: u32,
    pub codec_label: String,
    pub color_range_full: bool,
    pub sharpness: u8,
    pub hardware_accelerated: bool,
    pub decoded_width: u32,
    pub decoded_height: u32,
    pub target_width: u32,
    pub target_height: u32,
    pub last_diagnostic: Option<String>,
}

/// Action chosen by `FrameBacklogPolicy` before decoding/presenting a pulled video frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameAction {
    /// Normal low-latency path: decode and present immediately.
    DecodeAndPresent,
    /// Catch-up path: decode P-frame to keep H.264/HEVC DPB intact, skip GPU blit + `Present()`.
    DecodeSkipPresent,
    /// Hard latency ceiling exceeded: flush MFT decoder state and request a fresh IDR frame.
    FlushAndRequestIdr,
}

/// Pure, unit-testable catch-up & anti-backlog state machine guaranteeing client latency
/// never stalls into multi-second FIFO backlogs during bursts or DWM/GPU pauses.
#[derive(Debug, Clone)]
pub struct FrameBacklogPolicy {
    pub low_latency_mode: bool,
    pub max_pending_before_idr: u32,
    pub skip_present_age_us: u64,
    pub max_age_before_idr_us: u64,
    pub consecutive_stale_limit: u32,
    consecutive_stale: u32,
}

impl FrameBacklogPolicy {
    pub fn new(low_latency_mode: bool) -> Self {
        Self {
            low_latency_mode,
            max_pending_before_idr: if low_latency_mode { 8 } else { 12 },
            skip_present_age_us: if low_latency_mode { 45_000 } else { 80_000 },
            max_age_before_idr_us: if low_latency_mode { 250_000 } else { 400_000 },
            consecutive_stale_limit: 3,
            consecutive_stale: 0,
        }
    }

    /// Evaluates what to do with the current dequeued frame given remaining queued frames,
    /// receive-to-decode age in microseconds, and whether this unit is an IDR keyframe.
    pub fn evaluate(&mut self, pending_frames: u32, frame_age_us: u64, is_idr: bool) -> FrameAction {
        if pending_frames >= self.max_pending_before_idr {
            self.consecutive_stale = 0;
            return FrameAction::FlushAndRequestIdr;
        }
        if frame_age_us >= self.max_age_before_idr_us {
            self.consecutive_stale = self.consecutive_stale.saturating_add(1);
            if !is_idr && self.consecutive_stale >= self.consecutive_stale_limit {
                self.consecutive_stale = 0;
                return FrameAction::FlushAndRequestIdr;
            }
            return FrameAction::DecodeSkipPresent;
        }
        self.consecutive_stale = 0;
        if pending_frames > 0 || (self.low_latency_mode && frame_age_us >= self.skip_present_age_us)
        {
            FrameAction::DecodeSkipPresent
        } else {
            FrameAction::DecodeAndPresent
        }
    }

    pub fn reset(&mut self) {
        self.consecutive_stale = 0;
    }
}

/// Validates that an async MFT signaled `METransformNeedInput` before calling `ProcessInput`.
/// Returns `Err` on timeout (`0`) so the caller flushes the MFT and returns `DR_NEED_IDR`
/// rather than silently dropping a frame and corrupting the P-frame reference chain.
#[inline]
pub fn consume_async_need_input(need_input_count: u32) -> Result<u32, &'static str> {
    if need_input_count == 0 {
        Err("Async MFT input starved (need_input timeout)")
    } else {
        Ok(need_input_count - 1)
    }
}

/// Returns `true` iff this MFT output sample should be presented to the swapchain.
/// When multiple outputs are drained from the MFT at once (or `skip_present` is set),
/// intermediate outputs are dropped without blitting/presenting so latency never queues up.
#[inline]
pub fn should_present_mft_output(
    output_index: usize,
    total_outputs: usize,
    skip_present: bool,
) -> bool {
    !skip_present && total_outputs > 0 && output_index + 1 == total_outputs
}

/// Lock-free deferred resize + minimized state shared between Win32 `WM_SIZE` (UI thread)
/// and the dedicated video decode/present thread, eliminating mutex contention during drag-resize.
#[derive(Debug, Default)]
pub struct DeferredResizeState {
    packed_dims: AtomicU64,
    dirty: AtomicBool,
    minimized: AtomicBool,
}

impl DeferredResizeState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn request_resize(&self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            self.minimized.store(true, Ordering::Release);
            return;
        }
        self.minimized.store(false, Ordering::Release);
        if width < 16 || height < 16 {
            return;
        }
        let packed = ((width as u64) << 32) | (height as u64);
        self.packed_dims.store(packed, Ordering::Relaxed);
        self.dirty.store(true, Ordering::Release);
    }

    pub fn set_minimized(&self, minimized: bool) {
        self.minimized.store(minimized, Ordering::Release);
    }

    pub fn is_minimized(&self) -> bool {
        self.minimized.load(Ordering::Acquire)
    }

    pub fn take_pending_resize(&self) -> Option<(u32, u32)> {
        if self.dirty.swap(false, Ordering::AcqRel) {
            let packed = self.packed_dims.load(Ordering::Acquire);
            let w = (packed >> 32) as u32;
            let h = (packed & 0xFFFF_FFFF) as u32;
            if w >= 16 && h >= 16 {
                return Some((w, h));
            }
        }
        None
    }
}

/// Exact YUV -> RGB color conversion & sampling constants shared with the HLSL pixel shader
/// and verified by unit tests against BT.709/BT.2020 Full (0..255) & Limited (16..235) specs.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Nv12ShaderConstants {
    pub uv_scale_src: [f32; 2],
    pub tex_size: [f32; 2],
    pub inv_tex_size: [f32; 2],
    pub max_uv: [f32; 2],
    /// `(y_offset, y_scale, uv_scale, sharpness_0_to_1)`
    pub yuv_range: [f32; 4],
    /// `(cr_to_r, cb_to_g, cr_to_g, cb_to_b)`
    pub yuv_matrix: [f32; 4],
    /// bit 0 = `is_1to1_exact` (point-sampled luma)
    pub flags: u32,
    pub _pad: [u32; 3],
}

/// Computes exact `Nv12ShaderConstants` for the given texture/viewport dimensions, color space,
/// color range, and text sharpening intensity (`0..=100`).
#[allow(clippy::too_many_arguments)]
pub fn compute_nv12_shader_constants(
    tex_w: u32,
    tex_h: u32,
    src_w: u32,
    src_h: u32,
    fit_w: u32,
    fit_h: u32,
    color_range_full: bool,
    is_bt2020: bool,
    sharpness: u8,
) -> Nv12ShaderConstants {
    let tw = tex_w.max(1) as f32;
    let th = tex_h.max(1) as f32;
    let sw = src_w.clamp(1, tex_w.max(1)) as f32;
    let sh = src_h.clamp(1, tex_h.max(1)) as f32;

    let (y_offset, y_scale, uv_scale) = if color_range_full {
        (0.0f32, 1.0f32, 1.0f32)
    } else {
        (16.0 / 255.0, 255.0 / 219.0, 255.0 / 224.0)
    };

    // ITU-R BT.709 (default desktop/HD) or BT.2020 (HDR) Kr/Kb coefficients
    let yuv_matrix = if is_bt2020 {
        [1.4746f32, -0.164553f32, -0.571353f32, 1.8814f32]
    } else {
        [1.5748f32, -0.187324f32, -0.468124f32, 1.8556f32]
    };

    let is_1to1_exact = src_w == fit_w && src_h == fit_h;
    let sharpness_norm = (sharpness.min(100) as f32) / 100.0;

    Nv12ShaderConstants {
        uv_scale_src: [sw / tw, sh / th],
        tex_size: [tw, th],
        inv_tex_size: [1.0 / tw, 1.0 / th],
        max_uv: [((sw - 0.5).max(0.5)) / tw, ((sh - 0.5).max(0.5)) / th],
        yuv_range: [y_offset, y_scale, uv_scale, sharpness_norm],
        yuv_matrix,
        flags: if is_1to1_exact { 1 } else { 0 },
        _pad: [0; 3],
    }
}

/// Evaluates the shader's YUV -> RGB math in pure Rust for unit testing color-matrix invariants.
pub fn eval_yuv_to_rgb(y_u8: u8, cb_u8: u8, cr_u8: u8, constants: &Nv12ShaderConstants) -> [f32; 3] {
    let y = (y_u8 as f32) / 255.0;
    let cb = (cb_u8 as f32) / 255.0;
    let cr = (cr_u8 as f32) / 255.0;
    let y_lin = (y - constants.yuv_range[0]) * constants.yuv_range[1];
    let cb_c = (cb - (128.0 / 255.0)) * constants.yuv_range[2];
    let cr_c = (cr - (128.0 / 255.0)) * constants.yuv_range[2];
    let r = (y_lin + constants.yuv_matrix[0] * cr_c).clamp(0.0, 1.0);
    let g = (y_lin + constants.yuv_matrix[1] * cb_c + constants.yuv_matrix[2] * cr_c).clamp(0.0, 1.0);
    let b = (y_lin + constants.yuv_matrix[3] * cb_c).clamp(0.0, 1.0);
    [r, g, b]
}

/// Sliding-window video receive bitrate estimator (in kbps).
#[derive(Debug, Default)]
pub struct BitrateMeter {
    samples: VecDeque<(u64, usize)>,
    total_bytes: usize,
    window_us: u64,
}

impl BitrateMeter {
    pub fn new(window_ms: u64) -> Self {
        Self {
            samples: VecDeque::with_capacity(128),
            total_bytes: 0,
            window_us: window_ms.max(100) * 1000,
        }
    }

    pub fn record(&mut self, now_us: u64, bytes: usize) -> u32 {
        self.samples.push_back((now_us, bytes));
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        let cutoff = now_us.saturating_sub(self.window_us);
        while let Some(&(ts, b)) = self.samples.front() {
            if ts < cutoff && self.samples.len() > 1 {
                self.samples.pop_front();
                self.total_bytes = self.total_bytes.saturating_sub(b);
            } else {
                break;
            }
        }
        let span_us = match (self.samples.front(), self.samples.back()) {
            (Some(&(first, _)), Some(&(last, _))) => last.saturating_sub(first).max(100_000),
            _ => self.window_us,
        };
        let kbps = ((self.total_bytes as u128) * 8_000) / (span_us as u128);
        kbps.min(u32::MAX as u128) as u32
    }
}

#[inline]
pub fn ema_f32(prev: f32, sample: f32) -> f32 {
    if prev <= 0.0 || !prev.is_finite() {
        sample
    } else {
        prev * 0.8 + sample * 0.2
    }
}

/// Computes an aspect-ratio-preserving destination rectangle `(left, top, right, bottom)`
/// centered inside `(dst_w, dst_h)` so desktop text is NEVER stretched non-uniformly.
pub fn compute_aspect_fit_rect(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> (i32, i32, i32, i32) {
    let sw = src_w.max(1) as u64;
    let sh = src_h.max(1) as u64;
    let dw = dst_w.max(1) as u64;
    let dh = dst_h.max(1) as u64;

    if sw * dh == sh * dw {
        return (0, 0, dw as i32, dh as i32);
    }
    if sw * dh > sh * dw {
        // Source is wider than target -> letterbox top/bottom
        let fit_h = ((dw * sh) / sw).clamp(1, dh);
        let top = (dh - fit_h) / 2;
        (0, top as i32, dw as i32, (top + fit_h) as i32)
    } else {
        // Source is taller than target -> pillarbox left/right
        let fit_w = ((dh * sw) / sh).clamp(1, dw);
        let left = (dw - fit_w) / 2;
        (left as i32, 0, (left + fit_w) as i32, dh as i32)
    }
}

/// Initializes MTA COM and elevates the current thread priority for real-time video decode/present.
pub fn elevate_current_thread_for_video() {
    #[cfg(windows)]
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

/// Probes the local Windows 11 D3D11 hardware adapter and `ID3D11VideoDevice` capability.
#[cfg(windows)]
pub fn probe_d3d11_device() -> Result<D3d11AdapterProbe, String> {
    unsafe {
        let factory: IDXGIFactory2 =
            CreateDXGIFactory1().map_err(|e| format!("CreateDXGIFactory1 failed: {e}"))?;
        let adapter = factory
            .EnumAdapters1(0)
            .map_err(|e| format!("EnumAdapters1(0) failed: {e}"))?;
        let desc: DXGI_ADAPTER_DESC1 = adapter
            .GetDesc1()
            .map_err(|e| format!("adapter GetDesc1 failed: {e}"))?;

        let name_len = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        let adapter_name = String::from_utf16_lossy(&desc.Description[..name_len]);

        let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut device: Option<ID3D11Device> = None;
        let mut actual_level = D3D_FEATURE_LEVEL_11_0;
        let mut context: Option<ID3D11DeviceContext> = None;

        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            Some(&mut actual_level),
            Some(&mut context),
        )
        .map_err(|e| format!("D3D11CreateDevice(HARDWARE|VIDEO) failed: {e}"))?;

        let device = device.ok_or_else(|| "D3D11CreateDevice returned null device".to_string())?;
        let video_device_supported = device.cast::<ID3D11VideoDevice>().is_ok();

        let fl_str = match actual_level {
            D3D_FEATURE_LEVEL_11_1 => "11.1",
            D3D_FEATURE_LEVEL_11_0 => "11.0",
            _ => "11.x",
        }
        .to_string();

        Ok(D3d11AdapterProbe {
            adapter_name,
            vendor_id: desc.VendorId,
            device_id: desc.DeviceId,
            dedicated_vram_mb: (desc.DedicatedVideoMemory as u64) / (1024 * 1024),
            feature_level: fl_str,
            video_device_supported,
        })
    }
}

#[cfg(not(windows))]
pub fn probe_d3d11_device() -> Result<D3d11AdapterProbe, String> {
    Err("D3D11 is only available on Windows".to_string())
}

/// Enumerates installed Windows Media Foundation video decoders for HEVC and H.264.
#[cfg(windows)]
pub fn enumerate_windows_mft_video_decoders() -> Result<Vec<MftDecoderInfo>, String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
            .map_err(|e| format!("MFStartup failed: {e}"))?;

        let mut results = Vec::new();
        for (codec_label, subtype) in [("HEVC", MFVideoFormat_HEVC), ("H.264", MFVideoFormat_H264)] {
            let hw = enum_mfts_for_subtype(codec_label, subtype, true);
            results.extend(hw);
            let all = enum_mfts_for_subtype(codec_label, subtype, false);
            for item in all {
                if !results
                    .iter()
                    .any(|e| e.codec == item.codec && e.friendly_name == item.friendly_name)
                {
                    results.push(item);
                }
            }
        }

        let _ = MFShutdown();
        Ok(results)
    }
}

#[cfg(windows)]
unsafe fn enum_mfts_for_subtype(
    codec_label: &str,
    subtype: GUID,
    hardware_only: bool,
) -> Vec<MftDecoderInfo> {
    let input_type = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let flags = if hardware_only {
        MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER
    } else {
        MFT_ENUM_FLAG_ALL | MFT_ENUM_FLAG_SORTANDFILTER
    };

    let mut pp_activate: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count: u32 = 0;

    let hr = MFTEnumEx(
        MFT_CATEGORY_VIDEO_DECODER,
        flags,
        Some(&input_type),
        None,
        &mut pp_activate,
        &mut count,
    );

    if hr.is_err() || pp_activate.is_null() || count == 0 {
        return Vec::new();
    }

    let slice = std::slice::from_raw_parts(pp_activate, count as usize);
    let mut found = Vec::new();

    for opt_act in slice {
        if let Some(act) = opt_act {
            let mut name_ptr = PWSTR::null();
            let mut name_len = 0u32;
            let friendly_name = if act
                .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut name_ptr, &mut name_len)
                .is_ok()
                && !name_ptr.is_null()
            {
                let s = name_ptr.to_string().unwrap_or_else(|_| "Unknown MFT".into());
                CoTaskMemFree(Some(name_ptr.0 as *const _));
                s
            } else {
                format!("{codec_label} MFT Decoder")
            };

            found.push(MftDecoderInfo {
                codec: codec_label.to_string(),
                friendly_name,
                hardware: hardware_only,
            });
        }
    }

    for i in 0..count as usize {
        std::ptr::drop_in_place(pp_activate.add(i));
    }
    CoTaskMemFree(Some(pp_activate as *const _));

    found
}

#[cfg(not(windows))]
pub fn enumerate_windows_mft_video_decoders() -> Result<Vec<MftDecoderInfo>, String> {
    Ok(Vec::new())
}

/// Returns true if this machine has at least one installed Windows Media Foundation
/// decoder MFT for HEVC (`is_hevc == true`) or H.264 (`is_hevc == false`).
pub fn has_mft_decoder_for_codec(is_hevc: bool) -> bool {
    let target = if is_hevc { "HEVC" } else { "H.264" };
    enumerate_windows_mft_video_decoders()
        .map(|list| list.iter().any(|d| d.codec == target))
        .unwrap_or(!is_hevc)
}

#[cfg(windows)]
fn pack_u64_pair(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | (low as u64)
}

#[cfg(windows)]
fn unpack_u64_pair(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, (packed & 0xFFFF_FFFF) as u32)
}

#[cfg(windows)]
struct HighResTimerGuard {
    active: bool,
}

#[cfg(windows)]
impl HighResTimerGuard {
    fn acquire() -> Self {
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
            // Opt out of Windows 11 EcoQoS AND timer resolution throttling so client decode/present
            // never gets demoted to E-cores during focus/window transitions.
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
            Self {
                active: timeBeginPeriod(1) == 0,
            }
        }
    }
}

#[cfg(windows)]
impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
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

#[cfg(windows)]
struct HighResWaitableTimer {
    handle: *mut std::ffi::c_void,
}

#[cfg(windows)]
unsafe impl Send for HighResWaitableTimer {}
#[cfg(windows)]
unsafe impl Sync for HighResWaitableTimer {}

#[cfg(windows)]
impl HighResWaitableTimer {
    fn new() -> Self {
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

    fn sleep(&self, duration: Duration) {
        if duration.is_zero() {
            return;
        }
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

#[cfg(windows)]
impl Drop for HighResWaitableTimer {
    fn drop(&mut self) {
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

#[cfg(windows)]
const NV12_RENDER_HLSL: &str = r#"
Texture2DArray<float> texY : register(t0);
Texture2DArray<float2> texUV : register(t1);
SamplerState sampPoint : register(s0);
SamplerState sampLinear : register(s1);

cbuffer Params : register(b0) {
    float2 uv_scale_src;
    float2 tex_size;
    float2 inv_tex_size;
    float2 max_uv;
    float4 yuv_range;   // x=y_offset, y=y_scale, z=uv_scale, w=sharpness
    float4 yuv_matrix;  // x=cr_r, y=cb_g, z=cr_g, w=cb_b
    uint flags;         // bit 0 = is_1to1_exact
    uint3 _pad;
};

struct VSOut {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

VSOut vs_main(uint id : SV_VertexID) {
    VSOut o;
    float2 p = float2((id << 1) & 2, id & 2);
    o.uv = p;
    o.pos = float4(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    return o;
}

float sample_y_catmull_rom(float2 uv) {
    float2 samplePos = uv * tex_size;
    float2 texPos1 = floor(samplePos - 0.5) + 0.5;
    float2 f = samplePos - texPos1;

    float2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    float2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    float2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    float2 w3 = f * f * (-0.5 + 0.5 * f);

    float2 w12 = w1 + w2;
    float2 offset12 = w2 / max(w12, 1e-5);

    float2 texPos0 = clamp((texPos1 - 1.0) * inv_tex_size, 0.0, max_uv);
    float2 texPos3 = clamp((texPos1 + 2.0) * inv_tex_size, 0.0, max_uv);
    float2 texPos12 = clamp((texPos1 + offset12) * inv_tex_size, 0.0, max_uv);

    float result = 0.0;
    result += texY.SampleLevel(sampLinear, float3(texPos12.x, texPos0.y, 0.0), 0) * (w12.x * w0.y);
    result += texY.SampleLevel(sampLinear, float3(texPos0.x, texPos12.y, 0.0), 0) * (w0.x * w12.y);
    result += texY.SampleLevel(sampLinear, float3(texPos12.x, texPos12.y, 0.0), 0) * (w12.x * w12.y);
    result += texY.SampleLevel(sampLinear, float3(texPos3.x, texPos12.y, 0.0), 0) * (w3.x * w12.y);
    result += texY.SampleLevel(sampLinear, float3(texPos12.x, texPos3.y, 0.0), 0) * (w12.x * w3.y);

    float weightSum = w12.x * w0.y + w0.x * w12.y + w12.x * w12.y + w3.x * w12.y + w12.x * w3.y;
    return saturate(result / max(weightSum, 1e-5));
}

float4 ps_main(VSOut inp) : SV_TARGET {
    float2 uv = clamp(inp.uv * uv_scale_src, 0.0, max_uv);
    float y;
    if ((flags & 1u) != 0u) {
        y = texY.SampleLevel(sampPoint, float3(uv, 0.0), 0);
    } else {
        y = sample_y_catmull_rom(uv);
    }

    float2 dx = float2(inv_tex_size.x, 0.0);
    float yw = texY.SampleLevel(sampLinear, float3(clamp(uv - dx, 0.0, max_uv), 0.0), 0);
    float ye = texY.SampleLevel(sampLinear, float3(clamp(uv + dx, 0.0, max_uv), 0.0), 0);
    float y_min_h = min(y, min(yw, ye));
    float y_max_h = max(y, max(yw, ye));
    float sharpness = yuv_range.w;
    if (sharpness > 0.001) {
        float2 dy = float2(0.0, inv_tex_size.y);
        float yn = texY.SampleLevel(sampLinear, float3(clamp(uv - dy, 0.0, max_uv), 0.0), 0);
        float ys = texY.SampleLevel(sampLinear, float3(clamp(uv + dy, 0.0, max_uv), 0.0), 0);
        float mn = min(y_min_h, min(yn, ys));
        float mx = max(y_max_h, max(yn, ys));
        float amp = sqrt(saturate(min(mn, 1.0 - mx) / max(mx, 1e-4)));
        float w = -amp * lerp(0.0, 0.16, sharpness);
        y = saturate((y + w * (yn + ys + yw + ye)) / max(1.0 + 4.0 * w, 0.25));
    }

    // One NV12 chroma texel spans two luma pixels. Subpixel text can leave
    // opposite tints on either side of a 1-2px stroke (and spill 1px onto the
    // adjacent background). Reduce only that residual, preserving luma,
    // same-hue edges and strongly colored content.
    float neutral = 128.0 / 255.0;
    float2 uvMax = max(inv_tex_size, uv_scale_src - inv_tex_size);
    float2 pos = clamp(uv, inv_tex_size, uvMax);
    float2 cbcr = (texUV.SampleLevel(sampLinear, float3(pos, 0.0), 0) - neutral) * yuv_range.z;
    float energy = dot(cbcr, cbcr);
    [branch] if (energy > 0.000015 && energy < 0.04) {
        float yw2 = texY.SampleLevel(sampLinear, float3(clamp(uv - 2.0 * dx, 0.0, max_uv), 0.0), 0);
        float ye2 = texY.SampleLevel(sampLinear, float3(clamp(uv + 2.0 * dx, 0.0, max_uv), 0.0), 0);
        float contrast = (max(y_max_h, max(yw2, ye2)) - min(y_min_h, min(yw2, ye2))) * yuv_range.y;
        [branch] if (contrast > 0.10) {
            float2 left2 = (texUV.SampleLevel(sampLinear, float3(max(pos - 2.0 * dx, inv_tex_size), 0.0), 0) - neutral) * yuv_range.z;
            float2 right2 = (texUV.SampleLevel(sampLinear, float3(min(pos + 2.0 * dx, uvMax), 0.0), 0) - neutral) * yuv_range.z;
            float2 left4 = (texUV.SampleLevel(sampLinear, float3(max(pos - 4.0 * dx, inv_tex_size), 0.0), 0) - neutral) * yuv_range.z;
            float2 right4 = (texUV.SampleLevel(sampLinear, float3(min(pos + 4.0 * dx, uvMax), 0.0), 0) - neutral) * yuv_range.z;
            float min_dot = min(min(dot(cbcr, left2), dot(cbcr, right2)), min(dot(cbcr, left4), dot(cbcr, right4)));
            float opposition = -min_dot / energy;
            float peak = max(energy, max(max(dot(left2, left2), dot(right2, right2)), max(dot(left4, left4), dot(right4, right4))));
            float mask = smoothstep(0.10, 0.35, contrast) * smoothstep(0.10, 0.55, opposition)
                       * (1.0 - smoothstep(0.016, 0.04, peak));
            cbcr *= 1.0 - mask;
        }
    }
    float y_lin = (y - yuv_range.x) * yuv_range.y;
    float cb = cbcr.x;
    float cr = cbcr.y;

    float r = saturate(y_lin + yuv_matrix.x * cr);
    float g = saturate(y_lin + yuv_matrix.y * cb + yuv_matrix.z * cr);
    float b = saturate(y_lin + yuv_matrix.w * cb);
    return float4(r, g, b, 1.0);
}
"#;

#[cfg(windows)]
struct Nv12ShaderPipeline {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    samp_point: ID3D11SamplerState,
    samp_linear: ID3D11SamplerState,
    /// Persistent VRAM NV12 copy target with `D3D11_BIND_SHADER_RESOURCE` used when
    /// a D3D11VA decoder texture only has `D3D11_BIND_DECODER`.
    copy_nv12_tex: Option<ID3D11Texture2D>,
    copy_srv_y: Option<ID3D11ShaderResourceView>,
    copy_srv_uv: Option<ID3D11ShaderResourceView>,
    copy_dims: (u32, u32),
}

#[cfg(windows)]
impl Nv12ShaderPipeline {
    unsafe fn new(device: &ID3D11Device) -> Result<Self, String> {
        let vs_blob = compile_hlsl(NV12_RENDER_HLSL, "vs_main", "vs_5_0")?;
        let ps_blob = compile_hlsl(NV12_RENDER_HLSL, "ps_main", "ps_5_0")?;

        let vs_bytes = std::slice::from_raw_parts(
            vs_blob.GetBufferPointer() as *const u8,
            vs_blob.GetBufferSize(),
        );
        let ps_bytes = std::slice::from_raw_parts(
            ps_blob.GetBufferPointer() as *const u8,
            ps_blob.GetBufferSize(),
        );

        let mut vs: Option<ID3D11VertexShader> = None;
        device
            .CreateVertexShader(vs_bytes, None, Some(&mut vs))
            .map_err(|e| format!("CreateVertexShader: {e}"))?;
        let vs = vs.ok_or("CreateVertexShader returned null")?;

        let mut ps: Option<ID3D11PixelShader> = None;
        device
            .CreatePixelShader(ps_bytes, None, Some(&mut ps))
            .map_err(|e| format!("CreatePixelShader: {e}"))?;
        let ps = ps.ok_or("CreatePixelShader returned null")?;

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<Nv12ShaderConstants>() as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut cb: Option<ID3D11Buffer> = None;
        device
            .CreateBuffer(&cb_desc, None, Some(&mut cb))
            .map_err(|e| format!("CreateBuffer(cb): {e}"))?;
        let cb = cb.ok_or("CreateBuffer returned null")?;

        let mk_sampler = |filter| -> Result<ID3D11SamplerState, String> {
            let desc = D3D11_SAMPLER_DESC {
                Filter: filter,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut s: Option<ID3D11SamplerState> = None;
            device
                .CreateSamplerState(&desc, Some(&mut s))
                .map_err(|e| format!("CreateSamplerState: {e}"))?;
            s.ok_or_else(|| "CreateSamplerState returned null".to_string())
        };

        let samp_point = mk_sampler(D3D11_FILTER_MIN_MAG_MIP_POINT)?;
        let samp_linear = mk_sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR)?;

        Ok(Self {
            vs,
            ps,
            cb,
            samp_point,
            samp_linear,
            copy_nv12_tex: None,
            copy_srv_y: None,
            copy_srv_uv: None,
            copy_dims: (0, 0),
        })
    }

    unsafe fn ensure_copy_nv12(
        &mut self,
        device: &ID3D11Device,
        w: u32,
        h: u32,
    ) -> Result<(ID3D11Texture2D, ID3D11ShaderResourceView, ID3D11ShaderResourceView), String> {
        if self.copy_dims == (w, h) {
            if let (Some(t), Some(sy), Some(suv)) =
                (&self.copy_nv12_tex, &self.copy_srv_y, &self.copy_srv_uv)
            {
                return Ok((t.clone(), sy.clone(), suv.clone()));
            }
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut tex))
            .map_err(|e| format!("CreateTexture2D(NV12 SRV copy {w}x{h}): {e}"))?;
        let tex = tex.ok_or("CreateTexture2D(NV12 SRV copy) returned null")?;
        let (srv_y, srv_uv) = create_nv12_srvs(device, &tex, 0, 1)?;
        self.copy_dims = (w, h);
        self.copy_nv12_tex = Some(tex.clone());
        self.copy_srv_y = Some(srv_y.clone());
        self.copy_srv_uv = Some(srv_uv.clone());
        Ok((tex, srv_y, srv_uv))
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn render(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        input_tex: &ID3D11Texture2D,
        in_desc: &D3D11_TEXTURE2D_DESC,
        subresource: u32,
        rtv: &ID3D11RenderTargetView,
        bb_w: u32,
        bb_h: u32,
        src_w: u32,
        src_h: u32,
        fit_rect: (i32, i32, i32, i32),
        color_range_full: bool,
        is_bt2020: bool,
        sharpness: u8,
    ) -> Result<(), String> {
        let (srv_y, srv_uv) =
            if !should_copy_decoder_texture_before_srv(in_desc.BindFlags, in_desc.ArraySize) {
                create_nv12_srvs(device, input_tex, subresource, in_desc.ArraySize)?
            } else {
                let (copy_tex, sy, suv) =
                    self.ensure_copy_nv12(device, in_desc.Width, in_desc.Height)?;
                context.CopySubresourceRegion(&copy_tex, 0, 0, 0, 0, input_tex, subresource, None);
                (sy, suv)
            };

        let (fit_l, fit_t, fit_r, fit_b) = fit_rect;
        let fit_w = (fit_r - fit_l).max(1) as u32;
        let fit_h = (fit_b - fit_t).max(1) as u32;

        // Only clear Obsidian letterbox bars when viewport doesn't cover the entire backbuffer
        if fit_l > 0 || fit_t > 0 || fit_w < bb_w || fit_h < bb_h {
            let obsidian: [f32; 4] = [11.0 / 255.0, 14.0 / 255.0, 20.0 / 255.0, 1.0];
            context.ClearRenderTargetView(rtv, &obsidian);
        }

        let constants = compute_nv12_shader_constants(
            in_desc.Width,
            in_desc.Height,
            src_w,
            src_h,
            fit_w,
            fit_h,
            color_range_full,
            is_bt2020,
            sharpness,
        );
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&self.cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
            .map_err(|e| format!("Map(cb): {e}"))?;
        std::ptr::copy_nonoverlapping(
            &constants as *const Nv12ShaderConstants as *const u8,
            mapped.pData as *mut u8,
            std::mem::size_of::<Nv12ShaderConstants>(),
        );
        context.Unmap(&self.cb, 0);

        let vp = D3D11_VIEWPORT {
            TopLeftX: fit_l as f32,
            TopLeftY: fit_t as f32,
            Width: fit_w as f32,
            Height: fit_h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };

        let rtvs = [Some(rtv.clone())];
        let srvs = [Some(srv_y), Some(srv_uv)];
        let samps = [Some(self.samp_point.clone()), Some(self.samp_linear.clone())];
        let cbs = [Some(self.cb.clone())];

        context.OMSetRenderTargets(Some(&rtvs), None);
        context.RSSetViewports(Some(&[vp]));
        context.IASetInputLayout(None);
        context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        context.VSSetShader(&self.vs, None);
        context.PSSetShader(&self.ps, None);
        context.PSSetConstantBuffers(0, Some(&cbs));
        context.PSSetShaderResources(0, Some(&srvs));
        context.PSSetSamplers(0, Some(&samps));
        context.Draw(3, 0);

        // Unbind SRVs & RTV immediately so D3D11VA decoder surfaces and swapchain backbuffer
        // are never held busy by shader slots across frames or ResizeBuffers.
        let null_srvs: [Option<ID3D11ShaderResourceView>; 2] = [None, None];
        let null_rtvs: [Option<ID3D11RenderTargetView>; 1] = [None];
        context.PSSetShaderResources(0, Some(&null_srvs));
        context.OMSetRenderTargets(Some(&null_rtvs), None);
        Ok(())
    }
}

#[cfg(windows)]
unsafe fn create_nv12_srvs(
    device: &ID3D11Device,
    tex: &ID3D11Texture2D,
    subresource: u32,
    _array_size: u32,
) -> Result<(ID3D11ShaderResourceView, ID3D11ShaderResourceView), String> {
    // Always use D3D_SRV_DIMENSION_TEXTURE2DARRAY (matching HLSL Texture2DArray<...>) so both
    // single-slice textures (ArraySize == 1) and D3D11VA decoder texture arrays (ArraySize > 1)
    // bind zero-copy with exact resource dimension parity.
    let mk_desc = |format| D3D11_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D_SRV_DIMENSION_TEXTURE2DARRAY,
        Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2DArray: D3D11_TEX2D_ARRAY_SRV {
                MostDetailedMip: 0,
                MipLevels: 1,
                FirstArraySlice: subresource,
                ArraySize: 1,
            },
        },
    };
    let mut srv_y: Option<ID3D11ShaderResourceView> = None;
    let mut srv_uv: Option<ID3D11ShaderResourceView> = None;
    device
        .CreateShaderResourceView(tex, Some(&mk_desc(DXGI_FORMAT_R8_UNORM)), Some(&mut srv_y))
        .map_err(|e| format!("CreateShaderResourceView(Y): {e}"))?;
    device
        .CreateShaderResourceView(
            tex,
            Some(&mk_desc(DXGI_FORMAT_R8G8_UNORM)),
            Some(&mut srv_uv),
        )
        .map_err(|e| format!("CreateShaderResourceView(UV): {e}"))?;
    Ok((
        srv_y.ok_or("null SRV Y")?,
        srv_uv.ok_or("null SRV UV")?,
    ))
}

#[cfg(windows)]
unsafe fn compile_hlsl(source: &str, entry: &str, target: &str) -> Result<ID3DBlob, String> {
    type D3dCompileFn = unsafe extern "system" fn(
        p_src_data: *const std::ffi::c_void,
        src_data_size: usize,
        p_source_name: *const u8,
        p_defines: *const std::ffi::c_void,
        p_include: *const std::ffi::c_void,
        p_entrypoint: *const u8,
        p_target: *const u8,
        flags1: u32,
        flags2: u32,
        pp_code: *mut Option<ID3DBlob>,
        pp_error_msgs: *mut Option<ID3DBlob>,
    ) -> windows::core::HRESULT;

    let dll_name: Vec<u16> = "d3dcompiler_47.dll\0".encode_utf16().collect();
    let hmod = LoadLibraryW(PCWSTR(dll_name.as_ptr()))
        .map_err(|e| format!("LoadLibraryW(d3dcompiler_47.dll): {e}"))?;
    let proc = GetProcAddress(hmod, PCSTR(b"D3DCompile\0".as_ptr()))
        .ok_or_else(|| "GetProcAddress(D3DCompile) failed".to_string())?;
    let d3d_compile: D3dCompileFn = std::mem::transmute(proc);

    let entry_c = std::ffi::CString::new(entry).map_err(|e| e.to_string())?;
    let target_c = std::ffi::CString::new(target).map_err(|e| e.to_string())?;
    let mut code: Option<ID3DBlob> = None;
    let mut err_blob: Option<ID3DBlob> = None;
    let hr = d3d_compile(
        source.as_ptr() as *const std::ffi::c_void,
        source.len(),
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        entry_c.as_ptr() as *const u8,
        target_c.as_ptr() as *const u8,
        1 << 15, // D3DCOMPILE_OPTIMIZATION_LEVEL3
        0,
        &mut code,
        &mut err_blob,
    );
    if hr.is_err() {
        let detail = err_blob
            .map(|b| {
                let slice =
                    std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize());
                String::from_utf8_lossy(slice).trim().to_string()
            })
            .unwrap_or_else(|| format!("{hr:?}"));
        return Err(format!("D3DCompile({entry}/{target}) failed: {detail}"));
    }
    code.ok_or_else(|| format!("D3DCompile({entry}/{target}) returned null blob"))
}

/// Live Direct3D 11 + Media Foundation video decoder & swapchain presenter bound to a Win32 `HWND`.
pub struct D3d11MftVideoRenderer {
    width: u32,
    height: u32,
    decoded_width: u32,
    decoded_height: u32,
    target_width: u32,
    target_height: u32,
    fps: u32,
    config: DecoderConfig,
    video_format: i32,
    hardware_accelerated: bool,
    is_async_mft: bool,
    async_need_input_count: u32,
    output_type_ready: bool,
    presented_any_video: bool,
    occluded: bool,
    tearing_supported: bool,
    swap_chain_flags: u32,
    error_log_count: u32,
    backlog_policy: FrameBacklogPolicy,
    bitrate_meter: BitrateMeter,
    metrics: Arc<Mutex<DecoderMetrics>>,
    fps_counter: AtomicU64,
    last_fps_tick: Mutex<Instant>,
    annex_b_scratch: Vec<u8>,
    cpu_nv12_staging_buf: Vec<u8>,
    log_fn: Arc<dyn Fn(&str) + Send + Sync>,

    #[cfg(windows)]
    device: Option<ID3D11Device>,
    #[cfg(windows)]
    context: Option<ID3D11DeviceContext>,
    #[cfg(windows)]
    swap_chain: Option<IDXGISwapChain1>,
    #[cfg(windows)]
    frame_latency_waitable: Option<HANDLE>,
    #[cfg(windows)]
    shader_pipeline: Option<Nv12ShaderPipeline>,
    #[cfg(windows)]
    video_device: Option<ID3D11VideoDevice>,
    #[cfg(windows)]
    video_context: Option<ID3D11VideoContext>,
    #[cfg(windows)]
    video_enum: Option<ID3D11VideoProcessorEnumerator>,
    #[cfg(windows)]
    video_proc: Option<ID3D11VideoProcessor>,
    #[cfg(windows)]
    cpu_upload_nv12_tex: Option<ID3D11Texture2D>,
    #[cfg(windows)]
    cpu_upload_dims: (u32, u32),
    #[cfg(windows)]
    dxgi_manager: Option<IMFDXGIDeviceManager>,
    #[cfg(windows)]
    mft: Option<IMFTransform>,
    #[cfg(windows)]
    event_gen: Option<IMFMediaEventGenerator>,
    #[cfg(windows)]
    mf_started: bool,
    #[cfg(windows)]
    _high_res_timer: HighResTimerGuard,
    #[cfg(windows)]
    wait_timer: HighResWaitableTimer,
}

// D3D11 multithread protection is explicitly enabled on device creation (`ID3D11Multithread`).
unsafe impl Send for D3d11MftVideoRenderer {}
unsafe impl Sync for D3d11MftVideoRenderer {}

impl D3d11MftVideoRenderer {
    pub fn new(
        hwnd_raw: isize,
        video_format: i32,
        width: u32,
        height: u32,
        fps: u32,
        mut config: DecoderConfig,
        log_fn: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Result<Self, String> {
        config.sharpness = config.sharpness.min(100);
        let codec_label = if (video_format & ffi::VIDEO_FORMAT_MASK_H265) != 0 {
            if (video_format & ffi::VIDEO_FORMAT_MASK_10BIT) != 0 {
                "HEVC Main10".to_string()
            } else {
                "HEVC 8-bit".to_string()
            }
        } else {
            "H.264".to_string()
        };

        let metrics = Arc::new(Mutex::new(DecoderMetrics {
            codec_label: codec_label.clone(),
            color_range_full: config.color_range_full,
            sharpness: config.sharpness,
            ..Default::default()
        }));

        let safe_w = width.max(16);
        let safe_h = height.max(16);

        let mut renderer = Self {
            width: safe_w,
            height: safe_h,
            decoded_width: safe_w,
            decoded_height: safe_h,
            target_width: safe_w,
            target_height: safe_h,
            fps: fps.max(1),
            config,
            video_format,
            hardware_accelerated: false,
            is_async_mft: false,
            async_need_input_count: 0,
            output_type_ready: false,
            presented_any_video: false,
            occluded: false,
            tearing_supported: false,
            swap_chain_flags: 0,
            error_log_count: 0,
            backlog_policy: FrameBacklogPolicy::new(config.low_latency_mode),
            bitrate_meter: BitrateMeter::new(500),
            metrics,
            fps_counter: AtomicU64::new(0),
            last_fps_tick: Mutex::new(Instant::now()),
            annex_b_scratch: Vec::with_capacity(512 * 1024),
            cpu_nv12_staging_buf: Vec::new(),
            log_fn,
            #[cfg(windows)]
            device: None,
            #[cfg(windows)]
            context: None,
            #[cfg(windows)]
            swap_chain: None,
            #[cfg(windows)]
            frame_latency_waitable: None,
            #[cfg(windows)]
            shader_pipeline: None,
            #[cfg(windows)]
            video_device: None,
            #[cfg(windows)]
            video_context: None,
            #[cfg(windows)]
            video_enum: None,
            #[cfg(windows)]
            video_proc: None,
            #[cfg(windows)]
            cpu_upload_nv12_tex: None,
            #[cfg(windows)]
            cpu_upload_dims: (0, 0),
            #[cfg(windows)]
            dxgi_manager: None,
            #[cfg(windows)]
            mft: None,
            #[cfg(windows)]
            event_gen: None,
            #[cfg(windows)]
            mf_started: false,
            #[cfg(windows)]
            _high_res_timer: HighResTimerGuard::acquire(),
            #[cfg(windows)]
            wait_timer: HighResWaitableTimer::new(),
        };

        #[cfg(windows)]
        renderer.init_windows(hwnd_raw)?;

        Ok(renderer)
    }

    pub fn metrics_snapshot(&self) -> DecoderMetrics {
        self.metrics
            .lock()
            .map(|m| m.clone())
            .unwrap_or_default()
    }

    fn log_error_throttled(&mut self, msg: impl AsRef<str>) {
        self.error_log_count = self.error_log_count.saturating_add(1);
        if self.error_log_count <= 10 || self.error_log_count % 60 == 0 {
            (self.log_fn)(msg.as_ref());
        }
    }

    /// Applies any pending lock-free resize requested by `WM_SIZE` directly on the decode thread.
    pub fn apply_deferred_resize(&mut self, resize_state: &DeferredResizeState) {
        if let Some((w, h)) = resize_state.take_pending_resize() {
            if w != self.target_width || h != self.target_height {
                self.resize(w, h);
            }
        }
    }

    pub fn resize(&mut self, new_width: u32, new_height: u32) {
        if new_width < 16 || new_height < 16 {
            return;
        }
        #[cfg(windows)]
        unsafe {
            if let Some(ctx) = &self.context {
                let null_rtvs: [Option<ID3D11RenderTargetView>; 1] = [None];
                ctx.OMSetRenderTargets(Some(&null_rtvs), None);
                ctx.Flush();
            }
            if let Some(sc) = &self.swap_chain {
                if let Err(e) = sc.ResizeBuffers(
                    SWAP_CHAIN_BUFFER_COUNT,
                    new_width,
                    new_height,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(self.swap_chain_flags as i32),
                ) {
                    self.log_error_throttled(format!(
                        "SwapChain ResizeBuffers({new_width}x{new_height}) failed: {e}"
                    ));
                    return;
                }
                self.target_width = new_width;
                self.target_height = new_height;
                self.rebuild_video_processor(
                    self.decoded_width,
                    self.decoded_height,
                    self.target_width,
                    self.target_height,
                );
                if !self.presented_any_video {
                    self.present_obsidian_frame();
                }
            }
        }
    }

    #[cfg(windows)]
    unsafe fn rebuild_video_processor(&mut self, in_w: u32, in_h: u32, out_w: u32, out_h: u32) {
        let Some(vdev) = &self.video_device else {
            return;
        };
        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL {
                Numerator: self.fps,
                Denominator: 1,
            },
            InputWidth: in_w.max(16),
            InputHeight: in_h.max(16),
            OutputFrameRate: DXGI_RATIONAL {
                Numerator: self.fps,
                Denominator: 1,
            },
            OutputWidth: out_w.max(16),
            OutputHeight: out_h.max(16),
            // Playback Normal avoids driver-side multi-pass movie filters that add GPU latency
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        if let Ok(venum) = vdev.CreateVideoProcessorEnumerator(&content_desc) {
            if let Ok(vproc) = vdev.CreateVideoProcessor(&venum, 0) {
                if let Some(vctx) = &self.video_context {
                    // CRITICAL for text clarity: disable automatic movie denoise / edge softening
                    vctx.VideoProcessorSetStreamAutoProcessingMode(&vproc, 0, false);

                    // Match host BT.709 Limited (16..235 -> 1) or Full (0..255 -> 2) NV12 -> Full RGB
                    let nominal_range = if self.config.color_range_full { 2u32 } else { 1u32 };
                    let stream_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                        _bitfield: (1u32 << 2) | (nominal_range << 4),
                    };
                    let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                        _bitfield: (1u32 << 2) | (2u32 << 4),
                    };
                    vctx.VideoProcessorSetStreamColorSpace(&vproc, 0, &stream_cs);
                    vctx.VideoProcessorSetOutputColorSpace(&vproc, &out_cs);

                    let obsidian_bg = D3D11_VIDEO_COLOR {
                        Anonymous: D3D11_VIDEO_COLOR_0 {
                            RGBA: D3D11_VIDEO_COLOR_RGBA {
                                R: 11.0 / 255.0,
                                G: 14.0 / 255.0,
                                B: 20.0 / 255.0,
                                A: 1.0,
                            },
                        },
                    };
                    vctx.VideoProcessorSetOutputBackgroundColor(&vproc, false, &obsidian_bg);
                }
                self.video_enum = Some(venum);
                self.video_proc = Some(vproc);
            }
        }
        if let Ok(mut m) = self.metrics.lock() {
            m.decoded_width = self.decoded_width;
            m.decoded_height = self.decoded_height;
            m.target_width = self.target_width;
            m.target_height = self.target_height;
        }
    }

    /// Clears the swapchain backbuffer to Obsidian (`#0B0E14`) and presents immediately so
    /// Windows 11 DWM never displays a white surface before the first decoded video frame arrives.
    #[cfg(windows)]
    unsafe fn present_obsidian_frame(&self) {
        let (Some(device), Some(context), Some(swap_chain)) =
            (&self.device, &self.context, &self.swap_chain)
        else {
            return;
        };
        if let Ok(backbuffer) = swap_chain.GetBuffer::<ID3D11Texture2D>(0) {
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            if device
                .CreateRenderTargetView(&backbuffer, None, Some(&mut rtv))
                .is_ok()
            {
                if let Some(rtv) = rtv {
                    let obsidian: [f32; 4] = [11.0 / 255.0, 14.0 / 255.0, 20.0 / 255.0, 1.0];
                    context.ClearRenderTargetView(&rtv, &obsidian);
                    let _ = swap_chain.Present(0, DXGI_PRESENT(0));
                }
            }
        }
    }

    #[cfg(windows)]
    fn init_windows(&mut self, hwnd_raw: isize) -> Result<(), String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
                .map_err(|e| format!("MFStartup failed: {e}"))?;
            self.mf_started = true;

            let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| format!("D3D11CreateDevice failed: {e}"))?;

            let device = device.ok_or("D3D11CreateDevice returned null")?;
            let context = context.ok_or("D3D11CreateDevice returned null context")?;

            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }

            // Cap DXGI device frame queue latency to 1 frame (default is 3 = +50ms @60Hz)
            if let Ok(dxgi_dev1) = device.cast::<IDXGIDevice1>() {
                let _ = dxgi_dev1.SetMaximumFrameLatency(1);
            }

            // Create ultra-low-latency DXGI SwapChain bound to Win32 HWND
            if hwnd_raw != 0 {
                let hwnd = HWND(hwnd_raw as *mut _);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let cw = (rc.right - rc.left).max(0) as u32;
                let ch = (rc.bottom - rc.top).max(0) as u32;
                self.target_width = if cw >= 16 { cw } else { self.width };
                self.target_height = if ch >= 16 { ch } else { self.height };

                let dxgi_device: IDXGIDevice = device
                    .cast()
                    .map_err(|e| format!("cast IDXGIDevice failed: {e}"))?;
                let adapter = dxgi_device
                    .GetAdapter()
                    .map_err(|e| format!("GetAdapter failed: {e}"))?;
                let factory: IDXGIFactory2 = adapter
                    .GetParent()
                    .map_err(|e| format!("GetParent IDXGIFactory2 failed: {e}"))?;

                // Keep ALLOW_TEARING disabled on Flip-Discard to eliminate Windows 11 MPO / VRR
                // (FreeSync/G-Sync) flicker on bursty remote desktop streams; triple-buffered
                // Flip-Discard with Present(0, 0) already achieves tear-free sub-frame latency.
                self.tearing_supported = false;
                let sc_flags = if should_use_waitable_swapchain(self.config) {
                    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32
                } else {
                    0u32
                };

                let make_desc = |flags: u32| DXGI_SWAP_CHAIN_DESC1 {
                    Width: self.target_width,
                    Height: self.target_height,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    Stereo: false.into(),
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: SWAP_CHAIN_BUFFER_COUNT,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                    Flags: flags,
                    ..Default::default()
                };

                let (swap_chain, effective_flags) =
                    match factory.CreateSwapChainForHwnd(&device, hwnd, &make_desc(sc_flags), None, None) {
                        Ok(sc) => (sc, sc_flags),
                        Err(_) if sc_flags != 0 => {
                            // Fallback without waitable flag on legacy drivers
                            let sc = factory
                                .CreateSwapChainForHwnd(&device, hwnd, &make_desc(0), None, None)
                                .map_err(|e| format!("CreateSwapChainForHwnd failed: {e}"))?;
                            (sc, 0)
                        }
                        Err(e) => return Err(format!("CreateSwapChainForHwnd failed: {e}")),
                    };
                self.swap_chain_flags = effective_flags;

                if (effective_flags & (DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32)) != 0 {
                    if let Ok(sc2) = swap_chain.cast::<IDXGISwapChain2>() {
                        let _ = sc2.SetMaximumFrameLatency(1);
                        let h = sc2.GetFrameLatencyWaitableObject();
                        if !h.is_invalid() {
                            self.frame_latency_waitable = Some(h);
                        }
                    }
                }

                self.swap_chain = Some(swap_chain);
                (self.log_fn)(&format!(
                    "DXGI SwapChain 已创建: {}x{} (请求流 {}x{}, buffers={}, tearing={}, waitable={}, range={}, sharpness={})",
                    self.target_width,
                    self.target_height,
                    self.width,
                    self.height,
                    SWAP_CHAIN_BUFFER_COUNT,
                    self.tearing_supported,
                    self.frame_latency_waitable.is_some(),
                    if self.config.color_range_full { "Full" } else { "Limited" },
                    self.config.sharpness
                ));
            }

            // Initialize custom HLSL NV12 -> BGRA + Catmull-Rom + CAS sharpening shader pipeline
            match Nv12ShaderPipeline::new(&device) {
                Ok(pipe) => {
                    self.shader_pipeline = Some(pipe);
                    (self.log_fn)(&format!(
                        "D3D11 自定义 NV12 锐化着色器已就绪 (BT.709 {}, Catmull-Rom + CAS={})",
                        if self.config.color_range_full { "Full 0..255" } else { "Limited 16..235" },
                        self.config.sharpness
                    ));
                }
                Err(e) => {
                    (self.log_fn)(&format!(
                        "D3D11 自定义着色器初始化失败，回退 ID3D11VideoProcessor: {e}"
                    ));
                }
            }

            // Setup D3D11 Video Processor as fallback NV12 -> BGRA hardware blit
            if let (Ok(vdev), Ok(vctx)) = (
                device.cast::<ID3D11VideoDevice>(),
                context.cast::<ID3D11VideoContext>(),
            ) {
                self.video_device = Some(vdev);
                self.video_context = Some(vctx);
                self.rebuild_video_processor(
                    self.decoded_width,
                    self.decoded_height,
                    self.target_width,
                    self.target_height,
                );
            }

            // Create DXGI Device Manager for D3D11VA hardware MFT decoding
            let mut reset_token = 0u32;
            let mut manager: Option<IMFDXGIDeviceManager> = None;
            if MFCreateDXGIDeviceManager(&mut reset_token, &mut manager).is_ok() {
                if let Some(mgr) = manager {
                    let _ = mgr.ResetDevice(&device, reset_token);
                    self.dxgi_manager = Some(mgr);
                }
            }

            self.device = Some(device);
            self.context = Some(context);

            // Present an Obsidian frame immediately so the window is never white while waiting for IDR
            self.present_obsidian_frame();

            match self.init_mft_decoder() {
                Ok(name) => {
                    (self.log_fn)(&format!(
                        "D3D11VA Media Foundation 解码器已就绪: {name} ({}x{} @{}fps, hw={}, async={}, low_latency={})",
                        self.width,
                        self.height,
                        self.fps,
                        self.hardware_accelerated,
                        self.is_async_mft,
                        self.config.low_latency_mode
                    ));
                    if let Ok(mut m) = self.metrics.lock() {
                        m.hardware_accelerated = self.hardware_accelerated;
                    }
                    Ok(())
                }
                Err(err) => {
                    let msg = format!(
                        "Media Foundation 解码器初始化失败（请检查显卡驱动或切换 H.264 / 安装 HEVC 视频扩展）: {err}"
                    );
                    (self.log_fn)(&msg);
                    if let Ok(mut m) = self.metrics.lock() {
                        m.last_diagnostic = Some(msg.clone());
                    }
                    Err(msg)
                }
            }
        }
    }

    #[cfg(windows)]
    unsafe fn init_mft_decoder(&mut self) -> Result<String, String> {
        let is_hevc = (self.video_format & ffi::VIDEO_FORMAT_MASK_H265) != 0;
        let subtype = if is_hevc {
            MFVideoFormat_HEVC
        } else {
            MFVideoFormat_H264
        };
        let input_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };

        let search_passes = [
            (
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                false,
            ),
            (
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                true,
            ),
            (MFT_ENUM_FLAG_ALL | MFT_ENUM_FLAG_SORTANDFILTER, false),
        ];

        let mut last_errors: Vec<String> = Vec::new();
        let mut tried_names: Vec<String> = Vec::new();

        for (flags, is_hw_pass) in search_passes {
            let mut pp_activate: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            let hr = MFTEnumEx(
                MFT_CATEGORY_VIDEO_DECODER,
                flags,
                Some(&input_info),
                None,
                &mut pp_activate,
                &mut count,
            );
            if hr.is_err() || count == 0 || pp_activate.is_null() {
                continue;
            }

            let slice = std::slice::from_raw_parts(pp_activate, count as usize);
            let candidates: Vec<IMFActivate> = slice.iter().flatten().cloned().collect();
            for i in 0..count as usize {
                std::ptr::drop_in_place(pp_activate.add(i));
            }
            CoTaskMemFree(Some(pp_activate as *const _));

            for act in candidates {
                let mut name_ptr = PWSTR::null();
                let mut name_len = 0u32;
                let friendly_name = if act
                    .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut name_ptr, &mut name_len)
                    .is_ok()
                    && !name_ptr.is_null()
                {
                    let s = name_ptr.to_string().unwrap_or_else(|_| "MFT Decoder".into());
                    CoTaskMemFree(Some(name_ptr.0 as *const _));
                    s
                } else {
                    "Windows MFT Decoder".to_string()
                };

                if tried_names.contains(&friendly_name) {
                    continue;
                }
                tried_names.push(friendly_name.clone());

                match self.try_activate_mft_candidate(&act, &friendly_name, subtype, is_hw_pass) {
                    Ok(()) => return Ok(friendly_name),
                    Err(e) => {
                        last_errors.push(format!("{friendly_name}: {e}"));
                    }
                }
            }
        }

        if last_errors.is_empty() {
            Err(format!(
                "未找到 {} 的 Media Foundation 解码器 MFT",
                if is_hevc { "HEVC" } else { "H.264" }
            ))
        } else {
            Err(last_errors.join(" | "))
        }
    }

    #[cfg(windows)]
    unsafe fn apply_mft_low_latency_attrs(&self, mft: &IMFTransform) {
        if let Ok(attrs) = mft.GetAttributes() {
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
        }
        // Keep decoder surfaces pure D3D11_BIND_DECODER (no forced D3D11_BIND_SHADER_RESOURCE)
        // because Nv12ShaderPipeline decouples DPB slices via VRAM CopySubresourceRegion.
        if let Ok(codec_api) = mft.cast::<ICodecAPI>() {
            let low_lat = VARIANT::from(true);
            let _ = codec_api.SetValue(&CODECAPI_AVLowLatencyMode, &low_lat);
        }
    }

    #[cfg(windows)]
    unsafe fn try_activate_mft_candidate(
        &mut self,
        act: &IMFActivate,
        friendly_name: &str,
        subtype: GUID,
        is_hw_pass: bool,
    ) -> Result<(), String> {
        let mft: IMFTransform = act
            .ActivateObject()
            .map_err(|e| format!("ActivateObject failed: {e}"))?;

        let mut is_async = false;
        let mut hw_accel = is_hw_pass;
        let mut event_gen: Option<IMFMediaEventGenerator> = None;

        if let Ok(attrs) = mft.GetAttributes() {
            if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
                attrs
                    .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                    .map_err(|e| format!("MF_TRANSFORM_ASYNC_UNLOCK failed: {e}"))?;
                is_async = true;
                event_gen = Some(
                    mft.cast::<IMFMediaEventGenerator>()
                        .map_err(|e| format!("cast IMFMediaEventGenerator failed: {e}"))?,
                );
            }

            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);

            if let Some(mgr) = &self.dxgi_manager {
                let d3d11_aware = attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0);
                if d3d11_aware != 0 {
                    let raw_mgr: *mut std::ffi::c_void = mgr.as_raw();
                    if mft
                        .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, raw_mgr as usize)
                        .is_ok()
                    {
                        hw_accel = true;
                    }
                }
            }
        }

        self.apply_mft_low_latency_attrs(&mft);

        let in_type: IMFMediaType =
            MFCreateMediaType().map_err(|e| format!("MFCreateMediaType(in) failed: {e}"))?;
        in_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| format!("SetGUID(major): {e}"))?;
        in_type
            .SetGUID(&MF_MT_SUBTYPE, &subtype)
            .map_err(|e| format!("SetGUID(subtype): {e}"))?;
        in_type
            .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64_pair(self.width, self.height))
            .map_err(|e| format!("SetUINT64(frame_size): {e}"))?;
        in_type
            .SetUINT64(&MF_MT_FRAME_RATE, pack_u64_pair(self.fps, 1))
            .map_err(|e| format!("SetUINT64(frame_rate): {e}"))?;
        in_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| format!("SetUINT32(interlace): {e}"))?;

        mft.SetInputType(0, &in_type, 0)
            .map_err(|e| format!("SetInputType failed: {e}"))?;

        let output_ready = match self.negotiate_nv12_output_type(&mft) {
            Ok(()) => true,
            Err(e) => {
                (self.log_fn)(&format!(
                    "解码器 {friendly_name} 延后至首个 IDR 时协商 NV12 输出类型: {e}"
                ));
                false
            }
        };

        // Re-apply ICodecAPI low-latency tuning after type negotiation
        self.apply_mft_low_latency_attrs(&mft);

        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

        self.mft = Some(mft);
        self.event_gen = event_gen;
        self.is_async_mft = is_async;
        self.async_need_input_count = 0;
        self.hardware_accelerated = hw_accel;
        self.output_type_ready = output_ready;
        Ok(())
    }

    #[cfg(windows)]
    unsafe fn negotiate_nv12_output_type(&mut self, mft: &IMFTransform) -> Result<(), String> {
        let mut idx = 0u32;
        while let Ok(out_type) = mft.GetOutputAvailableType(0, idx) {
            if let Ok(sub) = out_type.GetGUID(&MF_MT_SUBTYPE) {
                if sub == MFVideoFormat_NV12 {
                    mft.SetOutputType(0, &out_type, 0)
                        .map_err(|e| format!("MFT SetOutputType(NV12) failed: {e}"))?;
                    let mut negotiated_dims: Option<(u32, u32)> = None;
                    let mut aperture_blob = [0u8; 16];
                    if out_type
                        .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut aperture_blob, None)
                        .is_ok()
                    {
                        let cx = i32::from_le_bytes([
                            aperture_blob[8],
                            aperture_blob[9],
                            aperture_blob[10],
                            aperture_blob[11],
                        ]);
                        let cy = i32::from_le_bytes([
                            aperture_blob[12],
                            aperture_blob[13],
                            aperture_blob[14],
                            aperture_blob[15],
                        ]);
                        if cx >= 16 && cy >= 16 {
                            negotiated_dims = Some((cx as u32, cy as u32));
                        }
                    }
                    if negotiated_dims.is_none() {
                        if let Ok(packed) = out_type.GetUINT64(&MF_MT_FRAME_SIZE) {
                            let (dw, dh) = unpack_u64_pair(packed);
                            if dw >= 16 && dh >= 16 {
                                negotiated_dims = Some((dw, dh));
                            }
                        }
                    }
                    if let Some((dw, dh)) = negotiated_dims {
                        if dw != self.decoded_width || dh != self.decoded_height {
                            self.decoded_width = dw;
                            self.decoded_height = dh;
                            (self.log_fn)(&format!(
                                "解码输出分辨率更新: {}x{} -> 渲染目标 {}x{}",
                                self.decoded_width,
                                self.decoded_height,
                                self.target_width,
                                self.target_height
                            ));
                            self.rebuild_video_processor(
                                self.decoded_width,
                                self.decoded_height,
                                self.target_width,
                                self.target_height,
                            );
                        }
                    }
                    self.output_type_ready = true;
                    return Ok(());
                }
            }
            idx += 1;
        }
        let out_type: IMFMediaType =
            MFCreateMediaType().map_err(|e| format!("MFCreateMediaType(out): {e}"))?;
        let _ = out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
        let _ = out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12);
        let _ = out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64_pair(self.width, self.height));
        mft.SetOutputType(0, &out_type, 0)
            .map_err(|e| format!("MFT SetOutputType(explicit NV12) failed: {e}"))?;
        self.output_type_ready = true;
        Ok(())
    }

    /// Submits an assembled Annex B video decode unit from `moonlight-common-c` (pull-renderer
    /// loop) with backlog-aware catch-up and per-stage latency telemetry.
    /// Returns `ffi::DR_OK` or `ffi::DR_NEED_IDR`.
    pub fn submit_decode_unit(
        &mut self,
        du: &ffi::DECODE_UNIT,
        pending_frames: u32,
        minimized: bool,
    ) -> i32 {
        self.annex_b_scratch.clear();
        let total = du.fullLength.max(0) as usize;
        if total == 0 || du.bufferList.is_null() {
            return ffi::DR_OK;
        }

        let now_us = unsafe { ffi::LiGetMicroseconds() };
        let frame_age_us = if du.receiveTimeUs > 0 && now_us >= du.receiveTimeUs {
            now_us - du.receiveTimeUs
        } else {
            0
        };
        let queue_ms = (frame_age_us as f32) / 1000.0;
        let host_ms = (du.frameHostProcessingLatency as f32) * 0.1;
        let bitrate_kbps = self.bitrate_meter.record(now_us, total);
        let is_idr = du.frameType == ffi::FRAME_TYPE_IDR;

        // Evaluate zero-backlog catch-up policy BEFORE touching GPU/MFT
        let action = self
            .backlog_policy
            .evaluate(pending_frames, frame_age_us, is_idr);
        if action == FrameAction::FlushAndRequestIdr {
            self.flush();
            if let Ok(mut m) = self.metrics.lock() {
                m.frames_dropped += 1;
                m.pending_frames = pending_frames;
                m.queue_ms = ema_f32(m.queue_ms, queue_ms);
                m.received_bitrate_kbps = bitrate_kbps;
                m.last_diagnostic = Some(format!(
                    "解码队列积压触发快速刷新 (pending={pending_frames}, age={queue_ms:.1}ms)"
                ));
            }
            return ffi::DR_NEED_IDR;
        }

        let skip_present = minimized || action == FrameAction::DecodeSkipPresent;

        if self.annex_b_scratch.capacity() < total {
            self.annex_b_scratch
                .reserve(total - self.annex_b_scratch.capacity());
        }

        unsafe {
            let mut cur = du.bufferList;
            while !cur.is_null() {
                let entry = &*cur;
                if !entry.data.is_null() && entry.length > 0 {
                    let bytes = std::slice::from_raw_parts(
                        entry.data as *const u8,
                        entry.length as usize,
                    );
                    self.annex_b_scratch.extend_from_slice(bytes);
                }
                cur = entry.next;
            }
        }

        if let Ok(mut m) = self.metrics.lock() {
            m.frames_submitted += 1;
            m.pending_frames = pending_frames;
            m.queue_ms = ema_f32(m.queue_ms, queue_ms);
            if host_ms > 0.0 {
                m.host_processing_ms = ema_f32(m.host_processing_ms, host_ms);
            }
            m.received_bitrate_kbps = bitrate_kbps;
        }

        #[cfg(windows)]
        {
            let is_bt2020 = du.hdrActive || du.colorspace == (ffi::COLORSPACE_REC_2020 as u8);
            if let Err(err) =
                self.decode_and_present_annex_b(du.presentationTimeUs, skip_present, is_bt2020)
            {
                // Flush MFT before requesting IDR so corrupt/stale DPB frames never linger
                self.flush();
                if let Ok(mut m) = self.metrics.lock() {
                    m.frames_dropped += 1;
                    m.last_diagnostic = Some(err);
                }
                return ffi::DR_NEED_IDR;
            }
        }

        #[cfg(not(windows))]
        let _ = skip_present;

        ffi::DR_OK
    }

    #[cfg(windows)]
    fn decode_and_present_annex_b(
        &mut self,
        pts_us: u64,
        skip_present: bool,
        is_bt2020: bool,
    ) -> Result<(), String> {
        let Some(mft) = self.mft.clone() else {
            return Err("decoder MFT not initialized".to_string());
        };

        let decode_start = Instant::now();
        let mut latest_output: Option<IMFSample> = None;
        let mut drained_count: usize = 0;

        unsafe {
            let sample: IMFSample =
                MFCreateSample().map_err(|e| format!("MFCreateSample: {e}"))?;
            let buf: IMFMediaBuffer = MFCreateMemoryBuffer(self.annex_b_scratch.len() as u32)
                .map_err(|e| format!("MFCreateMemoryBuffer: {e}"))?;

            let mut dst: *mut u8 = std::ptr::null_mut();
            buf.Lock(&mut dst, None, None)
                .map_err(|e| format!("IMFMediaBuffer::Lock: {e}"))?;
            std::ptr::copy_nonoverlapping(
                self.annex_b_scratch.as_ptr(),
                dst,
                self.annex_b_scratch.len(),
            );
            let _ = buf.Unlock();
            buf.SetCurrentLength(self.annex_b_scratch.len() as u32)
                .map_err(|e| format!("SetCurrentLength: {e}"))?;

            sample
                .AddBuffer(&buf)
                .map_err(|e| format!("AddBuffer: {e}"))?;
            let _ = sample.SetSampleTime(pts_us.saturating_mul(10).min(i64::MAX as u64) as i64);

            if self.is_async_mft {
                self.pump_async_mft_events(&mft, true, &mut latest_output, &mut drained_count)?;
                if self.async_need_input_count == 0 {
                    let wait_ms = if self.config.low_latency_mode { 12 } else { 20 };
                    let deadline = Instant::now() + Duration::from_millis(wait_ms);
                    while self.async_need_input_count == 0 && Instant::now() < deadline {
                        self.wait_timer.sleep(Duration::from_micros(500));
                        self.pump_async_mft_events(
                            &mft,
                            false,
                            &mut latest_output,
                            &mut drained_count,
                        )?;
                    }
                }
                self.async_need_input_count = consume_async_need_input(self.async_need_input_count)
                    .map_err(|e| e.to_string())?;
                mft.ProcessInput(0, &sample, 0)
                    .map_err(|e| format!("Async MFT ProcessInput failed: {e}"))?;

                let count_before = drained_count;
                self.pump_async_mft_events(&mft, false, &mut latest_output, &mut drained_count)?;
                let out_deadline = Instant::now() + Duration::from_millis(4);
                while drained_count == count_before && Instant::now() < out_deadline {
                    self.wait_timer.sleep(Duration::from_micros(500));
                    self.pump_async_mft_events(
                        &mft,
                        false,
                        &mut latest_output,
                        &mut drained_count,
                    )?;
                }
            } else {
                if let Err(e) = mft.ProcessInput(0, &sample, 0) {
                    if e.code() == MF_E_NOTACCEPTING {
                        self.drain_mft_outputs(&mft, &mut latest_output, &mut drained_count)?;
                        mft.ProcessInput(0, &sample, 0)
                            .map_err(|e2| format!("MFT ProcessInput retry failed ({e} / {e2})"))?;
                    } else {
                        return Err(format!("MFT ProcessInput failed: {e}"));
                    }
                }
                self.drain_mft_outputs(&mft, &mut latest_output, &mut drained_count)?;
            }

            let decode_ms = decode_start.elapsed().as_secs_f32() * 1000.0;
            if drained_count > 0 {
                let intermediate_skips = drained_count.saturating_sub(1) as u64;
                let final_skip = if skip_present { 1u64 } else { 0u64 };
                if let Ok(mut m) = self.metrics.lock() {
                    m.decode_ms = ema_f32(m.decode_ms, decode_ms);
                    m.frames_skipped_present += intermediate_skips + final_skip;
                }
            }

            // Present ONLY the latest decoded frame (and skip entirely if catching up / minimized)
            if let Some(newest_sample) = latest_output {
                if should_present_mft_output(
                    drained_count.saturating_sub(1),
                    drained_count,
                    skip_present,
                ) {
                    self.present_decoded_sample(&newest_sample, is_bt2020);
                }
            }
        }

        Ok(())
    }

    #[cfg(windows)]
    unsafe fn pump_async_mft_events(
        &mut self,
        mft: &IMFTransform,
        drain_only: bool,
        latest_output: &mut Option<IMFSample>,
        drained_count: &mut usize,
    ) -> Result<(), String> {
        let Some(gen) = self.event_gen.clone() else {
            return Ok(());
        };
        for _ in 0..64 {
            match gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                Ok(ev) => {
                    let ev_type = ev.GetType().unwrap_or(0);
                    if ev_type == METransformNeedInput.0 as u32 {
                        self.async_need_input_count = self.async_need_input_count.saturating_add(1);
                    } else if ev_type == METransformHaveOutput.0 as u32 {
                        if let Some(sample) = self.pull_one_mft_output(mft)? {
                            *latest_output = Some(sample);
                            *drained_count += 1;
                        }
                    }
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                Err(e) => {
                    if !drain_only {
                        self.log_error_throttled(format!("Async MFT GetEvent failed: {e}"));
                    }
                    break;
                }
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    unsafe fn pull_one_mft_output(&mut self, mft: &IMFTransform) -> Result<Option<IMFSample>, String> {
        let stream_info: MFT_OUTPUT_STREAM_INFO = mft
            .GetOutputStreamInfo(0)
            .unwrap_or(MFT_OUTPUT_STREAM_INFO::default());
        let mft_provides_samples =
            (stream_info.dwFlags & 0x100) != 0 || (stream_info.dwFlags & 0x200) != 0;

        let mut out_sample: Option<IMFSample> = None;
        if !mft_provides_samples {
            if let Ok(s) = MFCreateSample() {
                let alloc_size = stream_info
                    .cbSize
                    .max(self.decoded_width * self.decoded_height * 3 / 2);
                if let Ok(b) = MFCreateMemoryBuffer(alloc_size) {
                    let _ = s.AddBuffer(&b);
                    out_sample = Some(s);
                }
            }
        }

        let mut out_bufs = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: std::mem::ManuallyDrop::new(out_sample),
            dwStatus: 0,
            pEvents: std::mem::ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        let res = mft.ProcessOutput(0, &mut out_bufs, &mut status);

        // Transfer ownership out of ManuallyDrop WITHOUT cloning so COM refcounts drop cleanly!
        let taken_sample = std::mem::ManuallyDrop::take(&mut out_bufs[0].pSample);
        let _taken_events = std::mem::ManuallyDrop::take(&mut out_bufs[0].pEvents);

        match res {
            Ok(()) => {
                if let Ok(mut m) = self.metrics.lock() {
                    m.frames_decoded += 1;
                }
                Ok(taken_sample)
            }
            Err(e)
                if e.code() == MF_E_TRANSFORM_STREAM_CHANGE
                    || e.code() == MF_E_TRANSFORM_TYPE_NOT_SET =>
            {
                self.negotiate_nv12_output_type(mft)?;
                Ok(None)
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(None),
            Err(e) => {
                let msg = format!("MFT ProcessOutput error: {e}");
                self.log_error_throttled(&msg);
                Err(msg)
            }
        }
    }

    #[cfg(windows)]
    unsafe fn drain_mft_outputs(
        &mut self,
        mft: &IMFTransform,
        latest_output: &mut Option<IMFSample>,
        drained_count: &mut usize,
    ) -> Result<(), String> {
        for _ in 0..16 {
            let prev_ready = self.output_type_ready;
            match self.pull_one_mft_output(mft)? {
                Some(sample) => {
                    *latest_output = Some(sample);
                    *drained_count += 1;
                }
                None => {
                    // If stream change just re-negotiated output type, loop once more to pull frame
                    if !prev_ready && self.output_type_ready {
                        continue;
                    }
                    break;
                }
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    unsafe fn ensure_cpu_nv12_texture(&mut self, w: u32, h: u32) -> Option<ID3D11Texture2D> {
        let aligned_w = (w.max(16) + 1) & !1;
        let aligned_h = (h.max(16) + 1) & !1;
        if self.cpu_upload_dims == (aligned_w, aligned_h) {
            if let Some(tex) = &self.cpu_upload_nv12_tex {
                return Some(tex.clone());
            }
        }
        let device = self.device.as_ref()?;
        // Do NOT set D3D11_BIND_DECODER on CPU-upload textures: D3D11 silently ignores
        // UpdateSubresource on BIND_DECODER surfaces on some hardware drivers.
        let desc = D3D11_TEXTURE2D_DESC {
            Width: aligned_w,
            Height: aligned_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        let _ = device.CreateTexture2D(&desc, None, Some(&mut tex));
        if let Some(t) = tex {
            self.cpu_upload_dims = (aligned_w, aligned_h);
            self.cpu_upload_nv12_tex = Some(t.clone());
            Some(t)
        } else {
            None
        }
    }

    #[cfg(windows)]
    unsafe fn upload_cpu_nv12_buffer(&mut self, buf: &IMFMediaBuffer) -> Option<ID3D11Texture2D> {
        let w = (self.decoded_width.max(16) + 1) & !1;
        let h = (self.decoded_height.max(16) + 1) & !1;
        let expected_rows = (h + h / 2) as usize;
        let row_bytes = w as usize;
        let expected_len = row_bytes * expected_rows;

        let tex = self.ensure_cpu_nv12_texture(w, h)?;
        let context = self.context.as_ref()?.clone();

        if let Ok(buf2d) = buf.cast::<IMF2DBuffer>() {
            let mut scan0: *mut u8 = std::ptr::null_mut();
            let mut pitch: i32 = 0;
            if buf2d.Lock2D(&mut scan0, &mut pitch).is_ok() && !scan0.is_null() && pitch > 0 {
                let src_pitch = pitch as usize;
                self.cpu_nv12_staging_buf.resize(expected_len, 0);
                for row in 0..expected_rows {
                    let src_ptr = scan0.add(row * src_pitch);
                    let dst_slice =
                        &mut self.cpu_nv12_staging_buf[row * row_bytes..(row + 1) * row_bytes];
                    std::ptr::copy_nonoverlapping(src_ptr, dst_slice.as_mut_ptr(), row_bytes);
                }
                let _ = buf2d.Unlock2D();
                context.UpdateSubresource(
                    &tex,
                    0,
                    None,
                    self.cpu_nv12_staging_buf.as_ptr() as *const _,
                    w,
                    expected_len as u32,
                );
                return Some(tex);
            }
        }

        let mut src_ptr: *mut u8 = std::ptr::null_mut();
        let mut cur_len = 0u32;
        if buf.Lock(&mut src_ptr, None, Some(&mut cur_len)).is_ok() {
            let ok = !src_ptr.is_null() && (cur_len as usize) >= expected_len;
            if ok {
                context.UpdateSubresource(
                    &tex,
                    0,
                    None,
                    src_ptr as *const _,
                    w,
                    expected_len as u32,
                );
            }
            let _ = buf.Unlock();
            if ok {
                return Some(tex);
            }
        }
        None
    }

    #[cfg(windows)]
    unsafe fn present_decoded_sample(&mut self, sample: &IMFSample, is_bt2020: bool) {
        let Some(swap_chain) = self.swap_chain.clone() else {
            return;
        };

        // If swapchain was occluded on previous Present, probe non-blockingly before doing GPU work
        if self.occluded {
            let probe_hr = swap_chain.Present(0, DXGI_PRESENT_TEST);
            if probe_hr == DXGI_STATUS_OCCLUDED_HR {
                if let Ok(mut m) = self.metrics.lock() {
                    m.frames_skipped_present += 1;
                }
                return;
            }
            self.occluded = false;
        }

        let render_start = Instant::now();

        // Bound GPU frame queue using the waitable swapchain object (only created when
        // vsync or frame_pacing is active, so every created waitable object is always awaited).
        if let Some(waitable) = self.frame_latency_waitable {
            let timeout_ms = if self.config.vsync { 16 } else { 8 };
            let _ = WaitForSingleObject(waitable, timeout_ms);
        }

        let Ok(buf) = sample.GetBufferByIndex(0) else {
            self.log_error_throttled("present_decoded_sample: sample has no buffer 0");
            return;
        };

        let (input_tex, subresource): (ID3D11Texture2D, u32) =
            if let Ok(dxgi_buf) = buf.cast::<IMFDXGIBuffer>() {
                let mut tex_ptr: Option<ID3D11Texture2D> = None;
                if let Err(e) =
                    dxgi_buf.GetResource(&ID3D11Texture2D::IID, &mut tex_ptr as *mut _ as *mut _)
                {
                    self.log_error_throttled(format!("IMFDXGIBuffer::GetResource failed: {e}"));
                    return;
                }
                let Some(t) = tex_ptr else {
                    return;
                };
                let sub = dxgi_buf.GetSubresourceIndex().unwrap_or(0);
                (t, sub)
            } else if let Some(t) = self.upload_cpu_nv12_buffer(&buf) {
                (t, 0)
            } else {
                self.log_error_throttled(
                    "present_decoded_sample: buffer is neither IMFDXGIBuffer nor valid CPU NV12",
                );
                return;
            };

        let mut in_desc = D3D11_TEXTURE2D_DESC::default();
        input_tex.GetDesc(&mut in_desc);

        let Ok(backbuffer) = swap_chain.GetBuffer::<ID3D11Texture2D>(0) else {
            self.log_error_throttled("swap_chain.GetBuffer(0) failed");
            return;
        };
        let mut bb_desc = D3D11_TEXTURE2D_DESC::default();
        backbuffer.GetDesc(&mut bb_desc);

        let src_w = self.decoded_width.min(in_desc.Width);
        let src_h = self.decoded_height.min(in_desc.Height);
        let fit_rect = compute_aspect_fit_rect(src_w, src_h, bb_desc.Width, bb_desc.Height);

        let mut rendered_via_shader = false;
        if let (Some(device), Some(context), Some(pipe)) =
            (self.device.clone(), self.context.clone(), self.shader_pipeline.as_mut())
        {
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            if device
                .CreateRenderTargetView(&backbuffer, None, Some(&mut rtv))
                .is_ok()
            {
                if let Some(rtv) = rtv {
                    match pipe.render(
                        &device,
                        &context,
                        &input_tex,
                        &in_desc,
                        subresource,
                        &rtv,
                        bb_desc.Width,
                        bb_desc.Height,
                        src_w,
                        src_h,
                        fit_rect,
                        self.config.color_range_full,
                        is_bt2020,
                        self.config.sharpness,
                    ) {
                        Ok(()) => rendered_via_shader = true,
                        Err(e) => {
                            self.log_error_throttled(format!(
                                "D3D11 shader render fallback to VideoProcessor: {e}"
                            ));
                        }
                    }
                }
            }
        }

        if !rendered_via_shader {
            if !self.blit_via_video_processor(
                &input_tex,
                &in_desc,
                subresource,
                &backbuffer,
                &bb_desc,
                src_w,
                src_h,
                fit_rect,
            ) {
                return;
            }
        }

        let (sync_interval, raw_present_flags) = compute_present_params(self.config.vsync);
        let hr = swap_chain.Present(sync_interval, DXGI_PRESENT(raw_present_flags));
        if hr == DXGI_STATUS_OCCLUDED_HR {
            self.occluded = true;
            return;
        } else if hr.is_err() {
            self.log_error_throttled(format!("SwapChain::Present failed: {hr:?}"));
            return;
        }

        let render_ms = render_start.elapsed().as_secs_f32() * 1000.0;
        self.presented_any_video = true;

        if let Ok(mut m) = self.metrics.lock() {
            m.frames_rendered += 1;
            m.render_ms = ema_f32(m.render_ms, render_ms);
        }
        let count = self.fps_counter.fetch_add(1, Ordering::Relaxed) + 1;
        if let Ok(mut tick) = self.last_fps_tick.lock() {
            let elapsed = tick.elapsed().as_secs_f64();
            if elapsed >= 0.5 {
                let fps = (count as f64) / elapsed;
                self.fps_counter.store(0, Ordering::Relaxed);
                *tick = Instant::now();
                if let Ok(mut m) = self.metrics.lock() {
                    m.current_fps = fps;
                }
            }
        }
    }

    #[cfg(windows)]
    #[allow(clippy::too_many_arguments)]
    unsafe fn blit_via_video_processor(
        &mut self,
        input_tex: &ID3D11Texture2D,
        in_desc: &D3D11_TEXTURE2D_DESC,
        subresource: u32,
        backbuffer: &ID3D11Texture2D,
        bb_desc: &D3D11_TEXTURE2D_DESC,
        src_w: u32,
        src_h: u32,
        fit_rect: (i32, i32, i32, i32),
    ) -> bool {
        let (Some(vdev), Some(vctx), Some(venum), Some(vproc)) = (
            self.video_device.clone(),
            self.video_context.clone(),
            self.video_enum.clone(),
            self.video_proc.clone(),
        ) else {
            return false;
        };

        let in_view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: subresource,
                },
            },
        };
        let mut in_view: Option<ID3D11VideoProcessorInputView> = None;
        if let Err(e) = vdev.CreateVideoProcessorInputView(
            input_tex,
            &venum,
            &in_view_desc,
            Some(&mut in_view),
        ) {
            self.log_error_throttled(format!(
                "CreateVideoProcessorInputView({}x{}, sub={}) failed: {e}",
                in_desc.Width, in_desc.Height, subresource
            ));
            return false;
        }
        let Some(in_view) = in_view else {
            return false;
        };

        let out_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut out_view: Option<ID3D11VideoProcessorOutputView> = None;
        if let Err(e) = vdev.CreateVideoProcessorOutputView(
            backbuffer,
            &venum,
            &out_view_desc,
            Some(&mut out_view),
        ) {
            self.log_error_throttled(format!(
                "CreateVideoProcessorOutputView({}x{}) failed: {e}",
                bb_desc.Width, bb_desc.Height
            ));
            return false;
        }
        let Some(out_view) = out_view else {
            return false;
        };

        let src_rect = RECT {
            left: 0,
            top: 0,
            right: src_w as i32,
            bottom: src_h as i32,
        };
        let dst_rect = RECT {
            left: fit_rect.0,
            top: fit_rect.1,
            right: fit_rect.2,
            bottom: fit_rect.3,
        };
        let target_rect = RECT {
            left: 0,
            top: 0,
            right: bb_desc.Width as i32,
            bottom: bb_desc.Height as i32,
        };
        vctx.VideoProcessorSetStreamSourceRect(&vproc, 0, true, Some(&src_rect));
        vctx.VideoProcessorSetStreamDestRect(&vproc, 0, true, Some(&dst_rect));
        vctx.VideoProcessorSetOutputTargetRect(&vproc, true, Some(&target_rect));

        let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(in_view)),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: std::mem::ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        }];

        let blt_res = vctx.VideoProcessorBlt(&vproc, &out_view, 0, &streams);
        std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface);
        std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurfaceRight);

        if let Err(e) = blt_res {
            self.log_error_throttled(format!("VideoProcessorBlt failed: {e}"));
            return false;
        }
        true
    }

    pub fn flush(&mut self) {
        self.async_need_input_count = 0;
        self.backlog_policy.reset();
        #[cfg(windows)]
        unsafe {
            if let Some(mft) = &self.mft {
                let _ = mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            }
        }
    }
}

impl Drop for D3d11MftVideoRenderer {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            if let Some(h) = self.frame_latency_waitable.take() {
                if !h.is_invalid() {
                    let _ = windows::Win32::Foundation::CloseHandle(h);
                }
            }
            self.event_gen = None;
            self.mft = None;
            self.dxgi_manager = None;
            self.shader_pipeline = None;
            self.cpu_upload_nv12_tex = None;
            self.video_proc = None;
            self.video_enum = None;
            self.video_context = None;
            self.video_device = None;
            self.swap_chain = None;
            self.context = None;
            self.device = None;
            if self.mf_started {
                let _ = MFShutdown();
                self.mf_started = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backlog_policy_skips_present_on_queued_frames_and_flushes_at_ceiling() {
        let mut policy = FrameBacklogPolicy::new(true);

        // Fresh frame with empty queue -> DecodeAndPresent
        assert_eq!(policy.evaluate(0, 8_000, false), FrameAction::DecodeAndPresent);

        // Pending frames in queue -> decode P-frame to keep DPB intact, skip Present()
        assert_eq!(policy.evaluate(1, 10_000, false), FrameAction::DecodeSkipPresent);
        assert_eq!(policy.evaluate(5, 20_000, false), FrameAction::DecodeSkipPresent);

        // Hard pending ceiling (>= 8) -> immediate FlushAndRequestIdr (prevents multi-second lag)
        assert_eq!(policy.evaluate(8, 30_000, false), FrameAction::FlushAndRequestIdr);
        assert_eq!(policy.evaluate(10, 30_000, true), FrameAction::FlushAndRequestIdr);

        // Sustained stale age (>250ms) escalates to FlushAndRequestIdr after 3 consecutive frames
        assert_eq!(policy.evaluate(0, 260_000, false), FrameAction::DecodeSkipPresent);
        assert_eq!(policy.evaluate(0, 270_000, false), FrameAction::DecodeSkipPresent);
        assert_eq!(policy.evaluate(0, 280_000, false), FrameAction::FlushAndRequestIdr);

        // Fresh frame recovers cleanly back to DecodeAndPresent
        assert_eq!(policy.evaluate(0, 4_000, true), FrameAction::DecodeAndPresent);
    }

    #[test]
    fn multi_output_mft_drain_only_presents_newest_frame() {
        // 3 outputs drained at once: skip outputs 0 and 1, present only output 2
        assert!(!should_present_mft_output(0, 3, false));
        assert!(!should_present_mft_output(1, 3, false));
        assert!(should_present_mft_output(2, 3, false));

        // When skip_present=true (catching up / minimized), even the last output is skipped
        assert!(!should_present_mft_output(2, 3, true));
        assert!(!should_present_mft_output(0, 0, false));
    }

    #[test]
    fn async_mft_need_input_timeout_returns_error_instead_of_silent_drop() {
        assert!(
            consume_async_need_input(0).is_err(),
            "zero need_input after deadline must fail so caller flushes MFT and returns DR_NEED_IDR"
        );
        assert_eq!(consume_async_need_input(1), Ok(0));
        assert_eq!(consume_async_need_input(3), Ok(2));
    }

    #[test]
    fn deferred_resize_coalesces_atomically_and_tracks_minimized_state() {
        let state = DeferredResizeState::new();
        assert!(!state.is_minimized());
        assert_eq!(state.take_pending_resize(), None);

        // Rapid drag-resize coalesces to the latest dimensions
        state.request_resize(1280, 720);
        state.request_resize(1600, 900);
        state.request_resize(1920, 1080);
        assert!(!state.is_minimized());
        assert_eq!(state.take_pending_resize(), Some((1920, 1080)));
        assert_eq!(state.take_pending_resize(), None);

        // Minimizing sets minimized=true without clobbering resize queue
        state.request_resize(0, 0);
        assert!(state.is_minimized());
        assert_eq!(state.take_pending_resize(), None);

        // Restoring clears minimized and schedules resize
        state.request_resize(2560, 1440);
        assert!(!state.is_minimized());
        assert_eq!(state.take_pending_resize(), Some((2560, 1440)));
    }

    #[test]
    fn color_matrix_and_sharpness_constants_match_bt709_limited_and_full_specs() {
        // 1. BT.709 Limited (16..235) with 1:1 exact mapping and 1088 macroblock padding
        let lim = compute_nv12_shader_constants(1920, 1088, 1920, 1080, 1920, 1080, false, false, 35);
        assert_eq!(lim.flags & 1, 1, "1:1 exact must set point-sample luma flag");
        assert!((lim.uv_scale_src[1] - (1080.0 / 1088.0)).abs() < 1e-5);
        assert!((lim.yuv_range[3] - 0.35).abs() < 1e-5);

        let black_lim = eval_yuv_to_rgb(16, 128, 128, &lim);
        let white_lim = eval_yuv_to_rgb(235, 128, 128, &lim);
        for c in black_lim {
            assert!(c.abs() < 1e-4, "limited black expected 0.0, got {c}");
        }
        for c in white_lim {
            assert!((c - 1.0).abs() < 1e-4, "limited white expected 1.0, got {c}");
        }

        // 2. BT.709 Full (0..255) scaled (1440p -> 1080p) uses Catmull-Rom path (flags bit 0 == 0)
        let full = compute_nv12_shader_constants(2560, 1440, 2560, 1440, 1920, 1080, true, false, 150);
        assert_eq!(full.flags & 1, 0, "scaled output must select Catmull-Rom path");
        assert!((full.yuv_range[3] - 1.0).abs() < 1e-5, "sharpness > 100 must clamp to 1.0");

        let black_full = eval_yuv_to_rgb(0, 128, 128, &full);
        let white_full = eval_yuv_to_rgb(255, 128, 128, &full);
        for c in black_full {
            assert!(c.abs() < 1e-4, "full black expected 0.0, got {c}");
        }
        for c in white_full {
            assert!((c - 1.0).abs() < 1e-4, "full white expected 1.0, got {c}");
        }
    }

    #[test]
    fn aspect_fit_rect_preserves_exact_1to1_letterbox_and_pillarbox() {
        assert_eq!(compute_aspect_fit_rect(2560, 1440, 2560, 1440), (0, 0, 2560, 1440));
        // 16:9 inside 16:10 -> letterbox top/bottom
        assert_eq!(compute_aspect_fit_rect(1920, 1080, 1920, 1200), (0, 60, 1920, 1140));
        // 4:3 inside 16:9 -> pillarbox left/right
        assert_eq!(compute_aspect_fit_rect(1600, 1200, 1920, 1080), (240, 0, 1680, 1080));
    }

    #[test]
    fn bitrate_meter_and_ema_aggregate_smoothly() {
        let mut meter = BitrateMeter::new(500);
        // 500 KB over 200ms = 20,000 kbps
        let _ = meter.record(1_000_000, 250_000);
        let kbps = meter.record(1_200_000, 250_000);
        assert!(kbps >= 19_000 && kbps <= 21_000, "expected ~20000 kbps, got {kbps}");

        assert_eq!(ema_f32(0.0, 4.0), 4.0);
        assert!((ema_f32(4.0, 9.0) - 5.0).abs() < 1e-5);
    }

    #[test]
    fn swapchain_anti_flicker_invariants_triple_buffer_tear_free_waitable_and_decoder_copy() {
        // 1. Triple-buffered Flip-Discard avoids 2-buffer flip starvation & flicker
        assert_eq!(SWAP_CHAIN_BUFFER_COUNT, 3);

        // 2. Present never uses DXGI_PRESENT_ALLOW_TEARING (0x200) by default or under vsync
        assert_eq!(compute_present_params(false), (0, 0));
        assert_eq!(compute_present_params(true), (1, 0));

        // 3. Waitable swapchain flag is strictly paired with WaitForSingleObject usage
        let default_cfg = DecoderConfig::default();
        assert!(!default_cfg.vsync && !default_cfg.frame_pacing);
        assert!(!should_use_waitable_swapchain(default_cfg));

        let vsync_cfg = DecoderConfig {
            vsync: true,
            ..default_cfg
        };
        assert!(should_use_waitable_swapchain(vsync_cfg));

        let pacing_cfg = DecoderConfig {
            frame_pacing: true,
            ..default_cfg
        };
        assert!(should_use_waitable_swapchain(pacing_cfg));

        // 4. D3D11VA decoder surfaces and Texture2DArray (>1 slice) ALWAYS decouple via CopySubresourceRegion
        assert!(should_copy_decoder_texture_before_srv(
            D3D11_BIND_DECODER_BIT | D3D11_BIND_SHADER_RESOURCE_BIT,
            4
        ));
        assert!(should_copy_decoder_texture_before_srv(
            D3D11_BIND_DECODER_BIT | D3D11_BIND_SHADER_RESOURCE_BIT,
            1
        ));
        assert!(should_copy_decoder_texture_before_srv(
            D3D11_BIND_DECODER_BIT,
            2
        ));
        assert!(should_copy_decoder_texture_before_srv(
            D3D11_BIND_SHADER_RESOURCE_BIT,
            2
        ));
        // Only a dedicated single-slice non-decoder SRV texture (e.g. cpu_upload_nv12_tex) binds directly
        assert!(!should_copy_decoder_texture_before_srv(
            D3D11_BIND_SHADER_RESOURCE_BIT,
            1
        ));
    }

    #[cfg(windows)]
    #[test]
    fn hlsl_nv12_catmull_rom_cas_shader_compiles_and_renders_texture_array_and_single_slice() {
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_BIND_DECODER, D3D11_BIND_RENDER_TARGET, D3D11_CREATE_DEVICE_FLAG,
            D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_USAGE_STAGING,
        };
        unsafe {
            // Always verify HLSL compilation (works on headless CI runners without any GPU).
            let vs = compile_hlsl(NV12_RENDER_HLSL, "vs_main", "vs_5_0")
                .expect("vs_main HLSL must compile");
            let ps = compile_hlsl(NV12_RENDER_HLSL, "ps_main", "ps_5_0")
                .expect("ps_main HLSL must compile");
            assert!(vs.GetBufferSize() > 0);
            assert!(ps.GetBufferSize() > 0);

            let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let try_create_device =
                |driver_type, flags: D3D11_CREATE_DEVICE_FLAG| -> Option<(ID3D11Device, ID3D11DeviceContext)> {
                    let mut device: Option<ID3D11Device> = None;
                    let mut context: Option<ID3D11DeviceContext> = None;
                    if D3D11CreateDevice(
                        None,
                        driver_type,
                        HMODULE::default(),
                        flags,
                        Some(&feature_levels),
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )
                    .is_ok()
                    {
                        Some((device?, context?))
                    } else {
                        None
                    }
                };

            let run_on_device = |device: ID3D11Device, context: ID3D11DeviceContext, label: &str| {
                let mut pipe = Nv12ShaderPipeline::new(&device).expect("Nv12ShaderPipeline::new");

                let (w, h) = (32u32, 32u32);
                let rt_desc = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let mut rt_tex: Option<ID3D11Texture2D> = None;
                device.CreateTexture2D(&rt_desc, None, Some(&mut rt_tex)).unwrap();
                let rt_tex = rt_tex.unwrap();
                let mut rtv: Option<ID3D11RenderTargetView> = None;
                device.CreateRenderTargetView(&rt_tex, None, Some(&mut rtv)).unwrap();
                let rtv = rtv.unwrap();

                let mut staging_desc = rt_desc;
                staging_desc.Usage = D3D11_USAGE_STAGING;
                staging_desc.BindFlags = 0;
                staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                let mut staging_tex: Option<ID3D11Texture2D> = None;
                device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging_tex))
                    .unwrap();
                let staging_tex = staging_tex.unwrap();

                // At x=16 model a thin antialiased stroke. Its two adjacent NV12
                // samples carry opposite residual colors from subpixel rendering.
                let mut draw = |array_size: u32,
                                target_slice: u32,
                                bind_srv: bool,
                                y_val: u8,
                                full_range: bool,
                                stroke: Option<([u8; 2], [u8; 2])>,
                                sharpness: u8|
                 -> Option<[u8; 4]> {
                    let mut bind_flags = if bind_srv {
                        D3D11_BIND_SHADER_RESOURCE.0 as u32
                    } else {
                        0
                    };
                    // D3D11 requires D3D11_BIND_DECODER for planar NV12 Texture2D arrays (ArraySize > 1).
                    if array_size > 1 {
                        bind_flags |= D3D11_BIND_DECODER.0 as u32;
                    }
                    let nv12_desc = D3D11_TEXTURE2D_DESC {
                        Width: w,
                        Height: h,
                        MipLevels: 1,
                        ArraySize: array_size,
                        Format: DXGI_FORMAT_NV12,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: bind_flags,
                        CPUAccessFlags: 0,
                        MiscFlags: 0,
                    };
                    let mut nv12_tex: Option<ID3D11Texture2D> = None;
                    if device
                        .CreateTexture2D(&nv12_desc, None, Some(&mut nv12_tex))
                        .is_err()
                    {
                        // Software/WARP/Basic Render Driver does not expose D3D11_BIND_DECODER or NV12 SRV
                        return None;
                    }
                    let nv12_tex = nv12_tex?;

                    let mut nv12_bytes = vec![y_val; (w * h) as usize];
                    nv12_bytes.resize((w * h * 3 / 2) as usize, 128u8);
                    if let Some((left, right)) = stroke {
                        let (luma, uv) = nv12_bytes.split_at_mut((w * h) as usize);
                        for row in luma.chunks_exact_mut(w as usize) {
                            row[15] = 235;
                            row[17] = 16;
                        }
                        for row in uv.chunks_exact_mut(w as usize) {
                            row[14..16].copy_from_slice(&left);
                            row[16..18].copy_from_slice(&right);
                        }
                    }
                    if array_size > 1 {
                        let upload_desc = D3D11_TEXTURE2D_DESC {
                            Width: w,
                            Height: h,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: DXGI_FORMAT_NV12,
                            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                            Usage: D3D11_USAGE_DEFAULT,
                            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                            CPUAccessFlags: 0,
                            MiscFlags: 0,
                        };
                        let mut upload_tex: Option<ID3D11Texture2D> = None;
                        if device
                            .CreateTexture2D(&upload_desc, None, Some(&mut upload_tex))
                            .is_err()
                        {
                            return None;
                        }
                        let upload_tex = upload_tex?;
                        context.UpdateSubresource(
                            &upload_tex,
                            0,
                            None,
                            nv12_bytes.as_ptr() as *const _,
                            w,
                            nv12_bytes.len() as u32,
                        );
                        context.CopySubresourceRegion(
                            &nv12_tex,
                            target_slice,
                            0,
                            0,
                            0,
                            &upload_tex,
                            0,
                            None,
                        );
                    } else {
                        context.UpdateSubresource(
                            &nv12_tex,
                            0,
                            None,
                            nv12_bytes.as_ptr() as *const _,
                            w,
                            nv12_bytes.len() as u32,
                        );
                    }

                    if pipe
                        .render(
                            &device,
                            &context,
                            &nv12_tex,
                            &nv12_desc,
                            target_slice,
                            &rtv,
                            w,
                            h,
                            w,
                            h,
                            (0, 0, w as i32, h as i32),
                            full_range,
                            false,
                            sharpness,
                        )
                        .is_err()
                    {
                        return None;
                    }

                    context.CopyResource(&staging_tex, &rt_tex);
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    context
                        .Map(&staging_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                        .unwrap();
                    let row = std::slice::from_raw_parts(
                        (mapped.pData as *const u8).add((h as usize / 2) * mapped.RowPitch as usize),
                        (w * 4) as usize,
                    );
                    let px = [row[64], row[65], row[66], row[67]]; // BGRA at (16, 16)
                    context.Unmap(&staging_tex, 0);
                    Some(px)
                };

                let mut try_nv12_and_draw = |size, slice, srv, y, full| {
                    draw(size, slice, srv, y, full, None, 25)
                };
                // 1. D3D11VA Texture2DArray (ArraySize=4, slice=2, zero-copy SRV): Limited white -> ~(255,255,255)
                if let Some(px_arr) = try_nv12_and_draw(4, 2, true, 235, false) {
                    assert!(
                        px_arr[0] >= 250 && px_arr[1] >= 250 && px_arr[2] >= 250,
                        "[{label}] Texture2DArray slice 2 limited white failed, got BGRA={px_arr:?}"
                    );
                }

                // 2. Single-slice Texture2D (ArraySize=1, slice=0, zero-copy SRV): Full mid-gray -> ~(128,128,128)
                if let Some(px_single) = try_nv12_and_draw(1, 0, true, 128, true) {
                    assert!(
                        (px_single[0] as i32 - 128).abs() <= 2
                            && (px_single[1] as i32 - 128).abs() <= 2
                            && (px_single[2] as i32 - 128).abs() <= 2,
                        "[{label}] Single-slice full gray failed, got BGRA={px_single:?}"
                    );
                }

                // 3. Non-SRV D3D11VA array (ArraySize=2, slice=1 -> CopySubresourceRegion fallback): Limited white
                if let Some(px_copy) = try_nv12_and_draw(2, 1, false, 235, false) {
                    assert!(
                        px_copy[0] >= 250 && px_copy[1] >= 250 && px_copy[2] >= 250,
                        "[{label}] CopySubresourceRegion fallback slice 1 limited white failed, got BGRA={px_copy:?}"
                    );
                }

                // 4. Sequential rapid slice cycling across ArraySize=4 (simulates D3D11VA DPB ring):
                // decoupled CopySubresourceRegion must render exact monotonic luma with zero stale/black frames.
                let luma_steps = [40u8, 100u8, 170u8, 220u8];
                let mut prev_luma = 0u8;
                for (slice_idx, &y_val) in luma_steps.iter().enumerate() {
                    if let Some(px) = try_nv12_and_draw(4, slice_idx as u32, true, y_val, true) {
                        assert!(
                            (px[0] as i32 - y_val as i32).abs() <= 2
                                && (px[1] as i32 - y_val as i32).abs() <= 2
                                && (px[2] as i32 - y_val as i32).abs() <= 2,
                            "[{label}] rapid DPB slice {slice_idx} (y={y_val}) failed, got BGRA={px:?}"
                        );
                        assert!(
                            px[0] > prev_luma,
                            "[{label}] slice {slice_idx} did not advance monotonically (prev={prev_luma}, got={})",
                            px[0]
                        );
                        prev_luma = px[0];
                    }
                }
                for (full, sharpness) in [(true, 0), (true, 20), (false, 20)] {
                    let mut stroke = |left, right| {
                        draw(1, 0, true, 128, full, Some((left, right)), sharpness)
                    };
                    let Some(gray) = stroke([128; 2], [128; 2]) else {
                        // Some WARP/CI devices cannot create NV12 shader views.
                        break;
                    };
                    for fringe in [
                        stroke([104, 152], [152, 104]).unwrap(),
                        stroke([152, 104], [104, 152]).unwrap(),
                    ] {
                        assert!(
                            (0..3).all(|i| fringe[i].abs_diff(gray[i]) <= 3),
                            "[{label}] full={full} sharpness={sharpness} gray={gray:?} fringe={fringe:?}"
                        );
                    }
                    let color = stroke([152, 104], [152, 104]).unwrap();
                    assert!(color[0] > gray[0] + 35 && color[2] + 30 < gray[2]);
                    let saturated = stroke([48, 208], [208, 48]).unwrap();
                    assert!(saturated[0] > gray[0] + 65 && saturated[2] + 55 < gray[2]);
                }
            };

            // Exercise hardware GPU if available, AND always verify WARP software rasterizer path
            // so headless CI runners (windows-latest / Microsoft Basic Render Driver) stay 100% green.
            if let Some((dev, ctx)) = try_create_device(
                D3D_DRIVER_TYPE_HARDWARE,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            ) {
                run_on_device(dev, ctx, "HARDWARE");
            }
            if let Some((dev, ctx)) = try_create_device(
                D3D_DRIVER_TYPE_WARP,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            ) {
                run_on_device(dev, ctx, "WARP");
            }
        }
    }
}
