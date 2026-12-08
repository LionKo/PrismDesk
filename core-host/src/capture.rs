use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("DXGI/D3D11 error: {0}")]
    Dxgi(String),
    #[error("No suitable DXGI desktop output found")]
    NoOutputFound,
    #[error("Desktop switch or access lost (recovery required)")]
    AccessLost,
    #[error("Frame wait timed out")]
    Timeout,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DxgiOutputInfo {
    pub adapter_index: u32,
    pub output_index: u32,
    pub adapter_name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub output_name: String,
    #[serde(default)]
    pub left: i32,
    #[serde(default)]
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub attached_to_desktop: bool,
    pub is_virtual_display: bool,
}

impl DxgiOutputInfo {
    pub fn monitor_bounds(&self) -> crate::input::MonitorBounds {
        crate::input::MonitorBounds {
            left: self.left,
            top: self.top,
            width: self.width,
            height: self.height,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub timestamp_100ns: i64,
    /// BGRA8 pixel buffer when mapped to CPU (or empty if kept on GPU texture).
    pub bgra_data: Vec<u8>,
}

/// Detailed capture outcome distinguishing real desktop pixel updates, pure hardware cursor
/// updates (no pixel repaint), DXGI timeouts, and transparent `AccessLost` recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureStatus {
    Frame {
        width: u32,
        height: u32,
        timestamp_100ns: i64,
        recovered_from_access_lost: bool,
    },
    /// Pointer-only DXGI wakeup (`LastPresentTime == 0 && AccumulatedFrames == 0`);
    /// cursor shape/visibility has been harvested into `CursorSyncHub`, no desktop pixels changed.
    PureCursor,
    /// DXGI `AcquireNextFrame` timed out with no desktop or pointer update.
    Timeout,
}

#[cfg(windows)]
#[derive(Clone)]
pub enum GpuCaptureOutcome {
    Frame {
        nv12_texture: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
        src_width: u32,
        src_height: u32,
        timestamp_100ns: i64,
        recovered_from_access_lost: bool,
    },
    PureCursor,
    Timeout,
}

/// Enumerates all DXGI adapters and attached outputs on the local Windows system (read-only).
pub fn enumerate_dxgi_outputs() -> Result<Vec<DxgiOutputInfo>, CaptureError> {
    #[cfg(windows)]
    {
        windows_impl::enumerate_dxgi_outputs_live()
    }
    #[cfg(not(windows))]
    {
        Ok(Vec::new())
    }
}

/// Enumerates DXGI GPU adapter names and PCI IDs (read-only).
pub fn enumerate_dxgi_adapters() -> Result<Vec<(String, u32, u32)>, CaptureError> {
    #[cfg(windows)]
    {
        windows_impl::enumerate_dxgi_adapters_live()
    }
    #[cfg(not(windows))]
    {
        Ok(Vec::new())
    }
}

/// Selects the best capture output: prefers an explicit `target_output_name` (e.g. a newly
/// created SudoVDA 2K display `\\.\DISPLAY28`) first, then SudoVDA virtual display when
/// `prefer_virtual` is true, otherwise the primary attached physical output.
pub fn select_capture_output_with_target<'a>(
    outputs: &'a [DxgiOutputInfo],
    prefer_virtual: bool,
    target_output_name: Option<&str>,
) -> Option<&'a DxgiOutputInfo> {
    if let Some(target) = target_output_name.filter(|s| !s.trim().is_empty()) {
        if let Some(exact) = outputs
            .iter()
            .find(|o| o.attached_to_desktop && o.output_name.eq_ignore_ascii_case(target))
        {
            return Some(exact);
        }
    }
    if prefer_virtual {
        if let Some(vda) = outputs
            .iter()
            .find(|o| o.attached_to_desktop && o.is_virtual_display)
        {
            return Some(vda);
        }
    }
    outputs
        .iter()
        .find(|o| o.attached_to_desktop && !o.is_virtual_display)
        .or_else(|| outputs.iter().find(|o| o.attached_to_desktop))
        .or_else(|| outputs.first())
}

/// Selects the best capture output: prefers SudoVDA virtual display when `prefer_virtual` is true,
/// otherwise prefers the primary attached physical output.
pub fn select_capture_output(
    outputs: &[DxgiOutputInfo],
    prefer_virtual: bool,
) -> Option<&DxgiOutputInfo> {
    select_capture_output_with_target(outputs, prefer_virtual, None)
}

/// Direct3D 11 + DXGI Desktop Duplication capturer with automatic `LogonUI` / UAC desktop
/// switch recovery (`OpenInputDesktop` + `SetThreadDesktop` + duplication re-creation).
pub struct DxgiDesktopCapturer {
    #[cfg(windows)]
    inner: windows_impl::DxgiCapturerInner,
    prefer_virtual: bool,
    target_output_name: Option<String>,
}

