//! Native in-window top-center compact HUD for the PrismDesk Win32 streaming window.
//!
//! Ultra-compact pill design:
//! - **Auto-Hide (Default)**: Briefly reveals the compact floating pill on connect (~2.5s),
//!   then collapses into a tiny top-center pull-tab (`56×7` logical px flush at `y = 0`)
//!   that never obscures remote app titlebars or browser tabs. Hovering the top-center
//!   hotzone or pull-tab expands the pill; moving away collapses it back after ~1.2s.
//! - **Pinned**: Keeps the compact floating pill visible until unpinned via the context menu.
//! - **Minimalist Metric & Core Actions**: Displays only a live latency dot + latency (`6ms`)
//!   and four ultra-compact controls: `全屏/窗口`, `防窥中/未防窥`, `···` (menu), and `断开`.
//! - **Context Menu**: Clicking `···` or right-clicking anywhere on the HUD opens a native
//!   menu for Remote Lock, Remote Shutdown (with native confirmation dialog), Pin toggle,
//!   System Key capture toggle, and Disconnect.

#[cfg(windows)]
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GetDC,
    GetDeviceCaps, ReleaseDC, SelectObject, SetBkMode, SetTextColor, ValidateRect, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, DT_CALCRECT,
    DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER, FW_MEDIUM, FW_SEMIBOLD, HDC, HFONT, LOGPIXELSX,
    TRANSPARENT,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongPtrW, GetWindowRect, SetWindowLongPtrW, UpdateLayeredWindow, GWL_EXSTYLE,
    ULW_ALPHA, WS_EX_LAYERED,
};

/// Duration the HUD stays expanded right after connecting before collapsing to pull-tab.
pub const HUD_INITIAL_PEEK_MS: u64 = 2_500;
/// Delay after mouse leaves the expanded HUD before auto-collapsing to pull-tab.
pub const HUD_LEAVE_COLLAPSE_MS: u64 = 1_200;
/// Brief feedback duration shown on the HUD after sending a remote action (privacy/lock/shutdown).
pub const HUD_FEEDBACK_MS: u64 = 2_500;

/// User-selected visibility policy for the top-center HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudVisibilityMode {
    /// Default: brief initial peek, then collapses to a tiny top-center pull-tab.
    AutoHide,
    /// Stays expanded until unpinned.
    Pinned,
}

/// Effective rendered state of the HUD child window at a given instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudVisualState {
    /// Ultra-compact floating toolbar pill.
    Expanded,
    /// Tiny top-center pull-tab flush with the top edge (`y = 0`).
    CollapsedTab,
}

/// Real-time latency health tier for the status indicator dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LatencyLevel {
    Unknown,
    Good,     // < 25ms
    Moderate, // 25..60ms
    Poor,     // >= 60ms
}

/// Snapshot of a remote display shown in the top HUD switcher bar & popup menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HudDisplayItem {
    pub index: usize,
    pub output_name: String,
    pub monitor_name: String,
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    pub is_virtual: bool,
    pub is_primary: bool,
    pub is_active: bool,
    pub is_removable_virtual: bool,
}

impl HudDisplayItem {
    /// Short label rendered directly inside the top HUD switcher pill (e.g. `"物理1"`, `"虚拟2"`, `"虚拟屏"`).
    pub fn compact_tab_label(&self, total: usize) -> String {
        if total <= 1 {
            if self.is_virtual {
                "虚拟屏".to_string()
            } else {
                "物理屏".to_string()
            }
        } else if self.is_virtual {
            format!("虚拟{}", self.index)
        } else {
            format!("物理{}", self.index)
        }
    }

    /// Rich label rendered inside the display dropdown / context menu.
    pub fn detailed_menu_label(&self) -> String {
        let kind = if self.is_virtual { "虚拟屏" } else { "物理屏" };
        let pos = if self.is_primary {
            "主屏"
        } else if self.left < 0 {
            "左侧"
        } else if self.left > 0 {
            "右侧"
        } else {
            "扩展"
        };
        let model = self.monitor_name.trim();
        if model.is_empty() {
            format!("屏{} · {} ({}×{} · {})", self.index, kind, self.width, self.height, pos)
        } else {
            format!(
                "屏{} · {} · {} ({}×{} · {})",
                self.index, kind, model, self.width, self.height, pos
            )
        }
    }

    /// Concise badge appended to the Win32 streaming window title bar.
    pub fn window_title_badge(&self) -> String {
        let kind = if self.is_virtual { "虚拟屏" } else { "物理屏" };
        let model = self.monitor_name.trim();
        if model.is_empty() {
            format!("屏{} {} {}×{}", self.index, kind, self.width, self.height)
        } else {
            format!("{} · {} {}×{}", kind, model, self.width, self.height)
        }
    }
}

/// Snapshot of every HUD property that actually changes pixels rendered by `paint_hud_window`.
/// Used to suppress redundant GDI `InvalidateRect` repaints on the 100ms/500ms timer ticks
/// (especially when collapsed to the slim pull-tab where only `LatencyLevel` / active display kind affects drawing).
/// Logical height of the custom integrated titlebar in windowed / maximized mode.
pub const TITLEBAR_HEIGHT: i32 = 38;

/// Returns the DPI-scaled pixel height of the custom integrated titlebar.
pub fn scaled_titlebar_height(dpi_scale: f32) -> i32 {
    scale_px(TITLEBAR_HEIGHT, dpi_scale.clamp(1.0, 2.5))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HudPaintSignature {
    pub visual: HudVisualState,
    pub is_fullscreen: bool,
    pub dark_mode: bool,
    pub latency_level: LatencyLevel,
    pub active_display_virtual: Option<bool>,
    pub expanded_detail: Option<HudExpandedPaintSignature>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HudExpandedPaintSignature {
    pub host_name: String,
    pub metric_label: String,
    pub action_feedback_error: Option<bool>,
    pub displays_sig: Vec<(usize, bool, bool)>,
    pub can_add_virtual: bool,
    pub privacy_label: String,
    pub privacy_active: bool,
    pub privacy_supported: bool,
    pub is_fullscreen: bool,
    pub is_maximized: bool,
    pub is_pinned: bool,
    pub menu_open: bool,
    pub show_perf_hud: bool,
    pub hovered_button: Option<HudButton>,
}

impl HudPaintSignature {
    pub fn from_state(state: &HudState) -> Self {
        let visual = if !state.is_fullscreen {
            HudVisualState::Expanded
        } else {
            state.visual_state()
        };
        let latency_level = state.latency_level();
        let active_display_virtual = state.active_display().map(|d| d.is_virtual);
        let expanded_detail = match visual {
            HudVisualState::CollapsedTab => None,
            HudVisualState::Expanded => Some(HudExpandedPaintSignature {
                host_name: state.host_name.clone(),
                metric_label: state.metric_slot_label(),
                action_feedback_error: state.action_feedback.as_ref().map(|(_, is_err, _)| *is_err),
                displays_sig: state
                    .displays
                    .iter()
                    .map(|d| (d.index, d.is_virtual, d.is_active))
                    .collect(),
                can_add_virtual: state.can_add_virtual,
                privacy_label: state.privacy_button_label().to_string(),
                privacy_active: state.privacy_active,
                privacy_supported: state.privacy_supported,
                is_fullscreen: state.is_fullscreen,
                is_maximized: state.is_maximized,
                is_pinned: state.mode == HudVisibilityMode::Pinned,
                menu_open: state.menu_open,
                show_perf_hud: state.show_perf_hud,
                hovered_button: state.hovered_button,
            }),
        };
        Self {
            visual,
            is_fullscreen: state.is_fullscreen,
            dark_mode: state.dark_mode,
            latency_level,
            active_display_virtual,
            expanded_detail,
        }
    }
}

/// Computes the screen-space `(x, y, width, height)` for the owned `WS_POPUP` HUD window
/// anchored to the top-center of the parent streaming window's client area.
pub fn compute_hud_screen_rect(
    client_origin_x: i32,
    client_origin_y: i32,
    client_width: i32,
    visual: HudVisualState,
    dpi_scale: f32,
    show_perf_hud: bool,
) -> (i32, i32, i32, i32) {
    compute_hud_screen_rect_with_displays(
        client_origin_x,
        client_origin_y,
        client_width,
        visual,
        dpi_scale,
        show_perf_hud,
        0,
    )
}

/// Computes the screen-space `(x, y, width, height)` for the owned `WS_POPUP` HUD window,
/// accounting for inline multi-display switcher tabs (`display_count`).
pub fn compute_hud_screen_rect_with_displays(
    client_origin_x: i32,
    client_origin_y: i32,
    client_width: i32,
    visual: HudVisualState,
    dpi_scale: f32,
    show_perf_hud: bool,
    display_count: usize,
) -> (i32, i32, i32, i32) {
    let cw = client_width.max(1);
    match visual {
        HudVisualState::CollapsedTab => {
            let (l, t, r, b) = HudLayout::compute_tab_rect(cw, dpi_scale);
            let w = (r - l).max(16);
            let h = (b - t).max(4);
            (client_origin_x + l, client_origin_y + t, w, h)
        }
        HudVisualState::Expanded => {
            let layout = HudLayout::compute_scaled_with_perf_and_displays(
                cw,
                dpi_scale,
                show_perf_hud,
                display_count,
            );
            let w = (layout.pill_right - layout.pill_left).max(120);
            let h = (layout.pill_bottom - layout.pill_top).max(24);
            (
                client_origin_x + layout.pill_left,
                client_origin_y + layout.pill_top,
                w,
                h,
            )
        }
    }
}

#[derive(Debug, Clone)]
pub struct HudState {
    pub mode: HudVisibilityMode,
    pub expanded: bool,
    pub hovered: bool,
    pub menu_open: bool,
    pub show_perf_hud: bool,
    pub hovered_button: Option<HudButton>,
    pub host_name: String,
    pub codec_label: String,
    pub width: u32,
    pub height: u32,
    pub target_fps: u32,
    pub live_fps: f64,
    pub rtt_ms: Option<u32>,
    pub host_processing_ms: f32,
    pub queue_ms: f32,
    pub decode_ms: f32,
    pub render_ms: f32,
    pub pending_frames: u32,
    pub received_bitrate_kbps: u32,
    pub frames_dropped: u64,
    pub is_fullscreen: bool,
    pub is_maximized: bool,
    pub dark_mode: bool,
    pub capture_sys_keys: bool,
    pub status_text: String,
    pub privacy_active: bool,
    pub privacy_supported: bool,
    pub privacy_feedback: Option<(String, u64)>,
    /// Transient feedback badge `(label, is_error, expires_at_ms)` rendered in the left metric slot
    /// for menu-triggered actions such as Remote Lock / Remote Shutdown.
    pub action_feedback: Option<(String, bool, u64)>,
    /// Live snapshot of remote displays for the inline UU-style display switcher strip.
    pub displays: Vec<HudDisplayItem>,
    /// True when the remote host supports adding another virtual extended display (SudoVDA ready).
    pub can_add_virtual: bool,
    collapse_deadline_ms: Option<u64>,
}

impl HudState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        host_name: String,
        codec_label: String,
        width: u32,
        height: u32,
        target_fps: u32,
        is_fullscreen: bool,
        capture_sys_keys: bool,
    ) -> Self {
        Self {
            mode: HudVisibilityMode::AutoHide,
            expanded: true,
            hovered: false,
            menu_open: false,
            show_perf_hud: false,
            hovered_button: None,
            host_name,
            codec_label,
            width,
            height,
            target_fps,
            live_fps: 0.0,
            rtt_ms: None,
            host_processing_ms: 0.0,
            queue_ms: 0.0,
            decode_ms: 0.0,
            render_ms: 0.0,
            pending_frames: 0,
            received_bitrate_kbps: 0,
            frames_dropped: 0,
            is_fullscreen,
            is_maximized: false,
            dark_mode: false,
            capture_sys_keys,
            status_text: "连接中...".to_string(),
            privacy_active: false,
            privacy_supported: true,
            privacy_feedback: None,
            action_feedback: None,
            displays: Vec::new(),
            can_add_virtual: false,
            collapse_deadline_ms: Some(HUD_INITIAL_PEEK_MS),
        }
    }

    /// Returns the currently active remote display item, if known.
    pub fn active_display(&self) -> Option<&HudDisplayItem> {
        self.displays
            .iter()
            .find(|d| d.is_active)
            .or_else(|| self.displays.first())
    }

    /// Replaces the inline HUD display list and marks the active display.
    pub fn set_displays(&mut self, displays: Vec<HudDisplayItem>) {
        self.displays = displays;
    }

    /// Returns the effective visual state of the HUD child window right now.
    pub fn visual_state(&self) -> HudVisualState {
        if self.show_perf_hud {
            return HudVisualState::Expanded;
        }
        match self.mode {
            HudVisibilityMode::Pinned => HudVisualState::Expanded,
            HudVisibilityMode::AutoHide => {
                if self.expanded {
                    HudVisualState::Expanded
                } else {
                    HudVisualState::CollapsedTab
                }
            }
        }
    }

    /// Toggles the compact live performance telemetry HUD strip.
    pub fn toggle_perf_hud(&mut self, now_ms: u64) -> bool {
        self.show_perf_hud = !self.show_perf_hud;
        if self.show_perf_hud {
            self.expanded = true;
            self.collapse_deadline_ms = None;
        } else if self.mode == HudVisibilityMode::AutoHide && !self.hovered && !self.menu_open {
            self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_LEAVE_COLLAPSE_MS));
        }
        self.show_perf_hud
    }

    /// Compact telemetry readout when `show_perf_hud` is enabled, e.g.:
    /// `6ms · 120fps · Dec 1.2ms · 38.4M · Q:0`
    pub fn format_perf_metric(&self) -> String {
        let rtt = match self.rtt_ms {
            Some(ms) => format!("{ms}ms"),
            None => "--ms".to_string(),
        };
        let fps = self.live_fps.round() as u32;
        let mbps = (self.received_bitrate_kbps as f32) / 1000.0;
        let dec = self.decode_ms + self.render_ms;
        if self.host_processing_ms >= 0.1 {
            format!(
                "{rtt} {fps}fps H:{:.1} D:{dec:.1} {mbps:.1}M Q:{}",
                self.host_processing_ms, self.pending_frames
            )
        } else {
            format!("{rtt} {fps}fps D:{dec:.1}ms {mbps:.1}M Q:{}", self.pending_frames)
        }
    }

    /// Returns the latency health tier for coloring the indicator dot.
    pub fn latency_level(&self) -> LatencyLevel {
        match self.rtt_ms {
            None => LatencyLevel::Unknown,
            Some(ms) if ms < 25 => LatencyLevel::Good,
            Some(ms) if ms < 60 => LatencyLevel::Moderate,
            Some(_) => LatencyLevel::Poor,
        }
    }

    /// Minimalist live latency text (`6ms` or `--ms`).
    pub fn format_compact_metric(&self) -> String {
        match self.rtt_ms {
            Some(ms) => format!("{ms}ms"),
            None => "--ms".to_string(),
        }
    }

    /// Active text for the left metric slot: shows transient action feedback when present,
    /// otherwise the expanded perf telemetry readout (if enabled) or compact latency readout.
    pub fn metric_slot_label(&self) -> String {
        if let Some((ref label, _, _)) = self.action_feedback {
            label.clone()
        } else if self.show_perf_hud {
            self.format_perf_metric()
        } else {
            self.format_compact_metric()
        }
    }

    /// Sets a brief status label in the left metric slot (e.g., `"已锁屏"`, `"关机中"`, `"失败"`).
    pub fn set_action_feedback(&mut self, label: impl Into<String>, is_error: bool, now_ms: u64) {
        self.action_feedback = Some((
            label.into(),
            is_error,
            now_ms.saturating_add(HUD_FEEDBACK_MS),
        ));
    }

    /// Returns the active label to display on the Remote Privacy button.
    pub fn privacy_button_label(&self) -> &str {
        if let Some((ref label, _)) = self.privacy_feedback {
            label.as_str()
        } else if self.privacy_active {
            "防窥中"
        } else {
            "未防窥"
        }
    }

    /// Sets a brief status label on the Privacy button (e.g., `"防窥开"`, `"防窥关"`, `"不支持"`, `"失败"`).
    pub fn set_privacy_feedback(&mut self, label: impl Into<String>, now_ms: u64) {
        self.privacy_feedback = Some((label.into(), now_ms.saturating_add(HUD_FEEDBACK_MS)));
    }

    /// Applies a host-confirmed privacy active state and optionally displays brief badge feedback.
    pub fn apply_privacy_state(&mut self, active: bool, show_feedback: bool, now_ms: u64) {
        self.privacy_supported = true;
        self.privacy_active = active;
        if show_feedback {
            self.set_privacy_feedback(if active { "防窥开" } else { "防窥关" }, now_ms);
        }
    }

    /// Marks the remote host as not supporting `/privacy` (HTTP 404) and optionally shows `"不支持"`.
    pub fn mark_privacy_unsupported(&mut self, show_feedback: bool, now_ms: u64) {
        self.privacy_supported = false;
        self.privacy_active = false;
        if show_feedback {
            self.set_privacy_feedback("不支持", now_ms);
        }
    }

    /// Briefly expands the HUD in `AutoHide` mode to display hotkey/action feedback.
    pub fn peek_for_feedback(&mut self, now_ms: u64) {
        if self.mode == HudVisibilityMode::AutoHide {
            self.expanded = true;
            if !self.hovered && !self.menu_open {
                self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_FEEDBACK_MS));
            }
        }
    }

    /// Resets the initial peek timer (e.g., when the stream connects / first frame appears).
    pub fn reset_initial_peek(&mut self, now_ms: u64) {
        if self.mode == HudVisibilityMode::AutoHide
            && self.expanded
            && !self.hovered
            && !self.menu_open
        {
            self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_INITIAL_PEEK_MS));
        }
    }

    /// Toggles between `AutoHide` and `Pinned` modes.
    pub fn toggle_pin(&mut self, now_ms: u64) -> HudVisibilityMode {
        match self.mode {
            HudVisibilityMode::Pinned => {
                self.mode = HudVisibilityMode::AutoHide;
                self.expanded = true;
                self.collapse_deadline_ms = if self.hovered || self.menu_open {
                    None
                } else {
                    Some(now_ms.saturating_add(HUD_LEAVE_COLLAPSE_MS))
                };
            }
            HudVisibilityMode::AutoHide => {
                self.mode = HudVisibilityMode::Pinned;
                self.expanded = true;
                self.collapse_deadline_ms = None;
            }
        }
        self.mode
    }

    /// Marks whether the native context menu is currently open.
    /// While open, auto-collapse is paused; once closed, auto-collapse resumes cleanly.
    pub fn set_menu_open(&mut self, open: bool, now_ms: u64) {
        self.menu_open = open;
        if open {
            self.expanded = true;
            self.collapse_deadline_ms = None;
        } else if self.mode == HudVisibilityMode::AutoHide && self.expanded && !self.hovered {
            self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_LEAVE_COLLAPSE_MS));
        }
    }

    /// Handles pointer entering or moving inside the HUD child window.
    /// Returns `(visual_state_changed, hover_changed)`.
    pub fn on_hud_mouse_move(
        &mut self,
        hovered_button: Option<HudButton>,
        _now_ms: u64,
    ) -> (bool, bool) {
        let prev_vis = self.visual_state();
        let prev_btn = self.hovered_button;
        self.hovered = true;
        self.hovered_button = hovered_button;
        if self.mode == HudVisibilityMode::AutoHide {
            self.expanded = true;
            self.collapse_deadline_ms = None;
        }
        let vis_changed = self.visual_state() != prev_vis;
        let hover_changed = self.hovered_button != prev_btn;
        (vis_changed, hover_changed)
    }

    /// Handles pointer leaving the HUD child window (`WM_MOUSELEAVE`).
    /// Returns `(visual_state_changed, hover_changed)`.
    pub fn on_hud_mouse_leave(&mut self, now_ms: u64) -> (bool, bool) {
        let prev_btn = self.hovered_button;
        self.hovered = false;
        self.hovered_button = None;
        if self.mode == HudVisibilityMode::AutoHide && self.expanded && !self.menu_open {
            self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_LEAVE_COLLAPSE_MS));
        }
        (false, prev_btn.is_some())
    }

    /// Handles mouse movement in the parent streaming window to trigger auto-hide reveal.
    /// Returns `true` if `visual_state()` changed.
    pub fn on_parent_mouse_move(&mut self, in_top_hotzone: bool, now_ms: u64) -> bool {
        let prev_vis = self.visual_state();
        if self.mode == HudVisibilityMode::AutoHide {
            if in_top_hotzone {
                self.expanded = true;
                if !self.hovered && !self.menu_open {
                    self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_LEAVE_COLLAPSE_MS));
                }
            } else if self.expanded
                && !self.hovered
                && !self.menu_open
                && self.collapse_deadline_ms.is_none()
            {
                self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_LEAVE_COLLAPSE_MS));
            }
        }
        self.visual_state() != prev_vis
    }

    /// Periodic 100ms timer tick advancing auto-collapse and feedback expiry.
    /// Returns `(visual_state_changed, needs_repaint)`.
    pub fn tick(&mut self, now_ms: u64, cursor_over_hud: bool) -> (bool, bool) {
        let prev_vis = self.visual_state();
        let mut needs_repaint = false;

        // Reconcile hovered state against real cursor position (guards against missed WM_MOUSELEAVE)
        if self.hovered && !cursor_over_hud && !self.menu_open {
            self.hovered = false;
            if self.hovered_button.take().is_some() {
                needs_repaint = true;
            }
            if self.mode == HudVisibilityMode::AutoHide
                && self.expanded
                && self.collapse_deadline_ms.is_none()
            {
                self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_LEAVE_COLLAPSE_MS));
            }
        } else if cursor_over_hud && self.mode == HudVisibilityMode::AutoHide {
            self.hovered = true;
            self.expanded = true;
            self.collapse_deadline_ms = None;
        }

        // Expire transient privacy feedback badge
        if let Some((_, expires_at)) = &self.privacy_feedback {
            if now_ms > *expires_at {
                self.privacy_feedback = None;
                needs_repaint = true;
            }
        }

        // Expire transient action feedback badge (lock / shutdown)
        if let Some((_, _, expires_at)) = &self.action_feedback {
            if now_ms > *expires_at {
                self.action_feedback = None;
                needs_repaint = true;
            }
        }

        // Auto-collapse expanded pill -> slim top pull-tab
        if self.mode == HudVisibilityMode::AutoHide
            && self.expanded
            && !self.hovered
            && !self.menu_open
        {
            if let Some(deadline) = self.collapse_deadline_ms {
                if now_ms >= deadline {
                    self.expanded = false;
                    self.collapse_deadline_ms = None;
                    self.hovered_button = None;
                }
            }
        }

        let vis_changed = self.visual_state() != prev_vis;
        (vis_changed, needs_repaint || vis_changed)
    }

    /// Returns a clear, human-friendly Chinese hover explanation (including keyboard shortcut and
    /// live toggle state) for any interactive button on the windowed titlebar or fullscreen HUD pill.
    pub fn tooltip_for_button(&self, btn: HudButton) -> String {
        match btn {
            HudButton::Privacy => {
                if !self.privacy_supported {
                    "隐私防窥 · 当前远端主机不支持".to_string()
                } else if self.privacy_active {
                    "关闭隐私防窥（远端已黑屏） · Ctrl+Alt+Shift+P".to_string()
                } else {
                    "开启隐私防窥（远端黑屏静音防偷看） · Ctrl+Alt+Shift+P".to_string()
                }
            }
            HudButton::Fullscreen => {
                if self.is_fullscreen {
                    "退出全屏 · Ctrl+Alt+Shift+X".to_string()
                } else {
                    "进入全屏 · Ctrl+Alt+Shift+X".to_string()
                }
            }
            HudButton::More => "更多操作（锁屏、关机、文件传输、性能面板等）".to_string(),
            HudButton::Disconnect => {
                "断开本次连接（仅退出串流，不关闭远端电脑） · Ctrl+Alt+Shift+Q".to_string()
            }
            HudButton::WinMinimize => "最小化窗口".to_string(),
            HudButton::WinMaximize => {
                if self.is_maximized {
                    "还原窗口大小".to_string()
                } else {
                    "最大化窗口".to_string()
                }
            }
            HudButton::WinClose => "关闭窗口并断开连接（不关闭远端电脑）".to_string(),
            HudButton::DisplayAdd => "新增虚拟扩展屏".to_string(),
            HudButton::DisplaySlot(slot_idx) => {
                let total = self.displays.len();
                if total > HUD_MAX_INLINE_DISPLAYS {
                    format!("切换显示器（共 {total} 块屏） · Ctrl+Alt+Shift+N")
                } else if let Some(d) = self.displays.get(slot_idx) {
                    let kind = if d.is_virtual { "虚拟屏" } else { "物理屏" };
                    if total <= 1 || d.is_active {
                        format!(
                            "当前：屏{} {} ({}×{}) · 点击打开显示器菜单",
                            d.index, kind, d.width, d.height
                        )
                    } else {
                        format!("切换至 屏{} {} ({}×{})", d.index, kind, d.width, d.height)
                    }
                } else {
                    "切换显示器".to_string()
                }
            }
        }
    }
}

