use crate::config;
use crate::logger;
use crate::models::{LogComponent, LogLevel};
#[cfg(windows)]
use std::sync::{atomic::AtomicBool, Arc};
use std::sync::{Mutex, OnceLock};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Runtime, WindowEvent};

pub const TRAY_QUICK_CONNECT_EVENT: &str = "prismdesk://tray-quick-connect";
pub const DISPLAY_PROFILE_CHANGED_EVENT: &str = "prismdesk://display-profile-changed";

static LAST_DISPLAY_SIGNATURE: OnceLock<Mutex<Option<(u32, u32, u32, u32, String)>>> =
    OnceLock::new();

const MENU_SHOW_HIDE: &str = "tray_show_hide";
const MENU_TOGGLE_HOST: &str = "tray_toggle_host";
const MENU_QUIT: &str = "tray_quit";
const MENU_RECENT_PREFIX: &str = "tray_recent:";

/// Per-user Windows Named Mutex used to prevent duplicate PrismDesk tray/window instances.
pub const SINGLE_INSTANCE_MUTEX_NAME: &str = r"Local\PrismDeskSingleInstanceMutex";

/// Local-only Windows Named Pipe used by duplicate launches to wake the running tray instance.
pub const SINGLE_INSTANCE_WAKE_PIPE: &str = r"\\.\pipe\PrismDeskSingleInstanceWake";

#[cfg(windows)]
const WAKE_PIPE_ACL_SDDL: &str = "D:P(A;;GA;;;OW)(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)";

#[cfg(windows)]
const WAKE_PAYLOAD: &[u8] = b"WAKE";

#[cfg(windows)]
const WAKE_ACK: &[u8] = b"OK\n";

