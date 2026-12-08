//! Native in-window top-center HUD for the PrismDesk Win32 streaming window.
//!
//! Designed with an unobtrusive, UU远程 / ToDesk inspired UX:
//! - **Auto-Hide (Default)**: Briefly reveals the compact floating pill on connect (~2.5s),
//!   then collapses into a tiny top-center pull-tab (`64×8` logical px flush at `y = 0`)
//!   that never obscures remote app titlebars or browser tabs. Hovering the top-center
//!   hotzone or pull-tab expands the pill; moving away collapses it back after ~1.2s.
//! - **Pinned**: Keeps the compact floating pill visible until unpinned or hidden.
//! - **Completely Hidden**: Clicking `隐藏` or pressing `Ctrl+Alt+Shift+S` hides even the
//!   pull-tab (`SW_HIDE`). Pressing `Ctrl+Alt+Shift+S` again (or dwelling briefly at the
//!   very top-center edge) cleanly restores it.
//! - **Minimalist Health Display**: Shows only a live latency color dot + concise metric
//!   (`6ms · 60fps`) with zero redundant hostname/codec/resolution text.
//! - **Safe 2-Click Remote Shutdown**: Clicking `关机` arms `确认关机?` in crimson for 4s;
//!   a second click confirms and triggers remote shutdown.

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
/// 2-click safety confirmation window for the remote shutdown button.
pub const HUD_SHUTDOWN_CONFIRM_MS: u64 = 4_000;
/// Continuous dwell duration at the very top-center edge (`y <= 2`) to reveal a hidden HUD.
pub const HUD_HIDDEN_EDGE_REVEAL_MS: u64 = 750;
/// Brief feedback duration shown on the shutdown button after sending a power command.
pub const HUD_FEEDBACK_MS: u64 = 2_500;

/// User-selected visibility policy for the top-center HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudVisibilityMode {
    /// Default: brief initial peek, then collapses to a tiny top-center pull-tab.
    AutoHide,
    /// Stays expanded until unpinned or hidden.
    Pinned,
    /// Completely hidden (even the pull-tab is hidden via `SW_HIDE`).
    Hidden,
}

/// Effective rendered state of the HUD child window at a given instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudVisualState {
    /// Compact floating toolbar pill.
    Expanded,
    /// Tiny top-center pull-tab flush with the top edge (`y = 0`).
    CollapsedTab,
    /// Completely hidden (`ShowWindow(SW_HIDE)`).
    Hidden,
}

/// Real-time latency health tier for the status indicator dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LatencyLevel {
    Unknown,
    Good,     // < 25ms
    Moderate, // 25..60ms
    Poor,     // >= 60ms
}

/// Outcome of clicking the 2-step Remote Shutdown button on the HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownClickOutcome {
    /// First click: armed red confirmation state (`确认关机?`) for 4s.
    Armed,
    /// Second click within 4s: confirmed remote shutdown execution.
    Confirmed,
}

#[derive(Debug, Clone)]
pub struct HudState {
    /// Mirrors `self.visual_state() != HudVisualState::Hidden` for quick checks.
    pub visible: bool,
    pub mode: HudVisibilityMode,
    pub expanded: bool,
    pub hovered: bool,
    pub hovered_button: Option<HudButton>,
    pub host_name: String,
    pub codec_label: String,
    pub width: u32,
    pub height: u32,
    pub target_fps: u32,
    pub live_fps: f64,
    pub rtt_ms: Option<u32>,
    pub absolute_mouse: bool,
    pub is_fullscreen: bool,
    pub capture_sys_keys: bool,
    pub status_text: String,
    pub privacy_active: bool,
    pub privacy_supported: bool,
    pub privacy_feedback: Option<(String, u64)>,
    pub lock_feedback: Option<(String, u64)>,
    previous_visible_mode: HudVisibilityMode,
    collapse_deadline_ms: Option<u64>,
    shutdown_confirm_until_ms: Option<u64>,
    shutdown_feedback: Option<(String, u64)>,
    hidden_edge_dwell_since_ms: Option<u64>,
    hidden_wait_for_edge_exit: bool,
}