/// Hover delay (ms) before showing the first HUD/titlebar button tooltip.
pub const HUD_TOOLTIP_DELAY_MS: u64 = 240;
/// Duration (ms) of the smooth fade-out transition once the first video frame arrives.
pub const LOADING_FADE_OUT_MS: u64 = 260;
/// Logical dimensions of the centered connecting transition card.
pub const LOADING_CARD_LOGICAL_W: i32 = 380;
pub const LOADING_CARD_LOGICAL_H: i32 = 192;

/// Pure hover-tooltip state machine for HUD & windowed titlebar icon buttons:
/// - Waits `HUD_TOOLTIP_DELAY_MS` on initial hover to avoid flashing during quick cursor sweeps.
/// - Switches instantaneously (0ms) when sliding across adjacent buttons while already visible.
/// - Hides immediately on leave, click, context menu open, or HUD collapse.
#[derive(Debug, Clone, Default)]
pub struct HudTooltipState {
    pending_button: Option<HudButton>,
    pending_since_ms: u64,
    active_button: Option<HudButton>,
}

impl HudTooltipState {
    pub fn active_button(&self) -> Option<HudButton> {
        self.active_button
    }

    pub fn on_hover_change(
        &mut self,
        hovered: Option<HudButton>,
        menu_open: bool,
        now_ms: u64,
    ) -> bool {
        if menu_open || hovered.is_none() {
            return self.hide();
        }
        if hovered == self.active_button {
            return false;
        }
        if self.active_button.is_some() {
            self.active_button = hovered;
            self.pending_button = hovered;
            self.pending_since_ms = now_ms;
            return true;
        }
        if hovered != self.pending_button {
            self.pending_button = hovered;
            self.pending_since_ms = now_ms;
        }
        false
    }

    pub fn tick(&mut self, now_ms: u64, menu_open: bool) -> bool {
        if menu_open {
            return self.hide();
        }
        if self.active_button.is_none() {
            if let Some(btn) = self.pending_button {
                if now_ms.saturating_sub(self.pending_since_ms) >= HUD_TOOLTIP_DELAY_MS {
                    self.active_button = Some(btn);
                    return true;
                }
            }
        }
        false
    }

    pub fn hide(&mut self) -> bool {
        let was_active = self.active_button.is_some();
        self.pending_button = None;
        self.active_button = None;
        was_active
    }
}

/// Computes the screen-space `(x, y, width, height)` for a tooltip anchored below (or above if near
/// the bottom edge) `anchor_screen_rect`, clamped cleanly inside `monitor_rect`.
pub fn compute_tooltip_screen_rect(
    anchor_screen_rect: (i32, i32, i32, i32),
    tip_w: i32,
    tip_h: i32,
    monitor_rect: (i32, i32, i32, i32),
    scale: f32,
) -> (i32, i32, i32, i32) {
    let s = scale.clamp(1.0, 2.5);
    let margin = scale_px(8, s);
    let gap = scale_px(6, s);
    let ideal_x = (anchor_screen_rect.0 + anchor_screen_rect.2 - tip_w) / 2;
    let min_x = monitor_rect.0 + margin;
    let max_x = (monitor_rect.2 - margin - tip_w).max(min_x);
    let x = ideal_x.clamp(min_x, max_x);

    let below_y = anchor_screen_rect.3 + gap;
    let y = if below_y + tip_h <= monitor_rect.3 - margin {
        below_y
    } else {
        (anchor_screen_rect.1 - tip_h - gap).max(monitor_rect.1 + margin)
    };
    (x, y, tip_w.max(16), tip_h.max(16))
}

/// Lifecycle phase of the native connecting transition overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadingPhase {
    Connecting,
    FadingOut { started_at_ms: u64 },
    Finished,
}

/// Pure, unit-testable state machine for the connecting transition animation overlay.
#[derive(Debug, Clone)]
pub struct ConnectingOverlayState {
    pub host_name: String,
    pub status_text: String,
    pub target_progress: f32,
    pub display_progress: f32,
    pub phase: LoadingPhase,
}

impl ConnectingOverlayState {
    pub fn new(host_name: impl Into<String>) -> Self {
        Self {
            host_name: host_name.into(),
            status_text: "正在建立加密串流会话…".to_string(),
            target_progress: 0.14,
            display_progress: 0.08,
            phase: LoadingPhase::Connecting,
        }
    }

    pub fn set_stage(&mut self, progress: f32, status: impl Into<String>) {
        if self.phase != LoadingPhase::Connecting {
            return;
        }
        let s = status.into();
        if !s.trim().is_empty() {
            self.status_text = s;
        }
        self.target_progress = self.target_progress.max(progress.clamp(0.08, 0.95));
    }

    pub fn begin_fade_out(&mut self, now_ms: u64) {
        if self.phase == LoadingPhase::Connecting {
            self.phase = LoadingPhase::FadingOut {
                started_at_ms: now_ms,
            };
            self.target_progress = 1.0;
            self.display_progress = 1.0;
            self.status_text = "画面已就绪".to_string();
        }
    }

    /// Advances smooth progress interpolation & fade-out alpha.
    /// Returns `(constant_alpha_0_to_255, is_finished)`.
    pub fn tick(&mut self, now_ms: u64) -> (u8, bool) {
        match self.phase {
            LoadingPhase::Connecting => {
                let delta = self.target_progress - self.display_progress;
                if delta > 0.002 {
                    self.display_progress += (delta * 0.16).max(0.004);
                    if self.display_progress > self.target_progress {
                        self.display_progress = self.target_progress;
                    }
                } else {
                    let soft_cap = (self.target_progress + 0.05).min(0.95);
                    if self.display_progress < soft_cap {
                        self.display_progress = (self.display_progress + 0.0012).min(soft_cap);
                    }
                }
                (255, false)
            }
            LoadingPhase::FadingOut { started_at_ms } => {
                let elapsed = now_ms.saturating_sub(started_at_ms);
                if elapsed >= LOADING_FADE_OUT_MS {
                    self.phase = LoadingPhase::Finished;
                    (0, true)
                } else {
                    let t = (elapsed as f32 / LOADING_FADE_OUT_MS as f32).clamp(0.0, 1.0);
                    let inv = 1.0 - t;
                    let alpha = (255.0 * inv * inv).round().clamp(0.0, 255.0) as u8;
                    (alpha, false)
                }
            }
            LoadingPhase::Finished => (0, true),
        }
    }
}

/// Maps `moonlight-common-c` `STAGE_*` numeric IDs to friendly Chinese status copy and progress.
pub fn stage_progress_and_label(stage: i32) -> (f32, &'static str) {
    match stage {
        1 | 2 => (0.18, "正在初始化安全连接…"),
        3 => (0.28, "正在初始化音频通道…"),
        4 => (0.42, "正在协商串流参数 (RTSP)…"),
        5 => (0.52, "正在建立控制通道…"),
        6 => (0.64, "正在初始化硬件视频解码器…"),
        7 => (0.72, "正在建立键鼠输入通道…"),
        8..=11 => (0.82, "正在启动音视频串流…"),
        _ => (0.20, "正在建立加密串流会话…"),
    }
}

