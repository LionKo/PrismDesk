use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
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

/// Crash/power-loss recovery sentinel persisted before exclusive virtual display blackout.
/// If the host process terminates abruptly before restoring physical displays, the next host
/// startup checks whether physical displays remain disabled and restores them safely.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayRecoverySentinel {
    pub version: u32,
    pub pid: u32,
    pub created_at: String,
    pub virtual_output_name: Option<String>,
    pub physical_display_count_before: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SentinelRecoveryOutcome {
    NoneFound,
    ActiveOwnerAlive,
    PhysicalAlreadyActiveCleaned,
    RestoredPhysicalAndCleaned,
    CorruptCleaned,
}

static SENTINEL_DATA_DIR: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

pub fn register_recovery_sentinel_data_dir(data_dir: &Path) {
    let lock = SENTINEL_DATA_DIR.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = lock.lock() {
        *guard = Some(data_dir.to_path_buf());
    }
}

pub fn display_recovery_sentinel_path(data_dir: &Path) -> PathBuf {
    data_dir.join("display_recovery.json")
}

fn current_sentinel_path() -> Option<PathBuf> {
    let lock = SENTINEL_DATA_DIR.get_or_init(|| Mutex::new(None));
    let guard = lock.lock().ok()?;
    guard.as_ref().map(|d| display_recovery_sentinel_path(d))
}

fn write_recovery_sentinel(
    path: &Path,
    virtual_output_name: Option<String>,
    physical_display_count_before: usize,
) {
    let sentinel = DisplayRecoverySentinel {
        version: 1,
        pid: std::process::id(),
        created_at: chrono::Utc::now().to_rfc3339(),
        virtual_output_name,
        physical_display_count_before,
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_vec_pretty(&sentinel) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &json).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

fn clear_recovery_sentinel(path: &Path) {
    let _ = std::fs::remove_file(path);
}

#[cfg(windows)]
fn is_process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return false;
    }
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut code = 0u32;
        let alive = GetExitCodeProcess(handle, &mut code).is_ok() && code == STILL_ACTIVE.0 as u32;
        let _ = CloseHandle(handle);
        alive
    }
}

#[cfg(not(windows))]
fn is_process_alive(_pid: u32) -> bool {
    false
}

/// Core testable recovery routine for orphaned exclusive-display sentinels.
pub fn recover_orphaned_display_sentinel_with<FAlive, FPhys, FRestore>(
    data_dir: &Path,
    current_pid: u32,
    is_pid_alive: FAlive,
    has_physical_display_active: FPhys,
    restore_fn: FRestore,
) -> Result<SentinelRecoveryOutcome, VdaError>
where
    FAlive: Fn(u32) -> bool,
    FPhys: Fn() -> bool,
    FRestore: FnOnce() -> Result<(), VdaError>,
{
    let path = display_recovery_sentinel_path(data_dir);
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SentinelRecoveryOutcome::NoneFound);
        }
        Err(_) => {
            clear_recovery_sentinel(&path);
            return Ok(SentinelRecoveryOutcome::CorruptCleaned);
        }
    };
    let sentinel: DisplayRecoverySentinel = match serde_json::from_str(&raw) {
        Ok(s) => s,
        Err(_) => {
            clear_recovery_sentinel(&path);
            return Ok(SentinelRecoveryOutcome::CorruptCleaned);
        }
    };
    if sentinel.pid == current_pid || is_pid_alive(sentinel.pid) {
        return Ok(SentinelRecoveryOutcome::ActiveOwnerAlive);
    }
    // Never clobber a display topology the user already manually restored to physical displays.
    if has_physical_display_active() {
        clear_recovery_sentinel(&path);
        return Ok(SentinelRecoveryOutcome::PhysicalAlreadyActiveCleaned);
    }
    restore_fn()?;
    clear_recovery_sentinel(&path);
    Ok(SentinelRecoveryOutcome::RestoredPhysicalAndCleaned)
}

