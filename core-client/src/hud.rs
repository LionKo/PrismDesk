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
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, DT_CENTER,
    DT_LEFT, DT_SINGLELINE, DT_VCENTER, FW_MEDIUM, FW_SEMIBOLD, HDC, HFONT, LOGPIXELSX,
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HudPaintSignature {
    pub visual: HudVisualState,
    pub latency_level: LatencyLevel,
    pub active_display_virtual: Option<bool>,
    pub expanded_detail: Option<HudExpandedPaintSignature>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HudExpandedPaintSignature {
    pub metric_label: String,
    pub action_feedback_error: Option<bool>,
    pub displays_sig: Vec<(usize, bool, bool)>,
    pub privacy_label: String,
    pub privacy_active: bool,
    pub privacy_supported: bool,
    pub is_fullscreen: bool,
    pub is_pinned: bool,
    pub menu_open: bool,
    pub show_perf_hud: bool,
    pub hovered_button: Option<HudButton>,
}

impl HudPaintSignature {
    pub fn from_state(state: &HudState) -> Self {
        let visual = state.visual_state();
        let latency_level = state.latency_level();
        let active_display_virtual = state.active_display().map(|d| d.is_virtual);
        let expanded_detail = match visual {
            HudVisualState::CollapsedTab => None,
            HudVisualState::Expanded => Some(HudExpandedPaintSignature {
                metric_label: state.metric_slot_label(),
                action_feedback_error: state.action_feedback.as_ref().map(|(_, is_err, _)| *is_err),
                displays_sig: state
                    .displays
                    .iter()
                    .map(|d| (d.index, d.is_virtual, d.is_active))
                    .collect(),
                privacy_label: state.privacy_button_label().to_string(),
                privacy_active: state.privacy_active,
                privacy_supported: state.privacy_supported,
                is_fullscreen: state.is_fullscreen,
                is_pinned: state.mode == HudVisibilityMode::Pinned,
                menu_open: state.menu_open,
                show_perf_hud: state.show_perf_hud,
                hovered_button: state.hovered_button,
            }),
        };
        Self {
            visual,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudButton {
    DisplaySlot(usize),
    Fullscreen,
    Privacy,
    More,
    Disconnect,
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
}

fn point_in_rect(x: i32, y: i32, r: (i32, i32, i32, i32)) -> bool {
    x >= r.0 && x <= r.2 && y >= r.1 && y <= r.3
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

    // Flush top edge: start slightly negative so only the bottom corners smoothly curve
    canvas.fill_and_stroke_round_rect(
        0.5,
        -r,
        w as f32 - 0.5,
        h as f32 - 0.5,
        r,
        Rgba::new(15, 19, 28, 0.86),
        Rgba::new(11, 14, 21, 0.90),
        Some(Rgba::new(255, 255, 255, 0.08)),
        Some(Rgba::new(255, 255, 255, 0.16)),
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

    // Subtle side indicator dot on collapsed tab: Cyan = Virtual Display, Amber = Physical Display
    if let Some(active_disp) = state.active_display() {
        let disp_col = if active_disp.is_virtual {
            Rgba::new(34, 211, 238, 0.95)
        } else {
            Rgba::new(251, 191, 36, 0.95)
        };
        let d_rad = (1.6 * s).clamp(1.4, 3.0);
        let cx = (gx0 - d_rad - 4.0 * s).max(5.0 * s);
        let cy = h as f32 * 0.5;
        canvas.fill_circle(cx, cy, d_rad, disp_col);
    }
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

    // Frosted dark glass capsule with subtle vertical luminance gradient & hairline glass rim
    let pill_r = (h as f32 - 1.0) * 0.5;
    canvas.fill_and_stroke_round_rect(
        0.5,
        0.5,
        w as f32 - 0.5,
        h as f32 - 0.5,
        pill_r,
        Rgba::new(22, 27, 38, 0.91),
        Rgba::new(13, 16, 24, 0.93),
        Some(Rgba::new(255, 255, 255, 0.17)),
        Some(Rgba::new(255, 255, 255, 0.06)),
        1.0,
    );

    let font_name: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
    // ANTIALIASED_QUALITY (4) gives clean grayscale coverage ideal for per-pixel alpha compositing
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
        -scale_px(11, s),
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

    // 1. Live latency indicator dot with soft glow halo
    let dot_r = (3.0 * s).clamp(2.6, 6.0);
    let dot_cx = (scale_px(12, s) as f32).max(dot_r + 4.0);
    let dot_cy = h as f32 * 0.5;
    canvas.draw_glow_dot(dot_cx, dot_cy, dot_r, latency_rgba(state.latency_level()));

    // 2. Concise latency (`6ms`) or transient action feedback (`已锁屏` / `关机中`)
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
        Some((_, true, _)) => Rgba::new(253, 164, 175, 1.0), // soft rose
        Some((_, false, _)) => Rgba::new(103, 232, 249, 1.0), // crisp cyan
        None => Rgba::new(241, 245, 249, 0.96),               // crisp slate-100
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

    // 3. Subtle hairline vertical dividers separating [metric] | [displays] | [actions]
    let div_pad_y = scale_px(7, s);
    let div_col = Rgba::new(255, 255, 255, 0.11);
    canvas.draw_vertical_divider(controls_left - scale_px(5, s), div_pad_y, h - div_pad_y, div_col);
    if layout.display_btn_count > 0 {
        canvas.draw_vertical_divider(
            layout.btn_fullscreen.0 - scale_px(5, s),
            div_pad_y,
            h - div_pad_y,
            div_col,
        );
    }

    // 4. Modern borderless / frosted-tint pill controls
    let btn_r = (scale_px(7, s) as f32).min((h as f32 - 8.0) * 0.5);
    let text_primary = Rgba::new(248, 250, 252, 0.98);
    let text_secondary = Rgba::new(210, 219, 232, 0.92);
    let text_muted = Rgba::new(136, 148, 168, 0.78);

    let ghost_idle_bg = Rgba::new(255, 255, 255, 0.035);
    let ghost_hover_bg = Rgba::new(255, 255, 255, 0.125);
    let ghost_hover_border = Some(Rgba::new(255, 255, 255, 0.14));

    let draw_btn = |canvas: &mut AaCanvas,
                    rect: (i32, i32, i32, i32),
                    label: &str,
                    fill: Rgba,
                    outline: Option<Rgba>,
                    fg: Rgba| {
        canvas.fill_and_stroke_round_rect(
            rect.0 as f32,
            rect.1 as f32,
            rect.2 as f32,
            rect.3 as f32,
            btn_r,
            fill,
            fill,
            outline,
            outline,
            1.0,
        );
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
            label,
            brect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            fg,
        );
    };

    let draw_display_btn = |canvas: &mut AaCanvas,
                            rect: (i32, i32, i32, i32),
                            label: &str,
                            is_virtual: bool,
                            is_active: bool,
                            is_hov: bool| {
        let (fill, outline, fg, dot_col) = if is_active {
            if is_virtual {
                (
                    Rgba::new(34, 211, 238, if is_hov { 0.24 } else { 0.16 }),
                    Some(Rgba::new(34, 211, 238, 0.44)),
                    Rgba::new(207, 250, 254, 0.98),
                    Rgba::new(34, 211, 238, 1.0),
                )
            } else {
                (
                    Rgba::new(245, 158, 11, if is_hov { 0.24 } else { 0.16 }),
                    Some(Rgba::new(251, 191, 36, 0.44)),
                    Rgba::new(254, 243, 199, 0.98),
                    Rgba::new(251, 191, 36, 1.0),
                )
            }
        } else {
            (
                if is_hov { ghost_hover_bg } else { ghost_idle_bg },
                if is_hov {
                    Some(if is_virtual {
                        Rgba::new(34, 211, 238, 0.35)
                    } else {
                        Rgba::new(251, 191, 36, 0.35)
                    })
                } else {
                    None
                },
                if is_hov { text_primary } else { text_secondary },
                if is_virtual {
                    Rgba::new(34, 211, 238, 0.55)
                } else {
                    Rgba::new(251, 191, 36, 0.55)
                },
            )
        };

        canvas.fill_and_stroke_round_rect(
            rect.0 as f32,
            rect.1 as f32,
            rect.2 as f32,
            rect.3 as f32,
            btn_r,
            fill,
            fill,
            outline,
            outline,
            1.0,
        );

        let d_rad = (if is_active { 2.3 } else { 1.8 } * s).clamp(1.7, 4.5);
        let d_cx = rect.0 as f32 + 6.5 * s;
        let d_cy = (rect.1 + rect.3) as f32 * 0.5;
        canvas.fill_circle(d_cx, d_cy, d_rad, dot_col);

        let brect = RECT {
            left: (d_cx + d_rad + 2.0 * s).round() as i32,
            top: rect.1,
            right: rect.2 - scale_px(3, s),
            bottom: rect.3,
        };
        draw_aa_text(
            canvas,
            mask_dc,
            mask_bits,
            w,
            h,
            btn_font,
            label,
            brect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            fg,
        );
    };

    let hovered = state.hovered_button;

    // Inline display switcher pills
    let total_displays = state.displays.len();
    if total_displays > 0 && layout.display_btn_count > 0 {
        if total_displays <= HUD_MAX_INLINE_DISPLAYS {
            for i in 0..layout.display_btn_count.min(total_displays) {
                let d = &state.displays[i];
                let lbl = d.compact_tab_label(total_displays);
                draw_display_btn(
                    canvas,
                    layout.btn_displays[i],
                    &lbl,
                    d.is_virtual,
                    d.is_active,
                    hovered == Some(HudButton::DisplaySlot(i)),
                );
            }
        } else if let Some(active) = state.active_display() {
            let lbl = format!(
                "{} · {}屏▾",
                active.compact_tab_label(total_displays),
                total_displays
            );
            draw_display_btn(
                canvas,
                layout.btn_displays[0],
                &lbl,
                active.is_virtual,
                true,
                hovered == Some(HudButton::DisplaySlot(0)),
            );
        }
    }

    // Fullscreen / Windowed
    let fs_label = if state.is_fullscreen { "窗口" } else { "全屏" };
    let fs_hov = hovered == Some(HudButton::Fullscreen);
    draw_btn(
        canvas,
        layout.btn_fullscreen,
        fs_label,
        if fs_hov { ghost_hover_bg } else { ghost_idle_bg },
        if fs_hov { ghost_hover_border } else { None },
        if fs_hov { text_primary } else { text_secondary },
    );

    // Remote Privacy toggle
    let priv_hov = hovered == Some(HudButton::Privacy);
    let (priv_fill, priv_outline, priv_fg) = if state.privacy_active {
        (
            Rgba::new(16, 185, 129, if priv_hov { 0.28 } else { 0.19 }),
            Some(Rgba::new(52, 211, 153, 0.48)),
            Rgba::new(167, 243, 208, 0.98),
        )
    } else if !state.privacy_supported {
        (
            if priv_hov { ghost_hover_bg } else { ghost_idle_bg },
            None,
            text_muted,
        )
    } else {
        (
            if priv_hov { ghost_hover_bg } else { ghost_idle_bg },
            if priv_hov { ghost_hover_border } else { None },
            if priv_hov { text_primary } else { text_secondary },
        )
    };
    draw_btn(
        canvas,
        layout.btn_privacy,
        state.privacy_button_label(),
        priv_fill,
        priv_outline,
        priv_fg,
    );

    // More / Context menu button (`···`); subtle blue glass tint when pinned
    let is_pinned = state.mode == HudVisibilityMode::Pinned;
    let more_hov = hovered == Some(HudButton::More) || state.menu_open;
    let (more_fill, more_outline, more_fg) = if is_pinned {
        (
            Rgba::new(59, 130, 246, if more_hov { 0.30 } else { 0.21 }),
            Some(Rgba::new(96, 165, 250, 0.48)),
            Rgba::new(191, 219, 254, 0.98),
        )
    } else {
        (
            if more_hov { ghost_hover_bg } else { ghost_idle_bg },
            if more_hov { ghost_hover_border } else { None },
            if more_hov { text_primary } else { text_secondary },
        )
    };
    draw_btn(canvas, layout.btn_more, "···", more_fill, more_outline, more_fg);

    // Local Disconnect button (rightmost)
    let disc_hov = hovered == Some(HudButton::Disconnect);
    draw_btn(
        canvas,
        layout.btn_disconnect,
        "断开",
        Rgba::new(244, 63, 94, if disc_hov { 0.32 } else { 0.18 }),
        Some(Rgba::new(251, 113, 133, if disc_hov { 0.52 } else { 0.30 })),
        if disc_hov {
            Rgba::new(255, 228, 230, 1.0)
        } else {
            Rgba::new(253, 164, 175, 0.96)
        },
    );

    let _ = DeleteObject(metric_font);
    let _ = DeleteObject(btn_font);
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
}