/// Computes the centered screen-space `(x, y, width, height)` for the connecting overlay card
/// strictly inside the streaming window's client area.
pub fn compute_loading_overlay_screen_rect(
    client_origin_x: i32,
    client_origin_y: i32,
    client_width: i32,
    client_height: i32,
    scale: f32,
) -> (i32, i32, i32, i32) {
    let s = scale.clamp(1.0, 2.5);
    let pad = scale_px(24, s);
    let w = scale_px(LOADING_CARD_LOGICAL_W, s)
        .min((client_width - pad).max(scale_px(220, s)))
        .max(120);
    let h = scale_px(LOADING_CARD_LOGICAL_H, s)
        .min((client_height - pad).max(scale_px(136, s)))
        .max(96);
    let x = client_origin_x + (client_width - w) / 2;
    let y = client_origin_y + (client_height - h) / 2;
    (x, y, w, h)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudButton {
    DisplaySlot(usize),
    DisplayAdd,
    Fullscreen,
    Privacy,
    More,
    Disconnect,
    WinMinimize,
    WinMaximize,
    WinClose,
}

pub const HUD_MAX_INLINE_DISPLAYS: usize = 3;

#[derive(Debug, Clone, Copy)]
pub struct HudLayout {
    pub pill_left: i32,
    pub pill_top: i32,
    pub pill_right: i32,
    pub pill_bottom: i32,
    pub display_count: usize,
    pub display_btn_count: usize,
    pub btn_displays: [(i32, i32, i32, i32); HUD_MAX_INLINE_DISPLAYS],
    pub btn_fullscreen: (i32, i32, i32, i32),
    pub btn_privacy: (i32, i32, i32, i32),
    pub btn_more: (i32, i32, i32, i32),
    pub btn_disconnect: (i32, i32, i32, i32),
}

fn scale_px(logical: i32, scale: f32) -> i32 {
    ((logical as f32) * scale.clamp(1.0, 2.5)).round() as i32
}

/// Extra logical width (px) added to the top HUD pill for the inline display switcher strip.
pub fn display_strip_extra_logical_width(display_count: usize) -> i32 {
    match display_count {
        0 => 0,
        1 => 68,       // single 58px badge ("虚拟屏" / "物理屏") + 10px divider spacing
        2 => 122,      // 2 × 54px tabs + 4px gap + 10px divider spacing
        3 => 180,      // 3 × 54px tabs + 2 × 4px gap + 10px divider spacing
        _ => 96,       // compact dropdown button (86px) + 10px divider spacing
    }
}

impl HudLayout {
    pub const PILL_WIDTH: i32 = 248;
    pub const PERF_PILL_WIDTH: i32 = 468;
    pub const PILL_HEIGHT: i32 = 28;
    pub const TOP_MARGIN: i32 = 6;

    pub const TAB_WIDTH: i32 = 56;
    pub const TAB_HEIGHT: i32 = 7;

    pub const HOTZONE_WIDTH: i32 = 148;
    pub const HOTZONE_HEIGHT: i32 = 12;

    pub fn compute(client_width: i32) -> Self {
        Self::compute_scaled(client_width, 1.0)
    }

    pub fn compute_scaled(client_width: i32, scale: f32) -> Self {
        Self::compute_scaled_with_perf_and_displays(client_width, scale, false, 0)
    }

    pub fn compute_scaled_with_perf(client_width: i32, scale: f32, show_perf_hud: bool) -> Self {
        Self::compute_scaled_with_perf_and_displays(client_width, scale, show_perf_hud, 0)
    }

    pub fn compute_scaled_with_perf_and_displays(
        client_width: i32,
        scale: f32,
        show_perf_hud: bool,
        display_count: usize,
    ) -> Self {
        let s = scale.clamp(1.0, 2.5);
        let base_w = if show_perf_hud {
            Self::PERF_PILL_WIDTH
        } else {
            Self::PILL_WIDTH
        } + display_strip_extra_logical_width(display_count);
        let desired_w = scale_px(base_w, s);
        let min_w = scale_px(224, s);
        let margin_x = scale_px(24, s);
        let width = desired_w.min((client_width - margin_x).max(min_w));
        let height = scale_px(Self::PILL_HEIGHT, s);
        let left = (client_width - width) / 2;
        let top = scale_px(Self::TOP_MARGIN, s);
        Self::from_pill_rect_scaled(left, top, width, height, s, display_count)
    }

    /// Computes layout in local HUD child-window coordinates `(0, 0, pill_width, pill_height)`,
    /// avoiding double-insetting when `paint_hud_window` / `hud_wnd_proc` only have the child rect.
    pub fn compute_local(pill_width: i32, pill_height: i32) -> Self {
        Self::compute_local_scaled_with_displays(pill_width, pill_height, 1.0, 0)
    }

    pub fn compute_local_scaled(pill_width: i32, pill_height: i32, scale: f32) -> Self {
        Self::compute_local_scaled_with_displays(pill_width, pill_height, scale, 0)
    }

    pub fn compute_local_scaled_with_displays(
        pill_width: i32,
        pill_height: i32,
        scale: f32,
        display_count: usize,
    ) -> Self {
        let s = scale.clamp(1.0, 2.5);
        Self::from_pill_rect_scaled(
            0,
            0,
            pill_width.max(scale_px(120, s)),
            pill_height.max(scale_px(Self::PILL_HEIGHT, s)),
            s,
            display_count,
        )
    }

    /// Computes the collapsed top-center pull-tab rectangle `(left, top, right, bottom)` in parent coordinates.
    pub fn compute_tab_rect(client_width: i32, scale: f32) -> (i32, i32, i32, i32) {
        let s = scale.clamp(1.0, 2.5);
        let w = scale_px(Self::TAB_WIDTH, s).min(client_width.max(32));
        let h = scale_px(Self::TAB_HEIGHT, s);
        let left = (client_width - w) / 2;
        (left, 0, left + w, h)
    }

    /// Returns true if `(x, y)` in parent client coordinates lies in the top-center reveal hotzone.
    pub fn is_in_top_hotzone(x: i32, y: i32, client_width: i32, scale: f32) -> bool {
        let s = scale.clamp(1.0, 2.5);
        let hw = scale_px(Self::HOTZONE_WIDTH, s);
        let hh = scale_px(Self::HOTZONE_HEIGHT, s);
        let left = (client_width - hw) / 2;
        x >= left && x <= left + hw && y >= 0 && y <= hh
    }

    /// Left edge of the rightmost control/display region (used to bound the left latency metric text).
    pub fn controls_left_edge(&self) -> i32 {
        if self.display_btn_count > 0 {
            self.btn_displays[0].0
        } else {
            self.btn_fullscreen.0
        }
    }

    fn from_pill_rect_scaled(
        left: i32,
        top: i32,
        width: i32,
        height: i32,
        scale: f32,
        display_count: usize,
    ) -> Self {
        let right = left + width;
        let bottom = top + height;

        let btn_h = scale_px(20, scale).min((height - 4).max(16));
        let btn_top = top + (height - btn_h) / 2;
        let btn_bottom = btn_top + btn_h;

        let disc_w = scale_px(38, scale);
        let more_w = scale_px(24, scale);
        let priv_w = scale_px(46, scale);
        let fs_w = scale_px(38, scale);
        let gap = scale_px(4, scale);
        let group_gap = scale_px(10, scale);
        let pad_r = scale_px(7, scale);

        let disc_r = right - pad_r;
        let disc_l = disc_r - disc_w;

        let more_r = disc_l - gap;
        let more_l = more_r - more_w;

        let priv_r = more_l - gap;
        let priv_l = priv_r - priv_w;

        let fs_r = priv_l - gap;
        let fs_l = fs_r - fs_w;

        let mut btn_displays = [(0, 0, 0, 0); HUD_MAX_INLINE_DISPLAYS];
        let mut display_btn_count = 0usize;

        if display_count > 0 {
            let group_right = fs_l - group_gap;
            if display_count == 1 {
                let w = scale_px(58, scale);
                btn_displays[0] = (group_right - w, btn_top, group_right, btn_bottom);
                display_btn_count = 1;
            } else if display_count <= HUD_MAX_INLINE_DISPLAYS {
                let tab_w = scale_px(54, scale);
                let total_tabs_w =
                    tab_w * (display_count as i32) + gap * ((display_count as i32) - 1);
                let start_x = group_right - total_tabs_w;
                for i in 0..display_count {
                    let l = start_x + (i as i32) * (tab_w + gap);
                    btn_displays[i] = (l, btn_top, l + tab_w, btn_bottom);
                }
                display_btn_count = display_count;
            } else {
                let w = scale_px(86, scale);
                btn_displays[0] = (group_right - w, btn_top, group_right, btn_bottom);
                display_btn_count = 1;
            }
        }

        Self {
            pill_left: left,
            pill_top: top,
            pill_right: right,
            pill_bottom: bottom,
            display_count,
            display_btn_count,
            btn_displays,
            btn_fullscreen: (fs_l, btn_top, fs_r, btn_bottom),
            btn_privacy: (priv_l, btn_top, priv_r, btn_bottom),
            btn_more: (more_l, btn_top, more_r, btn_bottom),
            btn_disconnect: (disc_l, btn_top, disc_r, btn_bottom),
        }
    }

    pub fn hit_test_pill(&self, x: i32, y: i32) -> bool {
        x >= self.pill_left && x <= self.pill_right && y >= self.pill_top && y <= self.pill_bottom
    }

    pub fn hit_test_button(&self, x: i32, y: i32) -> Option<HudButton> {
        if point_in_rect(x, y, self.btn_disconnect) {
            Some(HudButton::Disconnect)
        } else if point_in_rect(x, y, self.btn_more) {
            Some(HudButton::More)
        } else if point_in_rect(x, y, self.btn_privacy) {
            Some(HudButton::Privacy)
        } else if point_in_rect(x, y, self.btn_fullscreen) {
            Some(HudButton::Fullscreen)
        } else {
            for i in 0..self.display_btn_count {
                if point_in_rect(x, y, self.btn_displays[i]) {
                    return Some(HudButton::DisplaySlot(i));
                }
            }
            None
        }
    }

    pub fn button_rect(&self, btn: HudButton) -> Option<(i32, i32, i32, i32)> {
        match btn {
            HudButton::DisplaySlot(i) if i < self.display_btn_count => Some(self.btn_displays[i]),
            HudButton::Fullscreen => Some(self.btn_fullscreen),
            HudButton::Privacy => Some(self.btn_privacy),
            HudButton::More => Some(self.btn_more),
            HudButton::Disconnect => Some(self.btn_disconnect),
            _ => None,
        }
    }
}

fn point_in_rect(x: i32, y: i32, r: (i32, i32, i32, i32)) -> bool {
    x >= r.0 && x <= r.2 && y >= r.1 && y <= r.3
}

/// Full-width integrated Fluent titlebar layout rendered when `!state.is_fullscreen`.
/// Houses brand icon + hostname + inline display tabs (`+` to add virtual display) on the left,
/// and latency + privacy + fullscreen + more + disconnect + native window buttons on the right.
#[derive(Debug, Clone, Copy)]
pub struct TitlebarLayout {
    pub width: i32,
    pub height: i32,
    pub icon_rect: (i32, i32, i32, i32),
    pub host_rect: (i32, i32, i32, i32),
    pub left_div_x: Option<i32>,
    pub display_btn_count: usize,
    pub btn_displays: [(i32, i32, i32, i32); HUD_MAX_INLINE_DISPLAYS],
    pub btn_display_add: Option<(i32, i32, i32, i32)>,
    pub metric_rect: (i32, i32, i32, i32),
    pub btn_privacy: (i32, i32, i32, i32),
    pub btn_fullscreen: (i32, i32, i32, i32),
    pub btn_more: (i32, i32, i32, i32),
    pub btn_disconnect: (i32, i32, i32, i32),
    pub right_div_x: i32,
    pub btn_win_min: (i32, i32, i32, i32),
    pub btn_win_max: (i32, i32, i32, i32),
    pub btn_win_close: (i32, i32, i32, i32),
}

impl TitlebarLayout {
    pub fn compute(
        width: i32,
        height: i32,
        scale: f32,
        host_name_chars: usize,
        display_count: usize,
        can_add_virtual: bool,
        show_perf_hud: bool,
    ) -> Self {
        let s = scale.clamp(1.0, 2.5);
        let w = width.max(scale_px(360, s));
        let h = height.max(scale_px(TITLEBAR_HEIGHT, s));

        let pad_l = scale_px(12, s);
        let pad_r = scale_px(4, s);
        let gap = scale_px(3, s);

        // Rightmost native window controls (Min / Max / Close)
        let win_btn_w = scale_px(36, s);
        let win_btn_h = scale_px(28, s).min(h - 4);
        let win_top = (h - win_btn_h) / 2;
        let win_bot = win_top + win_btn_h;

        let close_r = w - pad_r;
        let close_l = close_r - win_btn_w;
        let max_r = close_l - scale_px(2, s);
        let max_l = max_r - win_btn_w;
        let min_r = max_l - scale_px(2, s);
        let min_l = min_r - win_btn_w;

        let right_div_x = min_l - scale_px(7, s);

        // Action icons left of the window controls: [metric] [Privacy] [Fullscreen] [More] [Disconnect]
        let act_w = scale_px(28, s);
        let act_h = scale_px(26, s).min(h - 6);
        let act_top = (h - act_h) / 2;
        let act_bot = act_top + act_h;

        let disc_r = right_div_x - scale_px(7, s);
        let disc_l = disc_r - act_w;
        let more_r = disc_l - gap;
        let more_l = more_r - act_w;
        let fs_r = more_l - gap;
        let fs_l = fs_r - act_w;
        let priv_r = fs_l - gap;
        let priv_l = priv_r - act_w;

        let metric_w = scale_px(if show_perf_hud { 250 } else { 62 }, s);
        let metric_r = priv_l - scale_px(6, s);
        let metric_l = (metric_r - metric_w).max(scale_px(140, s));

        // Left side: [Prism icon] [host_name] | [Display tabs...] [+]
        let icon_sz = scale_px(18, s);
        let icon_top = (h - icon_sz) / 2;
        let icon_rect = (pad_l, icon_top, pad_l + icon_sz, icon_top + icon_sz);

        let est_host_w = scale_px((host_name_chars.clamp(4, 18) as i32) * 8 + 8, s);
        let host_l = icon_rect.2 + scale_px(8, s);
        let max_left_x = (metric_l - scale_px(16, s)).max(host_l + scale_px(40, s));
        let host_r = (host_l + est_host_w).min(max_left_x);
        let host_rect = (host_l, 0, host_r, h);

        let mut left_div_x = None;
        let mut btn_displays = [(0, 0, 0, 0); HUD_MAX_INLINE_DISPLAYS];
        let mut display_btn_count = 0usize;
        let mut btn_display_add = None;

        if display_count > 0 || can_add_virtual {
            let div_x = host_r + scale_px(8, s);
            let mut cursor_x = div_x + scale_px(9, s);
            let tab_h = scale_px(26, s).min(h - 6);
            let tab_top = (h - tab_h) / 2;
            let tab_bot = tab_top + tab_h;

            if cursor_x + scale_px(64, s) <= max_left_x {
                left_div_x = Some(div_x);
                if display_count > 0 && display_count <= HUD_MAX_INLINE_DISPLAYS {
                    let tab_w = scale_px(76, s);
                    for i in 0..display_count {
                        if cursor_x + tab_w > max_left_x {
                            break;
                        }
                        btn_displays[i] = (cursor_x, tab_top, cursor_x + tab_w, tab_bot);
                        display_btn_count += 1;
                        cursor_x += tab_w + scale_px(4, s);
                    }
                } else if display_count > HUD_MAX_INLINE_DISPLAYS {
                    let tab_w = scale_px(98, s);
                    if cursor_x + tab_w <= max_left_x {
                        btn_displays[0] = (cursor_x, tab_top, cursor_x + tab_w, tab_bot);
                        display_btn_count = 1;
                        cursor_x += tab_w + scale_px(4, s);
                    }
                }

                if can_add_virtual {
                    let add_sz = scale_px(24, s);
                    let add_top = (h - add_sz) / 2;
                    if cursor_x + add_sz <= max_left_x {
                        btn_display_add = Some((cursor_x, add_top, cursor_x + add_sz, add_top + add_sz));
                    }
                }
            }
        }

        Self {
            width: w,
            height: h,
            icon_rect,
            host_rect,
            left_div_x,
            display_btn_count,
            btn_displays,
            btn_display_add,
            metric_rect: (metric_l, 0, metric_r, h),
            btn_privacy: (priv_l, act_top, priv_r, act_bot),
            btn_fullscreen: (fs_l, act_top, fs_r, act_bot),
            btn_more: (more_l, act_top, more_r, act_bot),
            btn_disconnect: (disc_l, act_top, disc_r, act_bot),
            right_div_x,
            btn_win_min: (min_l, win_top, min_r, win_bot),
            btn_win_max: (max_l, win_top, max_r, win_bot),
            btn_win_close: (close_l, win_top, close_r, win_bot),
        }
    }

    pub fn hit_test(&self, x: i32, y: i32) -> Option<HudButton> {
        if point_in_rect(x, y, self.btn_win_close) {
            Some(HudButton::WinClose)
        } else if point_in_rect(x, y, self.btn_win_max) {
            Some(HudButton::WinMaximize)
        } else if point_in_rect(x, y, self.btn_win_min) {
            Some(HudButton::WinMinimize)
        } else if point_in_rect(x, y, self.btn_disconnect) {
            Some(HudButton::Disconnect)
        } else if point_in_rect(x, y, self.btn_more) {
            Some(HudButton::More)
        } else if point_in_rect(x, y, self.btn_fullscreen) {
            Some(HudButton::Fullscreen)
        } else if point_in_rect(x, y, self.btn_privacy) {
            Some(HudButton::Privacy)
        } else if let Some(add_r) = self.btn_display_add.filter(|&r| point_in_rect(x, y, r)) {
            let _ = add_r;
            Some(HudButton::DisplayAdd)
        } else {
            for i in 0..self.display_btn_count {
                if point_in_rect(x, y, self.btn_displays[i]) {
                    return Some(HudButton::DisplaySlot(i));
                }
            }
            None
        }
    }

    pub fn button_rect(&self, btn: HudButton) -> Option<(i32, i32, i32, i32)> {
        match btn {
            HudButton::DisplaySlot(i) if i < self.display_btn_count => Some(self.btn_displays[i]),
            HudButton::DisplayAdd => self.btn_display_add,
            HudButton::Privacy => Some(self.btn_privacy),
            HudButton::Fullscreen => Some(self.btn_fullscreen),
            HudButton::More => Some(self.btn_more),
            HudButton::Disconnect => Some(self.btn_disconnect),
            HudButton::WinMinimize => Some(self.btn_win_min),
            HudButton::WinMaximize => Some(self.btn_win_max),
            HudButton::WinClose => Some(self.btn_win_close),
            _ => None,
        }
    }
}

/// Converts a Windows DPI value (96 = 100%, 144 = 150%, 192 = 200%) into a clamped UI scale.
pub fn dpi_to_scale(dpi: u32) -> f32 {
    if dpi >= 48 {
        (dpi as f32 / 96.0).clamp(1.0, 4.0)
    } else {
        1.0
    }
}

/// Queries the per-monitor DPI scale factor (e.g. `1.0`, `1.25`, `1.5`, `2.0`) for `hwnd`
/// using `GetDpiForWindow` (Windows 10 1607+), falling back to GDI `LOGPIXELSX`.
#[cfg(windows)]
pub unsafe fn get_window_dpi_scale(hwnd: HWND) -> f32 {
    #[link(name = "user32")]
    extern "system" {
        fn GetDpiForWindow(hwnd: *mut std::ffi::c_void) -> u32;
    }
    if !hwnd.0.is_null() {
        let win_dpi = GetDpiForWindow(hwnd.0);
        if win_dpi >= 48 {
            return dpi_to_scale(win_dpi);
        }
    }
    let hdc = GetDC(hwnd);
    if hdc.is_invalid() {
        return 1.0;
    }
    let dpi = GetDeviceCaps(hdc, LOGPIXELSX);
    let _ = ReleaseDC(hwnd, hdc);
    if dpi >= 48 {
        dpi_to_scale(dpi as u32)
    } else {
        1.0
    }
}

/// Enables per-pixel alpha layered compositing (`WS_EX_LAYERED`) on the HUD popup window so DWM
/// renders true anti-aliased glass pill corners without jagged 1-bit `SetWindowRgn` clipping.
#[cfg(windows)]
pub unsafe fn apply_hud_window_region(
    hud_hwnd: HWND,
    _width: i32,
    _height: i32,
    _visual: HudVisualState,
    _scale: f32,
) {
    if hud_hwnd.0.is_null() {
        return;
    }
    let ex = GetWindowLongPtrW(hud_hwnd, GWL_EXSTYLE);
    if (ex & (WS_EX_LAYERED.0 as isize)) == 0 {
        SetWindowLongPtrW(hud_hwnd, GWL_EXSTYLE, ex | (WS_EX_LAYERED.0 as isize));
    }
}

#[derive(Clone, Copy)]
struct Rgba {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

impl Rgba {
    const fn new(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self {
            r: r as f32,
            g: g as f32,
            b: b as f32,
            a,
        }
    }

    fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }
}

fn latency_rgba(level: LatencyLevel) -> Rgba {
    match level {
        LatencyLevel::Good => Rgba::new(52, 211, 153, 1.0),     // #34D399 emerald
        LatencyLevel::Moderate => Rgba::new(251, 191, 36, 1.0), // #FBBF24 amber
        LatencyLevel::Poor => Rgba::new(251, 113, 133, 1.0),    // #FB7185 rose
        LatencyLevel::Unknown => Rgba::new(148, 163, 184, 0.8), // #94A3B8 slate
    }
}

/// Premultiplied 32-bit BGRA surface for sub-pixel anti-aliased HUD rendering.
struct AaCanvas {
    w: i32,
    h: i32,
    pixels: Vec<u32>,
}

impl AaCanvas {
    fn new(w: i32, h: i32) -> Self {
        Self {
            w,
            h,
            pixels: vec![0u32; (w.max(1) as usize) * (h.max(1) as usize)],
        }
    }

    #[inline]
    fn blend_pixel(&mut self, x: i32, y: i32, col: Rgba, cov: f32) {
        let sa = (col.a * cov).clamp(0.0, 1.0);
        if sa <= 0.001 || x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let idx = (y as usize) * (self.w as usize) + (x as usize);
        let dst = self.pixels[idx];
        let da = ((dst >> 24) & 0xFF) as f32 / 255.0;
        let dr = ((dst >> 16) & 0xFF) as f32;
        let dg = ((dst >> 8) & 0xFF) as f32;
        let db = (dst & 0xFF) as f32;

        let inv_sa = 1.0 - sa;
        let out_a = (sa + da * inv_sa).clamp(0.0, 1.0);
        let out_r = (col.r * sa + dr * inv_sa).clamp(0.0, 255.0);
        let out_g = (col.g * sa + dg * inv_sa).clamp(0.0, 255.0);
        let out_b = (col.b * sa + db * inv_sa).clamp(0.0, 255.0);

        self.pixels[idx] = ((out_a * 255.0).round() as u32) << 24
            | ((out_r.round() as u32) << 16)
            | ((out_g.round() as u32) << 8)
            | (out_b.round() as u32);
    }

    /// Signed distance to an axis-aligned rounded box `[x0, x1] x [y0, y1]` with corner radius `r`.
    #[inline]
    fn sdf_round_rect(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
        let cx = (x0 + x1) * 0.5;
        let cy = (y0 + y1) * 0.5;
        let hx = ((x1 - x0) * 0.5).max(0.0);
        let hy = ((y1 - y0) * 0.5).max(0.0);
        let rr = r.min(hx).min(hy).max(0.0);
        let qx = (px - cx).abs() - (hx - rr);
        let qy = (py - cy).abs() - (hy - rr);
        let ox = qx.max(0.0);
        let oy = qy.max(0.0);
        (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - rr
    }

    fn fill_and_stroke_round_rect(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        r: f32,
        fill_top: Rgba,
        fill_bottom: Rgba,
        border_top: Option<Rgba>,
        border_bottom: Option<Rgba>,
        border_w: f32,
    ) {
        let min_x = (x0.floor() as i32 - 1).max(0);
        let max_x = (x1.ceil() as i32 + 1).min(self.w - 1);
        let min_y = (y0.floor() as i32 - 1).max(0);
        let max_y = (y1.ceil() as i32 + 1).min(self.h - 1);
        let span_y = (y1 - y0).max(1.0);

        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            let ty = ((py - y0) / span_y).clamp(0.0, 1.0);
            let fill = fill_top.lerp(fill_bottom, ty);
            let stroke = match (border_top, border_bottom) {
                (Some(bt), Some(bb)) => Some(bt.lerp(bb, ty)),
                (Some(bt), None) => Some(bt),
                _ => None,
            };
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let d = Self::sdf_round_rect(px, py, x0, y0, x1, y1, r);
                let fill_cov = (0.5 - d).clamp(0.0, 1.0);
                if fill_cov > 0.0 {
                    self.blend_pixel(x, y, fill, fill_cov);
                    if let Some(sc) = stroke {
                        // Crisp interior hairline border between [d = -border_w, d = 0]
                        let inner_cov = (0.5 - (d + border_w)).clamp(0.0, 1.0);
                        let ring_cov = (fill_cov - inner_cov).clamp(0.0, 1.0);
                        if ring_cov > 0.0 {
                            self.blend_pixel(x, y, sc, ring_cov);
                        }
                    }
                }
            }
        }
    }

    fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, col: Rgba) {
        let min_x = ((cx - radius).floor() as i32 - 1).max(0);
        let max_x = ((cx + radius).ceil() as i32 + 1).min(self.w - 1);
        let min_y = ((cy - radius).floor() as i32 - 1).max(0);
        let max_y = ((cy + radius).ceil() as i32 + 1).min(self.h - 1);
        for y in min_y..=max_y {
            let dy = (y as f32 + 0.5) - cy;
            for x in min_x..=max_x {
                let dx = (x as f32 + 0.5) - cx;
                let d = (dx * dx + dy * dy).sqrt() - radius;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, col, cov);
                }
            }
        }
    }

    fn draw_glow_dot(&mut self, cx: f32, cy: f32, radius: f32, col: Rgba) {
        let halo_r = radius + 2.4;
        let min_x = ((cx - halo_r).floor() as i32 - 1).max(0);
        let max_x = ((cx + halo_r).ceil() as i32 + 1).min(self.w - 1);
        let min_y = ((cy - halo_r).floor() as i32 - 1).max(0);
        let max_y = ((cy + halo_r).ceil() as i32 + 1).min(self.h - 1);
        for y in min_y..=max_y {
            let dy = (y as f32 + 0.5) - cy;
            for x in min_x..=max_x {
                let dx = (x as f32 + 0.5) - cx;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist < halo_r {
                    let t = (1.0 - (dist / halo_r)).clamp(0.0, 1.0);
                    let halo = Rgba {
                        a: col.a * 0.28 * t * t,
                        ..col
                    };
                    self.blend_pixel(x, y, halo, 1.0);
                }
            }
        }
        self.fill_circle(cx, cy, radius, col);
    }

    fn draw_vertical_divider(&mut self, x: i32, y0: i32, y1: i32, col: Rgba) {
        if x < 0 || x >= self.w {
            return;
        }
        let ys = y0.max(0);
        let ye = y1.min(self.h - 1);
        for y in ys..=ye {
            self.blend_pixel(x, y, col, 1.0);
        }
    }

    fn fill_rect_solid(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, col: Rgba) {
        let xs = x0.max(0);
        let xe = x1.min(self.w);
        let ys = y0.max(0);
        let ye = y1.min(self.h);
        for y in ys..ye {
            for x in xs..xe {
                self.blend_pixel(x, y, col, 1.0);
            }
        }
    }

    /// Anti-aliased rounded-cap line segment via exact capsule signed distance field.
    fn draw_segment(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, stroke_w: f32, col: Rgba) {
        let half_w = (stroke_w * 0.5).max(0.45);
        let pad = half_w + 1.5;
        let min_x = (x0.min(x1) - pad).floor().max(0.0) as i32;
        let max_x = (x0.max(x1) + pad).ceil().min((self.w - 1) as f32) as i32;
        let min_y = (y0.min(y1) - pad).floor().max(0.0) as i32;
        let max_y = (y0.max(y1) + pad).ceil().min((self.h - 1) as f32) as i32;
        let vx = x1 - x0;
        let vy = y1 - y0;
        let len_sq = vx * vx + vy * vy;

        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let t = if len_sq > 1e-5 {
                    (((px - x0) * vx + (py - y0) * vy) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let cx = x0 + vx * t;
                let cy = y0 + vy * t;
                let dist = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - half_w;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, col, cov);
                }
            }
        }
    }

    fn stroke_round_rect_outline(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        r: f32,
        stroke_w: f32,
        col: Rgba,
    ) {
        let half_w = (stroke_w * 0.5).max(0.45);
        let pad = half_w + 1.5;
        let min_x = (x0 - pad).floor().max(0.0) as i32;
        let max_x = (x1 + pad).ceil().min((self.w - 1) as f32) as i32;
        let min_y = (y0 - pad).floor().max(0.0) as i32;
        let max_y = (y1 + pad).ceil().min((self.h - 1) as f32) as i32;

        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let d = Self::sdf_round_rect(px, py, x0, y0, x1, y1, r).abs() - half_w;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, col, cov);
                }
            }
        }
    }

    /// Anti-aliased circular arc with open gap centered at top (-PI/2) for the Power icon.
    fn draw_power_arc(&mut self, cx: f32, cy: f32, radius: f32, stroke_w: f32, col: Rgba) {
        let half_w = (stroke_w * 0.5).max(0.45);
        let outer = radius + half_w + 1.5;
        let min_x = (cx - outer).floor().max(0.0) as i32;
        let max_x = (cx + outer).ceil().min((self.w - 1) as f32) as i32;
        let min_y = (cy - outer).floor().max(0.0) as i32;
        let max_y = (cy + outer).ceil().min((self.h - 1) as f32) as i32;
        let gap_half = 0.62f32; // radians on each side of top (-PI/2)

        for y in min_y..=max_y {
            let dy = (y as f32 + 0.5) - cy;
            for x in min_x..=max_x {
                let dx = (x as f32 + 0.5) - cx;
                let angle = dy.atan2(dx);
                let diff_from_top = (angle + std::f32::consts::FRAC_PI_2).abs();
                if diff_from_top < gap_half {
                    continue;
                }
                let r_dist = ((dx * dx + dy * dy).sqrt() - radius).abs() - half_w;
                let cov = (0.5 - r_dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, col, cov);
                }
            }
        }
    }

    /// Soft radial ambient glow centered at `(cx, cy)` with smooth cubic falloff.
    fn draw_radial_glow(&mut self, cx: f32, cy: f32, radius: f32, col: Rgba) {
        let min_x = ((cx - radius).floor() as i32).max(0);
        let max_x = ((cx + radius).ceil() as i32).min(self.w - 1);
        let min_y = ((cy - radius).floor() as i32).max(0);
        let max_y = ((cy + radius).ceil() as i32).min(self.h - 1);
        let inv_r = 1.0 / radius.max(1.0);
        for y in min_y..=max_y {
            let dy = (y as f32 + 0.5) - cy;
            for x in min_x..=max_x {
                let dx = (x as f32 + 0.5) - cx;
                let t = 1.0 - (dx * dx + dy * dy).sqrt() * inv_r;
                if t > 0.0 {
                    let c = Rgba {
                        a: col.a * t * t * t,
                        ..col
                    };
                    self.blend_pixel(x, y, c, 1.0);
                }
            }
        }
    }

    /// Smooth anti-aliased orbital comet spinner ring for the connecting transition card.
    #[allow(clippy::too_many_arguments)]
    fn draw_orbital_spinner(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        stroke_w: f32,
        head_angle: f32,
        sweep_rad: f32,
        track_col: Rgba,
        tail_col: Rgba,
        head_col: Rgba,
    ) {
        let half_w = (stroke_w * 0.5).max(0.5);
        let outer = radius + half_w + 3.0;
        let min_x = (cx - outer).floor().max(0.0) as i32;
        let max_x = (cx + outer).ceil().min((self.w - 1) as f32) as i32;
        let min_y = (cy - outer).floor().max(0.0) as i32;
        let max_y = (cy + outer).ceil().min((self.h - 1) as f32) as i32;
        let tau = std::f32::consts::TAU;

        for y in min_y..=max_y {
            let dy = (y as f32 + 0.5) - cy;
            for x in min_x..=max_x {
                let dx = (x as f32 + 0.5) - cx;
                let dist = (dx * dx + dy * dy).sqrt();
                let ring_d = (dist - radius).abs() - half_w;
                let cov = (0.5 - ring_d).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                self.blend_pixel(x, y, track_col, cov);

                let ang = dy.atan2(dx);
                let behind = (head_angle - ang).rem_euclid(tau);
                if behind <= sweep_rad {
                    let u = 1.0 - (behind / sweep_rad).clamp(0.0, 1.0);
                    let fade = u * u;
                    let mut c = tail_col.lerp(head_col, u);
                    c.a *= fade;
                    self.blend_pixel(x, y, c, cov);
                }
            }
        }
        let hx = cx + radius * head_angle.cos();
        let hy = cy + radius * head_angle.sin();
        self.draw_glow_dot(hx, hy, half_w * 1.15, head_col);
    }

    fn draw_icon_prism(&mut self, r: (i32, i32, i32, i32)) {
        let x0 = r.0 as f32;
        let y0 = r.1 as f32;
        let x1 = r.2 as f32;
        let y1 = r.3 as f32;
        let rad = ((x1 - x0) * 0.24).max(3.0);
        self.fill_and_stroke_round_rect(
            x0,
            y0,
            x1,
            y1,
            rad,
            Rgba::new(34, 46, 112, 1.0),
            Rgba::new(22, 34, 96, 1.0),
            Some(Rgba::new(130, 165, 255, 0.85)),
            Some(Rgba::new(79, 110, 238, 0.8)),
            1.0,
        );
        // Crystal triangle facet inside the brand badge
        let w = x1 - x0;
        let h = y1 - y0;
        let tx = x0 + w * 0.50;
        let ty = y0 + h * 0.22;
        let lx = x0 + w * 0.22;
        let ly = y0 + h * 0.76;
        let rx = x0 + w * 0.78;
        let ry = y0 + h * 0.76;
        let min_x = lx.floor().max(0.0) as i32;
        let max_x = rx.ceil().min((self.w - 1) as f32) as i32;
        let min_y = ty.floor().max(0.0) as i32;
        let max_y = ly.ceil().min((self.h - 1) as f32) as i32;
        for y in min_y..=max_y {
            let py = y as f32 + 0.5;
            for x in min_x..=max_x {
                let px = x as f32 + 0.5;
                let e1 = (px - lx) * (ty - ly) - (py - ly) * (tx - lx);
                let e2 = (px - tx) * (ry - ty) - (py - ty) * (rx - tx);
                let e3 = (px - rx) * (ly - ry) - (py - ry) * (lx - rx);
                if (e1 >= 0.0 && e2 >= 0.0 && e3 >= 0.0) || (e1 <= 0.0 && e2 <= 0.0 && e3 <= 0.0) {
                    let t = ((py - ty) / (ly - ty).max(1.0)).clamp(0.0, 1.0);
                    let col = if px < tx {
                        Rgba::new(186, 246, 255, 0.96).lerp(Rgba::new(66, 178, 255, 0.96), t)
                    } else {
                        Rgba::new(130, 195, 255, 0.96).lerp(Rgba::new(88, 108, 245, 0.96), t)
                    };
                    self.blend_pixel(x, y, col, 1.0);
                }
            }
        }
    }

    fn draw_icon_monitor(&mut self, cx: f32, cy: f32, s: f32, col: Rgba) {
        let sw = (1.35 * s).clamp(1.2, 2.4);
        let hw = 5.4 * s;
        let hh = 3.7 * s;
        let top = cy - hh - 0.8 * s;
        let bot = cy + hh - 0.8 * s;
        self.stroke_round_rect_outline(cx - hw, top, cx + hw, bot, 1.4 * s, sw, col);
        self.draw_segment(cx, bot + 0.3 * s, cx, bot + 2.4 * s, sw, col);
        self.draw_segment(cx - 2.6 * s, bot + 2.5 * s, cx + 2.6 * s, bot + 2.5 * s, sw, col);
    }

    fn draw_icon_plus(&mut self, cx: f32, cy: f32, s: f32, col: Rgba) {
        let sw = (1.4 * s).clamp(1.2, 2.4);
        let d = 4.2 * s;
        self.draw_segment(cx - d, cy, cx + d, cy, sw, col);
        self.draw_segment(cx, cy - d, cx, cy + d, sw, col);
    }

    fn draw_icon_shield(&mut self, cx: f32, cy: f32, s: f32, col: Rgba, filled_dot: bool) {
        let sw = (1.4 * s).clamp(1.2, 2.4);
        let top = cy - 5.4 * s;
        let mid_y = cy - 3.6 * s;
        let lower_y = cy + 1.0 * s;
        let bot = cy + 5.6 * s;
        let hw = 4.8 * s;
        self.draw_segment(cx, top, cx + hw, mid_y, sw, col);
        self.draw_segment(cx + hw, mid_y, cx + hw, lower_y, sw, col);
        self.draw_segment(cx + hw, lower_y, cx, bot, sw, col);
        self.draw_segment(cx, bot, cx - hw, lower_y, sw, col);
        self.draw_segment(cx - hw, lower_y, cx - hw, mid_y, sw, col);
        self.draw_segment(cx - hw, mid_y, cx, top, sw, col);
        if filled_dot {
            self.fill_circle(cx, cy + 0.1 * s, 1.7 * s, col);
        }
    }

    fn draw_icon_fullscreen(&mut self, cx: f32, cy: f32, s: f32, col: Rgba, is_exit: bool) {
        let sw = (1.4 * s).clamp(1.2, 2.4);
        let d = 4.6 * s;
        let arm = 2.6 * s;
        if !is_exit {
            // 4 outward corners
            self.draw_segment(cx - d, cy - d, cx - d + arm, cy - d, sw, col);
            self.draw_segment(cx - d, cy - d, cx - d, cy - d + arm, sw, col);
            self.draw_segment(cx + d, cy - d, cx + d - arm, cy - d, sw, col);
            self.draw_segment(cx + d, cy - d, cx + d, cy - d + arm, sw, col);
            self.draw_segment(cx - d, cy + d, cx - d + arm, cy + d, sw, col);
            self.draw_segment(cx - d, cy + d, cx - d, cy + d - arm, sw, col);
            self.draw_segment(cx + d, cy + d, cx + d - arm, cy + d, sw, col);
            self.draw_segment(cx + d, cy + d, cx + d, cy + d - arm, sw, col);
        } else {
            // 4 inward corners (exit fullscreen)
            let inner = 1.8 * s;
            self.draw_segment(cx - inner, cy - inner, cx - d, cy - inner, sw, col);
            self.draw_segment(cx - inner, cy - inner, cx - inner, cy - d, sw, col);
            self.draw_segment(cx + inner, cy - inner, cx + d, cy - inner, sw, col);
            self.draw_segment(cx + inner, cy - inner, cx + inner, cy - d, sw, col);
            self.draw_segment(cx - inner, cy + inner, cx - d, cy + inner, sw, col);
            self.draw_segment(cx - inner, cy + inner, cx - inner, cy + d, sw, col);
            self.draw_segment(cx + inner, cy + inner, cx + d, cy + inner, sw, col);
            self.draw_segment(cx + inner, cy + inner, cx + inner, cy + d, sw, col);
        }
    }

    fn draw_icon_more(&mut self, cx: f32, cy: f32, s: f32, col: Rgba) {
        let r = (1.35 * s).clamp(1.2, 2.6);
        let sp = 3.8 * s;
        self.fill_circle(cx - sp, cy, r, col);
        self.fill_circle(cx, cy, r, col);
        self.fill_circle(cx + sp, cy, r, col);
    }

    fn draw_icon_power(&mut self, cx: f32, cy: f32, s: f32, col: Rgba) {
        let sw = (1.45 * s).clamp(1.25, 2.5);
        self.draw_power_arc(cx, cy + 0.4 * s, 4.7 * s, sw, col);
        self.draw_segment(cx, cy - 5.2 * s, cx, cy - 0.6 * s, sw, col);
    }

    fn draw_icon_minimize(&mut self, cx: f32, cy: f32, s: f32, col: Rgba) {
        let sw = (1.3 * s).clamp(1.1, 2.2);
        let d = 4.6 * s;
        self.draw_segment(cx - d, cy, cx + d, cy, sw, col);
    }

    fn draw_icon_maximize(&mut self, cx: f32, cy: f32, s: f32, col: Rgba, is_maximized: bool) {
        let sw = (1.3 * s).clamp(1.1, 2.2);
        if !is_maximized {
            let d = 4.4 * s;
            self.stroke_round_rect_outline(cx - d, cy - d, cx + d, cy + d, 1.0 * s, sw, col);
        } else {
            let d = 3.6 * s;
            let off = 1.8 * s;
            self.stroke_round_rect_outline(
                cx - d - off * 0.4,
                cy - d + off * 0.5,
                cx + d - off * 0.4,
                cy + d + off * 0.5,
                0.8 * s,
                sw,
                col,
            );
            // Back upper-right L-edge
            let bx0 = cx - d + off * 0.8;
            let by0 = cy - d - off * 0.6;
            let bx1 = cx + d + off * 0.8;
            let by1 = cy + d - off * 0.6;
            self.draw_segment(bx0, by0, bx1, by0, sw, col);
            self.draw_segment(bx1, by0, bx1, by1, sw, col);
        }
    }

    fn draw_icon_close(&mut self, cx: f32, cy: f32, s: f32, col: Rgba) {
        let sw = (1.35 * s).clamp(1.15, 2.3);
        let d = 4.3 * s;
        self.draw_segment(cx - d, cy - d, cx + d, cy + d, sw, col);
        self.draw_segment(cx + d, cy - d, cx - d, cy + d, sw, col);
    }
}