/// Checks for an orphaned exclusive-display crash sentinel on startup and restores physical
/// displays if needed (no-op if physical displays are already active).
pub fn recover_orphaned_display_sentinel(
    data_dir: &Path,
) -> Result<SentinelRecoveryOutcome, VdaError> {
    register_recovery_sentinel_data_dir(data_dir);
    #[cfg(windows)]
    {
        recover_orphaned_display_sentinel_with(
            data_dir,
            std::process::id(),
            is_process_alive,
            || {
                windows_impl::query_active_displays()
                    .map(|(displays, _)| displays.iter().any(|d| d.active && !d.is_virtual))
                    .unwrap_or(false)
            },
            || {
                windows_impl::teardown_active_sudovda_session();
                windows_impl::fallback_extend_all_live()
            },
        )
    }
    #[cfg(not(windows))]
    {
        let _ = data_dir;
        Ok(SentinelRecoveryOutcome::NoneFound)
    }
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
    fn reconcile_exclusive_topology(&self) -> Result<ExclusiveTopologyReconcileOutcome, VdaError> {
        Ok(ExclusiveTopologyReconcileOutcome::Intact)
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

    fn reconcile_exclusive_topology(&self) -> Result<ExclusiveTopologyReconcileOutcome, VdaError> {
        #[cfg(windows)]
        {
            windows_impl::reconcile_exclusive_virtual_topology()
        }
        #[cfg(not(windows))]
        {
            Ok(ExclusiveTopologyReconcileOutcome::NotExclusive)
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
        // In exclusive mode, verify/reconcile Windows display topology rather than blindly
        // returning early if the OS silently re-enabled physical monitors or shifted the primary.
        if guard.exclusive_active == effective_exclusive
            && guard.active_mode == Some((width, height, refresh_hz))
            && self.backend.active_virtual_output_name().is_some()
        {
            let fast_path_ok = if effective_exclusive {
                matches!(
                    self.backend.reconcile_exclusive_topology(),
                    Ok(ExclusiveTopologyReconcileOutcome::Intact
                        | ExclusiveTopologyReconcileOutcome::Reapplied { .. }
                        | ExclusiveTopologyReconcileOutcome::Recreated { .. })
                )
            } else {
                true
            };
            if fast_path_ok {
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
            // `restore_topology` tears down SudoVDA and consumes any saved raw snapshot,
            // so reset in-memory state to match OS reality and let the next retry re-snapshot.
            if let Some(snap) = guard.saved_snapshot.take() {
                let _ = self.backend.restore_topology(&snap);
            }
            let _ = self.backend.fallback_extend_all();
            guard.exclusive_active = false;
            guard.active_mode = None;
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
pub(crate) use windows_impl::{
    is_exclusive_virtual_output, probe_exclusive_virtual_topology_intact,
    reconcile_exclusive_virtual_topology, refresh_exclusive_virtual_display,
    try_wake_display_and_dismiss_screensaver,
};

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};
    use windows::core::{BOOL, GUID, PCWSTR};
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
    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, HWND, LPARAM, LUID, WPARAM};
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
    use windows::Win32::System::Power::{SetThreadExecutionState, ES_DISPLAY_REQUIRED};
    use windows::Win32::System::RemoteDesktop::{
        ProcessIdToSessionId, WTSGetActiveConsoleSessionId,
    };
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, EnumDesktopWindows, GetThreadDesktop, GetUserObjectInformationW,
        OpenDesktopW, OpenInputDesktop, SetThreadDesktop, DESKTOP_ACCESS_FLAGS, HDESK, UOI_NAME,
    };
    use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, IsWindowVisible, PostMessageW, SystemParametersInfoW,
        SM_REMOTESESSION, SPI_GETSCREENSAVERRUNNING, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_CLOSE,
    };

    const DESKTOP_FULL_ACCESS: u32 = 0x01FF;
    const DESKTOP_DISPLAY_FALLBACK_ACCESS: u32 = 0x0001 | 0x0040 | 0x0080 | 0x0100;
    const DESKTOP_SCREENSAVER_CLOSE_ACCESS: u32 = 0x0001 | 0x0040 | 0x0080;

    unsafe fn desktop_name_from_handle(desk: HDESK) -> Option<String> {
        let mut buf = [0u16; 128];
        let mut needed = 0u32;
        if GetUserObjectInformationW(
            HANDLE(desk.0),
            UOI_NAME,
            Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
            (buf.len() * std::mem::size_of::<u16>()) as u32,
            Some(&mut needed),
        )
        .is_ok()
        {
            let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let name = OsString::from_wide(&buf[..nul])
                .to_string_lossy()
                .into_owned();
            if !name.is_empty() {
                return Some(name);
            }
        }
        None
    }

    fn current_process_session_id() -> Option<u32> {
        let mut session_id = 0u32;
        unsafe {
            ProcessIdToSessionId(GetCurrentProcessId(), &mut session_id)
                .ok()
                .map(|_| session_id)
        }
    }

    fn is_screensaver_running() -> bool {
        let mut running = BOOL(0);
        unsafe {
            SystemParametersInfoW(
                SPI_GETSCREENSAVERRUNNING,
                0,
                Some(&mut running as *mut BOOL as *mut std::ffi::c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
            .is_ok()
                && running.as_bool()
        }
    }

    unsafe extern "system" fn close_screensaver_window_proc(hwnd: HWND, _lparam: LPARAM) -> BOOL {
        if IsWindowVisible(hwnd).as_bool() {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        BOOL(1)
    }

    pub(crate) fn try_wake_display_and_dismiss_screensaver() {
        unsafe {
            // Single-shot display-idle reset (never persistent, never unlocks workstation).
            let _ = SetThreadExecutionState(ES_DISPLAY_REQUIRED);
        }
        if !is_screensaver_running() {
            return;
        }
        unsafe {
            let wide: Vec<u16> = "Screen-saver"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            // Only ever targets the dedicated Screen-saver desktop (never Default or Winlogon).
            // If password-on-resume is enabled, Windows transitions directly to the Winlogon lock screen.
            if let Ok(desk) = OpenDesktopW(
                PCWSTR(wide.as_ptr()),
                Default::default(),
                false,
                DESKTOP_SCREENSAVER_CLOSE_ACCESS,
            ) {
                let _ = EnumDesktopWindows(
                    Some(desk),
                    Some(close_screensaver_window_proc),
                    LPARAM(0),
                );
                let _ = CloseDesktop(desk);
            }
        }
    }

    struct ActiveDesktopGuard {
        orig_desk: Option<HDESK>,
        attached_desk: Option<HDESK>,
    }

    impl Drop for ActiveDesktopGuard {
        fn drop(&mut self) {
            if let Some(desk) = self.attached_desk.take() {
                unsafe {
                    // Detach back to the original desktop before closing our opened handle so
                    // Win32 CloseDesktop does not fail with ERROR_BUSY.
                    if let Some(orig) = self.orig_desk {
                        let _ = SetThreadDesktop(orig);
                    }
                    let _ = CloseDesktop(desk);
                }
            }
        }
    }

    fn execute_with_active_input_desktop_on_this_thread<T, F>(attach: bool, f: F) -> T
    where
        F: FnOnce(&DisplayDesktopContext) -> T,
    {
        unsafe {
            let orig_desk = GetThreadDesktop(GetCurrentThreadId()).ok();
            let initial_thread_desktop = orig_desk.and_then(|d| desktop_name_from_handle(d));
            let process_session_id = current_process_session_id();
            let active_console_session_id = Some(WTSGetActiveConsoleSessionId());
            let remote_session = GetSystemMetrics(SM_REMOTESESSION) != 0;
            let screensaver_running = is_screensaver_running();

            let mut guard = ActiveDesktopGuard {
                orig_desk,
                attached_desk: None,
            };
            let mut input_desktop = None;
            let mut attached_input_desktop = false;
            let mut desktop_attach_error = None;

            match OpenInputDesktop(
                Default::default(),
                false,
                DESKTOP_ACCESS_FLAGS(DESKTOP_FULL_ACCESS),
            )
            .or_else(|_| {
                OpenInputDesktop(
                    Default::default(),
                    false,
                    DESKTOP_ACCESS_FLAGS(DESKTOP_DISPLAY_FALLBACK_ACCESS),
                )
            }) {
                Ok(desk) => {
                    input_desktop = desktop_name_from_handle(desk);
                    let already_matching = initial_thread_desktop
                        .as_deref()
                        .zip(input_desktop.as_deref())
                        .is_some_and(|(cur, active)| cur.eq_ignore_ascii_case(active));
                    if !attach || already_matching {
                        let _ = CloseDesktop(desk);
                        attached_input_desktop = already_matching;
                    } else if let Err(e) = SetThreadDesktop(desk) {
                        let _ = CloseDesktop(desk);
                        desktop_attach_error = Some(format!("SetThreadDesktop: {e}"));
                    } else {
                        guard.attached_desk = Some(desk);
                        attached_input_desktop = true;
                    }
                }
                Err(e) => {
                    desktop_attach_error = Some(format!("OpenInputDesktop: {e}"));
                }
            }

            let ctx = DisplayDesktopContext {
                process_session_id,
                active_console_session_id,
                remote_session,
                initial_thread_desktop,
                input_desktop,
                attached_input_desktop,
                desktop_attach_error,
                screensaver_running,
                active_path_count: None,
            };
            let result = f(&ctx);
            drop(guard);
            result
        }
    }

    /// Runs a display-topology operation (`SetDisplayConfig` / `ChangeDisplaySettingsExW`) on a
    /// fresh dedicated OS thread attached to the currently active input desktop (`Default`,
    /// `Winlogon`, etc.). Using a dedicated thread avoids `SetThreadDesktop` returning `ERROR_BUSY`
    /// on threads with GDI/window state and prevents mutating Tokio runtime pool threads.
    pub(crate) fn run_on_active_input_desktop<T, F>(f: F) -> T
    where
        T: Send + 'static,
        F: FnOnce(&DisplayDesktopContext) -> T + Send + 'static,
    {
        let f_slot = Arc::new(Mutex::new(Some(f)));
        let f_worker = f_slot.clone();
        match std::thread::Builder::new()
            .name("prismdesk-vda-desktop".to_string())
            .spawn(move || {
                let func = f_worker
                    .lock()
                    .expect("vda desktop closure mutex poisoned")
                    .take()
                    .expect("vda desktop closure already consumed");
                execute_with_active_input_desktop_on_this_thread(true, func)
            }) {
            Ok(handle) => match handle.join() {
                Ok(val) => val,
                Err(payload) => std::panic::resume_unwind(payload),
            },
            Err(_) => {
                // Thread spawn failure fallback: never mutate the caller's thread desktop.
                let func = f_slot
                    .lock()
                    .expect("vda desktop closure mutex poisoned")
                    .take()
                    .expect("vda desktop closure already consumed");
                execute_with_active_input_desktop_on_this_thread(false, func)
            }
        }
    }

    fn matches_add_out_target(
        path: &DISPLAYCONFIG_PATH_INFO,
        add_out: &VirtualDisplayAddOut,
    ) -> bool {
        if path.targetInfo.id != add_out.target_id {
            return false;
        }
        let has_luid = add_out.adapter_luid.HighPart != 0 || add_out.adapter_luid.LowPart != 0;
        if has_luid {
            path.targetInfo.adapterId.HighPart == add_out.adapter_luid.HighPart
                && path.targetInfo.adapterId.LowPart == add_out.adapter_luid.LowPart
        } else {
            true
        }
    }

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
        exclusive: bool,
        primary_mode: (u32, u32, u32),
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

    pub(super) fn query_active_displays() -> Result<(Vec<DisplayPathSummary>, usize), VdaError> {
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
        let matched = paths.iter().find(|p| matches_add_out_target(p, add_out))?;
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
        let device_name = device_name.to_string();
        run_on_active_input_desktop(move |_ctx| unsafe {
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
            let status = ChangeDisplaySettingsExW(
                PCWSTR(wide.as_ptr()),
                Some(&dm),
                None,
                CDS_UPDATEREGISTRY,
                None,
            );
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
        });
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

    pub(super) fn teardown_active_sudovda_session() {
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
                    exclusive: false,
                    primary_mode: (0, 0, 0),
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
        matches_add_out_target(path, &mon.target)
    }

    fn summarize_active_paths(
        paths: &[DISPLAYCONFIG_PATH_INFO],
        modes: &[DISPLAYCONFIG_MODE_INFO],
        monitors: &[ActiveVirtualMonitor],
        primary_mon: &ActiveVirtualMonitor,
    ) -> Vec<ActivePathTopologySummary> {
        paths
            .iter()
            .map(|p| {
                let (pos_x, pos_y) = unsafe {
                    let s_idx = p.sourceInfo.Anonymous.modeInfoIdx as usize;
                    modes
                        .get(s_idx)
                        .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
                        .map(|m| {
                            (
                                m.Anonymous.sourceMode.position.x,
                                m.Anonymous.sourceMode.position.y,
                            )
                        })
                        .unwrap_or((0, 0))
                };
                ActivePathTopologySummary {
                    matches_expected_virtual: monitors
                        .iter()
                        .any(|m| matches_virtual_target(p, m)),
                    is_primary_virtual: matches_virtual_target(p, primary_mon),
                    pos_x,
                    pos_y,
                }
            })
            .collect()
    }

    pub(crate) fn probe_exclusive_virtual_topology_intact() -> Option<bool> {
        let (monitors, primary_mon) = {
            let slot = ACTIVE_SUDOVDA.lock().ok()?;
            let session = slot.as_ref()?;
            if !session.exclusive {
                return None;
            }
            let primary = session.monitors.iter().find(|m| m.slot == 0)?.clone();
            (session.monitors.clone(), primary)
        };
        let Ok((paths, modes)) = query_raw_active_config() else {
            return Some(false);
        };
        let summaries = summarize_active_paths(&paths, &modes, &monitors, &primary_mon);
        Some(matches!(
            classify_exclusive_topology(&summaries, monitors.len()),
            ExclusiveTopologyDrift::Intact
        ))
    }

    pub(crate) fn reconcile_exclusive_virtual_topology(
    ) -> Result<ExclusiveTopologyReconcileOutcome, VdaError> {
        let (monitors, primary_mon, primary_mode) = {
            let slot = ACTIVE_SUDOVDA
                .lock()
                .map_err(|_| VdaError::TopologyError("ACTIVE_SUDOVDA mutex poisoned".into()))?;
            let Some(session) = slot.as_ref() else {
                return Ok(ExclusiveTopologyReconcileOutcome::NotExclusive);
            };
            if !session.exclusive {
                return Ok(ExclusiveTopologyReconcileOutcome::NotExclusive);
            }
            let Some(primary) = session.monitors.iter().find(|m| m.slot == 0).cloned() else {
                return Ok(ExclusiveTopologyReconcileOutcome::NotExclusive);
            };
            (session.monitors.clone(), primary, session.primary_mode)
        };

        let (paths, modes) = query_raw_active_config()?;
        let prev_active_paths = paths.len();
        let summaries = summarize_active_paths(&paths, &modes, &monitors, &primary_mon);

        match classify_exclusive_topology(&summaries, monitors.len()) {
            ExclusiveTopologyDrift::Intact => Ok(ExclusiveTopologyReconcileOutcome::Intact),
            ExclusiveTopologyDrift::UnexpectedPathsPresent { primary_pos, .. }
            | ExclusiveTopologyDrift::PrimaryOffOrigin { primary_pos } => {
                let (w, h, hz) = primary_mode;
                let mut last_status = WIN32_ERROR_ACCESS_DENIED;
                let mut last_ctx = DisplayDesktopContext::default();

                for attempt in 0..=EXCLUSIVE_SET_DISPLAY_CONFIG_RETRY_BACKOFFS_MS.len() {
                    let still_exclusive = ACTIVE_SUDOVDA
                        .lock()
                        .ok()
                        .and_then(|s| s.as_ref().map(|sess| sess.exclusive))
                        .unwrap_or(false);
                    if !still_exclusive {
                        return Ok(ExclusiveTopologyReconcileOutcome::NotExclusive);
                    }

                    let monitors_attempt = monitors.clone();
                    let primary_attempt = primary_mon.clone();
                    let outcome = run_on_active_input_desktop(move |base_ctx| {
                        let (cur_paths, mut cur_modes) = query_raw_active_config().map_err(|e| {
                            VdaError::TopologyError(format!(
                                "Failed to query active display config for exclusive topology reconcile: {e}"
                            ))
                        })?;
                        let active_path_count = cur_paths.len();
                        let kept_paths: Vec<DISPLAYCONFIG_PATH_INFO> = cur_paths
                            .into_iter()
                            .filter(|p| {
                                monitors_attempt
                                    .iter()
                                    .any(|m| matches_virtual_target(p, m))
                            })
                            .collect();
                        let primary_path = kept_paths
                            .iter()
                            .find(|p| matches_virtual_target(p, &primary_attempt))
                            .ok_or_else(|| {
                                VdaError::TopologyError(
                                    "Primary virtual display path missing during exclusive topology reconcile"
                                        .to_string(),
                                )
                            })?;

                        let status = unsafe {
                            let primary_s_idx =
                                primary_path.sourceInfo.Anonymous.modeInfoIdx as usize;
                            let (primary_x, primary_y) = cur_modes
                                .get(primary_s_idx)
                                .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
                                .map(|m| {
                                    (
                                        m.Anonymous.sourceMode.position.x,
                                        m.Anonymous.sourceMode.position.y,
                                    )
                                })
                                .unwrap_or((0, 0));

                            let mut shifted_indices = std::collections::HashSet::new();
                            for kp in &kept_paths {
                                let s_idx = kp.sourceInfo.Anonymous.modeInfoIdx as usize;
                                if shifted_indices.insert(s_idx) {
                                    if let Some(m) = cur_modes.get_mut(s_idx) {
                                        if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                                            m.Anonymous.sourceMode.position.x -= primary_x;
                                            m.Anonymous.sourceMode.position.y -= primary_y;
                                        }
                                    }
                                }
                            }
                            if let Some(m) = cur_modes.get_mut(primary_s_idx) {
                                if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                                    m.Anonymous.sourceMode.position.x = 0;
                                    m.Anonymous.sourceMode.position.y = 0;
                                    if w > 0 && h > 0 {
                                        m.Anonymous.sourceMode.width = w;
                                        m.Anonymous.sourceMode.height = h;
                                    }
                                }
                            }

                            SetDisplayConfig(
                                Some(&kept_paths),
                                Some(&cur_modes),
                                SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES,
                            )
                        };

                        let mut ctx = base_ctx.clone();
                        ctx.active_path_count = Some(active_path_count);
                        Ok((status, ctx))
                    })?;

                    let (status, ctx) = outcome;
                    if status == 0 {
                        std::thread::sleep(Duration::from_millis(200));
                        let primary_output_name =
                            resolve_added_display_gdi_name(&primary_mon.target)
                                .unwrap_or_else(|| primary_mon.output_name.clone());
                        if let Ok(mut slot) = ACTIVE_SUDOVDA.lock() {
                            if let Some(sess) = slot.as_mut() {
                                if let Some(m) = sess.monitors.iter_mut().find(|m| m.slot == 0) {
                                    m.output_name = primary_output_name.clone();
                                }
                            }
                        }
                        if w > 0 && h > 0 && hz > 0 {
                            ensure_gdi_display_mode(&primary_output_name, w, h, hz);
                        }
                        return Ok(ExclusiveTopologyReconcileOutcome::Reapplied {
                            primary_output_name,
                            prev_active_paths,
                            prev_primary_pos: primary_pos,
                        });
                    }
                    last_status = status;
                    last_ctx = ctx;

                    if should_retry_set_display_config_status(status) {
                        if let Some(&delay_ms) =
                            EXCLUSIVE_SET_DISPLAY_CONFIG_RETRY_BACKOFFS_MS.get(attempt)
                        {
                            try_wake_display_and_dismiss_screensaver();
                            std::thread::sleep(Duration::from_millis(delay_ms));
                            continue;
                        }
                    }
                    break;
                }

                Err(format_exclusive_set_display_config_error(
                    last_status,
                    Some(&last_ctx),
                ))
            }
            ExclusiveTopologyDrift::PrimaryMissing => {
                if monitors.len() == 1 {
                    let still_exclusive = ACTIVE_SUDOVDA
                        .lock()
                        .ok()
                        .and_then(|s| s.as_ref().map(|sess| sess.exclusive))
                        .unwrap_or(false);
                    if !still_exclusive {
                        return Ok(ExclusiveTopologyReconcileOutcome::NotExclusive);
                    }
                    let (w, h, hz) = primary_mode;
                    validate_display_mode(w, h, hz)?;
                    apply_virtual_only_live(w, h, hz, true)?;
                    let primary_output_name = active_virtual_output_name_live()
                        .unwrap_or_else(|| primary_mon.output_name.clone());
                    Ok(ExclusiveTopologyReconcileOutcome::Recreated {
                        primary_output_name,
                    })
                } else {
                    Err(VdaError::TopologyError(
                        "Primary exclusive virtual display missing from active paths while extra virtual displays exist"
                            .to_string(),
                    ))
                }
            }
        }
    }

    fn apply_exclusive_virtual_blackout_with_retry(
        add_out: VirtualDisplayAddOut,
        width: u32,
        height: u32,
    ) -> Result<(), VdaError> {
        let mut last_status = WIN32_ERROR_ACCESS_DENIED;
        let mut last_ctx = DisplayDesktopContext::default();

        for attempt in 0..=EXCLUSIVE_SET_DISPLAY_CONFIG_RETRY_BACKOFFS_MS.len() {
            let outcome = run_on_active_input_desktop(move |base_ctx| {
                let (paths, mut modes) = query_raw_active_config().map_err(|e| {
                    VdaError::TopologyError(format!(
                        "Failed to query active display config for exclusive blackout: {e}"
                    ))
                })?;
                let active_path_count = paths.len();
                let virtual_paths: Vec<DISPLAYCONFIG_PATH_INFO> = paths
                    .into_iter()
                    .filter(|p| matches_add_out_target(p, &add_out))
                    .collect();
                let vp = virtual_paths.first().ok_or_else(|| {
                    VdaError::TopologyError(
                        "Virtual display path missing from active config during exclusive blackout"
                            .to_string(),
                    )
                })?;
                let status = unsafe {
                    let s_idx = vp.sourceInfo.Anonymous.modeInfoIdx as usize;
                    if let Some(m) = modes.get_mut(s_idx) {
                        if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                            m.Anonymous.sourceMode.position.x = 0;
                            m.Anonymous.sourceMode.position.y = 0;
                            m.Anonymous.sourceMode.width = width;
                            m.Anonymous.sourceMode.height = height;
                        }
                    }
                    SetDisplayConfig(
                        Some(&virtual_paths),
                        Some(&modes),
                        SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES,
                    )
                };
                let mut ctx = base_ctx.clone();
                ctx.active_path_count = Some(active_path_count);
                Ok((status, ctx))
            })?;

            let (status, ctx) = outcome;
            if status == 0 {
                if let Some(sentinel_path) = super::current_sentinel_path() {
                    super::clear_recovery_sentinel(&sentinel_path);
                }
                return Ok(());
            }
            last_status = status;
            last_ctx = ctx;

            if should_retry_set_display_config_status(status) {
                if let Some(&delay_ms) =
                    EXCLUSIVE_SET_DISPLAY_CONFIG_RETRY_BACKOFFS_MS.get(attempt)
                {
                    try_wake_display_and_dismiss_screensaver();
                    std::thread::sleep(Duration::from_millis(delay_ms));
                    continue;
                }
            }
            break;
        }

        // Headless safety check: if SetDisplayConfig returned ERROR_ACCESS_DENIED after retries
        // yet Windows confirms our newly created virtual display is already the SOLE active path
        // (zero physical monitors active), strict privacy is already satisfied.
        if last_status == WIN32_ERROR_ACCESS_DENIED {
            if let Ok((paths, _modes)) = query_raw_active_config() {
                let sole_virtual =
                    paths.len() == 1 && matches_add_out_target(&paths[0], &add_out);
                if is_already_exclusive_virtual_only(paths.len(), sole_virtual) {
                    return Ok(());
                }
                last_ctx.active_path_count = Some(paths.len());
            }
        }

        Err(format_exclusive_set_display_config_error(
            last_status,
            Some(&last_ctx),
        ))
    }

    fn apply_non_exclusive_primary_shift_with_retry(add_out: VirtualDisplayAddOut) {
        for attempt in 0..=RESTORE_SET_DISPLAY_CONFIG_RETRY_BACKOFFS_MS.len() {
            let status = run_on_active_input_desktop(move |_ctx| {
                let Ok((paths, mut modes)) = query_raw_active_config() else {
                    return None;
                };
                let vp = paths.iter().find(|p| matches_add_out_target(p, &add_out))?;
                unsafe {
                    let s_idx = vp.sourceInfo.Anonymous.modeInfoIdx as usize;
                    let (vx, vy) = modes
                        .get(s_idx)
                        .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
                        .map(|m| {
                            (
                                m.Anonymous.sourceMode.position.x,
                                m.Anonymous.sourceMode.position.y,
                            )
                        })
                        .unwrap_or((0, 0));
                    if vx == 0 && vy == 0 {
                        return None;
                    }
                    for m in modes.iter_mut() {
                        if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                            m.Anonymous.sourceMode.position.x -= vx;
                            m.Anonymous.sourceMode.position.y -= vy;
                        }
                    }
                    Some(SetDisplayConfig(
                        Some(&paths),
                        Some(&modes),
                        SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES,
                    ))
                }
            });
            match status {
                None => return,
                Some(0) => {
                    std::thread::sleep(Duration::from_millis(200));
                    return;
                }
                Some(code) if should_retry_set_display_config_status(code) => {
                    if let Some(&delay_ms) =
                        RESTORE_SET_DISPLAY_CONFIG_RETRY_BACKOFFS_MS.get(attempt)
                    {
                        try_wake_display_and_dismiss_screensaver();
                        std::thread::sleep(Duration::from_millis(delay_ms));
                        continue;
                    }
                    return;
                }
                Some(_) => return,
            }
        }
    }

    // Never unplug the last virtual monitor or restore physical outputs during recovery.
    pub(crate) fn refresh_exclusive_virtual_display() -> Result<(), VdaError> {
        use windows::Win32::Devices::Display::SDC_NO_OPTIMIZATION;
        let target = {
            let session = ACTIVE_SUDOVDA
                .lock()
                .map_err(|_| VdaError::TopologyError("VDA busy".into()))?;
            session
                .as_ref()
                .filter(|s| s.monitors.len() == 1)
                .and_then(|s| s.monitors.first())
                .filter(|m| m.slot == 0)
                .map(|m| m.target)
                .ok_or_else(|| VdaError::TopologyError("no single primary virtual monitor".into()))?
        };

        let mut last_status = WIN32_ERROR_ACCESS_DENIED;
        let mut last_ctx = DisplayDesktopContext::default();

        for attempt in 0..=RESTORE_SET_DISPLAY_CONFIG_RETRY_BACKOFFS_MS.len() {
            let outcome = run_on_active_input_desktop(move |base_ctx| {
                let (paths, modes) = query_raw_active_config()?;
                if paths.len() != 1 || !matches_add_out_target(&paths[0], &target) {
                    return Err(VdaError::TopologyError(
                        "exclusive virtual path changed".into(),
                    ));
                }
                let status = unsafe {
                    SetDisplayConfig(
                        Some(&paths),
                        Some(&modes),
                        SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_NO_OPTIMIZATION,
                    )
                };
                let mut ctx = base_ctx.clone();
                ctx.active_path_count = Some(paths.len());
                Ok((status, ctx))
            })?;

            let (status, ctx) = outcome;
            if status == 0 {
                if let Some(sentinel_path) = super::current_sentinel_path() {
                    super::clear_recovery_sentinel(&sentinel_path);
                }
                return Ok(());
            }
            last_status = status;
            last_ctx = ctx;

            if should_retry_set_display_config_status(status) {
                if let Some(&delay_ms) = RESTORE_SET_DISPLAY_CONFIG_RETRY_BACKOFFS_MS.get(attempt) {
                    try_wake_display_and_dismiss_screensaver();
                    std::thread::sleep(Duration::from_millis(delay_ms));
                    continue;
                }
            }
            break;
        }

        Err(format_exclusive_set_display_config_error(
            last_status,
            Some(&last_ctx),
        ))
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
                    exclusive,
                    primary_mode: (width, height, refresh_hz),
                    ping_stop,
                    ping_thread,
                });
            }

            // Promote the newly created virtual display to Primary at (0, 0) so Windows moves
            // ALL desktop icons, taskbar, and open windows onto the streamed display.
            // (Windows SetDisplayConfig requires the primary/sole source mode to sit at (0, 0).)
            if exclusive {
                let phys_count = query_active_displays()
                    .map(|(d, _)| d.iter().filter(|x| x.active && !x.is_virtual).count())
                    .unwrap_or(0);
                if let Some(sentinel_path) = super::current_sentinel_path() {
                    super::write_recovery_sentinel(
                        &sentinel_path,
                        Some(output_name.clone()),
                        phys_count,
                    );
                }
                if let Err(e) = apply_exclusive_virtual_blackout_with_retry(add_out, width, height)
                {
                    if let Some(sentinel_path) = super::current_sentinel_path() {
                        super::clear_recovery_sentinel(&sentinel_path);
                    }
                    return Err(e);
                }
                std::thread::sleep(Duration::from_millis(250));
                ensure_gdi_display_mode(&output_name, width, height, refresh_hz);
            } else {
                // Non-exclusive: shift all active displays so the virtual display becomes (0, 0) Primary
                apply_non_exclusive_primary_shift_with_retry(add_out);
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
                for attempt in 0..=RESTORE_SET_DISPLAY_CONFIG_RETRY_BACKOFFS_MS.len() {
                    let paths = raw.paths.clone();
                    let modes = raw.modes.clone();
                    let status = run_on_active_input_desktop(move |_ctx| unsafe {
                        SetDisplayConfig(
                            Some(&paths),
                            Some(&modes),
                            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES,
                        )
                    });
                    if status == 0 {
                        if let Some(sentinel_path) = super::current_sentinel_path() {
                            super::clear_recovery_sentinel(&sentinel_path);
                        }
                        return Ok(());
                    }
                    if should_retry_set_display_config_status(status) {
                        if let Some(&delay_ms) =
                            RESTORE_SET_DISPLAY_CONFIG_RETRY_BACKOFFS_MS.get(attempt)
                        {
                            try_wake_display_and_dismiss_screensaver();
                            std::thread::sleep(Duration::from_millis(delay_ms));
                            continue;
                        }
                    }
                    break;
                }
            }
        }

        fallback_extend_all_live()
    }

    pub fn fallback_extend_all_live() -> Result<(), VdaError> {
        let mut last_status = WIN32_ERROR_ACCESS_DENIED;
        for attempt in 0..=RESTORE_SET_DISPLAY_CONFIG_RETRY_BACKOFFS_MS.len() {
            let status = run_on_active_input_desktop(|_ctx| unsafe {
                SetDisplayConfig(None, None, SDC_APPLY | SDC_TOPOLOGY_EXTEND)
            });
            if status == 0 {
                if let Some(sentinel_path) = super::current_sentinel_path() {
                    super::clear_recovery_sentinel(&sentinel_path);
                }
                return Ok(());
            }
            last_status = status;
            if should_retry_set_display_config_status(status) {
                if let Some(&delay_ms) = RESTORE_SET_DISPLAY_CONFIG_RETRY_BACKOFFS_MS.get(attempt) {
                    try_wake_display_and_dismiss_screensaver();
                    std::thread::sleep(Duration::from_millis(delay_ms));
                    continue;
                }
            }
            break;
        }
        Err(VdaError::TopologyError(format!(
            "SetDisplayConfig(SDC_TOPOLOGY_EXTEND) returned error {last_status}"
        )))
    }

    fn utf16_cstr(slice: &[u16]) -> String {
        let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
        OsString::from_wide(&slice[..len])
            .to_string_lossy()
            .into_owned()
    }
}

