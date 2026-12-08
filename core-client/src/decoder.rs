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
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
};
#[cfg(windows)]
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
#[cfg(windows)]
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_ADAPTER_DESC1,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
#[cfg(windows)]
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample,
    IMFTransform, MFCreateDXGIDeviceManager, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFShutdown, MFStartup, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_HEVC,
    MFVideoFormat_NV12, MFMediaType_Video, MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_ALL,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_FRIENDLY_NAME_Attribute,
    MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_INFO,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_SA_D3D11_AWARE, MF_VERSION, MFSTARTUP_NOSOCKET, MFVideoInterlace_Progressive,
    MFT_REGISTER_TYPE_INFO,
};
#[cfg(windows)]
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED,
};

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
    pub last_diagnostic: Option<String>,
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

#[cfg(windows)]
fn pack_u64_pair(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | (low as u64)
}

/// Live Direct3D 11 + Media Foundation video decoder & swapchain presenter bound to a Win32 `HWND`.
pub struct D3d11MftVideoRenderer {
    width: u32,
    height: u32,
    fps: u32,
    vsync: bool,
    video_format: i32,
    hardware_accelerated: bool,
    metrics: Arc<Mutex<DecoderMetrics>>,
    fps_counter: AtomicU64,
    last_fps_tick: Mutex<Instant>,
    annex_b_scratch: Vec<u8>,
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
    dxgi_manager: Option<IMFDXGIDeviceManager>,
    #[cfg(windows)]
    mft: Option<IMFTransform>,
    #[cfg(windows)]
    mf_started: bool,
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

        let mut renderer = Self {
            width: width.max(16),
            height: height.max(16),
            fps: fps.max(1),
            vsync,
            video_format,
            hardware_accelerated: false,
            metrics,
            fps_counter: AtomicU64::new(0),
            last_fps_tick: Mutex::new(Instant::now()),
            annex_b_scratch: Vec::with_capacity(512 * 1024),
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
            dxgi_manager: None,
            #[cfg(windows)]
            mft: None,
            #[cfg(windows)]
            mf_started: false,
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

    pub fn resize(&mut self, new_width: u32, new_height: u32) {
        if new_width < 16 || new_height < 16 {
            return;
        }
        #[cfg(windows)]
        unsafe {
            if let Some(sc) = &self.swap_chain {
                let _ = sc.ResizeBuffers(
                    2,
                    new_width,
                    new_height,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG(0),
                );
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

            // Create DXGI SwapChain bound to Win32 HWND if valid
            if hwnd_raw != 0 {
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
                    Width: self.width,
                    Height: self.height,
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

                let hwnd = HWND(hwnd_raw as *mut _);
                let swap_chain = factory
                    .CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)
                    .map_err(|e| format!("CreateSwapChainForHwnd failed: {e}"))?;
                self.swap_chain = Some(swap_chain);
            }

            // Setup D3D11 Video Processor for NV12 -> BGRA hardware blit
            if let (Ok(vdev), Ok(vctx)) = (
                device.cast::<ID3D11VideoDevice>(),
                context.cast::<ID3D11VideoContext>(),
            ) {
                let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                    InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                    InputFrameRate: DXGI_RATIONAL {
                        Numerator: self.fps,
                        Denominator: 1,
                    },
                    InputWidth: self.width,
                    InputHeight: self.height,
                    OutputFrameRate: DXGI_RATIONAL {
                        Numerator: self.fps,
                        Denominator: 1,
                    },
                    OutputWidth: self.width,
                    OutputHeight: self.height,
                    Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                };
                if let Ok(venum) = vdev.CreateVideoProcessorEnumerator(&content_desc) {
                    if let Ok(vproc) = vdev.CreateVideoProcessor(&venum, 0) {
                        self.video_enum = Some(venum);
                        self.video_proc = Some(vproc);
                    }
                }
                self.video_device = Some(vdev);
                self.video_context = Some(vctx);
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

            // Activate Media Foundation HEVC or H.264 decoder MFT
            match self.init_mft_decoder() {
                Ok(name) => {
                    (self.log_fn)(&format!(
                        "D3D11VA Media Foundation 解码器已就绪: {name} ({}x{} @{}fps, hw={})",
                        self.width, self.height, self.fps, self.hardware_accelerated
                    ));
                    if let Ok(mut m) = self.metrics.lock() {
                        m.hardware_accelerated = self.hardware_accelerated;
                    }
                }
                Err(err) => {
                    let msg = format!(
                        "Media Foundation 解码器协商失败（进入安全降级模式，请检查 HEVC 视频扩展/显卡驱动）: {err}"
                    );
                    (self.log_fn)(&msg);
                    if let Ok(mut m) = self.metrics.lock() {
                        m.last_diagnostic = Some(msg);
                    }
                }
            }

            Ok(())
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

        let mut pp_activate: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;

        // Prefer hardware D3D11VA MFT, fallback to all decoders
        let mut hr = MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input_info),
            None,
            &mut pp_activate,
            &mut count,
        );
        let mut picked_hw = true;

        if hr.is_err() || count == 0 || pp_activate.is_null() {
            picked_hw = false;
            hr = MFTEnumEx(
                MFT_CATEGORY_VIDEO_DECODER,
                MFT_ENUM_FLAG_ALL | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&input_info),
                None,
                &mut pp_activate,
                &mut count,
            );
        }

