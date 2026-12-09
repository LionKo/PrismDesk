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
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateRoundRectRgn, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint,
    FillRect, GetDC, GetDeviceCaps, LineTo, MoveToEx, ReleaseDC, RoundRect, SelectObject,
    SetBkMode, SetTextColor, SetWindowRgn, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER,
    FW_MEDIUM, FW_SEMIBOLD, LOGPIXELSX, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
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

/// Applies a crisp rounded clipping region to the HUD child window so zero square corners
/// bleed over the remote video frame.
#[cfg(windows)]
pub unsafe fn apply_hud_window_region(
    hud_hwnd: HWND,
    width: i32,
    height: i32,
    visual: HudVisualState,
    scale: f32,
) {
    if hud_hwnd.0.is_null() || width <= 0 || height <= 0 {
        return;
    }
    let radius = match visual {
        HudVisualState::Expanded => scale_px(14, scale),
        HudVisualState::CollapsedTab => scale_px(7, scale),
    };
    let rgn = match visual {
        // Flush top edge for the collapsed pull-tab: extend top slightly negative so only bottom corners round.
        HudVisualState::CollapsedTab => {
            CreateRoundRectRgn(0, -radius, width + 1, height + 1, radius, radius)
        }
        HudVisualState::Expanded => CreateRoundRectRgn(0, 0, width + 1, height + 1, radius, radius),
    };
    if !rgn.is_invalid() {
        // SetWindowRgn takes ownership of `rgn` when it returns non-zero.
        if SetWindowRgn(hud_hwnd, rgn, true) == 0 {
            let _ = DeleteObject(rgn);
        }
    }
}

#[cfg(windows)]
fn latency_dot_color(level: LatencyLevel) -> COLORREF {
    // COLORREF is 0x00BBGGRR
    match level {
        LatencyLevel::Good => COLORREF(0x005EC522),     // #22C55E Emerald green (<25ms)
        LatencyLevel::Moderate => COLORREF(0x000B9EF5), // #F59E0B Amber (<60ms)
        LatencyLevel::Poor => COLORREF(0x004444EF),     // #EF4444 Red (>=60ms)
        LatencyLevel::Unknown => COLORREF(0x008B7464),  // #64748B Slate neutral
    }
}

/// Paints the top-center frosted-obsidian HUD (either Expanded pill or Collapsed pull-tab)
/// using flicker-free double-buffered GDI drawing.
#[cfg(windows)]
pub unsafe fn paint_hud_window(hwnd: HWND, state: &HudState, scale: f32) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }

    let mut rc = RECT::default();
    let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);

    // Double-buffered offscreen DC to eliminate any repaint flicker
    let mem_dc = CreateCompatibleDC(hdc);
    let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
    let (target_dc, old_bmp) = if !mem_dc.is_invalid() && !mem_bmp.is_invalid() {
        let prev = SelectObject(mem_dc, mem_bmp);
        (mem_dc, Some(prev))
    } else {
        (hdc, None)
    };

    match state.visual_state() {
        HudVisualState::CollapsedTab => {
            paint_collapsed_tab(target_dc, w, h, state, scale);
        }
        HudVisualState::Expanded => {
            paint_expanded_pill(target_dc, w, h, state, scale);
        }
    }

    if let Some(prev_bmp) = old_bmp {
        let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, prev_bmp);
    }
    if !mem_bmp.is_invalid() {
        let _ = DeleteObject(mem_bmp);
    }
    if !mem_dc.is_invalid() {
        let _ = DeleteDC(mem_dc);
    }

    let _ = EndPaint(hwnd, &ps);
}