const WIN32_ERROR_ACCESS_DENIED: i32 = 5;
const EXCLUSIVE_SET_DISPLAY_CONFIG_RETRY_BACKOFFS_MS: &[u64] = &[100, 200, 300, 400];
const RESTORE_SET_DISPLAY_CONFIG_RETRY_BACKOFFS_MS: &[u64] = &[100, 200];

/// Minimal summary of one active Windows display path used for pure exclusive-topology drift checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActivePathTopologySummary {
    pub matches_expected_virtual: bool,
    pub is_primary_virtual: bool,
    pub pos_x: i32,
    pub pos_y: i32,
}

/// Pure classification of whether an exclusive virtual display topology has drifted from
/// its expected state (only our SudoVDA monitors active, with `slot == 0` primary at `(0, 0)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExclusiveTopologyDrift {
    Intact,
    PrimaryMissing,
    UnexpectedPathsPresent {
        unexpected_count: usize,
        primary_pos: (i32, i32),
    },
    PrimaryOffOrigin {
        primary_pos: (i32, i32),
    },
}

/// Classifies active display paths against our active exclusive SudoVDA session.
///
/// Returns `Intact` ONLY when:
/// - `expected_virtual_count > 0`,
/// - every active path belongs to our active SudoVDA monitors (`slot == 0` and any user-added `slot > 0`),
/// - `slot == 0` primary virtual monitor is present in active paths, AND
/// - `slot == 0` sits at `(0, 0)`.
pub fn classify_exclusive_topology(
    paths: &[ActivePathTopologySummary],
    expected_virtual_count: usize,
) -> ExclusiveTopologyDrift {
    if expected_virtual_count == 0 {
        return ExclusiveTopologyDrift::PrimaryMissing;
    }
    let Some(primary) = paths.iter().find(|p| p.is_primary_virtual) else {
        return ExclusiveTopologyDrift::PrimaryMissing;
    };
    let primary_pos = (primary.pos_x, primary.pos_y);
    let unexpected_count = paths.iter().filter(|p| !p.matches_expected_virtual).count();
    if unexpected_count > 0 {
        return ExclusiveTopologyDrift::UnexpectedPathsPresent {
            unexpected_count,
            primary_pos,
        };
    }
    if primary_pos != (0, 0) {
        return ExclusiveTopologyDrift::PrimaryOffOrigin { primary_pos };
    }
    ExclusiveTopologyDrift::Intact
}