impl HudState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        host_name: String,
        codec_label: String,
        width: u32,
        height: u32,
        target_fps: u32,
        absolute_mouse: bool,
        is_fullscreen: bool,
        capture_sys_keys: bool,
    ) -> Self {
        Self {
            visible: true,
            mode: HudVisibilityMode::AutoHide,
            expanded: true,
            hovered: false,
            hovered_button: None,
            host_name,
            codec_label,
            width,
            height,
            target_fps,
            live_fps: 0.0,
            rtt_ms: None,
            absolute_mouse,
            is_fullscreen,
            capture_sys_keys,
            status_text: "连接中...".to_string(),
            privacy_active: false,
            privacy_supported: true,
            privacy_feedback: None,
            lock_feedback: None,
            previous_visible_mode: HudVisibilityMode::AutoHide,
            collapse_deadline_ms: Some(HUD_INITIAL_PEEK_MS),
            shutdown_confirm_until_ms: None,
            shutdown_feedback: None,
            hidden_edge_dwell_since_ms: None,
            hidden_wait_for_edge_exit: false,
        }
    }

    /// Returns the effective visual state of the HUD child window right now.
    pub fn visual_state(&self) -> HudVisualState {
        match self.mode {
            HudVisibilityMode::Hidden => HudVisualState::Hidden,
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

    /// Returns the latency health tier for coloring the indicator dot.
    pub fn latency_level(&self) -> LatencyLevel {
        match self.rtt_ms {
            None => LatencyLevel::Unknown,
            Some(ms) if ms < 25 => LatencyLevel::Good,
            Some(ms) if ms < 60 => LatencyLevel::Moderate,
            Some(_) => LatencyLevel::Poor,
        }
    }

    /// Concise live health metric (ONLY latency + FPS — zero redundant hostname/codec/resolution).
    pub fn format_compact_metric(&self) -> String {
        let fps_display = if self.live_fps >= 1.0 {
            format!("{:.0}fps", self.live_fps)
        } else {
            format!("{}fps", self.target_fps)
        };
        let rtt_display = match self.rtt_ms {
            Some(ms) => format!("{ms}ms"),
            None => "--ms".to_string(),
        };
        format!("{rtt_display} · {fps_display}")
    }

    /// Alias returning the concise live health metric (replaces the old redundant 640px summary).
    pub fn format_summary(&self) -> String {
        self.format_compact_metric()
    }

    /// Returns true if the 2-click Remote Shutdown button is currently armed for confirmation.
    pub fn is_shutdown_armed(&self) -> bool {
        self.shutdown_confirm_until_ms.is_some()
    }

    /// Returns the active label to display on the Shutdown button.
    pub fn shutdown_button_label(&self) -> &str {
        if self.shutdown_confirm_until_ms.is_some() {
            "确认关机?"
        } else if let Some((ref label, _)) = self.shutdown_feedback {
            label.as_str()
        } else {
            "关机"
        }
    }

    /// Sets a brief status label on the shutdown button (e.g., `"已发送"` / `"失败"`).
    pub fn set_shutdown_feedback(&mut self, label: impl Into<String>, now_ms: u64) {
        self.shutdown_confirm_until_ms = None;
        self.shutdown_feedback = Some((label.into(), now_ms.saturating_add(HUD_FEEDBACK_MS)));
    }

    /// Returns the active label to display on the Remote Privacy button.
    pub fn privacy_button_label(&self) -> &str {
        if let Some((ref label, _)) = self.privacy_feedback {
            label.as_str()
        } else if self.privacy_active {
            "隐私中"
        } else {
            "隐私"
        }
    }

    /// Sets a brief status label on the Privacy button (e.g., `"隐私开"`, `"隐私关"`, `"不支持"`, `"失败"`).
    pub fn set_privacy_feedback(&mut self, label: impl Into<String>, now_ms: u64) {
        self.privacy_feedback = Some((label.into(), now_ms.saturating_add(HUD_FEEDBACK_MS)));
    }

    /// Applies a host-confirmed privacy active state and optionally displays brief badge feedback.
    pub fn apply_privacy_state(&mut self, active: bool, show_feedback: bool, now_ms: u64) {
        self.privacy_supported = true;
        self.privacy_active = active;
        if show_feedback {
            self.set_privacy_feedback(if active { "隐私开" } else { "隐私关" }, now_ms);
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

    /// Returns the active label to display on the Remote Lock button.
    pub fn lock_button_label(&self) -> &str {
        if let Some((ref label, _)) = self.lock_feedback {
            label.as_str()
        } else {
            "锁屏"
        }
    }

    /// Sets a brief status label on the Remote Lock button (e.g., `"已锁屏"` / `"失败"`).
    pub fn set_lock_feedback(&mut self, label: impl Into<String>, now_ms: u64) {
        self.lock_feedback = Some((label.into(), now_ms.saturating_add(HUD_FEEDBACK_MS)));
    }

    /// Briefly expands the HUD in `AutoHide` mode to display hotkey/action feedback without overriding `Hidden`.
    pub fn peek_for_feedback(&mut self, now_ms: u64) {
        if self.mode == HudVisibilityMode::AutoHide {
            self.expanded = true;
            if !self.hovered && self.shutdown_confirm_until_ms.is_none() {
                self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_FEEDBACK_MS));
            }
        }
    }

    /// Resets the initial peek timer (e.g., when the stream connects / first frame appears).
    pub fn reset_initial_peek(&mut self, now_ms: u64) {
        if self.mode == HudVisibilityMode::AutoHide && self.expanded && !self.hovered {
            self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_INITIAL_PEEK_MS));
        }
    }

    /// Toggles completely hidden <-> visible (`Ctrl+Alt+Shift+S`).
    /// Always gives immediate, unambiguous visual feedback when restoring.
    pub fn toggle_visibility_hotkey(&mut self, now_ms: u64) -> HudVisualState {
        if self.mode == HudVisibilityMode::Hidden {
            let restore_mode = match self.previous_visible_mode {
                HudVisibilityMode::Pinned => HudVisibilityMode::Pinned,
                _ => HudVisibilityMode::AutoHide,
            };
            self.mode = restore_mode;
            self.expanded = true;
            self.hidden_edge_dwell_since_ms = None;
            self.hidden_wait_for_edge_exit = false;
            self.collapse_deadline_ms = if restore_mode == HudVisibilityMode::AutoHide {
                Some(now_ms.saturating_add(HUD_INITIAL_PEEK_MS))
            } else {
                None
            };
            self.visible = true;
        } else {
            self.hide_explicitly();
        }
        self.visual_state()
    }

    /// Explicitly hides the HUD completely (even the pull-tab is hidden).
    pub fn hide_explicitly(&mut self) {
        if self.mode != HudVisibilityMode::Hidden {
            self.previous_visible_mode = self.mode;
        }
        self.mode = HudVisibilityMode::Hidden;
        self.expanded = false;
        self.hovered = false;
        self.hovered_button = None;
        self.collapse_deadline_ms = None;
        self.shutdown_confirm_until_ms = None;
        self.hidden_edge_dwell_since_ms = None;
        self.hidden_wait_for_edge_exit = true;
        self.visible = false;
    }

    /// Toggles between `AutoHide` and `Pinned` modes.
    pub fn toggle_pin(&mut self, now_ms: u64) -> HudVisibilityMode {
        match self.mode {
            HudVisibilityMode::Pinned => {
                self.mode = HudVisibilityMode::AutoHide;
                self.previous_visible_mode = HudVisibilityMode::AutoHide;
                self.expanded = true;
                self.collapse_deadline_ms = if self.hovered {
                    None
                } else {
                    Some(now_ms.saturating_add(HUD_LEAVE_COLLAPSE_MS))
                };
            }
            HudVisibilityMode::AutoHide | HudVisibilityMode::Hidden => {
                self.mode = HudVisibilityMode::Pinned;
                self.previous_visible_mode = HudVisibilityMode::Pinned;
                self.expanded = true;
                self.collapse_deadline_ms = None;
                self.hidden_edge_dwell_since_ms = None;
            }
        }
        self.visible = true;
        self.mode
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
        if self.mode == HudVisibilityMode::AutoHide
            && self.expanded
            && self.shutdown_confirm_until_ms.is_none()
        {
            self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_LEAVE_COLLAPSE_MS));
        }
        (false, prev_btn.is_some())
    }

    /// Handles mouse movement in the parent streaming window to trigger auto-hide reveal
    /// or top-edge dwell restore when completely hidden.
    /// Returns `true` if `visual_state()` changed.
    pub fn on_parent_mouse_move(
        &mut self,
        in_top_hotzone: bool,
        in_top_edge_reveal: bool,
        now_ms: u64,
    ) -> bool {
        let prev_vis = self.visual_state();
        match self.mode {
            HudVisibilityMode::AutoHide => {
                if in_top_hotzone {
                    self.expanded = true;
                    if !self.hovered {
                        self.collapse_deadline_ms =
                            Some(now_ms.saturating_add(HUD_LEAVE_COLLAPSE_MS));
                    }
                } else if self.expanded
                    && !self.hovered
                    && self.collapse_deadline_ms.is_none()
                    && self.shutdown_confirm_until_ms.is_none()
                {
                    self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_LEAVE_COLLAPSE_MS));
                }
            }
            HudVisibilityMode::Hidden => {
                if !in_top_edge_reveal {
                    self.hidden_wait_for_edge_exit = false;
                    self.hidden_edge_dwell_since_ms = None;
                } else if !self.hidden_wait_for_edge_exit {
                    let since = *self.hidden_edge_dwell_since_ms.get_or_insert(now_ms);
                    if now_ms.saturating_sub(since) >= HUD_HIDDEN_EDGE_REVEAL_MS {
                        self.mode = HudVisibilityMode::AutoHide;
                        self.expanded = true;
                        self.collapse_deadline_ms =
                            Some(now_ms.saturating_add(HUD_INITIAL_PEEK_MS));
                        self.hidden_edge_dwell_since_ms = None;
                        self.hidden_wait_for_edge_exit = false;
                        self.visible = true;
                    }
                }
            }
            HudVisibilityMode::Pinned => {}
        }
        self.visual_state() != prev_vis
    }

    /// Handles a click on the 2-step Remote Shutdown button.
    pub fn on_shutdown_button_click(&mut self, now_ms: u64) -> ShutdownClickOutcome {
        if let Some(deadline) = self.shutdown_confirm_until_ms {
            if now_ms <= deadline {
                self.shutdown_confirm_until_ms = None;
                self.shutdown_feedback =
                    Some(("关机中".to_string(), now_ms.saturating_add(HUD_FEEDBACK_MS)));
                if self.mode == HudVisibilityMode::AutoHide && !self.hovered {
                    self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_LEAVE_COLLAPSE_MS));
                }
                return ShutdownClickOutcome::Confirmed;
            }
        }
        self.shutdown_feedback = None;
        self.shutdown_confirm_until_ms = Some(now_ms.saturating_add(HUD_SHUTDOWN_CONFIRM_MS));
        // Keep the pill expanded while the user decides whether to confirm
        self.collapse_deadline_ms = None;
        ShutdownClickOutcome::Armed
    }

    /// Advances periodic timers (called from Win32 `WM_TIMER` and unit tests).
    /// Returns `(visual_state_changed, needs_repaint)`.
    pub fn tick(
        &mut self,
        now_ms: u64,
        cursor_over_hud: bool,
        cursor_in_top_edge: bool,
    ) -> (bool, bool) {
        let prev_vis = self.visual_state();
        let mut needs_repaint = false;

        // Safety net if WM_MOUSELEAVE was missed (e.g. cursor jumped to another monitor/window)
        if self.hovered && !cursor_over_hud {
            self.hovered = false;
            if self.hovered_button.take().is_some() {
                needs_repaint = true;
            }
            if self.mode == HudVisibilityMode::AutoHide
                && self.expanded
                && self.shutdown_confirm_until_ms.is_none()
            {
                self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_LEAVE_COLLAPSE_MS));
            }
        }

        // Expire 2-click shutdown confirmation after 4s
        if let Some(deadline) = self.shutdown_confirm_until_ms {
            if now_ms > deadline {
                self.shutdown_confirm_until_ms = None;
                needs_repaint = true;
                if self.mode == HudVisibilityMode::AutoHide && self.expanded && !self.hovered {
                    self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_LEAVE_COLLAPSE_MS));
                }
            }
        }

        // Expire brief shutdown feedback badge
        if let Some((_, until)) = self.shutdown_feedback {
            if now_ms > until {
                self.shutdown_feedback = None;
                needs_repaint = true;
            }
        }

        // Expire brief privacy feedback badge
        if let Some((_, until)) = self.privacy_feedback {
            if now_ms > until {
                self.privacy_feedback = None;
                needs_repaint = true;
            }
        }

        // Expire brief lock feedback badge
        if let Some((_, until)) = self.lock_feedback {
            if now_ms > until {
                self.lock_feedback = None;
                needs_repaint = true;
            }
        }

        // Top-center edge dwell restore while completely Hidden (works even if cursor is held still)
        if self.mode == HudVisibilityMode::Hidden {
            if !cursor_in_top_edge {
                self.hidden_wait_for_edge_exit = false;
                self.hidden_edge_dwell_since_ms = None;
            } else if !self.hidden_wait_for_edge_exit {
                let since = *self.hidden_edge_dwell_since_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= HUD_HIDDEN_EDGE_REVEAL_MS {
                    self.mode = HudVisibilityMode::AutoHide;
                    self.expanded = true;
                    self.collapse_deadline_ms = Some(now_ms.saturating_add(HUD_INITIAL_PEEK_MS));
                    self.hidden_edge_dwell_since_ms = None;
                    self.hidden_wait_for_edge_exit = false;
                    self.visible = true;
                }
            }
        }

        // Auto-collapse expanded pill -> slim top pull-tab
        if self.mode == HudVisibilityMode::AutoHide
            && self.expanded
            && !self.hovered
            && self.shutdown_confirm_until_ms.is_none()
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
        self.visible = self.visual_state() != HudVisualState::Hidden;
        (vis_changed, needs_repaint || vis_changed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudButton {
    Fullscreen,
    MouseMode,
    Privacy,
    Lock,
    Shutdown,
    Pin,
    Hide,
    Disconnect,
}

#[derive(Debug, Clone, Copy)]
pub struct HudLayout {
    pub pill_left: i32,
    pub pill_top: i32,
    pub pill_right: i32,
    pub pill_bottom: i32,
    pub btn_fullscreen: (i32, i32, i32, i32),
    pub btn_mouse: (i32, i32, i32, i32),
    pub btn_privacy: (i32, i32, i32, i32),
    pub btn_lock: (i32, i32, i32, i32),
    pub btn_shutdown: (i32, i32, i32, i32),
    pub btn_pin: (i32, i32, i32, i32),
    pub btn_hide: (i32, i32, i32, i32),
    pub btn_disconnect: (i32, i32, i32, i32),
}

fn scale_px(logical: i32, scale: f32) -> i32 {
    ((logical as f32) * scale.clamp(1.0, 2.5)).round() as i32
}

impl HudLayout {
    pub const PILL_WIDTH: i32 = 528;
    pub const PILL_HEIGHT: i32 = 32;
    pub const TOP_MARGIN: i32 = 6;

    pub const TAB_WIDTH: i32 = 64;
    pub const TAB_HEIGHT: i32 = 8;

    pub const HOTZONE_WIDTH: i32 = 160;
    pub const HOTZONE_HEIGHT: i32 = 12;

    pub const HIDDEN_EDGE_WIDTH: i32 = 96;
    pub const HIDDEN_EDGE_HEIGHT: i32 = 3;

    pub fn compute(client_width: i32) -> Self {
        Self::compute_scaled(client_width, 1.0)
    }

    pub fn compute_scaled(client_width: i32, scale: f32) -> Self {
        let s = scale.clamp(1.0, 2.5);
        let desired_w = scale_px(Self::PILL_WIDTH, s);
        let min_w = scale_px(460, s);
        let margin_x = scale_px(24, s);
        let width = desired_w.min((client_width - margin_x).max(min_w));
        let height = scale_px(Self::PILL_HEIGHT, s);
        let left = (client_width - width) / 2;
        let top = scale_px(Self::TOP_MARGIN, s);
        Self::from_pill_rect_scaled(left, top, width, height, s)
    }

    /// Computes layout in local HUD child-window coordinates `(0, 0, pill_width, pill_height)`,
    /// avoiding double-insetting when `paint_hud_window` / `hud_wnd_proc` only have the child rect.
    pub fn compute_local(pill_width: i32, pill_height: i32) -> Self {
        Self::compute_local_scaled(pill_width, pill_height, 1.0)
    }

    pub fn compute_local_scaled(pill_width: i32, pill_height: i32, scale: f32) -> Self {
        let s = scale.clamp(1.0, 2.5);
        Self::from_pill_rect_scaled(
            0,
            0,
            pill_width.max(scale_px(120, s)),
            pill_height.max(scale_px(Self::PILL_HEIGHT, s)),
            s,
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

    /// Returns true if `(x, y)` in parent client coordinates is parked at the very top-center pixel edge
    /// (used for optional dwell-restore when HUD is completely hidden).
    pub fn is_in_hidden_edge_zone(x: i32, y: i32, client_width: i32, scale: f32) -> bool {
        let s = scale.clamp(1.0, 2.5);
        let hw = scale_px(Self::HIDDEN_EDGE_WIDTH, s);
        let hh = scale_px(Self::HIDDEN_EDGE_HEIGHT, s);
        let left = (client_width - hw) / 2;
        x >= left && x <= left + hw && y >= 0 && y <= hh
    }

    fn from_pill_rect_scaled(left: i32, top: i32, width: i32, height: i32, scale: f32) -> Self {
        let right = left + width;
        let bottom = top + height;

        let btn_h = scale_px(22, scale).min((height - 4).max(16));
        let btn_top = top + (height - btn_h) / 2;
        let btn_bottom = btn_top + btn_h;

        let disc_w = scale_px(42, scale);
        let hide_w = scale_px(38, scale);
        let pin_w = scale_px(38, scale);
        let shut_w = scale_px(62, scale);
        let lock_w = scale_px(44, scale);
        let priv_w = scale_px(50, scale);
        let mouse_w = scale_px(46, scale);
        let fs_w = scale_px(40, scale);
        let gap = scale_px(5, scale);
        let pad_r = scale_px(8, scale);

        let disc_r = right - pad_r;
        let disc_l = disc_r - disc_w;

        let hide_r = disc_l - gap;
        let hide_l = hide_r - hide_w;

        let pin_r = hide_l - gap;
        let pin_l = pin_r - pin_w;

        let shut_r = pin_l - gap;
        let shut_l = shut_r - shut_w;

        let lock_r = shut_l - gap;
        let lock_l = lock_r - lock_w;

        let priv_r = lock_l - gap;
        let priv_l = priv_r - priv_w;

        let mouse_r = priv_l - gap;
        let mouse_l = mouse_r - mouse_w;

        let fs_r = mouse_l - gap;
        let fs_l = fs_r - fs_w;

        Self {
            pill_left: left,
            pill_top: top,
            pill_right: right,
            pill_bottom: bottom,
            btn_fullscreen: (fs_l, btn_top, fs_r, btn_bottom),
            btn_mouse: (mouse_l, btn_top, mouse_r, btn_bottom),
            btn_privacy: (priv_l, btn_top, priv_r, btn_bottom),
            btn_lock: (lock_l, btn_top, lock_r, btn_bottom),
            btn_shutdown: (shut_l, btn_top, shut_r, btn_bottom),
            btn_pin: (pin_l, btn_top, pin_r, btn_bottom),
            btn_hide: (hide_l, btn_top, hide_r, btn_bottom),
            btn_disconnect: (disc_l, btn_top, disc_r, btn_bottom),
        }
    }

    pub fn hit_test_pill(&self, x: i32, y: i32) -> bool {
        x >= self.pill_left && x <= self.pill_right && y >= self.pill_top && y <= self.pill_bottom
    }

    pub fn hit_test_button(&self, x: i32, y: i32) -> Option<HudButton> {
        if point_in_rect(x, y, self.btn_disconnect) {
            Some(HudButton::Disconnect)
        } else if point_in_rect(x, y, self.btn_hide) {
            Some(HudButton::Hide)
        } else if point_in_rect(x, y, self.btn_pin) {
            Some(HudButton::Pin)
        } else if point_in_rect(x, y, self.btn_shutdown) {
            Some(HudButton::Shutdown)
        } else if point_in_rect(x, y, self.btn_lock) {
            Some(HudButton::Lock)
        } else if point_in_rect(x, y, self.btn_privacy) {
            Some(HudButton::Privacy)
        } else if point_in_rect(x, y, self.btn_mouse) {
            Some(HudButton::MouseMode)
        } else if point_in_rect(x, y, self.btn_fullscreen) {
            Some(HudButton::Fullscreen)
        } else {
            None
        }
    }
}

fn point_in_rect(x: i32, y: i32, r: (i32, i32, i32, i32)) -> bool {
    x >= r.0 && x <= r.2 && y >= r.1 && y <= r.3
}

/// Queries the current DPI scale factor (e.g. `1.0`, `1.25`, `1.5`, `2.0`) for `hwnd` using GDI.
#[cfg(windows)]
pub unsafe fn get_window_dpi_scale(hwnd: HWND) -> f32 {
    let hdc = GetDC(hwnd);
    if hdc.is_invalid() {
        return 1.0;
    }
    let dpi = GetDeviceCaps(hdc, LOGPIXELSX);
    let _ = ReleaseDC(hwnd, hdc);
    if dpi >= 96 {
        (dpi as f32 / 96.0).clamp(1.0, 2.5)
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
        HudVisualState::Expanded => scale_px(16, scale),
        HudVisualState::CollapsedTab => scale_px(8, scale),
        HudVisualState::Hidden => return,
    };
    let rgn = match visual {
        // Flush top edge for the collapsed pull-tab: extend top slightly negative so only bottom corners round.
        HudVisualState::CollapsedTab => CreateRoundRectRgn(0, -radius, width + 1, height + 1, radius, radius),
        HudVisualState::Expanded => CreateRoundRectRgn(0, 0, width + 1, height + 1, radius, radius),
        HudVisualState::Hidden => return,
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
        HudVisualState::Hidden => {}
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

    let radius = scale_px(8, s);
    let border_pen = CreatePen(PS_SOLID, 1, border_color);
    let old_brush = SelectObject(hdc, bg_brush);
    let old_pen = SelectObject(hdc, border_pen);
    let _ = RoundRect(hdc, 0, -radius, w, h, radius, radius);

    // Centered sleek handle grip tinted with live latency color
    let grip_w = scale_px(24, s).min((w - 12).max(12));
    let grip_h = scale_px(2, s).max(2);
    let gx0 = (w - grip_w) / 2;
    let gy0 = (h - grip_h) / 2;
    let grip_brush = CreateSolidBrush(grip_color);
    let grip_pen = CreatePen(PS_SOLID, 1, grip_color);
    SelectObject(hdc, grip_brush);
    SelectObject(hdc, grip_pen);
    let _ = RoundRect(hdc, gx0, gy0, gx0 + grip_w, gy0 + grip_h, 2, 2);

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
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

    let privacy_active_bg = COLORREF(0x00263A17); // deep emerald-obsidian surface
    let privacy_active_hover_bg = COLORREF(0x00304B1D);
    let privacy_active_border = COLORREF(0x004E9A2E);
    let privacy_active_fg = COLORREF(0x0088EF6E); // crisp mint-emerald

    let danger_bg = COLORREF(0x00261D42); // deep crimson surface
    let danger_hover_bg = COLORREF(0x0032245C);
    let danger_border = COLORREF(0x003E3175);
    let danger_text = COLORREF(0x008A8AFF); // soft coral-red text

    let armed_bg = COLORREF(0x002626B9); // #B92626 high-visibility confirm crimson
    let armed_hover_bg = COLORREF(0x002626DC);
    let armed_border = COLORREF(0x005E5EF8);
    let armed_text = COLORREF(0x00FFFFFF);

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

    let radius = scale_px(16, s);
    let border_pen = CreatePen(PS_SOLID, 1, border_color);
    let old_brush = SelectObject(hdc, bg_brush);
    let old_pen = SelectObject(hdc, border_pen);
    let _ = RoundRect(hdc, 0, 0, w, h, radius, radius);

    let font_name: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
    let metric_font = CreateFontW(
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

    let layout = HudLayout::compute_local_scaled(w, h, s);

    // 1. Live latency indicator dot
    let dot_d = scale_px(7, s);
    let dot_l = scale_px(10, s);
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

    // 2. Concise real-time metric (`6ms · 60fps`)
    let text_left = dot_l + dot_d + scale_px(6, s);
    let text_right = (layout.btn_fullscreen.0 - scale_px(9, s)).max(text_left + 20);
    let mut text_rect = RECT {
        left: text_left,
        top: 0,
        right: text_right,
        bottom: h,
    };
    SetTextColor(hdc, text_primary);
    let mut metric_wide: Vec<u16> = state.format_compact_metric().encode_utf16().collect();
    DrawTextW(
        hdc,
        &mut metric_wide,
        &mut text_rect,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    // 3. Hairline vertical divider between metric and controls
    let div_x = layout.btn_fullscreen.0 - scale_px(5, s);
    let div_pad_y = scale_px(7, s);
    let div_pen = CreatePen(PS_SOLID, 1, divider_color);
    let prev_dp = SelectObject(hdc, div_pen);
    let _ = MoveToEx(hdc, div_x, div_pad_y, None);
    let _ = LineTo(hdc, div_x, h - div_pad_y);
    SelectObject(hdc, prev_dp);
    let _ = DeleteObject(div_pen);

    // 4. Crisp pill action buttons with hover highlights
    let btn_r = scale_px(7, s);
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

    let hovered = state.hovered_button;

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

    // Mouse mode (1:1 vs Relative)
    let mouse_label = if state.absolute_mouse { "1:1鼠" } else { "相对鼠" };
    let m_hov = hovered == Some(HudButton::MouseMode);
    draw_btn(
        layout.btn_mouse,
        mouse_label,
        if m_hov { btn_hover_bg } else { btn_bg },
        if m_hov { btn_hover_border } else { btn_border },
        if state.absolute_mouse {
            accent_cyan
        } else {
            text_secondary
        },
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

    // Remote Lock workstation button
    let lock_hov = hovered == Some(HudButton::Lock);
    let lock_ok_feedback = state
        .lock_feedback
        .as_ref()
        .map(|(lbl, _)| lbl == "已锁屏")
        .unwrap_or(false);
    draw_btn(
        layout.btn_lock,
        state.lock_button_label(),
        if lock_hov { btn_hover_bg } else { btn_bg },
        if lock_hov { btn_hover_border } else { btn_border },
        if lock_ok_feedback {
            accent_cyan
        } else if lock_hov {
            text_primary
        } else {
            text_secondary
        },
    );

    // Remote Shutdown (2-click confirm safety)
    let shut_hov = hovered == Some(HudButton::Shutdown);
    let shut_armed = state.is_shutdown_armed();
    let (shut_fill, shut_outline, shut_fg) = if shut_armed {
        (
            if shut_hov { armed_hover_bg } else { armed_bg },
            armed_border,
            armed_text,
        )
    } else {
        (
            if shut_hov { btn_hover_bg } else { btn_bg },
            if shut_hov { btn_hover_border } else { btn_border },
            if shut_hov { danger_text } else { text_secondary },
        )
    };
    draw_btn(
        layout.btn_shutdown,
        state.shutdown_button_label(),
        shut_fill,
        shut_outline,
        shut_fg,
    );

    // Pin / Auto-hide toggle
    let is_pinned = state.mode == HudVisibilityMode::Pinned;
    let pin_hov = hovered == Some(HudButton::Pin);
    let pin_label = if is_pinned { "已固" } else { "固定" };
    let (pin_fill, pin_outline, pin_fg) = if is_pinned {
        (
            if pin_hov { btn_hover_bg } else { pin_active_bg },
            pin_active_border,
            accent_cyan,
        )
    } else {
        (
            if pin_hov { btn_hover_bg } else { btn_bg },
            if pin_hov { btn_hover_border } else { btn_border },
            text_secondary,
        )
    };
    draw_btn(layout.btn_pin, pin_label, pin_fill, pin_outline, pin_fg);

    // Explicit Hide button
    let hide_hov = hovered == Some(HudButton::Hide);
    draw_btn(
        layout.btn_hide,
        "隐藏",
        if hide_hov { btn_hover_bg } else { btn_bg },
        if hide_hov { btn_hover_border } else { btn_border },
        if hide_hov { text_primary } else { text_secondary },
    );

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
            true,
            false,
        )
    }

    #[test]
    fn metric_is_concise_and_eliminates_redundant_metadata() {
        let mut state = sample_state();
        assert_eq!(state.format_compact_metric(), "--ms · 60fps");
        assert_eq!(state.format_summary(), "--ms · 60fps");

        state.rtt_ms = Some(6);
        state.live_fps = 59.8;
        let summary = state.format_summary();
        assert_eq!(summary, "6ms · 60fps");
        assert!(!summary.contains("Workstation-Pro"));
        assert!(!summary.contains("HEVC"));
        assert!(!summary.contains("2560"));
        assert_eq!(state.latency_level(), LatencyLevel::Good);

        state.rtt_ms = Some(35);
        assert_eq!(state.latency_level(), LatencyLevel::Moderate);
        state.rtt_ms = Some(82);
        assert_eq!(state.latency_level(), LatencyLevel::Poor);
    }

    #[test]
    fn auto_hide_lifecycle_initial_peek_collapse_hover_and_leave() {
        let mut state = sample_state();
        // Starts in AutoHide mode, briefly expanded
        assert_eq!(state.mode, HudVisibilityMode::AutoHide);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);
        assert!(state.visible);

        // Still expanded before 2.5s
        let (vis_changed, _) = state.tick(2_000, false, false);
        assert!(!vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);

        // Collapses to slim pull-tab at 2.5s
        let (vis_changed, _) = state.tick(HUD_INITIAL_PEEK_MS, false, false);
        assert!(vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::CollapsedTab);
        assert!(state.visible);

        // Moving pointer into top-center hotzone expands it again
        assert!(state.on_parent_mouse_move(true, false, 3_000));
        assert_eq!(state.visual_state(), HudVisualState::Expanded);

        // Hovering HUD pill pauses collapse indefinitely
        let (vis_c, hov_c) = state.on_hud_mouse_move(Some(HudButton::Fullscreen), 3_200);
        assert!(!vis_c);
        assert!(hov_c);
        let (vis_changed, _) = state.tick(10_000, true, false);
        assert!(!vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);

        // Leaving HUD schedules auto-collapse after 1.2s
        let (_, hov_c) = state.on_hud_mouse_leave(10_000);
        assert!(hov_c);
        assert_eq!(state.hovered_button, None);
        let (vis_changed, _) = state.tick(11_100, false, false);
        assert!(!vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);

        let (vis_changed, _) = state.tick(10_000 + HUD_LEAVE_COLLAPSE_MS, false, false);
        assert!(vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::CollapsedTab);
    }

    #[test]
    fn pin_and_explicit_hide_and_hotkey_toggle_behave_reliably() {
        let mut state = sample_state();

        // Pin keeps pill expanded permanently
        assert_eq!(state.toggle_pin(500), HudVisibilityMode::Pinned);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);
        let (vis_changed, _) = state.tick(99_999, false, false);
        assert!(!vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);

        // Explicit Hide hides even the pull-tab
        state.hide_explicitly();
        assert_eq!(state.mode, HudVisibilityMode::Hidden);
        assert_eq!(state.visual_state(), HudVisualState::Hidden);
        assert!(!state.visible);

        // Hotkey Ctrl+Alt+Shift+S restores previous Pinned mode
        assert_eq!(state.toggle_visibility_hotkey(100_000), HudVisualState::Expanded);
        assert_eq!(state.mode, HudVisibilityMode::Pinned);
        assert!(state.visible);

        // Unpin back to AutoHide
        assert_eq!(state.toggle_pin(100_100), HudVisibilityMode::AutoHide);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);

        // Hotkey while AutoHide hides completely
        assert_eq!(state.toggle_visibility_hotkey(100_200), HudVisualState::Hidden);
        assert!(!state.visible);

        // Hotkey again restores AutoHide expanded for initial peek
        assert_eq!(state.toggle_visibility_hotkey(101_000), HudVisualState::Expanded);
        assert_eq!(state.mode, HudVisibilityMode::AutoHide);
        assert!(state.visible);
        let (vis_changed, _) = state.tick(101_000 + HUD_INITIAL_PEEK_MS, false, false);
        assert!(vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::CollapsedTab);
    }

    #[test]
    fn hidden_hud_ignores_brief_sweeps_and_restores_on_top_edge_dwell() {
        let mut state = sample_state();
        state.hide_explicitly();
        assert_eq!(state.visual_state(), HudVisualState::Hidden);

        // If cursor is still sitting at the top edge right when hidden, it must NOT pop back up
        let (vis_changed, _) = state.tick(500, false, true);
        assert!(!vis_changed);
        let (vis_changed, _) = state.tick(5_000, false, true);
        assert!(!vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::Hidden);

        // Move cursor away from edge first
        let (vis_changed, _) = state.tick(5_100, false, false);
        assert!(!vis_changed);

        // Brief sweep across top-center edge (< 750ms) does NOT pop up the HUD
        assert!(!state.on_parent_mouse_move(true, true, 6_000));
        assert!(!state.on_parent_mouse_move(true, true, 6_400));
        assert!(!state.on_parent_mouse_move(false, false, 6_500));
        assert_eq!(state.visual_state(), HudVisualState::Hidden);

        // Continuous dwell >= 750ms at the top-center edge restores AutoHide Expanded
        assert!(!state.on_parent_mouse_move(true, true, 7_000));
        let (vis_changed, _) = state.tick(7_000 + HUD_HIDDEN_EDGE_REVEAL_MS, false, true);
        assert!(vis_changed);
        assert_eq!(state.mode, HudVisibilityMode::AutoHide);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);
    }

    #[test]
    fn shutdown_button_requires_two_clicks_within_4s_and_prevents_premature_collapse() {
        let mut state = sample_state();
        assert!(!state.is_shutdown_armed());
        assert_eq!(state.shutdown_button_label(), "关机");

        // First click arms confirmation
        assert_eq!(
            state.on_shutdown_button_click(1_000),
            ShutdownClickOutcome::Armed
        );
        assert!(state.is_shutdown_armed());
        assert_eq!(state.shutdown_button_label(), "确认关机?");

        // Does NOT auto-collapse while waiting for second click
        let (vis_changed, _) = state.tick(4_500, false, false);
        assert!(!vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);
        assert!(state.is_shutdown_armed());

        // Timeout after 4s disarms safely
        let (_, needs_repaint) = state.tick(1_000 + HUD_SHUTDOWN_CONFIRM_MS + 1, false, false);
        assert!(needs_repaint);
        assert!(!state.is_shutdown_armed());
        assert_eq!(state.shutdown_button_label(), "关机");

        // Re-arm and confirm within 4s
        assert_eq!(
            state.on_shutdown_button_click(6_000),
            ShutdownClickOutcome::Armed
        );
        assert_eq!(
            state.on_shutdown_button_click(8_500),
            ShutdownClickOutcome::Confirmed
        );
        assert!(!state.is_shutdown_armed());
        assert_eq!(state.shutdown_button_label(), "关机中");
    }

    #[test]
    fn layout_hit_testing_covers_all_buttons_without_overlap_and_scales_cleanly() {
        let local = HudLayout::compute_local(HudLayout::PILL_WIDTH, HudLayout::PILL_HEIGHT);
        assert_eq!(local.pill_left, 0);
        assert_eq!(local.pill_right, HudLayout::PILL_WIDTH);
        assert_eq!(local.btn_disconnect.2, HudLayout::PILL_WIDTH - 8);

        let buttons = [
            (local.btn_fullscreen, HudButton::Fullscreen),
            (local.btn_mouse, HudButton::MouseMode),
            (local.btn_privacy, HudButton::Privacy),
            (local.btn_lock, HudButton::Lock),
            (local.btn_shutdown, HudButton::Shutdown),
            (local.btn_pin, HudButton::Pin),
            (local.btn_hide, HudButton::Hide),
            (local.btn_disconnect, HudButton::Disconnect),
        ];

        // Verify strictly increasing non-overlapping horizontal order & exact hit-test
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

        // Left health metric region is not a button
        assert_eq!(local.hit_test_button(40, 16), None);

        // Collapsed tab and hotzone geometry
        let tab = HudLayout::compute_tab_rect(1920, 1.0);
        assert_eq!(tab, (928, 0, 992, 8));
        assert!(HudLayout::is_in_top_hotzone(960, 4, 1920, 1.0));
        assert!(!HudLayout::is_in_top_hotzone(960, 28, 1920, 1.0));
        assert!(HudLayout::is_in_hidden_edge_zone(960, 1, 1920, 1.0));
        assert!(!HudLayout::is_in_hidden_edge_zone(960, 10, 1920, 1.0));

        // High-DPI scaling (1.5x)
        let scaled = HudLayout::compute_scaled(2560, 1.5);
        assert_eq!(scaled.pill_right - scaled.pill_left, 792);
        assert_eq!(scaled.pill_bottom - scaled.pill_top, 48);
    }

    #[test]
    fn privacy_and_lock_feedback_badges_update_and_expire_cleanly() {
        let mut state = sample_state();
        assert!(!state.privacy_active);
        assert!(state.privacy_supported);
        assert_eq!(state.privacy_button_label(), "隐私");
        assert_eq!(state.lock_button_label(), "锁屏");

        // Enable privacy with brief badge feedback (hovering keeps pill expanded during test)
        state.hovered = true;
        state.apply_privacy_state(true, true, 1_000);
        assert!(state.privacy_active);
        assert!(state.privacy_supported);
        assert_eq!(state.privacy_button_label(), "隐私开");

        // Still showing feedback right at deadline
        let (_, repaint) = state.tick(1_000 + HUD_FEEDBACK_MS, true, false);
        assert!(!repaint);
        assert_eq!(state.privacy_button_label(), "隐私开");

        // Expires after HUD_FEEDBACK_MS -> settles on steady "隐私中"
        let (_, repaint) = state.tick(1_000 + HUD_FEEDBACK_MS + 1, true, false);
        assert!(repaint);
        assert!(state.privacy_feedback.is_none());
        assert_eq!(state.privacy_button_label(), "隐私中");

        // Disable privacy with feedback -> expires back to "隐私"
        state.apply_privacy_state(false, true, 5_000);
        assert!(!state.privacy_active);
        assert_eq!(state.privacy_button_label(), "隐私关");
        let (_, repaint) = state.tick(5_000 + HUD_FEEDBACK_MS + 1, true, false);
        assert!(repaint);
        assert_eq!(state.privacy_button_label(), "隐私");

        // Legacy 404 host flips privacy_supported = false and shows "不支持"
        state.mark_privacy_unsupported(true, 9_000);
        assert!(!state.privacy_supported);
        assert!(!state.privacy_active);
        assert_eq!(state.privacy_button_label(), "不支持");
        let (_, repaint) = state.tick(9_000 + HUD_FEEDBACK_MS + 1, true, false);
        assert!(repaint);
        assert!(state.privacy_feedback.is_none());
        assert_eq!(state.privacy_button_label(), "隐私");

        // Lock button feedback ("已锁屏") and expiry
        state.set_lock_feedback("已锁屏", 12_000);
        assert_eq!(state.lock_button_label(), "已锁屏");
        let (_, repaint) = state.tick(12_000 + HUD_FEEDBACK_MS + 1, true, false);
        assert!(repaint);
        assert!(state.lock_feedback.is_none());
        assert_eq!(state.lock_button_label(), "锁屏");

        // Peek for feedback expands collapsed AutoHide pill, but respects Hidden mode
        state.hovered = false;
        state.expanded = false;
        assert_eq!(state.visual_state(), HudVisualState::CollapsedTab);
        state.peek_for_feedback(20_000);
        assert_eq!(state.visual_state(), HudVisualState::Expanded);
        let (vis_changed, _) = state.tick(20_000 + HUD_FEEDBACK_MS, false, false);
        assert!(vis_changed);
        assert_eq!(state.visual_state(), HudVisualState::CollapsedTab);

        state.hide_explicitly();
        state.peek_for_feedback(25_000);
        assert_eq!(state.visual_state(), HudVisualState::Hidden);
    }
}
