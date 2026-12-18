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

use crate::cursor::RemoteCursorSnapshot;
use crate::decoder::{compute_aspect_fit_rect, DecoderMetrics};
use crate::ffi;
use crate::gamestream::RemoteDisplayInfo;
use crate::hud::{
    compute_hud_screen_rect_with_displays, compute_loading_overlay_screen_rect,
    compute_tooltip_screen_rect, scaled_titlebar_height, ConnectingOverlayState, HudButton,
    HudDisplayItem, HudLayout, HudPaintSignature, HudState, HudTooltipState, HudVisibilityMode,
    HudVisualState, TitlebarLayout, HUD_MAX_INLINE_DISPLAYS,
};
use crate::input::{InputState, LocalShortcutAction};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

#[cfg(windows)]
use crate::cursor::win32_cursor::RemoteCursorCache;
#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateSolidBrush, DeleteObject, EndPaint, FillRect,
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MonitorFromWindow, ScreenToClient, HBRUSH,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT,
};
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_RCONTROL, VK_RMENU, VK_RSHIFT,
};
#[cfg(windows)]
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, ExtractIconExW, HDROP};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos, GetMessageW, GetWindow,
    GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindow, IsWindowVisible, IsZoomed, KillTimer,
    LoadCursorW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW,
    SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    ShowWindow, TrackPopupMenu, TranslateMessage, CS_DBLCLKS, GWLP_USERDATA, GWL_EXSTYLE,
    GWL_STYLE, GW_HWNDNEXT, GW_HWNDPREV, HCURSOR, HICON, HTCAPTION, HTTOP, HWND_TOP, ICON_BIG,
    ICON_SMALL, IDC_ARROW, IDC_HAND, IDC_SIZENS, IDYES, MA_NOACTIVATE, MB_DEFBUTTON2,
    MB_ICONWARNING, MB_YESNO, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
    SC_KEYMENU, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SW_SHOWMAXIMIZED,
    SW_SHOWNOACTIVATE, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN,
    WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_MOVE, WM_NCACTIVATE, WM_NCCALCSIZE,
    WM_NCDESTROY, WM_NCLBUTTONDOWN, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR,
    WM_SETICON, WM_SHOWWINDOW, WM_SIZE, WM_SYSCOMMAND, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
    WM_WINDOWPOSCHANGED, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW, WINDOW_EX_STYLE,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

/// Win32 style constants exported for unit-testable anti-flicker invariants:
/// - Main streaming window hosts a DXGI Flip-Discard swapchain and MUST NOT set `WS_CLIPCHILDREN`
///   or host `WS_CHILD` GDI windows (which fight Flip-Discard / DWM composition).
/// - HUD overlay is an owned top-level `WS_POPUP` with `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`.
/// - Fullscreen/windowed transitions on the owner streaming window MUST NOT set `SWP_NOOWNERZORDER`,
///   otherwise Win32 lifts the owner above its owned `WS_POPUP` HUD and permanently hides the HUD.
pub const HUD_POPUP_STYLE_BITS: u32 = 0x8000_0000; // WS_POPUP (NOT WS_CHILD 0x4000_0000)
pub const HUD_POPUP_EX_STYLE_BITS: u32 = 0x0800_0000 | 0x0000_0080; // WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW
pub const STREAM_WINDOWED_STYLE_BITS: u32 = 0x00CF_0000 | 0x1000_0000; // WS_OVERLAPPEDWINDOW | WS_VISIBLE
pub const STREAM_FULLSCREEN_STYLE_BITS: u32 = 0x8000_0000 | 0x1000_0000; // WS_POPUP | WS_VISIBLE
pub const STREAM_FULLSCREEN_SWP_FLAGS_BITS: u32 = 0x0020; // SWP_FRAMECHANGED (MUST NOT include SWP_NOOWNERZORDER 0x0200)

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
#[cfg(windows)]
const HUD_MENU_SAS: u32 = 4006;
#[cfg(windows)]
const HUD_MENU_UPLOAD_FILES: u32 = 4007;
#[cfg(windows)]
const HUD_MENU_DOWNLOAD_COPIED: u32 = 4008;
#[cfg(windows)]
const HUD_MENU_CLIPBOARD_SYNC: u32 = 4009;
#[cfg(windows)]
const HUD_MENU_LOCAL_IME: u32 = 4010;
#[cfg(windows)]
const HUD_MENU_PERF_HUD: u32 = 4011;
#[cfg(windows)]
const HUD_MENU_REFRESH_DISPLAYS: u32 = 4012;
#[cfg(windows)]
const HUD_MENU_ADD_VIRTUAL_DISPLAY: u32 = 4013;
#[cfg(windows)]
const HUD_MENU_DISPLAY_BASE: u32 = 4100;
#[cfg(windows)]
const HUD_MENU_DISPLAY_MAX: u32 = 4132;
#[cfg(windows)]
const HUD_MENU_REMOVE_VIRTUAL_BASE: u32 = 4150;
#[cfg(windows)]
const HUD_MENU_REMOVE_VIRTUAL_MAX: u32 = 4182;

/// Win32 message IDs not exported in all windows crate versions.
#[cfg(windows)]
const WM_CHAR_MSG: u32 = 0x0102;
#[cfg(windows)]
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
#[cfg(windows)]
const WM_IME_COMPOSITION_MSG: u32 = 0x010F;
#[cfg(windows)]
const WM_DROPFILES_MSG: u32 = 0x0233;
#[cfg(windows)]
const WM_DPICHANGED_MSG: u32 = 0x02E0;
#[cfg(windows)]
const WM_CLIPBOARDUPDATE_MSG: u32 = 0x031D;
#[cfg(windows)]
const WM_APP_CURSOR_UPDATE: u32 = 0x8001;
#[cfg(windows)]
const WM_APP_HUD_SYNC: u32 = 0x8002;
#[cfg(windows)]
const WM_APP_HUD_REPAINT: u32 = 0x8003;
#[cfg(windows)]
const WM_APP_THEME_SYNC: u32 = 0x8004;
#[cfg(windows)]
const WM_APP_FIRST_FRAME: u32 = 0x8005;
#[cfg(windows)]
const WM_APP_LOADING_STAGE: u32 = 0x8006;

#[cfg(windows)]
unsafe fn request_hud_repaint(hud_hwnd: HWND) {
    if !hud_hwnd.0.is_null() {
        let _ = PostMessageW(hud_hwnd, WM_APP_HUD_REPAINT, WPARAM(0), LPARAM(0));
    }
}

#[cfg(windows)]
fn load_app_exe_icons() -> (HICON, HICON) {
    use std::sync::OnceLock;
    static CACHED_ICONS: OnceLock<(isize, isize)> = OnceLock::new();
    let &(big, small) = CACHED_ICONS.get_or_init(|| unsafe {
        let mut path_buf = [0u16; 1024];
        let len = GetModuleFileNameW(None, &mut path_buf) as usize;
        if len == 0 || len >= path_buf.len() {
            return (0, 0);
        }
        path_buf[len] = 0;
        let mut h_large = HICON::default();
        let mut h_small = HICON::default();
        let extracted = ExtractIconExW(
            PCWSTR(path_buf.as_ptr()),
            0,
            Some(&mut h_large),
            Some(&mut h_small),
            1,
        );
        if extracted > 0 {
            let big = h_large.0 as isize;
            let sm = if !h_small.0.is_null() {
                h_small.0 as isize
            } else {
                big
            };
            (big, sm)
        } else {
            (0, 0)
        }
    });
    (HICON(big as *mut _), HICON(small as *mut _))
}

#[cfg(windows)]
unsafe fn apply_stream_window_chrome(hwnd: HWND, dark_mode: bool) {
    if hwnd.0.is_null() {
        return;
    }
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut std::ffi::c_void,
            dw_attribute: u32,
            pv_attribute: *const std::ffi::c_void,
            cb_attribute: u32,
        ) -> i32;
    }
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_CAPTION_COLOR: u32 = 35;
    const DWMWCP_ROUND: u32 = 2;

    let dark: i32 = if dark_mode { 1 } else { 0 };
    let corner: u32 = DWMWCP_ROUND;
    // COLORREF = 0x00BBGGRR matching Fluent Light (#EEF1F6) / Dark (#161A23)
    let caption_color: u32 = if dark_mode { 0x0023_1A16 } else { 0x00F6_F1EE };
    let border_color: u32 = if dark_mode { 0x0033_2823 } else { 0x00E4_DCE0 };
    let _ = DwmSetWindowAttribute(
        hwnd.0,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        (&dark as *const i32).cast(),
        std::mem::size_of::<i32>() as u32,
    );
    let _ = DwmSetWindowAttribute(
        hwnd.0,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        (&corner as *const u32).cast(),
        std::mem::size_of::<u32>() as u32,
    );
    let _ = DwmSetWindowAttribute(
        hwnd.0,
        DWMWA_BORDER_COLOR,
        (&border_color as *const u32).cast(),
        std::mem::size_of::<u32>() as u32,
    );
    let _ = DwmSetWindowAttribute(
        hwnd.0,
        DWMWA_CAPTION_COLOR,
        (&caption_color as *const u32).cast(),
        std::mem::size_of::<u32>() as u32,
    );
}
#[cfg(windows)]
const HTCLIENT_CODE: u16 = 1;
#[cfg(windows)]
const GCS_RESULTSTR: u32 = 0x0800;

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn AddClipboardFormatListener(hwnd: *mut std::ffi::c_void) -> i32;
    fn RemoveClipboardFormatListener(hwnd: *mut std::ffi::c_void) -> i32;
}

#[cfg(windows)]
#[link(name = "imm32")]
extern "system" {
    fn ImmAssociateContext(hwnd: *mut std::ffi::c_void, himc: isize) -> isize;
    fn ImmGetContext(hwnd: *mut std::ffi::c_void) -> isize;
    fn ImmReleaseContext(hwnd: *mut std::ffi::c_void, himc: isize) -> i32;
    fn ImmGetCompositionStringW(
        himc: isize,
        index: u32,
        lpbuf: *mut std::ffi::c_void,
        dwbuflen: u32,
    ) -> i32;
}

/// Callback bundle wired by `session.rs` into the native Win32 streaming window.
pub struct StreamWindowCallbacks {
    pub on_resize: Arc<dyn Fn(u32, u32) + Send + Sync>,
    pub on_disconnect: Arc<dyn Fn() + Send + Sync>,
    pub on_toggle_privacy: Arc<dyn Fn(bool) + Send + Sync>,
    pub on_remote_lock: Arc<dyn Fn() + Send + Sync>,
    pub on_remote_shutdown: Arc<dyn Fn() + Send + Sync>,
    pub on_remote_sas: Arc<dyn Fn() + Send + Sync>,
    pub on_select_display: Arc<dyn Fn(String) + Send + Sync>,
    pub on_refresh_displays: Arc<dyn Fn() + Send + Sync>,
    pub on_add_virtual_display: Arc<dyn Fn() + Send + Sync>,
    pub on_remove_virtual_display: Arc<dyn Fn(String) + Send + Sync>,
    pub on_upload_files: Arc<dyn Fn(Vec<PathBuf>) + Send + Sync>,
    pub on_download_copied_files: Arc<dyn Fn() + Send + Sync>,
    pub log_fn: Arc<dyn Fn(&str) + Send + Sync>,
}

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
    pub show_perf_hud: bool,
    pub absolute_mouse: bool,
    /// Matches PrismDesk dashboard light/dark theme (`false` = Light Fluent Mica, `true` = Dark).
    pub dark_mode: bool,
    /// Optional Win32 `HWND` of the launcher/dashboard window; when visible and not minimized,
    /// the streaming window opens on the same monitor for true 1:1 multi-monitor alignment.
    pub target_monitor_hwnd: Option<isize>,
}

pub struct StreamWindowHandle {
    hwnd_raw: Arc<AtomicIsize>,
    hud_hwnd_raw: Arc<AtomicIsize>,
    closed: Arc<AtomicBool>,
    first_frame_presented: Arc<AtomicBool>,
    cached_vid_w: Arc<AtomicU32>,
    cached_vid_h: Arc<AtomicU32>,
    created_at: Instant,
    hud_state: Arc<Mutex<HudState>>,
    loading_state: Arc<Mutex<ConnectingOverlayState>>,
    pending_cursor: Arc<Mutex<Option<RemoteCursorSnapshot>>>,
    remote_displays: Arc<Mutex<(Option<String>, Vec<RemoteDisplayInfo>)>>,
    clipboard_sync_enabled: Arc<AtomicBool>,
    clipboard_wakeup: Arc<(Mutex<u64>, std::sync::Condvar)>,
    join_handle: Mutex<Option<JoinHandle<()>>>,
}