/// Result of reconciling an exclusive virtual display session against Windows display topology.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExclusiveTopologyReconcileOutcome {
    NotExclusive,
    Intact,
    Reapplied {
        primary_output_name: String,
        prev_active_paths: usize,
        prev_primary_pos: (i32, i32),
    },
    Recreated {
        primary_output_name: String,
    },
}

/// Rate-limits exclusive virtual topology self-healing reapplies (`cooldown = 2s`, max `5`
/// reapplies per `60s` sliding window, resets cleanly after `30s` of continuous intact state)
/// so the host can never fight the OS display driver in a tight loop.
#[derive(Debug, Clone)]
pub struct ExclusiveTopologyGuard {
    cooldown: Duration,
    window: Duration,
    max_reapplies_in_window: usize,
    intact_reset_after: Duration,
    reapply_times: VecDeque<Instant>,
    last_reapply_at: Option<Instant>,
    intact_since: Option<Instant>,
}

impl Default for ExclusiveTopologyGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl ExclusiveTopologyGuard {
    pub const COOLDOWN: Duration = Duration::from_secs(2);
    pub const WINDOW: Duration = Duration::from_secs(60);
    pub const MAX_REAPPLIES_IN_WINDOW: usize = 5;
    pub const INTACT_RESET_AFTER: Duration = Duration::from_secs(30);