#[cfg(windows)]
mod win_single_instance {
    use super::{WAKE_ACK, WAKE_PAYLOAD, WAKE_PIPE_ACL_SDDL};
    use std::ffi::c_void;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    };

    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const ERROR_PIPE_BUSY: u32 = 231;
    const ERROR_PIPE_CONNECTED: u32 = 535;

    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const SDDL_REVISION_1: u32 = 1;
    const ASFW_ANY: u32 = u32::MAX;
    const INVALID_HANDLE_VALUE: usize = usize::MAX;

    #[repr(C)]
    struct SecurityAttributes {
        n_length: u32,
        lp_security_descriptor: *mut c_void,
        b_inherit_handle: i32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(
            lp_mutex_attributes: *mut c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn CreateNamedPipeW(
            lp_name: *const u16,
            dw_open_mode: u32,
            dw_pipe_mode: u32,
            n_max_instances: u32,
            n_out_buffer_size: u32,
            n_in_buffer_size: u32,
            n_default_time_out: u32,
            lp_security_attributes: *mut SecurityAttributes,
        ) -> *mut c_void;
        fn ConnectNamedPipe(h_named_pipe: *mut c_void, lp_overlapped: *mut c_void) -> i32;
        fn DisconnectNamedPipe(h_named_pipe: *mut c_void) -> i32;
        fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: u32) -> i32;
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *mut c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: *mut c_void,
        ) -> *mut c_void;
        fn ReadFile(
            h_file: *mut c_void,
            lp_buffer: *mut c_void,
            n_number_of_bytes_to_read: u32,
            lp_number_of_bytes_read: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;
        fn WriteFile(
            h_file: *mut c_void,
            lp_buffer: *const c_void,
            n_number_of_bytes_to_write: u32,
            lp_number_of_bytes_written: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;
        fn FlushFileBuffers(h_file: *mut c_void) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn GetLastError() -> u32;
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_security_descriptor: *const u16,
            string_sd_revision: u32,
            security_descriptor: *mut *mut c_void,
            security_descriptor_size: *mut u32,
        ) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
    }

    /// Process-lifetime holder for the primary instance Named Mutex handle.
    static PRIMARY_MUTEX_GUARD: OnceLock<OwnedWinHandle> = OnceLock::new();

    pub(super) struct OwnedWinHandle(usize);

    impl OwnedWinHandle {
        fn from_raw(raw: *mut c_void) -> Option<Self> {
            let addr = raw as usize;
            if addr == 0 || addr == INVALID_HANDLE_VALUE {
                None
            } else {
                Some(Self(addr))
            }
        }

        fn as_raw(&self) -> *mut c_void {
            self.0 as *mut c_void
        }
    }

    impl Drop for OwnedWinHandle {
        fn drop(&mut self) {
            if self.0 != 0 && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0 as *mut c_void);
                }
            }
        }
    }

    struct OwnedSecurityDescriptor(*mut c_void);

    impl OwnedSecurityDescriptor {
        fn from_sddl(sddl: &str) -> Option<Self> {
            let wide = to_wide_null(sddl);
            let mut raw: *mut c_void = std::ptr::null_mut();
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr(),
                    SDDL_REVISION_1,
                    &mut raw,
                    std::ptr::null_mut(),
                )
            };
            if ok != 0 && !raw.is_null() {
                Some(Self(raw))
            } else {
                None
            }
        }

        fn as_security_attributes(&self) -> SecurityAttributes {
            SecurityAttributes {
                n_length: std::mem::size_of::<SecurityAttributes>() as u32,
                lp_security_descriptor: self.0,
                b_inherit_handle: 0,
            }
        }
    }

    impl Drop for OwnedSecurityDescriptor {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    LocalFree(self.0);
                }
            }
        }
    }

    fn to_wide_null(input: &str) -> Vec<u16> {
        input.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Attempts to acquire a Windows Named Mutex.
    /// - `Ok(Some(handle))` => this process is the primary owner.
    /// - `Ok(None)` => another instance already owns the mutex (`ERROR_ALREADY_EXISTS`).
    /// - `Err(code)` => unexpected Win32 error creating the mutex.
    pub(super) fn try_acquire_named_mutex(mutex_name: &str) -> Result<Option<OwnedWinHandle>, u32> {
        let wide = to_wide_null(mutex_name);
        let raw = unsafe { CreateMutexW(std::ptr::null_mut(), 0, wide.as_ptr()) };
        let err = unsafe { GetLastError() };
        let Some(handle) = OwnedWinHandle::from_raw(raw) else {
            return Err(err);
        };
        if err == ERROR_ALREADY_EXISTS {
            drop(handle);
            Ok(None)
        } else {
            Ok(Some(handle))
        }
    }

    pub(super) fn store_primary_mutex(handle: OwnedWinHandle) {
        let _ = PRIMARY_MUTEX_GUARD.set(handle);
    }

    pub(super) fn allow_foreground_handoff() {
        unsafe {
            AllowSetForegroundWindow(ASFW_ANY);
        }
    }

    pub(super) fn create_wakeup_pipe(pipe_name: &str) -> Result<OwnedWinHandle, u32> {
        let wide = to_wide_null(pipe_name);
        let sd = OwnedSecurityDescriptor::from_sddl(WAKE_PIPE_ACL_SDDL);
        let mut sa = sd.as_ref().map(OwnedSecurityDescriptor::as_security_attributes);
        let sa_ptr = sa
            .as_mut()
            .map(|attrs| attrs as *mut SecurityAttributes)
            .unwrap_or(std::ptr::null_mut());

        let raw = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                256,
                256,
                1000,
                sa_ptr,
            )
        };
        match OwnedWinHandle::from_raw(raw) {
            Some(handle) => Ok(handle),
            None => Err(unsafe { GetLastError() }),
        }
    }

    pub(super) fn serve_wakeup_pipe<F>(
        pipe: OwnedWinHandle,
        stop_flag: Arc<AtomicBool>,
        mut on_wake: F,
    ) where
        F: FnMut(),
    {
        let mut buf = [0u8; 64];
        while !stop_flag.load(Ordering::Acquire) {
            let connected = unsafe { ConnectNamedPipe(pipe.as_raw(), std::ptr::null_mut()) };
            if connected == 0 {
                let err = unsafe { GetLastError() };
                if err != ERROR_PIPE_CONNECTED {
                    if stop_flag.load(Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    continue;
                }
            }

            if stop_flag.load(Ordering::Acquire) {
                unsafe {
                    DisconnectNamedPipe(pipe.as_raw());
                }
                break;
            }

            let mut bytes_read: u32 = 0;
            let read_ok = unsafe {
                ReadFile(
                    pipe.as_raw(),
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    &mut bytes_read,
                    std::ptr::null_mut(),
                )
            };

            if read_ok != 0 && bytes_read > 0 {
                let payload = &buf[..bytes_read as usize];
                if payload.starts_with(WAKE_PAYLOAD) {
                    on_wake();
                }
                let mut bytes_written: u32 = 0;
                let _ = unsafe {
                    WriteFile(
                        pipe.as_raw(),
                        WAKE_ACK.as_ptr() as *const c_void,
                        WAKE_ACK.len() as u32,
                        &mut bytes_written,
                        std::ptr::null_mut(),
                    )
                };
                let _ = unsafe { FlushFileBuffers(pipe.as_raw()) };
            }

            unsafe {
                DisconnectNamedPipe(pipe.as_raw());
            }
        }
    }

    pub(super) fn send_pipe_payload_with_retries(
        pipe_name: &str,
        payload: &[u8],
        max_attempts: usize,
    ) -> bool {
        let wide = to_wide_null(pipe_name);
        let attempts = max_attempts.max(1);
        for attempt in 0..attempts {
            let raw = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null_mut(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                )
            };
            if let Some(handle) = OwnedWinHandle::from_raw(raw) {
                let mut bytes_written: u32 = 0;
                let write_ok = unsafe {
                    WriteFile(
                        handle.as_raw(),
                        payload.as_ptr() as *const c_void,
                        payload.len() as u32,
                        &mut bytes_written,
                        std::ptr::null_mut(),
                    )
                };
                if write_ok != 0 && bytes_written as usize == payload.len() {
                    let _ = unsafe { FlushFileBuffers(handle.as_raw()) };
                    let mut ack = [0u8; 16];
                    let mut ack_read: u32 = 0;
                    let _ = unsafe {
                        ReadFile(
                            handle.as_raw(),
                            ack.as_mut_ptr() as *mut c_void,
                            ack.len() as u32,
                            &mut ack_read,
                            std::ptr::null_mut(),
                        )
                    };
                    return true;
                }
                return false;
            }

            if attempt + 1 >= attempts {
                break;
            }
            let err = unsafe { GetLastError() };
            if err == ERROR_PIPE_BUSY {
                unsafe {
                    WaitNamedPipeW(wide.as_ptr(), 300);
                }
            } else if err == ERROR_FILE_NOT_FOUND {
                std::thread::sleep(std::time::Duration::from_millis(100));
            } else {
                break;
            }
        }
        false
    }

    pub(super) fn send_wakeup_signal_to_pipe(pipe_name: &str, max_attempts: usize) -> bool {
        send_pipe_payload_with_retries(pipe_name, b"WAKE\n", max_attempts)
    }
}