/// Renders anti-aliased grayscale text via a temporary GDI 32-bit DIB mask and alpha-composites
/// it cleanly onto `canvas` with zero ClearType subpixel fringes or black-alpha corruption.
#[cfg(windows)]
unsafe fn draw_aa_text(
    canvas: &mut AaCanvas,
    mask_dc: HDC,
    mask_bits: *mut u32,
    mask_w: i32,
    mask_h: i32,
    font: HFONT,
    text: &str,
    rect: RECT,
    flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
    col: Rgba,
) {
    if text.is_empty() || mask_bits.is_null() {
        return;
    }
    let rx0 = rect.left.max(0).min(mask_w);
    let ry0 = rect.top.max(0).min(mask_h);
    let rx1 = rect.right.max(rx0).min(mask_w);
    let ry1 = rect.bottom.max(ry0).min(mask_h);
    if rx1 <= rx0 || ry1 <= ry0 {
        return;
    }

    // Clear only the bounding rect in the grayscale mask buffer
    for y in ry0..ry1 {
        let row = mask_bits.add((y as usize) * (mask_w as usize) + (rx0 as usize));
        std::ptr::write_bytes(row, 0, (rx1 - rx0) as usize);
    }

    let prev_font = SelectObject(mask_dc, font);
    SetBkMode(mask_dc, TRANSPARENT);
    SetTextColor(mask_dc, COLORREF(0x00FF_FFFF));
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut draw_rc = rect;
    DrawTextW(mask_dc, &mut wide, &mut draw_rc, flags);
    SelectObject(mask_dc, prev_font);

    // Composite grayscale mask onto premultiplied BGRA canvas with subtle dark-surface gamma lift
    for y in ry0..ry1 {
        let row_off = (y as usize) * (mask_w as usize);
        for x in rx0..rx1 {
            let px = *mask_bits.add(row_off + (x as usize));
            let g = ((px >> 8) & 0xFF) as f32 / 255.0;
            if g > 0.004 {
                let cov = g.powf(0.84);
                canvas.blend_pixel(x, y, col, cov);
            }
        }
    }
}