#[cfg(windows)]
unsafe fn paint_collapsed_tab(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    w: i32,
    h: i32,
    state: &HudState,
    scale: f32,
) {
    let s = scale.clamp(1.0, 2.5);
    let bg_color = COLORREF(0x001B140F); // #0F141B frosted obsidian
    let border_color = COLORREF(0x004A3B2E); // subtle hairline slate
    let grip_color = latency_dot_color(state.latency_level());

    let rc = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    let bg_brush = CreateSolidBrush(bg_color);
    let _ = FillRect(hdc, &rc, bg_brush);

    let radius = scale_px(7, s);
    let border_pen = CreatePen(PS_SOLID, 1, border_color);
    let old_brush = SelectObject(hdc, bg_brush);
    let old_pen = SelectObject(hdc, border_pen);
    let _ = RoundRect(hdc, 0, -radius, w, h, radius, radius);

    // Centered sleek handle grip tinted with live latency color
    let grip_w = scale_px(22, s).min((w - 12).max(12));
    let grip_h = scale_px(2, s).max(2);
    let gx0 = (w - grip_w) / 2;
    let gy0 = (h - grip_h) / 2;
    let grip_brush = CreateSolidBrush(grip_color);
    let grip_pen = CreatePen(PS_SOLID, 1, grip_color);
    SelectObject(hdc, grip_brush);
    SelectObject(hdc, grip_pen);
    let _ = RoundRect(hdc, gx0, gy0, gx0 + grip_w, gy0 + grip_h, 2, 2);

    // Subtle side indicator dot on collapsed tab: Cyan = Virtual Display, Amber = Physical Display
    if let Some(active_disp) = state.active_display() {
        let disp_col = if active_disp.is_virtual {
            COLORREF(0x00EED322) // #22D3EE cyan for virtual display
        } else {
            COLORREF(0x000B9EF5) // #F59E0B amber for physical display
        };
        let d_size = scale_px(3, s).max(3);
        let dx = (gx0 - d_size - scale_px(4, s)).max(scale_px(4, s));
        let dy = (h - d_size) / 2;
        let d_brush = CreateSolidBrush(disp_col);
        let d_pen = CreatePen(PS_SOLID, 1, disp_col);
        SelectObject(hdc, d_brush);
        SelectObject(hdc, d_pen);
        let _ = Ellipse(hdc, dx, dy, dx + d_size, dy + d_size);
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        let _ = DeleteObject(d_brush);
        let _ = DeleteObject(d_pen);
    } else {
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
    }
    let _ = DeleteObject(grip_brush);
    let _ = DeleteObject(grip_pen);
    let _ = DeleteObject(border_pen);
    let _ = DeleteObject(bg_brush);
}

