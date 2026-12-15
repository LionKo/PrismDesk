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
    #[serde(default)]
    pub monitor_name: String,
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

/// Classifies whether an output belongs to a virtual display driver (e.g. SudoVDA / PrismDesk2K)
/// even when the virtual output is rendered on a hardware GPU such as AMD/NVIDIA/Intel via DXGI.
pub fn is_virtual_display_metadata(
    dxgi_adapter: &str,
    gdi_adapter: &str,
    monitor_device_id: &str,
    monitor_name: &str,
) -> bool {
    let dxgi_l = dxgi_adapter.to_ascii_lowercase();
    let gdi_l = gdi_adapter.to_ascii_lowercase();
    let id_l = monitor_device_id.to_ascii_lowercase();
    let mon_l = monitor_name.to_ascii_lowercase();

    let adapter_is_virtual = |s: &str| {
        s.contains("sudomaker")
            || s.contains("sudovda")
            || s.contains("virtual display")
            || s.contains("indirect display")
            || s.contains("iddsample")
            || s.contains("parsec virtual")
    };

    adapter_is_virtual(&dxgi_l)
        || adapter_is_virtual(&gdi_l)
        || id_l.contains(r"monitor\smk")
        || id_l.contains("sudovda")
        || id_l.contains("sudomaker")
        || mon_l.contains("prismdesk")
        || mon_l.contains("sudovda")
        || mon_l.contains("virtual display")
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

/// An explicitly selected display can disappear briefly during a desktop switch.
/// Wait for it instead of accidentally streaming a different monitor.
pub fn select_capture_output_with_target<'a>(
    outputs: &'a [DxgiOutputInfo],
    prefer_virtual: bool,
    target_output_name: Option<&str>,
) -> Option<&'a DxgiOutputInfo> {
    if let Some(target) = target_output_name.filter(|s| !s.trim().is_empty()) {
        return outputs.iter().find(|o| {
            o.attached_to_desktop && o.output_name.eq_ignore_ascii_case(target.trim())
        });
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
            crate::input::windows_impl::input_desktop(true).map_err(CaptureError::Dxgi)?;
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
            crate::input::windows_impl::input_desktop(true).map_err(CaptureError::Dxgi)?;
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

    // The streaming thread owns its recovery loop. It must drop the old duplication
    // before recreating it, and rebind the encoder even if the first poll times out.
    #[cfg(windows)]
    pub(crate) fn poll_gpu_nv12(
        &mut self,
        timeout_ms: u32,
        dst_width: u32,
        dst_height: u32,
        color_range_full: bool,
        cursor_hub: Option<&crate::cursor::CursorSyncHub>,
    ) -> Result<GpuCaptureOutcome, CaptureError> {
        self.inner.acquire_frame_once_gpu_nv12(
            timeout_ms, dst_width, dst_height, color_range_full, cursor_hub,
        )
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
        match self.poll_gpu_nv12(
            timeout_ms,
            dst_width,
            dst_height,
            color_range_full,
            cursor_hub,
        ) {
            Ok(outcome) => Ok(outcome),
            Err(CaptureError::AccessLost) => {
                self.recover_after_desktop_switch()?;
                match self.poll_gpu_nv12(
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
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::{Interface, PCSTR, PCWSTR};
    use windows::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
    };
    use windows::Win32::Foundation::{ERROR_SUCCESS, RECT};
    use windows::Win32::Graphics::Gdi::{EnumDisplayDevicesW, DISPLAY_DEVICEW};
    use windows::Win32::Graphics::Direct3D::{
        ID3DBlob, D3D_DRIVER_TYPE_UNKNOWN, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
        ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
        ID3D11Texture2D, ID3D11VertexShader, ID3D11VideoContext, ID3D11VideoContext1,
        ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
        ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView, D3D11_BIND_CONSTANT_BUFFER,
        D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC,
        D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
        D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
        D3D11_RENDER_TARGET_VIEW_DESC, D3D11_RENDER_TARGET_VIEW_DESC_0, D3D11_RTV_DIMENSION_TEXTURE2D,
        D3D11_SAMPLER_DESC, D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA, D3D11_TEX2D_RTV,
        D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP,
        D3D11_USAGE_DEFAULT, D3D11_USAGE_IMMUTABLE, D3D11_USAGE_STAGING,
        D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE,
        D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
        D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VIEWPORT, D3D11_VPIV_DIMENSION_TEXTURE2D,
        D3D11_VPOV_DIMENSION_TEXTURE2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709,
        DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12,
        DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIOutput1, IDXGIOutput5,
        IDXGIOutputDuplication, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_INVALID_CALL, DXGI_ERROR_WAIT_TIMEOUT,
        DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_POINTER_SHAPE_INFO,
    };
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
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

    #[derive(Debug, Default, Clone)]
    struct DisplayMeta {
        gdi_adapter: String,
        monitor_device_id: String,
        monitor_friendly_name: String,
    }

    fn query_display_metadata_map() -> HashMap<String, DisplayMeta> {
        let mut map: HashMap<String, DisplayMeta> = HashMap::new();
        unsafe {
            // 1. GDI EnumDisplayDevicesW: retrieves real per-output adapter string
            //    (e.g. "SudoMaker Virtual Display Adapter" even when DXGI renders on RX 6700 XT)
            //    and monitor PnP DeviceID (e.g. "MONITOR\SMKD1CE\...").
            let mut dev_idx = 0u32;
            loop {
                let mut dev = DISPLAY_DEVICEW {
                    cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                    ..Default::default()
                };
                if !EnumDisplayDevicesW(PCWSTR::null(), dev_idx, &mut dev, 0).as_bool() {
                    break;
                }
                let out_name = utf16_cstr(&dev.DeviceName);
                if !out_name.is_empty() {
                    let key = out_name.to_ascii_uppercase();
                    let entry = map.entry(key).or_default();
                    let gdi_adapter = utf16_cstr(&dev.DeviceString);
                    if !gdi_adapter.is_empty() {
                        entry.gdi_adapter = gdi_adapter;
                    }
                    let mut mon = DISPLAY_DEVICEW {
                        cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                        ..Default::default()
                    };
                    if EnumDisplayDevicesW(PCWSTR(dev.DeviceName.as_ptr()), 0, &mut mon, 0).as_bool()
                    {
                        let mon_id = utf16_cstr(&mon.DeviceID);
                        if !mon_id.is_empty() {
                            entry.monitor_device_id = mon_id;
                        }
                    }
                }
                dev_idx += 1;
            }

            // 2. CCD QueryDisplayConfig: retrieves EDID friendly monitor names
            //    (e.g. "DELL U2414H", "PrismDesk2K") keyed by GDI output name ("\\.\DISPLAY1").
            let mut path_count = 0u32;
            let mut mode_count = 0u32;
            if GetDisplayConfigBufferSizes(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                &mut mode_count,
            ) == ERROR_SUCCESS
                && path_count > 0
            {
                let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
                let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
                if QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut path_count,
                    paths.as_mut_ptr(),
                    &mut mode_count,
                    modes.as_mut_ptr(),
                    None,
                ) == ERROR_SUCCESS
                {
                    for p in paths.iter().take(path_count as usize) {
                        let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                                size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>()
                                    as u32,
                                adapterId: p.sourceInfo.adapterId,
                                id: p.sourceInfo.id,
                            },
                            ..Default::default()
                        };
                        if DisplayConfigGetDeviceInfo(&mut src_name.header) != 0 {
                            continue;
                        }
                        let gdi_name = utf16_cstr(&src_name.viewGdiDeviceName);
                        if gdi_name.is_empty() {
                            continue;
                        }

                        let mut tgt_name = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                                size: std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>()
                                    as u32,
                                adapterId: p.targetInfo.adapterId,
                                id: p.targetInfo.id,
                            },
                            ..Default::default()
                        };
                        if DisplayConfigGetDeviceInfo(&mut tgt_name.header) == 0 {
                            let friendly = utf16_cstr(&tgt_name.monitorFriendlyDeviceName);
                            let dev_path = utf16_cstr(&tgt_name.monitorDevicePath);
                            let entry = map.entry(gdi_name.to_ascii_uppercase()).or_default();
                            if !friendly.is_empty() {
                                entry.monitor_friendly_name = friendly;
                            }
                            if entry.monitor_device_id.is_empty() && !dev_path.is_empty() {
                                entry.monitor_device_id = dev_path;
                            }
                        }
                    }
                }
            }
        }
        map
    }

    pub fn enumerate_dxgi_outputs_live() -> Result<Vec<DxgiOutputInfo>, CaptureError> {
        let meta_map = query_display_metadata_map();
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()
                .map_err(|e| CaptureError::Dxgi(format!("CreateDXGIFactory1: {e}")))?;
            let mut results = Vec::new();
            let mut adapter_idx = 0u32;
            while let Ok(adapter) = factory.EnumAdapters1(adapter_idx) {
                if let Ok(adapter_desc) = adapter.GetDesc1() {
                    let adapter_name = utf16_cstr(&adapter_desc.Description);

                    let mut output_idx = 0u32;
                    while let Ok(output) = adapter.EnumOutputs(output_idx) {
                        if let Ok(out_desc) = output.GetDesc() {
                            let output_name = utf16_cstr(&out_desc.DeviceName);
                            let left = out_desc.DesktopCoordinates.left;
                            let top = out_desc.DesktopCoordinates.top;
                            let width = (out_desc.DesktopCoordinates.right - left).max(0) as u32;
                            let height = (out_desc.DesktopCoordinates.bottom - top).max(0) as u32;
                            let meta = meta_map
                                .get(&output_name.to_ascii_uppercase())
                                .cloned()
                                .unwrap_or_default();
                            let is_virtual = is_virtual_display_metadata(
                                &adapter_name,
                                &meta.gdi_adapter,
                                &meta.monitor_device_id,
                                &meta.monitor_friendly_name,
                            );
                            results.push(DxgiOutputInfo {
                                adapter_index: adapter_idx,
                                output_index: output_idx,
                                adapter_name: adapter_name.clone(),
                                monitor_name: meta.monitor_friendly_name,
                                vendor_id: adapter_desc.VendorId,
                                device_id: adapter_desc.DeviceId,
                                output_name,
                                left,
                                top,
                                width,
                                height,
                                attached_to_desktop: out_desc.AttachedToDesktop.as_bool(),
                                is_virtual_display: is_virtual,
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

    pub const GPU_NV12_RING_LEN: usize = 6;

    /// Deterministic cross-vendor D3D11 HLSL BGRA8 -> NV12 converter.
    ///
    /// Replaces vendor-specific `ID3D11VideoProcessor` chroma decimation (notably AMD's 1x1
    /// top-left point sampling, which aliases ClearType subpixel strokes into solid orange/blue
    /// blocks) with exact BT.709 Full/Limited conversion and center-sited 4x2 anti-aliased chroma
    /// filtering (`[1/6, 2/6, 2/6, 1/6]` horizontal = `[1/2, 1/2] * [1/3, 1/3, 1/3]`, vertical
    /// `[1/2, 1/2]`) in 2 hardware bilinear taps per UV texel.
    const BGRA_TO_NV12_HLSL: &str = r#"
Texture2D<float4> texBgra : register(t0);
SamplerState sampPoint : register(s0);
SamplerState sampLinear : register(s1);

cbuffer Params : register(b0) {
    float4 y_params;   // x=y_scale, y=y_offset, z=y_min, w=y_max
    float4 uv_params;  // x=uv_scale, y=uv_offset (128/255), z=uv_min, w=uv_max
    float2 uv_tap;     // x=horizontal bilinear tap offset (5/6)/min(src_w, dst_w), y=0
    uint flags;        // bit 0 = is_1to1_exact (point sample Y)
    uint _pad;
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

float4 ps_y(VSOut inp) : SV_TARGET {
    float3 rgb;
    if ((flags & 1u) != 0u) {
        rgb = texBgra.SampleLevel(sampPoint, inp.uv, 0).rgb;
    } else {
        rgb = texBgra.SampleLevel(sampLinear, inp.uv, 0).rgb;
    }
    float y_norm = dot(rgb, float3(0.2126, 0.7152, 0.0722));
    float y = clamp(y_norm * y_params.x + y_params.y, y_params.z, y_params.w);
    return float4(y, 0.0, 0.0, 1.0);
}

float4 ps_uv(VSOut inp) : SV_TARGET {
    float3 rgb0 = texBgra.SampleLevel(sampLinear, float2(inp.uv.x - uv_tap.x, inp.uv.y), 0).rgb;
    float3 rgb1 = texBgra.SampleLevel(sampLinear, float2(inp.uv.x + uv_tap.x, inp.uv.y), 0).rgb;
    float3 rgb = 0.5 * (rgb0 + rgb1);
    float cb_norm = dot(rgb, float3(-0.114572106, -0.385427894,  0.500000000));
    float cr_norm = dot(rgb, float3( 0.500000000, -0.454152908, -0.045847092));
    float cb = clamp(cb_norm * uv_params.x + uv_params.y, uv_params.z, uv_params.w);
    float cr = clamp(cr_norm * uv_params.x + uv_params.y, uv_params.z, uv_params.w);
    return float4(cb, cr, 0.0, 1.0);
}
"#;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct BgraToNv12Constants {
        y_params: [f32; 4],
        uv_params: [f32; 4],
        uv_tap: [f32; 2],
        flags: u32,
        _pad: u32,
    }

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
                    let slice = std::slice::from_raw_parts(
                        b.GetBufferPointer() as *const u8,
                        b.GetBufferSize(),
                    );
                    String::from_utf8_lossy(slice).trim().to_string()
                })
                .unwrap_or_else(|| format!("{hr:?}"));
            return Err(format!("D3DCompile({entry}/{target}) failed: {detail}"));
        }
        code.ok_or_else(|| format!("D3DCompile({entry}/{target}) returned null blob"))
    }

    struct ShaderNv12Backend {
        device: ID3D11Device,
        vs: ID3D11VertexShader,
        ps_y: ID3D11PixelShader,
        ps_uv: ID3D11PixelShader,
        cb: ID3D11Buffer,
        samp_point: ID3D11SamplerState,
        samp_linear: ID3D11SamplerState,
        rtvs_y: [ID3D11RenderTargetView; GPU_NV12_RING_LEN],
        rtvs_uv: [ID3D11RenderTargetView; GPU_NV12_RING_LEN],
        /// Optional private SRV copy surface if an acquired BGRA texture ever lacks BIND_SHADER_RESOURCE.
        srv_copy_tex: Option<ID3D11Texture2D>,
        srv_copy_view: Option<ID3D11ShaderResourceView>,
    }

    struct VideoProcessorNv12Backend {
        video_device: ID3D11VideoDevice,
        video_context: ID3D11VideoContext,
        enumerator: ID3D11VideoProcessorEnumerator,
        processor: ID3D11VideoProcessor,
        output_views: [ID3D11VideoProcessorOutputView; GPU_NV12_RING_LEN],
    }

    enum GpuNv12Backend {
        Shader(ShaderNv12Backend),
        VideoProcessor(VideoProcessorNv12Backend),
    }

    pub(crate) struct GpuNv12Converter {
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
        color_range_full: bool,
        context: ID3D11DeviceContext,
        /// 6-slot NV12 texture ring so async hardware MFT encoders (NVENC / AMD VCN / QSV)
        /// never race against GPU writes on in-flight textures.
        nv12_ring: [ID3D11Texture2D; GPU_NV12_RING_LEN],
        backend: GpuNv12Backend,
        next_slot: usize,
    }

    impl ShaderNv12Backend {
        unsafe fn create(
            device: &ID3D11Device,
            nv12_ring: &[ID3D11Texture2D; GPU_NV12_RING_LEN],
            src_w: u32,
            src_h: u32,
            dst_w: u32,
            dst_h: u32,
            color_range_full: bool,
        ) -> Result<Self, CaptureError> {
            let vs_blob = compile_hlsl(BGRA_TO_NV12_HLSL, "vs_main", "vs_5_0")
                .map_err(CaptureError::Dxgi)?;
            let ps_y_blob = compile_hlsl(BGRA_TO_NV12_HLSL, "ps_y", "ps_5_0")
                .map_err(CaptureError::Dxgi)?;
            let ps_uv_blob = compile_hlsl(BGRA_TO_NV12_HLSL, "ps_uv", "ps_5_0")
                .map_err(CaptureError::Dxgi)?;

            let vs_bytes = std::slice::from_raw_parts(
                vs_blob.GetBufferPointer() as *const u8,
                vs_blob.GetBufferSize(),
            );
            let ps_y_bytes = std::slice::from_raw_parts(
                ps_y_blob.GetBufferPointer() as *const u8,
                ps_y_blob.GetBufferSize(),
            );
            let ps_uv_bytes = std::slice::from_raw_parts(
                ps_uv_blob.GetBufferPointer() as *const u8,
                ps_uv_blob.GetBufferSize(),
            );

            let mut vs = None;
            device
                .CreateVertexShader(vs_bytes, None, Some(&mut vs))
                .map_err(|e| CaptureError::Dxgi(format!("CreateVertexShader(NV12): {e}")))?;
            let vs = vs.ok_or_else(|| CaptureError::Dxgi("CreateVertexShader returned null".into()))?;

            let mut ps_y = None;
            device
                .CreatePixelShader(ps_y_bytes, None, Some(&mut ps_y))
                .map_err(|e| CaptureError::Dxgi(format!("CreatePixelShader(Y): {e}")))?;
            let ps_y =
                ps_y.ok_or_else(|| CaptureError::Dxgi("CreatePixelShader(Y) returned null".into()))?;

            let mut ps_uv = None;
            device
                .CreatePixelShader(ps_uv_bytes, None, Some(&mut ps_uv))
                .map_err(|e| CaptureError::Dxgi(format!("CreatePixelShader(UV): {e}")))?;
            let ps_uv = ps_uv
                .ok_or_else(|| CaptureError::Dxgi("CreatePixelShader(UV) returned null".into()))?;

            let constants = BgraToNv12Constants {
                y_params: if color_range_full {
                    [1.0, 0.0, 0.0, 1.0]
                } else {
                    [219.0 / 255.0, 16.0 / 255.0, 16.0 / 255.0, 235.0 / 255.0]
                },
                uv_params: if color_range_full {
                    [1.0, 128.0 / 255.0, 0.0, 1.0]
                } else {
                    [224.0 / 255.0, 128.0 / 255.0, 16.0 / 255.0, 240.0 / 255.0]
                },
                uv_tap: [(5.0 / 6.0) / (src_w.min(dst_w).max(1) as f32), 0.0],
                flags: if src_w == dst_w && src_h == dst_h { 1 } else { 0 },
                _pad: 0,
            };
            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<BgraToNv12Constants>() as u32,
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let cb_init = D3D11_SUBRESOURCE_DATA {
                pSysMem: &constants as *const BgraToNv12Constants as *const std::ffi::c_void,
                SysMemPitch: 0,
                SysMemSlicePitch: 0,
            };
            let mut cb = None;
            device
                .CreateBuffer(&cb_desc, Some(&cb_init), Some(&mut cb))
                .map_err(|e| CaptureError::Dxgi(format!("CreateBuffer(NV12 CB): {e}")))?;
            let cb = cb.ok_or_else(|| CaptureError::Dxgi("CreateBuffer(NV12 CB) returned null".into()))?;

            let mk_sampler = |filter| -> Result<ID3D11SamplerState, CaptureError> {
                let desc = D3D11_SAMPLER_DESC {
                    Filter: filter,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                };
                let mut s = None;
                device
                    .CreateSamplerState(&desc, Some(&mut s))
                    .map_err(|e| CaptureError::Dxgi(format!("CreateSamplerState(NV12): {e}")))?;
                s.ok_or_else(|| CaptureError::Dxgi("CreateSamplerState returned null".into()))
            };
            let samp_point = mk_sampler(D3D11_FILTER_MIN_MAG_MIP_POINT)?;
            let samp_linear = mk_sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR)?;

            let rtv_y_desc = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: DXGI_FORMAT_R8_UNORM,
                ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
                },
            };
            let rtv_uv_desc = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: DXGI_FORMAT_R8G8_UNORM,
                ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
                },
            };

            let mut rtvs_y_vec = Vec::with_capacity(GPU_NV12_RING_LEN);
            let mut rtvs_uv_vec = Vec::with_capacity(GPU_NV12_RING_LEN);
            for tex in nv12_ring {
                let mut rtv_y = None;
                device
                    .CreateRenderTargetView(tex, Some(&rtv_y_desc), Some(&mut rtv_y))
                    .map_err(|e| CaptureError::Dxgi(format!("CreateRenderTargetView(NV12 Y): {e}")))?;
                let mut rtv_uv = None;
                device
                    .CreateRenderTargetView(tex, Some(&rtv_uv_desc), Some(&mut rtv_uv))
                    .map_err(|e| CaptureError::Dxgi(format!("CreateRenderTargetView(NV12 UV): {e}")))?;
                rtvs_y_vec.push(
                    rtv_y.ok_or_else(|| CaptureError::Dxgi("NV12 Y RTV returned null".into()))?,
                );
                rtvs_uv_vec.push(
                    rtv_uv.ok_or_else(|| CaptureError::Dxgi("NV12 UV RTV returned null".into()))?,
                );
            }
            let rtvs_y: [ID3D11RenderTargetView; GPU_NV12_RING_LEN] = rtvs_y_vec
                .try_into()
                .map_err(|_| CaptureError::Dxgi("NV12 Y RTV ring sizing mismatch".into()))?;
            let rtvs_uv: [ID3D11RenderTargetView; GPU_NV12_RING_LEN] = rtvs_uv_vec
                .try_into()
                .map_err(|_| CaptureError::Dxgi("NV12 UV RTV ring sizing mismatch".into()))?;

            Ok(Self {
                device: device.clone(),
                vs,
                ps_y,
                ps_uv,
                cb,
                samp_point,
                samp_linear,
                rtvs_y,
                rtvs_uv,
                srv_copy_tex: None,
                srv_copy_view: None,
            })
        }

        unsafe fn resolve_input_srv(
            &mut self,
            context: &ID3D11DeviceContext,
            bgra_tex: &ID3D11Texture2D,
        ) -> Result<ID3D11ShaderResourceView, CaptureError> {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            bgra_tex.GetDesc(&mut desc);
            if (desc.BindFlags & (D3D11_BIND_SHADER_RESOURCE.0 as u32)) != 0 {
                let mut srv = None;
                if self
                    .device
                    .CreateShaderResourceView(bgra_tex, None, Some(&mut srv))
                    .is_ok()
                {
                    if let Some(view) = srv {
                        return Ok(view);
                    }
                }
            }
            // Fallback for synthetic/non-SRV textures: copy once into a reusable SRV-bound BGRA texture.
            let need_alloc = match &self.srv_copy_tex {
                Some(t) => {
                    let mut cdesc = D3D11_TEXTURE2D_DESC::default();
                    t.GetDesc(&mut cdesc);
                    cdesc.Width != desc.Width
                        || cdesc.Height != desc.Height
                        || cdesc.Format != desc.Format
                }
                None => true,
            };
            if need_alloc {
                let copy_desc = D3D11_TEXTURE2D_DESC {
                    Width: desc.Width,
                    Height: desc.Height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: desc.Format,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let mut tex = None;
                self.device
                    .CreateTexture2D(&copy_desc, None, Some(&mut tex))
                    .map_err(|e| CaptureError::Dxgi(format!("CreateTexture2D(BGRA SRV copy): {e}")))?;
                let tex = tex.ok_or_else(|| {
                    CaptureError::Dxgi("CreateTexture2D(BGRA SRV copy) returned null".into())
                })?;
                let mut srv = None;
                self.device
                    .CreateShaderResourceView(&tex, None, Some(&mut srv))
                    .map_err(|e| CaptureError::Dxgi(format!("CreateShaderResourceView(BGRA copy): {e}")))?;
                let srv = srv.ok_or_else(|| {
                    CaptureError::Dxgi("CreateShaderResourceView(BGRA copy) returned null".into())
                })?;
                self.srv_copy_tex = Some(tex);
                self.srv_copy_view = Some(srv);
            }
            context.CopyResource(self.srv_copy_tex.as_ref().unwrap(), bgra_tex);
            Ok(self.srv_copy_view.as_ref().unwrap().clone())
        }

        unsafe fn convert_slot(
            &mut self,
            context: &ID3D11DeviceContext,
            bgra_tex: &ID3D11Texture2D,
            slot: usize,
            dst_w: u32,
            dst_h: u32,
        ) -> Result<(), CaptureError> {
            let srv = self.resolve_input_srv(context, bgra_tex)?;
            let srvs = [Some(srv)];
            let samps = [Some(self.samp_point.clone()), Some(self.samp_linear.clone())];
            let cbs = [Some(self.cb.clone())];

            context.IASetInputLayout(None);
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.RSSetState(None);
            context.OMSetBlendState(None, None, 0xFFFF_FFFF);
            context.OMSetDepthStencilState(None, 0);
            context.VSSetShader(&self.vs, None);
            context.PSSetConstantBuffers(0, Some(&cbs));
            context.PSSetShaderResources(0, Some(&srvs));
            context.PSSetSamplers(0, Some(&samps));

            // Pass 1: Y plane (dst_w x dst_h, R8_UNORM)
            let vp_y = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: dst_w as f32,
                Height: dst_h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            let rtv_y = [Some(self.rtvs_y[slot].clone())];
            context.OMSetRenderTargets(Some(&rtv_y), None);
            context.RSSetViewports(Some(&[vp_y]));
            context.PSSetShader(&self.ps_y, None);
            context.Draw(3, 0);

            // Pass 2: UV plane (dst_w/2 x dst_h/2, R8G8_UNORM, center-sited 4x2 anti-aliased)
            let vp_uv = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: (dst_w / 2).max(1) as f32,
                Height: (dst_h / 2).max(1) as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            let rtv_uv = [Some(self.rtvs_uv[slot].clone())];
            context.OMSetRenderTargets(Some(&rtv_uv), None);
            context.RSSetViewports(Some(&[vp_uv]));
            context.PSSetShader(&self.ps_uv, None);
            context.Draw(3, 0);

            // Unbind RTV and SRV immediately so DXGI ReleaseFrame & async MFT encoders never stall/hazard.
            let null_rtv: [Option<ID3D11RenderTargetView>; 1] = [None];
            let null_srv: [Option<ID3D11ShaderResourceView>; 1] = [None];
            context.OMSetRenderTargets(Some(&null_rtv), None);
            context.PSSetShaderResources(0, Some(&null_srv));
            Ok(())
        }
    }

    impl VideoProcessorNv12Backend {
        unsafe fn create(
            device: &ID3D11Device,
            context: &ID3D11DeviceContext,
            nv12_ring: &[ID3D11Texture2D; GPU_NV12_RING_LEN],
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

            let ov_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut ov_vec = Vec::with_capacity(GPU_NV12_RING_LEN);
            for tex in nv12_ring {
                let mut ov_opt = None;
                video_device
                    .CreateVideoProcessorOutputView(tex, &enumerator, &ov_desc, Some(&mut ov_opt))
                    .map_err(|e| {
                        CaptureError::Dxgi(format!("CreateVideoProcessorOutputView: {e}"))
                    })?;
                let ov = ov_opt.ok_or_else(|| {
                    CaptureError::Dxgi("CreateVideoProcessorOutputView returned null".into())
                })?;
                ov_vec.push(ov);
            }
            let output_views: [ID3D11VideoProcessorOutputView; GPU_NV12_RING_LEN] = ov_vec
                .try_into()
                .map_err(|_| CaptureError::Dxgi("NV12 output view ring sizing mismatch".into()))?;

            Ok(Self {
                video_device,
                video_context,
                enumerator,
                processor,
                output_views,
            })
        }

        unsafe fn convert_slot(
            &mut self,
            bgra_tex: &ID3D11Texture2D,
            slot: usize,
        ) -> Result<(), CaptureError> {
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

            let [s0] = streams;
            let _ = std::mem::ManuallyDrop::into_inner(s0.pInputSurface);
            let _ = std::mem::ManuallyDrop::into_inner(s0.pInputSurfaceRight);

            blt_res.map_err(|e| CaptureError::Dxgi(format!("VideoProcessorBlt: {e}")))?;
            Ok(())
        }
    }

    impl GpuNv12Converter {
        pub(crate) unsafe fn create(
            device: &ID3D11Device,
            context: &ID3D11DeviceContext,
            src_w: u32,
            src_h: u32,
            dst_w: u32,
            dst_h: u32,
            color_range_full: bool,
        ) -> Result<Self, CaptureError> {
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

            let mut ring_vec = Vec::with_capacity(GPU_NV12_RING_LEN);
            for _ in 0..GPU_NV12_RING_LEN {
                let mut tex_opt = None;
                device
                    .CreateTexture2D(&nv12_desc, None, Some(&mut tex_opt))
                    .map_err(|e| CaptureError::Dxgi(format!("CreateTexture2D NV12: {e}")))?;
                let tex = tex_opt
                    .ok_or_else(|| CaptureError::Dxgi("CreateTexture2D NV12 returned null".into()))?;
                ring_vec.push(tex);
            }
            let nv12_ring: [ID3D11Texture2D; GPU_NV12_RING_LEN] = ring_vec
                .try_into()
                .map_err(|_| CaptureError::Dxgi("NV12 ring sizing mismatch".into()))?;

            // Prefer deterministic cross-vendor HLSL shader backend (eliminates AMD/vendor
            // VideoProcessor point-sampled chroma aliasing); fall back cleanly to VideoProcessor
            // only if a legacy driver rejects NV12 RTVs or d3dcompiler_47.dll is unavailable.
            let backend = match ShaderNv12Backend::create(
                device,
                &nv12_ring,
                src_w,
                src_h,
                dst_w,
                dst_h,
                color_range_full,
            ) {
                Ok(shader) => GpuNv12Backend::Shader(shader),
                Err(_) => GpuNv12Backend::VideoProcessor(VideoProcessorNv12Backend::create(
                    device,
                    context,
                    &nv12_ring,
                    src_w,
                    src_h,
                    dst_w,
                    dst_h,
                    color_range_full,
                )?),
            };

            Ok(Self {
                src_w,
                src_h,
                dst_w,
                dst_h,
                color_range_full,
                context: context.clone(),
                nv12_ring,
                backend,
                next_slot: 0,
            })
        }

        #[cfg(test)]
        pub(crate) fn is_shader_backend(&self) -> bool {
            matches!(self.backend, GpuNv12Backend::Shader(_))
        }

        pub(crate) unsafe fn convert(
            &mut self,
            bgra_tex: &ID3D11Texture2D,
        ) -> Result<ID3D11Texture2D, CaptureError> {
            let slot = self.next_slot;
            self.next_slot = (slot + 1) % GPU_NV12_RING_LEN;

            match &mut self.backend {
                GpuNv12Backend::Shader(shader) => {
                    shader.convert_slot(&self.context, bgra_tex, slot, self.dst_w, self.dst_h)?;
                }
                GpuNv12Backend::VideoProcessor(vp) => {
                    vp.convert_slot(bgra_tex, slot)?;
                }
            }

            // Flush queued GPU commands immediately so the async hardware video encoder engine
            // (AMD VCN / NVENC / QSV) never reads stale or partially written VRAM.
            self.context.Flush();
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
                // Enumeration and device creation use different factories. Recheck the
                // selected index after a hotplug before attaching to it.
                let desc = output.GetDesc().map_err(|_| CaptureError::NoOutputFound)?;
                if !desc.AttachedToDesktop.as_bool()
                    || !utf16_cstr(&desc.DeviceName).eq_ignore_ascii_case(&chosen.output_name)
                {
                    return Err(CaptureError::NoOutputFound);
                }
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
                    // These are duplication failures, not NV12 converter failures.
                    Err(e) if matches!(e.code(), DXGI_ERROR_ACCESS_LOST | DXGI_ERROR_INVALID_CALL) => {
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

                if super::should_skip_unpresented_frame(
                    frame_info.LastPresentTime,
                    frame_info.AccumulatedFrames,
                ) {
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
                // (especially right after DuplicateOutput, where the texture can be uninitialized/black
                // even when AccumulatedFrames > 0).
                if super::should_skip_unpresented_frame(
                    frame_info.LastPresentTime,
                    frame_info.AccumulatedFrames,
                ) {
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

/// Number of NV12 textures in `GpuNv12Converter`'s ring buffer (always > async MFT in-flight depth).
pub const GPU_NV12_RING_LEN: usize = 6;

/// Returns true when DXGI `AcquireNextFrame` delivered an unpresented frame (`LastPresentTime == 0`),
/// which can occur even when `AccumulatedFrames > 0` (e.g. metadata/cursor updates or right after
/// `DuplicateOutput`) and would otherwise read an uninitialized/black desktop surface.
pub fn should_skip_unpresented_frame(last_present_time: i64, _accumulated_frames: u32) -> bool {
    last_present_time == 0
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
                monitor_name: "DELL U2414H".into(),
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
                monitor_name: "PrismDesk2K".into(),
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
        let target = &outputs[1].output_name;
        assert!(select_capture_output_with_target(&outputs[..1], true, Some(target)).is_none());
        assert!(select_capture_output_with_target(&outputs, true, Some(target)).unwrap().is_virtual_display);
        let mut detached = outputs.clone();
        detached[1].attached_to_desktop = false;
        assert!(select_capture_output_with_target(&detached, true, Some(target)).is_none());
        assert!(select_capture_output(&detached[1..], false).is_none());
    }

    #[test]
    fn classifies_gpu_bound_sudovda_virtual_display_vs_physical_monitor() {
        // SudoVDA bound to AMD RX 6700 XT via IOCTL_SET_RENDER_ADAPTER:
        // DXGI reports hardware GPU name, while GDI / PnP / EDID reveal SudoMaker / PrismDesk2K.
        assert!(is_virtual_display_metadata(
            "AMD Radeon RX 6700 XT",
            "SudoMaker Virtual Display Adapter",
            r"MONITOR\SMKD1CE\{4d36e96e-e325-11ce-bfc1-08002be10318}\0003",
            "PrismDesk2K",
        ));
        assert!(is_virtual_display_metadata(
            "AMD Radeon RX 6700 XT",
            "",
            r"MONITOR\SMKD1CE\0003",
            "",
        ));
        assert!(is_virtual_display_metadata(
            "NVIDIA GeForce RTX 4080",
            "",
            "",
            "PrismDesk2K",
        ));
        // Real physical HDMI monitor on the exact same GPU must NOT be classified as virtual
        assert!(!is_virtual_display_metadata(
            "AMD Radeon RX 6700 XT",
            "AMD Radeon RX 6700 XT",
            r"MONITOR\DELA0A4\{4d36e96e-e325-11ce-bfc1-08002be10318}\0002",
            "DELL U2414H",
        ));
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

    #[test]
    fn gpu_nv12_ring_length_and_unpresented_frame_guard_policy() {
        assert!(
            GPU_NV12_RING_LEN >= 6,
            "GPU NV12 ring must be >= 6 slots to avoid async MFT in-flight overwrite races"
        );
        #[cfg(windows)]
        assert_eq!(windows_impl::GPU_NV12_RING_LEN, GPU_NV12_RING_LEN);

        // Must skip ANY frame with LastPresentTime == 0 even if AccumulatedFrames > 0
        assert!(should_skip_unpresented_frame(0, 0));
        assert!(should_skip_unpresented_frame(0, 1));
        assert!(should_skip_unpresented_frame(0, 5));
        // Real presented frames have non-zero QPC LastPresentTime
        assert!(!should_skip_unpresented_frame(123_456, 0));
        assert!(!should_skip_unpresented_frame(123_456, 1));
    }

    #[cfg(windows)]
    #[test]
    fn live_gpu_nv12_converter_ring_and_flush_encodes_30_distinct_frames_cleanly() {
        use crate::encoder::{EncoderConfig, HostVideoCodec, MftHardwareEncoder};
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
            D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, ID3D11Multithread,
        };
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
        use windows::core::Interface;

        let (width, height) = (640u32, 360u32);
        unsafe {
            let mut dev_opt = None;
            let mut ctx_opt = None;
            let res = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev_opt),
                None,
                Some(&mut ctx_opt),
            );
            let (Ok(()), Some(device), Some(context)) = (res, dev_opt, ctx_opt) else {
                // Skip cleanly on headless CI machines without a hardware D3D11 video adapter.
                return;
            };
            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }

            let Ok(mut conv) = windows_impl::GpuNv12Converter::create(
                &device, &context, width, height, width, height, true,
            ) else {
                return;
            };

            let enc_cfg = EncoderConfig {
                codec: HostVideoCodec::H264,
                width,
                height,
                fps: 60,
                bitrate_kbps: 4_000,
                hdr_10bit: false,
                color_range_full: true,
                max_ref_frames: 1,
            };
            let Ok(mut enc) = MftHardwareEncoder::open_with_d3d11(enc_cfg, Some(&device)) else {
                return;
            };
            if !enc.is_d3d11_zero_copy() {
                return;
            }

            let mut distinct_ptrs = std::collections::HashSet::new();
            let mut total_encoded = 0usize;
            for frame_idx in 0..30u32 {
                // Monotonically varying luma solid BGRA texture for each frame
                let v = ((frame_idx * 8) & 0xFF) as u8;
                let mut bgra = vec![0u8; (width * height * 4) as usize];
                for px in bgra.chunks_exact_mut(4) {
                    px[0] = v;
                    px[1] = v;
                    px[2] = v;
                    px[3] = 255;
                }
                let src_desc = D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let init_data = D3D11_SUBRESOURCE_DATA {
                    pSysMem: bgra.as_ptr() as *const std::ffi::c_void,
                    SysMemPitch: width * 4,
                    SysMemSlicePitch: 0,
                };
                let mut bgra_tex_opt = None;
                device
                    .CreateTexture2D(&src_desc, Some(&init_data), Some(&mut bgra_tex_opt))
                    .expect("CreateTexture2D BGRA");
                let bgra_tex = bgra_tex_opt.unwrap();

                let nv12_tex = conv
                    .convert(&bgra_tex)
                    .expect("GpuNv12Converter::convert should succeed");
                distinct_ptrs.insert(nv12_tex.as_raw() as usize);

                let pts_100ns = (frame_idx as i64) * 166_667;
                let frames = enc
                    .encode_d3d11_nv12_all(&nv12_tex, pts_100ns)
                    .expect("encode_d3d11_nv12_all should succeed across 6-slot ring");
                for f in frames {
                    assert!(!f.is_empty(), "encoded Annex-B payload must be non-empty");
                    total_encoded += 1;
                }
            }
            if let Ok(drained) = enc.drain_ready_outputs(std::time::Duration::from_millis(50)) {
                total_encoded += drained.len();
            }

            assert_eq!(
                distinct_ptrs.len(),
                GPU_NV12_RING_LEN,
                "converter must cycle through all {} distinct NV12 ring textures",
                GPU_NV12_RING_LEN
            );
            assert!(
                total_encoded > 0,
                "expected at least one encoded frame from live D3D11 zero-copy pipeline"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn live_gpu_nv12_shader_eliminates_cleartype_aliasing_and_matches_bt709() {
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA,
            D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
        };
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC,
        };

        unsafe {
            let mut dev_opt = None;
            let mut ctx_opt = None;
            let res = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut dev_opt),
                None,
                Some(&mut ctx_opt),
            );
            let (Ok(()), Some(device), Some(context)) = (res, dev_opt, ctx_opt) else {
                return;
            };

            let read_nv12 = |conv: &mut windows_impl::GpuNv12Converter,
                             src_w: u32,
                             src_h: u32,
                             dst_w: u32,
                             dst_h: u32,
                             bgra: &[u8]|
             -> (Vec<u8>, Vec<[u8; 2]>) {
                let src_desc = D3D11_TEXTURE2D_DESC {
                    Width: src_w,
                    Height: src_h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let init = D3D11_SUBRESOURCE_DATA {
                    pSysMem: bgra.as_ptr() as *const std::ffi::c_void,
                    SysMemPitch: src_w * 4,
                    SysMemSlicePitch: 0,
                };
                let mut bgra_tex = None;
                device
                    .CreateTexture2D(&src_desc, Some(&init), Some(&mut bgra_tex))
                    .expect("CreateTexture2D BGRA");
                let nv12_tex = conv
                    .convert(&bgra_tex.unwrap())
                    .expect("GpuNv12Converter::convert");

                let stg_desc = D3D11_TEXTURE2D_DESC {
                    Width: dst_w,
                    Height: dst_h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut stg_tex = None;
                device
                    .CreateTexture2D(&stg_desc, None, Some(&mut stg_tex))
                    .expect("CreateTexture2D staging NV12");
                let stg_tex = stg_tex.unwrap();
                context.CopyResource(&stg_tex, &nv12_tex);

                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                context
                    .Map(&stg_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .expect("Map staging NV12");
                let pitch = mapped.RowPitch as usize;
                let base = mapped.pData as *const u8;
                let mut y_plane = Vec::with_capacity((dst_w * dst_h) as usize);
                for row in 0..dst_h as usize {
                    let s = std::slice::from_raw_parts(base.add(row * pitch), dst_w as usize);
                    y_plane.extend_from_slice(s);
                }
                let mut uv_plane = Vec::with_capacity(((dst_w / 2) * (dst_h / 2)) as usize);
                for row in 0..(dst_h / 2) as usize {
                    let s = std::slice::from_raw_parts(
                        base.add((dst_h as usize + row) * pitch),
                        dst_w as usize,
                    );
                    for pair in s.chunks_exact(2) {
                        uv_plane.push([pair[0], pair[1]]);
                    }
                }
                context.Unmap(&stg_tex, 0);
                (y_plane, uv_plane)
            };

            // 1. Verify shader backend activates and eliminates 2px ClearType aliasing + odd-pixel drops.
            let (w, h) = (64u32, 32u32);
            let mut conv_full = windows_impl::GpuNv12Converter::create(
                &device, &context, w, h, w, h, true,
            )
            .expect("GpuNv12Converter::create full");
            assert!(
                conv_full.is_shader_backend(),
                "expected deterministic D3D11 HLSL shader backend on hardware GPU"
            );

            let mut bgra = vec![128u8; (w * h * 4) as usize];
            for px in bgra.chunks_exact_mut(4) {
                px[3] = 255;
            }
            // Odd column red stripe (x=17) must NOT be dropped (AMD VideoProcessor drops it to 128).
            for y in 0..h as usize {
                let o = (y * w as usize + 17) * 4;
                bgra[o] = 0;
                bgra[o + 1] = 0;
                bgra[o + 2] = 255;
            }
            // Alternating 2px ClearType grating (even=Orange, odd=Blue) at x=36..56 must neutralize to gray.
            for y in 0..h as usize {
                for x in (36..56).step_by(2) {
                    let o0 = (y * w as usize + x) * 4;
                    bgra[o0] = 0;
                    bgra[o0 + 1] = 128;
                    bgra[o0 + 2] = 255;
                    let o1 = o0 + 4;
                    bgra[o1] = 255;
                    bgra[o1 + 1] = 128;
                    bgra[o1 + 2] = 0;
                }
            }
            let (_y_plane, uv_plane) = read_nv12(&mut conv_full, w, h, w, h, &bgra);
            let uv_w = (w / 2) as usize;
            let mid_row = (h / 4) as usize;
            let odd_stripe_uv = uv_plane[mid_row * uv_w + 8]; // covers x=16,17
            assert!(
                odd_stripe_uv[1] >= 165,
                "odd-column red stripe x=17 must contribute to chroma Cr, got UV={odd_stripe_uv:?}"
            );
            for cx in 19..27 {
                let uv = uv_plane[mid_row * uv_w + cx];
                assert!(
                    uv[0].abs_diff(128) <= 1 && uv[1].abs_diff(128) <= 1,
                    "2px ClearType grating at cx={cx} must cancel to neutral (128,128), got {uv:?}"
                );
            }

            // Odd row red stripe (y=17) must NOT be dropped either.
            let mut bgra_row = vec![128u8; (w * h * 4) as usize];
            for px in bgra_row.chunks_exact_mut(4) {
                px[3] = 255;
            }
            for x in 0..w as usize {
                let o = (17 * w as usize + x) * 4;
                bgra_row[o] = 0;
                bgra_row[o + 1] = 0;
                bgra_row[o + 2] = 255;
            }
            let (_y_row, uv_row) = read_nv12(&mut conv_full, w, h, w, h, &bgra_row);
            let odd_row_uv = uv_row[8 * uv_w + 10]; // covers y=16,17
            assert!(
                odd_row_uv[1] >= 185,
                "odd-row red stripe y=17 must contribute 50% to chroma Cr, got UV={odd_row_uv:?}"
            );

            // 2. Verify BT.709 Full & Limited primary color parity with Nv12ScalerScratch.
            let mut conv_lim = windows_impl::GpuNv12Converter::create(
                &device, &context, w, h, w, h, false,
            )
            .expect("GpuNv12Converter::create limited");
            for (full, conv, cases) in [
                (
                    true,
                    &mut conv_full,
                    [
                        ([0u8, 0, 0], (0u8, 128u8, 128u8)),
                        ([255, 255, 255], (255, 128, 128)),
                        ([255, 0, 0], (54, 99, 255)),
                        ([0, 255, 0], (182, 30, 12)),
                        ([0, 0, 255], (18, 255, 116)),
                    ],
                ),
                (
                    false,
                    &mut conv_lim,
                    [
                        ([0u8, 0, 0], (16u8, 128u8, 128u8)),
                        ([255, 255, 255], (235, 128, 128)),
                        ([255, 0, 0], (63, 102, 240)),
                        ([0, 255, 0], (173, 42, 26)),
                        ([0, 0, 255], (32, 240, 118)),
                    ],
                ),
            ] {
                for ([r, g, b], (ey, eu, ev)) in cases {
                    let mut solid = vec![0u8; (w * h * 4) as usize];
                    for px in solid.chunks_exact_mut(4) {
                        px[0] = b;
                        px[1] = g;
                        px[2] = r;
                        px[3] = 255;
                    }
                    let (yp, uvp) = read_nv12(conv, w, h, w, h, &solid);
                    let got_y = yp[(h as usize / 2) * w as usize + (w as usize / 2)];
                    let got_uv = uvp[(h as usize / 4) * uv_w + (uv_w / 2)];
                    assert!(
                        got_y.abs_diff(ey) <= 1
                            && got_uv[0].abs_diff(eu) <= 1
                            && got_uv[1].abs_diff(ev) <= 1,
                        "BT.709 mismatch (full={full}, rgb=[{r},{g},{b}]): got ({got_y},{},{}), expected ({ey},{eu},{ev})",
                        got_uv[0],
                        got_uv[1]
                    );
                }
            }

            // 3. Verify downscaling path (128x64 -> 64x32) produces exact color output.
            let mut conv_scale = windows_impl::GpuNv12Converter::create(
                &device, &context, 128, 64, 64, 32, true,
            )
            .expect("GpuNv12Converter::create scaled");
            let mut solid_green = vec![0u8; 128 * 64 * 4];
            for px in solid_green.chunks_exact_mut(4) {
                px[1] = 255;
                px[3] = 255;
            }
            let (yp, uvp) = read_nv12(&mut conv_scale, 128, 64, 64, 32, &solid_green);
            let got_y = yp[16 * 64 + 32];
            let got_uv = uvp[8 * 32 + 16];
            assert!(
                got_y.abs_diff(182) <= 1 && got_uv[0].abs_diff(30) <= 1 && got_uv[1].abs_diff(12) <= 1,
                "scaled green mismatch: got ({got_y}, {got_uv:?})"
            );
        }
    }
}
