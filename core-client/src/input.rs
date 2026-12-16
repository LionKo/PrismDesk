//! Win32 keyboard & mouse input translation directly into `moonlight-common-c` `LiSend*` calls.
//!
//! Defaults (matching PrismDesk personal remote desktop ergonomics):
//! - **1:1 absolute mouse** always enabled — no cursor drift or acceleration.
//! - **`capture_sys_keys = false`** by default — `Alt+Tab` and `Win` stay local unless toggled.
//! - **`Ctrl+Alt+Shift` shortcuts** intercepted locally before forwarding:
//!   - `Q`: Local disconnect (`LiStopConnection`, NEVER `/cancel`)
//!   - `X`: Toggle Windowed / Borderless Fullscreen
//!   - `K`: Toggle system key capture (`Alt+Tab` / `Win`)
//!   - `P`: Toggle remote privacy mode (blackout / host mute / input guard)

use crate::ffi;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalShortcutAction {
    DisconnectLocal,
    ToggleFullscreen,
    ToggleCaptureSysKeys,
    TogglePrivacy,
    TogglePerfHud,
    SwitchDisplayNext,
    SwitchDisplayIndex(usize),
}

#[derive(Debug, Clone)]
pub struct InputState {
    pub capture_sys_keys: bool,
    pub left_ctrl_down: bool,
    pub left_alt_down: bool,
    pub left_shift_down: bool,
    pub right_ctrl_down: bool,
    pub right_alt_down: bool,
    pub right_shift_down: bool,
    pub meta_down: bool,
    /// Currently pressed resolved Windows VK codes forwarded to the remote host,
    /// tracked so focus loss (`WM_KILLFOCUS`) can cleanly release every held key.
    pressed_vks: Vec<u16>,
}

