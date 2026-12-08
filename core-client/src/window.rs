//! Native Win32 streaming window owned directly by `PrismDesk.exe`.
//!
//! Features:
//! - Runs inside `PrismDesk.exe` (same process, zero external `Moonlight.exe`).
//! - Supports Windowed, Borderless, and Fullscreen modes with live switching (`Ctrl+Alt+Shift+X`).
//! - Embeds the native top-center compact auto-hiding HUD pill (`hud.rs`) with live latency,
//!   core actions (`全屏`, `隐私`, `···`, `断开`), and a right-click / `···` context menu
//!   for Remote Lock, Remote Shutdown (with confirmation dialog), Pin, and System Keys.
//! - Translates mouse/keyboard input directly to `moonlight-common-c` via `input.rs`.
//! - Closing the streaming window disconnects ONLY the local session (`LiStopConnection`),
//!   leaving both the remote host app and `PrismDesk.exe` (in tray/dashboard) alive.

use crate::decoder::{compute_aspect_fit_rect, DecoderMetrics};
use crate::ffi;
use crate::hud::{HudButton, HudLayout, HudState, HudVisibilityMode, HudVisualState};
use crate::input::{InputState, LocalShortcutAction};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    FillRect, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MonitorFromWindow, SelectObject,
    SetBkMode, SetTextColor, DT_CENTER, DT_SINGLELINE, DT_VCENTER, FW_MEDIUM, HBRUSH, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT, TRANSPARENT,
};
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_RCONTROL, VK_RMENU, VK_RSHIFT,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos, GetMessageW, GetParent,
    GetWindowLongPtrW, GetWindowRect, KillTimer, LoadCursorW, MessageBoxW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TrackPopupMenu, TranslateMessage, GWLP_USERDATA, GWL_STYLE, HWND_TOP,
    IDC_ARROW, IDC_HAND, IDYES, MA_NOACTIVATE, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, SC_KEYMENU, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOOWNERZORDER, SW_SHOW, SW_SHOWNOACTIVATE, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TPM_TOPALIGN, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
    WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE, WM_SYSCOMMAND, WM_SYSKEYDOWN,
    WM_SYSKEYUP, WM_TIMER, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW, WINDOW_EX_STYLE, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

/// Context menu command IDs for the HUD `···` / right-click menu.
#[cfg(windows)]
const HUD_MENU_LOCK: u32 = 4001;
#[cfg(windows)]
const HUD_MENU_SHUTDOWN: u32 = 4002;
#[cfg(windows)]
const HUD_MENU_PIN: u32 = 4003;
#[cfg(windows)]
const HUD_MENU_CAPTURE_SYS_KEYS: u32 = 4004;
#[cfg(windows)]
const HUD_MENU_DISCONNECT: u32 = 4005;

/// Win32 `WM_MOUSELEAVE` message ID (`0x02A3`).
#[cfg(windows)]
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamWindowMode {
    Windowed,
    Borderless,
    Fullscreen,
}

#[derive(Debug, Clone)]
pub struct StreamWindowConfig {
    pub title: String,
    pub host_name: String,
    pub codec_label: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub window_mode: StreamWindowMode,
    pub capture_sys_keys: bool,
}

pub struct StreamWindowHandle {
    hwnd_raw: Arc<AtomicIsize>,
    hud_hwnd_raw: Arc<AtomicIsize>,
    closed: Arc<AtomicBool>,
    first_frame_presented: Arc<AtomicBool>,
    created_at: Instant,
    hud_state: Arc<Mutex<HudState>>,
    join_handle: Mutex<Option<JoinHandle<()>>>,
}

impl StreamWindowHandle {
    pub fn hwnd_raw(&self) -> isize {
        self.hwnd_raw.load(Ordering::Acquire)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub fn mark_frame_presented(&self) {
        let was_presented = self.first_frame_presented.swap(true, Ordering::AcqRel);
        if !was_presented {
            let now_ms = self.created_at.elapsed().as_millis() as u64;
            if let Ok(mut h) = self.hud_state.lock() {
                h.reset_initial_peek(now_ms);
            }
        }
    }

    pub fn update_status(&self, status: impl Into<String>) {
        if let Ok(mut h) = self.hud_state.lock() {
            h.status_text = status.into();
        }
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 && !self.first_frame_presented.load(Ordering::Acquire) {
                unsafe {
                    let _ = InvalidateRect(HWND(raw as *mut _), None, false);
                }
            }
        }
    }

    pub fn update_metrics(&self, metrics: &DecoderMetrics) {
        if metrics.frames_rendered > 0 {
            self.mark_frame_presented();
        }
        if let Ok(mut h) = self.hud_state.lock() {
            h.live_fps = metrics.current_fps;
            if metrics.decoded_width >= 16 && metrics.decoded_height >= 16 {
                h.width = metrics.decoded_width;
                h.height = metrics.decoded_height;
            }
            if !metrics.codec_label.is_empty() {
                h.codec_label = metrics.codec_label.clone();
            }
            if let Some((rtt, _var)) = ffi::estimated_rtt_ms() {
                h.rtt_ms = Some(rtt);
            }
        }
    }

    /// Updates the brief visual feedback badge on the HUD after remote power RPC finishes.
    pub fn notify_shutdown_result(&self, ok: bool) {
        let now_ms = self.created_at.elapsed().as_millis() as u64;
        if let Ok(mut h) = self.hud_state.lock() {
            h.set_action_feedback(if ok { "已关机" } else { "关机失败" }, !ok, now_ms);
            h.peek_for_feedback(now_ms);
        }
        self.invalidate_hud();
    }

    /// Updates the brief visual feedback badge on the HUD after remote lock RPC finishes.
    pub fn notify_lock_result(&self, ok: bool) {
        let now_ms = self.created_at.elapsed().as_millis() as u64;
        if let Ok(mut h) = self.hud_state.lock() {
            h.set_action_feedback(if ok { "已锁屏" } else { "锁屏失败" }, !ok, now_ms);
            h.peek_for_feedback(now_ms);
        }
        self.invalidate_hud();
    }

