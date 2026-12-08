//! Direct3D 11 + Windows Media Foundation D3D11VA hardware video decoder & presenter.
//!
//! Uses built-in Windows 11 Media Foundation MFTs (HEVC / H.264) and Direct3D 11
//! (`ID3D11Device` + `IDXGISwapChain1` + `ID3D11VideoProcessor`) with ZERO external FFmpeg DLLs.

use crate::ffi;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[cfg(windows)]
use windows::core::{Interface, GUID, PWSTR};
#[cfg(windows)]
use windows::Win32::Foundation::{HMODULE, HWND, RECT};
#[cfg(windows)]
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
#[cfg(windows)]
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11RenderTargetView, ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDevice,
    ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView, D3D11_BIND_DECODER, D3D11_BIND_SHADER_RESOURCE,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_VIDEO_COLOR, D3D11_VIDEO_COLOR_0, D3D11_VIDEO_COLOR_RGBA,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_OPTIMAL_QUALITY, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D,
};
#[cfg(windows)]
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
#[cfg(windows)]
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_ADAPTER_DESC1,
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
#[cfg(windows)]
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFActivate, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaBuffer,
    IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFTransform, MFCreateDXGIDeviceManager,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFShutdown,
    MFStartup, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive, METransformHaveOutput, METransformNeedInput,
    MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_ALL, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_LOCALMFT, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_INFO, MFT_REGISTER_TYPE_INFO, MFSTARTUP_NOSOCKET, MF_EVENT_FLAG_NO_WAIT,
    MF_E_NOTACCEPTING, MF_E_NO_EVENTS_AVAILABLE, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_E_TRANSFORM_TYPE_NOT_SET, MF_LOW_LATENCY, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE,
    MF_MT_SUBTYPE, MF_SA_D3D11_AWARE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
};
#[cfg(windows)]
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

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

#[derive(Debug, Clone, Default)]
pub struct DecoderMetrics {
    pub frames_submitted: u64,
    pub frames_decoded: u64,
    pub frames_rendered: u64,
    pub frames_dropped: u64,
    pub current_fps: f64,
    pub codec_label: String,
    pub hardware_accelerated: bool,
    pub decoded_width: u32,
    pub decoded_height: u32,
    pub target_width: u32,
    pub target_height: u32,
    pub last_diagnostic: Option<String>,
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
            // First query hardware MFTs
            let hw = enum_mfts_for_subtype(codec_label, subtype, true);
            results.extend(hw);
            // Then query all (includes inbox MS H.264 / HEVC decoders)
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

