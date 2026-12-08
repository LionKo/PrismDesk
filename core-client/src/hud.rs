//! Native in-window top-center HUD pill for the PrismDesk Win32 streaming window.
//!
//! Renders a crisp Obsidian-glass status & quick-control pill (`#0B0E14` / `#161E2E` / `#22D3EE`)
//! showing live host, codec, resolution/FPS, ENet RTT, and clickable controls for
//! Fullscreen toggle, 1:1/Relative Mouse toggle, and Local Disconnect.

#[cfg(windows)]
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    RoundRect, SelectObject, SetBkMode, SetTextColor, DT_CENTER, DT_SINGLELINE, DT_VCENTER,
    FW_MEDIUM, FW_SEMIBOLD, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};

#[derive(Debug, Clone)]
pub struct HudState {
    pub visible: bool,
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
}

impl HudState {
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
        }
    }

    pub fn format_summary(&self) -> String {
        let fps_display = if self.live_fps >= 1.0 {
            format!("{:.0}fps", self.live_fps)
        } else {
            format!("{}fps", self.target_fps)
        };
        let rtt_display = match self.rtt_ms {
            Some(ms) => format!("{ms}ms"),
            None => "--ms".to_string(),
        };
        format!(
            "{} · {} · {}x{} {} · RTT {}",
            self.host_name, self.codec_label, self.width, self.height, fps_display, rtt_display
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudButton {
    Fullscreen,
    MouseMode,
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
    pub btn_disconnect: (i32, i32, i32, i32),
}

impl HudLayout {
    pub const PILL_WIDTH: i32 = 640;
    pub const PILL_HEIGHT: i32 = 34;
    pub const TOP_MARGIN: i32 = 10;

    pub fn compute(client_width: i32) -> Self {
        let width = Self::PILL_WIDTH.min((client_width - 24).max(340));
        let left = (client_width - width) / 2;
        let top = Self::TOP_MARGIN;
        let right = left + width;
        let bottom = top + Self::PILL_HEIGHT;

        let btn_h = 24;
        let btn_top = top + (Self::PILL_HEIGHT - btn_h) / 2;
        let btn_bottom = btn_top + btn_h;

        let disc_w = 58;
        let mouse_w = 72;
        let fs_w = 58;
        let gap = 6;
        let pad_r = 8;

        let disc_r = right - pad_r;
        let disc_l = disc_r - disc_w;

        let mouse_r = disc_l - gap;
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
            btn_disconnect: (disc_l, btn_top, disc_r, btn_bottom),
        }
    }

    pub fn hit_test_pill(&self, x: i32, y: i32) -> bool {
        x >= self.pill_left && x <= self.pill_right && y >= self.pill_top && y <= self.pill_bottom
    }

    pub fn hit_test_button(&self, x: i32, y: i32) -> Option<HudButton> {
        if point_in_rect(x, y, self.btn_disconnect) {
            Some(HudButton::Disconnect)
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

/// Paints the top-center Obsidian-glass HUD pill directly onto the HUD child window DC.
#[cfg(windows)]
pub unsafe fn paint_hud_window(hwnd: HWND, state: &HudState) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_invalid() {
        return;
    }

    let mut rc = RECT::default();
    let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;

    // Colorref is 0x00BBGGRR
    let bg_color = COLORREF(0x001B140E); // #0E141B Obsidian
    let border_color = COLORREF(0x00463426); // subtle slate border
    let btn_bg = COLORREF(0x002B2017);
    let accent_cyan = COLORREF(0x00EED322); // #22D3EE
    let danger_bg = COLORREF(0x0028204B); // deep crimson tint
    let danger_text = COLORREF(0x008A8AFF); // soft red
    let text_primary = COLORREF(0x00F4EFEA);

    let bg_brush = CreateSolidBrush(bg_color);
    let border_pen = CreatePen(PS_SOLID, 1, border_color);
    let old_brush = SelectObject(hdc, bg_brush);
    let old_pen = SelectObject(hdc, border_pen);
    let _ = RoundRect(hdc, 0, 0, w, h, 14, 14);

    let font_name: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
    let font = CreateFontW(
        -13,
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
    let bold_font = CreateFontW(
        -12,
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

    let old_font = SelectObject(hdc, font);
    SetBkMode(hdc, TRANSPARENT);

    // Draw status text on left side of the pill
    let layout = HudLayout::compute(w);
    let text_right = (layout.btn_fullscreen.0 - layout.pill_left - 8).max(120);
    let mut text_rect = RECT {
        left: 12,
        top: 0,
        right: text_right,
        bottom: h,
    };
    SetTextColor(hdc, text_primary);
    let mut summary_wide: Vec<u16> = state.format_summary().encode_utf16().collect();
    DrawTextW(
        hdc,
        &mut summary_wide,
        &mut text_rect,
        DT_VCENTER | DT_SINGLELINE,
    );

    // Helper to draw a pill button relative to HUD child window
    let draw_btn = |rect_in_parent: (i32, i32, i32, i32),
                    label: &str,
                    fill: COLORREF,
                    fg: COLORREF| {
        let bx0 = rect_in_parent.0 - layout.pill_left;
        let by0 = rect_in_parent.1 - layout.pill_top;
        let bx1 = rect_in_parent.2 - layout.pill_left;
        let by1 = rect_in_parent.3 - layout.pill_top;

        let b_brush = CreateSolidBrush(fill);
        let prev_b = SelectObject(hdc, b_brush);
        let _ = RoundRect(hdc, bx0, by0, bx1, by1, 8, 8);
        SelectObject(hdc, prev_b);
        let _ = DeleteObject(b_brush);

        let mut brect = RECT {
            left: bx0,
            top: by0,
            right: bx1,
            bottom: by1,
        };
        SelectObject(hdc, bold_font);
        SetTextColor(hdc, fg);
        let mut wlabel: Vec<u16> = label.encode_utf16().collect();
        DrawTextW(
            hdc,
            &mut wlabel,
            &mut brect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    };

    let fs_label = if state.is_fullscreen { "窗口" } else { "全屏" };
    let mouse_label = if state.absolute_mouse {
        "1:1鼠标"
    } else {
        "相对鼠标"
    };
    draw_btn(layout.btn_fullscreen, fs_label, btn_bg, text_primary);
    draw_btn(layout.btn_mouse, mouse_label, btn_bg, accent_cyan);
    draw_btn(layout.btn_disconnect, "断开", danger_bg, danger_text);

    SelectObject(hdc, old_font);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(font);
    let _ = DeleteObject(bold_font);
    let _ = DeleteObject(bg_brush);
    let _ = DeleteObject(border_pen);

    let _ = EndPaint(hwnd, &ps);
}