    /// Silently syncs initial host privacy state queried shortly after session connect.
    pub fn sync_initial_privacy_state(&self, active: bool, supported: bool) {
        let now_ms = self.created_at.elapsed().as_millis() as u64;
        if let Ok(mut h) = self.hud_state.lock() {
            if supported {
                h.apply_privacy_state(active, false, now_ms);
            } else {
                h.mark_privacy_unsupported(false, now_ms);
            }
        }
        self.invalidate_hud();
    }

    /// Updates HUD privacy state and displays brief badge feedback after a live privacy toggle RPC.
    pub fn notify_privacy_toggle_result(&self, active: Option<bool>, supported: bool) {
        let now_ms = self.created_at.elapsed().as_millis() as u64;
        if let Ok(mut h) = self.hud_state.lock() {
            if !supported {
                h.mark_privacy_unsupported(true, now_ms);
            } else if let Some(is_active) = active {
                h.apply_privacy_state(is_active, true, now_ms);
            } else {
                h.set_privacy_feedback("失败", now_ms);
            }
            h.peek_for_feedback(now_ms);
        }
        self.invalidate_hud();
    }

    fn invalidate_hud(&self) {
        #[cfg(windows)]
        {
            let raw = self.hud_hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    let _ = InvalidateRect(HWND(raw as *mut _), None, false);
                }
            }
        }
    }

    /// Requests clean closure of the native streaming window.
    pub fn request_close(&self) {
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(HWND(raw as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
        self.closed.store(true, Ordering::Release);
    }

    pub fn join(&self) {
        if let Ok(mut guard) = self.join_handle.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

#[cfg(windows)]
struct WindowContext {
    input: InputState,
    hud: Arc<Mutex<HudState>>,
    hud_hwnd: HWND,
    created_at: Instant,
    dpi_scale: f32,
    hud_tracking_mouse: bool,
    last_hud_visual: HudVisualState,
    last_hud_parent_w: i32,
    last_rtt_poll_ms: u64,
    is_fullscreen: bool,
    saved_windowed_rect: RECT,
    buttons_held_mask: u8,
    first_frame_presented: Arc<AtomicBool>,
    on_resize: Arc<dyn Fn(u32, u32) + Send + Sync>,
    on_disconnect: Arc<dyn Fn() + Send + Sync>,
    on_toggle_privacy: Arc<dyn Fn(bool) + Send + Sync>,
    on_remote_lock: Arc<dyn Fn() + Send + Sync>,
    on_remote_shutdown: Arc<dyn Fn() + Send + Sync>,
    log_fn: Arc<dyn Fn(&str) + Send + Sync>,
    forward_input: Arc<AtomicBool>,
}

#[cfg(windows)]
impl WindowContext {
    fn now_ms(&self) -> u64 {
        self.created_at.elapsed().as_millis() as u64
    }
}

#[cfg(windows)]
const HUD_TIMER_ID: usize = 1001;
#[cfg(windows)]
const HUD_TIMER_INTERVAL_MS: u32 = 100;
#[cfg(windows)]
const HUD_RTT_POLL_INTERVAL_MS: u64 = 500;

/// Spawns a dedicated Win32 message-loop thread creating the native streaming window + HUD child bar.
#[allow(clippy::too_many_arguments)]
pub fn spawn_stream_window(
    config: StreamWindowConfig,
    forward_input: Arc<AtomicBool>,
    on_resize: Arc<dyn Fn(u32, u32) + Send + Sync>,
    on_disconnect: Arc<dyn Fn() + Send + Sync>,
    on_toggle_privacy: Arc<dyn Fn(bool) + Send + Sync>,
    on_remote_lock: Arc<dyn Fn() + Send + Sync>,
    on_remote_shutdown: Arc<dyn Fn() + Send + Sync>,
    log_fn: Arc<dyn Fn(&str) + Send + Sync>,
) -> Result<StreamWindowHandle, String> {
    let hwnd_raw = Arc::new(AtomicIsize::new(0));
    let hud_hwnd_raw = Arc::new(AtomicIsize::new(0));
    let closed = Arc::new(AtomicBool::new(false));
    let first_frame_presented = Arc::new(AtomicBool::new(false));
    let created_at = Instant::now();
    let is_fs = matches!(
        config.window_mode,
        StreamWindowMode::Borderless | StreamWindowMode::Fullscreen
    );
    let hud_state = Arc::new(Mutex::new(HudState::new(
        config.host_name.clone(),
        config.codec_label.clone(),
        config.width,
        config.height,
        config.fps,
        is_fs,
        config.capture_sys_keys,
    )));

    #[cfg(windows)]
    {
        let (tx, rx) = std::sync::mpsc::channel::<Result<isize, String>>();
        let hwnd_raw_bg = hwnd_raw.clone();
        let hud_hwnd_raw_bg = hud_hwnd_raw.clone();
        let closed_bg = closed.clone();
        let first_frame_bg = first_frame_presented.clone();
        let hud_bg = hud_state.clone();

        let join_handle = thread::Builder::new()
            .name("prismdesk-stream-window".to_string())
            .spawn(move || {
                run_win32_window_loop(
                    config,
                    hud_bg,
                    created_at,
                    forward_input,
                    first_frame_bg,
                    on_resize,
                    on_disconnect,
                    on_toggle_privacy,
                    on_remote_lock,
                    on_remote_shutdown,
                    log_fn,
                    hwnd_raw_bg,
                    hud_hwnd_raw_bg,
                    closed_bg,
                    tx,
                );
            })
            .map_err(|e| format!("failed to spawn stream window thread: {e}"))?;

        let created_hwnd = rx
            .recv()
            .map_err(|_| "stream window thread terminated before HWND creation".to_string())??;
        hwnd_raw.store(created_hwnd, Ordering::Release);

        Ok(StreamWindowHandle {
            hwnd_raw,
            hud_hwnd_raw,
            closed,
            first_frame_presented,
            created_at,
            hud_state,
            join_handle: Mutex::new(Some(join_handle)),
        })
    }

    #[cfg(not(windows))]
    {
        let _ = (
            forward_input,
            on_resize,
            on_disconnect,
            on_toggle_privacy,
            on_remote_lock,
            on_remote_shutdown,
            log_fn,
        );
        Ok(StreamWindowHandle {
            hwnd_raw,
            hud_hwnd_raw,
            closed,
            first_frame_presented,
            created_at,
            hud_state,
            join_handle: Mutex::new(None),
        })
    }
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn run_win32_window_loop(
    config: StreamWindowConfig,
    hud: Arc<Mutex<HudState>>,
    created_at: Instant,
    forward_input: Arc<AtomicBool>,
    first_frame_presented: Arc<AtomicBool>,
    on_resize: Arc<dyn Fn(u32, u32) + Send + Sync>,
    on_disconnect: Arc<dyn Fn() + Send + Sync>,
    on_toggle_privacy: Arc<dyn Fn(bool) + Send + Sync>,
    on_remote_lock: Arc<dyn Fn() + Send + Sync>,
    on_remote_shutdown: Arc<dyn Fn() + Send + Sync>,
    log_fn: Arc<dyn Fn(&str) + Send + Sync>,
    hwnd_raw_slot: Arc<AtomicIsize>,
    hud_hwnd_raw_slot: Arc<AtomicIsize>,
    closed_flag: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::Sender<Result<isize, String>>,
) {
    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name: Vec<u16> = "PrismDeskNativeStreamWindow\0".encode_utf16().collect();
        let hud_class_name: Vec<u16> = "PrismDeskNativeHudPill\0".encode_utf16().collect();

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(stream_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(std::ptr::null_mut()),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let hud_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(hud_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(std::ptr::null_mut()),
            lpszClassName: PCWSTR(hud_class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&hud_wc);

        let title_wide: Vec<u16> = format!("{}\0", config.title).encode_utf16().collect();
        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_VISIBLE;

        // Compute an aspect-accurate client rect sized for physical pixels (up to primary work area),
        // rather than clamping the outer frame to 1920x1080 which squishes client area to ~1904x1041.
        let mut work_w = 1920i32;
        let mut work_h = 1040i32;
        let mut work_left = 0i32;
        let mut work_top = 0i32;
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let ww = mi.rcWork.right - mi.rcWork.left;
            let wh = mi.rcWork.bottom - mi.rcWork.top;
            if ww >= 640 && wh >= 400 {
                work_w = ww;
                work_h = wh;
                work_left = mi.rcWork.left;
                work_top = mi.rcWork.top;
            }
        }

        // Measure non-client chrome overhead so we size the exact client rect cleanly
        let mut chrome_rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let _ = AdjustWindowRectEx(&mut chrome_rc, style, false, WINDOW_EX_STYLE(0));
        let chrome_w = chrome_rc.right - chrome_rc.left;
        let chrome_h = chrome_rc.bottom - chrome_rc.top;
        let max_client_w = (work_w - chrome_w - 16).max(640) as u32;
        let max_client_h = (work_h - chrome_h - 16).max(400) as u32;

        // Target 1:1 physical client pixels when it fits, or largest aspect-preserving client rect
        let target_src_w = config.width.max(640);
        let target_src_h = config.height.max(400);
        let (desired_cw, desired_ch) =
            if target_src_w <= max_client_w && target_src_h <= max_client_h {
                (target_src_w, target_src_h)
            } else {
                let (fl, ft, fr, fb) =
                    compute_aspect_fit_rect(target_src_w, target_src_h, max_client_w, max_client_h);
                ((fr - fl).max(640) as u32, (fb - ft).max(400) as u32)
            };

        let mut win_rc = RECT {
            left: 0,
            top: 0,
            right: desired_cw as i32,
            bottom: desired_ch as i32,
        };
        let _ = AdjustWindowRectEx(&mut win_rc, style, false, WINDOW_EX_STYLE(0));
        let init_w = (win_rc.right - win_rc.left).max(640);
        let init_h = (win_rc.bottom - win_rc.top).max(400);
        let init_x = work_left + ((work_w - init_w) / 2).max(0);
        let init_y = work_top + ((work_h - init_h) / 2).max(0);

        let hwnd = match CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title_wide.as_ptr()),
            style,
            init_x,
            init_y,
            init_w,
            init_h,
            None,
            None,
            hinstance,
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("CreateWindowExW failed: {e}")));
                closed_flag.store(true, Ordering::Release);
                return;
            }
        };

        let dpi_scale = crate::hud::get_window_dpi_scale(hwnd);
        let mut client_rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut client_rect);
        let client_w = client_rect.right - client_rect.left;
        let layout = HudLayout::compute_scaled(client_w, dpi_scale);
        let hud_w = layout.pill_right - layout.pill_left;
        let hud_h = layout.pill_bottom - layout.pill_top;

        let hud_hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE,
            PCWSTR(hud_class_name.as_ptr()),
            PCWSTR::null(),
            WS_CHILD,
            layout.pill_left,
            layout.pill_top,
            hud_w,
            hud_h,
            hwnd,
            None,
            hinstance,
            None,
        )
        .unwrap_or_default();

        if !hud_hwnd.0.is_null() {
            hud_hwnd_raw_slot.store(hud_hwnd.0 as isize, Ordering::Release);
            crate::hud::apply_hud_window_region(
                hud_hwnd,
                hud_w,
                hud_h,
                HudVisualState::Expanded,
                dpi_scale,
            );
            let _ = ShowWindow(hud_hwnd, SW_SHOWNOACTIVATE);
        }

        let mut saved_rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut saved_rect);

        let ctx = Box::new(WindowContext {
            input: InputState::new(config.capture_sys_keys),
            hud: hud.clone(),
            hud_hwnd,
            created_at,
            dpi_scale,
            hud_tracking_mouse: false,
            last_hud_visual: HudVisualState::Expanded,
            last_hud_parent_w: client_w,
            last_rtt_poll_ms: 0,
            is_fullscreen: false,
            saved_windowed_rect: saved_rect,
            buttons_held_mask: 0,
            first_frame_presented,
            on_resize,
            on_disconnect,
            on_toggle_privacy,
            on_remote_lock,
            on_remote_shutdown,
            log_fn,
            forward_input,
        });
        let ctx_ptr = Box::into_raw(ctx);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx_ptr as isize);
        if !hud_hwnd.0.is_null() {
            SetWindowLongPtrW(hud_hwnd, GWLP_USERDATA, ctx_ptr as isize);
        }

        if matches!(
            config.window_mode,
            StreamWindowMode::Borderless | StreamWindowMode::Fullscreen
        ) {
            toggle_borderless_fullscreen(hwnd, &mut *ctx_ptr);
        }

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
        let _ = SetTimer(hwnd, HUD_TIMER_ID, HUD_TIMER_INTERVAL_MS, None);

        hwnd_raw_slot.store(hwnd.0 as isize, Ordering::Release);
        let _ = ready_tx.send(Ok(hwnd.0 as isize));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        hwnd_raw_slot.store(0, Ordering::Release);
        hud_hwnd_raw_slot.store(0, Ordering::Release);
        closed_flag.store(true, Ordering::Release);

        // Reclaim WindowContext safely after message loop finishes (WM_NCDESTROY already cleared GWLP_USERDATA)
        drop(Box::from_raw(ctx_ptr));
    }
}

