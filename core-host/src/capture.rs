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
        #[cfg(windows)]
        {
            match self.inner.acquire_frame_once_into(timeout_ms, bgra_out) {
                Ok(meta) => Ok(meta),
                Err(CaptureError::AccessLost) => {
                    self.recover_after_desktop_switch()?;
                    self.inner.acquire_frame_once_into(timeout_ms, bgra_out)
                }
                Err(e) => Err(e),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (timeout_ms, bgra_out);
            Err(CaptureError::NoOutputFound)
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
        D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
        DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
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

    pub struct DxgiCapturerInner {
        pub output_info: DxgiOutputInfo,
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        duplication: IDXGIOutputDuplication,
        staging: Option<ID3D11Texture2D>,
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
                .map_err(|e| CaptureError::Dxgi(format!("D3D11CreateDevice: {e}")))?;

                let device = device.ok_or_else(|| {
                    CaptureError::Dxgi("D3D11CreateDevice returned null device".into())
                })?;
                let context = context.ok_or_else(|| {
                    CaptureError::Dxgi("D3D11CreateDevice returned null context".into())
                })?;

                let duplication = output1
                    .DuplicateOutput(&device)
                    .map_err(|e| CaptureError::Dxgi(format!("DuplicateOutput: {e}")))?;

                Ok(Self {
                    output_info: chosen,
                    device,
                    context,
                    duplication,
                    staging: None,
                })
            }
        }

        pub fn acquire_frame_once_into(
            &mut self,
            timeout_ms: u32,
            bgra_out: &mut Vec<u8>,
        ) -> Result<(u32, u32, i64), CaptureError> {
            unsafe {
                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut resource = None;
                match self
                    .duplication
                    .AcquireNextFrame(timeout_ms, &mut frame_info, &mut resource)
                {
                    Ok(()) => {}
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        return Err(CaptureError::Timeout);
                    }
                    Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                        return Err(CaptureError::AccessLost);
                    }
                    Err(e) => {
                        return Err(CaptureError::Dxgi(format!("AcquireNextFrame: {e}")));
                    }
                }

                // Skip pure cursor/metadata updates with no presented desktop image
                // (especially right after DuplicateOutput, where the texture can be uninitialized/black).
                if frame_info.LastPresentTime == 0 && frame_info.AccumulatedFrames == 0 {
                    let _ = self.duplication.ReleaseFrame();
                    return Err(CaptureError::Timeout);
                }

                let res = (|| -> Result<(u32, u32, i64), CaptureError> {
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

                    Ok((desc.Width, desc.Height, frame_info.LastPresentTime))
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