        if hr.is_err() || count == 0 || pp_activate.is_null() {
            return Err(format!(
                "未找到 {} 的 Media Foundation 解码器 MFT",
                if is_hevc { "HEVC" } else { "H.264" }
            ));
        }

        let slice = std::slice::from_raw_parts(pp_activate, count as usize);
        let first_activate = slice
            .iter()
            .flatten()
            .next()
            .cloned()
            .ok_or_else(|| "MFTEnumEx returned empty activate entry".to_string())?;

        let mut name_ptr = PWSTR::null();
        let mut name_len = 0u32;
        let friendly_name = if first_activate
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

        let mft: IMFTransform = first_activate
            .ActivateObject()
            .map_err(|e| format!("IMFActivate::ActivateObject({friendly_name}) failed: {e}"))?;

        for i in 0..count as usize {
            std::ptr::drop_in_place(pp_activate.add(i));
        }
        CoTaskMemFree(Some(pp_activate as *const _));

        // Bind D3D11 DXGI Device Manager if MFT is D3D11-aware
        if let (Ok(attrs), Some(mgr)) = (mft.GetAttributes(), &self.dxgi_manager) {
            let d3d11_aware = attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0);
            if d3d11_aware != 0 {
                let raw_mgr: *mut std::ffi::c_void = mgr.as_raw();
                if mft
                    .ProcessMessage(
                        windows::Win32::Media::MediaFoundation::MFT_MESSAGE_SET_D3D_MANAGER,
                        raw_mgr as usize,
                    )
                    .is_ok()
                {
                    self.hardware_accelerated = true;
                }
            }
        }
        if picked_hw {
            self.hardware_accelerated = true;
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
            .map_err(|e| format!("MFT SetInputType failed: {e}"))?;

        // Pick NV12 output media type
        self.negotiate_nv12_output_type(&mft)?;

        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
        let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

        self.mft = Some(mft);
        Ok(friendly_name)
    }

    #[cfg(windows)]
    unsafe fn negotiate_nv12_output_type(&self, mft: &IMFTransform) -> Result<(), String> {
        let mut idx = 0u32;
        while let Ok(out_type) = mft.GetOutputAvailableType(0, idx) {
            if let Ok(sub) = out_type.GetGUID(&MF_MT_SUBTYPE) {
                if sub == MFVideoFormat_NV12 {
                    mft.SetOutputType(0, &out_type, 0)
                        .map_err(|e| format!("MFT SetOutputType(NV12) failed: {e}"))?;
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
            .map_err(|e| format!("MFT SetOutputType(explicit NV12) failed: {e}"))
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
            return Ok(());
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
            let _ = sample.SetSampleTime((pts_us * 10) as i64);

            if let Err(e) = mft.ProcessInput(0, &sample, 0) {
                // If MFT queue is temporarily full, drain outputs first then retry
                let _ = self.drain_mft_outputs(&mft);
                mft.ProcessInput(0, &sample, 0)
                    .map_err(|e2| format!("MFT ProcessInput failed ({e} / {e2})"))?;
            }

            self.drain_mft_outputs(&mft)?;
        }

        Ok(())
    }

    #[cfg(windows)]
    unsafe fn drain_mft_outputs(&mut self, mft: &IMFTransform) -> Result<(), String> {
        const MF_E_TRANSFORM_NEED_MORE_INPUT: i32 = -1072861856; // 0xC00D6D72
        const MF_E_TRANSFORM_STREAM_CHANGE: i32 = -1072861855; // 0xC00D6D73

        let stream_info: MFT_OUTPUT_STREAM_INFO = mft
            .GetOutputStreamInfo(0)
            .unwrap_or(MFT_OUTPUT_STREAM_INFO::default());
        let mft_provides_samples = (stream_info.dwFlags & 0x100) != 0 || (stream_info.dwFlags & 0x200) != 0;

        for _ in 0..8 {
            let mut out_sample: Option<IMFSample> = None;
            if !mft_provides_samples {
                if let Ok(s) = MFCreateSample() {
                    let alloc_size = stream_info.cbSize.max(self.width * self.height * 3 / 2);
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
            let taken_sample = std::mem::ManuallyDrop::into_inner(out_bufs[0].pSample.clone());
            let _ = std::mem::ManuallyDrop::into_inner(out_bufs[0].pEvents.clone());

            match res {
                Ok(()) => {
                    if let Ok(mut m) = self.metrics.lock() {
                        m.frames_decoded += 1;
                    }
                    if let Some(sample) = taken_sample {
                        self.present_decoded_sample(&sample);
                    }
                }
                Err(e) if e.code().0 == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.negotiate_nv12_output_type(mft)?;
                    continue;
                }
                Err(e) if e.code().0 == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    break;
                }
                Err(_) => break,
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    unsafe fn present_decoded_sample(&mut self, sample: &IMFSample) {
        let (Some(swap_chain), Some(vdev), Some(vctx), Some(venum), Some(vproc)) = (
            &self.swap_chain,
            &self.video_device,
            &self.video_context,
            &self.video_enum,
            &self.video_proc,
        ) else {
            return;
        };

        let Ok(buf) = sample.GetBufferByIndex(0) else {
            return;
        };
        let Ok(dxgi_buf) = buf.cast::<IMFDXGIBuffer>() else {
            return;
        };
        let mut tex_ptr: Option<ID3D11Texture2D> = None;
        if dxgi_buf
            .GetResource(&ID3D11Texture2D::IID, &mut tex_ptr as *mut _ as *mut _)
            .is_err()
        {
            return;
        }
        let Some(input_tex) = tex_ptr else {
            return;
        };
        let subresource = dxgi_buf.GetSubresourceIndex().unwrap_or(0);

        let Ok(backbuffer) = swap_chain.GetBuffer::<ID3D11Texture2D>(0) else {
            return;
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
        if vdev
            .CreateVideoProcessorInputView(&input_tex, venum, &in_view_desc, Some(&mut in_view))
            .is_err()
        {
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
        if vdev
            .CreateVideoProcessorOutputView(&backbuffer, venum, &out_view_desc, Some(&mut out_view))
            .is_err()
        {
            return;
        }
        let Some(out_view) = out_view else {
            return;
        };

        let src_rect = RECT {
            left: 0,
            top: 0,
            right: self.width as i32,
            bottom: self.height as i32,
        };
        vctx.VideoProcessorSetStreamSourceRect(vproc, 0, true, Some(&src_rect));

        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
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
        };

        let _ = vctx.VideoProcessorBlt(vproc, &out_view, 0, &[stream]);
        let sync_interval = if self.vsync { 1 } else { 0 };
        let _ = swap_chain.Present(sync_interval, windows::Win32::Graphics::Dxgi::DXGI_PRESENT(0));

        // Update live FPS counter
        let count = self.fps_counter.fetch_add(1, Ordering::Relaxed) + 1;
        if let Ok(mut tick) = self.last_fps_tick.lock() {
            let elapsed = tick.elapsed().as_secs_f64();
            if elapsed >= 0.5 {
                let fps = (count as f64) / elapsed;
                self.fps_counter.store(0, Ordering::Relaxed);
                *tick = Instant::now();
                if let Ok(mut m) = self.metrics.lock() {
                    m.frames_rendered += count;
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
            self.mft = None;
            self.dxgi_manager = None;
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