#[cfg(windows)]
unsafe fn toggle_borderless_fullscreen(hwnd: HWND, ctx: &mut WindowContext) {
    if !ctx.is_fullscreen {
        let _ = GetWindowRect(hwnd, &mut ctx.saved_windowed_rect);
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut mi).as_bool() {
            let r = mi.rcMonitor;
            SetWindowLongPtrW(
                hwnd,
                GWL_STYLE,
                (WS_POPUP | WS_CLIPCHILDREN | WS_VISIBLE).0 as isize,
            );
            let _ = SetWindowPos(
                hwnd,
                HWND_TOP,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_FRAMECHANGED | SWP_NOOWNERZORDER,
            );
            ctx.is_fullscreen = true;
        }
    } else {
        SetWindowLongPtrW(
            hwnd,
            GWL_STYLE,
            (WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_VISIBLE).0 as isize,
        );
        let r = ctx.saved_windowed_rect;
        let _ = SetWindowPos(
            hwnd,
            HWND_TOP,
            r.left,
            r.top,
            (r.right - r.left).max(960),
            (r.bottom - r.top).max(540),
            SWP_FRAMECHANGED | SWP_NOOWNERZORDER,
        );
        ctx.is_fullscreen = false;
    }

    if let Ok(mut h) = ctx.hud.lock() {
        h.is_fullscreen = ctx.is_fullscreen;
    }
    sync_hud_window(hwnd, ctx, true);
}