#[cfg(windows)]
unsafe fn paint_expanded_pill(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    w: i32,
    h: i32,
    state: &HudState,
    scale: f32,
) {
    let s = scale.clamp(1.0, 2.5);

    // Frosted-obsidian refined palette (COLORREF = 0x00BBGGRR)
    let bg_color = COLORREF(0x001B140F); // #0F141B deep obsidian
    let border_color = COLORREF(0x00473729); // #293747 crisp hairline border
    let divider_color = COLORREF(0x003D2F23); // subtle vertical divider

    let btn_bg = COLORREF(0x002B2017); // #17202B idle button
    let btn_hover_bg = COLORREF(0x003D2F22); // #222F3D hovered button
    let btn_border = COLORREF(0x00413226); // subtle button outline
    let btn_hover_border = COLORREF(0x0066513D);

    let accent_cyan = COLORREF(0x00EED322); // #22D3EE cyan highlight
    let pin_active_bg = COLORREF(0x00423117); // subtle cyan-tinted dark surface
    let pin_active_border = COLORREF(0x008A7422);

    // Virtual vs Physical display pill accents (instant visual distinction)
    let virt_active_bg = COLORREF(0x003D3113); // deep cyan-obsidian (#13313D)
    let virt_active_hover_bg = COLORREF(0x00524119);
    let virt_active_border = COLORREF(0x00D4B51C); // crisp cyan border
    let virt_active_fg = COLORREF(0x00FFFAE0); // bright ice-cyan text
    let virt_dot_col = COLORREF(0x00EED322); // #22D3EE cyan

    let phys_active_bg = COLORREF(0x00132A3D); // deep amber-obsidian (#3D2A13)
    let phys_active_hover_bg = COLORREF(0x00193750);
    let phys_active_border = COLORREF(0x001297E0); // crisp warm amber border
    let phys_active_fg = COLORREF(0x00C7F3FE); // warm cream-amber text
    let phys_dot_col = COLORREF(0x000B9EF5); // #F59E0B amber

    let privacy_active_bg = COLORREF(0x00263A17); // deep emerald-obsidian surface
    let privacy_active_hover_bg = COLORREF(0x00304B1D);
    let privacy_active_border = COLORREF(0x004E9A2E);
    let privacy_active_fg = COLORREF(0x0088EF6E); // crisp mint-emerald

    let danger_bg = COLORREF(0x00261D42); // deep crimson surface
    let danger_hover_bg = COLORREF(0x0032245C);
    let danger_border = COLORREF(0x003E3175);
    let danger_text = COLORREF(0x008A8AFF); // soft coral-red text

    let text_primary = COLORREF(0x00F5F0EB); // crisp off-white
    let text_secondary = COLORREF(0x00C9BCB0); // muted slate-white
    let text_muted = COLORREF(0x0085786D); // dimmed unsupported slate

    let rc = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    let bg_brush = CreateSolidBrush(bg_color);
    let _ = FillRect(hdc, &rc, bg_brush);

    let radius = scale_px(14, s);
    let border_pen = CreatePen(PS_SOLID, 1, border_color);
    let old_brush = SelectObject(hdc, bg_brush);
    let old_pen = SelectObject(hdc, border_pen);
    let _ = RoundRect(hdc, 0, 0, w, h, radius, radius);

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
        5, // CLEARTYPE_QUALITY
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
        5,
        0,
        windows::core::PCWSTR(font_name.as_ptr()),
    );

    let old_font = SelectObject(hdc, metric_font);
    SetBkMode(hdc, TRANSPARENT);

    let layout = HudLayout::compute_local_scaled_with_displays(w, h, s, state.displays.len());

    // 1. Live latency indicator dot
    let dot_d = scale_px(6, s);
    let dot_l = scale_px(9, s);
    let dot_t = (h - dot_d) / 2;
    let dot_col = latency_dot_color(state.latency_level());
    let dot_brush = CreateSolidBrush(dot_col);
    let dot_pen = CreatePen(PS_SOLID, 1, dot_col);
    let prev_b = SelectObject(hdc, dot_brush);
    let prev_p = SelectObject(hdc, dot_pen);
    let _ = Ellipse(hdc, dot_l, dot_t, dot_l + dot_d, dot_t + dot_d);
    SelectObject(hdc, prev_b);
    SelectObject(hdc, prev_p);
    let _ = DeleteObject(dot_brush);
    let _ = DeleteObject(dot_pen);

    // 2. Concise latency (`6ms`) or transient action feedback (`已锁屏` / `关机中`)
    let controls_left = layout.controls_left_edge();
    let text_left = dot_l + dot_d + scale_px(5, s);
    let text_right = (controls_left - scale_px(8, s)).max(text_left + 16);
    let mut text_rect = RECT {
        left: text_left,
        top: 0,
        right: text_right,
        bottom: h,
    };
    let metric_color = match &state.action_feedback {
        Some((_, true, _)) => danger_text,
        Some((_, false, _)) => accent_cyan,
        None => text_primary,
    };
    SetTextColor(hdc, metric_color);
    let mut metric_wide: Vec<u16> = state.metric_slot_label().encode_utf16().collect();
    DrawTextW(
        hdc,
        &mut metric_wide,
        &mut text_rect,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    // 3. Hairline vertical dividers separating [metric] | [displays] | [actions]
    let div_pad_y = scale_px(6, s);
    let draw_divider = |div_x: i32| {
        let div_pen = CreatePen(PS_SOLID, 1, divider_color);
        let prev_dp = SelectObject(hdc, div_pen);
        let _ = MoveToEx(hdc, div_x, div_pad_y, None);
        let _ = LineTo(hdc, div_x, h - div_pad_y);
        SelectObject(hdc, prev_dp);
        let _ = DeleteObject(div_pen);
    };
    draw_divider(controls_left - scale_px(5, s));
    if layout.display_btn_count > 0 {
        draw_divider(layout.btn_fullscreen.0 - scale_px(5, s));
    }

    // 4. Crisp compact action buttons with hover highlights
    let btn_r = scale_px(6, s);
    let draw_btn = |rect: (i32, i32, i32, i32),
                    label: &str,
                    fill: COLORREF,
                    outline: COLORREF,
                    fg: COLORREF| {
        let b_brush = CreateSolidBrush(fill);
        let b_pen = CreatePen(PS_SOLID, 1, outline);
        let pb = SelectObject(hdc, b_brush);
        let pp = SelectObject(hdc, b_pen);
        let _ = RoundRect(hdc, rect.0, rect.1, rect.2, rect.3, btn_r, btn_r);
        SelectObject(hdc, pb);
        SelectObject(hdc, pp);
        let _ = DeleteObject(b_brush);
        let _ = DeleteObject(b_pen);

        let mut brect = RECT {
            left: rect.0,
            top: rect.1,
            right: rect.2,
            bottom: rect.3,
        };
        SelectObject(hdc, btn_font);
        SetTextColor(hdc, fg);
        let mut wlabel: Vec<u16> = label.encode_utf16().collect();
        DrawTextW(
            hdc,
            &mut wlabel,
            &mut brect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    };

    let draw_display_btn = |rect: (i32, i32, i32, i32),
                            label: &str,
                            is_virtual: bool,
                            is_active: bool,
                            is_hov: bool| {
        let (fill, outline, fg) = if is_active {
            if is_virtual {
                (
                    if is_hov { virt_active_hover_bg } else { virt_active_bg },
                    virt_active_border,
                    virt_active_fg,
                )
            } else {
                (
                    if is_hov { phys_active_hover_bg } else { phys_active_bg },
                    phys_active_border,
                    phys_active_fg,
                )
            }
        } else {
            let hov_outline = if is_hov {
                if is_virtual {
                    virt_active_border
                } else {
                    phys_active_border
                }
            } else {
                btn_border
            };
            (
                if is_hov { btn_hover_bg } else { btn_bg },
                hov_outline,
                if is_hov { text_primary } else { text_secondary },
            )
        };

        let b_brush = CreateSolidBrush(fill);
        let b_pen = CreatePen(PS_SOLID, 1, outline);
        let pb = SelectObject(hdc, b_brush);
        let pp = SelectObject(hdc, b_pen);
        let _ = RoundRect(hdc, rect.0, rect.1, rect.2, rect.3, btn_r, btn_r);
        SelectObject(hdc, pb);
        SelectObject(hdc, pp);
        let _ = DeleteObject(b_brush);
        let _ = DeleteObject(b_pen);

        // Color-coded status dot on the left inside each display tab:
        // Bright Cyan/Amber when active, muted dot when inactive for quick virtual vs physical cue.
        let dot_sz = scale_px(if is_active { 5 } else { 4 }, s);
        let dx = rect.0 + scale_px(5, s);
        let dy = rect.1 + ((rect.3 - rect.1) - dot_sz) / 2;
        let dcol = if is_virtual {
            if is_active { virt_dot_col } else { COLORREF(0x008A7422) }
        } else if is_active {
            phys_dot_col
        } else {
            COLORREF(0x001E5A8A)
        };
        let db = CreateSolidBrush(dcol);
        let dp = CreatePen(PS_SOLID, 1, dcol);
        let pb2 = SelectObject(hdc, db);
        let pp2 = SelectObject(hdc, dp);
        let _ = Ellipse(hdc, dx, dy, dx + dot_sz, dy + dot_sz);
        SelectObject(hdc, pb2);
        SelectObject(hdc, pp2);
        let _ = DeleteObject(db);
        let _ = DeleteObject(dp);

        let mut brect = RECT {
            left: dx + dot_sz + scale_px(2, s),
            top: rect.1,
            right: rect.2 - scale_px(3, s),
            bottom: rect.3,
        };
        SelectObject(hdc, btn_font);
        SetTextColor(hdc, fg);
        let mut wlabel: Vec<u16> = label.encode_utf16().collect();
        DrawTextW(
            hdc,
            &mut wlabel,
            &mut brect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    };

    let hovered = state.hovered_button;

    // Inline UU-style display switcher buttons (1-click switch + instant virtual vs physical color)
    let total_displays = state.displays.len();
    if total_displays > 0 && layout.display_btn_count > 0 {
        if total_displays <= HUD_MAX_INLINE_DISPLAYS {
            for i in 0..layout.display_btn_count.min(total_displays) {
                let d = &state.displays[i];
                let lbl = d.compact_tab_label(total_displays);
                draw_display_btn(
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
        layout.btn_fullscreen,
        fs_label,
        if fs_hov { btn_hover_bg } else { btn_bg },
        if fs_hov { btn_hover_border } else { btn_border },
        text_primary,
    );

    // Remote Privacy toggle (blackout / host mute / local input guard)
    let priv_hov = hovered == Some(HudButton::Privacy);
    let (priv_fill, priv_outline, priv_fg) = if state.privacy_active {
        (
            if priv_hov {
                privacy_active_hover_bg
            } else {
                privacy_active_bg
            },
            privacy_active_border,
            privacy_active_fg,
        )
    } else if !state.privacy_supported {
        (
            if priv_hov { btn_hover_bg } else { btn_bg },
            btn_border,
            text_muted,
        )
    } else {
        (
            if priv_hov { btn_hover_bg } else { btn_bg },
            if priv_hov { btn_hover_border } else { btn_border },
            if priv_hov { text_primary } else { text_secondary },
        )
    };
    draw_btn(
        layout.btn_privacy,
        state.privacy_button_label(),
        priv_fill,
        priv_outline,
        priv_fg,
    );

    // More / Context menu button (`···`); subtle cyan accent when HUD is pinned
    let is_pinned = state.mode == HudVisibilityMode::Pinned;
    let more_hov = hovered == Some(HudButton::More) || state.menu_open;
    let (more_fill, more_outline, more_fg) = if is_pinned {
        (
            if more_hov { btn_hover_bg } else { pin_active_bg },
            pin_active_border,
            accent_cyan,
        )
    } else {
        (
            if more_hov { btn_hover_bg } else { btn_bg },
            if more_hov { btn_hover_border } else { btn_border },
            if more_hov { text_primary } else { text_secondary },
        )
    };
    draw_btn(layout.btn_more, "···", more_fill, more_outline, more_fg);

    // Local Disconnect button (rightmost)
    let disc_hov = hovered == Some(HudButton::Disconnect);
    draw_btn(
        layout.btn_disconnect,
        "断开",
        if disc_hov { danger_hover_bg } else { danger_bg },
        danger_border,
        danger_text,
    );

    SelectObject(hdc, old_font);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(metric_font);
    let _ = DeleteObject(btn_font);
    let _ = DeleteObject(bg_brush);
    let _ = DeleteObject(border_pen);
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