/// Paints the top-center frosted-obsidian HUD (either Expanded pill or Collapsed pull-tab)
/// using per-pixel anti-aliased alpha compositing via `UpdateLayeredWindow`.
#[cfg(windows)]
pub unsafe fn paint_hud_window(hwnd: HWND, state: &HudState, scale: f32) {
    if hwnd.0.is_null() {
        return;
    }
    // Clear any pending WM_PAINT update region immediately
    let _ = ValidateRect(hwnd, None);

    // Ensure WS_EX_LAYERED is active before calling UpdateLayeredWindow
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if (ex & (WS_EX_LAYERED.0 as isize)) == 0 {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_LAYERED.0 as isize));
    }

    let mut wr = RECT::default();
    if GetWindowRect(hwnd, &mut wr).is_err() {
        return;
    }
    let w = (wr.right - wr.left).max(1);
    let h = (wr.bottom - wr.top).max(1);

    let mut canvas = AaCanvas::new(w, h);

    let screen_dc = GetDC(HWND(std::ptr::null_mut()));
    if screen_dc.is_invalid() {
        return;
    }
    let mem_dc = CreateCompatibleDC(screen_dc);
    let mask_dc = CreateCompatibleDC(screen_dc);

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut out_bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let out_bmp = CreateDIBSection(
        screen_dc,
        &bmi,
        DIB_RGB_COLORS,
        &mut out_bits_ptr,
        None,
        0,
    );
    let mut mask_bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let mask_bmp = CreateDIBSection(
        screen_dc,
        &bmi,
        DIB_RGB_COLORS,
        &mut mask_bits_ptr,
        None,
        0,
    );

    if let (Ok(out_bmp), Ok(mask_bmp)) = (out_bmp, mask_bmp) {
        if !mem_dc.is_invalid()
            && !mask_dc.is_invalid()
            && !out_bits_ptr.is_null()
            && !mask_bits_ptr.is_null()
        {
            let old_out = SelectObject(mem_dc, out_bmp);
            let old_mask = SelectObject(mask_dc, mask_bmp);

            if !state.is_fullscreen {
                paint_integrated_titlebar_aa(
                    &mut canvas,
                    mask_dc,
                    mask_bits_ptr as *mut u32,
                    w,
                    h,
                    state,
                    scale,
                );
            } else {
                match state.visual_state() {
                    HudVisualState::CollapsedTab => {
                        paint_collapsed_tab_aa(&mut canvas, w, h, state, scale);
                    }
                    HudVisualState::Expanded => {
                        paint_expanded_pill_aa(
                            &mut canvas,
                            mask_dc,
                            mask_bits_ptr as *mut u32,
                            w,
                            h,
                            state,
                            scale,
                        );
                    }
                }
            }

            std::ptr::copy_nonoverlapping(
                canvas.pixels.as_ptr(),
                out_bits_ptr as *mut u32,
                canvas.pixels.len(),
            );

            let pt_dst = POINT {
                x: wr.left,
                y: wr.top,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let sz = SIZE { cx: w, cy: h };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };

            let _ = UpdateLayeredWindow(
                hwnd,
                screen_dc,
                Some(&pt_dst),
                Some(&sz),
                mem_dc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );

            SelectObject(mem_dc, old_out);
            SelectObject(mask_dc, old_mask);
        }
        let _ = DeleteObject(out_bmp);
        let _ = DeleteObject(mask_bmp);
    }

    if !mask_dc.is_invalid() {
        let _ = DeleteDC(mask_dc);
    }
    if !mem_dc.is_invalid() {
        let _ = DeleteDC(mem_dc);
    }
    let _ = ReleaseDC(HWND(std::ptr::null_mut()), screen_dc);
}

#[cfg(windows)]
fn paint_collapsed_tab_aa(
    canvas: &mut AaCanvas,
    w: i32,
    h: i32,
    state: &HudState,
    scale: f32,
) {
    let s = scale.clamp(1.0, 2.5);
    let r = (scale_px(7, s) as f32).min(h as f32);

    let (fill_top, fill_bot, bdr_top, bdr_bot) = if state.dark_mode {
        (
            Rgba::new(28, 33, 44, 0.88),
            Rgba::new(22, 26, 35, 0.92),
            Some(Rgba::new(255, 255, 255, 0.08)),
            Some(Rgba::new(255, 255, 255, 0.16)),
        )
    } else {
        (
            Rgba::new(255, 255, 255, 0.90),
            Rgba::new(244, 246, 250, 0.94),
            Some(Rgba::new(15, 23, 42, 0.06)),
            Some(Rgba::new(15, 23, 42, 0.14)),
        )
    };

    // Flush top edge: start slightly negative so only the bottom corners smoothly curve
    canvas.fill_and_stroke_round_rect(
        0.5,
        -r,
        w as f32 - 0.5,
        h as f32 - 0.5,
        r,
        fill_top,
        fill_bot,
        bdr_top,
        bdr_bot,
        1.0,
    );

    // Centered sleek handle grip tinted with live latency color
    let grip_w = (scale_px(22, s).min((w - 14).max(12))) as f32;
    let grip_h = (2.2 * s).clamp(2.0, 4.0);
    let gx0 = (w as f32 - grip_w) * 0.5;
    let gy0 = (h as f32 - grip_h) * 0.5;
    let grip_col = latency_rgba(state.latency_level());
    canvas.fill_and_stroke_round_rect(
        gx0,
        gy0,
        gx0 + grip_w,
        gy0 + grip_h,
        grip_h * 0.5,
        grip_col,
        grip_col,
        None,
        None,
        0.0,
    );
}

#[cfg(windows)]
unsafe fn paint_integrated_titlebar_aa(
    canvas: &mut AaCanvas,
    mask_dc: HDC,
    mask_bits: *mut u32,
    w: i32,
    h: i32,
    state: &HudState,
    scale: f32,
) {
    let s = scale.clamp(1.0, 2.5);
    let dark = state.dark_mode;

    // Fluent Mica titlebar surface + crisp bottom hairline
    let bg = if dark {
        Rgba::new(22, 26, 35, 1.0)
    } else {
        Rgba::new(238, 241, 246, 1.0)
    };
    let bottom_border = if dark {
        Rgba::new(255, 255, 255, 0.08)
    } else {
        Rgba::new(15, 23, 42, 0.09)
    };
    let text_1 = if dark {
        Rgba::new(241, 245, 249, 0.98)
    } else {
        Rgba::new(20, 24, 31, 0.98)
    };
    let text_2 = if dark {
        Rgba::new(161, 172, 190, 0.94)
    } else {
        Rgba::new(75, 85, 99, 0.95)
    };
    let text_muted = if dark {
        Rgba::new(100, 116, 139, 0.75)
    } else {
        Rgba::new(148, 163, 184, 0.85)
    };
    let hover_bg = if dark {
        Rgba::new(255, 255, 255, 0.085)
    } else {
        Rgba::new(15, 23, 42, 0.06)
    };
    let div_col = if dark {
        Rgba::new(255, 255, 255, 0.11)
    } else {
        Rgba::new(15, 23, 42, 0.10)
    };
    let tab_active_bg = if dark {
        Rgba::new(35, 41, 56, 1.0)
    } else {
        Rgba::new(255, 255, 255, 1.0)
    };
    let tab_active_border = if dark {
        Some(Rgba::new(255, 255, 255, 0.10))
    } else {
        Some(Rgba::new(15, 23, 42, 0.08))
    };
    let accent_fg = if dark {
        Rgba::new(96, 165, 250, 1.0)
    } else {
        Rgba::new(37, 99, 235, 1.0)
    };
    let accent_bg = if dark {
        Rgba::new(59, 130, 246, 0.22)
    } else {
        Rgba::new(37, 99, 235, 0.11)
    };
    let danger_fg = if dark {
        Rgba::new(251, 113, 133, 0.96)
    } else {
        Rgba::new(225, 29, 72, 0.95)
    };
    let danger_hover_bg = Rgba::new(225, 29, 72, if dark { 0.22 } else { 0.11 });

    if state.is_maximized {
        canvas.fill_rect_solid(0, 0, w, h, bg);
    } else {
        let top_r = scale_px(8, s).min(h / 2) as f32;
        canvas.fill_and_stroke_round_rect(
            0.0,
            0.0,
            w as f32,
            (h as f32) + top_r,
            top_r,
            bg,
            bg,
            None,
            None,
            0.0,
        );
    }
    canvas.fill_rect_solid(0, h - 1, w, h, bottom_border);

    let layout = TitlebarLayout::compute(
        w,
        h,
        s,
        state.host_name.chars().count(),
        state.displays.len(),
        state.can_add_virtual,
        state.show_perf_hud,
    );

    let font_name: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
    let title_font = CreateFontW(
        -scale_px(12, s),
        0,
        0,
        0,
        FW_SEMIBOLD.0 as i32,
        0,
        0,
        0,
        0,
        0,
        0,
        4,
        0,
        windows::core::PCWSTR(font_name.as_ptr()),
    );
    let tab_font = CreateFontW(
        -scale_px(11, s),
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
        4,
        0,
        windows::core::PCWSTR(font_name.as_ptr()),
    );

    // 1. PrismDesk icon + Hostname
    canvas.draw_icon_prism(layout.icon_rect);
    let host_rc = RECT {
        left: layout.host_rect.0,
        top: layout.host_rect.1,
        right: layout.host_rect.2,
        bottom: layout.host_rect.3,
    };
    draw_aa_text(
        canvas,
        mask_dc,
        mask_bits,
        w,
        h,
        title_font,
        &state.host_name,
        host_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        text_1,
    );

    let div_pad_y = scale_px(11, s);
    if let Some(dx) = layout.left_div_x {
        canvas.draw_vertical_divider(dx, div_pad_y, h - div_pad_y, div_col);
    }

    let hovered = state.hovered_button;
    let tab_r = scale_px(7, s) as f32;

    // 2. Inline Display Switcher Tabs right inside Titlebar
    let total_displays = state.displays.len();
    if total_displays > 0 && layout.display_btn_count > 0 {
        if total_displays <= HUD_MAX_INLINE_DISPLAYS {
            for i in 0..layout.display_btn_count.min(total_displays) {
                let d = &state.displays[i];
                let rect = layout.btn_displays[i];
                let is_hov = hovered == Some(HudButton::DisplaySlot(i));
                if d.is_active {
                    canvas.fill_and_stroke_round_rect(
                        rect.0 as f32,
                        rect.1 as f32,
                        rect.2 as f32,
                        rect.3 as f32,
                        tab_r,
                        tab_active_bg,
                        tab_active_bg,
                        tab_active_border,
                        tab_active_border,
                        1.0,
                    );
                } else if is_hov {
                    canvas.fill_and_stroke_round_rect(
                        rect.0 as f32,
                        rect.1 as f32,
                        rect.2 as f32,
                        rect.3 as f32,
                        tab_r,
                        hover_bg,
                        hover_bg,
                        None,
                        None,
                        0.0,
                    );
                }
                let icon_cx = rect.0 as f32 + 14.0 * s;
                let icon_cy = (rect.1 + rect.3) as f32 * 0.5;
                canvas.draw_icon_monitor(
                    icon_cx,
                    icon_cy,
                    s * 0.85,
                    if d.is_active { accent_fg } else { text_2 },
                );
                let lbl = d.compact_tab_label(total_displays);
                let trc = RECT {
                    left: (icon_cx + 8.5 * s).round() as i32,
                    top: rect.1,
                    right: rect.2 - scale_px(5, s),
                    bottom: rect.3,
                };
                draw_aa_text(
                    canvas,
                    mask_dc,
                    mask_bits,
                    w,
                    h,
                    if d.is_active { title_font } else { tab_font },
                    &lbl,
                    trc,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    if d.is_active || is_hov { text_1 } else { text_2 },
                );
            }
        } else if let Some(active) = state.active_display() {
            let rect = layout.btn_displays[0];
            canvas.fill_and_stroke_round_rect(
                rect.0 as f32,
                rect.1 as f32,
                rect.2 as f32,
                rect.3 as f32,
                tab_r,
                tab_active_bg,
                tab_active_bg,
                tab_active_border,
                tab_active_border,
                1.0,
            );
            let icon_cx = rect.0 as f32 + 13.0 * s;
            let icon_cy = (rect.1 + rect.3) as f32 * 0.5;
            canvas.draw_icon_monitor(icon_cx, icon_cy, s * 0.85, accent_fg);
            let lbl = format!("{} · {}屏", active.compact_tab_label(total_displays), total_displays);
            let trc = RECT {
                left: (icon_cx + 8.0 * s).round() as i32,
                top: rect.1,
                right: rect.2 - scale_px(4, s),
                bottom: rect.3,
            };
            draw_aa_text(
                canvas,
                mask_dc,
                mask_bits,
                w,
                h,
                tab_font,
                &lbl,
                trc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                text_1,
            );
        }
    }

    // 3. Add Virtual Display (+) Button
    if let Some(add_r) = layout.btn_display_add {
        let is_hov = hovered == Some(HudButton::DisplayAdd);
        if is_hov {
            canvas.fill_and_stroke_round_rect(
                add_r.0 as f32,
                add_r.1 as f32,
                add_r.2 as f32,
                add_r.3 as f32,
                scale_px(6, s) as f32,
                hover_bg,
                hover_bg,
                None,
                None,
                0.0,
            );
        }
        let cx = (add_r.0 + add_r.2) as f32 * 0.5;
        let cy = (add_r.1 + add_r.3) as f32 * 0.5;
        canvas.draw_icon_plus(cx, cy, s * 0.9, if is_hov { text_1 } else { text_2 });
    }

    // 4. Right Metric Slot (dot + compact latency / feedback)
    let dot_r = (2.8 * s).clamp(2.5, 5.0);
    let metric_text = state.metric_slot_label();
    let est_metric_w = scale_px((metric_text.chars().count().min(40) as i32) * 7 + 8, s);
    let m_right = layout.metric_rect.2;
    let m_left = (m_right - est_metric_w).max(layout.metric_rect.0 + scale_px(12, s));
    let dot_cx = (m_left as f32 - dot_r - 5.0 * s).max(layout.metric_rect.0 as f32 + dot_r + 2.0);
    let dot_cy = h as f32 * 0.5;
    canvas.fill_circle(dot_cx, dot_cy, dot_r, latency_rgba(state.latency_level()));
    let metric_col = match &state.action_feedback {
        Some((_, true, _)) => danger_fg,
        Some((_, false, _)) => accent_fg,
        None => text_2,
    };
    let m_rc = RECT {
        left: m_left,
        top: 0,
        right: m_right,
        bottom: h,
    };
    draw_aa_text(
        canvas,
        mask_dc,
        mask_bits,
        w,
        h,
        tab_font,
        &metric_text,
        m_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        metric_col,
    );

    // 5. Right Icon Actions: Privacy / Fullscreen / More / Disconnect
    let btn_r = scale_px(7, s) as f32;

    // Privacy Shield
    let priv_r = layout.btn_privacy;
    let priv_hov = hovered == Some(HudButton::Privacy);
    if state.privacy_active {
        canvas.fill_and_stroke_round_rect(
            priv_r.0 as f32,
            priv_r.1 as f32,
            priv_r.2 as f32,
            priv_r.3 as f32,
            btn_r,
            accent_bg,
            accent_bg,
            None,
            None,
            0.0,
        );
    } else if priv_hov {
        canvas.fill_and_stroke_round_rect(
            priv_r.0 as f32,
            priv_r.1 as f32,
            priv_r.2 as f32,
            priv_r.3 as f32,
            btn_r,
            hover_bg,
            hover_bg,
            None,
            None,
            0.0,
        );
    }
    canvas.draw_icon_shield(
        (priv_r.0 + priv_r.2) as f32 * 0.5,
        (priv_r.1 + priv_r.3) as f32 * 0.5,
        s,
        if state.privacy_active {
            accent_fg
        } else if !state.privacy_supported {
            text_muted
        } else if priv_hov {
            text_1
        } else {
            text_2
        },
        state.privacy_active,
    );

    // Enter True Fullscreen
    let fs_r = layout.btn_fullscreen;
    let fs_hov = hovered == Some(HudButton::Fullscreen);
    if fs_hov {
        canvas.fill_and_stroke_round_rect(
            fs_r.0 as f32,
            fs_r.1 as f32,
            fs_r.2 as f32,
            fs_r.3 as f32,
            btn_r,
            hover_bg,
            hover_bg,
            None,
            None,
            0.0,
        );
    }
    canvas.draw_icon_fullscreen(
        (fs_r.0 + fs_r.2) as f32 * 0.5,
        (fs_r.1 + fs_r.3) as f32 * 0.5,
        s,
        if fs_hov { text_1 } else { text_2 },
        false,
    );

    // More Menu (`···`)
    let more_r = layout.btn_more;
    let more_hov = hovered == Some(HudButton::More) || state.menu_open;
    if more_hov {
        canvas.fill_and_stroke_round_rect(
            more_r.0 as f32,
            more_r.1 as f32,
            more_r.2 as f32,
            more_r.3 as f32,
            btn_r,
            hover_bg,
            hover_bg,
            None,
            None,
            0.0,
        );
    }
    canvas.draw_icon_more(
        (more_r.0 + more_r.2) as f32 * 0.5,
        (more_r.1 + more_r.3) as f32 * 0.5,
        s,
        if more_hov { text_1 } else { text_2 },
    );

    // Disconnect (`⏻`)
    let disc_r = layout.btn_disconnect;
    let disc_hov = hovered == Some(HudButton::Disconnect);
    if disc_hov {
        canvas.fill_and_stroke_round_rect(
            disc_r.0 as f32,
            disc_r.1 as f32,
            disc_r.2 as f32,
            disc_r.3 as f32,
            btn_r,
            danger_hover_bg,
            danger_hover_bg,
            None,
            None,
            0.0,
        );
    }
    canvas.draw_icon_power(
        (disc_r.0 + disc_r.2) as f32 * 0.5,
        (disc_r.1 + disc_r.3) as f32 * 0.5,
        s,
        danger_fg,
    );

    // 6. Divider + Native Window Controls (Min / Max / Close)
    canvas.draw_vertical_divider(layout.right_div_x, div_pad_y, h - div_pad_y, div_col);

    let win_r = scale_px(6, s) as f32;
    let min_r = layout.btn_win_min;
    let min_hov = hovered == Some(HudButton::WinMinimize);
    if min_hov {
        canvas.fill_and_stroke_round_rect(
            min_r.0 as f32,
            min_r.1 as f32,
            min_r.2 as f32,
            min_r.3 as f32,
            win_r,
            hover_bg,
            hover_bg,
            None,
            None,
            0.0,
        );
    }
    canvas.draw_icon_minimize(
        (min_r.0 + min_r.2) as f32 * 0.5,
        (min_r.1 + min_r.3) as f32 * 0.5,
        s,
        if min_hov { text_1 } else { text_2 },
    );

    let max_r = layout.btn_win_max;
    let max_hov = hovered == Some(HudButton::WinMaximize);
    if max_hov {
        canvas.fill_and_stroke_round_rect(
            max_r.0 as f32,
            max_r.1 as f32,
            max_r.2 as f32,
            max_r.3 as f32,
            win_r,
            hover_bg,
            hover_bg,
            None,
            None,
            0.0,
        );
    }
    canvas.draw_icon_maximize(
        (max_r.0 + max_r.2) as f32 * 0.5,
        (max_r.1 + max_r.3) as f32 * 0.5,
        s,
        if max_hov { text_1 } else { text_2 },
        state.is_maximized,
    );

    let close_r = layout.btn_win_close;
    let close_hov = hovered == Some(HudButton::WinClose);
    if close_hov {
        let red = Rgba::new(225, 29, 72, 1.0);
        canvas.fill_and_stroke_round_rect(
            close_r.0 as f32,
            close_r.1 as f32,
            close_r.2 as f32,
            close_r.3 as f32,
            win_r,
            red,
            red,
            None,
            None,
            0.0,
        );
    }
    canvas.draw_icon_close(
        (close_r.0 + close_r.2) as f32 * 0.5,
        (close_r.1 + close_r.3) as f32 * 0.5,
        s,
        if close_hov {
            Rgba::new(255, 255, 255, 1.0)
        } else {
            text_2
        },
    );

    let _ = DeleteObject(title_font);
    let _ = DeleteObject(tab_font);
}