/// Synchronizes the HUD child window geometry, rounded clipping region, and visibility
/// with the current `HudVisualState` without ever stealing keyboard focus.
#[cfg(windows)]
unsafe fn sync_hud_window(parent: HWND, ctx: &mut WindowContext, force_geometry: bool) {
    if ctx.hud_hwnd.0.is_null() {
        return;
    }
    let visual = ctx
        .hud
        .lock()
        .map(|h| h.visual_state())
        .unwrap_or(HudVisualState::Expanded);

    let mut rc = RECT::default();
    let _ = GetClientRect(parent, &mut rc);
    let client_w = (rc.right - rc.left).max(1);
    let prev_visual = ctx.last_hud_visual;
    let geometry_changed =
        force_geometry || visual != prev_visual || client_w != ctx.last_hud_parent_w;

    ctx.last_hud_visual = visual;
    ctx.last_hud_parent_w = client_w;

    match visual {
        HudVisualState::CollapsedTab => {
            if geometry_changed {
                let (l, t, r, b) = HudLayout::compute_tab_rect(client_w, ctx.dpi_scale);
                let w = (r - l).max(16);
                let h = (b - t).max(4);
                let _ = SetWindowPos(
                    ctx.hud_hwnd,
                    HWND_TOP,
                    l,
                    t,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
                crate::hud::apply_hud_window_region(
                    ctx.hud_hwnd,
                    w,
                    h,
                    HudVisualState::CollapsedTab,
                    ctx.dpi_scale,
                );
            }
            let _ = ShowWindow(ctx.hud_hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(ctx.hud_hwnd, None, false);
            if prev_visual == HudVisualState::Expanded {
                // Repaint newly uncovered strip beneath the collapsed pull-tab
                let _ = InvalidateRect(parent, None, false);
            }
        }
        HudVisualState::Expanded => {
            if geometry_changed {
                let layout = HudLayout::compute_scaled(client_w, ctx.dpi_scale);
                let w = (layout.pill_right - layout.pill_left).max(120);
                let h = (layout.pill_bottom - layout.pill_top).max(24);
                let _ = SetWindowPos(
                    ctx.hud_hwnd,
                    HWND_TOP,
                    layout.pill_left,
                    layout.pill_top,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
                crate::hud::apply_hud_window_region(
                    ctx.hud_hwnd,
                    w,
                    h,
                    HudVisualState::Expanded,
                    ctx.dpi_scale,
                );
            }
            let _ = ShowWindow(ctx.hud_hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(ctx.hud_hwnd, None, false);
        }
    }
}

#[cfg(windows)]
unsafe fn sync_input_modifiers_from_os(input: &mut InputState) {
    let down = |vk: i32| ((GetKeyState(vk) as u16) & 0x8000) != 0;
    input.sync_modifiers(
        down(VK_LCONTROL.0 as i32),
        down(VK_RCONTROL.0 as i32),
        down(VK_LMENU.0 as i32),
        down(VK_RMENU.0 as i32),
        down(VK_LSHIFT.0 as i32),
        down(VK_RSHIFT.0 as i32),
    );
}

#[cfg(windows)]
unsafe fn apply_shortcut(hwnd: HWND, ctx: &mut WindowContext, action: LocalShortcutAction) {
    match action {
        LocalShortcutAction::DisconnectLocal => {
            (ctx.log_fn)("快捷键 Ctrl+Alt+Shift+Q 触发本地安全断开（不关闭远端应用）");
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        LocalShortcutAction::ToggleFullscreen => {
            toggle_borderless_fullscreen(hwnd, ctx);
            (ctx.log_fn)(&format!(
                "切换串流窗口模式: fullscreen={}",
                ctx.is_fullscreen
            ));
        }
        LocalShortcutAction::ToggleCaptureSysKeys => {
            ctx.input.capture_sys_keys = !ctx.input.capture_sys_keys;
            if let Ok(mut h) = ctx.hud.lock() {
                h.capture_sys_keys = ctx.input.capture_sys_keys;
            }
            (ctx.log_fn)(&format!(
                "系统键捕获 (Alt+Tab/Win): {}",
                if ctx.input.capture_sys_keys {
                    "已开启"
                } else {
                    "保持本地"
                }
            ));
        }
        LocalShortcutAction::TogglePrivacy => {
            trigger_privacy_toggle(hwnd, ctx);
        }
    }
}

#[cfg(windows)]
unsafe fn trigger_privacy_toggle(parent: HWND, ctx: &mut WindowContext) {
    let now_ms = ctx.now_ms();
    let toggle_target = if let Ok(mut h) = ctx.hud.lock() {
        if !h.privacy_supported {
            h.set_privacy_feedback("不支持", now_ms);
            h.peek_for_feedback(now_ms);
            None
        } else {
            let enable = !h.privacy_active;
            h.set_privacy_feedback("切换中", now_ms);
            h.peek_for_feedback(now_ms);
            Some(enable)
        }
    } else {
        None
    };

    sync_hud_window(parent, ctx, false);
    if !ctx.hud_hwnd.0.is_null() {
        let _ = InvalidateRect(ctx.hud_hwnd, None, false);
    }

    match toggle_target {
        Some(enable) => {
            (ctx.log_fn)(if enable {
                "正在开启远端隐私防窥模式..."
            } else {
                "正在关闭远端隐私防窥模式..."
            });
            (ctx.on_toggle_privacy)(enable);
        }
        None => {
            (ctx.log_fn)("当前远端主机不支持 /privacy 隐私控制接口（旧版主机）");
        }
    }
}

#[cfg(windows)]
unsafe fn paint_obsidian_backdrop(hwnd: HWND, status_text: &str) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    // Obsidian #0B0E14 (COLORREF = 0x00BBGGRR)
    let bg_brush = CreateSolidBrush(COLORREF(0x00140E0B));
    let _ = FillRect(hdc, &rc, bg_brush);
    let _ = DeleteObject(bg_brush);

    if !status_text.is_empty() {
        let font_name: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
        let font = CreateFontW(
            -16,
            0,
            0,
            0,
            FW_MEDIUM.0 as i32,
            0,
            0,
            0,
            0,
            0,
            0,
            5,
            0,
            PCWSTR(font_name.as_ptr()),
        );
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(0x00C8B8A8));
        let mut wide: Vec<u16> = status_text.encode_utf16().collect();
        let _ = DrawTextW(
            hdc,
            &mut wide,
            &mut rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        SelectObject(hdc, old_font);
        let _ = DeleteObject(font);
    }

    let _ = EndPaint(hwnd, &ps);
}

#[cfg(windows)]
unsafe fn send_abs_mouse_pos_from_lparam(
    hwnd: HWND,
    ctx: &mut WindowContext,
    lparam: LPARAM,
    forward: bool,
) {
    let x = (lparam.0 & 0xFFFF) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let client_w = (rc.right - rc.left).max(1) as u32;
    let client_h = (rc.bottom - rc.top).max(1) as u32;
    let (vid_w, vid_h) = ctx
        .hud
        .lock()
        .map(|h| (h.width.max(1), h.height.max(1)))
        .unwrap_or((client_w, client_h));
    let (fl, ft, fr, fb) = compute_aspect_fit_rect(vid_w, vid_h, client_w, client_h);
    let fit_w = (fr - fl).max(1);
    let fit_h = (fb - ft).max(1);
    let rel_x = (x - fl).clamp(0, fit_w - 1);
    let rel_y = (y - ft).clamp(0, fit_h - 1);
    ctx.input
        .handle_mouse_move(rel_x, rel_y, fit_w, fit_h, forward);
}

#[cfg(windows)]
unsafe fn handle_mouse_button_press(
    hwnd: HWND,
    ctx: &mut WindowContext,
    bit: u8,
    btn: i32,
    lparam: LPARAM,
    forward: bool,
) {
    let _ = SetFocus(hwnd);
    if ctx.buttons_held_mask == 0 {
        SetCapture(hwnd);
    }
    ctx.buttons_held_mask |= bit;
    send_abs_mouse_pos_from_lparam(hwnd, ctx, lparam, forward);
    ctx.input.handle_mouse_button(btn, true, forward);
}

#[cfg(windows)]
unsafe fn handle_mouse_button_release(
    ctx: &mut WindowContext,
    bit: u8,
    btn: i32,
    forward: bool,
) {
    ctx.input.handle_mouse_button(btn, false, forward);
    ctx.buttons_held_mask &= !bit;
    if ctx.buttons_held_mask == 0 {
        let _ = ReleaseCapture();
    }
}

#[cfg(windows)]
unsafe fn is_cursor_over_hud(ctx: &WindowContext) -> bool {
    if ctx.hud_hwnd.0.is_null() {
        return false;
    }
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_err() {
        return false;
    }
    let mut hrc = RECT::default();
    if GetWindowRect(ctx.hud_hwnd, &mut hrc).is_ok() {
        pt.x >= hrc.left && pt.x <= hrc.right && pt.y >= hrc.top && pt.y <= hrc.bottom
    } else {
        false
    }
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    let mut w: Vec<u16> = s.encode_utf16().collect();
    w.push(0);
    w
}

/// Shows the native Win32 context menu for secondary HUD actions (`远程锁屏`, `远程关机`,
/// `固定状态栏`, `捕获系统键`, `断开连接`) at screen coordinates `(screen_x, screen_y)`.
#[cfg(windows)]
unsafe fn show_hud_context_menu(
    parent: HWND,
    hud_hwnd: HWND,
    ctx: &mut WindowContext,
    screen_x: i32,
    screen_y: i32,
) {
    let now_ms = ctx.now_ms();
    let (is_pinned, capture_sys_keys) = if let Ok(mut s) = ctx.hud.lock() {
        s.set_menu_open(true, now_ms);
        (s.mode == HudVisibilityMode::Pinned, s.capture_sys_keys)
    } else {
        (false, ctx.input.capture_sys_keys)
    };
    sync_hud_window(parent, ctx, false);
    let _ = InvalidateRect(hud_hwnd, None, false);

    let selected_cmd = if let Ok(hmenu) = CreatePopupMenu() {
        let lbl_lock = to_wide_null("远程锁屏");
        let lbl_shutdown = to_wide_null("远程关机...");
        let lbl_pin = to_wide_null("固定状态栏");
        let lbl_sys_keys = to_wide_null("捕获系统键 (Alt+Tab / Win)");
        let lbl_disconnect = to_wide_null("断开连接  (Ctrl+Alt+Shift+Q)");

        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            HUD_MENU_LOCK as usize,
            PCWSTR(lbl_lock.as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            HUD_MENU_SHUTDOWN as usize,
            PCWSTR(lbl_shutdown.as_ptr()),
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if is_pinned { MF_CHECKED } else { MF_UNCHECKED },
            HUD_MENU_PIN as usize,
            PCWSTR(lbl_pin.as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if capture_sys_keys { MF_CHECKED } else { MF_UNCHECKED },
            HUD_MENU_CAPTURE_SYS_KEYS as usize,
            PCWSTR(lbl_sys_keys.as_ptr()),
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            HUD_MENU_DISCONNECT as usize,
            PCWSTR(lbl_disconnect.as_ptr()),
        );

        let _ = SetForegroundWindow(parent);
        let cmd = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            screen_x,
            screen_y,
            0,
            parent,
            None,
        );
        let _ = DestroyMenu(hmenu);
        cmd.0 as u32
    } else {
        0
    };

    let after_ms = ctx.now_ms();
    if let Ok(mut s) = ctx.hud.lock() {
        s.set_menu_open(false, after_ms);
    }

    match selected_cmd {
        HUD_MENU_LOCK => {
            if let Ok(mut s) = ctx.hud.lock() {
                s.set_action_feedback("锁屏中", false, after_ms);
                s.peek_for_feedback(after_ms);
            }
            sync_hud_window(parent, ctx, false);
            let _ = InvalidateRect(hud_hwnd, None, false);
            (ctx.log_fn)("正在发送远端锁屏指令...");
            (ctx.on_remote_lock)();
        }
        HUD_MENU_SHUTDOWN => {
            let title = to_wide_null("确认远程关机");
            let body = to_wide_null("确定要关闭远端主机吗？\n\n未保存的工作可能会丢失。");
            let answer = MessageBoxW(
                parent,
                PCWSTR(body.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            );
            if answer == IDYES {
                let confirm_ms = ctx.now_ms();
                if let Ok(mut s) = ctx.hud.lock() {
                    s.set_action_feedback("关机中", false, confirm_ms);
                    s.peek_for_feedback(confirm_ms);
                }
                sync_hud_window(parent, ctx, false);
                let _ = InvalidateRect(hud_hwnd, None, false);
                (ctx.log_fn)("远程关机已确认，正在发送远程关机指令...");
                (ctx.on_remote_shutdown)();
            }
        }
        HUD_MENU_PIN => {
            let new_mode = ctx
                .hud
                .lock()
                .map(|mut s| s.toggle_pin(after_ms))
                .unwrap_or(HudVisibilityMode::AutoHide);
            sync_hud_window(parent, ctx, false);
            let _ = InvalidateRect(hud_hwnd, None, false);
            (ctx.log_fn)(if new_mode == HudVisibilityMode::Pinned {
                "顶部状态栏已固定显示"
            } else {
                "顶部状态栏已切换为自动收起"
            });
        }
        HUD_MENU_CAPTURE_SYS_KEYS => {
            apply_shortcut(parent, ctx, LocalShortcutAction::ToggleCaptureSysKeys);
        }
        HUD_MENU_DISCONNECT => {
            apply_shortcut(parent, ctx, LocalShortcutAction::DisconnectLocal);
        }
        _ => {
            let _ = InvalidateRect(hud_hwnd, None, false);
        }
    }
}

#[cfg(windows)]
unsafe extern "system" fn hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowContext;
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_PAINT => {
            if !ctx_ptr.is_null() {
                let ctx = &*ctx_ptr;
                if let Ok(state) = ctx.hud.lock() {
                    crate::hud::paint_hud_window(hwnd, &state, ctx.dpi_scale);
                }
                return LRESULT(0);
            }
        }
        WM_MOUSEMOVE => {
            if !ctx_ptr.is_null() {
                let ctx = &mut *ctx_ptr;
                if !ctx.hud_tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    if TrackMouseEvent(&mut tme).is_ok() {
                        ctx.hud_tracking_mouse = true;
                    }
                }
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let w = rc.right - rc.left;
                let h = rc.bottom - rc.top;
                let now_ms = ctx.now_ms();
                let (vis_changed, hover_changed) = if let Ok(mut state) = ctx.hud.lock() {
                    let hovered_btn = if state.visual_state() == HudVisualState::Expanded {
                        let layout = HudLayout::compute_local_scaled(w, h, ctx.dpi_scale);
                        layout.hit_test_button(x, y)
                    } else {
                        None
                    };
                    state.on_hud_mouse_move(hovered_btn, now_ms)
                } else {
                    (false, false)
                };

                if vis_changed {
                    if let Ok(parent) = GetParent(hwnd) {
                        sync_hud_window(parent, ctx, false);
                    }
                } else if hover_changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
        }
        WM_MOUSELEAVE_MSG => {
            if !ctx_ptr.is_null() {
                let ctx = &mut *ctx_ptr;
                ctx.hud_tracking_mouse = false;
                let now_ms = ctx.now_ms();
                let hover_changed = if let Ok(mut state) = ctx.hud.lock() {
                    let (_, hc) = state.on_hud_mouse_leave(now_ms);
                    hc
                } else {
                    false
                };
                if hover_changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
        }
        WM_SETCURSOR => {
            if !ctx_ptr.is_null() {
                let ctx = &*ctx_ptr;
                let use_hand = ctx
                    .hud
                    .lock()
                    .map(|s| {
                        s.visual_state() == HudVisualState::CollapsedTab
                            || s.hovered_button.is_some()
                    })
                    .unwrap_or(false);
                let cursor_id = if use_hand { IDC_HAND } else { IDC_ARROW };
                if let Ok(cur) = LoadCursorW(None, cursor_id) {
                    SetCursor(cur);
                    return LRESULT(1);
                }
            }
        }
        WM_LBUTTONDOWN => {
            if !ctx_ptr.is_null() {
                let ctx = &mut *ctx_ptr;
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let w = rc.right - rc.left;
                let h = rc.bottom - rc.top;
                let now_ms = ctx.now_ms();

                if let Ok(parent) = GetParent(hwnd) {
                    let current_vis = ctx
                        .hud
                        .lock()
                        .map(|s| s.visual_state())
                        .unwrap_or(HudVisualState::Expanded);

                    if current_vis == HudVisualState::CollapsedTab {
                        if let Ok(mut s) = ctx.hud.lock() {
                            s.on_hud_mouse_move(None, now_ms);
                        }
                        sync_hud_window(parent, ctx, false);
                    } else if current_vis == HudVisualState::Expanded {
                        let layout = HudLayout::compute_local_scaled(w, h, ctx.dpi_scale);
                        if let Some(btn) = layout.hit_test_button(x, y) {
                            match btn {
                                HudButton::Fullscreen => {
                                    apply_shortcut(
                                        parent,
                                        ctx,
                                        LocalShortcutAction::ToggleFullscreen,
                                    );
                                }
                                HudButton::Privacy => {
                                    trigger_privacy_toggle(parent, ctx);
                                }
                                HudButton::More => {
                                    let mut anchor = POINT {
                                        x: layout.btn_more.0,
                                        y: layout.pill_bottom + 4,
                                    };
                                    let _ = ClientToScreen(hwnd, &mut anchor);
                                    show_hud_context_menu(parent, hwnd, ctx, anchor.x, anchor.y);
                                }
                                HudButton::Disconnect => {
                                    apply_shortcut(
                                        parent,
                                        ctx,
                                        LocalShortcutAction::DisconnectLocal,
                                    );
                                }
                            }
                        }
                    }
                    // Always keep keyboard focus on the main stream window after HUD interaction
                    let _ = SetFocus(parent);
                }
                return LRESULT(0);
            }
        }
        WM_RBUTTONUP => {
            if !ctx_ptr.is_null() {
                let ctx = &mut *ctx_ptr;
                if let Ok(parent) = GetParent(hwnd) {
                    let mut pt = POINT::default();
                    if GetCursorPos(&mut pt).is_ok() {
                        show_hud_context_menu(parent, hwnd, ctx, pt.x, pt.y);
                    }
                    let _ = SetFocus(parent);
                }
                return LRESULT(0);
            }
        }
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            if let Ok(parent) = GetParent(hwnd) {
                let _ = SetFocus(parent);
                return stream_wnd_proc(parent, msg, wparam, lparam);
            }
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[cfg(windows)]
unsafe extern "system" fn stream_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowContext;
    if ctx_ptr.is_null() {
        if msg == WM_ERASEBKGND {
            return LRESULT(1);
        }
        if msg == WM_PAINT {
            paint_obsidian_backdrop(hwnd, "正在连接...");
            return LRESULT(0);
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ctx = &mut *ctx_ptr;
    let forward = ctx.forward_input.load(Ordering::Acquire);

    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_SYSCOMMAND => {
            // Prevent bare Alt from entering Win32 modal menu bar loop (which swallows Ctrl+Alt+Shift+S)
            if (wparam.0 & 0xFFF0) == SC_KEYMENU as usize {
                return LRESULT(0);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_PAINT => {
            if !ctx.first_frame_presented.load(Ordering::Acquire) {
                let status = ctx
                    .hud
                    .lock()
                    .map(|h| h.status_text.clone())
                    .unwrap_or_else(|_| "正在连接...".to_string());
                paint_obsidian_backdrop(hwnd, &status);
            } else {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                if !hdc.is_invalid() {
                    let _ = EndPaint(hwnd, &ps);
                }
            }
            return LRESULT(0);
        }
        WM_SIZE => {
            let new_w = (lparam.0 & 0xFFFF) as u32;
            let new_h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            ctx.dpi_scale = crate::hud::get_window_dpi_scale(hwnd);
            (ctx.on_resize)(new_w, new_h);
            sync_hud_window(hwnd, ctx, true);
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == HUD_TIMER_ID {
                let now_ms = ctx.now_ms();
                let over_hud = is_cursor_over_hud(ctx);

                let poll_rtt = now_ms.saturating_sub(ctx.last_rtt_poll_ms) >= HUD_RTT_POLL_INTERVAL_MS;
                let rtt_sample = if poll_rtt {
                    ctx.last_rtt_poll_ms = now_ms;
                    ffi::estimated_rtt_ms().map(|(rtt, _)| rtt)
                } else {
                    None
                };

                let (vis_changed, needs_repaint, current_vis) = if let Ok(mut h) = ctx.hud.lock() {
                    if let Some(rtt) = rtt_sample {
                        h.rtt_ms = Some(rtt);
                    }
                    let (vc, nr) = h.tick(now_ms, over_hud);
                    let cur = h.visual_state();
                    (vc, nr || poll_rtt, cur)
                } else {
                    (false, false, HudVisualState::CollapsedTab)
                };

                if vis_changed || current_vis != ctx.last_hud_visual {
                    sync_hud_window(hwnd, ctx, false);
                } else if needs_repaint && !ctx.hud_hwnd.0.is_null() {
                    let _ = InvalidateRect(ctx.hud_hwnd, None, false);
                }
            }
            return LRESULT(0);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            sync_input_modifiers_from_os(&mut ctx.input);
            if let Some(action) = ctx.input.handle_key_event(vk, lparam.0, true, forward) {
                apply_shortcut(hwnd, ctx, action);
                return LRESULT(0);
            }
            // Only let Alt+F4 reach DefWindowProcW when capture_sys_keys is false;
            // never pass plain Alt or Alt+<key> to DefWindowProcW (avoids menu trap & beep).
            let no_ctrl_shift = !(ctx.input.left_ctrl_down
                || ctx.input.right_ctrl_down
                || ctx.input.left_shift_down
                || ctx.input.right_shift_down);
            if !ctx.input.capture_sys_keys && msg == WM_SYSKEYDOWN && vk == 0x73 && no_ctrl_shift {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            return LRESULT(0);
        }
        WM_KEYUP | WM_SYSKEYUP => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            let _ = ctx.input.handle_key_event(vk, lparam.0, false, forward);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let client_w = rc.right - rc.left;
            let client_h = rc.bottom - rc.top;

            // Check top-center hotzone for auto-hide reveal
            let in_hotzone = HudLayout::is_in_top_hotzone(x, y, client_w, ctx.dpi_scale);
            let now_ms = ctx.now_ms();
            let vis_changed = ctx
                .hud
                .lock()
                .map(|mut h| h.on_parent_mouse_move(in_hotzone, now_ms))
                .unwrap_or(false);
            if vis_changed {
                sync_hud_window(hwnd, ctx, false);
            }

            ctx.input
                .handle_mouse_move(x, y, client_w, client_h, forward);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            handle_mouse_button_press(hwnd, ctx, 0x01, ffi::BUTTON_LEFT, lparam, forward);
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            handle_mouse_button_release(ctx, 0x01, ffi::BUTTON_LEFT, forward);
            return LRESULT(0);
        }
        WM_RBUTTONDOWN => {
            handle_mouse_button_press(hwnd, ctx, 0x02, ffi::BUTTON_RIGHT, lparam, forward);
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            handle_mouse_button_release(ctx, 0x02, ffi::BUTTON_RIGHT, forward);
            return LRESULT(0);
        }
        WM_MBUTTONDOWN => {
            handle_mouse_button_press(hwnd, ctx, 0x04, ffi::BUTTON_MIDDLE, lparam, forward);
            return LRESULT(0);
        }
        WM_MBUTTONUP => {
            handle_mouse_button_release(ctx, 0x04, ffi::BUTTON_MIDDLE, forward);
            return LRESULT(0);
        }
        WM_XBUTTONDOWN => {
            let xbtn = ((wparam.0 >> 16) & 0xFFFF) as u16;
            let (bit, btn) = if xbtn == 1 {
                (0x08, ffi::BUTTON_X1)
            } else {
                (0x10, ffi::BUTTON_X2)
            };
            handle_mouse_button_press(hwnd, ctx, bit, btn, lparam, forward);
            return LRESULT(1);
        }
        WM_XBUTTONUP => {
            let xbtn = ((wparam.0 >> 16) & 0xFFFF) as u16;
            let (bit, btn) = if xbtn == 1 {
                (0x08, ffi::BUTTON_X1)
            } else {
                (0x10, ffi::BUTTON_X2)
            };
            handle_mouse_button_release(ctx, bit, btn, forward);
            return LRESULT(1);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            ctx.input.handle_mouse_wheel(delta, false, forward);
            return LRESULT(0);
        }
        WM_MOUSEHWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            ctx.input.handle_mouse_wheel(delta, true, forward);
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            ctx.buttons_held_mask = 0;
            return LRESULT(0);
        }
        WM_KILLFOCUS => {
            if ctx.buttons_held_mask != 0 {
                ctx.buttons_held_mask = 0;
                let _ = ReleaseCapture();
            }
            ctx.input.reset_modifiers();
            return LRESULT(0);
        }
        WM_CLOSE => {
            (ctx.on_disconnect)();
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, HUD_TIMER_ID);
            PostQuitMessage(0);
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            if !ctx.hud_hwnd.0.is_null() {
                SetWindowLongPtrW(ctx.hud_hwnd, GWLP_USERDATA, 0);
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return LRESULT(0);
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
