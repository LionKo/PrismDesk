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
//!   - `P`: Toggle remote privacy mode (blackout / host mute / input guard)

use crate::ffi;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalShortcutAction {
    DisconnectLocal,
    ToggleFullscreen,
    ToggleMouseMode,
    ToggleHud,
    ToggleCaptureSysKeys,
    TogglePrivacy,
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

    /// Returns true when any Ctrl + Alt + Shift chord is held (safe with AltGr since Shift is required).
    pub fn shortcut_chord_active(&self) -> bool {
        (self.left_ctrl_down || self.right_ctrl_down)
            && (self.left_alt_down || self.right_alt_down)
            && (self.left_shift_down || self.right_shift_down)
    }

    /// Synchronizes modifier flags from live OS key state (e.g. Win32 `GetKeyState`),
    /// preventing missed modifier edges across focus transitions (`WM_KILLFOCUS`).
    pub fn sync_modifiers(
        &mut self,
        lctrl: bool,
        rctrl: bool,
        lalt: bool,
        ralt: bool,
        lshift: bool,
        rshift: bool,
    ) {
        self.left_ctrl_down = lctrl;
        self.right_ctrl_down = rctrl;
        self.left_alt_down = lalt;
        self.right_alt_down = ralt;
        self.left_shift_down = lshift;
        self.right_shift_down = rshift;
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
        let is_repeat = ((lparam >> 30) & 1) != 0;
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

        // Intercept Ctrl+Alt+Shift shortcuts on initial key-down (ignore auto-repeat so toggles never flicker)
        if is_down && self.shortcut_chord_active() {
            if let Some(action) = match_left_chord_shortcut(vk) {
                if is_repeat {
                    return None;
                }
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
            let resolved_vk = resolve_specific_vk(vk, scancode, is_extended);
            let mods = self.current_modifiers(is_extended);
            // Moonlight expects Windows VK codes with 0x8000 flag; resolved L/R modifier
            // VKs ensure Right Ctrl/Alt/Shift preserve extended-key semantics on host SendInput.
            let key_code = (resolved_vk as i16) | (0x8000u16 as i16);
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
        let (clamped_x, clamped_y) = clamp_client_mouse_coords(x, y, client_w, client_h);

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

/// Resolves generic Win32 modifier VKs (`VK_SHIFT`, `VK_CONTROL`, `VK_MENU`) into
/// explicit left/right VKs (`VK_LSHIFT`/`VK_RSHIFT`, `VK_LCONTROL`/`VK_RCONTROL`,
/// `VK_LMENU`/`VK_RMENU`) using scancode & extended-key bit so host `SendInput`
/// preserves exact left/right and extended-key semantics.
pub fn resolve_specific_vk(vk: u16, scancode: u16, is_extended: bool) -> u16 {
    match vk {
        0x10 => {
            if scancode == 0x36 {
                0xA1 // VK_RSHIFT
            } else {
                0xA0 // VK_LSHIFT
            }
        }
        0x11 => {
            if is_extended {
                0xA3 // VK_RCONTROL
            } else {
                0xA2 // VK_LCONTROL
            }
        }
        0x12 => {
            if is_extended {
                0xA5 // VK_RMENU
            } else {
                0xA4 // VK_LMENU
            }
        }
        other => other,
    }
}

/// Clamps client viewport coordinates into valid pixel indices `[0, width - 1]` x `[0, height - 1]`.
pub fn clamp_client_mouse_coords(x: i32, y: i32, client_w: i32, client_h: i32) -> (i32, i32) {
    let max_x = (client_w - 1).max(0);
    let max_y = (client_h - 1).max(0);
    (x.clamp(0, max_x), y.clamp(0, max_y))
}

/// Maps Win32 virtual key under `Ctrl+Alt+Shift` to a local PrismDesk shortcut action.
pub fn match_left_chord_shortcut(vk: u16) -> Option<LocalShortcutAction> {
    match vk {
        0x51 => Some(LocalShortcutAction::DisconnectLocal), // 'Q'
        0x58 => Some(LocalShortcutAction::ToggleFullscreen), // 'X'
        0x4D => Some(LocalShortcutAction::ToggleMouseMode),  // 'M'
        0x53 => Some(LocalShortcutAction::ToggleHud),        // 'S'
        0x4B => Some(LocalShortcutAction::ToggleCaptureSysKeys), // 'K'
        0x50 => Some(LocalShortcutAction::TogglePrivacy),    // 'P'
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_hud_shortcut_works_with_synced_modifiers_and_ignores_auto_repeat() {
        let mut input = InputState::new(true, false);

        // Simulate modifier state synced after focus recovery (e.g. Right Shift + Left Ctrl + Left Alt)
        input.reset_modifiers();
        input.sync_modifiers(true, false, true, false, false, true);
        assert!(input.shortcut_chord_active());

        // First keydown of 'S' triggers ToggleHud
        assert_eq!(
            input.handle_key_event(0x53, 0, true, false),
            Some(LocalShortcutAction::ToggleHud)
        );
        // Key auto-repeat (bit 30 = 1) is swallowed and does NOT bounce the HUD back visible
        let repeat_lparam = 1isize << 30;
        assert_eq!(input.handle_key_event(0x53, repeat_lparam, true, false), None);
    }

    #[test]
    fn toggle_privacy_shortcut_supports_left_and_right_modifiers_and_ignores_auto_repeat() {
        let mut input = InputState::new(true, false);

        // Left Ctrl + Left Alt + Left Shift + P
        input.sync_modifiers(true, false, true, false, true, false);
        assert_eq!(
            input.handle_key_event(0x50, 0, true, false),
            Some(LocalShortcutAction::TogglePrivacy)
        );
        // Auto-repeat ignored
        let repeat_lparam = 1isize << 30;
        assert_eq!(input.handle_key_event(0x50, repeat_lparam, true, false), None);

        // Right Ctrl + Right Alt + Right Shift + P
        input.reset_modifiers();
        input.sync_modifiers(false, true, false, true, false, true);
        assert_eq!(
            input.handle_key_event(0x50, 0, true, false),
            Some(LocalShortcutAction::TogglePrivacy)
        );

        // Mixed Left Ctrl + Right Alt + Right Shift + P via key events
        input.reset_modifiers();
        assert_eq!(input.handle_key_event(0x11, 0, true, false), None); // Left Ctrl
        assert_eq!(input.handle_key_event(0x12, 1isize << 24, true, false), None); // Right Alt (extended)
        assert_eq!(input.handle_key_event(0x10, 0x0036 << 16, true, false), None); // Right Shift (scancode 0x36)
        assert_eq!(
            input.handle_key_event(0x50, 0, true, false),
            Some(LocalShortcutAction::TogglePrivacy)
        );

        // Missing Shift -> does NOT trigger TogglePrivacy
        input.reset_modifiers();
        input.sync_modifiers(true, false, true, false, false, false);
        assert_eq!(input.handle_key_event(0x50, 0, true, false), None);
    }
}
