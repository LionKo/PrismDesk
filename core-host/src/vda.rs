use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use thiserror::Error;

/// Official SudoMaker Virtual Display Adapter (SudoVDA 0.2.x) device interface GUID:
/// `{E5BCC234-1E0C-418A-A0D4-EF8B7501414D}`.
pub const SUDOVDA_INTERFACE_GUID_STR: &str = "{E5BCC234-1E0C-418A-A0D4-EF8B7501414D}";
pub const SUDOVDA_HARDWARE_ID: &str = r"root\sudomaker\sudovda";
/// Maximum user-added extended virtual displays alongside the primary display (up to 4 total).
pub const MAX_EXTRA_VIRTUAL_DISPLAYS: usize = 3;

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
    fn active_virtual_output_name(&self) -> Option<String> {
        None
    }
    fn add_extra_virtual_display(
        &self,
        width: u32,
        height: u32,
        refresh_hz: u32,
    ) -> Result<String, VdaError> {
        let _ = (width, height, refresh_hz);
        Err(VdaError::AdapterUnavailable)
    }
    fn remove_extra_virtual_display(
        &self,
        output_name: Option<&str>,
    ) -> Result<Option<String>, VdaError> {
        let _ = output_name;
        Ok(None)
    }
    fn extra_virtual_output_names(&self) -> Vec<String> {
        Vec::new()
    }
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

    fn active_virtual_output_name(&self) -> Option<String> {
        #[cfg(windows)]
        {
            windows_impl::active_virtual_output_name_live()
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    fn add_extra_virtual_display(
        &self,
        width: u32,
        height: u32,
        refresh_hz: u32,
    ) -> Result<String, VdaError> {
        validate_display_mode(width, height, refresh_hz)?;
        #[cfg(windows)]
        {
            windows_impl::add_extra_virtual_display_live(width, height, refresh_hz)
        }
        #[cfg(not(windows))]
        {
            let _ = (width, height, refresh_hz);
            Err(VdaError::AdapterUnavailable)
        }
    }

    fn remove_extra_virtual_display(
        &self,
        output_name: Option<&str>,
    ) -> Result<Option<String>, VdaError> {
        #[cfg(windows)]
        {
            windows_impl::remove_extra_virtual_display_live(output_name)
        }
        #[cfg(not(windows))]
        {
            let _ = output_name;
            Ok(None)
        }
    }

    fn extra_virtual_output_names(&self) -> Vec<String> {
        #[cfg(windows)]
        {
            windows_impl::extra_virtual_output_names_live()
        }
        #[cfg(not(windows))]
        {
            Vec::new()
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

    pub fn active_virtual_output_name(&self) -> Option<String> {
        self.backend.active_virtual_output_name()
    }

    /// Returns GDI output names (`\\.\DISPLAYxx`) of user-added extra virtual extended displays.
    pub fn extra_virtual_output_names(&self) -> Vec<String> {
        self.backend.extra_virtual_output_names()
    }

    /// Dynamically attaches an additional SudoVDA virtual extended display without re-enabling
    /// detached physical monitors (up to `MAX_EXTRA_VIRTUAL_DISPLAYS`).
    pub fn add_extra_virtual_display(
        &self,
        width: u32,
        height: u32,
        refresh_hz: u32,
    ) -> Result<String, VdaError> {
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
        if self.backend.extra_virtual_output_names().len() >= MAX_EXTRA_VIRTUAL_DISPLAYS {
            return Err(VdaError::TopologyError(format!(
                "已达到虚拟扩展屏上限（最多新增 {MAX_EXTRA_VIRTUAL_DISPLAYS} 块）"
            )));
        }
        self.backend
            .add_extra_virtual_display(width, height, refresh_hz)
    }

    /// Removes a specific user-added extra virtual extended display (or the most recently added one
    /// when `output_name` is `None`). Returns the removed output's GDI name if any was removed.
    pub fn remove_extra_virtual_display(
        &self,
        output_name: Option<&str>,
    ) -> Result<Option<String>, VdaError> {
        let _guard = self.inner.lock().expect("vda mutex poisoned");
        self.backend.remove_extra_virtual_display(output_name)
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

        let effective_exclusive = exclusive && guard.ensure_only_display && guard.headless_mode;
        // Idempotent fast-path: if the primary virtual display is already active at the exact
        // requested mode and exclusivity, keep it (and any user-added extra virtual displays) intact.
        if guard.exclusive_active == effective_exclusive
            && guard.active_mode == Some((width, height, refresh_hz))
            && self.backend.active_virtual_output_name().is_some()
        {
            let sudovda_ok = guard.last_detection.sudovda_detected;
            return Ok(VirtualDisplayState {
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
            });
        }

        if guard.saved_snapshot.is_none() {
            let snapshot = self.backend.snapshot_topology()?;
            guard.saved_snapshot = Some(snapshot);
        }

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
pub(crate) use windows_impl::{is_exclusive_virtual_output, refresh_exclusive_virtual_display};

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};
    use windows::core::{GUID, PCWSTR};
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces,
        SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
        SetupDiGetDeviceRegistryPropertyW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
        SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME, SP_DEVICE_INTERFACE_DATA,
        SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
    };
    use windows::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        SetDisplayConfig, DISPLAYCONFIG_ADAPTER_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS, SDC_ALLOW_CHANGES, SDC_APPLY,
        SDC_TOPOLOGY_EXTEND, SDC_USE_SUPPLIED_DISPLAY_CONFIG,
    };
    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, LUID};
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    use windows::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_UPDATEREGISTRY, DEVMODEW,
        DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH,
        ENUM_CURRENT_SETTINGS,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;

    const IOCTL_ADD_VIRTUAL_DISPLAY: u32 = 0x0022_2000;
    const IOCTL_REMOVE_VIRTUAL_DISPLAY: u32 = 0x0022_2004;
    const IOCTL_SET_RENDER_ADAPTER: u32 = 0x0022_2008;
    const IOCTL_GET_WATCHDOG: u32 = 0x0022_200C;
    const IOCTL_DRIVER_PING: u32 = 0x0022_2220;
    const IOCTL_GET_PROTOCOL_VERSION: u32 = 0x0022_23FC;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SudoVdaProtocolVersion {
        major: u8,
        minor: u8,
        incremental: u8,
        test_build: u8,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct VirtualDisplayAddParams {
        width: u32,
        height: u32,
        refresh_rate: u32,
        monitor_guid: GUID,
        device_name: [u8; 14],
        serial_number: [u8; 14],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct VirtualDisplayRemoveParams {
        monitor_guid: GUID,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtualDisplayAddOut {
        adapter_luid: LUID,
        target_id: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct VirtualDisplaySetRenderAdapterParams {
        adapter_luid: LUID,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtualDisplayGetWatchdogOut {
        timeout: u32,
        countdown: u32,
    }

    #[derive(Clone)]
    struct ActiveVirtualMonitor {
        target: VirtualDisplayAddOut,
        slot: u8,
        monitor_guid: GUID,
        output_name: String,
    }

    struct ActiveSudoVdaSession {
        handle_raw: usize,
        monitors: Vec<ActiveVirtualMonitor>,
        ping_stop: Arc<AtomicBool>,
        ping_thread: Option<JoinHandle<()>>,
    }

    struct RawDisplayConfigSnapshot {
        captured_at: String,
        paths: Vec<DISPLAYCONFIG_PATH_INFO>,
        modes: Vec<DISPLAYCONFIG_MODE_INFO>,
    }

    static SAVED_RAW_TOPOLOGY: Mutex<Option<RawDisplayConfigSnapshot>> = Mutex::new(None);
    static ACTIVE_SUDOVDA: Mutex<Option<ActiveSudoVdaSession>> = Mutex::new(None);

    /// Official SudoVDA 0.2.x device interface GUID `{E5BCC234-1E0C-418A-A0D4-EF8B7501414D}`
    const SUDOVDA_GUID: GUID = GUID::from_values(
        0xE5BC_C234,
        0x1E0C,
        0x418A,
        [0xA0, 0xD4, 0xEF, 0x8B, 0x75, 0x01, 0x41, 0x4D],
    );

    /// Legacy SudoVDA interface GUID `{946A7B1A-EBBC-422A-A81F-F07C8D41D34F}`
    const SUDOVDA_LEGACY_GUID: GUID = GUID::from_values(
        0x946A_7B1A,
        0xEBBC,
        0x422A,
        [0xA8, 0x1F, 0xF0, 0x7C, 0x8D, 0x41, 0xD3, 0x4F],
    );

    /// Deterministic Monitor GUID per virtual display slot (`0` = primary, `1..=3` = extra extended).
    fn virtual_display_guid_for_slot(slot: u8) -> GUID {
        GUID::from_values(
            0x5052_4953,
            0x4D44,
            0x4553,
            [0x4B, 0x32, 0x4B, 0x56, 0x44, 0x41, 0x00, slot.saturating_add(1)],
        )
    }

    pub fn active_virtual_output_name_live() -> Option<String> {
        ACTIVE_SUDOVDA.lock().ok().and_then(|slot| {
            slot.as_ref().and_then(|s| {
                s.monitors
                    .iter()
                    .find(|m| m.slot == 0)
                    .or_else(|| s.monitors.first())
                    .map(|m| m.output_name.clone())
            })
        })
    }

    pub fn extra_virtual_output_names_live() -> Vec<String> {
        ACTIVE_SUDOVDA
            .lock()
            .ok()
            .and_then(|slot| {
                slot.as_ref().map(|s| {
                    s.monitors
                        .iter()
                        .filter(|m| m.slot > 0)
                        .map(|m| m.output_name.clone())
                        .collect()
                })
            })
            .unwrap_or_default()
    }

    fn probe_device_interface_for_guid(guid: &GUID) -> Option<String> {
        unsafe {
            let dev_info = SetupDiGetClassDevsW(
                Some(guid),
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
            if SetupDiEnumDeviceInterfaces(dev_info, None, guid, 0, &mut iface_data).is_ok() {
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

    fn probe_sudovda_device_interface() -> Option<String> {
        probe_device_interface_for_guid(&SUDOVDA_GUID)
            .or_else(|| probe_device_interface_for_guid(&SUDOVDA_LEGACY_GUID))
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

    fn query_raw_active_config(
    ) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>), VdaError> {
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
            Ok((paths, modes))
        }
    }

    pub fn snapshot_topology_live() -> Result<DisplayTopologySnapshot, VdaError> {
        let (displays, raw_path_count) = query_active_displays()?;
        let captured_at = chrono::Utc::now().to_rfc3339();
        if let Ok((paths, modes)) = query_raw_active_config() {
            if let Ok(mut slot) = SAVED_RAW_TOPOLOGY.lock() {
                *slot = Some(RawDisplayConfigSnapshot {
                    captured_at: captured_at.clone(),
                    paths,
                    modes,
                });
            }
        }
        Ok(DisplayTopologySnapshot {
            captured_at,
            displays,
            raw_path_count,
        })
    }

    fn find_primary_hardware_gpu_luid() -> Option<LUID> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            let mut idx = 0u32;
            while let Ok(adapter) = factory.EnumAdapters1(idx) {
                idx += 1;
                if let Ok(desc) = adapter.GetDesc1() {
                    let name = utf16_cstr(&desc.Description).to_ascii_lowercase();
                    if name.contains("basic render")
                        || name.contains("sudomaker")
                        || name.contains("sudovda")
                        || name.contains("virtual")
                    {
                        continue;
                    }
                    return Some(desc.AdapterLuid);
                }
            }
            None
        }
    }

    fn resolve_added_display_gdi_name(add_out: &VirtualDisplayAddOut) -> Option<String> {
        let (paths, _modes) = query_raw_active_config().ok()?;
        let matched = paths.iter().find(|p| p.targetInfo.id == add_out.target_id)?;
        unsafe {
            let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: matched.sourceInfo.adapterId,
                    id: matched.sourceInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut src_name.header) == 0 {
                let name = utf16_cstr(&src_name.viewGdiDeviceName);
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
        None
    }

    fn ensure_gdi_display_mode(device_name: &str, width: u32, height: u32, refresh_hz: u32) {
        unsafe {
            let wide: Vec<u16> = device_name
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut cur = DEVMODEW {
                dmSize: std::mem::size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            if EnumDisplaySettingsW(PCWSTR(wide.as_ptr()), ENUM_CURRENT_SETTINGS, &mut cur)
                .as_bool()
                && cur.dmPelsWidth == width
                && cur.dmPelsHeight == height
                && cur.dmDisplayFrequency == refresh_hz
            {
                return;
            }
            let mut dm = cur;
            dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            dm.dmPelsWidth = width;
            dm.dmPelsHeight = height;
            dm.dmDisplayFrequency = refresh_hz;
            dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
            let status =
                ChangeDisplaySettingsExW(PCWSTR(wide.as_ptr()), Some(&dm), None, CDS_UPDATEREGISTRY, None);
            if status != DISP_CHANGE_SUCCESSFUL {
                dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT;
                let _ = ChangeDisplaySettingsExW(
                    PCWSTR(wide.as_ptr()),
                    Some(&dm),
                    None,
                    CDS_UPDATEREGISTRY,
                    None,
                );
            }
        }
    }

    unsafe fn remove_single_virtual_monitor(handle: HANDLE, monitor_guid: GUID) {
        let remove = VirtualDisplayRemoveParams { monitor_guid };
        let mut bytes_ret = 0u32;
        let _ = DeviceIoControl(
            handle,
            IOCTL_REMOVE_VIRTUAL_DISPLAY,
            Some(&remove as *const _ as *const _),
            std::mem::size_of::<VirtualDisplayRemoveParams>() as u32,
            None,
            0,
            Some(&mut bytes_ret),
            None,
        );
    }

    fn teardown_active_sudovda_session() {
        let taken = ACTIVE_SUDOVDA.lock().ok().and_then(|mut slot| slot.take());
        let Some(mut sess) = taken else {
            return;
        };
        sess.ping_stop.store(true, Ordering::Release);
        if let Some(th) = sess.ping_thread.take() {
            let _ = th.join();
        }
        unsafe {
            let handle = HANDLE(sess.handle_raw as *mut _);
            // Remove extra extended virtual displays first, then the primary virtual display.
            for mon in sess.monitors.iter().rev() {
                remove_single_virtual_monitor(handle, mon.monitor_guid);
            }
            let _ = CloseHandle(handle);
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    unsafe fn open_sudovda_session_handle() -> Result<(HANDLE, Arc<AtomicBool>, Option<JoinHandle<()>>), VdaError> {
        let device_path = probe_device_interface_for_guid(&SUDOVDA_GUID)
            .ok_or(VdaError::AdapterUnavailable)?;
        let wide_path: Vec<u16> = device_path
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let handle = CreateFileW(
            PCWSTR(wide_path.as_ptr()),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .map_err(|e| VdaError::TopologyError(format!("Open SudoVDA device failed: {e}")))?;

        // 1. Verify protocol compatibility (0.2.x)
        let mut proto = SudoVdaProtocolVersion::default();
        let mut ret = 0u32;
        if DeviceIoControl(
            handle,
            IOCTL_GET_PROTOCOL_VERSION,
            None,
            0,
            Some(&mut proto as *mut _ as *mut _),
            std::mem::size_of::<SudoVdaProtocolVersion>() as u32,
            Some(&mut ret),
            None,
        )
        .is_err()
            || proto.major != 0
            || proto.minor < 2
        {
            let _ = CloseHandle(handle);
            return Err(VdaError::TopologyError(format!(
                "Incompatible SudoVDA protocol version {}.{}.{}",
                proto.major, proto.minor, proto.incremental
            )));
        }

        // 2. Bind SudoVDA render adapter to primary hardware GPU LUID (best-effort)
        if let Some(gpu_luid) = find_primary_hardware_gpu_luid() {
            let set_adapter = VirtualDisplaySetRenderAdapterParams {
                adapter_luid: gpu_luid,
            };
            let mut r = 0u32;
            let _ = DeviceIoControl(
                handle,
                IOCTL_SET_RENDER_ADAPTER,
                Some(&set_adapter as *const _ as *const _),
                std::mem::size_of::<VirtualDisplaySetRenderAdapterParams>() as u32,
                None,
                0,
                Some(&mut r),
                None,
            );
        }

        // 3. Query watchdog timeout and start keepalive ping thread
        let mut wd = VirtualDisplayGetWatchdogOut::default();
        let mut wd_ret = 0u32;
        let _ = DeviceIoControl(
            handle,
            IOCTL_GET_WATCHDOG,
            None,
            0,
            Some(&mut wd as *mut _ as *mut _),
            std::mem::size_of::<VirtualDisplayGetWatchdogOut>() as u32,
            Some(&mut wd_ret),
            None,
        );
        let ping_interval_ms = if wd.timeout > 0 {
            ((wd.timeout as u64) * 1000 / 3).clamp(400, 3000)
        } else {
            1000
        };
        let ping_stop = Arc::new(AtomicBool::new(false));
        let ping_stop_bg = ping_stop.clone();
        let handle_raw = handle.0 as usize;
        let ping_thread = std::thread::Builder::new()
            .name("prismdesk-sudovda-ping".to_string())
            .spawn(move || {
                let h = HANDLE(handle_raw as *mut _);
                while !ping_stop_bg.load(Ordering::Acquire) {
                    let mut br = 0u32;
                    let _ = DeviceIoControl(
                        h,
                        IOCTL_DRIVER_PING,
                        None,
                        0,
                        None,
                        0,
                        Some(&mut br),
                        None,
                    );
                    let deadline = Instant::now() + Duration::from_millis(ping_interval_ms);
                    while Instant::now() < deadline && !ping_stop_bg.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            })
            .ok();

        Ok((handle, ping_stop, ping_thread))
    }

    unsafe fn attach_virtual_monitor_on_handle(
        handle: HANDLE,
        slot: u8,
        width: u32,
        height: u32,
        refresh_hz: u32,
    ) -> Result<(ActiveVirtualMonitor, VirtualDisplayAddOut), VdaError> {
        let monitor_guid = virtual_display_guid_for_slot(slot);
        let mut dev_name = [0u8; 14];
        let label_str = if slot == 0 {
            "PrismDesk2K".to_string()
        } else {
            format!("PrismDeskExt{}", slot + 1)
        };
        let label_bytes = label_str.as_bytes();
        let n_lbl = label_bytes.len().min(dev_name.len());
        dev_name[..n_lbl].copy_from_slice(&label_bytes[..n_lbl]);

        let mut serial = [0u8; 14];
        let ser_str = format!("PRISMDESK{:03}", slot + 1);
        let ser_bytes = ser_str.as_bytes();
        let n_ser = ser_bytes.len().min(serial.len());
        serial[..n_ser].copy_from_slice(&ser_bytes[..n_ser]);

        let add_params = VirtualDisplayAddParams {
            width,
            height,
            refresh_rate: refresh_hz.max(30),
            monitor_guid,
            device_name: dev_name,
            serial_number: serial,
        };
        let mut add_out = VirtualDisplayAddOut::default();
        let mut add_ret = 0u32;
        if let Err(e) = DeviceIoControl(
            handle,
            IOCTL_ADD_VIRTUAL_DISPLAY,
            Some(&add_params as *const _ as *const _),
            std::mem::size_of::<VirtualDisplayAddParams>() as u32,
            Some(&mut add_out as *mut _ as *mut _),
            std::mem::size_of::<VirtualDisplayAddOut>() as u32,
            Some(&mut add_ret),
            None,
        ) {
            return Err(VdaError::TopologyError(format!(
                "SudoVDA IOCTL_ADD_VIRTUAL_DISPLAY({width}x{height}@{refresh_hz}, slot={slot}) failed: {e}"
            )));
        }

        let mut resolved_name = None;
        let wait_deadline = Instant::now() + Duration::from_millis(3000);
        while Instant::now() < wait_deadline {
            if let Some(name) = resolve_added_display_gdi_name(&add_out) {
                resolved_name = Some(name);
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        let Some(output_name) = resolved_name else {
            remove_single_virtual_monitor(handle, monitor_guid);
            return Err(VdaError::TopologyError(
                "Timed out waiting for Windows to attach newly created SudoVDA virtual display"
                    .to_string(),
            ));
        };

        ensure_gdi_display_mode(&output_name, width, height, refresh_hz);
        Ok((
            ActiveVirtualMonitor {
                target: add_out,
                slot,
                monitor_guid,
                output_name,
            },
            add_out,
        ))
    }

    pub fn add_extra_virtual_display_live(
        width: u32,
        height: u32,
        refresh_hz: u32,
    ) -> Result<String, VdaError> {
        unsafe {
            let mut guard = ACTIVE_SUDOVDA
                .lock()
                .map_err(|_| VdaError::TopologyError("ACTIVE_SUDOVDA mutex poisoned".into()))?;
            if guard.is_none() {
                let (handle, ping_stop, ping_thread) = open_sudovda_session_handle()?;
                *guard = Some(ActiveSudoVdaSession {
                    handle_raw: handle.0 as usize,
                    monitors: Vec::new(),
                    ping_stop,
                    ping_thread,
                });
            }
            let sess = guard.as_mut().expect("session initialized above");
            let next_slot = (1u8..=(MAX_EXTRA_VIRTUAL_DISPLAYS as u8))
                .find(|&s| !sess.monitors.iter().any(|m| m.slot == s))
                .ok_or_else(|| {
                    VdaError::TopologyError(format!(
                        "已达到虚拟扩展屏上限（最多新增 {MAX_EXTRA_VIRTUAL_DISPLAYS} 块）"
                    ))
                })?;

            let handle = HANDLE(sess.handle_raw as *mut _);
            match attach_virtual_monitor_on_handle(handle, next_slot, width, height, refresh_hz) {
                Ok((mon, _add_out)) => {
                    let output_name = mon.output_name.clone();
                    sess.monitors.push(mon);
                    Ok(output_name)
                }
                Err(e) => {
                    if sess.monitors.is_empty() {
                        drop(guard);
                        teardown_active_sudovda_session();
                    }
                    Err(e)
                }
            }
        }
    }

    pub fn remove_extra_virtual_display_live(
        output_name: Option<&str>,
    ) -> Result<Option<String>, VdaError> {
        let mut need_teardown_empty = false;
        let removed_name = {
            let mut guard = ACTIVE_SUDOVDA
                .lock()
                .map_err(|_| VdaError::TopologyError("ACTIVE_SUDOVDA mutex poisoned".into()))?;
            let Some(sess) = guard.as_mut() else {
                return Ok(None);
            };
            let pos = if let Some(target) = output_name.map(str::trim).filter(|s| !s.is_empty()) {
                sess.monitors
                    .iter()
                    .position(|m| m.slot > 0 && m.output_name.eq_ignore_ascii_case(target))
            } else {
                sess.monitors.iter().rposition(|m| m.slot > 0)
            };
            let Some(idx) = pos else {
                return Ok(None);
            };
            let mon = sess.monitors.remove(idx);
            unsafe {
                let handle = HANDLE(sess.handle_raw as *mut _);
                remove_single_virtual_monitor(handle, mon.monitor_guid);
            }
            if sess.monitors.is_empty() {
                need_teardown_empty = true;
            }
            Some(mon.output_name)
        };

        if need_teardown_empty {
            teardown_active_sudovda_session();
        } else if removed_name.is_some() {
            std::thread::sleep(Duration::from_millis(250));
        }
        Ok(removed_name)
    }

    pub(crate) fn is_exclusive_virtual_output(name: &str) -> bool {
        let Ok(slot) = ACTIVE_SUDOVDA.lock() else { return false };
        let Some(session) = slot.as_ref() else { return false };
        let [mon] = session.monitors.as_slice() else { return false };
        if mon.slot != 0 || !mon.output_name.eq_ignore_ascii_case(name) { return false; }
        let Ok((paths, _)) = query_raw_active_config() else { return false };
        paths.len() == 1 && matches_virtual_target(&paths[0], mon)
    }

    fn matches_virtual_target(path: &DISPLAYCONFIG_PATH_INFO, mon: &ActiveVirtualMonitor) -> bool {
        path.targetInfo.id == mon.target.target_id
            && path.targetInfo.adapterId.HighPart == mon.target.adapter_luid.HighPart
            && path.targetInfo.adapterId.LowPart == mon.target.adapter_luid.LowPart
    }

    // Never unplug the last virtual monitor or restore physical outputs during recovery.
    pub(crate) fn refresh_exclusive_virtual_display() -> Result<(), VdaError> {
        use windows::Win32::Devices::Display::SDC_NO_OPTIMIZATION;
        let session = ACTIVE_SUDOVDA.lock().map_err(|_| VdaError::TopologyError("VDA busy".into()))?;
        let mon = session.as_ref().filter(|s| s.monitors.len() == 1)
            .and_then(|s| s.monitors.first()).filter(|m| m.slot == 0)
            .ok_or_else(|| VdaError::TopologyError("no single primary virtual monitor".into()))?;
        let (paths, modes) = query_raw_active_config()?;
        if paths.len() != 1 || !matches_virtual_target(&paths[0], mon) {
            return Err(VdaError::TopologyError("exclusive virtual path changed".into()));
        }
        let status = unsafe { SetDisplayConfig(
            Some(&paths), Some(&modes),
            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_NO_OPTIMIZATION,
        ) };
        check_exclusive_set_display_config_status(status)
    }

    pub fn apply_virtual_only_live(
        width: u32,
        height: u32,
        refresh_hz: u32,
        exclusive: bool,
    ) -> Result<(), VdaError> {
        // Tear down any previous SudoVDA virtual monitors cleanly before creating a fresh primary one.
        teardown_active_sudovda_session();

        unsafe {
            let (handle, ping_stop, ping_thread) = open_sudovda_session_handle()?;
            let (mon, add_out) = match attach_virtual_monitor_on_handle(
                handle, 0, width, height, refresh_hz,
            ) {
                Ok(res) => res,
                Err(e) => {
                    ping_stop.store(true, Ordering::Release);
                    if let Some(th) = ping_thread {
                        let _ = th.join();
                    }
                    let _ = CloseHandle(handle);
                    return Err(e);
                }
            };
            let output_name = mon.output_name.clone();

            if let Ok(mut slot) = ACTIVE_SUDOVDA.lock() {
                *slot = Some(ActiveSudoVdaSession {
                    handle_raw: handle.0 as usize,
                    monitors: vec![mon],
                    ping_stop,
                    ping_thread,
                });
            }

            // Promote the newly created virtual display to Primary at (0, 0) so Windows moves
            // ALL desktop icons, taskbar, and open windows onto the streamed display.
            // (Windows SetDisplayConfig requires the primary/sole source mode to sit at (0, 0).)
            if exclusive {
                let (paths, mut modes) = query_raw_active_config().map_err(|e| {
                    VdaError::TopologyError(format!(
                        "Failed to query active display config for exclusive blackout: {e}"
                    ))
                })?;
                let virtual_paths: Vec<DISPLAYCONFIG_PATH_INFO> = paths
                    .into_iter()
                    .filter(|p| p.targetInfo.id == add_out.target_id)
                    .collect();
                let vp = virtual_paths.first().ok_or_else(|| {
                    VdaError::TopologyError(
                        "Virtual display path missing from active config during exclusive blackout"
                            .to_string(),
                    )
                })?;
                let s_idx = vp.sourceInfo.Anonymous.modeInfoIdx as usize;
                if let Some(m) = modes.get_mut(s_idx) {
                    if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                        m.Anonymous.sourceMode.position.x = 0;
                        m.Anonymous.sourceMode.position.y = 0;
                        m.Anonymous.sourceMode.width = width;
                        m.Anonymous.sourceMode.height = height;
                    }
                }
                let status = SetDisplayConfig(
                    Some(&virtual_paths),
                    Some(&modes),
                    SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES,
                );
                check_exclusive_set_display_config_status(status)?;
                std::thread::sleep(Duration::from_millis(250));
                ensure_gdi_display_mode(&output_name, width, height, refresh_hz);
            } else if let Ok((paths, mut modes)) = query_raw_active_config() {
                // Non-exclusive: shift all active displays so the virtual display becomes (0, 0) Primary
                if let Some(vp) = paths.iter().find(|p| p.targetInfo.id == add_out.target_id) {
                    let s_idx = vp.sourceInfo.Anonymous.modeInfoIdx as usize;
                    let (vx, vy) = modes
                        .get(s_idx)
                        .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
                        .map(|m| (m.Anonymous.sourceMode.position.x, m.Anonymous.sourceMode.position.y))
                        .unwrap_or((0, 0));
                    if vx != 0 || vy != 0 {
                        for m in modes.iter_mut() {
                            if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                                m.Anonymous.sourceMode.position.x -= vx;
                                m.Anonymous.sourceMode.position.y -= vy;
                            }
                        }
                        let _ = SetDisplayConfig(
                            Some(&paths),
                            Some(&modes),
                            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES,
                        );
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
            }

            Ok(())
        }
    }

    pub fn restore_topology_live(snapshot: &DisplayTopologySnapshot) -> Result<(), VdaError> {
        teardown_active_sudovda_session();

        let saved = SAVED_RAW_TOPOLOGY
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());

        if let Some(raw) = saved {
            if raw.captured_at == snapshot.captured_at && !raw.paths.is_empty() {
                let status = unsafe {
                    SetDisplayConfig(
                        Some(&raw.paths),
                        Some(&raw.modes),
                        SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES,
                    )
                };
                if status == 0 {
                    return Ok(());
                }
            }
        }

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

/// Validates the Win32 `SetDisplayConfig` return code for exclusive privacy blackout.
/// Any non-zero status MUST fail so `exclusive_active` is never falsely reported when
/// physical monitors remain visible.
pub fn check_exclusive_set_display_config_status(status: i32) -> Result<(), VdaError> {
    if status == 0 {
        Ok(())
    } else {
        Err(VdaError::TopologyError(format!(
            "SetDisplayConfig exclusive virtual-only blackout failed with Win32 error {status}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct MockDisplayBackend {
        sudovda_present: AtomicBool,
        fail_apply: AtomicBool,
        apply_calls: AtomicUsize,
        restore_calls: AtomicUsize,
        extend_calls: AtomicUsize,
        extras: Mutex<Vec<String>>,
    }

    impl MockDisplayBackend {
        fn new(sudovda_present: bool) -> Self {
            Self {
                sudovda_present: AtomicBool::new(sudovda_present),
                fail_apply: AtomicBool::new(false),
                apply_calls: AtomicUsize::new(0),
                restore_calls: AtomicUsize::new(0),
                extend_calls: AtomicUsize::new(0),
                extras: Mutex::new(Vec::new()),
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
            self.apply_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn restore_topology(&self, _snapshot: &DisplayTopologySnapshot) -> Result<(), VdaError> {
            self.restore_calls.fetch_add(1, Ordering::SeqCst);
            self.extras.lock().unwrap().clear();
            Ok(())
        }

        fn fallback_extend_all(&self) -> Result<(), VdaError> {
            self.extend_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn active_virtual_output_name(&self) -> Option<String> {
            (self.apply_calls.load(Ordering::SeqCst) > 0).then(|| r"\\.\DISPLAY99".to_string())
        }

        fn add_extra_virtual_display(
            &self,
            _width: u32,
            _height: u32,
            _refresh_hz: u32,
        ) -> Result<String, VdaError> {
            let mut ex = self.extras.lock().unwrap();
            let name = format!(r"\\.\DISPLAY{}", 100 + ex.len());
            ex.push(name.clone());
            Ok(name)
        }

        fn remove_extra_virtual_display(
            &self,
            output_name: Option<&str>,
        ) -> Result<Option<String>, VdaError> {
            let mut ex = self.extras.lock().unwrap();
            if let Some(target) = output_name {
                if let Some(pos) = ex.iter().position(|n| n.eq_ignore_ascii_case(target)) {
                    return Ok(Some(ex.remove(pos)));
                }
                return Ok(None);
            }
            Ok(ex.pop())
        }

        fn extra_virtual_output_names(&self) -> Vec<String> {
            self.extras.lock().unwrap().clone()
        }
    }

    #[test]
    fn multi_virtual_display_add_remove_cap_and_idempotent_re_ensure() {
        let backend = Arc::new(MockDisplayBackend::new(true));
        let mgr = VirtualDisplayManager::new(backend.clone());

        mgr.ensure_virtual_display(2560, 1440, 60, true).unwrap();
        assert_eq!(backend.apply_calls.load(Ordering::SeqCst), 1);

        // Idempotent re-ensure with identical mode & exclusivity must not recreate or wipe extras
        let d2 = mgr.add_extra_virtual_display(2560, 1440, 60).unwrap();
        assert_eq!(d2, r"\\.\DISPLAY100");
        mgr.ensure_virtual_display(2560, 1440, 60, true).unwrap();
        assert_eq!(backend.apply_calls.load(Ordering::SeqCst), 1);
        assert_eq!(mgr.extra_virtual_output_names(), vec![r"\\.\DISPLAY100"]);

        // Add up to MAX_EXTRA_VIRTUAL_DISPLAYS (3), 4th must be rejected
        let d3 = mgr.add_extra_virtual_display(1920, 1080, 60).unwrap();
        let d4 = mgr.add_extra_virtual_display(1920, 1080, 60).unwrap();
        assert_eq!(mgr.extra_virtual_output_names(), vec![d2.clone(), d3.clone(), d4.clone()]);
        assert!(mgr.add_extra_virtual_display(1920, 1080, 60).is_err());

        // Remove specific extra and last extra
        assert_eq!(mgr.remove_extra_virtual_display(Some(&d3)).unwrap(), Some(d3));
        assert_eq!(mgr.extra_virtual_output_names(), vec![d2.clone(), d4.clone()]);
        assert_eq!(mgr.remove_extra_virtual_display(None).unwrap(), Some(d4));
        assert_eq!(mgr.extra_virtual_output_names(), vec![d2]);

        // Restoring physical displays tears down remaining extras too
        mgr.restore_physical_displays().unwrap();
        assert!(mgr.extra_virtual_output_names().is_empty());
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
        assert!(!mgr.state().exclusive_active);
        assert_eq!(backend.restore_calls.load(Ordering::SeqCst), 1);
        assert_eq!(backend.extend_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn exclusive_set_display_config_status_rejects_nonzero_error_codes() {
        assert!(check_exclusive_set_display_config_status(0).is_ok());
        for err_code in [5, 31, 87, 1168] {
            let err = check_exclusive_set_display_config_status(err_code)
                .expect_err("non-zero SetDisplayConfig status must return Err");
            assert!(
                err.to_string().contains(&err_code.to_string()),
                "error should include status code {err_code}: {err}"
            );
        }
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