#[cfg(windows)]
unsafe fn paint_expanded_pill_aa(
    canvas: &mut AaCanvas,
    mask_dc: HDC,
    mask_bits: *mut u32,
    w: i32,
    h: i32,
    state: &HudState,
    scale: f32,
) {
    let s = scale.clamp(1.0, 2.5);
    let dark = state.dark_mode;

    // Clean Light/Dark Frosted Glass capsule (no heavy dark borders or colored outlines)
    let pill_r = (h as f32 - 1.0) * 0.5;
    let (fill_top, fill_bot, rim_top, rim_bot) = if dark {
        (
            Rgba::new(30, 35, 46, 0.90),
            Rgba::new(22, 26, 36, 0.92),
            Some(Rgba::new(255, 255, 255, 0.14)),
            Some(Rgba::new(255, 255, 255, 0.08)),
        )
    } else {
        (
            Rgba::new(255, 255, 255, 0.94),
            Rgba::new(247, 249, 253, 0.96),
            Some(Rgba::new(15, 23, 42, 0.10)),
            Some(Rgba::new(15, 23, 42, 0.14)),
        )
    };
    canvas.fill_and_stroke_round_rect(
        0.5,
        0.5,
        w as f32 - 0.5,
        h as f32 - 0.5,
        pill_r,
        fill_top,
        fill_bot,
        rim_top,
        rim_bot,
        1.0,
    );

    let font_name: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
    let metric_font = CreateFontW(
        -scale_px(11, s),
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
        4,
        0,
        windows::core::PCWSTR(font_name.as_ptr()),
    );
    let btn_font = CreateFontW(
        -scale_px(10, s),
        0,
        0,
        0,
        FW_SEMIBOLD.0 as i32,
        0,
        0,
        0,
        0,
        0,
        0,
        4,
        0,
        windows::core::PCWSTR(font_name.as_ptr()),
    );

    let layout = HudLayout::compute_local_scaled_with_displays(w, h, s, state.displays.len());

    let text_1 = if dark {
        Rgba::new(241, 245, 249, 0.96)
    } else {
        Rgba::new(20, 24, 31, 0.96)
    };
    let text_2 = if dark {
        Rgba::new(203, 213, 225, 0.92)
    } else {
        Rgba::new(71, 85, 105, 0.94)
    };
    let text_muted = if dark {
        Rgba::new(100, 116, 139, 0.72)
    } else {
        Rgba::new(148, 163, 184, 0.8)
    };
    let hover_bg = if dark {
        Rgba::new(255, 255, 255, 0.11)
    } else {
        Rgba::new(15, 23, 42, 0.07)
    };
    let active_bg = if dark {
        Rgba::new(59, 130, 246, 0.24)
    } else {
        Rgba::new(37, 99, 235, 0.12)
    };
    let active_fg = if dark {
        Rgba::new(96, 165, 250, 1.0)
    } else {
        Rgba::new(37, 99, 235, 1.0)
    };
    let danger_fg = if dark {
        Rgba::new(251, 113, 133, 0.98)
    } else {
        Rgba::new(225, 29, 72, 0.96)
    };
    let danger_hover_bg = Rgba::new(225, 29, 72, if dark { 0.22 } else { 0.11 });

    // 1. Live latency dot + compact latency metric
    let dot_r = (2.8 * s).clamp(2.4, 5.5);
    let dot_cx = (scale_px(12, s) as f32).max(dot_r + 4.0);
    let dot_cy = h as f32 * 0.5;
    canvas.draw_glow_dot(dot_cx, dot_cy, dot_r, latency_rgba(state.latency_level()));

    let controls_left = layout.controls_left_edge();
    let text_left = (dot_cx + dot_r + 5.0 * s).round() as i32;
    let text_right = (controls_left - scale_px(8, s)).max(text_left + 16);
    let text_rect = RECT {
        left: text_left,
        top: 0,
        right: text_right,
        bottom: h,
    };
    let metric_col = match &state.action_feedback {
        Some((_, true, _)) => danger_fg,
        Some((_, false, _)) => active_fg,
        None => text_1,
    };
    draw_aa_text(
        canvas,
        mask_dc,
        mask_bits,
        w,
        h,
        metric_font,
        &state.metric_slot_label(),
        text_rect,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        metric_col,
    );

    // 2. Hairline dividers
    let div_pad_y = scale_px(7, s);
    let div_col = if dark {
        Rgba::new(255, 255, 255, 0.12)
    } else {
        Rgba::new(15, 23, 42, 0.10)
    };
    canvas.draw_vertical_divider(controls_left - scale_px(5, s), div_pad_y, h - div_pad_y, div_col);
    if layout.display_btn_count > 0 {
        canvas.draw_vertical_divider(
            layout.btn_fullscreen.0 - scale_px(5, s),
            div_pad_y,
            h - div_pad_y,
            div_col,
        );
    }

    let hovered = state.hovered_button;
    let btn_r = (scale_px(10, s) as f32).min((h as f32 - 6.0) * 0.5);

    // 3. Borderless inline display pills
    let total_displays = state.displays.len();
    if total_displays > 0 && layout.display_btn_count > 0 {
        let count = if total_displays <= HUD_MAX_INLINE_DISPLAYS {
            layout.display_btn_count.min(total_displays)
        } else {
            1
        };
        for i in 0..count {
            let rect = layout.btn_displays[i];
            let is_hov = hovered == Some(HudButton::DisplaySlot(i));
            let (lbl, is_active) = if total_displays <= HUD_MAX_INLINE_DISPLAYS {
                let d = &state.displays[i];
                (d.compact_tab_label(total_displays), d.is_active)
            } else if let Some(a) = state.active_display() {
                (format!("{}·{}屏", a.compact_tab_label(total_displays), total_displays), true)
            } else {
                ("显示器".to_string(), false)
            };
            if is_active {
                canvas.fill_and_stroke_round_rect(
                    rect.0 as f32,
                    rect.1 as f32,
                    rect.2 as f32,
                    rect.3 as f32,
                    btn_r,
                    active_bg,
                    active_bg,
                    None,
                    None,
                    0.0,
                );
            } else if is_hov {
                canvas.fill_and_stroke_round_rect(
                    rect.0 as f32,
                    rect.1 as f32,
                    rect.2 as f32,
                    rect.3 as f32,
                    btn_r,
                    hover_bg,
                    hover_bg,
                    None,
                    None,
                    0.0,
                );
            }
            let brect = RECT {
                left: rect.0,
                top: rect.1,
                right: rect.2,
                bottom: rect.3,
            };
            draw_aa_text(
                canvas,
                mask_dc,
                mask_bits,
                w,
                h,
                btn_font,
                &lbl,
                brect,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                if is_active {
                    active_fg
                } else if is_hov {
                    text_1
                } else {
                    text_2
                },
            );
        }
    }

    // 4. Clean Borderless Vector Icon Buttons (Fullscreen / Privacy / More / Disconnect)
    let fs_r = layout.btn_fullscreen;
    let fs_hov = hovered == Some(HudButton::Fullscreen);
    if fs_hov {
        canvas.fill_and_stroke_round_rect(
            fs_r.0 as f32,
            fs_r.1 as f32,
            fs_r.2 as f32,
            fs_r.3 as f32,
            btn_r,
            hover_bg,
            hover_bg,
            None,
            None,
            0.0,
        );
    }
    canvas.draw_icon_fullscreen(
        (fs_r.0 + fs_r.2) as f32 * 0.5,
        (fs_r.1 + fs_r.3) as f32 * 0.5,
        s * 0.9,
        if fs_hov { text_1 } else { text_2 },
        state.is_fullscreen,
    );

    let priv_r = layout.btn_privacy;
    let priv_hov = hovered == Some(HudButton::Privacy);
    if state.privacy_active {
        canvas.fill_and_stroke_round_rect(
            priv_r.0 as f32,
            priv_r.1 as f32,
            priv_r.2 as f32,
            priv_r.3 as f32,
            btn_r,
            active_bg,
            active_bg,
            None,
            None,
            0.0,
        );
    } else if priv_hov {
        canvas.fill_and_stroke_round_rect(
            priv_r.0 as f32,
            priv_r.1 as f32,
            priv_r.2 as f32,
            priv_r.3 as f32,
            btn_r,
            hover_bg,
            hover_bg,
            None,
            None,
            0.0,
        );
    }
    canvas.draw_icon_shield(
        (priv_r.0 + priv_r.2) as f32 * 0.5,
        (priv_r.1 + priv_r.3) as f32 * 0.5,
        s * 0.9,
        if state.privacy_active {
            active_fg
        } else if !state.privacy_supported {
            text_muted
        } else if priv_hov {
            text_1
        } else {
            text_2
        },
        state.privacy_active,
    );

    let is_pinned = state.mode == HudVisibilityMode::Pinned;
    let more_r = layout.btn_more;
    let more_hov = hovered == Some(HudButton::More) || state.menu_open;
    if is_pinned {
        canvas.fill_and_stroke_round_rect(
            more_r.0 as f32,
            more_r.1 as f32,
            more_r.2 as f32,
            more_r.3 as f32,
            btn_r,
            active_bg,
            active_bg,
            None,
            None,
            0.0,
        );
    } else if more_hov {
        canvas.fill_and_stroke_round_rect(
            more_r.0 as f32,
            more_r.1 as f32,
            more_r.2 as f32,
            more_r.3 as f32,
            btn_r,
            hover_bg,
            hover_bg,
            None,
            None,
            0.0,
        );
    }
    canvas.draw_icon_more(
        (more_r.0 + more_r.2) as f32 * 0.5,
        (more_r.1 + more_r.3) as f32 * 0.5,
        s * 0.9,
        if is_pinned {
            active_fg
        } else if more_hov {
            text_1
        } else {
            text_2
        },
    );

    let disc_r = layout.btn_disconnect;
    let disc_hov = hovered == Some(HudButton::Disconnect);
    if disc_hov {
        canvas.fill_and_stroke_round_rect(
            disc_r.0 as f32,
            disc_r.1 as f32,
            disc_r.2 as f32,
            disc_r.3 as f32,
            btn_r,
            danger_hover_bg,
            danger_hover_bg,
            None,
            None,
            0.0,
        );
    }
    canvas.draw_icon_power(
        (disc_r.0 + disc_r.2) as f32 * 0.5,
        (disc_r.1 + disc_r.3) as f32 * 0.5,
        s * 0.9,
        danger_fg,
    );

    let _ = DeleteObject(metric_font);
    let _ = DeleteObject(btn_font);
}

/// Measures the exact pixel dimensions `(width, height)` needed for the Fluent hover tooltip pill
/// containing `text` at the given DPI `scale`.
#[cfg(windows)]
pub unsafe fn measure_tooltip_size(text: &str, scale: f32) -> (i32, i32) {
    let s = scale.clamp(1.0, 2.5);
    let pad_x = scale_px(11, s);
    let pad_y = scale_px(6, s);
    let shadow_pad = scale_px(3, s);

    let screen_dc = GetDC(HWND(std::ptr::null_mut()));
    if screen_dc.is_invalid() {
        let est_w = scale_px((text.chars().count() as i32) * 11 + 24, s);
        return (est_w.max(scale_px(64, s)), scale_px(28, s) + shadow_pad * 2);
    }
    let font_name: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
    let font = CreateFontW(
        -scale_px(11, s),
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
        4,
        0,
        windows::core::PCWSTR(font_name.as_ptr()),
    );
    let old = SelectObject(screen_dc, font);
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut rc = RECT::default();
    DrawTextW(screen_dc, &mut wide, &mut rc, DT_CALCRECT | DT_SINGLELINE);
    SelectObject(screen_dc, old);
    let _ = DeleteObject(font);
    let _ = ReleaseDC(HWND(std::ptr::null_mut()), screen_dc);

    let tw = (rc.right - rc.left).max(scale_px(24, s));
    let th = (rc.bottom - rc.top).max(scale_px(14, s));
    (tw + pad_x * 2 + shadow_pad * 2, th + pad_y * 2 + shadow_pad * 2)
}