    pub fn new() -> Self {
        Self {
            cooldown: Self::COOLDOWN,
            window: Self::WINDOW,
            max_reapplies_in_window: Self::MAX_REAPPLIES_IN_WINDOW,
            intact_reset_after: Self::INTACT_RESET_AFTER,
            reapply_times: VecDeque::new(),
            last_reapply_at: None,
            intact_since: None,
        }
    }

    fn prune(&mut self, now: Instant) {
        while let Some(&front) = self.reapply_times.front() {
            if now.saturating_duration_since(front) >= self.window {
                self.reapply_times.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn can_reapply(&mut self, now: Instant) -> bool {
        self.prune(now);
        if self
            .last_reapply_at
            .is_some_and(|t| now.saturating_duration_since(t) < self.cooldown)
        {
            return false;
        }
        self.reapply_times.len() < self.max_reapplies_in_window
    }

    pub fn record_reapply(&mut self, now: Instant) {
        self.prune(now);
        self.reapply_times.push_back(now);
        self.last_reapply_at = Some(now);
        self.intact_since = None;
    }

    pub fn record_drift(&mut self) {
        self.intact_since = None;
    }

    pub fn record_intact(&mut self, now: Instant) {
        self.prune(now);
        let since = *self.intact_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= self.intact_reset_after {
            self.reapply_times.clear();
            self.last_reapply_at = None;
        }
    }

    pub fn reapplies_in_window(&self) -> usize {
        self.reapply_times.len()
    }
}

/// Diagnostic snapshot captured when invoking Win32 display topology APIs (`SetDisplayConfig`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DisplayDesktopContext {
    pub process_session_id: Option<u32>,
    pub active_console_session_id: Option<u32>,
    pub remote_session: bool,
    pub initial_thread_desktop: Option<String>,
    pub input_desktop: Option<String>,
    pub attached_input_desktop: bool,
    pub desktop_attach_error: Option<String>,
    pub screensaver_running: bool,
    pub active_path_count: Option<usize>,
}

pub(crate) fn should_retry_set_display_config_status(status: i32) -> bool {
    status == WIN32_ERROR_ACCESS_DENIED
}

/// Strict privacy fallback check for headless hosts: only when Windows reports exactly ONE
/// active display path and it is our newly mounted target virtual monitor (zero active physical
/// monitors) is exclusive virtual-only blackout already satisfied.
pub(crate) fn is_already_exclusive_virtual_only(
    active_path_count: usize,
    sole_path_is_target_virtual: bool,
) -> bool {
    active_path_count == 1 && sole_path_is_target_virtual
}

pub(crate) fn format_exclusive_set_display_config_error(
    status: i32,
    ctx: Option<&DisplayDesktopContext>,
) -> VdaError {
    let base = format!(
        "SetDisplayConfig exclusive virtual-only blackout failed with Win32 error {status}"
    );
    let Some(c) = ctx.filter(|_| status == WIN32_ERROR_ACCESS_DENIED) else {
        return VdaError::TopologyError(base);
    };

    let hint = if c.remote_session {
        Some("host process is running inside a remote RDP session")
    } else if c.process_session_id == Some(0) {
        Some("host process is running in non-interactive Session 0")
    } else if c.active_console_session_id == Some(0xFFFF_FFFF) {
        Some("no active physical console session (e.g. disconnected RDP or console switch)")
    } else if matches!(
        (c.process_session_id, c.active_console_session_id),
        (Some(p), Some(a)) if p != a
    ) {
        Some("host process session does not match active console session")
    } else if c.screensaver_running {
        Some("screensaver is active")
    } else if !c.attached_input_desktop && c.desktop_attach_error.is_some() {
        Some("unable to attach to active input desktop (ensure PrismDeskService runs as elevated Windows Service)")
    } else if c
        .input_desktop
        .as_deref()
        .is_some_and(|d| !d.eq_ignore_ascii_case("Default"))
    {
        Some("secure/non-default input desktop active")
    } else {
        None
    };

    let fmt_opt_u32 = |v: Option<u32>| match v {
        Some(0xFFFF_FFFF) => "none".to_string(),
        Some(n) => n.to_string(),
        None => "unknown".to_string(),
    };
    let mut detail = format!(
        "session={}, console={}, remote={}, thread_desk={}, input_desk={}, attached={}, screensaver={}",
        fmt_opt_u32(c.process_session_id),
        fmt_opt_u32(c.active_console_session_id),
        c.remote_session,
        c.initial_thread_desktop.as_deref().unwrap_or("unknown"),
        c.input_desktop.as_deref().unwrap_or("unknown"),
        c.attached_input_desktop,
        c.screensaver_running,
    );
    if let Some(paths) = c.active_path_count {
        detail.push_str(&format!(", active_paths={paths}"));
    }
    if let Some(ref attach_err) = c.desktop_attach_error {
        detail.push_str(&format!(", attach_err={attach_err}"));
    }

    match hint {
        Some(h) => VdaError::TopologyError(format!("{base}: {h} [{detail}]")),
        None => VdaError::TopologyError(format!("{base} [{detail}]")),
    }
}

/// Validates the Win32 `SetDisplayConfig` return code for exclusive privacy blackout.
/// Any non-zero status MUST fail so `exclusive_active` is never falsely reported when
/// physical monitors remain visible.
pub fn check_exclusive_set_display_config_status(status: i32) -> Result<(), VdaError> {
    if status == 0 {
        Ok(())
    } else {
        Err(format_exclusive_set_display_config_error(status, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct MockDisplayBackend {
        sudovda_present: AtomicBool,
        fail_apply: AtomicBool,
        snapshot_calls: AtomicUsize,
        apply_calls: AtomicUsize,
        restore_calls: AtomicUsize,
        extend_calls: AtomicUsize,
        reconcile_calls: AtomicUsize,
        reconcile_result: Mutex<Result<ExclusiveTopologyReconcileOutcome, String>>,
        extras: Mutex<Vec<String>>,
    }

    impl MockDisplayBackend {
        fn new(sudovda_present: bool) -> Self {
            Self {
                sudovda_present: AtomicBool::new(sudovda_present),
                fail_apply: AtomicBool::new(false),
                snapshot_calls: AtomicUsize::new(0),
                apply_calls: AtomicUsize::new(0),
                restore_calls: AtomicUsize::new(0),
                extend_calls: AtomicUsize::new(0),
                reconcile_calls: AtomicUsize::new(0),
                reconcile_result: Mutex::new(Ok(ExclusiveTopologyReconcileOutcome::Intact)),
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
            self.snapshot_calls.fetch_add(1, Ordering::SeqCst);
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

        fn reconcile_exclusive_topology(
            &self,
        ) -> Result<ExclusiveTopologyReconcileOutcome, VdaError> {
            self.reconcile_calls.fetch_add(1, Ordering::SeqCst);
            match &*self.reconcile_result.lock().unwrap() {
                Ok(outcome) => Ok(outcome.clone()),
                Err(msg) => Err(VdaError::TopologyError(msg.clone())),
            }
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
        assert!(!mgr.state().has_restore_snapshot);
        assert_eq!(backend.snapshot_calls.load(Ordering::SeqCst), 1);
        assert_eq!(backend.restore_calls.load(Ordering::SeqCst), 1);
        assert_eq!(backend.extend_calls.load(Ordering::SeqCst), 1);

        // A subsequent retry must capture a fresh raw topology snapshot and succeed cleanly.
        backend.fail_apply.store(false, Ordering::SeqCst);
        let active = mgr.ensure_virtual_display(2560, 1440, 60, true).unwrap();
        assert!(active.exclusive_active);
        assert!(active.has_restore_snapshot);
        assert_eq!(backend.snapshot_calls.load(Ordering::SeqCst), 2);

        // If a subsequent mode-change ensure fails and rolls back, in-memory state resets too.
        backend.fail_apply.store(true, Ordering::SeqCst);
        assert!(mgr.ensure_virtual_display(1920, 1080, 60, true).is_err());
        let after_rollback = mgr.state();
        assert!(!after_rollback.exclusive_active);
        assert_eq!(after_rollback.active_mode, None);
        assert!(!after_rollback.has_restore_snapshot);
    }

    #[test]
    fn retries_only_on_win32_error_access_denied() {
        assert!(should_retry_set_display_config_status(5));
        for code in [0, 31, 87, 1168] {
            assert!(!should_retry_set_display_config_status(code));
        }
    }

    #[test]
    fn headless_already_exclusive_virtual_only_requires_single_matching_virtual_path() {
        assert!(is_already_exclusive_virtual_only(1, true));
        assert!(!is_already_exclusive_virtual_only(0, true));
        assert!(!is_already_exclusive_virtual_only(1, false));
        assert!(!is_already_exclusive_virtual_only(2, true));
    }

    #[test]
    fn formats_access_denied_diagnostics_with_actionable_hints() {
        let rdp = format_exclusive_set_display_config_error(
            5,
            Some(&DisplayDesktopContext {
                process_session_id: Some(2),
                active_console_session_id: Some(1),
                remote_session: true,
                initial_thread_desktop: Some("Default".into()),
                input_desktop: Some("Default".into()),
                attached_input_desktop: true,
                active_path_count: Some(2),
                ..Default::default()
            }),
        )
        .to_string();
        assert!(rdp.contains("Win32 error 5"));
        assert!(rdp.contains("remote RDP session"));
        assert!(rdp.contains("active_paths=2"));

        let s0 = format_exclusive_set_display_config_error(
            5,
            Some(&DisplayDesktopContext {
                process_session_id: Some(0),
                active_console_session_id: Some(1),
                ..Default::default()
            }),
        )
        .to_string();
        assert!(s0.contains("non-interactive Session 0"));

        let mismatch = format_exclusive_set_display_config_error(
            5,
            Some(&DisplayDesktopContext {
                process_session_id: Some(2),
                active_console_session_id: Some(1),
                ..Default::default()
            }),
        )
        .to_string();
        assert!(mismatch.contains("does not match active console session"));

        let no_console = format_exclusive_set_display_config_error(
            5,
            Some(&DisplayDesktopContext {
                process_session_id: Some(1),
                active_console_session_id: Some(0xFFFF_FFFF),
                ..Default::default()
            }),
        )
        .to_string();
        assert!(no_console.contains("no active physical console session"));
        assert!(no_console.contains("console=none"));

        let attach_err = format_exclusive_set_display_config_error(
            5,
            Some(&DisplayDesktopContext {
                process_session_id: Some(1),
                active_console_session_id: Some(1),
                initial_thread_desktop: Some("Default".into()),
                attached_input_desktop: false,
                desktop_attach_error: Some("OpenInputDesktop: Access is denied".into()),
                ..Default::default()
            }),
        )
        .to_string();
        assert!(attach_err.contains("unable to attach to active input desktop"));
        assert!(attach_err.contains("attach_err=OpenInputDesktop: Access is denied"));

        let non_access_denied = format_exclusive_set_display_config_error(
            87,
            Some(&DisplayDesktopContext {
                remote_session: true,
                ..Default::default()
            }),
        )
        .to_string();
        assert!(non_access_denied.contains("Win32 error 87"));
        assert!(!non_access_denied.contains("remote RDP session"));
    }

    #[cfg(windows)]
    #[test]
    fn run_on_active_input_desktop_preserves_caller_thread_desktop_and_reports_context() {
        let before = crate::input::windows_impl::thread_desktop_name();
        let ctx = windows_impl::run_on_active_input_desktop(|ctx| ctx.clone());
        let after = crate::input::windows_impl::thread_desktop_name();
        assert_eq!(before, after);
        assert!(ctx.process_session_id.is_some());
        assert!(ctx.active_console_session_id.is_some());
        assert!(ctx.initial_thread_desktop.is_some());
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

    #[test]
    fn orphaned_display_sentinel_recovers_only_when_owner_dead_and_physical_inactive() {
        let dir = std::env::temp_dir().join(format!(
            "prismdesk_vda_sentinel_test_{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = display_recovery_sentinel_path(&dir);

        // 1. No sentinel -> NoneFound
        assert_eq!(
            recover_orphaned_display_sentinel_with(&dir, 100, |_| false, || false, || Ok(()))
                .unwrap(),
            SentinelRecoveryOutcome::NoneFound
        );

        // 2. Live owner PID -> ActiveOwnerAlive (must NOT restore or remove)
        write_recovery_sentinel(&path, Some(r"\\.\DISPLAY2".into()), 1);
        let owner_pid = std::process::id();
        assert_eq!(
            recover_orphaned_display_sentinel_with(
                &dir,
                owner_pid + 1,
                |p| p == owner_pid,
                || false,
                || panic!("must not restore while owner is alive")
            )
            .unwrap(),
            SentinelRecoveryOutcome::ActiveOwnerAlive
        );
        assert!(path.exists());

        // 3. Dead owner, but physical display already restored by user -> skip overwrite & clean
        assert_eq!(
            recover_orphaned_display_sentinel_with(
                &dir,
                owner_pid + 1,
                |_| false,
                || true,
                || panic!("must not overwrite user-restored physical topology")
            )
            .unwrap(),
            SentinelRecoveryOutcome::PhysicalAlreadyActiveCleaned
        );
        assert!(!path.exists());

        // 4. Dead owner & no active physical displays -> execute restore & clean sentinel
        write_recovery_sentinel(&path, Some(r"\\.\DISPLAY2".into()), 1);
        let restored = std::sync::atomic::AtomicBool::new(false);
        assert_eq!(
            recover_orphaned_display_sentinel_with(
                &dir,
                owner_pid + 1,
                |_| false,
                || false,
                || {
                    restored.store(true, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                }
            )
            .unwrap(),
            SentinelRecoveryOutcome::RestoredPhysicalAndCleaned
        );
        assert!(restored.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!path.exists());

        // 5. Corrupt sentinel JSON -> cleaned gracefully
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(
            recover_orphaned_display_sentinel_with(&dir, 100, |_| false, || false, || Ok(()))
                .unwrap(),
            SentinelRecoveryOutcome::CorruptCleaned
        );
        assert!(!path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exclusive_topology_drift_classification_handles_all_cases() {
        let p = |matches_expected_virtual, is_primary_virtual, pos_x, pos_y| {
            ActivePathTopologySummary {
                matches_expected_virtual,
                is_primary_virtual,
                pos_x,
                pos_y,
            }
        };

        // Single exclusive primary at (0, 0) -> Intact
        assert_eq!(
            classify_exclusive_topology(&[p(true, true, 0, 0)], 1),
            ExclusiveTopologyDrift::Intact
        );

        // Primary at (0, 0) + user-added extra virtual display at (2560, 0) -> Intact
        assert_eq!(
            classify_exclusive_topology(&[p(true, true, 0, 0), p(true, false, 2560, 0)], 2),
            ExclusiveTopologyDrift::Intact
        );

        // Physical monitors woke up on the side and pushed primary virtual to (4480, 0)
        assert_eq!(
            classify_exclusive_topology(
                &[
                    p(false, false, 0, 0),
                    p(false, false, 1920, 0),
                    p(true, true, 4480, 0),
                ],
                1
            ),
            ExclusiveTopologyDrift::UnexpectedPathsPresent {
                unexpected_count: 2,
                primary_pos: (4480, 0),
            }
        );

        // Physical monitor woke up even while virtual remained at (0, 0)
        assert_eq!(
            classify_exclusive_topology(&[p(true, true, 0, 0), p(false, false, 2560, 0)], 1),
            ExclusiveTopologyDrift::UnexpectedPathsPresent {
                unexpected_count: 1,
                primary_pos: (0, 0),
            }
        );

        // Only our virtual monitors are active, but slot == 0 drifted off (0, 0)
        assert_eq!(
            classify_exclusive_topology(&[p(true, true, 2560, 0), p(true, false, 0, 0)], 2),
            ExclusiveTopologyDrift::PrimaryOffOrigin {
                primary_pos: (2560, 0),
            }
        );

        // Primary virtual deactivated / missing from active paths
        assert_eq!(
            classify_exclusive_topology(&[p(false, false, 0, 0)], 1),
            ExclusiveTopologyDrift::PrimaryMissing
        );
        assert_eq!(
            classify_exclusive_topology(&[], 1),
            ExclusiveTopologyDrift::PrimaryMissing
        );
        assert_eq!(
            classify_exclusive_topology(&[p(true, true, 0, 0)], 0),
            ExclusiveTopologyDrift::PrimaryMissing
        );
    }

    #[test]
    fn exclusive_topology_guard_enforces_cooldown_window_and_intact_reset() {
        let mut guard = ExclusiveTopologyGuard::new();
        let t0 = Instant::now();

        assert!(guard.can_reapply(t0));
        guard.record_reapply(t0);
        // Cooldown of 2s blocks immediate retry
        assert!(!guard.can_reapply(t0 + Duration::from_secs(1)));
        assert!(guard.can_reapply(t0 + Duration::from_secs(2)));

        // Exhaust max 5 reapplies in 60s window at t=0, 2, 4, 6, 8
        for i in 1..5u64 {
            let t = t0 + Duration::from_secs(i * 2);
            assert!(guard.can_reapply(t));
            guard.record_reapply(t);
        }
        assert_eq!(guard.reapplies_in_window(), 5);
        // Even after 2s cooldown, window budget blocks reapply
        assert!(!guard.can_reapply(t0 + Duration::from_secs(12)));

        // Continuous intact state for 30s resets cleanly; a drift interrupts the streak
        guard.record_intact(t0 + Duration::from_secs(12));
        guard.record_intact(t0 + Duration::from_secs(30));
        guard.record_drift();
        guard.record_intact(t0 + Duration::from_secs(32));
        // Only 20s since restart of intact streak -> still blocked (t=52 < t0+60)
        assert!(!guard.can_reapply(t0 + Duration::from_secs(52)));

        // 30s of continuous intact state from t=32 -> resets at t=62 (Wait: test reset before 60s window expires!)
        let mut guard2 = ExclusiveTopologyGuard::new();
        for i in 0..5u64 {
            guard2.record_reapply(t0 + Duration::from_secs(i * 2));
        }
        assert!(!guard2.can_reapply(t0 + Duration::from_secs(12)));
        guard2.record_intact(t0 + Duration::from_secs(12));
        guard2.record_intact(t0 + Duration::from_secs(41));
        assert!(!guard2.can_reapply(t0 + Duration::from_secs(41)));
        guard2.record_intact(t0 + Duration::from_secs(42));
        assert_eq!(guard2.reapplies_in_window(), 0);
        assert!(guard2.can_reapply(t0 + Duration::from_secs(42)));

        // Without intact reset, sliding window frees oldest entry after 60s
        let mut guard3 = ExclusiveTopologyGuard::new();
        for i in 0..5u64 {
            guard3.record_reapply(t0 + Duration::from_secs(i * 2));
        }
        assert!(!guard3.can_reapply(t0 + Duration::from_secs(59)));
        assert!(guard3.can_reapply(t0 + Duration::from_secs(60)));
    }

    #[test]
    fn ensure_virtual_display_fast_path_reconciles_exclusive_topology() {
        let backend = Arc::new(MockDisplayBackend::new(true));
        let mgr = VirtualDisplayManager::new(backend.clone());

        mgr.ensure_virtual_display(2560, 1440, 60, true).unwrap();
        assert_eq!(backend.apply_calls.load(Ordering::SeqCst), 1);
        assert_eq!(backend.reconcile_calls.load(Ordering::SeqCst), 0);

        // 1. Exclusive re-ensure reconciles in-place without falling back to full reapply
        *backend.reconcile_result.lock().unwrap() =
            Ok(ExclusiveTopologyReconcileOutcome::Reapplied {
                primary_output_name: r"\\.\DISPLAY99".into(),
                prev_active_paths: 3,
                prev_primary_pos: (4480, 0),
            });
        mgr.ensure_virtual_display(2560, 1440, 60, true).unwrap();
        assert_eq!(backend.reconcile_calls.load(Ordering::SeqCst), 1);
        assert_eq!(backend.apply_calls.load(Ordering::SeqCst), 1);

        // 2. If reconcile fails (e.g. topology broken), fall through to full apply_virtual_only
        *backend.reconcile_result.lock().unwrap() = Err("simulated reconcile failure".into());
        mgr.ensure_virtual_display(2560, 1440, 60, true).unwrap();
        assert_eq!(backend.reconcile_calls.load(Ordering::SeqCst), 2);
        assert_eq!(backend.apply_calls.load(Ordering::SeqCst), 2);
    }
}
