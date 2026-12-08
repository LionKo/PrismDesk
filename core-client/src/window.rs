//! Native Win32 streaming window owned directly by `PrismDesk.exe`.
//!
//! Features:
//! - Runs inside `PrismDesk.exe` (same process, zero external `Moonlight.exe`).
//! - Supports Windowed, Borderless, and Fullscreen modes with live switching (`Left Ctrl+Alt+Shift+X`).
//! - Embeds the native top-center HUD pill (`hud.rs`) with live FPS/RTT and quick actions.
//! - Translates mouse/keyboard input directly to `moonlight-common-c` via `input.rs`.
//! - Closing the streaming window disconnects ONLY the local session (`LiStopConnection`),
//!   leaving both the remote host app and `PrismDesk.exe` (in tray/dashboard) alive.

use crate::decoder::DecoderMetrics;
use crate::ffi;
use crate::hud::{HudButton, HudLayout, HudState};
use crate::input::{InputState, LocalShortcutAction};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromWindow, HBRUSH, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CW_USEDEFAULT,
    GWLP_USERDATA, GWL_STYLE, HWND_TOP, IDC_ARROW, MSG, SWP_FRAMECHANGED, SWP_NOOWNERZORDER,
    SWP_NOZORDER, SW_HIDE, SW_SHOW, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SIZE, WM_SYSKEYDOWN, WM_SYSKEYUP,
    WM_TIMER, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN,
    WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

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
    pub absolute_mouse: bool,
    pub capture_sys_keys: bool,
}

pub struct StreamWindowHandle {
    hwnd_raw: Arc<AtomicIsize>,
    closed: Arc<AtomicBool>,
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

    pub fn update_status(&self, status: impl Into<String>) {
        if let Ok(mut h) = self.hud_state.lock() {
            h.status_text = status.into();
        }
    }

    pub fn update_metrics(&self, metrics: &DecoderMetrics) {
        if let Ok(mut h) = self.hud_state.lock() {
            h.live_fps = metrics.current_fps;
            if !metrics.codec_label.is_empty() {
                h.codec_label = metrics.codec_label.clone();
            }
            if let Some((rtt, _var)) = ffi::estimated_rtt_ms() {
                h.rtt_ms = Some(rtt);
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
    is_fullscreen: bool,
    saved_windowed_rect: RECT,
    on_resize: Arc<dyn Fn(u32, u32) + Send + Sync>,
    on_disconnect: Arc<dyn Fn() + Send + Sync>,
    log_fn: Arc<dyn Fn(&str) + Send + Sync>,
    forward_input: Arc<AtomicBool>,
}

#[cfg(windows)]
const HUD_TIMER_ID: usize = 1001;

/// Spawns a dedicated Win32 message-loop thread creating the native streaming window + HUD child bar.
pub fn spawn_stream_window(
    config: StreamWindowConfig,
    forward_input: Arc<AtomicBool>,
    on_resize: Arc<dyn Fn(u32, u32) + Send + Sync>,
    on_disconnect: Arc<dyn Fn() + Send + Sync>,
    log_fn: Arc<dyn Fn(&str) + Send + Sync>,
) -> Result<StreamWindowHandle, String> {
    let hwnd_raw = Arc::new(AtomicIsize::new(0));
    let closed = Arc::new(AtomicBool::new(false));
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
        config.absolute_mouse,
        is_fs,
        config.capture_sys_keys,
    )));