impl InputState {
    pub fn new(capture_sys_keys: bool) -> Self {
        Self {
            capture_sys_keys,
            left_ctrl_down: false,
            left_alt_down: false,
            left_shift_down: false,
            right_ctrl_down: false,
            right_alt_down: false,
            right_shift_down: false,
            meta_down: false,
            pressed_vks: Vec::new(),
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

        // Never forward Win32 VK_PROCESSKEY (0xE5) IME sentinel events to the remote host
        if vk == 0xE5 {
            return None;
        }

        if forward_to_stream {
            let action = if is_down {
                ffi::KEY_ACTION_DOWN
            } else {
                ffi::KEY_ACTION_UP
            };
            let resolved_vk = resolve_specific_vk(vk, scancode, is_extended);
            if is_down {
                if !self.pressed_vks.contains(&resolved_vk) {
                    self.pressed_vks.push(resolved_vk);
                }
            } else {
                self.pressed_vks.retain(|&k| k != resolved_vk);
            }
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

    /// Sends UTF-8 text (e.g. committed local IME composition) in <=32-byte UTF-8 chunks
    /// via Moonlight's `LiSendUtf8TextEvent`.
    pub fn send_utf8_text(&self, text: &str, forward_to_stream: bool) {
        if !forward_to_stream || text.is_empty() {
            return;
        }
        for chunk in chunk_utf8_text(text, 32) {
            unsafe {
                ffi::LiSendUtf8TextEvent(chunk.as_ptr() as *const std::ffi::c_char, chunk.len() as u32);
            }
        }
    }

    /// Releases every currently pressed key & modifier on the remote host (preventing stuck
    /// keys/modifiers when the user Alt-Tabs away or clicks another local window).
    /// When releasing `Alt` without `Ctrl`, injects a brief virtual `LCtrl` neutralization pulse
    /// so releasing `Alt` never leaves the remote app's menu bar focused.
    pub fn release_all_pressed_keys(&mut self, forward_to_stream: bool) -> Vec<u16> {
        let mut to_release = std::mem::take(&mut self.pressed_vks);
        let mod_vks: &[(bool, u16)] = &[
            (self.left_shift_down, 0xA0),
            (self.right_shift_down, 0xA1),
            (self.left_ctrl_down, 0xA2),
            (self.right_ctrl_down, 0xA3),
            (self.left_alt_down, 0xA4),
            (self.right_alt_down, 0xA5),
            (self.meta_down, 0x5B),
        ];
        for &(down, vk) in mod_vks {
            if down && !to_release.contains(&vk) {
                to_release.push(vk);
            }
        }
        let had_alt_without_ctrl = (to_release.contains(&0xA4) || to_release.contains(&0xA5))
            && !(to_release.contains(&0xA2) || to_release.contains(&0xA3));

        self.reset_modifiers();

        if forward_to_stream {
            if had_alt_without_ctrl {
                // Neutralize remote Alt menu-bar activation before releasing Alt.
                let ctrl_code = (0xA2u16 as i16) | (0x8000u16 as i16);
                unsafe {
                    ffi::LiSendKeyboardEvent(ctrl_code, ffi::KEY_ACTION_DOWN, ffi::MODIFIER_CTRL);
                }
            }
            for &vk in &to_release {
                let key_code = (vk as i16) | (0x8000u16 as i16);
                unsafe {
                    ffi::LiSendKeyboardEvent(key_code, ffi::KEY_ACTION_UP, 0);
                }
            }
            if had_alt_without_ctrl {
                let ctrl_code = (0xA2u16 as i16) | (0x8000u16 as i16);
                unsafe {
                    ffi::LiSendKeyboardEvent(ctrl_code, ffi::KEY_ACTION_UP, 0);
                }
            }
        }
        to_release
    }

    /// Handles 1:1 absolute mouse movement inside the streaming viewport (`client_w x client_h`).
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
    }

    /// Handles relative mouse delta movement when `absolute_mouse == false`.
    pub fn handle_mouse_move_relative(&mut self, dx: i32, dy: i32, forward_to_stream: bool) {
        if !forward_to_stream || (dx == 0 && dy == 0) {
            return;
        }
        let clamped_dx = dx.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let clamped_dy = dy.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        unsafe {
            ffi::LiSendMouseMoveEvent(clamped_dx, clamped_dy);
        }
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
        self.pressed_vks.clear();
    }
}

/// Splits a UTF-8 string into valid UTF-8 slices each at most `max_bytes` bytes long
/// (matching Moonlight's 32-byte `UTF8_TEXT_EVENT_MAGIC` packet limit).
pub fn chunk_utf8_text(text: &str, max_bytes: usize) -> Vec<&str> {
    let limit = max_bytes.max(4);
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < text.len() {
        let mut end = (start + limit).min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            // Advance at least one Unicode scalar value
            if let Some(ch) = text[start..].chars().next() {
                end = start + ch.len_utf8();
            } else {
                break;
            }
        }
        chunks.push(&text[start..end]);
        start = end;
    }
    chunks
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
        0x51 => Some(LocalShortcutAction::DisconnectLocal),      // 'Q'
        0x58 => Some(LocalShortcutAction::ToggleFullscreen),     // 'X'
        0x4B => Some(LocalShortcutAction::ToggleCaptureSysKeys), // 'K'
        0x50 => Some(LocalShortcutAction::TogglePrivacy),        // 'P'
        0x44 => Some(LocalShortcutAction::TogglePerfHud),        // 'D'
        0x4E => Some(LocalShortcutAction::SwitchDisplayNext),    // 'N'
        0x31..=0x34 => Some(LocalShortcutAction::SwitchDisplayIndex((vk - 0x31) as usize)), // '1'..'4'
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removed_hide_and_mouse_shortcuts_are_not_intercepted() {
        let mut input = InputState::new(false);
        input.sync_modifiers(true, false, true, false, true, false);
        assert!(input.shortcut_chord_active());

        // 'M' (mouse mode) and 'S' (hide HUD) are permanently removed
        assert_eq!(input.handle_key_event(0x4D, 0, true, false), None);
        assert_eq!(input.handle_key_event(0x53, 0, true, false), None);

        // Remaining shortcuts work cleanly and ignore key auto-repeat
        assert_eq!(
            input.handle_key_event(0x51, 0, true, false),
            Some(LocalShortcutAction::DisconnectLocal)
        );
        assert_eq!(
            input.handle_key_event(0x58, 0, true, false),
            Some(LocalShortcutAction::ToggleFullscreen)
        );
        assert_eq!(
            input.handle_key_event(0x4B, 0, true, false),
            Some(LocalShortcutAction::ToggleCaptureSysKeys)
        );
        assert_eq!(
            input.handle_key_event(0x44, 0, true, false),
            Some(LocalShortcutAction::TogglePerfHud)
        );
        assert_eq!(
            input.handle_key_event(0x4E, 0, true, false),
            Some(LocalShortcutAction::SwitchDisplayNext)
        );
        assert_eq!(
            input.handle_key_event(0x31, 0, true, false),
            Some(LocalShortcutAction::SwitchDisplayIndex(0))
        );
        assert_eq!(
            input.handle_key_event(0x32, 0, true, false),
            Some(LocalShortcutAction::SwitchDisplayIndex(1))
        );
        let repeat_lparam = 1isize << 30;
        assert_eq!(input.handle_key_event(0x58, repeat_lparam, true, false), None);
    }

    #[test]
    fn toggle_privacy_shortcut_supports_left_and_right_modifiers_and_ignores_auto_repeat() {
        let mut input = InputState::new(false);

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

    #[test]
    fn filters_vk_processkey_releases_held_keys_on_blur_and_chunks_utf8() {
        let mut input = InputState::new(false);
        // VK_PROCESSKEY (0xE5) is ignored cleanly
        assert_eq!(input.handle_key_event(0xE5, 0, true, false), None);

        // Hold modifiers -> release_all_pressed_keys reports every active modifier and resets them
        input.sync_modifiers(true, false, true, false, false, true);
        let released = input.release_all_pressed_keys(false);
        assert!(released.contains(&0xA2)); // LCtrl
        assert!(released.contains(&0xA4)); // LAlt
        assert!(released.contains(&0xA1)); // RShift
        assert!(!input.left_ctrl_down);
        assert!(!input.left_alt_down);
        assert!(!input.right_shift_down);

        // Multi-byte UTF-8 Chinese text chunked strictly within 32-byte Moonlight limit
        let text = "你好世界，这是一段用于测试中文输入法分段发送的超长字符串！";
        let chunks = chunk_utf8_text(text, 32);
        assert!(chunks.len() >= 3);
        for c in &chunks {
            assert!(c.len() <= 32);
            assert!(!c.is_empty());
        }
        assert_eq!(chunks.concat(), text);
    }

    #[test]
    fn utf16_surrogate_assembler_recombines_emoji_and_ignores_ascii() {
        let mut asm = Utf16SurrogateAssembler::default();
        assert_eq!(asm.push_unit(b'A' as u16), None);
        // '😀' (U+1F600) = 0xD83D + 0xDE00
        assert_eq!(asm.push_unit(0xD83D), None);
        assert_eq!(asm.push_unit(0xDE00), Some('😀'));
        // Isolated low surrogate ignored safely
        assert_eq!(asm.push_unit(0xDE00), None);
        // BMP CJK char passes through directly
        assert_eq!(asm.push_unit('中' as u16), Some('中'));
    }
}

/// Assembles Win32 UTF-16 surrogate pairs delivered via `WM_CHAR` / `VK_PACKET` (e.g. Windows
/// Emoji panel `Win+.` or voice dictation) into complete Rust `char` values.
#[derive(Debug, Default, Clone)]
pub struct Utf16SurrogateAssembler {
    pending_high: Option<u16>,
}

impl Utf16SurrogateAssembler {
    pub fn push_unit(&mut self, unit: u16) -> Option<char> {
        if (0xD800..=0xDBFF).contains(&unit) {
            self.pending_high = Some(unit);
            return None;
        }
        if (0xDC00..=0xDFFF).contains(&unit) {
            if let Some(high) = self.pending_high.take() {
                let cp = 0x10000 + (((high as u32 - 0xD800) << 10) | (unit as u32 - 0xDC00));
                return char::from_u32(cp);
            }
            return None;
        }
        self.pending_high = None;
        if unit >= 0x80 {
            char::from_u32(unit as u32)
        } else {
            None
        }
    }

    pub fn clear(&mut self) {
        self.pending_high = None;
    }
}
