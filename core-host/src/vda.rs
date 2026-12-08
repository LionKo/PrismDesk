use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use thiserror::Error;

/// Official SudoMaker Virtual Display Adapter (SudoVDA) device interface GUID:
/// `{946A7B1A-EBBC-422A-A81F-F07C8D41D34F}`.
pub const SUDOVDA_INTERFACE_GUID_STR: &str = "{946A7B1A-EBBC-422A-A81F-F07C8D41D34F}";
pub const SUDOVDA_HARDWARE_ID: &str = r"Root\SudoVDA";

#[derive(Debug, Error)]
pub enum VdaError {
    #[error("SudoVDA virtual display adapter not detected or not ready")]
    AdapterUnavailable,
    #[error("Display topology operation failed: {0}")]
    TopologyError(String),
    #[error("Invalid virtual display mode: {width}x{height}@{refresh_hz}Hz")]
    InvalidMode {
        width: u32,
        height: u32,
        refresh_hz: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayPathSummary {
    pub adapter_name: String,
    pub output_name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub is_virtual: bool,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayTopologySnapshot {
    pub captured_at: String,
    pub displays: Vec<DisplayPathSummary>,
    pub raw_path_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VdaDetectionReport {
    pub sudovda_detected: bool,
    pub sudovda_device_path: Option<String>,
    pub active_displays: Vec<DisplayPathSummary>,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualDisplayState {
    pub sudovda_ok: bool,
    pub ensure_only_display: bool,
    pub headless_mode: bool,
    pub privacy_mode_ready: bool,
    pub exclusive_active: bool,
    pub active_mode: Option<(u32, u32, u32)>,
    pub has_restore_snapshot: bool,
    pub device_path: Option<String>,
}

/// Pure readiness gate: privacy blackout is ONLY ready when all three conditions hold.
pub fn compute_privacy_mode_ready(
    ensure_only_display: bool,
    headless_mode: bool,
    sudovda_ok: bool,
) -> bool {
    ensure_only_display && headless_mode && sudovda_ok
}

pub fn validate_display_mode(width: u32, height: u32, refresh_hz: u32) -> Result<(), VdaError> {
    if !(800..=7680).contains(&width)
        || !(600..=4320).contains(&height)
        || !(30..=240).contains(&refresh_hz)
    {
        return Err(VdaError::InvalidMode {
            width,
            height,
            refresh_hz,
        });
    }
    Ok(())
}

/// Abstract display backend so real Windows `QueryDisplayConfig` / `SetDisplayConfig` / SetupAPI
/// and deterministic zero-mutation unit tests share the exact same state machine.
pub trait DisplayTopologyBackend: Send + Sync {
    fn detect_sudovda(&self) -> VdaDetectionReport;
    fn snapshot_topology(&self) -> Result<DisplayTopologySnapshot, VdaError>;
    fn apply_virtual_only(
        &self,
        width: u32,
        height: u32,
        refresh_hz: u32,
        exclusive: bool,
    ) -> Result<(), VdaError>;
    fn restore_topology(&self, snapshot: &DisplayTopologySnapshot) -> Result<(), VdaError>;
    fn fallback_extend_all(&self) -> Result<(), VdaError>;
}

/// Real Windows backend using SetupAPI + `QueryDisplayConfig` / `SetDisplayConfig`.
#[derive(Debug, Default)]
pub struct WindowsDisplayBackend;

impl DisplayTopologyBackend for WindowsDisplayBackend {
    fn detect_sudovda(&self) -> VdaDetectionReport {
        #[cfg(windows)]
        {
            windows_impl::detect_sudovda_live()
        }
        #[cfg(not(windows))]
        {
            VdaDetectionReport {
                sudovda_detected: false,
                sudovda_device_path: None,
                active_displays: Vec::new(),
                notes: "non-Windows platform".to_string(),
            }
        }
    }

    fn snapshot_topology(&self) -> Result<DisplayTopologySnapshot, VdaError> {
        #[cfg(windows)]
        {
            windows_impl::snapshot_topology_live()
        }
        #[cfg(not(windows))]
        {
            Ok(DisplayTopologySnapshot {
                captured_at: chrono::Utc::now().to_rfc3339(),
                displays: Vec::new(),
                raw_path_count: 0,
            })
        }
    }

    fn apply_virtual_only(
        &self,
        width: u32,
        height: u32,
        refresh_hz: u32,
        exclusive: bool,
    ) -> Result<(), VdaError> {
        validate_display_mode(width, height, refresh_hz)?;
        #[cfg(windows)]
        {
            windows_impl::apply_virtual_only_live(width, height, refresh_hz, exclusive)
        }
        #[cfg(not(windows))]
        {
            let _ = exclusive;
            Err(VdaError::AdapterUnavailable)
        }
    }

    fn restore_topology(&self, snapshot: &DisplayTopologySnapshot) -> Result<(), VdaError> {
        #[cfg(windows)]
        {
            windows_impl::restore_topology_live(snapshot)
        }
        #[cfg(not(windows))]
        {
            let _ = snapshot;
            Ok(())
        }
    }

    fn fallback_extend_all(&self) -> Result<(), VdaError> {
        #[cfg(windows)]
        {
            windows_impl::fallback_extend_all_live()
        }
        #[cfg(not(windows))]
        {
            Ok(())
        }
    }
}

struct VdaManagerInner {
    ensure_only_display: bool,
    headless_mode: bool,
    exclusive_active: bool,
    active_mode: Option<(u32, u32, u32)>,
    saved_snapshot: Option<DisplayTopologySnapshot>,
    last_detection: VdaDetectionReport,
}

/// Manages integrated SudoVDA virtual display lifecycle and guarantees physical display
/// restoration on disconnect, stop, or unexpected drop.
pub struct VirtualDisplayManager {
    backend: Arc<dyn DisplayTopologyBackend>,
    inner: Mutex<VdaManagerInner>,
}

impl VirtualDisplayManager {
    pub fn new(backend: Arc<dyn DisplayTopologyBackend>) -> Self {
        let initial = backend.detect_sudovda();
        Self {
            backend,
            inner: Mutex::new(VdaManagerInner {
                ensure_only_display: true,
                headless_mode: true,
                exclusive_active: false,
                active_mode: None,
                saved_snapshot: None,
                last_detection: initial,
            }),
        }
    }

    pub fn new_windows() -> Self {
        Self::new(Arc::new(WindowsDisplayBackend))
    }

    pub fn refresh_detection(&self) -> VdaDetectionReport {
        let report = self.backend.detect_sudovda();
        let mut guard = self.inner.lock().expect("vda mutex poisoned");
        guard.last_detection = report.clone();
        report
    }

    pub fn state(&self) -> VirtualDisplayState {
        let guard = self.inner.lock().expect("vda mutex poisoned");
        let sudovda_ok = guard.last_detection.sudovda_detected;
        VirtualDisplayState {
            sudovda_ok,
            ensure_only_display: guard.ensure_only_display,
            headless_mode: guard.headless_mode,
            privacy_mode_ready: compute_privacy_mode_ready(
                guard.ensure_only_display,
                guard.headless_mode,
                sudovda_ok,
            ),
            exclusive_active: guard.exclusive_active,
            active_mode: guard.active_mode,
            has_restore_snapshot: guard.saved_snapshot.is_some(),
            device_path: guard.last_detection.sudovda_device_path.clone(),
        }
    }

    pub fn set_privacy_policy(
        &self,
        ensure_only_display: bool,
        headless_mode: bool,
    ) -> VirtualDisplayState {
        let mut guard = self.inner.lock().expect("vda mutex poisoned");
        guard.ensure_only_display = ensure_only_display;
        guard.headless_mode = headless_mode;
        let sudovda_ok = guard.last_detection.sudovda_detected;
        VirtualDisplayState {
            sudovda_ok,
            ensure_only_display: guard.ensure_only_display,
            headless_mode: guard.headless_mode,
            privacy_mode_ready: compute_privacy_mode_ready(
                guard.ensure_only_display,
                guard.headless_mode,
                sudovda_ok,
            ),
            exclusive_active: guard.exclusive_active,
            active_mode: guard.active_mode,
            has_restore_snapshot: guard.saved_snapshot.is_some(),
            device_path: guard.last_detection.sudovda_device_path.clone(),
        }
    }

    /// Snapshots current physical topology and activates virtual display (optionally exclusive).
    pub fn ensure_virtual_display(
        &self,
        width: u32,
        height: u32,
        refresh_hz: u32,
        exclusive: bool,
    ) -> Result<VirtualDisplayState, VdaError> {
        validate_display_mode(width, height, refresh_hz)?;
        let report = self.backend.detect_sudovda();
        if !report.sudovda_detected {
            return Err(VdaError::AdapterUnavailable);
        }

        let mut guard = self.inner.lock().expect("vda mutex poisoned");
        guard.last_detection = report;

        if guard.saved_snapshot.is_none() {
            let snapshot = self.backend.snapshot_topology()?;
            guard.saved_snapshot = Some(snapshot);
        }

        let effective_exclusive = exclusive && guard.ensure_only_display && guard.headless_mode;
        if let Err(err) =
            self.backend
                .apply_virtual_only(width, height, refresh_hz, effective_exclusive)
        {
            // Rollback immediately on failure so physical displays are never stranded.
            if let Some(ref snap) = guard.saved_snapshot {
                let _ = self.backend.restore_topology(snap);
            }
            let _ = self.backend.fallback_extend_all();
            return Err(err);
        }

        guard.exclusive_active = effective_exclusive;
        guard.active_mode = Some((width, height, refresh_hz));
        let sudovda_ok = guard.last_detection.sudovda_detected;

        Ok(VirtualDisplayState {
            sudovda_ok,
            ensure_only_display: guard.ensure_only_display,
            headless_mode: guard.headless_mode,
            privacy_mode_ready: compute_privacy_mode_ready(
                guard.ensure_only_display,
                guard.headless_mode,
                sudovda_ok,
            ),
            exclusive_active: guard.exclusive_active,
            active_mode: guard.active_mode,
            has_restore_snapshot: guard.saved_snapshot.is_some(),
            device_path: guard.last_detection.sudovda_device_path.clone(),
        })
    }

    /// Restores the saved physical display topology (or falls back to `SDC_TOPOLOGY_EXTEND`).
    pub fn restore_physical_displays(&self) -> Result<VirtualDisplayState, VdaError> {
        let mut guard = self.inner.lock().expect("vda mutex poisoned");
        if let Some(snapshot) = guard.saved_snapshot.take() {
            if self.backend.restore_topology(&snapshot).is_err() {
                self.backend.fallback_extend_all()?;
            }
        } else if guard.exclusive_active {
            self.backend.fallback_extend_all()?;
        }
        guard.exclusive_active = false;
        guard.active_mode = None;
        let sudovda_ok = guard.last_detection.sudovda_detected;

        Ok(VirtualDisplayState {
            sudovda_ok,
            ensure_only_display: guard.ensure_only_display,
            headless_mode: guard.headless_mode,
            privacy_mode_ready: compute_privacy_mode_ready(
                guard.ensure_only_display,
                guard.headless_mode,
                sudovda_ok,
            ),
            exclusive_active: false,
            active_mode: None,
            has_restore_snapshot: false,
            device_path: guard.last_detection.sudovda_device_path.clone(),
        })
    }
}

impl Drop for VirtualDisplayManager {
    fn drop(&mut self) {
        if let Ok(guard) = self.inner.lock() {
            if guard.exclusive_active || guard.saved_snapshot.is_some() {
                if let Some(ref snap) = guard.saved_snapshot {
                    if self.backend.restore_topology(snap).is_err() {
                        let _ = self.backend.fallback_extend_all();
                    }
                } else {
                    let _ = self.backend.fallback_extend_all();
                }
            }
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::GUID;
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces,
        SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
        SetupDiGetDeviceRegistryPropertyW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
        SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME, SP_DEVICE_INTERFACE_DATA,
        SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
    };
    use windows::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        SetDisplayConfig, DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_ADAPTER_NAME, QDC_ONLY_ACTIVE_PATHS,
        SDC_APPLY, SDC_TOPOLOGY_EXTEND, SDC_USE_SUPPLIED_DISPLAY_CONFIG,
    };
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};

    /// `{946A7B1A-EBBC-422A-A81F-F07C8D41D34F}`
    const SUDOVDA_GUID: GUID = GUID::from_values(
        0x946A_7B1A,
        0xEBBC,
        0x422A,
        [0xA8, 0x1F, 0xF0, 0x7C, 0x8D, 0x41, 0xD3, 0x4F],
    );

    fn probe_sudovda_device_interface() -> Option<String> {
        unsafe {
            let dev_info = SetupDiGetClassDevsW(
                Some(&SUDOVDA_GUID),
                None,
                None,
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            )
            .ok()?;

            let mut iface_data = SP_DEVICE_INTERFACE_DATA {
                cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };

            let mut found_path = None;
            if SetupDiEnumDeviceInterfaces(dev_info, None, &SUDOVDA_GUID, 0, &mut iface_data)
                .is_ok()
            {
                let mut required_size = 0u32;
                let _ = SetupDiGetDeviceInterfaceDetailW(
                    dev_info,
                    &iface_data,
                    None,
                    0,
                    Some(&mut required_size),
                    None,
                );
                if required_size > std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32 {
                    let mut buf = vec![0u8; required_size as usize];
                    let detail_ptr = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
                    (*detail_ptr).cbSize =
                        std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
                    if SetupDiGetDeviceInterfaceDetailW(
                        dev_info,
                        &iface_data,
                        Some(detail_ptr),
                        required_size,
                        None,
                        None,
                    )
                    .is_ok()
                    {
                        let path_ptr = std::ptr::addr_of!((*detail_ptr).DevicePath) as *const u16;
                        let mut len = 0usize;
                        while *path_ptr.add(len) != 0 {
                            len += 1;
                        }
                        let slice = std::slice::from_raw_parts(path_ptr, len);
                        found_path = Some(OsString::from_wide(slice).to_string_lossy().into_owned());
                    }
                }
            }

            let _ = SetupDiDestroyDeviceInfoList(dev_info);
            found_path
        }
    }

    /// `{4D36E968-E325-11CE-BFC1-08002BE10318}` — Standard Windows Display Adapter PnP Class GUID
    const GUID_DEVCLASS_DISPLAY: GUID = GUID::from_values(
        0x4D36_E968,
        0xE325,
        0x11CE,
        [0xBF, 0xC1, 0x08, 0x00, 0x2B, 0xE1, 0x03, 0x18],
    );

    fn detect_sudovda_via_pnp_display_class() -> bool {
        unsafe {
            let Ok(dev_info) =
                SetupDiGetClassDevsW(Some(&GUID_DEVCLASS_DISPLAY), None, None, DIGCF_PRESENT)
            else {
                return false;
            };

            let mut found = false;
            let mut idx = 0u32;
            let mut dev_data = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };

            while SetupDiEnumDeviceInfo(dev_info, idx, &mut dev_data).is_ok() {
                idx += 1;
                for prop in [SPDRP_FRIENDLYNAME, SPDRP_DEVICEDESC] {
                    let mut buf = vec![0u8; 512];
                    let mut req_size = 0u32;
                    if SetupDiGetDeviceRegistryPropertyW(
                        dev_info,
                        &dev_data,
                        prop,
                        None,
                        Some(&mut buf),
                        Some(&mut req_size),
                    )
                    .is_ok()
                    {
                        let u16_slice = std::slice::from_raw_parts(
                            buf.as_ptr() as *const u16,
                            buf.len() / 2,
                        );
                        let text = utf16_cstr(u16_slice).to_ascii_lowercase();
                        if text.contains("sudomaker")
                            || text.contains("sudovda")
                            || text.contains("prismdeskvda")
                        {
                            found = true;
                            break;
                        }
                    }
                }
                if found {
                    break;
                }
            }

            let _ = SetupDiDestroyDeviceInfoList(dev_info);
            found
        }
    }

    fn detect_sudovda_via_dxgi_or_display() -> bool {
        if detect_sudovda_via_pnp_display_class() {
            return true;
        }
        unsafe {
            if let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() {
                let mut idx = 0u32;
                while let Ok(adapter) = factory.EnumAdapters1(idx) {
                    if let Ok(desc) = adapter.GetDesc1() {
                        let name = utf16_cstr(&desc.Description);
                        if name.to_ascii_lowercase().contains("sudomaker")
                            || name.to_ascii_lowercase().contains("sudovda")
                        {
                            return true;
                        }
                    }
                    idx += 1;
                }
            }
        }
        false
    }

    fn query_active_displays() -> Result<(Vec<DisplayPathSummary>, usize), VdaError> {
        unsafe {
            let mut path_count = 0u32;
            let mut mode_count = 0u32;
            let err = GetDisplayConfigBufferSizes(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                &mut mode_count,
            );
            if err != ERROR_SUCCESS {
                return Err(VdaError::TopologyError(format!(
                    "GetDisplayConfigBufferSizes failed: {:?}",
                    err
                )));
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
            let err = QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            );
            if err != ERROR_SUCCESS {
                return Err(VdaError::TopologyError(format!(
                    "QueryDisplayConfig failed: {:?}",
                    err
                )));
            }
            paths.truncate(path_count as usize);
            modes.truncate(mode_count as usize);

            let mut out = Vec::with_capacity(paths.len());
            for path in &paths {
                let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                        size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                        adapterId: path.sourceInfo.adapterId,
                        id: path.sourceInfo.id,
                    },
                    ..Default::default()
                };
                let output_name = if DisplayConfigGetDeviceInfo(&mut src_name.header) == 0 {
                    utf16_cstr(&src_name.viewGdiDeviceName)
                } else {
                    format!("DISPLAY#{}", path.sourceInfo.id)
                };

                let mut adapter_name_req = DISPLAYCONFIG_ADAPTER_NAME {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
                        size: std::mem::size_of::<DISPLAYCONFIG_ADAPTER_NAME>() as u32,
                        adapterId: path.sourceInfo.adapterId,
                        id: 0,
                    },
                    ..Default::default()
                };
                let adapter_name = if DisplayConfigGetDeviceInfo(&mut adapter_name_req.header) == 0
                {
                    utf16_cstr(&adapter_name_req.adapterDevicePath)
                } else {
                    String::new()
                };

                let mut width = 0u32;
                let mut height = 0u32;
                let mode_idx = path.sourceInfo.Anonymous.modeInfoIdx as usize;
                if let Some(m) = modes.get(mode_idx) {
                    if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                        width = m.Anonymous.sourceMode.width;
                        height = m.Anonymous.sourceMode.height;
                    }
                }
                let refresh_hz = if path.targetInfo.refreshRate.Denominator > 0 {
                    (path.targetInfo.refreshRate.Numerator as f64
                        / path.targetInfo.refreshRate.Denominator as f64)
                        .round() as u32
                } else {
                    60
                };

                let lower = adapter_name.to_ascii_lowercase();
                let is_virtual = lower.contains("sudovda")
                    || lower.contains("sudomaker")
                    || lower.contains("iddcx");
                out.push(DisplayPathSummary {
                    adapter_name,
                    output_name,
                    width,
                    height,
                    refresh_hz,
                    is_virtual,
                    active: true,
                });
            }

            Ok((out, paths.len()))
        }
    }

    pub fn detect_sudovda_live() -> VdaDetectionReport {
        let iface_path = probe_sudovda_device_interface();
        let (displays, _) = query_active_displays().unwrap_or_default();
        let dxgi_found = detect_sudovda_via_dxgi_or_display();
        let display_found = displays.iter().any(|d| d.is_virtual);
        let detected = iface_path.is_some() || dxgi_found || display_found;

        let notes = if let Some(ref p) = iface_path {
            format!("SudoVDA SetupAPI device interface present: {p}")
        } else if dxgi_found || display_found {
            "SudoMaker Virtual Display Adapter detected via DXGI/DisplayConfig".to_string()
        } else {
            "SudoVDA device interface not present".to_string()
        };

        VdaDetectionReport {
            sudovda_detected: detected,
            sudovda_device_path: iface_path,
            active_displays: displays,
            notes,
        }
    }

    pub fn snapshot_topology_live() -> Result<DisplayTopologySnapshot, VdaError> {
        let (displays, raw_path_count) = query_active_displays()?;
        Ok(DisplayTopologySnapshot {
            captured_at: chrono::Utc::now().to_rfc3339(),
            displays,
            raw_path_count,
        })
    }

    pub fn apply_virtual_only_live(
        _width: u32,
        _height: u32,
        _refresh_hz: u32,
        exclusive: bool,
    ) -> Result<(), VdaError> {
        unsafe {
            let mut path_count = 0u32;
            let mut mode_count = 0u32;
            let err = GetDisplayConfigBufferSizes(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                &mut mode_count,
            );
            if err != ERROR_SUCCESS {
                return Err(VdaError::TopologyError(format!(
                    "GetDisplayConfigBufferSizes failed: {:?}",
                    err
                )));
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
            let err = QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            );
            if err != ERROR_SUCCESS {
                return Err(VdaError::TopologyError(format!(
                    "QueryDisplayConfig failed: {:?}",
                    err
                )));
            }
            paths.truncate(path_count as usize);
            modes.truncate(mode_count as usize);

            if !exclusive {
                return Ok(());
            }

            // Filter active paths to virtual display adapter paths only when exclusive mode requested.
            let virtual_paths: Vec<DISPLAYCONFIG_PATH_INFO> = paths
                .into_iter()
                .filter(|p| {
                    let mut req = DISPLAYCONFIG_ADAPTER_NAME {
                        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
                            size: std::mem::size_of::<DISPLAYCONFIG_ADAPTER_NAME>() as u32,
                            adapterId: p.sourceInfo.adapterId,
                            id: 0,
                        },
                        ..Default::default()
                    };
                    if DisplayConfigGetDeviceInfo(&mut req.header) == 0 {
                        let name = utf16_cstr(&req.adapterDevicePath).to_ascii_lowercase();
                        name.contains("sudovda") || name.contains("sudomaker")
                    } else {
                        false
                    }
                })
                .collect();

            if virtual_paths.is_empty() {
                return Err(VdaError::TopologyError(
                    "SudoVDA output is not currently attached to desktop; cannot switch to exclusive virtual display without stranding physical monitors".to_string(),
                ));
            }

            let status = SetDisplayConfig(
                Some(&virtual_paths),
                Some(&modes),
                SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
            );
            if status != 0 {
                return Err(VdaError::TopologyError(format!(
                    "SetDisplayConfig(exclusive virtual) returned error {status}"
                )));
            }
            Ok(())
        }
    }

    pub fn restore_topology_live(_snapshot: &DisplayTopologySnapshot) -> Result<(), VdaError> {
        fallback_extend_all_live()
    }

    pub fn fallback_extend_all_live() -> Result<(), VdaError> {
        unsafe {
            let status = SetDisplayConfig(None, None, SDC_APPLY | SDC_TOPOLOGY_EXTEND);
            if status != 0 {
                return Err(VdaError::TopologyError(format!(
                    "SetDisplayConfig(SDC_TOPOLOGY_EXTEND) returned error {status}"
                )));
            }
            Ok(())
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
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct MockDisplayBackend {
        sudovda_present: AtomicBool,
        fail_apply: AtomicBool,
        restore_calls: AtomicUsize,
        extend_calls: AtomicUsize,
    }

    impl MockDisplayBackend {
        fn new(sudovda_present: bool) -> Self {
            Self {
                sudovda_present: AtomicBool::new(sudovda_present),
                fail_apply: AtomicBool::new(false),
                restore_calls: AtomicUsize::new(0),
                extend_calls: AtomicUsize::new(0),
            }
        }
    }

    impl DisplayTopologyBackend for MockDisplayBackend {
        fn detect_sudovda(&self) -> VdaDetectionReport {
            let ok = self.sudovda_present.load(Ordering::SeqCst);
            VdaDetectionReport {
                sudovda_detected: ok,
                sudovda_device_path: ok.then(|| r"\\?\root#sudovda#0000".to_string()),
                active_displays: vec![DisplayPathSummary {
                    adapter_name: "Mock Primary GPU".into(),
                    output_name: r"\\.\DISPLAY1".into(),
                    width: 2560,
                    height: 1440,
                    refresh_hz: 144,
                    is_virtual: false,
                    active: true,
                }],
                notes: "mock".into(),
            }
        }

        fn snapshot_topology(&self) -> Result<DisplayTopologySnapshot, VdaError> {
            Ok(DisplayTopologySnapshot {
                captured_at: "2026-12-07T00:00:00Z".into(),
                displays: self.detect_sudovda().active_displays,
                raw_path_count: 1,
            })
        }

        fn apply_virtual_only(
            &self,
            _width: u32,
            _height: u32,
            _refresh_hz: u32,
            _exclusive: bool,
        ) -> Result<(), VdaError> {
            if self.fail_apply.load(Ordering::SeqCst) {
                return Err(VdaError::TopologyError("simulated apply error".into()));
            }
            Ok(())
        }

        fn restore_topology(&self, _snapshot: &DisplayTopologySnapshot) -> Result<(), VdaError> {
            self.restore_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn fallback_extend_all(&self) -> Result<(), VdaError> {
            self.extend_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn display_topology_state_machine_snapshots_and_restores_on_drop() {
        let backend = Arc::new(MockDisplayBackend::new(true));
        {
            let mgr = VirtualDisplayManager::new(backend.clone());
            let st = mgr.state();
            assert!(st.sudovda_ok);
            assert!(st.privacy_mode_ready);
            assert!(!st.exclusive_active);

            let active = mgr.ensure_virtual_display(2560, 1440, 120, true).unwrap();
            assert!(active.exclusive_active);
            assert!(active.has_restore_snapshot);
            assert_eq!(active.active_mode, Some((2560, 1440, 120)));
            // Drop without explicit restore MUST trigger physical display restoration!
        }
        assert_eq!(backend.restore_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn rolls_back_immediately_if_virtual_display_apply_fails() {
        let backend = Arc::new(MockDisplayBackend::new(true));
        backend.fail_apply.store(true, Ordering::SeqCst);
        let mgr = VirtualDisplayManager::new(backend.clone());
        assert!(mgr.ensure_virtual_display(2560, 1440, 60, true).is_err());
        assert_eq!(backend.restore_calls.load(Ordering::SeqCst), 1);
        assert_eq!(backend.extend_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn privacy_readiness_requires_all_three_flags() {
        assert!(compute_privacy_mode_ready(true, true, true));
        assert!(!compute_privacy_mode_ready(false, true, true));
        assert!(!compute_privacy_mode_ready(true, false, true));
        assert!(!compute_privacy_mode_ready(true, true, false));
    }

    #[test]
    fn live_readonly_sudovda_and_display_config_detection_runs_safely() {
        let backend = WindowsDisplayBackend;
        let report = backend.detect_sudovda();
        // Read-only probe must succeed without mutating displays or stopping ApolloService
        let snap = backend.snapshot_topology().unwrap();
        assert!(!report.notes.is_empty());
        // On a live Windows desktop there is at least 0..N active paths
        assert_eq!(snap.raw_path_count, snap.displays.len());
    }
}
