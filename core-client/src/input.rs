//! Win32 keyboard & mouse input translation directly into `moonlight-common-c` `LiSend*` calls.
//!
//! Defaults (matching PrismDesk personal remote desktop ergonomics):
//! - **1:1 absolute mouse** (`absolute_mouse = true`) by default — no cursor drift or acceleration.
//! - **`capture_sys_keys = false`** by default — `Alt+Tab` and `Win` stay local unless toggled.
//! - **Left `Ctrl+Alt+Shift` shortcuts** intercepted locally before forwarding:
//!   - `Q`: Local disconnect (`LiStopConnection`, NEVER `/cancel`)
//!   - `X`: Toggle Windowed / Borderless Fullscreen
//!   - `M`: Toggle 1:1 Absolute vs Relative Mouse
//!   - `S`: Toggle in-window top-center HUD pill
//!   - `K`: Toggle system key capture (`Alt+Tab` / `Win`)

use crate::ffi;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalShortcutAction {
    DisconnectLocal,
    ToggleFullscreen,
    ToggleMouseMode,
    ToggleHud,
    ToggleCaptureSysKeys,
}

#[derive(Debug, Clone)]
pub struct InputState {
    pub absolute_mouse: bool,
    pub capture_sys_keys: bool,
    pub left_ctrl_down: bool,
    pub left_alt_down: bool,
    pub left_shift_down: bool,
    pub right_ctrl_down: bool,
    pub right_alt_down: bool,
    pub right_shift_down: bool,
    pub meta_down: bool,
    pub last_mouse_x: Option<i32>,
    pub last_mouse_y: Option<i32>,
}

impl InputState {
    pub fn new(absolute_mouse: bool, capture_sys_keys: bool) -> Self {
        Self {
            absolute_mouse,
            capture_sys_keys,
            left_ctrl_down: false,
            left_alt_down: false,
            left_shift_down: false,
            right_ctrl_down: false,
            right_alt_down: false,
            right_shift_down: false,
            meta_down: false,
            last_mouse_x: None,
            last_mouse_y: None,
        }
    }

    pub fn left_chord_active(&self) -> bool {
        self.left_ctrl_down && self.left_alt_down && self.left_shift_down
    }

    pub fn current_modifiers(&self, is_extended: bool) -> i8 {
        let mut mods: i8 = 0;
        if self.left_shift_down || self.right_shift_down {
            mods |= ffi::MODIFIER_SHIFT;
        }
        if self.left_ctrl_down || self.right_ctrl_down {
            mods |= ffi::MODIFIER_CTRL;
        }
        if self.left_alt_down || self.right_alt_down {
            mods |= ffi::MODIFIER_ALT;
        }
        if self.meta_down {
            mods |= ffi::MODIFIER_META;
        }
        if is_extended {
            mods |= ffi::MODIFIER_EXTENDED;
        }
        mods
    }

    /// Processes a Win32 key event (`vk` + `lparam` + `is_down`).
    /// Returns `Some(LocalShortcutAction)` if intercepted as a local PrismDesk shortcut,
    /// or `None` if forwarded (or deliberately kept local when `capture_sys_keys == false`).
    pub fn handle_key_event(
        &mut self,
        vk: u16,
        lparam: isize,
        is_down: bool,
        forward_to_stream: bool,
    ) -> Option<LocalShortcutAction> {
        let is_extended = ((lparam >> 24) & 1) != 0;
        let scancode = ((lparam >> 16) & 0xFF) as u16;

        // Track left vs right modifiers accurately
        match vk {
            0x10 => {
                // VK_SHIFT: scancode 0x36 = Right Shift, 0x2A = Left Shift
                if scancode == 0x36 {
                    self.right_shift_down = is_down;
                } else {
                    self.left_shift_down = is_down;
                }
            }
            0xA0 => self.left_shift_down = is_down,  // VK_LSHIFT
            0xA1 => self.right_shift_down = is_down, // VK_RSHIFT
            0x11 => {
                // VK_CONTROL: extended = Right Ctrl
                if is_extended {
                    self.right_ctrl_down = is_down;
                } else {
                    self.left_ctrl_down = is_down;
                }
            }
            0xA2 => self.left_ctrl_down = is_down,  // VK_LCONTROL
            0xA3 => self.right_ctrl_down = is_down, // VK_RCONTROL
            0x12 => {
                // VK_MENU (Alt): extended = Right Alt
                if is_extended {
                    self.right_alt_down = is_down;
                } else {
                    self.left_alt_down = is_down;
                }
            }
            0xA4 => self.left_alt_down = is_down,  // VK_LMENU
            0xA5 => self.right_alt_down = is_down, // VK_RMENU
            0x5B | 0x5C => self.meta_down = is_down, // VK_LWIN / VK_RWIN
            _ => {}
        }

        // Intercept Left Ctrl+Alt+Shift shortcuts on key-down
        if is_down && self.left_chord_active() {
            if let Some(action) = match_left_chord_shortcut(vk) {
                return Some(action);
            }
        }

        // When capture_sys_keys is false, never forward Win key or Alt+Tab to remote host
        if !self.capture_sys_keys {
            if matches!(vk, 0x5B | 0x5C) {
                return None;
            }
            if vk == 0x09 && (self.left_alt_down || self.right_alt_down) {
                // Alt+Tab stays local
                return None;
            }
        }

        if forward_to_stream {
            let action = if is_down {
                ffi::KEY_ACTION_DOWN
            } else {
                ffi::KEY_ACTION_UP
            };
            let mods = self.current_modifiers(is_extended);
            // Moonlight expects Windows VK codes directly (0x8000 | vk is also accepted,
            // standard LiSendKeyboardEvent takes raw Win32 VK in low byte).
            let key_code = (vk as i16) | (0x8000u16 as i16);
            unsafe {
                ffi::LiSendKeyboardEvent(key_code, action, mods);
            }
        }

        None
    }