/// Paints the anti-aliased Fluent hover tooltip popup via `UpdateLayeredWindow`.
#[cfg(windows)]
pub unsafe fn paint_tooltip_window(
    hwnd: HWND,
    text: &str,
    dark_mode: bool,
    scale: f32,
    screen_x: i32,
    screen_y: i32,
    w: i32,
    h: i32,
) {
    if hwnd.0.is_null() || w <= 0 || h <= 0 || text.is_empty() {
        return;
    }
    let _ = ValidateRect(hwnd, None);
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if (ex & (WS_EX_LAYERED.0 as isize)) == 0 {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_LAYERED.0 as isize));
    }

    let s = scale.clamp(1.0, 2.5);
    let shadow_pad = scale_px(3, s) as f32;
    let rad = scale_px(7, s) as f32;
    let mut canvas = AaCanvas::new(w, h);

    // Subtle soft drop shadow behind the tooltip card
    let shadow_col = if dark_mode {
        Rgba::new(0, 0, 0, 0.32)
    } else {
        Rgba::new(15, 23, 42, 0.14)
    };
    canvas.fill_and_stroke_round_rect(
        shadow_pad,
        shadow_pad + 1.5 * s,
        w as f32 - shadow_pad,
        h as f32 - shadow_pad + 1.5 * s,
        rad + 1.0,
        shadow_col,
        shadow_col,
        None,
        None,
        0.0,
    );

    let (fill_top, fill_bot, bdr_top, bdr_bot, text_col) = if dark_mode {
        (
            Rgba::new(30, 36, 49, 0.97),
            Rgba::new(23, 28, 39, 0.98),
            Some(Rgba::new(255, 255, 255, 0.16)),
            Some(Rgba::new(255, 255, 255, 0.09)),
            Rgba::new(241, 245, 249, 0.98),
        )
    } else {
        (
            Rgba::new(255, 255, 255, 0.98),
            Rgba::new(248, 250, 252, 0.99),
            Some(Rgba::new(15, 23, 42, 0.13)),
            Some(Rgba::new(15, 23, 42, 0.16)),
            Rgba::new(20, 24, 31, 0.96),
        )
    };
    canvas.fill_and_stroke_round_rect(
        shadow_pad,
        shadow_pad,
        w as f32 - shadow_pad,
        h as f32 - shadow_pad,
        rad,
        fill_top,
        fill_bot,
        bdr_top,
        bdr_bot,
        1.0,
    );

    let screen_dc = GetDC(HWND(std::ptr::null_mut()));
    if screen_dc.is_invalid() {
        return;
    }
    let mem_dc = CreateCompatibleDC(screen_dc);
    let mask_dc = CreateCompatibleDC(screen_dc);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut out_bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let out_bmp = CreateDIBSection(
        screen_dc,
        &bmi,
        DIB_RGB_COLORS,
        &mut out_bits_ptr,
        None,
        0,
    );
    let mut mask_bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let mask_bmp = CreateDIBSection(
        screen_dc,
        &bmi,
        DIB_RGB_COLORS,
        &mut mask_bits_ptr,
        None,
        0,
    );

    if let (Ok(out_bmp), Ok(mask_bmp)) = (out_bmp, mask_bmp) {
        if !mem_dc.is_invalid()
            && !mask_dc.is_invalid()
            && !out_bits_ptr.is_null()
            && !mask_bits_ptr.is_null()
        {
            let old_out = SelectObject(mem_dc, out_bmp);
            let old_mask = SelectObject(mask_dc, mask_bmp);

            let font_name: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
            let font = CreateFontW(
                -scale_px(11, s),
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
                4,
                0,
                windows::core::PCWSTR(font_name.as_ptr()),
            );
            let inset = shadow_pad.round() as i32;
            let text_rc = RECT {
                left: inset,
                top: inset,
                right: w - inset,
                bottom: h - inset,
            };
            draw_aa_text(
                &mut canvas,
                mask_dc,
                mask_bits_ptr as *mut u32,
                w,
                h,
                font,
                text,
                text_rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                text_col,
            );
            let _ = DeleteObject(font);

            std::ptr::copy_nonoverlapping(
                canvas.pixels.as_ptr(),
                out_bits_ptr as *mut u32,
                canvas.pixels.len(),
            );

            let pt_dst = POINT {
                x: screen_x,
                y: screen_y,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let sz = SIZE { cx: w, cy: h };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                screen_dc,
                Some(&pt_dst),
                Some(&sz),
                mem_dc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );

            SelectObject(mem_dc, old_out);
            SelectObject(mask_dc, old_mask);
        }
        let _ = DeleteObject(out_bmp);
        let _ = DeleteObject(mask_bmp);
    }

    if !mask_dc.is_invalid() {
        let _ = DeleteDC(mask_dc);
    }
    if !mem_dc.is_invalid() {
        let _ = DeleteDC(mem_dc);
    }
    let _ = ReleaseDC(HWND(std::ptr::null_mut()), screen_dc);
}