/// Acquires the per-user Windows single-instance Named Mutex.
///
/// - Returns `true` when this process is the primary instance (and keeps the mutex alive
///   for the lifetime of the process).
/// - Returns `false` when another PrismDesk instance is already running; unless
///   `start_minimized` is `true`, sends a local Named Pipe wakeup ping so the running
///   instance restores and focuses its main window from the system tray.
pub fn acquire_single_instance_or_wake(start_minimized: bool) -> bool {
    #[cfg(windows)]
    {
        match win_single_instance::try_acquire_named_mutex(SINGLE_INSTANCE_MUTEX_NAME) {
            Ok(Some(handle)) => {
                win_single_instance::store_primary_mutex(handle);
                true
            }
            Ok(None) => {
                if !start_minimized {
                    win_single_instance::allow_foreground_handoff();
                    let _ = win_single_instance::send_wakeup_signal_to_pipe(
                        SINGLE_INSTANCE_WAKE_PIPE,
                        12,
                    );
                }
                false
            }
            Err(_) => true,
        }
    }

    #[cfg(not(windows))]
    {
        let _ = start_minimized;
        true
    }
}

#[cfg(windows)]
fn spawn_wakeup_pipe_listener_on_pipe<F>(
    pipe_name: &str,
    stop_flag: Arc<AtomicBool>,
    on_wake: F,
) -> Result<std::thread::JoinHandle<()>, String>
where
    F: FnMut() + Send + 'static,
{
    let pipe = win_single_instance::create_wakeup_pipe(pipe_name)
        .map_err(|code| format!("CreateNamedPipeW({pipe_name}) 失败，Win32 错误码={code}"))?;
    std::thread::Builder::new()
        .name("prismdesk-single-instance-wake".to_string())
        .spawn(move || {
            win_single_instance::serve_wakeup_pipe(pipe, stop_flag, on_wake);
        })
        .map_err(|e| format!("无法启动单实例唤醒监听线程：{e}"))
}