impl StreamWindowHandle {
    /// Returns the event-driven clipboard change notifier woken immediately by Win32
    /// `WM_CLIPBOARDUPDATE` (replacing 220ms busy polling).
    pub fn clipboard_wakeup(&self) -> Arc<(Mutex<u64>, std::sync::Condvar)> {
        self.clipboard_wakeup.clone()
    }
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
            if let Ok(mut l) = self.loading_state.lock() {
                l.begin_fade_out(now_ms);
            }
            #[cfg(windows)]
            {
                let raw = self.hwnd_raw.load(Ordering::Acquire);
                if raw != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            HWND(raw as *mut _),
                            WM_APP_FIRST_FRAME,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
        }
    }

    /// Updates the live connection progress & stage copy displayed on the connecting overlay.
    pub fn update_connection_stage(&self, progress: f32, status: impl Into<String>) {
        let text = status.into();
        if let Ok(mut h) = self.hud_state.lock() {
            h.status_text = text.clone();
        }
        if let Ok(mut l) = self.loading_state.lock() {
            l.set_stage(progress, text);
        }
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 && !self.first_frame_presented.load(Ordering::Acquire) {
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut _),
                        WM_APP_LOADING_STAGE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }

    pub fn update_status(&self, status: impl Into<String>) {
        let text = status.into();
        if let Ok(mut h) = self.hud_state.lock() {
            h.status_text = text.clone();
        }
        if let Ok(mut l) = self.loading_state.lock() {
            let cur_progress = l.target_progress;
            l.set_stage(cur_progress, text);
        }
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 && !self.first_frame_presented.load(Ordering::Acquire) {
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut _),
                        WM_APP_LOADING_STAGE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }

    pub fn update_metrics(&self, metrics: &DecoderMetrics) {
        if metrics.frames_rendered > 0 {
            self.mark_frame_presented();
        }
        if metrics.decoded_width >= 16 && metrics.decoded_height >= 16 {
            self.cached_vid_w
                .store(metrics.decoded_width, Ordering::Relaxed);
            self.cached_vid_h
                .store(metrics.decoded_height, Ordering::Relaxed);
        }
        if let Ok(mut h) = self.hud_state.lock() {
            h.live_fps = metrics.current_fps;
            h.host_processing_ms = metrics.host_processing_ms;
            h.queue_ms = metrics.queue_ms;
            h.decode_ms = metrics.decode_ms;
            h.render_ms = metrics.render_ms;
            h.pending_frames = metrics.pending_frames;
            h.received_bitrate_kbps = metrics.received_bitrate_kbps;
            h.frames_dropped = metrics.frames_dropped;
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

    /// Displays a transient action feedback badge on the HUD (e.g. `"已切屏"`, `"传文件中"`, `"已发送CAD"`).
    pub fn show_action_feedback(&self, label: &str, is_error: bool) {
        let now_ms = self.created_at.elapsed().as_millis() as u64;
        if let Ok(mut h) = self.hud_state.lock() {
            h.set_action_feedback(label, is_error, now_ms);
            h.peek_for_feedback(now_ms);
        }
        self.invalidate_hud();
    }

    /// Pushes a newly received remote cursor shape snapshot to the native Win32 window thread.
    pub fn update_remote_cursor(&self, snap: RemoteCursorSnapshot) {
        if let Ok(mut slot) = self.pending_cursor.lock() {
            *slot = Some(snap);
        }
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut _),
                        WM_APP_CURSOR_UPDATE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }

    /// Updates the cached list of remote displays shown in the inline HUD switcher & popup menu.
    pub fn update_remote_displays(
        &self,
        active_output: Option<String>,
        displays: Vec<RemoteDisplayInfo>,
        can_add_virtual: bool,
    ) {
        let items = build_hud_display_items(active_output.as_deref(), &displays);
        if let Ok(mut slot) = self.remote_displays.lock() {
            *slot = (active_output, displays);
        }
        if let Ok(mut h) = self.hud_state.lock() {
            let prev_empty = h.displays.is_empty();
            let prev_len = h.displays.len();
            let prev_active = h.active_display().map(|d| d.output_name.clone());
            let next_active = items
                .iter()
                .find(|d| d.is_active)
                .map(|d| d.output_name.clone());
            h.can_add_virtual = can_add_virtual;
            h.set_displays(items);
            if prev_empty
                || h.displays.len() != prev_len
                || (next_active.is_some() && next_active != prev_active)
            {
                let now_ms = self.created_at.elapsed().as_millis() as u64;
                h.peek_for_feedback(now_ms);
            }
        }
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut _),
                        WM_APP_HUD_SYNC,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
        self.invalidate_hud();
    }

    /// Returns the shared toggle controlling bidirectional clipboard synchronization.
    pub fn clipboard_sync_flag(&self) -> Arc<AtomicBool> {
        self.clipboard_sync_enabled.clone()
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

    /// Live-syncs light/dark theme with the PrismDesk main window.
    pub fn set_dark_mode(&self, dark: bool) {
        if let Ok(mut h) = self.hud_state.lock() {
            if h.dark_mode == dark {
                return;
            }
            h.dark_mode = dark;
        }
        #[cfg(windows)]
        {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut _),
                        WM_APP_THEME_SYNC,
                        WPARAM(if dark { 1 } else { 0 }),
                        LPARAM(0),
                    );
                }
            }
        }
    }

    fn invalidate_hud(&self) {
        #[cfg(windows)]
        {
            let raw = self.hud_hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                unsafe {
                    request_hud_repaint(HWND(raw as *mut _));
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
        let (lock, cv) = &*self.clipboard_wakeup;
        if let Ok(mut seq) = lock.lock() {
            *seq = seq.wrapping_add(1);
            cv.notify_all();
        }
    }

    pub fn join(&self) {
        if let Ok(mut guard) = self.join_handle.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

fn build_hud_display_items(
    active_output: Option<&str>,
    displays: &[RemoteDisplayInfo],
) -> Vec<HudDisplayItem> {
    let mut has_match = false;
    let mut items: Vec<HudDisplayItem> = displays
        .iter()
        .map(|d| {
            let is_active = active_output
                .is_some_and(|a| a.eq_ignore_ascii_case(&d.output_name));
            if is_active {
                has_match = true;
            }
            HudDisplayItem {
                index: d.index,
                output_name: d.output_name.clone(),
                monitor_name: d.monitor_name.clone(),
                width: d.width,
                height: d.height,
                left: d.left,
                top: d.top,
                is_virtual: d.is_virtual_display,
                is_primary: d.is_primary,
                is_active,
                is_removable_virtual: d.is_removable_virtual,
            }
        })
        .collect();
    if !has_match && !items.is_empty() {
        let fallback_idx = items.iter().position(|d| d.is_primary).unwrap_or(0);
        items[fallback_idx].is_active = true;
    }
    items
}

#[cfg(windows)]
struct WindowContext {
    base_title: String,
    input: InputState,
    hud: Arc<Mutex<HudState>>,
    loading_state: Arc<Mutex<ConnectingOverlayState>>,
    parent_hwnd: HWND,
    hud_hwnd: HWND,
    loading_hwnd: HWND,
    tooltip_hwnd: HWND,
    parent_minimized: bool,
    hud_visible: bool,
    loading_visible: bool,
    loading_timer_active: bool,
    tooltip_visible: bool,
    tooltip_state: HudTooltipState,
    last_tooltip_key: Option<(HudButton, String, bool, i32, i32)>,
    created_at: Instant,
    dpi_scale: f32,
    hud_tracking_mouse: bool,
    last_hud_visual: HudVisualState,
    last_hud_show_perf: bool,
    last_hud_display_count: usize,
    last_hud_screen_rect: (i32, i32, i32, i32),
    last_hud_region_dims: (i32, i32, HudVisualState),
    last_hud_paint_sig: HudPaintSignature,
    last_rtt_poll_ms: u64,
    is_fullscreen: bool,
    was_maximized_before_fullscreen: bool,
    saved_windowed_rect: RECT,
    buttons_held_mask: u8,
    absolute_mouse: bool,
    last_mouse_xy: Option<(i32, i32)>,
    cached_vid_w: Arc<AtomicU32>,
    cached_vid_h: Arc<AtomicU32>,
    first_frame_presented: Arc<AtomicBool>,
    pending_cursor: Arc<Mutex<Option<RemoteCursorSnapshot>>>,
    cursor_cache: RemoteCursorCache,
    remote_displays: Arc<Mutex<(Option<String>, Vec<RemoteDisplayInfo>)>>,
    clipboard_sync_enabled: Arc<AtomicBool>,
    clipboard_wakeup: Arc<(Mutex<u64>, std::sync::Condvar)>,
    surrogate_assembler: crate::input::Utf16SurrogateAssembler,
    saved_himc: isize,
    local_ime_mode: bool,
    callbacks: StreamWindowCallbacks,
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
#[cfg(windows)]
const LOADING_TIMER_ID: usize = 1002;
#[cfg(windows)]
const LOADING_TIMER_INTERVAL_MS: u32 = 33;

/// Spawns a dedicated Win32 message-loop thread creating the native streaming window + HUD child bar.
pub fn spawn_stream_window(
    config: StreamWindowConfig,
    forward_input: Arc<AtomicBool>,
    callbacks: StreamWindowCallbacks,
) -> Result<StreamWindowHandle, String> {
    let hwnd_raw = Arc::new(AtomicIsize::new(0));
    let hud_hwnd_raw = Arc::new(AtomicIsize::new(0));
    let closed = Arc::new(AtomicBool::new(false));
    let first_frame_presented = Arc::new(AtomicBool::new(false));
    let cached_vid_w = Arc::new(AtomicU32::new(config.width.max(16)));
    let cached_vid_h = Arc::new(AtomicU32::new(config.height.max(16)));
    let pending_cursor = Arc::new(Mutex::new(None));
    let remote_displays = Arc::new(Mutex::new((None, Vec::new())));
    let clipboard_sync_enabled = Arc::new(AtomicBool::new(true));
    let clipboard_wakeup = Arc::new((Mutex::new(0u64), std::sync::Condvar::new()));
    let created_at = Instant::now();
    let is_fs = matches!(
        config.window_mode,
        StreamWindowMode::Borderless | StreamWindowMode::Fullscreen
    );
    let mut initial_hud = HudState::new(
        config.host_name.clone(),
        config.codec_label.clone(),
        config.width,
        config.height,
        config.fps,
        is_fs,
        config.capture_sys_keys,
    );
    initial_hud.show_perf_hud = config.show_perf_hud;
    initial_hud.dark_mode = config.dark_mode;
    initial_hud.is_maximized = !is_fs;
    let hud_state = Arc::new(Mutex::new(initial_hud));
    let loading_state = Arc::new(Mutex::new(ConnectingOverlayState::new(
        config.host_name.clone(),
    )));

    #[cfg(windows)]
    {
        let (tx, rx) = std::sync::mpsc::channel::<Result<isize, String>>();
        let hwnd_raw_bg = hwnd_raw.clone();
        let hud_hwnd_raw_bg = hud_hwnd_raw.clone();
        let closed_bg = closed.clone();
        let first_frame_bg = first_frame_presented.clone();
        let cached_w_bg = cached_vid_w.clone();
        let cached_h_bg = cached_vid_h.clone();
        let hud_bg = hud_state.clone();
        let loading_bg = loading_state.clone();
        let pending_cursor_bg = pending_cursor.clone();
        let remote_displays_bg = remote_displays.clone();
        let clipboard_sync_bg = clipboard_sync_enabled.clone();
        let clipboard_wakeup_bg = clipboard_wakeup.clone();

        let join_handle = thread::Builder::new()
            .name("prismdesk-stream-window".to_string())
            .spawn(move || {
                run_win32_window_loop(
                    config,
                    hud_bg,
                    loading_bg,
                    created_at,
                    forward_input,
                    first_frame_bg,
                    cached_w_bg,
                    cached_h_bg,
                    pending_cursor_bg,
                    remote_displays_bg,
                    clipboard_sync_bg,
                    clipboard_wakeup_bg,
                    callbacks,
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
            cached_vid_w,
            cached_vid_h,
            created_at,
            hud_state,
            loading_state,
            pending_cursor,
            remote_displays,
            clipboard_sync_enabled,
            clipboard_wakeup,
            join_handle: Mutex::new(Some(join_handle)),
        })
    }

    #[cfg(not(windows))]
    {
        let _ = (forward_input, callbacks);
        Ok(StreamWindowHandle {
            hwnd_raw,
            hud_hwnd_raw,
            closed,
            first_frame_presented,
            cached_vid_w,
            cached_vid_h,
            created_at,
            hud_state,
            loading_state,
            pending_cursor,
            remote_displays,
            clipboard_sync_enabled,
            clipboard_wakeup,
            join_handle: Mutex::new(None),
        })
    }
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn run_win32_window_loop(
    config: StreamWindowConfig,
    hud: Arc<Mutex<HudState>>,
    loading_state: Arc<Mutex<ConnectingOverlayState>>,
    created_at: Instant,
    forward_input: Arc<AtomicBool>,
    first_frame_presented: Arc<AtomicBool>,
    cached_vid_w: Arc<AtomicU32>,
    cached_vid_h: Arc<AtomicU32>,
    pending_cursor: Arc<Mutex<Option<RemoteCursorSnapshot>>>,
    remote_displays: Arc<Mutex<(Option<String>, Vec<RemoteDisplayInfo>)>>,
    clipboard_sync_enabled: Arc<AtomicBool>,
    clipboard_wakeup: Arc<(Mutex<u64>, std::sync::Condvar)>,
    callbacks: StreamWindowCallbacks,
    hwnd_raw_slot: Arc<AtomicIsize>,
    hud_hwnd_raw_slot: Arc<AtomicIsize>,
    closed_flag: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::Sender<Result<isize, String>>,
) {
    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name: Vec<u16> = "PrismDeskNativeStreamWindow\0".encode_utf16().collect();
        let hud_class_name: Vec<u16> = "PrismDeskNativeHudPill\0".encode_utf16().collect();
        let loading_class_name: Vec<u16> = "PrismDeskNativeLoadingOverlay\0".encode_utf16().collect();
        let tooltip_class_name: Vec<u16> = "PrismDeskNativeHudTooltip\0".encode_utf16().collect();

        let (app_icon_big, app_icon_small) = load_app_exe_icons();

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(stream_wnd_proc),
            hInstance: hinstance.into(),
            hIcon: app_icon_big,
            hIconSm: app_icon_small,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(std::ptr::null_mut()),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let hud_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(hud_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(std::ptr::null_mut()),
            lpszClassName: PCWSTR(hud_class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&hud_wc);

        let loading_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(std::ptr::null_mut()),
            lpszClassName: PCWSTR(loading_class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&loading_wc);

        let tooltip_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(std::ptr::null_mut()),
            lpszClassName: PCWSTR(tooltip_class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassExW(&tooltip_wc);

        let title_wide: Vec<u16> = format!("{}\0", config.title).encode_utf16().collect();
        // Omit WS_CLIPCHILDREN: the HUD is a separate owned WS_POPUP top-level window so the
        // parent HWND owns a clean DXGI Flip-Discard surface with zero GDI child conflict.
        // Omit WS_VISIBLE at creation so windowed-maximized launch opens directly maximized without flash.
        let style = WS_OVERLAPPEDWINDOW;

        // Compute an aspect-accurate client rect sized for physical pixels (up to primary work area),
        // rather than clamping the outer frame to 1920x1080 which squishes client area to ~1904x1041.
        let mut work_w = 1920i32;
        let mut work_h = 1040i32;
        let mut work_left = 0i32;
        let mut work_top = 0i32;
        let mon = config
            .target_monitor_hwnd
            .filter(|&raw| raw != 0)
            .map(|raw| HWND(raw as *mut _))
            .filter(|&h| {
                IsWindow(h).as_bool() && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool()
            })
            .map(|h| MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST))
            .filter(|m| !m.is_invalid())
            .unwrap_or_else(|| MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY));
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

        // Measure non-client chrome overhead using target monitor's DPI so client rect is 1:1 physical pixels
        #[link(name = "user32")]
        extern "system" {
            fn GetDpiForSystem() -> u32;
            fn AdjustWindowRectExForDpi(
                lp_rect: *mut RECT,
                dw_style: u32,
                b_menu: i32,
                dw_ex_style: u32,
                dpi: u32,
            ) -> i32;
        }
        #[link(name = "shcore")]
        extern "system" {
            fn GetDpiForMonitor(
                hmonitor: *mut std::ffi::c_void,
                dpi_type: i32,
                dpi_x: *mut u32,
                dpi_y: *mut u32,
            ) -> i32;
        }
        let init_dpi = {
            let mut dpi_x = 0u32;
            let mut dpi_y = 0u32;
            let hr = if !mon.is_invalid() {
                GetDpiForMonitor(mon.0, 0, &mut dpi_x, &mut dpi_y)
            } else {
                -1
            };
            if hr == 0 && dpi_x >= 48 {
                dpi_x
            } else {
                let d = GetDpiForSystem();
                if d >= 48 { d } else { 96 }
            }
        };
        let mut chrome_rc = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if AdjustWindowRectExForDpi(&mut chrome_rc, style.0, 0, 0, init_dpi) == 0 {
            let _ = AdjustWindowRectEx(&mut chrome_rc, style, false, WINDOW_EX_STYLE(0));
        }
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
        if AdjustWindowRectExForDpi(&mut win_rc, style.0, 0, 0, init_dpi) == 0 {
            let _ = AdjustWindowRectEx(&mut win_rc, style, false, WINDOW_EX_STYLE(0));
        }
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
        if !app_icon_big.0.is_null() {
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(app_icon_big.0 as isize));
        }
        if !app_icon_small.0.is_null() {
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(app_icon_small.0 as isize));
        }
        apply_stream_window_chrome(hwnd, config.dark_mode);

        let dpi_scale = crate::hud::get_window_dpi_scale(hwnd);
        let mut client_rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut client_rect);
        let client_w = (client_rect.right - client_rect.left).max(1);
        let mut client_origin = POINT { x: 0, y: 0 };
        let _ = ClientToScreen(hwnd, &mut client_origin);
        let (hud_sx, hud_sy, hud_w, hud_h) = compute_hud_screen_rect_with_displays(
            client_origin.x,
            client_origin.y,
            client_w,
            HudVisualState::Expanded,
            dpi_scale,
            config.show_perf_hud,
            0,
        );

        // Owned WS_POPUP top-level window (NOT WS_CHILD!): keeps its own independent DWM visual
        // strictly above `hwnd` without fighting DXGI Flip-Discard or triggering MPO mode thrashing.
        let hud_hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            PCWSTR(hud_class_name.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            hud_sx,
            hud_sy,
            hud_w,
            hud_h,
            hwnd,
            None,
            hinstance,
            None,
        )
        .unwrap_or_default();

        let hud_visible = false;
        if !hud_hwnd.0.is_null() {
            hud_hwnd_raw_slot.store(hud_hwnd.0 as isize, Ordering::Release);
            crate::hud::apply_hud_window_region(
                hud_hwnd,
                hud_w,
                hud_h,
                HudVisualState::Expanded,
                dpi_scale,
            );
        }

        // Owned click-through layered popup for the connecting transition animation (composites
        // cleanly above DXGI Flip-Discard while connecting, then fades out & destroys itself).
        let loading_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
            PCWSTR(loading_class_name.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            client_origin.x,
            client_origin.y,
            1,
            1,
            hwnd,
            None,
            hinstance,
            None,
        )
        .unwrap_or_default();

        // Owned click-through layered popup for Fluent hover tooltips on titlebar / HUD buttons.
        let tooltip_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
            PCWSTR(tooltip_class_name.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            hwnd,
            None,
            hinstance,
            None,
        )
        .unwrap_or_default();

        let mut saved_rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut saved_rect);

        // Detach local Windows IME from the streaming window by default so Chinese/English
        // input is handled cleanly by the remote host without conflicting local candidate popups.
        let saved_himc = ImmAssociateContext(hwnd.0, 0);
        // Enable drag-and-drop file uploads directly onto the streaming window.
        DragAcceptFiles(hwnd, true);
        // Register zero-polling event-driven Win32 clipboard format listener.
        let _ = AddClipboardFormatListener(hwnd.0);

        let initial_paint_sig = hud
            .lock()
            .map(|h| HudPaintSignature::from_state(&h))
            .unwrap_or(HudPaintSignature {
                visual: HudVisualState::Expanded,
                is_fullscreen: false,
                dark_mode: config.dark_mode,
                latency_level: crate::hud::LatencyLevel::Unknown,
                active_display_virtual: None,
                expanded_detail: None,
            });

        let ctx = Box::new(WindowContext {
            base_title: config.title.clone(),
            input: InputState::new(config.capture_sys_keys),
            hud: hud.clone(),
            loading_state,
            parent_hwnd: hwnd,
            hud_hwnd,
            loading_hwnd,
            tooltip_hwnd,
            parent_minimized: false,
            hud_visible,
            loading_visible: false,
            loading_timer_active: false,
            tooltip_visible: false,
            tooltip_state: HudTooltipState::default(),
            last_tooltip_key: None,
            created_at,
            dpi_scale,
            hud_tracking_mouse: false,
            last_hud_visual: HudVisualState::Expanded,
            last_hud_show_perf: config.show_perf_hud,
            last_hud_display_count: 0,
            last_hud_screen_rect: (hud_sx, hud_sy, hud_w, hud_h),
            last_hud_region_dims: (hud_w, hud_h, HudVisualState::Expanded),
            last_hud_paint_sig: initial_paint_sig,
            last_rtt_poll_ms: 0,
            is_fullscreen: false,
            was_maximized_before_fullscreen: true,
            saved_windowed_rect: saved_rect,
            buttons_held_mask: 0,
            absolute_mouse: config.absolute_mouse,
            last_mouse_xy: None,
            cached_vid_w,
            cached_vid_h,
            first_frame_presented,
            pending_cursor,
            cursor_cache: RemoteCursorCache::new(),
            remote_displays,
            clipboard_sync_enabled,
            clipboard_wakeup,
            surrogate_assembler: crate::input::Utf16SurrogateAssembler::default(),
            saved_himc,
            local_ime_mode: false,
            callbacks,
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
            let _ = ShowWindow(hwnd, SW_SHOW);
        } else {
            // Re-run WM_NCCALCSIZE with ctx attached, then open directly in maximized windowed mode ("窗口化全屏")
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
            if let Ok(mut h) = (*ctx_ptr).hud.lock() {
                h.is_maximized = IsZoomed(hwnd).as_bool();
            }
        }
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
        sync_hud_window(hwnd, &mut *ctx_ptr, true);
        if !(*ctx_ptr).loading_hwnd.0.is_null() {
            sync_loading_overlay(hwnd, &mut *ctx_ptr);
            let _ = SetTimer(hwnd, LOADING_TIMER_ID, LOADING_TIMER_INTERVAL_MS, None);
            (*ctx_ptr).loading_timer_active = true;
        }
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
        let zoomed = IsZoomed(hwnd).as_bool();
        ctx.was_maximized_before_fullscreen = zoomed || ctx.was_maximized_before_fullscreen;
        if !zoomed && IsWindowVisible(hwnd).as_bool() {
            let _ = GetWindowRect(hwnd, &mut ctx.saved_windowed_rect);
            ctx.was_maximized_before_fullscreen = false;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut mi).as_bool() {
            let r = mi.rcMonitor;
            ctx.is_fullscreen = true;
            if let Ok(mut h) = ctx.hud.lock() {
                h.is_fullscreen = true;
                h.is_maximized = false;
            }
            SetWindowLongPtrW(
                hwnd,
                GWL_STYLE,
                (WS_POPUP | WS_VISIBLE).0 as isize,
            );
            let _ = SetWindowPos(
                hwnd,
                HWND_TOP,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_FRAMECHANGED,
            );
        }
    } else {
        ctx.is_fullscreen = false;
        if let Ok(mut h) = ctx.hud.lock() {
            h.is_fullscreen = false;
        }
        SetWindowLongPtrW(
            hwnd,
            GWL_STYLE,
            (WS_OVERLAPPEDWINDOW | WS_VISIBLE).0 as isize,
        );
        let r = ctx.saved_windowed_rect;
        let _ = SetWindowPos(
            hwnd,
            HWND_TOP,
            r.left,
            r.top,
            (r.right - r.left).max(960),
            (r.bottom - r.top).max(540),
            SWP_FRAMECHANGED,
        );
        if ctx.was_maximized_before_fullscreen {
            let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
        }
        if let Ok(mut h) = ctx.hud.lock() {
            h.is_maximized = IsZoomed(hwnd).as_bool();
        }
    }

    hide_tooltip_window(ctx);
    sync_hud_window(hwnd, ctx, true);
    sync_loading_overlay(hwnd, ctx);
}

/// Returns `true` if the owned `hud` popup currently sits above `parent` in desktop Z-order.
/// In the steady state `GetWindow(hud, GW_HWNDNEXT)` reaches `parent` on the very first hop.
#[cfg(windows)]
unsafe fn is_hud_above_parent(parent: HWND, hud: HWND) -> bool {
    if parent.0.is_null() || hud.0.is_null() {
        return false;
    }
    let mut cur = hud;
    for _ in 0..64 {
        match GetWindow(cur, GW_HWNDNEXT) {
            Ok(next) if !next.0.is_null() => {
                if next == parent {
                    return true;
                }
                cur = next;
            }
            _ => break,
        }
    }
    false
}

/// Computes the `hWndInsertAfter` target placing an owned overlay immediately above `anchor`
/// without jumping over unrelated windows that legitimately cover `anchor` or entering
/// `WS_EX_TOPMOST`. Skips our own owned helper windows in `skip`.
#[cfg(windows)]
unsafe fn hud_insert_after_target(anchor: HWND, skip: &[HWND]) -> HWND {
    let mut cur = anchor;
    for _ in 0..16 {
        match GetWindow(cur, GW_HWNDPREV) {
            Ok(prev) if !prev.0.is_null() => {
                if skip.iter().any(|&s| !s.0.is_null() && s == prev) {
                    cur = prev;
                    continue;
                }
                let prev_ex = GetWindowLongPtrW(prev, GWL_EXSTYLE) as u32;
                if (prev_ex & WS_EX_TOPMOST.0) != 0 {
                    return HWND_TOP;
                }
                return prev;
            }
            _ => return HWND_TOP,
        }
    }
    HWND_TOP
}

/// Minimal WndProc for click-through layered popups (connecting transition overlay & hover tooltip).
#[cfg(windows)]
unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Immediately hides the hover tooltip popup and resets its state.
#[cfg(windows)]
unsafe fn hide_tooltip_window(ctx: &mut WindowContext) {
    ctx.tooltip_state.hide();
    ctx.last_tooltip_key = None;
    if ctx.tooltip_visible && !ctx.tooltip_hwnd.0.is_null() {
        let _ = ShowWindow(ctx.tooltip_hwnd, SW_HIDE);
        ctx.tooltip_visible = false;
    }
}

/// Synchronizes the Fluent hover tooltip popup with `ctx.tooltip_state` and the hovered button's
/// live screen-space anchor rectangle, clamped cleanly inside the active monitor bounds.
#[cfg(windows)]
unsafe fn sync_tooltip_window(parent: HWND, ctx: &mut WindowContext) {
    if ctx.tooltip_hwnd.0.is_null() {
        return;
    }
    let Some(btn) = ctx.tooltip_state.active_button() else {
        if ctx.tooltip_visible {
            let _ = ShowWindow(ctx.tooltip_hwnd, SW_HIDE);
            ctx.tooltip_visible = false;
            ctx.last_tooltip_key = None;
        }
        return;
    };
    if ctx.parent_minimized || !ctx.hud_visible || ctx.hud_hwnd.0.is_null() {
        hide_tooltip_window(ctx);
        return;
    }

    let mut hud_wr = RECT::default();
    if GetWindowRect(ctx.hud_hwnd, &mut hud_wr).is_err() {
        hide_tooltip_window(ctx);
        return;
    }
    let hud_w = (hud_wr.right - hud_wr.left).max(1);
    let hud_h = (hud_wr.bottom - hud_wr.top).max(1);

    let info = ctx.hud.lock().ok().and_then(|state| {
        if state.menu_open
            || (state.is_fullscreen && state.visual_state() != HudVisualState::Expanded)
        {
            return None;
        }
        let rect = if !state.is_fullscreen {
            TitlebarLayout::compute(
                hud_w,
                hud_h,
                ctx.dpi_scale,
                state.host_name.chars().count(),
                state.displays.len(),
                state.can_add_virtual,
                state.show_perf_hud,
            )
            .button_rect(btn)
        } else {
            HudLayout::compute_local_scaled_with_displays(
                hud_w,
                hud_h,
                ctx.dpi_scale,
                state.displays.len(),
            )
            .button_rect(btn)
        }?;
        Some((state.tooltip_for_button(btn), state.dark_mode, rect))
    });

    let Some((text, dark_mode, local_r)) = info else {
        hide_tooltip_window(ctx);
        return;
    };
    let anchor_screen = (
        hud_wr.left + local_r.0,
        hud_wr.top + local_r.1,
        hud_wr.left + local_r.2,
        hud_wr.top + local_r.3,
    );

    let mut mon_rect = (0i32, 0i32, 1920i32, 1080i32);
    let mon = MonitorFromWindow(parent, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(mon, &mut mi).as_bool() {
        let r = if ctx.is_fullscreen {
            mi.rcMonitor
        } else {
            mi.rcWork
        };
        mon_rect = (r.left, r.top, r.right, r.bottom);
    }

    let (tw, th) = crate::hud::measure_tooltip_size(&text, ctx.dpi_scale);
    let (tx, ty, tw, th) =
        compute_tooltip_screen_rect(anchor_screen, tw, th, mon_rect, ctx.dpi_scale);

    let next_key = (btn, text.clone(), dark_mode, tx, ty);
    if !ctx.tooltip_visible || ctx.last_tooltip_key.as_ref() != Some(&next_key) {
        crate::hud::paint_tooltip_window(
            ctx.tooltip_hwnd,
            &text,
            dark_mode,
            ctx.dpi_scale,
            tx,
            ty,
            tw,
            th,
        );
        ctx.last_tooltip_key = Some(next_key);
    }

    let insert_after = hud_insert_after_target(ctx.hud_hwnd, &[ctx.tooltip_hwnd]);
    let _ = SetWindowPos(
        ctx.tooltip_hwnd,
        insert_after,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
    );
    if !ctx.tooltip_visible {
        let _ = ShowWindow(ctx.tooltip_hwnd, SW_SHOWNOACTIVATE);
        ctx.tooltip_visible = true;
    }
}

/// Synchronizes and animates the connecting transition overlay popup above the DXGI Flip-Discard
/// swapchain until the first decoded video frame finishes fading in, then destroys it cleanly.
#[cfg(windows)]
unsafe fn sync_loading_overlay(parent: HWND, ctx: &mut WindowContext) {
    if ctx.loading_hwnd.0.is_null() {
        return;
    }

    if ctx.parent_minimized || !IsWindowVisible(parent).as_bool() {
        if ctx.loading_visible {
            let _ = ShowWindow(ctx.loading_hwnd, SW_HIDE);
            ctx.loading_visible = false;
        }
        return;
    }

    let now_ms = ctx.now_ms();
    let first_frame = ctx.first_frame_presented.load(Ordering::Acquire);
    let (alpha, finished, snapshot) = match ctx.loading_state.lock() {
        Ok(mut st) => {
            if first_frame {
                st.begin_fade_out(now_ms);
            }
            let (a, done) = st.tick(now_ms);
            (a, done, st.clone())
        }
        Err(_) => (0, true, ConnectingOverlayState::new("")),
    };

    if finished || alpha == 0 {
        let _ = ShowWindow(ctx.loading_hwnd, SW_HIDE);
        let _ = DestroyWindow(ctx.loading_hwnd);
        ctx.loading_hwnd = HWND::default();
        ctx.loading_visible = false;
        if ctx.loading_timer_active {
            let _ = KillTimer(parent, LOADING_TIMER_ID);
            ctx.loading_timer_active = false;
        }
        return;
    }

    let mut rc = RECT::default();
    let _ = GetClientRect(parent, &mut rc);
    let client_w = (rc.right - rc.left).max(1);
    let client_h = (rc.bottom - rc.top).max(1);
    let mut origin = POINT { x: 0, y: 0 };
    let _ = ClientToScreen(parent, &mut origin);

    let (lx, ly, lw, lh) = compute_loading_overlay_screen_rect(
        origin.x,
        origin.y,
        client_w,
        client_h,
        ctx.dpi_scale,
    );

    crate::hud::paint_connecting_overlay_window(
        ctx.loading_hwnd,
        &snapshot,
        now_ms,
        alpha,
        ctx.dpi_scale,
        lx,
        ly,
        lw,
        lh,
    );

    // Keep Z-order strictly: tooltip > hud_hwnd > loading_hwnd > parent (stream_hwnd)
    let needs_z = !is_hud_above_parent(parent, ctx.loading_hwnd)
        || (ctx.hud_visible
            && !ctx.hud_hwnd.0.is_null()
            && is_hud_above_parent(ctx.hud_hwnd, ctx.loading_hwnd));
    if needs_z || !ctx.loading_visible {
        let insert_after = if ctx.hud_visible
            && !ctx.hud_hwnd.0.is_null()
            && is_hud_above_parent(parent, ctx.hud_hwnd)
        {
            ctx.hud_hwnd
        } else {
            hud_insert_after_target(parent, &[ctx.loading_hwnd, ctx.hud_hwnd, ctx.tooltip_hwnd])
        };
        let _ = SetWindowPos(
            ctx.loading_hwnd,
            insert_after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }

    if !ctx.loading_visible {
        let _ = ShowWindow(ctx.loading_hwnd, SW_SHOWNOACTIVATE);
        ctx.loading_visible = true;
    }
}

/// Synchronizes the owned `WS_POPUP` HUD window screen-space geometry, rounded clipping region,
/// and visibility with the parent streaming window and current `HudVisualState` without ever
/// stealing keyboard focus or touching the parent DXGI Flip-Discard surface.
#[cfg(windows)]
unsafe fn sync_hud_window(parent: HWND, ctx: &mut WindowContext, force_geometry: bool) {
    if ctx.hud_hwnd.0.is_null() {
        return;
    }

    if ctx.parent_minimized {
        if ctx.hud_visible {
            let _ = ShowWindow(ctx.hud_hwnd, SW_HIDE);
            ctx.hud_visible = false;
        }
        return;
    }

    let (visual, show_perf, display_count, paint_sig) = ctx
        .hud
        .lock()
        .map(|h| {
            (
                h.visual_state(),
                h.show_perf_hud,
                h.displays.len(),
                HudPaintSignature::from_state(&h),
            )
        })
        .unwrap_or_else(|_| {
            (
                HudVisualState::Expanded,
                false,
                ctx.last_hud_display_count,
                ctx.last_hud_paint_sig.clone(),
            )
        });

    let mut rc = RECT::default();
    let _ = GetClientRect(parent, &mut rc);
    let client_w = (rc.right - rc.left).max(1);
    let mut origin = POINT { x: 0, y: 0 };
    let _ = ClientToScreen(parent, &mut origin);

    let screen_rect = if ctx.is_fullscreen {
        compute_hud_screen_rect_with_displays(
            origin.x,
            origin.y,
            client_w,
            visual,
            ctx.dpi_scale,
            show_perf,
            display_count,
        )
    } else {
        // Integrated Fluent titlebar docked flush above the client area (which WM_NCCALCSIZE reserves)
        let titlebar_h = scaled_titlebar_height(ctx.dpi_scale);
        (origin.x, origin.y - titlebar_h, client_w, titlebar_h)
    };
    let (sx, sy, w, h) = screen_rect;

    let rect_changed = force_geometry
        || screen_rect != ctx.last_hud_screen_rect
        || visual != ctx.last_hud_visual
        || show_perf != ctx.last_hud_show_perf
        || display_count != ctx.last_hud_display_count;
    let region_changed = force_geometry || (w, h, visual) != ctx.last_hud_region_dims;
    let paint_dirty = region_changed || paint_sig != ctx.last_hud_paint_sig;

    ctx.last_hud_visual = visual;
    ctx.last_hud_show_perf = show_perf;
    ctx.last_hud_display_count = display_count;

    let needs_zorder = !is_hud_above_parent(parent, ctx.hud_hwnd);
    if rect_changed || needs_zorder {
        let mut swp_flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        let insert_after = if needs_zorder {
            hud_insert_after_target(parent, &[ctx.hud_hwnd, ctx.loading_hwnd, ctx.tooltip_hwnd])
        } else {
            swp_flags |= SWP_NOZORDER;
            HWND_TOP
        };
        if !rect_changed {
            swp_flags |= SWP_NOMOVE | SWP_NOSIZE;
        }
        let _ = SetWindowPos(
            ctx.hud_hwnd,
            insert_after,
            sx,
            sy,
            w,
            h,
            swp_flags,
        );
        if rect_changed {
            ctx.last_hud_screen_rect = screen_rect;
        }
    }
    if region_changed {
        crate::hud::apply_hud_window_region(ctx.hud_hwnd, w, h, visual, ctx.dpi_scale);
        ctx.last_hud_region_dims = (w, h, visual);
    }

    let mut just_shown = false;
    let should_paint = paint_dirty || !ctx.hud_visible;
    if should_paint {
        ctx.last_hud_paint_sig = paint_sig;
        if let Ok(state) = ctx.hud.lock() {
            crate::hud::paint_hud_window(ctx.hud_hwnd, &state, ctx.dpi_scale);
        }
    }
    if !ctx.hud_visible {
        let _ = ShowWindow(ctx.hud_hwnd, SW_SHOWNOACTIVATE);
        ctx.hud_visible = true;
        just_shown = true;
    }

    if just_shown && !should_paint {
        request_hud_repaint(ctx.hud_hwnd);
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
            (ctx.callbacks.log_fn)("快捷键 Ctrl+Alt+Shift+Q 触发本地安全断开（不关闭远端应用）");
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        LocalShortcutAction::ToggleFullscreen => {
            toggle_borderless_fullscreen(hwnd, ctx);
            (ctx.callbacks.log_fn)(&format!(
                "切换串流窗口模式: fullscreen={}",
                ctx.is_fullscreen
            ));
        }
        LocalShortcutAction::ToggleCaptureSysKeys => {
            ctx.input.capture_sys_keys = !ctx.input.capture_sys_keys;
            if let Ok(mut h) = ctx.hud.lock() {
                h.capture_sys_keys = ctx.input.capture_sys_keys;
            }
            (ctx.callbacks.log_fn)(&format!(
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
        LocalShortcutAction::TogglePerfHud => {
            let now_ms = ctx.now_ms();
            let enabled = ctx
                .hud
                .lock()
                .map(|mut h| h.toggle_perf_hud(now_ms))
                .unwrap_or(false);
            sync_hud_window(hwnd, ctx, true);
            (ctx.callbacks.log_fn)(if enabled {
                "实时性能监控 HUD 已开启 (Ctrl+Alt+Shift+D)"
            } else {
                "实时性能监控 HUD 已关闭"
            });
        }
        LocalShortcutAction::SwitchDisplayNext => {
            let target = ctx.hud.lock().ok().and_then(|h| {
                if h.displays.len() < 2 {
                    return None;
                }
                let cur_pos = h
                    .displays
                    .iter()
                    .position(|d| d.is_active)
                    .unwrap_or(0);
                let next_pos = (cur_pos + 1) % h.displays.len();
                h.displays.get(next_pos).cloned()
            });
            if let Some(d) = target {
                trigger_display_switch(hwnd, ctx.hud_hwnd, ctx, &d);
            }
        }
        LocalShortcutAction::SwitchDisplayIndex(slot_idx) => {
            let target = ctx
                .hud
                .lock()
                .ok()
                .and_then(|h| h.displays.get(slot_idx).cloned());
            if let Some(d) = target {
                if !d.is_active {
                    trigger_display_switch(hwnd, ctx.hud_hwnd, ctx, &d);
                } else {
                    let now_ms = ctx.now_ms();
                    if let Ok(mut h) = ctx.hud.lock() {
                        let lbl = h.displays.len();
                        h.set_action_feedback(format!("当前{}", d.compact_tab_label(lbl)), false, now_ms);
                        h.peek_for_feedback(now_ms);
                    }
                    sync_hud_window(hwnd, ctx, false);
                }
            }
        }
    }
}

#[cfg(windows)]
unsafe fn update_stream_window_title(parent: HWND, ctx: &WindowContext) {
    // Keep the native taskbar/Alt-Tab title clean (host name only; displays live directly in titlebar tabs)
    let w = to_wide_null(&ctx.base_title);
    let _ = SetWindowTextW(parent, PCWSTR(w.as_ptr()));
}

#[cfg(windows)]
unsafe fn trigger_display_switch(
    parent: HWND,
    hud_hwnd: HWND,
    ctx: &mut WindowContext,
    display: &HudDisplayItem,
) {
    let now_ms = ctx.now_ms();
    let total = ctx.hud.lock().map(|h| h.displays.len()).unwrap_or(2);
    let short_lbl = display.compact_tab_label(total);
    if let Ok(mut s) = ctx.hud.lock() {
        s.set_action_feedback(format!("切至{short_lbl}"), false, now_ms);
        s.peek_for_feedback(now_ms);
    }
    sync_hud_window(parent, ctx, false);
    request_hud_repaint(hud_hwnd);
    (ctx.callbacks.log_fn)(&format!(
        "正在切换远端显示器至 {} ({})...",
        display.detailed_menu_label(),
        display.output_name
    ));
    (ctx.callbacks.on_select_display)(display.output_name.clone());
}

/// Opens a dedicated UU-style display selector popup directly below the HUD display strip,
/// showing each monitor's type (虚拟屏 / 物理屏), model name, resolution, and spatial position.
#[cfg(windows)]
unsafe fn show_display_switcher_menu(
    parent: HWND,
    hud_hwnd: HWND,
    ctx: &mut WindowContext,
    screen_x: i32,
    screen_y: i32,
) {
    let now_ms = ctx.now_ms();
    let (displays_snapshot, can_add_virtual) = if let Ok(mut s) = ctx.hud.lock() {
        s.set_menu_open(true, now_ms);
        (s.displays.clone(), s.can_add_virtual)
    } else {
        (Vec::new(), false)
    };

    sync_hud_window(parent, ctx, false);
    request_hud_repaint(hud_hwnd);

    let removable_displays: Vec<HudDisplayItem> = displays_snapshot
        .iter()
        .filter(|d| d.is_removable_virtual)
        .cloned()
        .collect();

    let selected_cmd = if let Ok(hmenu) = CreatePopupMenu() {
        for (i, d) in displays_snapshot.iter().take(32).enumerate() {
            let label = to_wide_null(&d.detailed_menu_label());
            let _ = AppendMenuW(
                hmenu,
                MF_STRING | if d.is_active { MF_CHECKED } else { MF_UNCHECKED },
                (HUD_MENU_DISPLAY_BASE + i as u32) as usize,
                PCWSTR(label.as_ptr()),
            );
        }
        if !displays_snapshot.is_empty() {
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        }
        if can_add_virtual {
            let lbl_add = to_wide_null("+ 新增虚拟扩展屏");
            let _ = AppendMenuW(
                hmenu,
                MF_STRING,
                HUD_MENU_ADD_VIRTUAL_DISPLAY as usize,
                PCWSTR(lbl_add.as_ptr()),
            );
        }
        for (i, d) in removable_displays.iter().take(32).enumerate() {
            let lbl_rem = to_wide_null(&format!(
                "移除虚拟扩展屏 ({} · {}×{})",
                d.compact_tab_label(displays_snapshot.len()),
                d.width,
                d.height
            ));
            let _ = AppendMenuW(
                hmenu,
                MF_STRING,
                (HUD_MENU_REMOVE_VIRTUAL_BASE + i as u32) as usize,
                PCWSTR(lbl_rem.as_ptr()),
            );
        }
        if can_add_virtual || !removable_displays.is_empty() {
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        }
        let lbl_refresh = to_wide_null("刷新显示器列表");
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            HUD_MENU_REFRESH_DISPLAYS as usize,
            PCWSTR(lbl_refresh.as_ptr()),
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
        cmd if (HUD_MENU_DISPLAY_BASE..HUD_MENU_DISPLAY_MAX).contains(&cmd) => {
            let idx = (cmd - HUD_MENU_DISPLAY_BASE) as usize;
            if let Some(d) = displays_snapshot.get(idx) {
                trigger_display_switch(parent, hud_hwnd, ctx, d);
            }
        }
        HUD_MENU_ADD_VIRTUAL_DISPLAY => {
            if let Ok(mut s) = ctx.hud.lock() {
                s.set_action_feedback("新增扩展屏", false, after_ms);
                s.peek_for_feedback(after_ms);
            }
            sync_hud_window(parent, ctx, false);
            request_hud_repaint(hud_hwnd);
            (ctx.callbacks.on_add_virtual_display)();
        }
        cmd if (HUD_MENU_REMOVE_VIRTUAL_BASE..HUD_MENU_REMOVE_VIRTUAL_MAX).contains(&cmd) => {
            let idx = (cmd - HUD_MENU_REMOVE_VIRTUAL_BASE) as usize;
            if let Some(d) = removable_displays.get(idx) {
                if let Ok(mut s) = ctx.hud.lock() {
                    s.set_action_feedback("移除扩展屏", false, after_ms);
                    s.peek_for_feedback(after_ms);
                }
                sync_hud_window(parent, ctx, false);
                request_hud_repaint(hud_hwnd);
                (ctx.callbacks.on_remove_virtual_display)(d.output_name.clone());
            }
        }
        HUD_MENU_REFRESH_DISPLAYS => {
            if let Ok(mut s) = ctx.hud.lock() {
                s.set_action_feedback("刷新屏幕", false, after_ms);
                s.peek_for_feedback(after_ms);
            }
            sync_hud_window(parent, ctx, false);
            request_hud_repaint(hud_hwnd);
            (ctx.callbacks.on_refresh_displays)();
        }
        _ => {
            request_hud_repaint(hud_hwnd);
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
    request_hud_repaint(ctx.hud_hwnd);

    match toggle_target {
        Some(enable) => {
            (ctx.callbacks.log_fn)(if enable {
                "正在开启远端隐私防窥模式..."
            } else {
                "正在关闭远端隐私防窥模式..."
            });
            (ctx.callbacks.on_toggle_privacy)(enable);
        }
        None => {
            (ctx.callbacks.log_fn)("当前远端主机不支持 /privacy 隐私控制接口（旧版主机）");
        }
    }
}

#[cfg(windows)]
unsafe fn paint_obsidian_backdrop(hwnd: HWND, _status_text: &str) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    // Deep obsidian canvas #0B0E14 (COLORREF = 0x00BBGGRR) matching decoder::present_obsidian_frame
    // pixel-for-pixel so DXGI Flip-Discard attach produces zero flash behind the layered connecting card.
    let bg_brush = CreateSolidBrush(COLORREF(0x0014_0E0B));
    let _ = FillRect(hdc, &rc, bg_brush);
    let _ = DeleteObject(bg_brush);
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
    if !ctx.absolute_mouse {
        if let Some((lx, ly)) = ctx.last_mouse_xy {
            ctx.input
                .handle_mouse_move_relative(x - lx, y - ly, forward);
        }
        ctx.last_mouse_xy = Some((x, y));
        return;
    }
    ctx.last_mouse_xy = Some((x, y));
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let client_w = (rc.right - rc.left).max(1) as u32;
    let client_h = (rc.bottom - rc.top).max(1) as u32;
    // Lock-free atomic read of decoded video dimensions (avoids locking hud mutex on 1000Hz WM_MOUSEMOVE)
    let vid_w = ctx.cached_vid_w.load(Ordering::Relaxed).max(1);
    let vid_h = ctx.cached_vid_h.load(Ordering::Relaxed).max(1);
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
unsafe fn release_all_held_mouse_buttons(ctx: &mut WindowContext, forward: bool) {
    let mask = ctx.buttons_held_mask;
    if mask == 0 {
        return;
    }
    ctx.buttons_held_mask = 0;
    let pairs: &[(u8, i32)] = &[
        (0x01, ffi::BUTTON_LEFT),
        (0x02, ffi::BUTTON_RIGHT),
        (0x04, ffi::BUTTON_MIDDLE),
        (0x08, ffi::BUTTON_X1),
        (0x10, ffi::BUTTON_X2),
    ];
    for &(bit, btn) in pairs {
        if (mask & bit) != 0 {
            ctx.input.handle_mouse_button(btn, false, forward);
        }
    }
}

/// Applies the latest synchronized remote hardware cursor (`HCURSOR`) or hides the cursor
/// when the remote OS has hidden it. Returns `true` if handled.
#[cfg(windows)]
unsafe fn apply_active_remote_cursor(ctx: &WindowContext) -> bool {
    if !ctx.cursor_cache.visible {
        SetCursor(HCURSOR(std::ptr::null_mut()));
        return true;
    }
    if let Some(hcur) = ctx.cursor_cache.current {
        SetCursor(hcur);
        return true;
    }
    false
}

/// Opens a native Win32 multi-file picker dialog (`comdlg32!GetOpenFileNameW`) off-thread
/// and invokes `on_selected` with any chosen files.
#[cfg(windows)]
fn pick_local_files_async(on_selected: Arc<dyn Fn(Vec<PathBuf>) + Send + Sync>) {
    #[repr(C)]
    struct OpenFileNameW {
        l_struct_size: u32,
        hwnd_owner: *mut std::ffi::c_void,
        h_instance: *mut std::ffi::c_void,
        lpstr_filter: *const u16,
        lpstr_custom_filter: *mut u16,
        n_max_cust_filter: u32,
        n_filter_index: u32,
        lpstr_file: *mut u16,
        n_max_file: u32,
        lpstr_file_title: *mut u16,
        n_max_file_title: u32,
        lpstr_initial_dir: *const u16,
        lpstr_title: *const u16,
        flags: u32,
        n_file_offset: u16,
        n_file_extension: u16,
        lpstr_def_ext: *const u16,
        l_cust_data: isize,
        lpfn_hook: *const std::ffi::c_void,
        lp_template_name: *const u16,
        pv_reserved: *mut std::ffi::c_void,
        dw_reserved: u32,
        flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    extern "system" {
        fn GetOpenFileNameW(lpofn: *mut OpenFileNameW) -> i32;
    }

    const OFN_ALLOWMULTISELECT: u32 = 0x0000_0200;
    const OFN_EXPLORER: u32 = 0x0008_0000;
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;

    thread::Builder::new()
        .name("prismdesk-file-picker".to_string())
        .spawn(move || {
            let mut file_buf = vec![0u16; 32_768];
            let filter: Vec<u16> = "所有文件 (*.*)\0*.*\0\0".encode_utf16().collect();
            let title = to_wide_null("选择要发送到远端主机的文件");

            let mut ofn = OpenFileNameW {
                l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
                hwnd_owner: std::ptr::null_mut(),
                h_instance: std::ptr::null_mut(),
                lpstr_filter: filter.as_ptr(),
                lpstr_custom_filter: std::ptr::null_mut(),
                n_max_cust_filter: 0,
                n_filter_index: 1,
                lpstr_file: file_buf.as_mut_ptr(),
                n_max_file: file_buf.len() as u32,
                lpstr_file_title: std::ptr::null_mut(),
                n_max_file_title: 0,
                lpstr_initial_dir: std::ptr::null(),
                lpstr_title: title.as_ptr(),
                flags: OFN_ALLOWMULTISELECT | OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
                n_file_offset: 0,
                n_file_extension: 0,
                lpstr_def_ext: std::ptr::null(),
                l_cust_data: 0,
                lpfn_hook: std::ptr::null(),
                lp_template_name: std::ptr::null(),
                pv_reserved: std::ptr::null_mut(),
                dw_reserved: 0,
                flags_ex: 0,
            };

            let ok = unsafe { GetOpenFileNameW(&mut ofn) };
            if ok == 0 {
                return;
            }
            let parts: Vec<String> = file_buf
                .split(|&c| c == 0)
                .take_while(|s| !s.is_empty())
                .map(String::from_utf16_lossy)
                .collect();
            let paths = if parts.len() == 1 {
                vec![PathBuf::from(&parts[0])]
            } else if parts.len() > 1 {
                let dir = PathBuf::from(&parts[0]);
                parts[1..].iter().map(|f| dir.join(f)).collect()
            } else {
                Vec::new()
            };
            if !paths.is_empty() {
                (on_selected)(paths);
            }
        })
        .ok();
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

/// Shows the native Win32 context menu for secondary HUD actions (`切换显示器`, `发送 Ctrl+Alt+Del`,
/// `远程锁屏`, `远程关机`, `发送文件`, `接收远端复制的文件`, `剪贴板同步`, `本地输入法上屏`,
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
    let (is_pinned, capture_sys_keys, show_perf_hud, can_add_virtual) =
        if let Ok(mut s) = ctx.hud.lock() {
            s.set_menu_open(true, now_ms);
            (
                s.mode == HudVisibilityMode::Pinned,
                s.capture_sys_keys,
                s.show_perf_hud,
                s.can_add_virtual,
            )
        } else {
            (false, ctx.input.capture_sys_keys, false, false)
        };
    let clipboard_on = ctx.clipboard_sync_enabled.load(Ordering::Acquire);
    let local_ime_on = ctx.local_ime_mode;
    let (active_display, displays_snapshot) = ctx
        .remote_displays
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|_| (None, Vec::new()));
    let hud_displays_snapshot = build_hud_display_items(
        active_display.as_deref(),
        &displays_snapshot,
    );
    let removable_displays: Vec<HudDisplayItem> = hud_displays_snapshot
        .iter()
        .filter(|d| d.is_removable_virtual)
        .cloned()
        .collect();

    sync_hud_window(parent, ctx, false);
    request_hud_repaint(hud_hwnd);

    let selected_cmd = if let Ok(hmenu) = CreatePopupMenu() {
        // Multi-display submenu (shown when host advertises attached outputs or virtual display support)
        if !hud_displays_snapshot.is_empty() || can_add_virtual {
            if let Ok(sub) = CreatePopupMenu() {
                for (i, d) in hud_displays_snapshot.iter().take(32).enumerate() {
                    let label = to_wide_null(&d.detailed_menu_label());
                    let _ = AppendMenuW(
                        sub,
                        MF_STRING | if d.is_active { MF_CHECKED } else { MF_UNCHECKED },
                        (HUD_MENU_DISPLAY_BASE + i as u32) as usize,
                        PCWSTR(label.as_ptr()),
                    );
                }
                if !hud_displays_snapshot.is_empty() {
                    let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
                }
                if can_add_virtual {
                    let lbl_add = to_wide_null("+ 新增虚拟扩展屏");
                    let _ = AppendMenuW(
                        sub,
                        MF_STRING,
                        HUD_MENU_ADD_VIRTUAL_DISPLAY as usize,
                        PCWSTR(lbl_add.as_ptr()),
                    );
                }
                for (i, d) in removable_displays.iter().take(32).enumerate() {
                    let lbl_rem = to_wide_null(&format!(
                        "移除虚拟扩展屏 ({} · {}×{})",
                        d.compact_tab_label(hud_displays_snapshot.len()),
                        d.width,
                        d.height
                    ));
                    let _ = AppendMenuW(
                        sub,
                        MF_STRING,
                        (HUD_MENU_REMOVE_VIRTUAL_BASE + i as u32) as usize,
                        PCWSTR(lbl_rem.as_ptr()),
                    );
                }
                if can_add_virtual || !removable_displays.is_empty() {
                    let _ = AppendMenuW(sub, MF_SEPARATOR, 0, PCWSTR::null());
                }
                let lbl_refresh = to_wide_null("刷新显示器列表");
                let _ = AppendMenuW(
                    sub,
                    MF_STRING,
                    HUD_MENU_REFRESH_DISPLAYS as usize,
                    PCWSTR(lbl_refresh.as_ptr()),
                );
                let lbl_displays = to_wide_null("切换显示器 (Ctrl+Alt+Shift+N)");
                let _ = AppendMenuW(
                    hmenu,
                    MF_POPUP,
                    sub.0 as usize,
                    PCWSTR(lbl_displays.as_ptr()),
                );
            }
        }

        let lbl_sas = to_wide_null("发送 Ctrl+Alt+Del");
        let lbl_lock = to_wide_null("远程锁屏");
        let lbl_shutdown = to_wide_null("远程关机...");
        let lbl_upload = to_wide_null("发送文件...");
        let lbl_download = to_wide_null("接收远端复制的文件");
        let lbl_clipboard = to_wide_null("剪贴板双向同步");
        let lbl_local_ime = to_wide_null("本地输入法上屏 (默认用远端)");
        let lbl_pin = to_wide_null("固定状态栏");
        let lbl_perf_hud = to_wide_null("性能监控面板 (Ctrl+Alt+Shift+D)");
        let lbl_sys_keys = to_wide_null("捕获系统键 (Alt+Tab / Win)");
        let lbl_disconnect = to_wide_null("断开连接  (Ctrl+Alt+Shift+Q)");

        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            HUD_MENU_SAS as usize,
            PCWSTR(lbl_sas.as_ptr()),
        );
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
            MF_STRING,
            HUD_MENU_UPLOAD_FILES as usize,
            PCWSTR(lbl_upload.as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            HUD_MENU_DOWNLOAD_COPIED as usize,
            PCWSTR(lbl_download.as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if clipboard_on { MF_CHECKED } else { MF_UNCHECKED },
            HUD_MENU_CLIPBOARD_SYNC as usize,
            PCWSTR(lbl_clipboard.as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if local_ime_on { MF_CHECKED } else { MF_UNCHECKED },
            HUD_MENU_LOCAL_IME as usize,
            PCWSTR(lbl_local_ime.as_ptr()),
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
            MF_STRING | if show_perf_hud { MF_CHECKED } else { MF_UNCHECKED },
            HUD_MENU_PERF_HUD as usize,
            PCWSTR(lbl_perf_hud.as_ptr()),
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
        cmd if (HUD_MENU_DISPLAY_BASE..HUD_MENU_DISPLAY_MAX).contains(&cmd) => {
            let idx = (cmd - HUD_MENU_DISPLAY_BASE) as usize;
            if let Some(d) = hud_displays_snapshot.get(idx) {
                trigger_display_switch(parent, hud_hwnd, ctx, d);
            }
        }
        HUD_MENU_ADD_VIRTUAL_DISPLAY => {
            if let Ok(mut s) = ctx.hud.lock() {
                s.set_action_feedback("新增扩展屏", false, after_ms);
                s.peek_for_feedback(after_ms);
            }
            sync_hud_window(parent, ctx, false);
            request_hud_repaint(hud_hwnd);
            (ctx.callbacks.on_add_virtual_display)();
        }
        cmd if (HUD_MENU_REMOVE_VIRTUAL_BASE..HUD_MENU_REMOVE_VIRTUAL_MAX).contains(&cmd) => {
            let idx = (cmd - HUD_MENU_REMOVE_VIRTUAL_BASE) as usize;
            if let Some(d) = removable_displays.get(idx) {
                if let Ok(mut s) = ctx.hud.lock() {
                    s.set_action_feedback("移除扩展屏", false, after_ms);
                    s.peek_for_feedback(after_ms);
                }
                sync_hud_window(parent, ctx, false);
                request_hud_repaint(hud_hwnd);
                (ctx.callbacks.on_remove_virtual_display)(d.output_name.clone());
            }
        }
        HUD_MENU_REFRESH_DISPLAYS => {
            if let Ok(mut s) = ctx.hud.lock() {
                s.set_action_feedback("刷新屏幕", false, after_ms);
                s.peek_for_feedback(after_ms);
            }
            sync_hud_window(parent, ctx, false);
            request_hud_repaint(hud_hwnd);
            (ctx.callbacks.on_refresh_displays)();
        }
        HUD_MENU_SAS => {
            if let Ok(mut s) = ctx.hud.lock() {
                s.set_action_feedback("发送CAD", false, after_ms);
                s.peek_for_feedback(after_ms);
            }
            sync_hud_window(parent, ctx, false);
            request_hud_repaint(hud_hwnd);
            (ctx.callbacks.log_fn)("正在发送 Ctrl+Alt+Del (SAS)...");
            (ctx.callbacks.on_remote_sas)();
        }
        HUD_MENU_LOCK => {
            if let Ok(mut s) = ctx.hud.lock() {
                s.set_action_feedback("锁屏中", false, after_ms);
                s.peek_for_feedback(after_ms);
            }
            sync_hud_window(parent, ctx, false);
            request_hud_repaint(hud_hwnd);
            (ctx.callbacks.log_fn)("正在发送远端锁屏指令...");
            (ctx.callbacks.on_remote_lock)();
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
                request_hud_repaint(hud_hwnd);
                (ctx.callbacks.log_fn)("远程关机已确认，正在发送远程关机指令...");
                (ctx.callbacks.on_remote_shutdown)();
            }
        }
        HUD_MENU_UPLOAD_FILES => {
            pick_local_files_async(ctx.callbacks.on_upload_files.clone());
        }
        HUD_MENU_DOWNLOAD_COPIED => {
            if let Ok(mut s) = ctx.hud.lock() {
                s.set_action_feedback("拉取中", false, after_ms);
                s.peek_for_feedback(after_ms);
            }
            sync_hud_window(parent, ctx, false);
            request_hud_repaint(hud_hwnd);
            (ctx.callbacks.on_download_copied_files)();
        }
        HUD_MENU_CLIPBOARD_SYNC => {
            let next = !ctx.clipboard_sync_enabled.load(Ordering::Acquire);
            ctx.clipboard_sync_enabled.store(next, Ordering::Release);
            if let Ok(mut s) = ctx.hud.lock() {
                s.set_action_feedback(if next { "剪贴板开" } else { "剪贴板关" }, false, after_ms);
                s.peek_for_feedback(after_ms);
            }
            sync_hud_window(parent, ctx, false);
            request_hud_repaint(hud_hwnd);
            (ctx.callbacks.log_fn)(if next {
                "剪贴板双向同步已开启"
            } else {
                "剪贴板双向同步已暂停"
            });
        }
        HUD_MENU_LOCAL_IME => {
            ctx.local_ime_mode = !ctx.local_ime_mode;
            if ctx.local_ime_mode {
                let _ = ImmAssociateContext(parent.0, ctx.saved_himc);
            } else {
                let _ = ImmAssociateContext(parent.0, 0);
            }
            if let Ok(mut s) = ctx.hud.lock() {
                s.set_action_feedback(
                    if ctx.local_ime_mode { "本地IME" } else { "远端IME" },
                    false,
                    after_ms,
                );
                s.peek_for_feedback(after_ms);
            }
            sync_hud_window(parent, ctx, false);
            request_hud_repaint(hud_hwnd);
            (ctx.callbacks.log_fn)(if ctx.local_ime_mode {
                "已切换为本地输入法上屏（通过 Unicode 文本直发远端）"
            } else {
                "已切换为远端输入法直通（禁用本机 IME 冲突弹窗）"
            });
        }
        HUD_MENU_PIN => {
            let new_mode = ctx
                .hud
                .lock()
                .map(|mut s| s.toggle_pin(after_ms))
                .unwrap_or(HudVisibilityMode::AutoHide);
            sync_hud_window(parent, ctx, false);
            request_hud_repaint(hud_hwnd);
            (ctx.callbacks.log_fn)(if new_mode == HudVisibilityMode::Pinned {
                "顶部状态栏已固定显示"
            } else {
                "顶部状态栏已切换为自动收起"
            });
        }
        HUD_MENU_PERF_HUD => {
            apply_shortcut(parent, ctx, LocalShortcutAction::TogglePerfHud);
        }
        HUD_MENU_CAPTURE_SYS_KEYS => {
            apply_shortcut(parent, ctx, LocalShortcutAction::ToggleCaptureSysKeys);
        }
        HUD_MENU_DISCONNECT => {
            (ctx.callbacks.log_fn)("通过顶部状态栏菜单触发本地安全断开（不关闭远端应用）");
            let _ = PostMessageW(parent, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        _ => {
            request_hud_repaint(hud_hwnd);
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
        WM_PAINT | WM_APP_HUD_REPAINT => {
            if !ctx_ptr.is_null() {
                let ctx = &mut *ctx_ptr;
                if let Ok(state) = ctx.hud.lock() {
                    ctx.last_hud_paint_sig = HudPaintSignature::from_state(&state);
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
                let (vis_changed, hover_changed, hovered_btn, menu_open) =
                    if let Ok(mut state) = ctx.hud.lock() {
                        let hovered_btn = if !state.is_fullscreen {
                            let tb = TitlebarLayout::compute(
                                w,
                                h,
                                ctx.dpi_scale,
                                state.host_name.chars().count(),
                                state.displays.len(),
                                state.can_add_virtual,
                                state.show_perf_hud,
                            );
                            tb.hit_test(x, y)
                        } else if state.visual_state() == HudVisualState::Expanded {
                            let layout = HudLayout::compute_local_scaled_with_displays(
                                w,
                                h,
                                ctx.dpi_scale,
                                state.displays.len(),
                            );
                            layout.hit_test_button(x, y)
                        } else {
                            None
                        };
                        let (vc, hc) = state.on_hud_mouse_move(hovered_btn, now_ms);
                        (vc, hc, hovered_btn, state.menu_open)
                    } else {
                        (false, false, None, false)
                    };

                if vis_changed {
                    let parent = ctx.parent_hwnd;
                    if !parent.0.is_null() {
                        sync_hud_window(parent, ctx, false);
                    }
                } else if hover_changed {
                    if let Ok(state) = ctx.hud.lock() {
                        ctx.last_hud_paint_sig = HudPaintSignature::from_state(&state);
                        crate::hud::paint_hud_window(hwnd, &state, ctx.dpi_scale);
                    }
                }
                if ctx.tooltip_state.on_hover_change(hovered_btn, menu_open, now_ms) {
                    let parent = ctx.parent_hwnd;
                    if !parent.0.is_null() {
                        sync_tooltip_window(parent, ctx);
                    }
                }
                return LRESULT(0);
            }
        }
        WM_MOUSELEAVE_MSG => {
            if !ctx_ptr.is_null() {
                let ctx = &mut *ctx_ptr;
                ctx.hud_tracking_mouse = false;
                hide_tooltip_window(ctx);
                let now_ms = ctx.now_ms();
                let hover_changed = if let Ok(mut state) = ctx.hud.lock() {
                    let (_, hc) = state.on_hud_mouse_leave(now_ms);
                    hc
                } else {
                    false
                };
                if hover_changed {
                    if let Ok(state) = ctx.hud.lock() {
                        ctx.last_hud_paint_sig = HudPaintSignature::from_state(&state);
                        crate::hud::paint_hud_window(hwnd, &state, ctx.dpi_scale);
                    }
                }
                return LRESULT(0);
            }
        }
        WM_SETCURSOR => {
            if !ctx_ptr.is_null() {
                let ctx = &*ctx_ptr;
                let mut cursor_id = IDC_ARROW;
                if !ctx.is_fullscreen {
                    let parent = ctx.parent_hwnd;
                    let on_top_resize = if !parent.0.is_null() && !IsZoomed(parent).as_bool() {
                        let mut pt = POINT::default();
                        if GetCursorPos(&mut pt).is_ok() && ScreenToClient(hwnd, &mut pt).as_bool() {
                            pt.y >= 0 && pt.y < ((5.0 * ctx.dpi_scale).round() as i32).max(4)
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if on_top_resize {
                        cursor_id = IDC_SIZENS;
                    } else if ctx
                        .hud
                        .lock()
                        .map(|s| s.hovered_button.is_some())
                        .unwrap_or(false)
                    {
                        cursor_id = IDC_HAND;
                    }
                } else {
                    let use_hand = ctx
                        .hud
                        .lock()
                        .map(|s| {
                            s.visual_state() == HudVisualState::CollapsedTab
                                || s.hovered_button.is_some()
                        })
                        .unwrap_or(false);
                    if use_hand {
                        cursor_id = IDC_HAND;
                    }
                }
                if let Ok(cur) = LoadCursorW(None, cursor_id) {
                    SetCursor(cur);
                    return LRESULT(1);
                }
            }
        }
        WM_LBUTTONDBLCLK => {
            if !ctx_ptr.is_null() {
                let ctx = &mut *ctx_ptr;
                hide_tooltip_window(ctx);
                if !ctx.is_fullscreen {
                    let x = (lparam.0 & 0xFFFF) as i16 as i32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    let w = rc.right - rc.left;
                    let h = rc.bottom - rc.top;
                    let hit = ctx
                        .hud
                        .lock()
                        .ok()
                        .and_then(|s| {
                            TitlebarLayout::compute(
                                w,
                                h,
                                ctx.dpi_scale,
                                s.host_name.chars().count(),
                                s.displays.len(),
                                s.can_add_virtual,
                                s.show_perf_hud,
                            )
                            .hit_test(x, y)
                        });
                    if hit.is_none() {
                        let parent = ctx.parent_hwnd;
                        if !parent.0.is_null() {
                            if IsZoomed(parent).as_bool() {
                                let _ = ShowWindow(parent, SW_RESTORE);
                            } else {
                                let _ = ShowWindow(parent, SW_MAXIMIZE);
                            }
                            let _ = SetFocus(parent);
                        }
                    }
                    return LRESULT(0);
                }
            }
        }
        WM_LBUTTONDOWN => {
            if !ctx_ptr.is_null() {
                let ctx = &mut *ctx_ptr;
                hide_tooltip_window(ctx);
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let w = rc.right - rc.left;
                let h = rc.bottom - rc.top;
                let now_ms = ctx.now_ms();

                let parent = ctx.parent_hwnd;
                if !parent.0.is_null() {
                    if !ctx.is_fullscreen {
                        let (displays_snapshot, host_chars, can_add_virtual, show_perf) = ctx
                            .hud
                            .lock()
                            .map(|s| {
                                (
                                    s.displays.clone(),
                                    s.host_name.chars().count(),
                                    s.can_add_virtual,
                                    s.show_perf_hud,
                                )
                            })
                            .unwrap_or_default();
                        let tb = TitlebarLayout::compute(
                            w,
                            h,
                            ctx.dpi_scale,
                            host_chars,
                            displays_snapshot.len(),
                            can_add_virtual,
                            show_perf,
                        );
                        if let Some(btn) = tb.hit_test(x, y) {
                            match btn {
                                HudButton::DisplaySlot(slot_idx) => {
                                    let total = displays_snapshot.len();
                                    let open_dropdown = total == 1
                                        || total > HUD_MAX_INLINE_DISPLAYS
                                        || displays_snapshot
                                            .get(slot_idx)
                                            .is_some_and(|d| d.is_active);
                                    if open_dropdown {
                                        let btn_rect = tb.btn_displays[slot_idx.min(HUD_MAX_INLINE_DISPLAYS - 1)];
                                        let mut anchor = POINT { x: btn_rect.0, y: h + 2 };
                                        let _ = ClientToScreen(hwnd, &mut anchor);
                                        show_display_switcher_menu(
                                            parent, hwnd, ctx, anchor.x, anchor.y,
                                        );
                                    } else if let Some(target_disp) = displays_snapshot.get(slot_idx) {
                                        trigger_display_switch(parent, hwnd, ctx, target_disp);
                                    }
                                }
                                HudButton::DisplayAdd => {
                                    if let Ok(mut s) = ctx.hud.lock() {
                                        s.set_action_feedback("新增扩展屏", false, now_ms);
                                    }
                                    sync_hud_window(parent, ctx, false);
                                    request_hud_repaint(hwnd);
                                    (ctx.callbacks.on_add_virtual_display)();
                                }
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
                                    let mut anchor = POINT { x: tb.btn_more.0, y: h + 2 };
                                    let _ = ClientToScreen(hwnd, &mut anchor);
                                    show_hud_context_menu(parent, hwnd, ctx, anchor.x, anchor.y);
                                }
                                HudButton::Disconnect => {
                                    (ctx.callbacks.log_fn)(
                                        "通过标题栏断开按钮触发本地安全断开（不关闭远端应用）",
                                    );
                                    let _ = PostMessageW(parent, WM_CLOSE, WPARAM(0), LPARAM(0));
                                }
                                HudButton::WinMinimize => {
                                    let _ = ShowWindow(parent, SW_MINIMIZE);
                                }
                                HudButton::WinMaximize => {
                                    if IsZoomed(parent).as_bool() {
                                        let _ = ShowWindow(parent, SW_RESTORE);
                                    } else {
                                        let _ = ShowWindow(parent, SW_MAXIMIZE);
                                    }
                                }
                                HudButton::WinClose => {
                                    let _ = PostMessageW(parent, WM_CLOSE, WPARAM(0), LPARAM(0));
                                }
                            }
                            let _ = SetFocus(parent);
                        } else {
                            // Empty titlebar space -> native Win11 drag & Aero Snap (or top-edge resize)
                            let _ = SetForegroundWindow(parent);
                            let _ = ReleaseCapture();
                            let top_edge = ((5.0 * ctx.dpi_scale).round() as i32).max(4);
                            let ht = if !IsZoomed(parent).as_bool() && y < top_edge {
                                HTTOP
                            } else {
                                HTCAPTION
                            };
                            let _ = SendMessageW(parent, WM_NCLBUTTONDOWN, WPARAM(ht as usize), LPARAM(0));
                        }
                        return LRESULT(0);
                    }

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
                        let displays_snapshot = ctx
                            .hud
                            .lock()
                            .map(|s| s.displays.clone())
                            .unwrap_or_default();
                        let layout = HudLayout::compute_local_scaled_with_displays(
                            w,
                            h,
                            ctx.dpi_scale,
                            displays_snapshot.len(),
                        );
                        if let Some(btn) = layout.hit_test_button(x, y) {
                            match btn {
                                HudButton::DisplaySlot(slot_idx) => {
                                    let total = displays_snapshot.len();
                                    let open_dropdown = total == 1
                                        || total > HUD_MAX_INLINE_DISPLAYS
                                        || displays_snapshot
                                            .get(slot_idx)
                                            .is_some_and(|d| d.is_active);
                                    if open_dropdown {
                                        let btn_rect = layout.btn_displays[slot_idx.min(HUD_MAX_INLINE_DISPLAYS - 1)];
                                        let mut anchor = POINT {
                                            x: btn_rect.0,
                                            y: layout.pill_bottom + 4,
                                        };
                                        let _ = ClientToScreen(hwnd, &mut anchor);
                                        show_display_switcher_menu(
                                            parent, hwnd, ctx, anchor.x, anchor.y,
                                        );
                                    } else if let Some(target_disp) = displays_snapshot.get(slot_idx) {
                                        trigger_display_switch(parent, hwnd, ctx, target_disp);
                                    }
                                }
                                HudButton::DisplayAdd => {
                                    (ctx.callbacks.on_add_virtual_display)();
                                }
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
                                HudButton::Disconnect | HudButton::WinClose => {
                                    (ctx.callbacks.log_fn)(
                                        "通过顶部状态栏按钮触发本地安全断开（不关闭远端应用）",
                                    );
                                    let _ = PostMessageW(parent, WM_CLOSE, WPARAM(0), LPARAM(0));
                                }
                                HudButton::WinMinimize => {
                                    let _ = ShowWindow(parent, SW_MINIMIZE);
                                }
                                HudButton::WinMaximize => {
                                    if IsZoomed(parent).as_bool() {
                                        let _ = ShowWindow(parent, SW_RESTORE);
                                    } else {
                                        let _ = ShowWindow(parent, SW_MAXIMIZE);
                                    }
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
                hide_tooltip_window(ctx);
                let parent = ctx.parent_hwnd;
                if !parent.0.is_null() {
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
            if !ctx_ptr.is_null() {
                let parent = (*ctx_ptr).parent_hwnd;
                if !parent.0.is_null() {
                    let _ = SetFocus(parent);
                    return stream_wnd_proc(parent, msg, wparam, lparam);
                }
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
        WM_NCCALCSIZE => {
            if wparam.0 != 0 && !ctx.is_fullscreen {
                #[link(name = "user32")]
                extern "system" {
                    fn GetSystemMetricsForDpi(n_index: i32, dpi: u32) -> i32;
                }
                const SM_CXFRAME: i32 = 32;
                const SM_CYFRAME: i32 = 33;
                const SM_CXPADDEDBORDER: i32 = 92;

                ctx.dpi_scale = crate::hud::get_window_dpi_scale(hwnd);
                let dpi = (ctx.dpi_scale * 96.0).round() as u32;
                let pad = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                let frame_x = GetSystemMetricsForDpi(SM_CXFRAME, dpi) + pad;
                let frame_y = GetSystemMetricsForDpi(SM_CYFRAME, dpi) + pad;
                let titlebar_h = scaled_titlebar_height(ctx.dpi_scale);

                let rc = &mut *(lparam.0 as *mut RECT);
                rc.left += frame_x;
                rc.right -= frame_x;
                rc.bottom -= frame_y;
                if IsZoomed(hwnd).as_bool() {
                    rc.top += frame_y + titlebar_h;
                } else {
                    rc.top += titlebar_h;
                }
                return LRESULT(0);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_NCACTIVATE => {
            if !ctx.is_fullscreen && !IsIconic(hwnd).as_bool() {
                return DefWindowProcW(hwnd, msg, wparam, LPARAM(-1));
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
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
            // SIZE_MINIMIZED == 1 -> pass (0, 0) so renderer skips Present while minimized
            let is_minimized = wparam.0 == 1;
            let is_maximized = wparam.0 == 2 || IsZoomed(hwnd).as_bool();
            let new_w = if is_minimized { 0 } else { (lparam.0 & 0xFFFF) as u32 };
            let new_h = if is_minimized { 0 } else { ((lparam.0 >> 16) & 0xFFFF) as u32 };
            ctx.parent_minimized = is_minimized;
            ctx.dpi_scale = crate::hud::get_window_dpi_scale(hwnd);
            if !ctx.is_fullscreen {
                if let Ok(mut h) = ctx.hud.lock() {
                    h.is_maximized = is_maximized;
                }
            }
            (ctx.callbacks.on_resize)(new_w, new_h);
            hide_tooltip_window(ctx);
            sync_hud_window(hwnd, ctx, !is_minimized);
            sync_loading_overlay(hwnd, ctx);
            return LRESULT(0);
        }
        WM_MOVE => {
            hide_tooltip_window(ctx);
            sync_hud_window(hwnd, ctx, false);
            sync_loading_overlay(hwnd, ctx);
            return LRESULT(0);
        }
        WM_WINDOWPOSCHANGED => {
            sync_hud_window(hwnd, ctx, false);
            sync_loading_overlay(hwnd, ctx);
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_SHOWWINDOW => {
            if wparam.0 == 0 {
                hide_tooltip_window(ctx);
                if ctx.hud_visible && !ctx.hud_hwnd.0.is_null() {
                    let _ = ShowWindow(ctx.hud_hwnd, SW_HIDE);
                    ctx.hud_visible = false;
                }
                if ctx.loading_visible && !ctx.loading_hwnd.0.is_null() {
                    let _ = ShowWindow(ctx.loading_hwnd, SW_HIDE);
                    ctx.loading_visible = false;
                }
            } else if !ctx.parent_minimized {
                sync_hud_window(hwnd, ctx, false);
                sync_loading_overlay(hwnd, ctx);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_DPICHANGED_MSG => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            if new_dpi >= 48 {
                ctx.dpi_scale = (new_dpi as f32 / 96.0).clamp(1.0, 4.0);
            }
            if !ctx.is_fullscreen && lparam.0 != 0 {
                let suggested = *(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    (suggested.right - suggested.left).max(640),
                    (suggested.bottom - suggested.top).max(400),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            hide_tooltip_window(ctx);
            sync_hud_window(hwnd, ctx, true);
            sync_loading_overlay(hwnd, ctx);
            return LRESULT(0);
        }
        WM_APP_HUD_SYNC => {
            update_stream_window_title(hwnd, ctx);
            sync_hud_window(hwnd, ctx, false);
            return LRESULT(0);
        }
        WM_APP_THEME_SYNC => {
            let dark = wparam.0 != 0;
            apply_stream_window_chrome(hwnd, dark);
            sync_hud_window(hwnd, ctx, false);
            ctx.last_tooltip_key = None;
            sync_tooltip_window(hwnd, ctx);
            return LRESULT(0);
        }
        WM_APP_FIRST_FRAME | WM_APP_LOADING_STAGE => {
            sync_loading_overlay(hwnd, ctx);
            return LRESULT(0);
        }
        WM_APP_CURSOR_UPDATE => {
            let next = ctx
                .pending_cursor
                .lock()
                .ok()
                .and_then(|mut slot| slot.take());
            if let Some(snap) = next {
                ctx.cursor_cache.apply_snapshot(&snap);
                // Immediately refresh the visible hardware cursor if pointer is inside client rect
                if !is_cursor_over_hud(ctx) {
                    let mut pt = POINT::default();
                    let mut rc = RECT::default();
                    if GetCursorPos(&mut pt).is_ok()
                        && ScreenToClient(hwnd, &mut pt).as_bool()
                        && GetClientRect(hwnd, &mut rc).is_ok()
                        && pt.x >= rc.left
                        && pt.x < rc.right
                        && pt.y >= rc.top
                        && pt.y < rc.bottom
                    {
                        let _ = apply_active_remote_cursor(ctx);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            let hit_test = (lparam.0 & 0xFFFF) as u16;
            if hit_test == HTCLIENT_CODE && apply_active_remote_cursor(ctx) {
                return LRESULT(1);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_CLIPBOARDUPDATE_MSG => {
            let (lock, cv) = &*ctx.clipboard_wakeup;
            if let Ok(mut seq) = lock.lock() {
                *seq = seq.wrapping_add(1);
                cv.notify_all();
            }
            return LRESULT(0);
        }
        WM_CHAR_MSG => {
            let unit = (wparam.0 & 0xFFFF) as u16;
            if let Some(ch) = ctx.surrogate_assembler.push_unit(unit) {
                // Forward assembled supplementary/Unicode characters (e.g. Win+. Emoji panel)
                let mut buf = [0u8; 4];
                let s = ch.encode_utf8(&mut buf);
                ctx.input.send_utf8_text(s, forward);
            }
            return LRESULT(0);
        }
        WM_IME_COMPOSITION_MSG => {
            if ctx.local_ime_mode && ((lparam.0 as u32) & GCS_RESULTSTR) != 0 {
                let himc = ImmGetContext(hwnd.0);
                if himc != 0 {
                    let byte_len =
                        ImmGetCompositionStringW(himc, GCS_RESULTSTR, std::ptr::null_mut(), 0);
                    if byte_len > 0 && byte_len <= 4096 {
                        let mut buf = vec![0u16; (byte_len as usize) / 2];
                        let copied = ImmGetCompositionStringW(
                            himc,
                            GCS_RESULTSTR,
                            buf.as_mut_ptr() as *mut std::ffi::c_void,
                            byte_len as u32,
                        );
                        if copied > 0 {
                            let units = ((copied as usize) / 2).min(buf.len());
                            let text = String::from_utf16_lossy(&buf[..units]);
                            ctx.input.send_utf8_text(&text, forward);
                        }
                    }
                    let _ = ImmReleaseContext(hwnd.0, himc);
                }
                return LRESULT(0);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        WM_DROPFILES_MSG => {
            let hdrop = HDROP(wparam.0 as *mut std::ffi::c_void);
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
            let mut files = Vec::new();
            for i in 0..count.min(64) {
                let len = DragQueryFileW(hdrop, i, None);
                if len == 0 || len > 4096 {
                    continue;
                }
                let mut buf = vec![0u16; (len as usize) + 1];
                let copied = DragQueryFileW(hdrop, i, Some(&mut buf));
                if copied > 0 {
                    let s = String::from_utf16_lossy(&buf[..copied as usize]);
                    let p = PathBuf::from(s);
                    if p.is_file() {
                        files.push(p);
                    }
                }
            }
            DragFinish(hdrop);
            if !files.is_empty() {
                let now_ms = ctx.now_ms();
                if let Ok(mut s) = ctx.hud.lock() {
                    s.set_action_feedback("传文件中", false, now_ms);
                    s.peek_for_feedback(now_ms);
                }
                sync_hud_window(hwnd, ctx, false);
                (ctx.callbacks.on_upload_files)(files);
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == LOADING_TIMER_ID {
                sync_loading_overlay(hwnd, ctx);
                return LRESULT(0);
            }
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

                let (vis_changed, current_vis, display_count, next_sig, menu_open) =
                    if let Ok(mut h) = ctx.hud.lock() {
                        if let Some(rtt) = rtt_sample {
                            h.rtt_ms = Some(rtt);
                        }
                        let (vc, _) = h.tick(now_ms, over_hud);
                        let cur = h.visual_state();
                        let dc = h.displays.len();
                        let sig = HudPaintSignature::from_state(&h);
                        let mo = h.menu_open;
                        (vc, cur, dc, sig, mo)
                    } else {
                        (
                            false,
                            HudVisualState::CollapsedTab,
                            ctx.last_hud_display_count,
                            ctx.last_hud_paint_sig.clone(),
                            false,
                        )
                    };

                if vis_changed
                    || current_vis != ctx.last_hud_visual
                    || display_count != ctx.last_hud_display_count
                {
                    sync_hud_window(hwnd, ctx, false);
                } else if next_sig != ctx.last_hud_paint_sig
                    && ctx.hud_visible
                    && !ctx.hud_hwnd.0.is_null()
                {
                    ctx.last_hud_paint_sig = next_sig;
                    if let Ok(state) = ctx.hud.lock() {
                        crate::hud::paint_hud_window(ctx.hud_hwnd, &state, ctx.dpi_scale);
                    }
                }

                if !over_hud || menu_open || (ctx.is_fullscreen && current_vis != HudVisualState::Expanded) {
                    hide_tooltip_window(ctx);
                } else if ctx.tooltip_state.tick(now_ms, menu_open) {
                    sync_tooltip_window(hwnd, ctx);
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
            if ctx.is_fullscreen {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let client_w = rc.right - rc.left;

                // Check top-center hotzone for auto-hide reveal (skip hud mutex in the common collapsed case)
                let in_hotzone = HudLayout::is_in_top_hotzone(x, y, client_w, ctx.dpi_scale);
                if in_hotzone || ctx.last_hud_visual != HudVisualState::CollapsedTab {
                    let now_ms = ctx.now_ms();
                    let vis_changed = ctx
                        .hud
                        .lock()
                        .map(|mut h| h.on_parent_mouse_move(in_hotzone, now_ms))
                        .unwrap_or(false);
                    if vis_changed {
                        sync_hud_window(hwnd, ctx, false);
                    }
                }
            }

            // Use aspect-fit viewport mapping (identical to mouse clicks) so hover & clicks
            // align 1:1 even when letterbox/pillarbox bars are present.
            send_abs_mouse_pos_from_lparam(hwnd, ctx, lparam, forward);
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
            release_all_held_mouse_buttons(ctx, forward);
            return LRESULT(0);
        }
        WM_KILLFOCUS => {
            ctx.surrogate_assembler.clear();
            if ctx.buttons_held_mask != 0 {
                release_all_held_mouse_buttons(ctx, forward);
                let _ = ReleaseCapture();
            }
            let _ = ctx.input.release_all_pressed_keys(forward);
            return LRESULT(0);
        }
        WM_CLOSE => {
            if ctx.buttons_held_mask != 0 {
                release_all_held_mouse_buttons(ctx, forward);
                let _ = ReleaseCapture();
            }
            let _ = ctx.input.release_all_pressed_keys(forward);
            (ctx.callbacks.on_disconnect)();
            hide_tooltip_window(ctx);
            if !ctx.tooltip_hwnd.0.is_null() {
                let _ = DestroyWindow(ctx.tooltip_hwnd);
                ctx.tooltip_hwnd = HWND::default();
            }
            if !ctx.loading_hwnd.0.is_null() {
                let _ = DestroyWindow(ctx.loading_hwnd);
                ctx.loading_hwnd = HWND::default();
                ctx.loading_visible = false;
            }
            if !ctx.hud_hwnd.0.is_null() {
                SetWindowLongPtrW(ctx.hud_hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(ctx.hud_hwnd);
                ctx.hud_hwnd = HWND::default();
                ctx.hud_visible = false;
            }
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        WM_DESTROY => {
            let _ = RemoveClipboardFormatListener(hwnd.0);
            let _ = KillTimer(hwnd, HUD_TIMER_ID);
            if ctx.loading_timer_active {
                let _ = KillTimer(hwnd, LOADING_TIMER_ID);
                ctx.loading_timer_active = false;
            }
            let (lock, cv) = &*ctx.clipboard_wakeup;
            if let Ok(mut seq) = lock.lock() {
                *seq = seq.wrapping_add(1);
                cv.notify_all();
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_overlay_uses_owned_popup_and_stream_window_omits_ws_clipchildren() {
        const WS_CHILD_BIT: u32 = 0x4000_0000;
        const WS_POPUP_BIT: u32 = 0x8000_0000;
        const WS_CLIPCHILDREN_BIT: u32 = 0x0200_0000;
        const WS_EX_NOACTIVATE_BIT: u32 = 0x0800_0000;
        const WS_EX_TOOLWINDOW_BIT: u32 = 0x0000_0080;
        const SWP_FRAMECHANGED_BIT: u32 = 0x0020;
        const SWP_NOOWNERZORDER_BIT: u32 = 0x0200;

        // HUD must be an owned WS_POPUP (never WS_CHILD) so it never fights DXGI Flip-Discard
        assert_ne!(HUD_POPUP_STYLE_BITS & WS_POPUP_BIT, 0);
        assert_eq!(HUD_POPUP_STYLE_BITS & WS_CHILD_BIT, 0);
        assert_ne!(HUD_POPUP_EX_STYLE_BITS & WS_EX_NOACTIVATE_BIT, 0);
        assert_ne!(HUD_POPUP_EX_STYLE_BITS & WS_EX_TOOLWINDOW_BIT, 0);

        // Parent streaming window must not set WS_CLIPCHILDREN (no child windows exist)
        assert_eq!(STREAM_WINDOWED_STYLE_BITS & WS_CLIPCHILDREN_BIT, 0);
        assert_eq!(STREAM_FULLSCREEN_STYLE_BITS & WS_CLIPCHILDREN_BIT, 0);

        // Fullscreen/windowed SetWindowPos on owner window MUST NOT set SWP_NOOWNERZORDER
        // (which leaves the owned WS_POPUP HUD buried behind the fullscreen streaming window).
        assert_ne!(STREAM_FULLSCREEN_SWP_FLAGS_BITS & SWP_FRAMECHANGED_BIT, 0);
        assert_eq!(STREAM_FULLSCREEN_SWP_FLAGS_BITS & SWP_NOOWNERZORDER_BIT, 0);

        #[cfg(windows)]
        {
            assert_eq!(HUD_POPUP_STYLE_BITS, WS_POPUP.0);
            assert_eq!(
                HUD_POPUP_EX_STYLE_BITS,
                (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW).0
            );
            assert_eq!(
                STREAM_WINDOWED_STYLE_BITS,
                (WS_OVERLAPPEDWINDOW | WS_VISIBLE).0
            );
            assert_eq!(STREAM_FULLSCREEN_STYLE_BITS, (WS_POPUP | WS_VISIBLE).0);
            assert_eq!(STREAM_FULLSCREEN_SWP_FLAGS_BITS, SWP_FRAMECHANGED.0);
        }
    }

    #[cfg(windows)]
    static WIN32_WINDOW_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[cfg(windows)]
    #[test]
    fn owned_hud_popup_stays_above_stream_window_across_borderless_windowed_and_zorder_changes() {
        let _serial = WIN32_WINDOW_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use std::time::Duration;
        use windows::Win32::Foundation::BOOL;
        use windows::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible,
        };

        fn class_of(h: HWND) -> String {
            let mut buf = [0u16; 256];
            let n = unsafe { GetClassNameW(h, &mut buf) };
            String::from_utf16_lossy(&buf[..n.max(0) as usize])
        }

        fn find_zorder_and_hud(stream_hwnd: HWND) -> (Option<usize>, Option<usize>, HWND) {
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(stream_hwnd, Some(&mut pid)) };

            #[derive(Default)]
            struct Collect {
                pid: u32,
                idx: usize,
                stream_z: Option<usize>,
                hud_z: Option<usize>,
                hud_hwnd: isize,
            }

            unsafe extern "system" fn enum_cb(h: HWND, lp: LPARAM) -> BOOL {
                let st = &mut *(lp.0 as *mut Collect);
                let mut p = 0u32;
                GetWindowThreadProcessId(h, Some(&mut p));
                if p == st.pid {
                    let cls = class_of(h);
                    if cls == "PrismDeskNativeStreamWindow" {
                        st.stream_z = Some(st.idx);
                    } else if cls == "PrismDeskNativeHudPill" {
                        st.hud_z = Some(st.idx);
                        st.hud_hwnd = h.0 as isize;
                    }
                }
                st.idx += 1;
                BOOL(1)
            }

            let mut col = Collect {
                pid,
                ..Default::default()
            };
            unsafe {
                let _ = EnumWindows(Some(enum_cb), LPARAM(&mut col as *mut Collect as isize));
            }
            (col.stream_z, col.hud_z, HWND(col.hud_hwnd as *mut _))
        }

        for (label, mode) in [
            ("borderless", StreamWindowMode::Borderless),
            ("windowed", StreamWindowMode::Windowed),
        ] {
            let cbs = StreamWindowCallbacks {
                on_resize: Arc::new(|_, _| {}),
                on_disconnect: Arc::new(|| {}),
                on_toggle_privacy: Arc::new(|_| {}),
                on_remote_lock: Arc::new(|| {}),
                on_remote_shutdown: Arc::new(|| {}),
                on_remote_sas: Arc::new(|| {}),
                on_select_display: Arc::new(|_| {}),
                on_refresh_displays: Arc::new(|| {}),
                on_add_virtual_display: Arc::new(|| {}),
                on_remove_virtual_display: Arc::new(|_| {}),
                on_upload_files: Arc::new(|_| {}),
                on_download_copied_files: Arc::new(|| {}),
                log_fn: Arc::new(|_| {}),
            };
            let cfg = StreamWindowConfig {
                title: format!("HUD Z-Order Test {label}"),
                host_name: "TestHost".to_string(),
                codec_label: "HEVC".to_string(),
                width: 1920,
                height: 1080,
                fps: 60,
                window_mode: mode,
                capture_sys_keys: false,
                show_perf_hud: false,
                absolute_mouse: true,
                dark_mode: false,
                target_monitor_hwnd: None,
            };
            let handle = spawn_stream_window(cfg, Arc::new(AtomicBool::new(false)), cbs)
                .expect("spawn_stream_window");
            thread::sleep(Duration::from_millis(120));
            let stream_hwnd = HWND(handle.hwnd_raw() as *mut _);

            let (stream_z, hud_z, hud_hwnd) = find_zorder_and_hud(stream_hwnd);
            assert!(!hud_hwnd.0.is_null(), "[{label}] HUD popup must exist");
            assert!(
                unsafe { IsWindowVisible(hud_hwnd).as_bool() },
                "[{label}] HUD popup must be visible"
            );
            assert_eq!(
                unsafe { GetWindowLongPtrW(hud_hwnd, GWL_EXSTYLE) as u32 } & WS_EX_TOPMOST.0,
                0,
                "[{label}] HUD popup must not become globally topmost"
            );
            assert!(
                hud_z.unwrap() < stream_z.unwrap(),
                "[{label}] HUD z ({hud_z:?}) must stay strictly above stream z ({stream_z:?})"
            );
            assert!(
                unsafe { is_hud_above_parent(stream_hwnd, hud_hwnd) },
                "[{label}] is_hud_above_parent must be true"
            );

            // Simulate an external Z-order disruption pushing owner above owned popup;
            // WM_WINDOWPOSCHANGED -> sync_hud_window must self-heal HUD back above stream.
            unsafe {
                let _ = SetWindowPos(
                    stream_hwnd,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
                );
            }
            thread::sleep(Duration::from_millis(80));
            let (stream_z2, hud_z2, _) = find_zorder_and_hud(stream_hwnd);
            assert!(
                hud_z2.unwrap() < stream_z2.unwrap(),
                "[{label}:heal] HUD z ({hud_z2:?}) must self-heal above stream z ({stream_z2:?})"
            );

            handle.request_close();
            handle.join();
        }
    }

    #[cfg(windows)]
    #[test]
    fn connecting_overlay_shows_between_hud_and_stream_then_fades_out_on_first_frame() {
        let _serial = WIN32_WINDOW_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use std::time::Duration;
        use windows::Win32::Foundation::BOOL;
        use windows::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
        };

        fn class_of(h: HWND) -> String {
            let mut buf = [0u16; 256];
            let n = unsafe { GetClassNameW(h, &mut buf) };
            String::from_utf16_lossy(&buf[..n.max(0) as usize])
        }

        #[derive(Default)]
        struct Collect {
            pid: u32,
            idx: usize,
            stream_z: Option<usize>,
            hud_z: Option<usize>,
            loading_z: Option<usize>,
            loading_hwnd: isize,
        }

        unsafe extern "system" fn enum_cb(h: HWND, lp: LPARAM) -> BOOL {
            let st = &mut *(lp.0 as *mut Collect);
            let mut p = 0u32;
            GetWindowThreadProcessId(h, Some(&mut p));
            if p == st.pid {
                let cls = class_of(h);
                if cls == "PrismDeskNativeStreamWindow" {
                    st.stream_z = Some(st.idx);
                } else if cls == "PrismDeskNativeHudPill" {
                    st.hud_z = Some(st.idx);
                } else if cls == "PrismDeskNativeLoadingOverlay" {
                    st.loading_z = Some(st.idx);
                    st.loading_hwnd = h.0 as isize;
                }
            }
            st.idx += 1;
            BOOL(1)
        }

        let cbs = StreamWindowCallbacks {
            on_resize: Arc::new(|_, _| {}),
            on_disconnect: Arc::new(|| {}),
            on_toggle_privacy: Arc::new(|_| {}),
            on_remote_lock: Arc::new(|| {}),
            on_remote_shutdown: Arc::new(|| {}),
            on_remote_sas: Arc::new(|| {}),
            on_select_display: Arc::new(|_| {}),
            on_refresh_displays: Arc::new(|| {}),
            on_add_virtual_display: Arc::new(|| {}),
            on_remove_virtual_display: Arc::new(|_| {}),
            on_upload_files: Arc::new(|_| {}),
            on_download_copied_files: Arc::new(|| {}),
            log_fn: Arc::new(|_| {}),
        };
        let cfg = StreamWindowConfig {
            title: "Connecting Overlay Test".to_string(),
            host_name: "TestHost".to_string(),
            codec_label: "HEVC".to_string(),
            width: 1920,
            height: 1080,
            fps: 60,
            window_mode: StreamWindowMode::Windowed,
            capture_sys_keys: false,
            show_perf_hud: false,
            absolute_mouse: true,
            dark_mode: false,
            target_monitor_hwnd: None,
        };
        let handle = spawn_stream_window(cfg, Arc::new(AtomicBool::new(false)), cbs)
            .expect("spawn_stream_window");
        handle.update_connection_stage(0.64, "正在初始化硬件视频解码器…");
        thread::sleep(Duration::from_millis(120));

        let stream_hwnd = HWND(handle.hwnd_raw() as *mut _);
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(stream_hwnd, Some(&mut pid)) };
        let mut col = Collect {
            pid,
            ..Default::default()
        };
        unsafe {
            let _ = EnumWindows(Some(enum_cb), LPARAM(&mut col as *mut Collect as isize));
        }

        let loading_hwnd = HWND(col.loading_hwnd as *mut _);
        assert!(!loading_hwnd.0.is_null(), "connecting overlay must exist before first frame");
        assert!(
            unsafe { IsWindowVisible(loading_hwnd).as_bool() },
            "connecting overlay must be visible while connecting"
        );
        assert!(
            col.hud_z.unwrap() < col.loading_z.unwrap()
                && col.loading_z.unwrap() < col.stream_z.unwrap(),
            "expected hud ({:?}) < loading ({:?}) < stream ({:?})",
            col.hud_z,
            col.loading_z,
            col.stream_z
        );

        // Simulate first decoded video frame -> overlay must fade out and destroy itself cleanly
        handle.mark_frame_presented();
        thread::sleep(Duration::from_millis(420));
        assert!(
            !unsafe { IsWindow(loading_hwnd).as_bool() },
            "connecting overlay must destroy itself after fade-out completes"
        );

        handle.request_close();
        handle.join();
    }
}