/// Paints the anti-aliased connecting transition overlay (animated luminous orbital ring +
/// PrismDesk crystal emblem + live connection stage + animated progress track) via
/// `UpdateLayeredWindow`, compositing cleanly above the DXGI Flip-Discard swapchain and
/// fading out smoothly via `constant_alpha` once the first video frame arrives.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
pub unsafe fn paint_connecting_overlay_window(
    hwnd: HWND,
    state: &ConnectingOverlayState,
    now_ms: u64,
    constant_alpha: u8,
    scale: f32,
    screen_x: i32,
    screen_y: i32,
    w: i32,
    h: i32,
) {
    if hwnd.0.is_null() || w <= 0 || h <= 0 {
        return;
    }
    let _ = ValidateRect(hwnd, None);
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if (ex & (WS_EX_LAYERED.0 as isize)) == 0 {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | (WS_EX_LAYERED.0 as isize));
    }

    let s = scale.clamp(1.0, 2.5);
    let mut canvas = AaCanvas::new(w, h);
    let rad = scale_px(16, s) as f32;

    // Elevated obsidian glass card harmonizing with the #0B0E14 DXGI backdrop and fading cleanly over live video
    canvas.fill_and_stroke_round_rect(
        0.5,
        0.5,
        w as f32 - 0.5,
        h as f32 - 0.5,
        rad,
        Rgba::new(22, 28, 41, 0.94),
        Rgba::new(15, 19, 29, 0.96),
        Some(Rgba::new(148, 163, 184, 0.20)),
        Some(Rgba::new(148, 163, 184, 0.08)),
        1.0,
    );

    let cx = w as f32 * 0.5;
    let orb_cy = scale_px(54, s) as f32;
    let time_s = (now_ms as f32) * 0.001;
    let breathe = 0.5 + 0.5 * (time_s * 2.6).sin();

    // Soft breathing cobalt-cyan ambient aura behind the brand emblem
    canvas.draw_radial_glow(
        cx,
        orb_cy,
        44.0 * s,
        Rgba::new(56, 189, 248, 0.14 + 0.08 * breathe),
    );

    // Smooth rotating orbital comet ring
    let head_angle = (time_s * 3.8).rem_euclid(std::f32::consts::TAU) - std::f32::consts::FRAC_PI_2;
    let sweep = 3.55f32 + 0.35 * (time_s * 1.9).sin();
    canvas.draw_orbital_spinner(
        cx,
        orb_cy,
        24.5 * s,
        (2.4 * s).clamp(2.0, 4.5),
        head_angle,
        sweep,
        Rgba::new(148, 163, 184, 0.14),
        Rgba::new(59, 130, 246, 0.30),
        Rgba::new(96, 205, 255, 0.98),
    );

    // Centered PrismDesk crystal emblem inside the orbital ring
    let icon_sz = scale_px(28, s);
    let icon_x0 = (cx - (icon_sz as f32) * 0.5).round() as i32;
    let icon_y0 = (orb_cy - (icon_sz as f32) * 0.5).round() as i32;
    canvas.draw_icon_prism((icon_x0, icon_y0, icon_x0 + icon_sz, icon_y0 + icon_sz));

    // Animated sleek progress track + traveling light sheen
    let bar_w = (scale_px(224, s).min(w - scale_px(56, s))).max(scale_px(100, s)) as f32;
    let bar_h = (4.0 * s).clamp(3.0, 8.0);
    let bar_x0 = cx - bar_w * 0.5;
    let bar_y0 = (h - scale_px(44, s)) as f32;
    let bar_r = bar_h * 0.5;
    canvas.fill_and_stroke_round_rect(
        bar_x0,
        bar_y0,
        bar_x0 + bar_w,
        bar_y0 + bar_h,
        bar_r,
        Rgba::new(255, 255, 255, 0.09),
        Rgba::new(255, 255, 255, 0.09),
        None,
        None,
        0.0,
    );

    let fill_w = (bar_w * state.display_progress.clamp(0.06, 1.0)).max(bar_h * 2.0);
    canvas.fill_and_stroke_round_rect(
        bar_x0,
        bar_y0,
        bar_x0 + fill_w,
        bar_y0 + bar_h,
        bar_r,
        Rgba::new(59, 130, 246, 0.95),
        Rgba::new(56, 189, 248, 0.98),
        None,
        None,
        0.0,
    );

    // Subtle traveling shimmer highlight inside the filled progress bar
    if state.phase == LoadingPhase::Connecting && fill_w > 18.0 * s {
        let shimmer_phase = (time_s * 0.95).fract();
        let sh_w = (36.0 * s).min(fill_w * 0.55);
        let sh_cx = bar_x0 + shimmer_phase * fill_w;
        let sh_x0 = (sh_cx - sh_w * 0.5).max(bar_x0);
        let sh_x1 = (sh_cx + sh_w * 0.5).min(bar_x0 + fill_w);
        if sh_x1 > sh_x0 + 2.0 {
            canvas.fill_and_stroke_round_rect(
                sh_x0,
                bar_y0,
                sh_x1,
                bar_y0 + bar_h,
                bar_r,
                Rgba::new(224, 242, 254, 0.55),
                Rgba::new(186, 230, 253, 0.45),
                None,
                None,
                0.0,
            );
        }
    }

    let screen_dc = GetDC(HWND(std::ptr::null_mut()));
    if screen_dc.is_invalid() {
        return;
    }
    let mem_dc = CreateCompatibleDC(screen_dc);
    let mask_dc = CreateCompatibleDC(screen_dc);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut out_bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let out_bmp = CreateDIBSection(
        screen_dc,
        &bmi,
        DIB_RGB_COLORS,
        &mut out_bits_ptr,
        None,
        0,
    );
    let mut mask_bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let mask_bmp = CreateDIBSection(
        screen_dc,
        &bmi,
        DIB_RGB_COLORS,
        &mut mask_bits_ptr,
        None,
        0,
    );

    if let (Ok(out_bmp), Ok(mask_bmp)) = (out_bmp, mask_bmp) {
        if !mem_dc.is_invalid()
            && !mask_dc.is_invalid()
            && !out_bits_ptr.is_null()
            && !mask_bits_ptr.is_null()
        {
            let old_out = SelectObject(mem_dc, out_bmp);
            let old_mask = SelectObject(mask_dc, mask_bmp);

            let font_name: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
            let title_font = CreateFontW(
                -scale_px(15, s),
                0,
                0,
                0,
                FW_SEMIBOLD.0 as i32,
                0,
                0,
                0,
                0,
                0,
                0,
                4,
                0,
                windows::core::PCWSTR(font_name.as_ptr()),
            );
            let sub_font = CreateFontW(
                -scale_px(12, s),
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
                4,
                0,
                windows::core::PCWSTR(font_name.as_ptr()),
            );
            let hint_font = CreateFontW(
                -scale_px(10, s),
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
                4,
                0,
                windows::core::PCWSTR(font_name.as_ptr()),
            );

            let pad_x = scale_px(20, s);
            let title_text = if state.host_name.trim().is_empty() {
                "PrismDesk"
            } else {
                state.host_name.as_str()
            };
            let title_rc = RECT {
                left: pad_x,
                top: scale_px(90, s),
                right: w - pad_x,
                bottom: scale_px(114, s),
            };
            draw_aa_text(
                &mut canvas,
                mask_dc,
                mask_bits_ptr as *mut u32,
                w,
                h,
                title_font,
                title_text,
                title_rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                Rgba::new(248, 250, 252, 0.98),
            );

            let sub_rc = RECT {
                left: pad_x,
                top: scale_px(115, s),
                right: w - pad_x,
                bottom: scale_px(138, s),
            };
            draw_aa_text(
                &mut canvas,
                mask_dc,
                mask_bits_ptr as *mut u32,
                w,
                h,
                sub_font,
                &state.status_text,
                sub_rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                Rgba::new(148, 163, 184, 0.96),
            );

            let hint_rc = RECT {
                left: pad_x,
                top: h - scale_px(32, s),
                right: w - pad_x,
                bottom: h - scale_px(12, s),
            };
            draw_aa_text(
                &mut canvas,
                mask_dc,
                mask_bits_ptr as *mut u32,
                w,
                h,
                hint_font,
                "Ctrl+Alt+Shift+Q 可随时安全断开",
                hint_rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                Rgba::new(100, 116, 139, 0.86),
            );

            let _ = DeleteObject(title_font);
            let _ = DeleteObject(sub_font);
            let _ = DeleteObject(hint_font);

            std::ptr::copy_nonoverlapping(
                canvas.pixels.as_ptr(),
                out_bits_ptr as *mut u32,
                canvas.pixels.len(),
            );

            let pt_dst = POINT {
                x: screen_x,
                y: screen_y,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let sz = SIZE { cx: w, cy: h };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: constant_alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                screen_dc,
                Some(&pt_dst),
                Some(&sz),
                mem_dc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );

            SelectObject(mem_dc, old_out);
            SelectObject(mask_dc, old_mask);
        }
        let _ = DeleteObject(out_bmp);
        let _ = DeleteObject(mask_bmp);
    }

    if !mask_dc.is_invalid() {
        let _ = DeleteDC(mask_dc);
    }
    if !mem_dc.is_invalid() {
        let _ = DeleteDC(mem_dc);
    }
    let _ = ReleaseDC(HWND(std::ptr::null_mut()), screen_dc);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_state() -> HudState {
        HudState::new(
            "Workstation-Pro".to_string(),
            "HEVC 8-bit".to_string(),
            2560,
            1440,
            60,
            true,
            false,
        )
    }

    #[test]
    fn metric_is_ultra_compact_latency_only() {
        let mut state = sample_state();
        assert_eq!(state.format_compact_metric(), "--ms");
        assert_eq!(state.metric_slot_label(), "--ms");

        state.rtt_ms = Some(6);
        assert_eq!(state.format_compact_metric(), "6ms");
        assert_eq!(state.metric_slot_label(), "6ms");
        assert_eq!(state.latency_level(), LatencyLevel::Good);

        state.rtt_ms = Some(35);
        assert_eq!(state.latency_level(), LatencyLevel::Moderate);
        state.rtt_ms = Some(82);
        assert_eq!(state.latency_level(), LatencyLevel::Poor);
    }

    #[test]
    fn auto_hide_lifecycle_initial_peek_collapse_hover_and_leave() {
        let mut state = sample_state();
        assert_eq!(state.mode, HudVisibilityMode::AutoHide);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);

        // Still expanded before 2.5s
        let (vis_changed, _) = state.tick(2_000, false);
        assert!(!vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);

        // Collapses to slim pull-tab at 2.5s
        let (vis_changed, _) = state.tick(HUD_INITIAL_PEEK_MS, false);
        assert!(vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::CollapsedTab);

        // Moving pointer into top-center hotzone expands it again
        assert!(state.on_parent_mouse_move(true, 3_000));
        assert_eq!(state.visual_state(), HudVisualState::Expanded);

        // Hovering HUD pill pauses collapse indefinitely
        let (vis_c, hov_c) = state.on_hud_mouse_move(Some(HudButton::Fullscreen), 3_200);
        assert!(!vis_c);
        assert!(hov_c);
        let (vis_changed, _) = state.tick(10_000, true);
        assert!(!vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);

        // Leaving HUD schedules auto-collapse after 1.2s
        let (_, hov_c) = state.on_hud_mouse_leave(10_000);
        assert!(hov_c);
        assert_eq!(state.hovered_button, None);
        let (vis_changed, _) = state.tick(11_100, false);
        assert!(!vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);

        let (vis_changed, _) = state.tick(10_000 + HUD_LEAVE_COLLAPSE_MS, false);
        assert!(vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::CollapsedTab);
    }

    #[test]
    fn pin_and_context_menu_open_prevent_premature_collapse() {
        let mut state = sample_state();

        // Pin keeps pill expanded permanently
        assert_eq!(state.toggle_pin(500), HudVisibilityMode::Pinned);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);
        let (vis_changed, _) = state.tick(99_999, false);
        assert!(!vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);

        // Unpin back to AutoHide
        assert_eq!(state.toggle_pin(100_000), HudVisibilityMode::AutoHide);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);

        // Opening menu pauses auto-collapse even when cursor leaves HUD
        state.set_menu_open(true, 100_200);
        let (vis_changed, _) = state.tick(120_000, false);
        assert!(!vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);

        // Closing menu schedules auto-collapse after HUD_LEAVE_COLLAPSE_MS
        state.set_menu_open(false, 120_000);
        let (vis_changed, _) = state.tick(120_000 + HUD_LEAVE_COLLAPSE_MS, false);
        assert!(vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::CollapsedTab);
    }

    #[test]
    fn layout_hit_testing_covers_all_four_buttons_without_overlap() {
        let local = HudLayout::compute_local(HudLayout::PILL_WIDTH, HudLayout::PILL_HEIGHT);
        assert_eq!(local.pill_left, 0);
        assert_eq!(local.pill_right, HudLayout::PILL_WIDTH);
        assert_eq!(local.btn_disconnect.2, HudLayout::PILL_WIDTH - 7);

        let buttons = [
            (local.btn_fullscreen, HudButton::Fullscreen),
            (local.btn_privacy, HudButton::Privacy),
            (local.btn_more, HudButton::More),
            (local.btn_disconnect, HudButton::Disconnect),
        ];

        // Strictly increasing non-overlapping horizontal order & exact hit-test
        for pair in buttons.windows(2) {
            assert!(
                pair[0].0 .2 < pair[1].0 .0,
                "buttons {:?} and {:?} overlapped",
                pair[0].1,
                pair[1].1
            );
        }
        for (rect, expected) in buttons {
            let cx = (rect.0 + rect.2) / 2;
            let cy = (rect.1 + rect.3) / 2;
            assert_eq!(local.hit_test_button(cx, cy), Some(expected));
        }

        // Left latency slot is not a button
        assert_eq!(local.hit_test_button(30, 14), None);

        // Collapsed tab and hotzone geometry
        let tab = HudLayout::compute_tab_rect(1920, 1.0);
        assert_eq!(tab, (932, 0, 988, 7));
        assert!(HudLayout::is_in_top_hotzone(960, 4, 1920, 1.0));
        assert!(!HudLayout::is_in_top_hotzone(960, 28, 1920, 1.0));

        // High-DPI scaling (1.5x)
        let scaled = HudLayout::compute_scaled(2560, 1.5);
        assert_eq!(scaled.pill_right - scaled.pill_left, 372);
        assert_eq!(scaled.pill_bottom - scaled.pill_top, 42);
    }

    #[test]
    fn privacy_and_action_feedback_badges_update_and_expire_cleanly() {
        let mut state = sample_state();
        state.rtt_ms = Some(8);
        assert!(!state.privacy_active);
        assert!(state.privacy_supported);
        assert_eq!(state.privacy_button_label(), "未防窥");

        // Enable privacy with brief badge feedback
        state.hovered = true;
        state.apply_privacy_state(true, true, 1_000);
        assert!(state.privacy_active);
        assert_eq!(state.privacy_button_label(), "防窥开");

        let (_, repaint) = state.tick(1_000 + HUD_FEEDBACK_MS + 1, true);
        assert!(repaint);
        assert!(state.privacy_feedback.is_none());
        assert_eq!(state.privacy_button_label(), "防窥中");

        // Legacy 404 host flips privacy_supported = false and shows "不支持"
        state.mark_privacy_unsupported(true, 5_000);
        assert!(!state.privacy_supported);
        assert_eq!(state.privacy_button_label(), "不支持");
        let (_, repaint) = state.tick(5_000 + HUD_FEEDBACK_MS + 1, true);
        assert!(repaint);
        assert_eq!(state.privacy_button_label(), "未防窥");

        // Action feedback ("已锁屏") overrides left metric slot briefly then restores "8ms"
        state.set_action_feedback("已锁屏", false, 10_000);
        assert_eq!(state.metric_slot_label(), "已锁屏");
        let (_, repaint) = state.tick(10_000 + HUD_FEEDBACK_MS + 1, true);
        assert!(repaint);
        assert_eq!(state.metric_slot_label(), "8ms");

        // Peek for feedback expands collapsed AutoHide pill then auto-collapses
        state.hovered = false;
        state.expanded = false;
        assert_eq!(state.visual_state(), HudVisualState::CollapsedTab);
        state.peek_for_feedback(20_000);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);
        let (vis_changed, _) = state.tick(20_000 + HUD_FEEDBACK_MS, false);
        assert!(vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::CollapsedTab);
    }

    #[test]
    fn perf_hud_toggle_formatting_and_dpi_scale_math() {
        let mut state = sample_state();
        state.rtt_ms = Some(6);
        state.live_fps = 119.6;
        state.host_processing_ms = 2.1;
        state.decode_ms = 1.1;
        state.render_ms = 0.6;
        state.received_bitrate_kbps = 45_200;
        state.pending_frames = 0;

        assert!(state.toggle_perf_hud(1_000));
        assert_eq!(state.visual_state(), HudVisualState::Expanded);
        let label = state.metric_slot_label();
        assert!(label.contains("6ms"), "expected rtt in perf label: {label}");
        assert!(label.contains("120fps"), "expected fps in perf label: {label}");
        assert!(label.contains("Q:0"), "expected queue depth in perf label: {label}");

        let perf_layout = HudLayout::compute_scaled_with_perf(2560, 1.0, true);
        assert_eq!(
            perf_layout.pill_right - perf_layout.pill_left,
            HudLayout::PERF_PILL_WIDTH
        );

        assert!((dpi_to_scale(96) - 1.0).abs() < 1e-5);
        assert!((dpi_to_scale(144) - 1.5).abs() < 1e-5);
        assert!((dpi_to_scale(192) - 2.0).abs() < 1e-5);
        assert!((dpi_to_scale(0) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn hud_paint_signature_suppresses_redundant_repaints_and_tracks_popup_screen_coords() {
        let mut state = sample_state();
        state.rtt_ms = Some(6);
        state.expanded = false; // CollapsedTab

        // Collapsed pull-tab only changes color on LatencyLevel tier transitions (<25ms stays Good)
        let sig_good_6 = HudPaintSignature::from_state(&state);
        state.rtt_ms = Some(12);
        let sig_good_12 = HudPaintSignature::from_state(&state);
        assert_eq!(
            sig_good_6, sig_good_12,
            "collapsed pull-tab must NOT repaint on 500ms timer ticks within the same LatencyLevel"
        );

        state.rtt_ms = Some(40); // Moderate tier -> dot/grip color changes -> must repaint
        let sig_mod_40 = HudPaintSignature::from_state(&state);
        assert_ne!(sig_good_12, sig_mod_40);

        // Expanded pill repaints when displayed RTT text changes, not when identical
        state.expanded = true;
        let sig_exp_40 = HudPaintSignature::from_state(&state);
        let sig_exp_40_again = HudPaintSignature::from_state(&state);
        assert_eq!(sig_exp_40, sig_exp_40_again);
        state.rtt_ms = Some(41);
        assert_ne!(sig_exp_40, HudPaintSignature::from_state(&state));

        // Screen-space owned-popup placement offsets cleanly from parent client origin
        let (sx, sy, sw, sh) =
            compute_hud_screen_rect(100, 50, 1920, HudVisualState::Expanded, 1.0, false);
        assert_eq!(sw, HudLayout::PILL_WIDTH);
        assert_eq!(sh, HudLayout::PILL_HEIGHT);
        assert_eq!(sx, 100 + (1920 - HudLayout::PILL_WIDTH) / 2);
        assert_eq!(sy, 50 + HudLayout::TOP_MARGIN);

        let (tx, ty, tw, th) =
            compute_hud_screen_rect(100, 50, 1920, HudVisualState::CollapsedTab, 1.0, false);
        assert_eq!(tw, HudLayout::TAB_WIDTH);
        assert_eq!(th, HudLayout::TAB_HEIGHT);
        assert_eq!(tx, 100 + (1920 - HudLayout::TAB_WIDTH) / 2);
        assert_eq!(ty, 50);
    }

    #[test]
    fn multi_display_switcher_layout_labels_and_signature_work() {
        let phys = HudDisplayItem {
            index: 1,
            output_name: r"\\.\DISPLAY1".to_string(),
            monitor_name: "DELL U2414H".to_string(),
            width: 1920,
            height: 1080,
            left: -1920,
            top: 0,
            is_virtual: false,
            is_primary: false,
            is_active: false,
            is_removable_virtual: false,
        };
        let virt = HudDisplayItem {
            index: 2,
            output_name: r"\\.\DISPLAY28".to_string(),
            monitor_name: "PrismDesk2K".to_string(),
            width: 2560,
            height: 1440,
            left: 0,
            top: 0,
            is_virtual: true,
            is_primary: true,
            is_active: true,
            is_removable_virtual: false,
        };

        assert_eq!(phys.compact_tab_label(1), "物理屏");
        assert_eq!(virt.compact_tab_label(1), "虚拟屏");
        assert_eq!(phys.compact_tab_label(2), "物理1");
        assert_eq!(virt.compact_tab_label(2), "虚拟2");
        assert_eq!(
            phys.detailed_menu_label(),
            "屏1 · 物理屏 · DELL U2414H (1920×1080 · 左侧)"
        );
        assert_eq!(
            virt.detailed_menu_label(),
            "屏2 · 虚拟屏 · PrismDesk2K (2560×1440 · 主屏)"
        );
        assert_eq!(virt.window_title_badge(), "虚拟屏 · PrismDesk2K 2560×1440");

        // 2-display inline switcher layout: non-overlapping tabs + exact hit testing
        let w2 = HudLayout::PILL_WIDTH + display_strip_extra_logical_width(2);
        let l2 = HudLayout::compute_local_scaled_with_displays(w2, HudLayout::PILL_HEIGHT, 1.0, 2);
        assert_eq!(l2.display_btn_count, 2);
        assert!(l2.btn_displays[0].2 < l2.btn_displays[1].0);
        assert!(l2.btn_displays[1].2 < l2.btn_fullscreen.0);
        let c0x = (l2.btn_displays[0].0 + l2.btn_displays[0].2) / 2;
        let c0y = (l2.btn_displays[0].1 + l2.btn_displays[0].3) / 2;
        let c1x = (l2.btn_displays[1].0 + l2.btn_displays[1].2) / 2;
        let c1y = (l2.btn_displays[1].1 + l2.btn_displays[1].3) / 2;
        assert_eq!(l2.hit_test_button(c0x, c0y), Some(HudButton::DisplaySlot(0)));
        assert_eq!(l2.hit_test_button(c1x, c1y), Some(HudButton::DisplaySlot(1)));

        // Paint signature changes when active display switches between virtual and physical
        let mut state = sample_state();
        state.set_displays(vec![phys.clone(), virt.clone()]);
        let sig_virt = HudPaintSignature::from_state(&state);
        assert_eq!(sig_virt.active_display_virtual, Some(true));

        let mut phys_active = phys;
        let mut virt_inactive = virt;
        phys_active.is_active = true;
        virt_inactive.is_active = false;
        state.set_displays(vec![phys_active, virt_inactive]);
        let sig_phys = HudPaintSignature::from_state(&state);
        assert_eq!(sig_phys.active_display_virtual, Some(false));
        assert_ne!(sig_virt, sig_phys);
    }

    #[test]
    fn integrated_titlebar_layout_hit_tests_displays_and_window_controls() {
        let tb = TitlebarLayout::compute(1280, TITLEBAR_HEIGHT, 1.0, 8, 2, true, false);
        assert_eq!(tb.display_btn_count, 2);
        assert!(tb.btn_display_add.is_some());
        assert!(tb.btn_displays[0].2 < tb.btn_displays[1].0);
        assert!(tb.btn_displays[1].2 < tb.btn_display_add.unwrap().0);
        assert!(tb.btn_privacy.2 < tb.btn_fullscreen.0);
        assert!(tb.btn_fullscreen.2 < tb.btn_more.0);
        assert!(tb.btn_more.2 < tb.btn_disconnect.0);
        assert!(tb.btn_disconnect.2 < tb.btn_win_min.0);
        assert!(tb.btn_win_min.2 < tb.btn_win_max.0);
        assert!(tb.btn_win_max.2 < tb.btn_win_close.0);

        let check = |r: (i32, i32, i32, i32), expected: HudButton| {
            assert_eq!(tb.hit_test((r.0 + r.2) / 2, (r.1 + r.3) / 2), Some(expected));
        };
        check(tb.btn_displays[0], HudButton::DisplaySlot(0));
        check(tb.btn_displays[1], HudButton::DisplaySlot(1));
        check(tb.btn_display_add.unwrap(), HudButton::DisplayAdd);
        check(tb.btn_privacy, HudButton::Privacy);
        check(tb.btn_fullscreen, HudButton::Fullscreen);
        check(tb.btn_more, HudButton::More);
        check(tb.btn_disconnect, HudButton::Disconnect);
        check(tb.btn_win_min, HudButton::WinMinimize);
        check(tb.btn_win_max, HudButton::WinMaximize);
        check(tb.btn_win_close, HudButton::WinClose);
        // Empty draggable caption gap returns None
        assert_eq!(tb.hit_test(600, TITLEBAR_HEIGHT / 2), None);

        // button_rect matches every hit-testable button
        assert_eq!(tb.button_rect(HudButton::Privacy), Some(tb.btn_privacy));
        assert_eq!(tb.button_rect(HudButton::Fullscreen), Some(tb.btn_fullscreen));
        assert_eq!(tb.button_rect(HudButton::More), Some(tb.btn_more));
        assert_eq!(tb.button_rect(HudButton::Disconnect), Some(tb.btn_disconnect));
        assert_eq!(tb.button_rect(HudButton::WinMinimize), Some(tb.btn_win_min));
        assert_eq!(tb.button_rect(HudButton::WinMaximize), Some(tb.btn_win_max));
        assert_eq!(tb.button_rect(HudButton::WinClose), Some(tb.btn_win_close));
        assert_eq!(tb.button_rect(HudButton::DisplayAdd), tb.btn_display_add);
    }

    #[test]
    fn tooltip_copy_state_machine_and_screen_clamping_work_for_all_buttons() {
        let mut state = sample_state();
        state.is_fullscreen = false;
        state.is_maximized = true;
        state.set_displays(vec![
            HudDisplayItem {
                index: 1,
                output_name: r"\\.\DISPLAY1".to_string(),
                monitor_name: "Primary".to_string(),
                width: 2560,
                height: 1440,
                left: 0,
                top: 0,
                is_virtual: true,
                is_primary: true,
                is_active: true,
                is_removable_virtual: false,
            },
            HudDisplayItem {
                index: 2,
                output_name: r"\\.\DISPLAY2".to_string(),
                monitor_name: "Side".to_string(),
                width: 1920,
                height: 1080,
                left: 2560,
                top: 0,
                is_virtual: false,
                is_primary: false,
                is_active: false,
                is_removable_virtual: false,
            },
        ]);

        assert!(state.tooltip_for_button(HudButton::Privacy).contains("隐私防窥"));
        assert!(state.tooltip_for_button(HudButton::Fullscreen).contains("进入全屏"));
        assert!(state.tooltip_for_button(HudButton::More).contains("更多操作"));
        assert!(state
            .tooltip_for_button(HudButton::Disconnect)
            .contains("不关闭远端电脑"));
        assert!(state.tooltip_for_button(HudButton::WinMinimize).contains("最小化"));
        assert!(state.tooltip_for_button(HudButton::WinMaximize).contains("还原"));
        assert!(state.tooltip_for_button(HudButton::WinClose).contains("关闭窗口"));
        assert!(state.tooltip_for_button(HudButton::DisplayAdd).contains("虚拟扩展屏"));
        assert!(state.tooltip_for_button(HudButton::DisplaySlot(0)).contains("当前"));
        assert!(state.tooltip_for_button(HudButton::DisplaySlot(1)).contains("切换至"));

        state.privacy_active = true;
        assert!(state.tooltip_for_button(HudButton::Privacy).contains("关闭隐私防窥"));
        state.privacy_supported = false;
        assert!(state.tooltip_for_button(HudButton::Privacy).contains("不支持"));
        state.is_fullscreen = true;
        assert!(state.tooltip_for_button(HudButton::Fullscreen).contains("退出全屏"));

        // Hover delay + instant adjacent button switching + hide on leave/menu
        let mut tip = HudTooltipState::default();
        assert!(!tip.on_hover_change(Some(HudButton::Privacy), false, 1_000));
        assert_eq!(tip.active_button(), None);
        assert!(!tip.tick(1_000 + HUD_TOOLTIP_DELAY_MS - 10, false));
        assert!(tip.tick(1_000 + HUD_TOOLTIP_DELAY_MS, false));
        assert_eq!(tip.active_button(), Some(HudButton::Privacy));

        // Sliding to adjacent button switches instantaneously
        assert!(tip.on_hover_change(Some(HudButton::Disconnect), false, 1_400));
        assert_eq!(tip.active_button(), Some(HudButton::Disconnect));

        // Opening menu hides immediately
        assert!(tip.tick(1_500, true));
        assert_eq!(tip.active_button(), None);

        // Screen clamping keeps rightmost WinClose tooltip inside monitor right edge
        let (tx, ty, tw, th) = compute_tooltip_screen_rect(
            (1880, 4, 1916, 32),
            240,
            32,
            (0, 0, 1920, 1040),
            1.0,
        );
        assert!(tx + tw <= 1920 - 8, "tooltip clipped right edge: x={tx}, w={tw}");
        assert!(ty >= 32, "tooltip should appear below titlebar button: y={ty}");
        assert_eq!(th, 32);
    }

    #[test]
    fn connecting_overlay_advances_monotonically_and_fades_out_smoothly() {
        let mut ov = ConnectingOverlayState::new("Workstation-Pro");
        assert_eq!(ov.phase, LoadingPhase::Connecting);
        let (a0, done0) = ov.tick(100);
        assert_eq!(a0, 255);
        assert!(!done0);

        let (p_rtsp, lbl_rtsp) = stage_progress_and_label(4);
        assert!(lbl_rtsp.contains("RTSP"));
        ov.set_stage(p_rtsp, lbl_rtsp);
        assert!((ov.target_progress - p_rtsp).abs() < 1e-4);

        // Regression guard: lower stage progress must never move target backwards
        ov.set_stage(0.15, "回退阶段");
        assert!(ov.target_progress >= p_rtsp);

        // First frame triggers smooth fade-out from 255 -> 0 over LOADING_FADE_OUT_MS
        ov.begin_fade_out(2_000);
        assert_eq!(ov.phase, LoadingPhase::FadingOut { started_at_ms: 2_000 });
        let (a_start, done_start) = ov.tick(2_000);
        assert_eq!(a_start, 255);
        assert!(!done_start);

        let (a_mid, done_mid) = ov.tick(2_000 + LOADING_FADE_OUT_MS / 2);
        assert!(a_mid > 0 && a_mid < 255, "expected intermediate fade alpha, got {a_mid}");
        assert!(!done_mid);

        let (a_end, done_end) = ov.tick(2_000 + LOADING_FADE_OUT_MS);
        assert_eq!(a_end, 0);
        assert!(done_end);
        assert_eq!(ov.phase, LoadingPhase::Finished);

        // Centered loading card geometry fits within client rect
        let (lx, ly, lw, lh) = compute_loading_overlay_screen_rect(100, 38, 1920, 1042, 1.0);
        assert_eq!(lw, LOADING_CARD_LOGICAL_W);
        assert_eq!(lh, LOADING_CARD_LOGICAL_H);
        assert_eq!(lx, 100 + (1920 - LOADING_CARD_LOGICAL_W) / 2);
        assert_eq!(ly, 38 + (1042 - LOADING_CARD_LOGICAL_H) / 2);
    }
}