/// Spawns the lightweight background Named Pipe listener in the primary running instance
/// so duplicate launches restore and focus the existing PrismDesk main window.
pub fn spawn_single_instance_wakeup_listener<R: Runtime>(app: AppHandle<R>) {
    #[cfg(windows)]
    {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let app_handle = app;
        if let Err(err) =
            spawn_wakeup_pipe_listener_on_pipe(SINGLE_INSTANCE_WAKE_PIPE, stop_flag, move || {
                show_main_window(&app_handle);
                logger::log_entry(
                    LogLevel::Info,
                    LogComponent::App,
                    "prismdesk::tray",
                    "检测到重复启动请求，已唤出当前托盘中的 PrismDesk 主窗口",
                );
            })
        {
            logger::log_entry(
                LogLevel::Warn,
                LogComponent::App,
                "prismdesk::tray",
                format!("单实例唤醒管道监听初始化失败：{}", err),
            );
        }
    }

    #[cfg(not(windows))]
    {
        let _ = app;
    }
}

pub fn show_main_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

pub fn hide_main_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}

pub fn toggle_main_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        let visible = window.is_visible().unwrap_or(true);
        if visible {
            let _ = window.hide();
        } else {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
    }
}

pub fn setup_tray<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let show_hide = MenuItem::with_id(app, MENU_SHOW_HIDE, "显示 / 隐藏 PrismDesk", true, None::<&str>)?;
    let toggle_host = MenuItem::with_id(app, MENU_TOGGLE_HOST, "切换本机被控宿主服务", true, None::<&str>)?;

    let cfg = config::get_config_snapshot();
    let recent_submenu = if cfg.recent_hosts.is_empty() {
        let empty = MenuItem::with_id(app, "tray_recent_empty", "暂无最近设备", false, None::<&str>)?;
        Submenu::with_items(app, "快速连接最近设备", true, &[&empty])?
    } else {
        let mut items: Vec<MenuItem<R>> = Vec::new();
        for host_ip in cfg.recent_hosts.iter().take(5) {
            let label = cfg
                .paired_hosts
                .iter()
                .find(|h| h.host_ip == *host_ip)
                .map(|h| format!("{} ({})", h.host_name, h.host_ip))
                .unwrap_or_else(|| host_ip.clone());
            let id = format!("{}{}", MENU_RECENT_PREFIX, host_ip);
            items.push(MenuItem::with_id(app, id, label, true, None::<&str>)?);
        }
        let refs: Vec<&dyn tauri::menu::IsMenuItem<R>> = items
            .iter()
            .map(|i| i as &dyn tauri::menu::IsMenuItem<R>)
            .collect();
        Submenu::with_items(app, "快速连接最近设备", true, &refs)?
    };

    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "退出 PrismDesk", true, None::<&str>)?;

    let menu = Menu::with_items(app, &[&show_hide, &toggle_host, &recent_submenu, &sep, &quit])?;

    let mut builder = TrayIconBuilder::with_id("prismdesk-tray")
        .tooltip(format!(
            "PrismDesk v{} — 个人一体远程桌面",
            env!("CARGO_PKG_VERSION")
        ))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            let id = event.id.as_ref();
            if id == MENU_SHOW_HIDE {
                toggle_main_window(app);
            } else if id == MENU_TOGGLE_HOST {
                let status = crate::host_ipc::toggle_host_service_from_tray();
                logger::log_entry(
                    LogLevel::Info,
                    LogComponent::Host,
                    "prismdesk::tray",
                    format!("托盘切换宿主服务：{}", status),
                );
            } else if let Some(host_ip) = id.strip_prefix(MENU_RECENT_PREFIX) {
                show_main_window(app);
                let _ = app.emit(TRAY_QUICK_CONNECT_EVENT, host_ip.to_string());
                logger::log_entry(
                    LogLevel::Info,
                    LogComponent::App,
                    "prismdesk::tray",
                    format!("托盘快速连接目标：{}", host_ip),
                );
            } else if id == MENU_QUIT {
                logger::log_entry(
                    LogLevel::Info,
                    LogComponent::App,
                    "prismdesk::tray",
                    "正在断开本地原生会话并退出 PrismDesk",
                );
                cleanup_background_processes_on_exit();
                app.exit(0);
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            } else if let TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    let _tray = builder.build(app)?;
    Ok(())
}

fn cleanup_background_processes_on_exit() {
    crate::native_client::stop_all_local_sessions_silent();
    crate::network::shutdown_net_daemon_if_running();
    crate::host_ipc::shutdown_managed_user_service_if_running();
}