impl DxgiDesktopCapturer {
    pub fn open(prefer_virtual: bool) -> Result<Self, CaptureError> {
        Self::open_with_target(prefer_virtual, None)
    }

    pub fn open_with_target(
        prefer_virtual: bool,
        target_output_name: Option<&str>,
    ) -> Result<Self, CaptureError> {
        #[cfg(windows)]
        {
            windows_impl::attach_thread_to_input_desktop();
            let inner =
                windows_impl::DxgiCapturerInner::create(prefer_virtual, target_output_name)?;
            Ok(Self {
                inner,
                prefer_virtual,
                target_output_name: target_output_name.map(|s| s.to_string()),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (prefer_virtual, target_output_name);
            Err(CaptureError::NoOutputFound)
        }
    }

    pub fn active_output(&self) -> &DxgiOutputInfo {
        #[cfg(windows)]
        {
            &self.inner.output_info
        }
        #[cfg(not(windows))]
        {
            unreachable!()
        }
    }

    /// Re-attaches current thread to active input desktop (handles Lock Screen / LogonUI / UAC)
    /// and re-creates `IDXGIOutputDuplication`.
    pub fn recover_after_desktop_switch(&mut self) -> Result<(), CaptureError> {
        #[cfg(windows)]
        {
            windows_impl::attach_thread_to_input_desktop();
            self.inner = windows_impl::DxgiCapturerInner::create(
                self.prefer_virtual,
                self.target_output_name.as_deref(),
            )?;
            Ok(())
        }
        #[cfg(not(windows))]
        {
            Err(CaptureError::NoOutputFound)
        }
    }

    /// Acquires the next desktop frame from `IDXGIOutputDuplication` with automatic recovery
    /// on `DXGI_ERROR_ACCESS_LOST`.
    pub fn acquire_frame(&mut self, timeout_ms: u32) -> Result<CapturedFrame, CaptureError> {
        let mut bgra = Vec::new();
        let (width, height, timestamp_100ns) = self.acquire_frame_into(timeout_ms, &mut bgra)?;
        Ok(CapturedFrame {
            width,
            height,
            timestamp_100ns,
            bgra_data: bgra,
        })
    }

    /// Acquires the next desktop frame directly into a caller-supplied reusable `bgra_out` buffer
    /// (avoiding per-frame 8–15MB heap reallocations on 1080p/1440p/4K streams).
    /// Returns `(width, height, timestamp_100ns)`.
    pub fn acquire_frame_into(
        &mut self,
        timeout_ms: u32,
        bgra_out: &mut Vec<u8>,
    ) -> Result<(u32, u32, i64), CaptureError> {
        self.acquire_frame_into_with_cursor(timeout_ms, bgra_out, None)
    }

    /// Returns a cloned handle to the capture `ID3D11Device` (multithread-protected) for
    /// zero-copy `IMFDXGIDeviceManager` sharing with the hardware MFT encoder.
    #[cfg(windows)]
    pub fn d3d11_device(&self) -> windows::Win32::Graphics::Direct3D11::ID3D11Device {
        self.inner.device.clone()
    }

    /// Acquires the next desktop frame and converts/scales it directly on the GPU into an NV12
    /// `ID3D11Texture2D` using `ID3D11VideoProcessor` (zero CPU staging readback!).
    ///
    /// Automatically recovers once from `DXGI_ERROR_ACCESS_LOST` (e.g., MPO/Electron minimize or
    /// UAC desktop switch) and sets `recovered_from_access_lost = true` so callers can trigger
    /// an IDR and re-bind `IMFDXGIDeviceManager` if the D3D11 device changed.
    #[cfg(windows)]
    pub fn acquire_gpu_nv12_frame(
        &mut self,
        timeout_ms: u32,
        dst_width: u32,
        dst_height: u32,
        color_range_full: bool,
        cursor_hub: Option<&crate::cursor::CursorSyncHub>,
    ) -> Result<GpuCaptureOutcome, CaptureError> {
        match self.inner.acquire_frame_once_gpu_nv12(
            timeout_ms,
            dst_width,
            dst_height,
            color_range_full,
            cursor_hub,
        ) {
            Ok(outcome) => Ok(outcome),
            Err(CaptureError::AccessLost) => {
                self.recover_after_desktop_switch()?;
                match self.inner.acquire_frame_once_gpu_nv12(
                    timeout_ms,
                    dst_width,
                    dst_height,
                    color_range_full,
                    cursor_hub,
                )? {
                    GpuCaptureOutcome::Frame {
                        nv12_texture,
                        src_width,
                        src_height,
                        timestamp_100ns,
                        ..
                    } => Ok(GpuCaptureOutcome::Frame {
                        nv12_texture,
                        src_width,
                        src_height,
                        timestamp_100ns,
                        recovered_from_access_lost: true,
                    }),
                    other => Ok(other),
                }
            }
            Err(e) => Err(e),
        }
    }

    /// Acquires the next desktop frame into `bgra_out` while reporting detailed status
    /// (`Frame` vs `PureCursor` vs `Timeout` and whether `AccessLost` recovery occurred).
    pub fn acquire_frame_detailed_into(
        &mut self,
        timeout_ms: u32,
        bgra_out: &mut Vec<u8>,
        cursor_hub: Option<&crate::cursor::CursorSyncHub>,
    ) -> Result<CaptureStatus, CaptureError> {
        #[cfg(windows)]
        {
            match self
                .inner
                .acquire_frame_once_detailed(timeout_ms, bgra_out, cursor_hub)
            {
                Ok(status) => Ok(status),
                Err(CaptureError::AccessLost) => {
                    self.recover_after_desktop_switch()?;
                    match self
                        .inner
                        .acquire_frame_once_detailed(timeout_ms, bgra_out, cursor_hub)?
                    {
                        CaptureStatus::Frame {
                            width,
                            height,
                            timestamp_100ns,
                            ..
                        } => Ok(CaptureStatus::Frame {
                            width,
                            height,
                            timestamp_100ns,
                            recovered_from_access_lost: true,
                        }),
                        other => Ok(other),
                    }
                }
                Err(e) => Err(e),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (timeout_ms, bgra_out, cursor_hub);
            Err(CaptureError::NoOutputFound)
        }
    }

    /// Acquires the next desktop frame into `bgra_out` while also capturing any DXGI hardware
    /// pointer shape or visibility updates into `cursor_hub` (including pure-cursor frames).
    pub fn acquire_frame_into_with_cursor(
        &mut self,
        timeout_ms: u32,
        bgra_out: &mut Vec<u8>,
        cursor_hub: Option<&crate::cursor::CursorSyncHub>,
    ) -> Result<(u32, u32, i64), CaptureError> {
        match self.acquire_frame_detailed_into(timeout_ms, bgra_out, cursor_hub)? {
            CaptureStatus::Frame {
                width,
                height,
                timestamp_100ns,
                ..
            } => Ok((width, height, timestamp_100ns)),
            CaptureStatus::PureCursor | CaptureStatus::Timeout => Err(CaptureError::Timeout),
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::Interface;
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
        ID3D11VideoContext, ID3D11VideoContext1, ID3D11VideoDevice, ID3D11VideoProcessor,
        ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
        ID3D11VideoProcessorOutputView, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
        D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
        D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE,
        D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
        D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
        D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709,
        DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12,
        DXGI_RATIONAL, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIOutput1, IDXGIOutput5,
        IDXGIOutputDuplication, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT,
        DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_POINTER_SHAPE_INFO,
    };
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, OpenInputDesktop, SetThreadDesktop, DESKTOP_ACCESS_FLAGS,
    };

    const DESKTOP_FULL_ACCESS: u32 = 0x01FF;
    const GENERIC_READ_DESKTOP: u32 = 0x0001_0000 | 0x0001 | 0x0040 | 0x0100;

    pub fn attach_thread_to_input_desktop() {
        unsafe {
            let desk = OpenInputDesktop(
                Default::default(),
                false,
                DESKTOP_ACCESS_FLAGS(DESKTOP_FULL_ACCESS),
            )
            .or_else(|_| {
                OpenInputDesktop(
                    Default::default(),
                    false,
                    DESKTOP_ACCESS_FLAGS(GENERIC_READ_DESKTOP),
                )
            });
            if let Ok(desk) = desk {
                let _ = SetThreadDesktop(desk);
                let _ = CloseDesktop(desk);
            }
        }
    }

    pub fn enumerate_dxgi_adapters_live() -> Result<Vec<(String, u32, u32)>, CaptureError> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()
                .map_err(|e| CaptureError::Dxgi(format!("CreateDXGIFactory1: {e}")))?;
            let mut adapters = Vec::new();
            let mut idx = 0u32;
            while let Ok(adapter) = factory.EnumAdapters1(idx) {
                if let Ok(desc) = adapter.GetDesc1() {
                    let name = utf16_cstr(&desc.Description);
                    adapters.push((name, desc.VendorId, desc.DeviceId));
                }
                idx += 1;
            }
            Ok(adapters)
        }
    }

    pub fn enumerate_dxgi_outputs_live() -> Result<Vec<DxgiOutputInfo>, CaptureError> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()
                .map_err(|e| CaptureError::Dxgi(format!("CreateDXGIFactory1: {e}")))?;
            let mut results = Vec::new();
            let mut adapter_idx = 0u32;
            while let Ok(adapter) = factory.EnumAdapters1(adapter_idx) {
                if let Ok(adapter_desc) = adapter.GetDesc1() {
                    let adapter_name = utf16_cstr(&adapter_desc.Description);
                    let adapter_lower = adapter_name.to_ascii_lowercase();
                    let is_virtual_adapter = adapter_lower.contains("sudomaker")
                        || adapter_lower.contains("sudovda")
                        || adapter_lower.contains("virtual display");

                    let mut output_idx = 0u32;
                    while let Ok(output) = adapter.EnumOutputs(output_idx) {
                        if let Ok(out_desc) = output.GetDesc() {
                            let output_name = utf16_cstr(&out_desc.DeviceName);
                            let left = out_desc.DesktopCoordinates.left;
                            let top = out_desc.DesktopCoordinates.top;
                            let width = (out_desc.DesktopCoordinates.right - left).max(0) as u32;
                            let height = (out_desc.DesktopCoordinates.bottom - top).max(0) as u32;
                            results.push(DxgiOutputInfo {
                                adapter_index: adapter_idx,
                                output_index: output_idx,
                                adapter_name: adapter_name.clone(),
                                vendor_id: adapter_desc.VendorId,
                                device_id: adapter_desc.DeviceId,
                                output_name,
                                left,
                                top,
                                width,
                                height,
                                attached_to_desktop: out_desc.AttachedToDesktop.as_bool(),
                                is_virtual_display: is_virtual_adapter,
                            });
                        }
                        output_idx += 1;
                    }
                }
                adapter_idx += 1;
            }
            Ok(results)
        }
    }

    struct GpuNv12Converter {
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
        color_range_full: bool,
        video_device: ID3D11VideoDevice,
        video_context: ID3D11VideoContext,
        enumerator: ID3D11VideoProcessorEnumerator,
        processor: ID3D11VideoProcessor,
        /// 2-slot NV12 texture ring so the hardware MFT can read slot N-1 while capture writes slot N.
        nv12_ring: [ID3D11Texture2D; 2],
        output_views: [ID3D11VideoProcessorOutputView; 2],
        next_slot: usize,
    }

    impl GpuNv12Converter {
        unsafe fn create(
            device: &ID3D11Device,
            context: &ID3D11DeviceContext,
            src_w: u32,
            src_h: u32,
            dst_w: u32,
            dst_h: u32,
            color_range_full: bool,
        ) -> Result<Self, CaptureError> {
            let video_device: ID3D11VideoDevice = device
                .cast()
                .map_err(|e| CaptureError::Dxgi(format!("QI ID3D11VideoDevice: {e}")))?;
            let video_context: ID3D11VideoContext = context
                .cast()
                .map_err(|e| CaptureError::Dxgi(format!("QI ID3D11VideoContext: {e}")))?;
            let video_context1: Option<ID3D11VideoContext1> = context.cast().ok();

            let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL {
                    Numerator: 60,
                    Denominator: 1,
                },
                InputWidth: src_w,
                InputHeight: src_h,
                OutputFrameRate: DXGI_RATIONAL {
                    Numerator: 60,
                    Denominator: 1,
                },
                OutputWidth: dst_w,
                OutputHeight: dst_h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let enumerator = video_device
                .CreateVideoProcessorEnumerator(&content_desc)
                .map_err(|e| {
                    CaptureError::Dxgi(format!("CreateVideoProcessorEnumerator: {e}"))
                })?;
            let processor = video_device
                .CreateVideoProcessor(&enumerator, 0)
                .map_err(|e| CaptureError::Dxgi(format!("CreateVideoProcessor: {e}")))?;

            // Explicit color spaces: BGRA Full-Range BT.709 -> NV12 BT.709 (Limited 16..235 or Full 0..255).
            // D3D11_VIDEO_PROCESSOR_COLOR_SPACE bitfield:
            // bit 0: Usage(0), bit 1: RGB_Range(0=full), bit 2: YCbCr_Matrix(1=BT709), bits 4..5: Nominal_Range(1=16..235, 2=0..255)
            let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0x20 };
            let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: if color_range_full { 0x24 } else { 0x14 },
            };
            video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &in_cs);
            video_context.VideoProcessorSetOutputColorSpace(&processor, &out_cs);
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);

            if let Some(ref vc1) = video_context1 {
                vc1.VideoProcessorSetStreamColorSpace1(
                    &processor,
                    0,
                    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                );
                let dxgi_out_cs = if color_range_full {
                    DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709
                } else {
                    DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709
                };
                vc1.VideoProcessorSetOutputColorSpace1(&processor, dxgi_out_cs);
            }

            let src_rect = RECT {
                left: 0,
                top: 0,
                right: src_w as i32,
                bottom: src_h as i32,
            };
            let dst_rect = RECT {
                left: 0,
                top: 0,
                right: dst_w as i32,
                bottom: dst_h as i32,
            };
            video_context.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&src_rect));
            video_context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dst_rect));
            video_context.VideoProcessorSetOutputTargetRect(&processor, true, Some(&dst_rect));

            let nv12_desc = D3D11_TEXTURE2D_DESC {
                Width: dst_w,
                Height: dst_h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };

            let make_slot = || -> Result<(ID3D11Texture2D, ID3D11VideoProcessorOutputView), CaptureError> {
                let mut tex_opt = None;
                device
                    .CreateTexture2D(&nv12_desc, None, Some(&mut tex_opt))
                    .map_err(|e| CaptureError::Dxgi(format!("CreateTexture2D NV12: {e}")))?;
                let tex = tex_opt
                    .ok_or_else(|| CaptureError::Dxgi("CreateTexture2D NV12 returned null".into()))?;
                let ov_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                    },
                };
                let mut ov_opt = None;
                video_device
                    .CreateVideoProcessorOutputView(&tex, &enumerator, &ov_desc, Some(&mut ov_opt))
                    .map_err(|e| {
                        CaptureError::Dxgi(format!("CreateVideoProcessorOutputView: {e}"))
                    })?;
                let ov = ov_opt.ok_or_else(|| {
                    CaptureError::Dxgi("CreateVideoProcessorOutputView returned null".into())
                })?;
                Ok((tex, ov))
            };

            let (t0, ov0) = make_slot()?;
            let (t1, ov1) = make_slot()?;

            Ok(Self {
                src_w,
                src_h,
                dst_w,
                dst_h,
                color_range_full,
                video_device,
                video_context,
                enumerator,
                processor,
                nv12_ring: [t0, t1],
                output_views: [ov0, ov1],
                next_slot: 0,
            })
        }

        unsafe fn convert(&mut self, bgra_tex: &ID3D11Texture2D) -> Result<ID3D11Texture2D, CaptureError> {
            let iv_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };
            let mut iv_opt: Option<ID3D11VideoProcessorInputView> = None;
            self.video_device
                .CreateVideoProcessorInputView(
                    bgra_tex,
                    &self.enumerator,
                    &iv_desc,
                    Some(&mut iv_opt),
                )
                .map_err(|e| CaptureError::Dxgi(format!("CreateVideoProcessorInputView: {e}")))?;
            let iv = iv_opt.ok_or_else(|| {
                CaptureError::Dxgi("CreateVideoProcessorInputView returned null".into())
            })?;

            let slot = self.next_slot;
            self.next_slot = (slot + 1) & 1;

            let streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                OutputIndex: 0,
                InputFrameOrField: 0,
                PastFrames: 0,
                FutureFrames: 0,
                ppPastSurfaces: std::ptr::null_mut(),
                pInputSurface: std::mem::ManuallyDrop::new(Some(iv)),
                ppFutureSurfaces: std::ptr::null_mut(),
                ppPastSurfacesRight: std::ptr::null_mut(),
                pInputSurfaceRight: std::mem::ManuallyDrop::new(None),
                ppFutureSurfacesRight: std::ptr::null_mut(),
            }];

            let blt_res = self
                .video_context
                .VideoProcessorBlt(&self.processor, &self.output_views[slot], 0, &streams);

            // Release ManuallyDrop input surface COM ref unconditionally.
            let [s0] = streams;
            let _ = std::mem::ManuallyDrop::into_inner(s0.pInputSurface);
            let _ = std::mem::ManuallyDrop::into_inner(s0.pInputSurfaceRight);

            blt_res.map_err(|e| CaptureError::Dxgi(format!("VideoProcessorBlt: {e}")))?;
            Ok(self.nv12_ring[slot].clone())
        }
    }

    pub struct DxgiCapturerInner {
        pub output_info: DxgiOutputInfo,
        pub device: ID3D11Device,
        context: ID3D11DeviceContext,
        duplication: IDXGIOutputDuplication,
        staging: Option<ID3D11Texture2D>,
        gpu_converter: Option<GpuNv12Converter>,
        pointer_shape_buf: Vec<u8>,
        last_pointer_visible: Option<bool>,
    }

    impl DxgiCapturerInner {
        pub fn create(
            prefer_virtual: bool,
            target_output_name: Option<&str>,
        ) -> Result<Self, CaptureError> {
            let outputs = enumerate_dxgi_outputs_live()?;
            let chosen =
                select_capture_output_with_target(&outputs, prefer_virtual, target_output_name)
                    .cloned()
                    .ok_or(CaptureError::NoOutputFound)?;

            unsafe {
                let factory: IDXGIFactory1 = CreateDXGIFactory1()
                    .map_err(|e| CaptureError::Dxgi(format!("CreateDXGIFactory1: {e}")))?;
                let adapter: IDXGIAdapter1 = factory
                    .EnumAdapters1(chosen.adapter_index)
                    .map_err(|e| CaptureError::Dxgi(format!("EnumAdapters1: {e}")))?;
                let output = adapter
                    .EnumOutputs(chosen.output_index)
                    .map_err(|e| CaptureError::Dxgi(format!("EnumOutputs: {e}")))?;
                let output1: IDXGIOutput1 = output
                    .cast()
                    .map_err(|e| CaptureError::Dxgi(format!("IDXGIOutput1 cast: {e}")))?;

                let mut device = None;
                let mut context = None;
                let create_res = D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
                .or_else(|_| {
                    device = None;
                    context = None;
                    D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        Default::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )
                });
                create_res
                    .map_err(|e| CaptureError::Dxgi(format!("D3D11CreateDevice: {e}")))?;

                let device = device.ok_or_else(|| {
                    CaptureError::Dxgi("D3D11CreateDevice returned null device".into())
                })?;
                let context = context.ok_or_else(|| {
                    CaptureError::Dxgi("D3D11CreateDevice returned null context".into())
                })?;

                // Enable D3D11 multithread protection (required when sharing this device with
                // async hardware MFT encoders via IMFDXGIDeviceManager) and raise GPU priority so
                // GPU-heavy apps (e.g. Electron/Chromium) cannot starve desktop capture.
                if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                    let _ = mt.SetMultithreadProtected(true);
                }
                if let Ok(dxgi_dev) = device.cast::<IDXGIDevice>() {
                    let _ = dxgi_dev.SetGPUThreadPriority(5);
                }

                // Prefer IDXGIOutput5::DuplicateOutput1 (explicit BGRA8 format avoids DWM MPO
                // conversions on Windows 10/11); fall back cleanly to IDXGIOutput1::DuplicateOutput.
                let duplication = if let Ok(output5) = output.cast::<IDXGIOutput5>() {
                    let formats = [DXGI_FORMAT_B8G8R8A8_UNORM];
                    match output5.DuplicateOutput1(&device, 0, &formats) {
                        Ok(dup) => dup,
                        Err(_) => output1
                            .DuplicateOutput(&device)
                            .map_err(|e| CaptureError::Dxgi(format!("DuplicateOutput: {e}")))?,
                    }
                } else {
                    output1
                        .DuplicateOutput(&device)
                        .map_err(|e| CaptureError::Dxgi(format!("DuplicateOutput: {e}")))?
                };

                Ok(Self {
                    output_info: chosen,
                    device,
                    context,
                    duplication,
                    staging: None,
                    gpu_converter: None,
                    pointer_shape_buf: Vec::new(),
                    last_pointer_visible: None,
                })
            }
        }

        unsafe fn capture_pointer_update(
            &mut self,
            frame_info: &DXGI_OUTDUPL_FRAME_INFO,
            cursor_hub: &crate::cursor::CursorSyncHub,
        ) {
            let visible_opt = if frame_info.LastMouseUpdateTime != 0 {
                Some(frame_info.PointerPosition.Visible.as_bool())
            } else {
                None
            };

            let shape_size = frame_info.PointerShapeBufferSize as usize;
            if shape_size > 0 && shape_size <= crate::cursor::MAX_CURSOR_SHAPE_BYTES {
                if self.pointer_shape_buf.len() < shape_size {
                    self.pointer_shape_buf.resize(shape_size, 0);
                }
                let mut required: u32 = 0;
                let mut shape_info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
                let res = self.duplication.GetFramePointerShape(
                    self.pointer_shape_buf.len() as u32,
                    self.pointer_shape_buf.as_mut_ptr() as *mut std::ffi::c_void,
                    &mut required,
                    &mut shape_info,
                );
                if res.is_ok() {
                    let actual_len = (required as usize).min(self.pointer_shape_buf.len());
                    if actual_len > 0 && shape_info.Width > 0 && shape_info.Height > 0 {
                        if let Some(v) = visible_opt {
                            self.last_pointer_visible = Some(v);
                        }
                        cursor_hub.update_shape(
                            shape_info.Type,
                            shape_info.Width,
                            shape_info.Height,
                            shape_info.Pitch,
                            shape_info.HotSpot.x,
                            shape_info.HotSpot.y,
                            self.pointer_shape_buf[..actual_len].to_vec(),
                            visible_opt,
                        );
                        return;
                    }
                }
            }

            // Avoid locking cursor_hub mutex on every 1000Hz mouse move when visibility did not change.
            if let Some(vis) = visible_opt {
                if self.last_pointer_visible != Some(vis) {
                    self.last_pointer_visible = Some(vis);
                    cursor_hub.update_visibility(vis);
                }
            }
        }

        pub fn acquire_frame_once_gpu_nv12(
            &mut self,
            timeout_ms: u32,
            dst_width: u32,
            dst_height: u32,
            color_range_full: bool,
            cursor_hub: Option<&crate::cursor::CursorSyncHub>,
        ) -> Result<GpuCaptureOutcome, CaptureError> {
            unsafe {
                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource = None;
                match self
                    .duplication
                    .AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource)
                {
                    Ok(()) => {}
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        return Ok(GpuCaptureOutcome::Timeout);
                    }
                    Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                        return Err(CaptureError::AccessLost);
                    }
                    Err(e) => {
                        return Err(CaptureError::Dxgi(format!("AcquireNextFrame: {e}")));
                    }
                }

                if let Some(hub) = cursor_hub {
                    if frame_info.PointerShapeBufferSize > 0 || frame_info.LastMouseUpdateTime != 0
                    {
                        self.capture_pointer_update(&frame_info, hub);
                    }
                }

                if frame_info.LastPresentTime == 0 && frame_info.AccumulatedFrames == 0 {
                    let _ = self.duplication.ReleaseFrame();
                    return Ok(GpuCaptureOutcome::PureCursor);
                }

                let res = (|| -> Result<GpuCaptureOutcome, CaptureError> {
                    let res = resource.ok_or_else(|| {
                        CaptureError::Dxgi("AcquireNextFrame returned no resource".into())
                    })?;
                    let tex: ID3D11Texture2D = res
                        .cast()
                        .map_err(|e| CaptureError::Dxgi(format!("Texture2D cast: {e}")))?;
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    tex.GetDesc(&mut desc);

                    let need_recreate = match &self.gpu_converter {
                        Some(conv) => {
                            conv.src_w != desc.Width
                                || conv.src_h != desc.Height
                                || conv.dst_w != dst_width
                                || conv.dst_h != dst_height
                                || conv.color_range_full != color_range_full
                        }
                        None => true,
                    };
                    if need_recreate {
                        self.gpu_converter = Some(GpuNv12Converter::create(
                            &self.device,
                            &self.context,
                            desc.Width,
                            desc.Height,
                            dst_width,
                            dst_height,
                            color_range_full,
                        )?);
                    }
                    let conv = self.gpu_converter.as_mut().unwrap();
                    let nv12_texture = conv.convert(&tex)?;
                    Ok(GpuCaptureOutcome::Frame {
                        nv12_texture,
                        src_width: desc.Width,
                        src_height: desc.Height,
                        timestamp_100ns: frame_info.LastPresentTime,
                        recovered_from_access_lost: false,
                    })
                })();

                let _ = self.duplication.ReleaseFrame();
                res
            }
        }

        pub fn acquire_frame_once_detailed(
            &mut self,
            timeout_ms: u32,
            bgra_out: &mut Vec<u8>,
            cursor_hub: Option<&crate::cursor::CursorSyncHub>,
        ) -> Result<CaptureStatus, CaptureError> {
            unsafe {
                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource = None;
                match self
                    .duplication
                    .AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource)
                {
                    Ok(()) => {}
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        return Ok(CaptureStatus::Timeout);
                    }
                    Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                        return Err(CaptureError::AccessLost);
                    }
                    Err(e) => {
                        return Err(CaptureError::Dxgi(format!("AcquireNextFrame: {e}")));
                    }
                }

                // Always harvest hardware cursor shape & visibility updates BEFORE skipping
                // pure-cursor frames (LastPresentTime == 0), so hovering over table borders /
                // text fields / resize handles updates the client's local cursor immediately.
                if let Some(hub) = cursor_hub {
                    if frame_info.PointerShapeBufferSize > 0 || frame_info.LastMouseUpdateTime != 0
                    {
                        self.capture_pointer_update(&frame_info, hub);
                    }
                }

                // Skip pure cursor/metadata updates with no presented desktop image
                // (especially right after DuplicateOutput, where the texture can be uninitialized/black).
                if frame_info.LastPresentTime == 0 && frame_info.AccumulatedFrames == 0 {
                    let _ = self.duplication.ReleaseFrame();
                    return Ok(CaptureStatus::PureCursor);
                }

                let res = (|| -> Result<CaptureStatus, CaptureError> {
                    let res = resource.ok_or_else(|| {
                        CaptureError::Dxgi("AcquireNextFrame returned no resource".into())
                    })?;
                    let tex: ID3D11Texture2D = res
                        .cast()
                        .map_err(|e| CaptureError::Dxgi(format!("Texture2D cast: {e}")))?;
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    tex.GetDesc(&mut desc);

                    let staging = match &self.staging {
                        Some(existing) => {
                            let mut sdesc = D3D11_TEXTURE2D_DESC::default();
                            existing.GetDesc(&mut sdesc);
                            if sdesc.Width == desc.Width && sdesc.Height == desc.Height {
                                existing.clone()
                            } else {
                                let created = self.create_staging_texture(&desc)?;
                                self.staging = Some(created.clone());
                                created
                            }
                        }
                        None => {
                            let created = self.create_staging_texture(&desc)?;
                            self.staging = Some(created.clone());
                            created
                        }
                    };

                    self.context.CopyResource(&staging, &tex);
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    self.context
                        .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                        .map_err(|e| CaptureError::Dxgi(format!("Map staging: {e}")))?;

                    let width = desc.Width as usize;
                    let height = desc.Height as usize;
                    let row_bytes = width * 4;
                    let total_bytes = row_bytes * height;
                    if bgra_out.len() != total_bytes {
                        bgra_out.resize(total_bytes, 0);
                    }
                    let src_ptr = mapped.pData as *const u8;
                    let pitch = mapped.RowPitch as usize;
                    if pitch == row_bytes {
                        let src = std::slice::from_raw_parts(src_ptr, total_bytes);
                        bgra_out.copy_from_slice(src);
                    } else {
                        for y in 0..height {
                            let src = std::slice::from_raw_parts(src_ptr.add(y * pitch), row_bytes);
                            bgra_out[y * row_bytes..(y + 1) * row_bytes].copy_from_slice(src);
                        }
                    }
                    self.context.Unmap(&staging, 0);

                    Ok(CaptureStatus::Frame {
                        width: desc.Width,
                        height: desc.Height,
                        timestamp_100ns: frame_info.LastPresentTime,
                        recovered_from_access_lost: false,
                    })
                })();

                let _ = self.duplication.ReleaseFrame();
                res
            }
        }

        unsafe fn create_staging_texture(
            &self,
            src: &D3D11_TEXTURE2D_DESC,
        ) -> Result<ID3D11Texture2D, CaptureError> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: src.Width,
                Height: src.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: src.Format,
                SampleDesc: src.SampleDesc,
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut out = None;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut out))
                .map_err(|e| CaptureError::Dxgi(format!("CreateTexture2D staging: {e}")))?;
            out.ok_or_else(|| CaptureError::Dxgi("CreateTexture2D returned null".into()))
        }
    }

    fn utf16_cstr(slice: &[u16]) -> String {
        let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        OsString::from_wide(&slice[..len])
            .to_string_lossy()
            .into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_virtual_display_output_when_requested() {
        let outputs = vec![
            DxgiOutputInfo {
                adapter_index: 0,
                output_index: 0,
                adapter_name: "Mock Primary GPU".into(),
                vendor_id: 0x1002,
                device_id: 0x73DF,
                output_name: r"\\.\DISPLAY1".into(),
                left: 0,
                top: 0,
                width: 2560,
                height: 1440,
                attached_to_desktop: true,
                is_virtual_display: false,
            },
            DxgiOutputInfo {
                adapter_index: 1,
                output_index: 0,
                adapter_name: "SudoMaker Virtual Display Adapter".into(),
                vendor_id: 0,
                device_id: 0,
                output_name: r"\\.\DISPLAY2".into(),
                left: 2560,
                top: 0,
                width: 2560,
                height: 1440,
                attached_to_desktop: true,
                is_virtual_display: true,
            },
        ];

        let chosen_vda = select_capture_output(&outputs, true).unwrap();
        assert!(chosen_vda.is_virtual_display);
        let chosen_phys = select_capture_output(&outputs, false).unwrap();
        assert!(!chosen_phys.is_virtual_display);
    }

    #[test]
    fn live_windows_dxgi_enumeration_succeeds() {
        let adapters = enumerate_dxgi_adapters().unwrap();
        assert!(!adapters.is_empty(), "expected at least one DXGI adapter on Windows 11");
        let outputs = enumerate_dxgi_outputs().unwrap();
        // Read-only enumeration must succeed cleanly without touching live displays
        for o in &outputs {
            assert!(!o.adapter_name.is_empty());
        }
    }
}