    // Release the array of IMFActivate pointers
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
            let state = ProcessPowerThrottlingState {
                version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                control_mask: PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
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

    fn sleep(&self, duration: std::time::Duration) {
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

/// Live Direct3D 11 + Media Foundation video decoder & swapchain presenter bound to a Win32 `HWND`.
pub struct D3d11MftVideoRenderer {
    width: u32,
    height: u32,
    decoded_width: u32,
    decoded_height: u32,
    target_width: u32,
    target_height: u32,
    fps: u32,
    vsync: bool,
    video_format: i32,
    hardware_accelerated: bool,
    is_async_mft: bool,
    async_need_input_count: u32,
    output_type_ready: bool,
    presented_any_video: bool,
    error_log_count: u32,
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
        vsync: bool,
        log_fn: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Result<Self, String> {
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
            vsync,
            video_format,
            hardware_accelerated: false,
            is_async_mft: false,
            async_need_input_count: 0,
            output_type_ready: false,
            presented_any_video: false,
            error_log_count: 0,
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

    pub fn resize(&mut self, new_width: u32, new_height: u32) {
        if new_width < 16 || new_height < 16 {
            return;
        }
        #[cfg(windows)]
        unsafe {
            if let Some(sc) = &self.swap_chain {
                if let Err(e) = sc.ResizeBuffers(
                    2,
                    new_width,
                    new_height,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(0),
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
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
        };
        if let Ok(venum) = vdev.CreateVideoProcessorEnumerator(&content_desc) {
            if let Ok(vproc) = vdev.CreateVideoProcessor(&venum, 0) {
                if let Some(vctx) = &self.video_context {
                    // CRITICAL for text clarity: disable automatic movie denoise / edge softening
                    vctx.VideoProcessorSetStreamAutoProcessingMode(&vproc, 0, false);

                    // Match host BT.709 limited-range NV12 -> Full-range RGB desktop output
                    // Bitfields: YCbCr_Matrix (bit 2: 1=BT.709), Nominal_Range (bits 4..5: 1=16..235)
                    let stream_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                        _bitfield: (1u32 << 2) | (1u32 << 4),
                    };
                    // Output RGB Full-range (0..255), BT.709
                    let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                        _bitfield: (1u32 << 2) | (2u32 << 4),
                    };
                    vctx.VideoProcessorSetStreamColorSpace(&vproc, 0, &stream_cs);
                    vctx.VideoProcessorSetOutputColorSpace(&vproc, &out_cs);

                    // Sleek Obsidian letterbox bars when window aspect ratio differs from stream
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

            // Create DXGI SwapChain bound to Win32 HWND using actual client rect dimensions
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

                let desc = DXGI_SWAP_CHAIN_DESC1 {
                    Width: self.target_width,
                    Height: self.target_height,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    Stereo: false.into(),
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                    ..Default::default()
                };

                let swap_chain = factory
                    .CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)
                    .map_err(|e| format!("CreateSwapChainForHwnd failed: {e}"))?;
                self.swap_chain = Some(swap_chain);
                (self.log_fn)(&format!(
                    "DXGI SwapChain 已创建: {}x{} (请求流 {}x{})",
                    self.target_width, self.target_height, self.width, self.height
                ));
            }

            // Setup D3D11 Video Processor for NV12 -> BGRA hardware blit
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

            // Activate Media Foundation HEVC or H.264 decoder MFT (fail fast instead of silent white screen!)
            match self.init_mft_decoder() {
                Ok(name) => {
                    (self.log_fn)(&format!(
                        "D3D11VA Media Foundation 解码器已就绪: {name} ({}x{} @{}fps, hw={}, async={})",
                        self.width, self.height, self.fps, self.hardware_accelerated, self.is_async_mft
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

        // Prefer D3D11-aware Sync/Local MFTs first (e.g. Windows 11 inbox Microsoft H.264 / HEVC
        // decoders which support D3D11VA hardware acceleration synchronously), then fall back to
        // hardware/async/all registered MFTs.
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

            // Enable low-latency decoding so the MFT emits frames without multi-frame reordering delay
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

        // Configure input media type (HEVC / H.264 Annex B)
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

        // Try upfront NV12 output negotiation; if the MFT requires SPS/PPS/IDR first,
        // defer cleanly and re-negotiate on MF_E_TRANSFORM_STREAM_CHANGE.
        let output_ready = match self.negotiate_nv12_output_type(&mft) {
            Ok(()) => true,
            Err(e) => {
                (self.log_fn)(&format!(
                    "解码器 {friendly_name} 延后至首个 IDR 时协商 NV12 输出类型: {e}"
                ));
                false
            }
        };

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
                    // Prefer MF_MT_MINIMUM_DISPLAY_APERTURE (16-byte MFVideoArea: offX, offY, cx, cy)
                    // over macroblock-aligned MF_MT_FRAME_SIZE (e.g. 1920x1080 vs 1920x1088)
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
        // Fallback: explicitly construct NV12 media type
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

    /// Submits an assembled Annex B video decode unit from `moonlight-common-c`.
    /// Returns `ffi::DR_OK` or `ffi::DR_NEED_IDR`.
    pub fn submit_decode_unit(&mut self, du: &ffi::DECODE_UNIT) -> i32 {
        self.annex_b_scratch.clear();
        let total = du.fullLength.max(0) as usize;
        if total == 0 || du.bufferList.is_null() {
            return ffi::DR_OK;
        }
        if self.annex_b_scratch.capacity() < total {
            self.annex_b_scratch
                .reserve(total - self.annex_b_scratch.capacity());
        }

        // Flatten linked LENTRY chain into contiguous Annex B frame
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
        }

        #[cfg(windows)]
        {
            if let Err(err) = self.decode_and_present_annex_b(du.presentationTimeUs) {
                if let Ok(mut m) = self.metrics.lock() {
                    m.frames_dropped += 1;
                    m.last_diagnostic = Some(err);
                }
                return ffi::DR_NEED_IDR;
            }
        }

        ffi::DR_OK
    }

    #[cfg(windows)]
    fn decode_and_present_annex_b(&mut self, pts_us: u64) -> Result<(), String> {
        let Some(mft) = self.mft.clone() else {
            return Err("decoder MFT not initialized".to_string());
        };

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
            // MF timestamps are in 100ns ticks
            let _ = sample.SetSampleTime(pts_us.saturating_mul(10).min(i64::MAX as u64) as i64);

            if self.is_async_mft {
                self.pump_async_mft_events(&mft, true)?;
                if self.async_need_input_count == 0 {
                    // Wait briefly for the async MFT to request input (up to ~16ms) with sub-ms wakeup
                    let deadline = Instant::now() + std::time::Duration::from_millis(16);
                    while self.async_need_input_count == 0 && Instant::now() < deadline {
                        self.wait_timer.sleep(std::time::Duration::from_micros(500));
                        self.pump_async_mft_events(&mft, false)?;
                    }
                }
                if self.async_need_input_count > 0 {
                    self.async_need_input_count -= 1;
                    mft.ProcessInput(0, &sample, 0)
                        .map_err(|e| format!("Async MFT ProcessInput failed: {e}"))?;
                }
                let decoded_before = self.metrics.lock().map(|m| m.frames_decoded).unwrap_or(0);
                self.pump_async_mft_events(&mft, false)?;
                let out_deadline = Instant::now() + std::time::Duration::from_millis(4);
                while self.metrics.lock().map(|m| m.frames_decoded).unwrap_or(0) == decoded_before
                    && Instant::now() < out_deadline
                {
                    self.wait_timer.sleep(std::time::Duration::from_micros(500));
                    self.pump_async_mft_events(&mft, false)?;
                }
            } else {
                if let Err(e) = mft.ProcessInput(0, &sample, 0) {
                    if e.code() == MF_E_NOTACCEPTING {
                        self.drain_mft_outputs(&mft)?;
                        mft.ProcessInput(0, &sample, 0)
                            .map_err(|e2| format!("MFT ProcessInput retry failed ({e} / {e2})"))?;
                    } else {
                        return Err(format!("MFT ProcessInput failed: {e}"));
                    }
                }
                self.drain_mft_outputs(&mft)?;
            }
        }

        Ok(())
    }

    #[cfg(windows)]
    unsafe fn pump_async_mft_events(
        &mut self,
        mft: &IMFTransform,
        drain_only: bool,
    ) -> Result<(), String> {
        let Some(gen) = self.event_gen.clone() else {
            return Ok(());
        };
        for _ in 0..16 {
            match gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                Ok(ev) => {
                    let ev_type = ev.GetType().unwrap_or(0);
                    if ev_type == METransformNeedInput.0 as u32 {
                        self.async_need_input_count = self.async_need_input_count.saturating_add(1);
                    } else if ev_type == METransformHaveOutput.0 as u32 {
                        self.pull_one_mft_output(mft)?;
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
    unsafe fn pull_one_mft_output(&mut self, mft: &IMFTransform) -> Result<bool, String> {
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

        // Transfer ownership out of ManuallyDrop WITHOUT cloning so COM refcounts drop to 0 cleanly!
        let taken_sample = std::mem::ManuallyDrop::take(&mut out_bufs[0].pSample);
        let _taken_events = std::mem::ManuallyDrop::take(&mut out_bufs[0].pEvents);

        match res {
            Ok(()) => {
                if let Ok(mut m) = self.metrics.lock() {
                    m.frames_decoded += 1;
                }
                if let Some(sample) = taken_sample {
                    self.present_decoded_sample(&sample);
                }
                Ok(true)
            }
            Err(e)
                if e.code() == MF_E_TRANSFORM_STREAM_CHANGE
                    || e.code() == MF_E_TRANSFORM_TYPE_NOT_SET =>
            {
                self.negotiate_nv12_output_type(mft)?;
                Ok(true)
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(false),
            Err(e) => {
                let msg = format!("MFT ProcessOutput error: {e}");
                self.log_error_throttled(&msg);
                Err(msg)
            }
        }
    }

    #[cfg(windows)]
    unsafe fn drain_mft_outputs(&mut self, mft: &IMFTransform) -> Result<(), String> {
        for _ in 0..12 {
            if !self.pull_one_mft_output(mft)? {
                break;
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
            BindFlags: (D3D11_BIND_DECODER.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        if device.CreateTexture2D(&desc, None, Some(&mut tex)).is_err() {
            // Fallback without D3D11_BIND_DECODER for drivers that restrict NV12 bind flags
            let mut desc2 = desc;
            desc2.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
            let _ = device.CreateTexture2D(&desc2, None, Some(&mut tex));
        }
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
    unsafe fn present_decoded_sample(&mut self, sample: &IMFSample) {
        let Ok(buf) = sample.GetBufferByIndex(0) else {
            self.log_error_throttled("present_decoded_sample: sample has no buffer 0");
            return;
        };

        // 1. Acquire GPU NV12 texture (zero-copy IMFDXGIBuffer, or CPU NV12 upload fallback)
        let (input_tex, subresource): (ID3D11Texture2D, u32) =
            if let Ok(dxgi_buf) = buf.cast::<IMFDXGIBuffer>() {
                let mut tex_ptr: Option<ID3D11Texture2D> = None;
                if let Err(e) =
                    dxgi_buf.GetResource(&ID3D11Texture2D::IID, &mut tex_ptr as *mut _ as *mut _)
                {
                    self.log_error_throttled(format!(
                        "IMFDXGIBuffer::GetResource failed: {e}"
                    ));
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

        let (Some(swap_chain), Some(vdev), Some(vctx), Some(venum), Some(vproc)) = (
            self.swap_chain.clone(),
            self.video_device.clone(),
            self.video_context.clone(),
            self.video_enum.clone(),
            self.video_proc.clone(),
        ) else {
            return;
        };

        let Ok(backbuffer) = swap_chain.GetBuffer::<ID3D11Texture2D>(0) else {
            self.log_error_throttled("swap_chain.GetBuffer(0) failed");
            return;
        };
        let mut bb_desc = D3D11_TEXTURE2D_DESC::default();
        backbuffer.GetDesc(&mut bb_desc);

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
            &input_tex,
            &venum,
            &in_view_desc,
            Some(&mut in_view),
        ) {
            self.log_error_throttled(format!(
                "CreateVideoProcessorInputView({}x{}, sub={}) failed: {e}",
                in_desc.Width, in_desc.Height, subresource
            ));
            return;
        }
        let Some(in_view) = in_view else {
            return;
        };

        let out_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut out_view: Option<ID3D11VideoProcessorOutputView> = None;
        if let Err(e) = vdev.CreateVideoProcessorOutputView(
            &backbuffer,
            &venum,
            &out_view_desc,
            Some(&mut out_view),
        ) {
            self.log_error_throttled(format!(
                "CreateVideoProcessorOutputView({}x{}) failed: {e}",
                bb_desc.Width, bb_desc.Height
            ));
            return;
        }
        let Some(out_view) = out_view else {
            return;
        };

        let src_w = self.decoded_width.min(in_desc.Width);
        let src_h = self.decoded_height.min(in_desc.Height);
        let src_rect = RECT {
            left: 0,
            top: 0,
            right: src_w as i32,
            bottom: src_h as i32,
        };
        let (fit_l, fit_t, fit_r, fit_b) =
            compute_aspect_fit_rect(src_w, src_h, bb_desc.Width, bb_desc.Height);
        let dst_rect = RECT {
            left: fit_l,
            top: fit_t,
            right: fit_r,
            bottom: fit_b,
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
        // CRITICAL: Explicitly release pInputSurface COM ref so D3D11VA surface pool never leaks!
        std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface);
        std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurfaceRight);

        if let Err(e) = blt_res {
            self.log_error_throttled(format!("VideoProcessorBlt failed: {e}"));
            return;
        }

        let sync_interval = if self.vsync { 1 } else { 0 };
        if let Err(e) = swap_chain.Present(sync_interval, DXGI_PRESENT(0)).ok() {
            self.log_error_throttled(format!("SwapChain::Present failed: {e}"));
            return;
        }

        self.presented_any_video = true;

        // Update rendered count immediately (so window stops painting GDI backdrop on frame 1) + rolling FPS
        if let Ok(mut m) = self.metrics.lock() {
            m.frames_rendered += 1;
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

    pub fn flush(&mut self) {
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
            self.event_gen = None;
            self.mft = None;
            self.dxgi_manager = None;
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