fn notify_if_display_profile_changed<R: Runtime>(window: &tauri::Window<R>) {
    #[cfg(windows)]
    let hwnd_raw = window.hwnd().ok().map(|h| h.0 as isize);
    #[cfg(not(windows))]
    let hwnd_raw: Option<isize> = None;

    let profile = crate::native_client::probe_display_profile_for_hwnd(hwnd_raw);
    let sig = (
        profile.width,
        profile.height,
        profile.refresh_hz,
        profile.dpi_scale_percent,
        profile.device_name.clone(),
    );

    let changed = {
        let store = LAST_DISPLAY_SIGNATURE.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = store.lock() {
            if guard.as_ref() != Some(&sig) {
                *guard = Some(sig);
                true
            } else {
                false
            }
        } else {
            false
        }
    };

    if changed {
        let _ = window.emit(DISPLAY_PROFILE_CHANGED_EVENT, &profile);
    }
}

pub fn handle_main_window_event<R: Runtime>(window: &tauri::Window<R>, event: &WindowEvent) {
    match event {
        WindowEvent::CloseRequested { api, .. } => {
            let cfg = config::get_config_snapshot();
            if cfg.minimize_to_tray_on_close {
                api.prevent_close();
                let _ = window.hide();
                logger::log_entry(
                    LogLevel::Info,
                    LogComponent::App,
                    "prismdesk::tray",
                    "主窗口已最小化至系统托盘继续常驻",
                );
            } else {
                cleanup_background_processes_on_exit();
            }
        }
        WindowEvent::Moved(_)
        | WindowEvent::ScaleFactorChanged { .. }
        | WindowEvent::Focused(true) => {
            notify_if_display_profile_changed(window);
        }
        _ => {}
    }
}

#[tauri::command]
pub fn hide_to_tray(app: AppHandle) -> Result<bool, String> {
    hide_main_window(&app);
    logger::log_entry(
        LogLevel::Info,
        LogComponent::App,
        "prismdesk::tray",
        "用户主动最小化主窗口至系统托盘",
    );
    Ok(true)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_test_suffix() -> String {
        static COUNTER: AtomicUsize = AtomicUsize::new(1);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("{}_{}_{}", std::process::id(), seq, nanos)
    }

    #[test]
    fn single_instance_wakeup_pipe_roundtrip() {
        let pipe_name = format!(r"\\.\pipe\PrismDeskWakeTest_{}", unique_test_suffix());
        let stop_flag = Arc::new(AtomicBool::new(false));
        let wake_count = Arc::new(AtomicUsize::new(0));
        let wake_counter = Arc::clone(&wake_count);

        let listener = spawn_wakeup_pipe_listener_on_pipe(
            &pipe_name,
            Arc::clone(&stop_flag),
            move || {
                wake_counter.fetch_add(1, Ordering::SeqCst);
            },
        )
        .expect("test wakeup pipe listener should start");

        assert!(
            win_single_instance::send_wakeup_signal_to_pipe(&pipe_name, 5),
            "first wakeup signal should succeed"
        );
        assert!(
            win_single_instance::send_wakeup_signal_to_pipe(&pipe_name, 5),
            "second wakeup signal should succeed"
        );
        assert_eq!(wake_count.load(Ordering::SeqCst), 2);

        // Clean shutdown: set stop_flag and nudge ConnectNamedPipe without triggering wake.
        stop_flag.store(true, Ordering::Release);
        let _ = win_single_instance::send_pipe_payload_with_retries(&pipe_name, b"NOOP\n", 2);
        listener.join().expect("listener thread should exit cleanly");
        assert_eq!(wake_count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn single_instance_named_mutex_detects_duplicate_and_releases_on_drop() {
        let mutex_name = format!(r"Local\PrismDeskMutexTest_{}", unique_test_suffix());

        let first = win_single_instance::try_acquire_named_mutex(&mutex_name)
            .expect("first mutex creation should succeed");
        assert!(first.is_some(), "first instance should own the mutex");

        let second = win_single_instance::try_acquire_named_mutex(&mutex_name)
            .expect("duplicate mutex check should succeed");
        assert!(
            second.is_none(),
            "second instance must detect ERROR_ALREADY_EXISTS"
        );

        drop(first);

        let third = win_single_instance::try_acquire_named_mutex(&mutex_name)
            .expect("mutex acquisition after release should succeed");
        assert!(
            third.is_some(),
            "mutex should be acquirable again after primary handle drops"
        );
    }

    #[test]
    fn wakeup_signal_returns_false_when_pipe_does_not_exist() {
        let missing_pipe = format!(r"\\.\pipe\PrismDeskMissingTest_{}", unique_test_suffix());
        assert!(!win_single_instance::send_wakeup_signal_to_pipe(
            &missing_pipe,
            1
        ));
    }
}