    #[cfg(windows)]
    {
        let (tx, rx) = std::sync::mpsc::channel::<Result<isize, String>>();
        let hwnd_raw_bg = hwnd_raw.clone();
        let closed_bg = closed.clone();
        let hud_bg = hud_state.clone();

        let join_handle = thread::Builder::new()
            .name("prismdesk-stream-window".to_string())
            .spawn(move || {
                run_win32_window_loop(
                    config,
                    hud_bg,
                    forward_input,
                    on_resize,
                    on_disconnect,
                    log_fn,
                    hwnd_raw_bg,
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
            closed,
            hud_state,
            join_handle: Mutex::new(Some(join_handle)),
        })
    }

    #[cfg(not(windows))]
    {
        let _ = (forward_input, on_resize, on_disconnect, log_fn);
        Ok(StreamWindowHandle {
            hwnd_raw,
            closed,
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
    forward_input: Arc<AtomicBool>,
    on_resize: Arc<dyn Fn(u32, u32) + Send + Sync>,
    on_disconnect: Arc<dyn Fn() + Send + Sync>,
    log_fn: Arc<dyn Fn(&str) + Send + Sync>,
    hwnd_raw_slot: Arc<AtomicIsize>,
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
        let init_w = config.width.clamp(640, 1920) as i32;
        let init_h = config.height.clamp(400, 1080) as i32;

        let hwnd = match CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title_wide.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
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

        let mut client_rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut client_rect);
        let layout = HudLayout::compute(client_rect.right - client_rect.left);

        let hud_hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(hud_class_name.as_ptr()),
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE,
            layout.pill_left,
            layout.pill_top,
            layout.pill_right - layout.pill_left,
            layout.pill_bottom - layout.pill_top,
            hwnd,
            None,
            hinstance,
            None,
        )
        .unwrap_or_default();

        let mut saved_rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut saved_rect);

        let ctx = Box::new(WindowContext {
            input: InputState::new(config.absolute_mouse, config.capture_sys_keys),
            hud: hud.clone(),
            hud_hwnd,
            is_fullscreen: false,
            saved_windowed_rect: saved_rect,
            on_resize,
            on_disconnect,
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
        let _ = SetTimer(hwnd, HUD_TIMER_ID, 500, None);

        hwnd_raw_slot.store(hwnd.0 as isize, Ordering::Release);
        let _ = ready_tx.send(Ok(hwnd.0 as isize));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        hwnd_raw_slot.store(0, Ordering::Release);
        closed_flag.store(true, Ordering::Release);

        // Reclaim WindowContext safely after message loop finishes
        let raw_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowContext;
        if !raw_ptr.is_null() {
            drop(Box::from_raw(raw_ptr));
        }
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
            SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_CLIPCHILDREN | WS_VISIBLE).0 as isize);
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
    reposition_hud(hwnd, ctx);
}

#[cfg(windows)]
unsafe fn reposition_hud(hwnd: HWND, ctx: &WindowContext) {
    if ctx.hud_hwnd.0.is_null() {
        return;
    }
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let layout = HudLayout::compute(rc.right - rc.left);
    let _ = SetWindowPos(
        ctx.hud_hwnd,
        HWND_TOP,
        layout.pill_left,
        layout.pill_top,
        layout.pill_right - layout.pill_left,
        layout.pill_bottom - layout.pill_top,
        SWP_NOZORDER,
    );
    let _ = InvalidateRect(ctx.hud_hwnd, None, false);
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
        LocalShortcutAction::ToggleMouseMode => {
            ctx.input.absolute_mouse = !ctx.input.absolute_mouse;
            if let Ok(mut h) = ctx.hud.lock() {
                h.absolute_mouse = ctx.input.absolute_mouse;
            }
            if !ctx.hud_hwnd.0.is_null() {
                let _ = InvalidateRect(ctx.hud_hwnd, None, false);
            }
            (ctx.log_fn)(&format!(
                "切换鼠标模式: {}",
                if ctx.input.absolute_mouse {
                    "1:1 绝对坐标"
                } else {
                    "相对移动"
                }
            ));
        }
        LocalShortcutAction::ToggleHud => {
            let new_vis = if let Ok(mut h) = ctx.hud.lock() {
                h.visible = !h.visible;
                h.visible
            } else {
                true
            };
            if !ctx.hud_hwnd.0.is_null() {
                let _ = ShowWindow(ctx.hud_hwnd, if new_vis { SW_SHOW } else { SW_HIDE });
            }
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
        WM_PAINT => {
            if !ctx_ptr.is_null() {
                let ctx = &*ctx_ptr;
                if let Ok(state) = ctx.hud.lock() {
                    crate::hud::paint_hud_window(hwnd, &state);
                }
                return LRESULT(0);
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
                let layout = HudLayout::compute(w);
                // Translate child coords to parent pill coords
                let px = x + layout.pill_left;
                let py = y + layout.pill_top;
                if let Some(btn) = layout.hit_test_button(px, py) {
                    if let Ok(parent) = windows::Win32::UI::WindowsAndMessaging::GetParent(hwnd) {
                        match btn {
                            HudButton::Fullscreen => {
                                apply_shortcut(parent, ctx, LocalShortcutAction::ToggleFullscreen);
                            }
                            HudButton::MouseMode => {
                                apply_shortcut(parent, ctx, LocalShortcutAction::ToggleMouseMode);
                            }
                            HudButton::Disconnect => {
                                apply_shortcut(parent, ctx, LocalShortcutAction::DisconnectLocal);
                            }
                        }
                    }
                }
                return LRESULT(0);
            }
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
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ctx = &mut *ctx_ptr;
    let forward = ctx.forward_input.load(Ordering::Acquire);

    match msg {
        WM_SIZE => {
            let new_w = (lparam.0 & 0xFFFF) as u32;
            let new_h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            (ctx.on_resize)(new_w, new_h);
            reposition_hud(hwnd, ctx);
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == HUD_TIMER_ID {
                if let Some((rtt, _)) = ffi::estimated_rtt_ms() {
                    if let Ok(mut h) = ctx.hud.lock() {
                        h.rtt_ms = Some(rtt);
                    }
                }
                if !ctx.hud_hwnd.0.is_null() {
                    let _ = InvalidateRect(ctx.hud_hwnd, None, false);
                }
            }
            return LRESULT(0);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            if let Some(action) = ctx.input.handle_key_event(vk, lparam.0, true, forward) {
                apply_shortcut(hwnd, ctx, action);
                return LRESULT(0);
            }
            if !ctx.input.capture_sys_keys && msg == WM_SYSKEYDOWN {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            return LRESULT(0);
        }
        WM_KEYUP | WM_SYSKEYUP => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            let _ = ctx.input.handle_key_event(vk, lparam.0, false, forward);
            if !ctx.input.capture_sys_keys && msg == WM_SYSKEYUP {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            ctx.input
                .handle_mouse_move(x, y, rc.right - rc.left, rc.bottom - rc.top, forward);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            ctx.input.handle_mouse_button(ffi::BUTTON_LEFT, true, forward);
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            ctx.input.handle_mouse_button(ffi::BUTTON_LEFT, false, forward);
            return LRESULT(0);
        }
        WM_RBUTTONDOWN => {
            ctx.input.handle_mouse_button(ffi::BUTTON_RIGHT, true, forward);
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            ctx.input.handle_mouse_button(ffi::BUTTON_RIGHT, false, forward);
            return LRESULT(0);
        }
        WM_MBUTTONDOWN => {
            ctx.input.handle_mouse_button(ffi::BUTTON_MIDDLE, true, forward);
            return LRESULT(0);
        }
        WM_MBUTTONUP => {
            ctx.input.handle_mouse_button(ffi::BUTTON_MIDDLE, false, forward);
            return LRESULT(0);
        }
        WM_XBUTTONDOWN => {
            let xbtn = ((wparam.0 >> 16) & 0xFFFF) as u16;
            let btn = if xbtn == 1 { ffi::BUTTON_X1 } else { ffi::BUTTON_X2 };
            ctx.input.handle_mouse_button(btn, true, forward);
            return LRESULT(1);
        }
        WM_XBUTTONUP => {
            let xbtn = ((wparam.0 >> 16) & 0xFFFF) as u16;
            let btn = if xbtn == 1 { ffi::BUTTON_X1 } else { ffi::BUTTON_X2 };
            ctx.input.handle_mouse_button(btn, false, forward);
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
        WM_KILLFOCUS => {
            ctx.input.reset_modifiers();
            return LRESULT(0);
        }
        WM_CLOSE => {
            (ctx.on_disconnect)();
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