    /// Handles mouse movement inside the streaming viewport (`client_w x client_h`).
    pub fn handle_mouse_move(
        &mut self,
        x: i32,
        y: i32,
        client_w: i32,
        client_h: i32,
        forward_to_stream: bool,
    ) {
        if client_w <= 0 || client_h <= 0 {
            return;
        }
        let clamped_x = x.clamp(0, client_w);
        let clamped_y = y.clamp(0, client_h);

        if self.absolute_mouse {
            if forward_to_stream {
                unsafe {
                    ffi::LiSendMousePositionEvent(
                        clamped_x as i16,
                        clamped_y as i16,
                        client_w as i16,
                        client_h as i16,
                    );
                }
            }
        } else {
            if let (Some(px), Some(py)) = (self.last_mouse_x, self.last_mouse_y) {
                let dx = (clamped_x - px).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                let dy = (clamped_y - py).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                if forward_to_stream && (dx != 0 || dy != 0) {
                    unsafe {
                        ffi::LiSendMouseMoveEvent(dx, dy);
                    }
                }
            }
        }

        self.last_mouse_x = Some(clamped_x);
        self.last_mouse_y = Some(clamped_y);
    }

    pub fn handle_mouse_button(&self, button: i32, is_down: bool, forward_to_stream: bool) {
        if !forward_to_stream {
            return;
        }
        let action = if is_down {
            ffi::BUTTON_ACTION_PRESS
        } else {
            ffi::BUTTON_ACTION_RELEASE
        };
        unsafe {
            ffi::LiSendMouseButtonEvent(action, button);
        }
    }

    pub fn handle_mouse_wheel(&self, delta: i16, horizontal: bool, forward_to_stream: bool) {
        if !forward_to_stream || delta == 0 {
            return;
        }
        unsafe {
            if horizontal {
                ffi::LiSendHighResHScrollEvent(delta);
            } else {
                ffi::LiSendHighResScrollEvent(delta);
            }
        }
    }

    pub fn reset_modifiers(&mut self) {
        self.left_ctrl_down = false;
        self.left_alt_down = false;
        self.left_shift_down = false;
        self.right_ctrl_down = false;
        self.right_alt_down = false;
        self.right_shift_down = false;
        self.meta_down = false;
        self.last_mouse_x = None;
        self.last_mouse_y = None;
    }
}

/// Maps Win32 virtual key under Left `Ctrl+Alt+Shift` to a local PrismDesk shortcut action.
pub fn match_left_chord_shortcut(vk: u16) -> Option<LocalShortcutAction> {
    match vk {
        0x51 => Some(LocalShortcutAction::DisconnectLocal), // 'Q'
        0x58 => Some(LocalShortcutAction::ToggleFullscreen), // 'X'
        0x4D => Some(LocalShortcutAction::ToggleMouseMode),  // 'M'
        0x53 => Some(LocalShortcutAction::ToggleHud),        // 'S'
        0x4B => Some(LocalShortcutAction::ToggleCaptureSysKeys), // 'K'
        _ => None,
    }
}
