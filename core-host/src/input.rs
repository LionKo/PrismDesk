use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use thiserror::Error;

/// Sentinel `dwExtraInfo` tag stamped onto every `SendInput` keyboard and mouse event injected
/// by `PrismDeskService` ("PRSM" = `0x5052_534D`), allowing `LocalInputGuard`'s `WH_KEYBOARD_LL`
/// and `WH_MOUSE_LL` hooks to distinguish remote client input from local physical input.
pub const PRISMDESK_INPUT_EXTRA_INFO: usize = 0x5052_534D;

#[derive(Debug, Error)]
pub enum InputError {
    #[error("Input desktop unavailable: {0}")]
    Desktop(String),
    #[error("Win32 SendInput failed: injected {sent} of {expected} events")]
    SendInputFailed { sent: u32, expected: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    X1,
    X2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorBounds {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualScreenBounds {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputEvent {
    MouseMoveRelative {
        dx: i32,
        dy: i32,
    },
    MouseMoveAbsolute {
        x: i32,
        y: i32,
        ref_width: u32,
        ref_height: u32,
    },
    MouseButton {
        button: MouseButton,
        pressed: bool,
    },
    MouseScrollVertical {
        delta: i16,
    },
    MouseScrollHorizontal {
        delta: i16,
    },
    Key {
        vk_code: u16,
        pressed: bool,
    },
    /// Moonlight `UTF8_TEXT_EVENT_MAGIC` (`0x00000017`) carrying up to 32 bytes of UTF-8 text.
    UnicodeText {
        buf: [u8; 32],
        len: u8,
    },
}

impl InputEvent {
    pub fn unicode_text(text: &str) -> Self {
        let mut buf = [0u8; 32];
        let bytes = text.as_bytes();
        let copy_len = bytes.len().min(32);
        buf[..copy_len].copy_from_slice(&bytes[..copy_len]);
        Self::UnicodeText {
            buf,
            len: copy_len as u8,
        }
    }
}

/// Converts client pixel coordinates `(x, y)` in `[0..ref_width, 0..ref_height]` into
/// Win32 `SendInput` normalized virtual-desktop absolute coordinates `[0..65535]`.
pub fn normalize_absolute_mouse(x: i32, y: i32, ref_width: u32, ref_height: u32) -> (i32, i32) {
    let max_x = ref_width.saturating_sub(1).max(1) as f64;
    let max_y = ref_height.saturating_sub(1).max(1) as f64;
    let cx = (x.max(0) as f64).min(max_x);
    let cy = (y.max(0) as f64).min(max_y);
    let nx = ((cx * 65535.0) / max_x).round() as i32;
    let ny = ((cy * 65535.0) / max_y).round() as i32;
    (nx.clamp(0, 65535), ny.clamp(0, 65535))
}

/// Maps client pixel coordinates `(x, y)` in `[0..ref_width, 0..ref_height]` strictly onto the
/// captured monitor's `MonitorBounds` rectangle inside the Windows `VirtualScreenBounds`,
/// returning Win32 `SendInput` normalized `MOUSEEVENTF_VIRTUALDESK` coordinates `[0..65535]`.
///
/// This prevents multi-monitor drift where `MOUSEEVENTF_VIRTUALDESK` would otherwise spread
/// `[0..65535]` across all attached monitors (including inactive/extended virtual displays).
pub fn normalize_absolute_mouse_for_monitor(
    x: i32,
    y: i32,
    ref_width: u32,
    ref_height: u32,
    monitor: MonitorBounds,
    virtual_screen: VirtualScreenBounds,
) -> (i32, i32) {
    if monitor.width == 0
        || monitor.height == 0
        || virtual_screen.width == 0
        || virtual_screen.height == 0
    {
        return normalize_absolute_mouse(x, y, ref_width, ref_height);
    }

    let ref_max_x = ref_width.saturating_sub(1).max(1) as f64;
    let ref_max_y = ref_height.saturating_sub(1).max(1) as f64;
    let rx = (x.max(0) as f64).min(ref_max_x) / ref_max_x;
    let ry = (y.max(0) as f64).min(ref_max_y) / ref_max_y;

    let mon_span_x = monitor.width.saturating_sub(1) as f64;
    let mon_span_y = monitor.height.saturating_sub(1) as f64;
    let desktop_x = (monitor.left as f64) + rx * mon_span_x;
    let desktop_y = (monitor.top as f64) + ry * mon_span_y;

    let virt_span_x = virtual_screen.width.saturating_sub(1).max(1) as f64;
    let virt_span_y = virtual_screen.height.saturating_sub(1).max(1) as f64;
    let nx = (((desktop_x - (virtual_screen.left as f64)) * 65535.0) / virt_span_x).round() as i32;
    let ny = (((desktop_y - (virtual_screen.top as f64)) * 65535.0) / virt_span_y).round() as i32;
    (nx.clamp(0, 65535), ny.clamp(0, 65535))
}

/// Returns true if a Windows virtual-key code requires `KEYEVENTF_EXTENDEDKEY`.
pub fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x03 // VK_CANCEL (Ctrl+Break)
        | 0x21..=0x28 // PageUp..Down, End, Home, Arrows
        | 0x2C // PrintScreen (VK_SNAPSHOT)
        | 0x2D // Insert
        | 0x2E // Delete
        | 0x5B // LWin
        | 0x5C // RWin
        | 0x5D // Apps
        | 0x6F // Numpad Divide
        | 0x90 // NumLock
        | 0xA3 // RCtrl
        | 0xA5 // RAlt
    )
}

/// Real Win32 `SendInput` keyboard & 1:1 absolute/relative mouse injector with active desktop
/// tracking and held key/button bookkeeping so abnormal disconnects never leave stuck modifiers.
#[derive(Debug, Default, Clone)]
pub struct Win32InputInjector {
    #[cfg(windows)]
    last_desktop_name: Option<String>,
    #[cfg(windows)]
    last_desktop_check: Option<std::time::Instant>,
    held_keys: HashSet<u16>,
    held_key_since: std::collections::HashMap<u16, std::time::Instant>,
    held_buttons: HashSet<MouseButton>,
}

impl Win32InputInjector {
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates pressed key/mouse-button tracking for teardown stuck-input release.
    pub fn record_event_state(&mut self, event: InputEvent) {
        match event {
            InputEvent::Key {
                vk_code,
                pressed: true,
            } => {
                self.held_keys.insert(vk_code);
                self.held_key_since
                    .entry(vk_code)
                    .or_insert_with(std::time::Instant::now);
            }
            InputEvent::Key {
                vk_code,
                pressed: false,
            } => {
                self.held_keys.remove(&vk_code);
                self.held_key_since.remove(&vk_code);
            }
            InputEvent::MouseButton {
                button,
                pressed: true,
            } => {
                self.held_buttons.insert(button);
            }
            InputEvent::MouseButton {
                button,
                pressed: false,
            } => {
                self.held_buttons.remove(&button);
            }
            _ => {}
        }
    }

    /// Releases any keys held continuously longer than `max_age` (guards against stuck modifiers
    /// caused by transient network drops before session timeout).
    pub fn take_stale_key_releases(&mut self, max_age: std::time::Duration) -> Vec<InputEvent> {
        let now = std::time::Instant::now();
        let mut stale: Vec<u16> = self
            .held_key_since
            .iter()
            .filter_map(|(&vk, &since)| {
                (now.saturating_duration_since(since) >= max_age).then_some(vk)
            })
            .collect();
        stale.sort_unstable();
        for &vk in &stale {
            self.held_keys.remove(&vk);
            self.held_key_since.remove(&vk);
        }
        stale
            .into_iter()
            .map(|vk_code| InputEvent::Key {
                vk_code,
                pressed: false,
            })
            .collect()
    }

    pub fn held_key_count(&self) -> usize {
        self.held_keys.len()
    }

    pub fn held_button_count(&self) -> usize {
        self.held_buttons.len()
    }

    /// Drains all currently held keys and mouse buttons into synthetic release events
    /// (in deterministic order) without injecting OS input.
    pub fn take_release_events(&mut self) -> Vec<InputEvent> {
        let mut events = Vec::with_capacity(self.held_buttons.len() + self.held_keys.len());
        for button in [
            MouseButton::Left,
            MouseButton::Middle,
            MouseButton::Right,
            MouseButton::X1,
            MouseButton::X2,
        ] {
            if self.held_buttons.remove(&button) {
                events.push(InputEvent::MouseButton {
                    button,
                    pressed: false,
                });
            }
        }
        let mut keys: Vec<u16> = self.held_keys.drain().collect();
        self.held_key_since.clear();
        keys.sort_unstable();
        for vk_code in keys {
            events.push(InputEvent::Key {
                vk_code,
                pressed: false,
            });
        }
        events
    }

    /// Releases every currently held key and mouse button via Win32 `SendInput` (best-effort)
    /// and returns the synthesized release events.
    pub fn release_all_held(&mut self) -> Vec<InputEvent> {
        let releases = self.take_release_events();
        if releases.is_empty() {
            return releases;
        }
        #[cfg(windows)]
        {
            self.sync_input_desktop(true);
            for &ev in &releases {
                let _ = windows_impl::inject_win32(ev, None);
            }
        }
        releases
    }

    /// Proactively attaches the current thread to the active Win32 input desktop
    /// (`Default` / `Winlogon` / UAC Secure Desktop) if it has changed.
    pub fn sync_input_desktop(&mut self, force: bool) -> bool {
        #[cfg(windows)]
        {
            windows_impl::sync_thread_input_desktop(
                &mut self.last_desktop_name,
                &mut self.last_desktop_check,
                force,
            )
        }
        #[cfg(not(windows))]
        {
            let _ = force;
            false
        }
    }

    pub fn inject(&self, event: InputEvent) -> Result<(), InputError> {
        #[cfg(windows)]
        {
            windows_impl::inject_win32(event, None)
        }
        #[cfg(not(windows))]
        {
            let _ = event;
            Ok(())
        }
    }

    #[cfg(windows)]
    pub(crate) fn verify_displayed_desktop(
        &mut self,
        displayed: Option<&str>,
        switched: bool,
        event: InputEvent,
    ) -> Result<(), InputError> {
        // Check every key/button, even during the short desktop-name cache window.
        let force = switched || !matches!(event, InputEvent::MouseMoveAbsolute { .. } | InputEvent::MouseMoveRelative { .. });
        self.sync_input_desktop(force);
        if displayed.is_none() || self.last_desktop_name.as_deref() != displayed {
            return Err(InputError::Desktop("waiting for a frame from the active desktop".into()));
        }
        Ok(())
    }

    pub fn inject_with_bounds(
        &mut self,
        event: InputEvent,
        monitor_bounds: Option<MonitorBounds>,
        desktop_switched: bool,
    ) -> Result<(), InputError> {
        #[cfg(windows)]
        {
            self.sync_input_desktop(desktop_switched);
            if self.last_desktop_name.is_none() {
                return Err(InputError::Desktop("desktop switch failed".into()));
            }
            windows_impl::inject_win32(event, monitor_bounds)?;
            self.record_event_state(event);
            Ok(())
        }
        #[cfg(not(windows))]
        {
            self.record_event_state(event);
            let _ = (event, monitor_bounds, desktop_switched);
            Ok(())
        }
    }
}

#[cfg(windows)]
pub(crate) mod windows_impl {
    use super::*;
    use std::ffi::c_void;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::time::{Duration, Instant};
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, SetThreadDesktop,
        DESKTOP_ACCESS_FLAGS, HDESK, UOI_NAME,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
        KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE,
        KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC_EX, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
        MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
        MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
        MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, MOUSE_EVENT_FLAGS,
        VIRTUAL_KEY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };

    fn query_virtual_screen_bounds() -> Option<VirtualScreenBounds> {
        unsafe {
            let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if width > 0 && height > 0 {
                Some(VirtualScreenBounds {
                    left,
                    top,
                    width: width as u32,
                    height: height as u32,
                })
            } else {
                None
            }
        }
    }

    pub fn build_win32_inputs(
        event: InputEvent,
        monitor_bounds: Option<MonitorBounds>,
    ) -> Vec<INPUT> {
        match event {
            InputEvent::MouseMoveRelative { dx, dy } => vec![INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx,
                        dy,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE,
                        time: 0,
                        dwExtraInfo: PRISMDESK_INPUT_EXTRA_INFO,
                    },
                },
            }],
            InputEvent::MouseMoveAbsolute {
                x,
                y,
                ref_width,
                ref_height,
            } => {
                let (nx, ny) = match (monitor_bounds, query_virtual_screen_bounds()) {
                    (Some(mon), Some(virt)) => {
                        normalize_absolute_mouse_for_monitor(x, y, ref_width, ref_height, mon, virt)
                    }
                    _ => normalize_absolute_mouse(x, y, ref_width, ref_height),
                };
                vec![INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: nx,
                            dy: ny,
                            mouseData: 0,
                            dwFlags: MOUSEEVENTF_MOVE
                                | MOUSEEVENTF_ABSOLUTE
                                | MOUSEEVENTF_VIRTUALDESK,
                            time: 0,
                            dwExtraInfo: PRISMDESK_INPUT_EXTRA_INFO,
                        },
                    },
                }]
            }
            InputEvent::MouseButton { button, pressed } => {
                let (flags, data): (MOUSE_EVENT_FLAGS, u32) = match (button, pressed) {
                    (MouseButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                    (MouseButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
                    (MouseButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                    (MouseButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
                    (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                    (MouseButton::X1, true) => (MOUSEEVENTF_XDOWN, 0x0001),
                    (MouseButton::X1, false) => (MOUSEEVENTF_XUP, 0x0001),
                    (MouseButton::X2, true) => (MOUSEEVENTF_XDOWN, 0x0002),
                    (MouseButton::X2, false) => (MOUSEEVENTF_XUP, 0x0002),
                };
                vec![INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouseData: data,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: PRISMDESK_INPUT_EXTRA_INFO,
                        },
                    },
                }]
            }
            InputEvent::MouseScrollVertical { delta } => vec![INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: (delta as i32) as u32,
                        dwFlags: MOUSEEVENTF_WHEEL,
                        time: 0,
                        dwExtraInfo: PRISMDESK_INPUT_EXTRA_INFO,
                    },
                },
            }],
            InputEvent::MouseScrollHorizontal { delta } => vec![INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: (delta as i32) as u32,
                        dwFlags: MOUSEEVENTF_HWHEEL,
                        time: 0,
                        dwExtraInfo: PRISMDESK_INPUT_EXTRA_INFO,
                    },
                },
            }],
            InputEvent::Key { vk_code, pressed } => {
                let raw_vsc = unsafe { MapVirtualKeyW(vk_code as u32, MAPVK_VK_TO_VSC_EX) };
                let scancode = (raw_vsc & 0xFF) as u16;
                let vsc_prefix = (raw_vsc >> 8) & 0xFF;
                let extended =
                    is_extended_vk(vk_code) || vsc_prefix == 0xE0 || vsc_prefix == 0xE1;
                let mut flags = KEYBD_EVENT_FLAGS(0);
                if scancode != 0 {
                    flags |= KEYEVENTF_SCANCODE;
                }
                if extended {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                if !pressed {
                    flags |= KEYEVENTF_KEYUP;
                }
                vec![INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: if scancode != 0 {
                                VIRTUAL_KEY(0)
                            } else {
                                VIRTUAL_KEY(vk_code)
                            },
                            wScan: scancode,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: PRISMDESK_INPUT_EXTRA_INFO,
                        },
                    },
                }]
            }
            InputEvent::UnicodeText { buf, len } => {
                let n = (len as usize).min(buf.len());
                let text = String::from_utf8_lossy(&buf[..n]);
                let mut inputs = Vec::new();
                // Keep UTF-16 surrogate pairs together (down-high, down-low, up-high, up-low)
                // so Windows applications reliably receive supplementary Emoji / CJK Ext characters.
                let mut u16_buf = [0u16; 2];
                for ch in text.chars() {
                    if ch == '\0' {
                        continue;
                    }
                    let units = ch.encode_utf16(&mut u16_buf);
                    for &unit in units.iter() {
                        inputs.push(INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: KEYBDINPUT {
                                    wVk: VIRTUAL_KEY(0),
                                    wScan: unit,
                                    dwFlags: KEYEVENTF_UNICODE,
                                    time: 0,
                                    dwExtraInfo: PRISMDESK_INPUT_EXTRA_INFO,
                                },
                            },
                        });
                    }
                    for &unit in units.iter() {
                        inputs.push(INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: KEYBDINPUT {
                                    wVk: VIRTUAL_KEY(0),
                                    wScan: unit,
                                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                                    time: 0,
                                    dwExtraInfo: PRISMDESK_INPUT_EXTRA_INFO,
                                },
                            },
                        });
                    }
                }
                inputs
            }
        }
    }

    const DESKTOP_FULL_ACCESS: u32 = 0x01FF;
    const DESKTOP_INPUT_FALLBACK_ACCESS: u32 = 0x0001 | 0x0040 | 0x0080 | 0x0100;

    unsafe fn desktop_name(desk: HDESK) -> Option<String> {
        let mut buf = [0u16; 128];
        let mut needed = 0u32;
        if GetUserObjectInformationW(
            windows::Win32::Foundation::HANDLE(desk.0),
            UOI_NAME,
            Some(buf.as_mut_ptr() as *mut c_void),
            (buf.len() * std::mem::size_of::<u16>()) as u32,
            Some(&mut needed),
        )
        .is_ok()
        {
            let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            return Some(OsString::from_wide(&buf[..nul]).to_string_lossy().into_owned());
        }
        None
    }

    pub(crate) fn thread_desktop_name() -> Option<String> {
        use windows::Win32::System::{StationsAndDesktops::GetThreadDesktop, Threading::GetCurrentThreadId};
        unsafe { desktop_name(GetThreadDesktop(GetCurrentThreadId()).ok()?) }
    }

    // Only close handles we opened, and only after detaching from that desktop.
    thread_local! {
        static ATTACHED: std::cell::Cell<Option<HDESK>> = const { std::cell::Cell::new(None) };
    }

    pub(crate) fn input_desktop(attach: bool) -> Result<String, String> {
        unsafe {
            let desk = OpenInputDesktop(Default::default(), false, DESKTOP_ACCESS_FLAGS(DESKTOP_FULL_ACCESS))
                .or_else(|_| OpenInputDesktop(Default::default(), false, DESKTOP_ACCESS_FLAGS(DESKTOP_INPUT_FALLBACK_ACCESS)))
                .map_err(|e| format!("OpenInputDesktop: {e}"))?;
            let Some(name) = desktop_name(desk) else {
                let _ = CloseDesktop(desk);
                return Err("cannot identify active desktop".into());
            };
            if !attach || thread_desktop_name().as_ref() == Some(&name) {
                let _ = CloseDesktop(desk);
                return Ok(name);
            }
            if let Err(e) = SetThreadDesktop(desk) {
                let _ = CloseDesktop(desk);
                return Err(format!("SetThreadDesktop: {e}"));
            }
            if let Some(old) = ATTACHED.with(|slot| slot.replace(Some(desk))) {
                let _ = CloseDesktop(old);
            }
            if thread_desktop_name().as_ref() != Some(&name) {
                return Err("desktop changed during attachment".into());
            }
            Ok(name)
        }
    }

    pub fn sync_thread_input_desktop(
        last_name: &mut Option<String>,
        last_check: &mut Option<Instant>,
        force: bool,
    ) -> bool {
        if !force && last_name.is_some()
            && last_check.is_some_and(|t| t.elapsed() < Duration::from_millis(100)) {
            return false;
        }
        *last_check = Some(Instant::now());
        let name = input_desktop(true).ok();
        let changed = name.is_some() && name != *last_name;
        *last_name = name;
        changed
    }

    pub fn inject_win32(
        event: InputEvent,
        monitor_bounds: Option<MonitorBounds>,
    ) -> Result<(), InputError> {
        let inputs = build_win32_inputs(event, monitor_bounds);
        if inputs.is_empty() {
            return Ok(());
        }
        let expected = inputs.len() as u32;
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent == expected {
            return Ok(());
        }
        // Never replay a partial event or a click on a different desktop.
        Err(InputError::SendInputFailed { sent, expected })
    }
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn desktop_guard_blocks_unknown_or_other_desktops_without_injecting() {
        let mut injector = super::Win32InputInjector::default();
        let event = super::InputEvent::MouseMoveRelative { dx: 0, dy: 0 };
        assert!(injector.verify_displayed_desktop(None, true, event).is_err());
        assert!(injector.verify_displayed_desktop(Some("not-the-active-desktop"), true, event).is_err());
        if let Ok(name) = super::windows_impl::input_desktop(false) {
            assert!(injector.verify_displayed_desktop(Some(&name), true, event).is_ok());
        }
    }

    use super::*;

    #[test]
    fn normalizes_absolute_mouse_coordinates_to_virtual_desktop_range() {
        assert_eq!(normalize_absolute_mouse(0, 0, 2560, 1440), (0, 0));
        assert_eq!(normalize_absolute_mouse(2559, 1439, 2560, 1440), (65535, 65535));
        let (mx, my) = normalize_absolute_mouse(1280, 720, 2560, 1440);
        assert!((mx - 32780).abs() < 30);
        assert!((my - 32790).abs() < 30);
        // Clamps out-of-bounds cleanly
        assert_eq!(normalize_absolute_mouse(-50, 99999, 1920, 1080), (0, 65535));
    }

    #[test]
    fn maps_absolute_mouse_strictly_to_captured_monitor_in_multimonitor_virtual_desktop() {
        // Dual-display host scenario: DISPLAY1 (1920x1080 at 0,0) + extended virtual display (2560x1440 at 1920,0)
        // Total virtual desktop: 4480x1440 starting at (0, 0).
        let mon = MonitorBounds {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let virt = VirtualScreenBounds {
            left: 0,
            top: 0,
            width: 4480,
            height: 1440,
        };

        // Top-left of streamed monitor -> (0, 0)
        assert_eq!(
            normalize_absolute_mouse_for_monitor(0, 0, 2560, 1440, mon, virt),
            (0, 0)
        );
        // Bottom-right of streamed monitor (1919, 1079) -> NOT (65535, 65535)!
        let (br_x, br_y) = normalize_absolute_mouse_for_monitor(2559, 1439, 2560, 1440, mon, virt);
        let expected_x = ((1919.0_f64 * 65535.0_f64) / 4479.0_f64).round() as i32;
        let expected_y = ((1079.0_f64 * 65535.0_f64) / 1439.0_f64).round() as i32;
        assert_eq!(br_x, expected_x);
        assert_eq!(br_y, expected_y);

        // Monitor positioned at negative coordinates (secondary monitor left of primary)
        let left_mon = MonitorBounds {
            left: -1920,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let neg_virt = VirtualScreenBounds {
            left: -1920,
            top: 0,
            width: 3840,
            height: 1080,
        };
        assert_eq!(
            normalize_absolute_mouse_for_monitor(0, 0, 1920, 1080, left_mon, neg_virt),
            (0, 0)
        );
        let (mid_x, mid_y) =
            normalize_absolute_mouse_for_monitor(1919, 1079, 1920, 1080, left_mon, neg_virt);
        let exp_mid_x = ((1919.0_f64 * 65535.0_f64) / 3839.0_f64).round() as i32;
        assert_eq!(mid_x, exp_mid_x);
        assert_eq!(mid_y, 65535);
    }

    #[test]
    fn identifies_extended_virtual_keys() {
        assert!(is_extended_vk(0x25)); // Left Arrow
        assert!(is_extended_vk(0x2E)); // Delete
        assert!(is_extended_vk(0x5B)); // LWin
        assert!(is_extended_vk(0x90)); // NumLock
        assert!(is_extended_vk(0x2C)); // PrintScreen
        assert!(is_extended_vk(0x03)); // Cancel
        assert!(!is_extended_vk(0x41)); // 'A'
    }

    #[test]
    fn tracks_held_keys_and_buttons_and_synthesizes_release_events_on_teardown() {
        let mut injector = Win32InputInjector::new();
        injector.record_event_state(InputEvent::Key {
            vk_code: 0xA2, // LControl
            pressed: true,
        });
        injector.record_event_state(InputEvent::Key {
            vk_code: 0x41, // 'A'
            pressed: true,
        });
        injector.record_event_state(InputEvent::Key {
            vk_code: 0x41, // released before disconnect
            pressed: false,
        });
        injector.record_event_state(InputEvent::Key {
            vk_code: 0x5B, // LWin
            pressed: true,
        });
        injector.record_event_state(InputEvent::MouseButton {
            button: MouseButton::Left,
            pressed: true,
        });
        injector.record_event_state(InputEvent::MouseButton {
            button: MouseButton::Right,
            pressed: true,
        });
        injector.record_event_state(InputEvent::MouseButton {
            button: MouseButton::Right,
            pressed: false,
        });

        assert_eq!(injector.held_key_count(), 2);
        assert_eq!(injector.held_button_count(), 1);

        let releases = injector.take_release_events();
        assert_eq!(
            releases,
            vec![
                InputEvent::MouseButton {
                    button: MouseButton::Left,
                    pressed: false,
                },
                InputEvent::Key {
                    vk_code: 0x5B,
                    pressed: false,
                },
                InputEvent::Key {
                    vk_code: 0xA2,
                    pressed: false,
                },
            ]
        );
        assert_eq!(injector.held_key_count(), 0);
        assert_eq!(injector.held_button_count(), 0);
        // Second call is a clean no-op
        assert!(injector.take_release_events().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn stamps_prismdesk_extra_info_on_every_send_input_event() {
        let events = vec![
            InputEvent::MouseMoveRelative { dx: 10, dy: -5 },
            InputEvent::MouseMoveAbsolute {
                x: 640,
                y: 360,
                ref_width: 1920,
                ref_height: 1080,
            },
            InputEvent::MouseButton {
                button: MouseButton::Left,
                pressed: true,
            },
            InputEvent::MouseScrollVertical { delta: 120 },
            InputEvent::MouseScrollHorizontal { delta: -60 },
            InputEvent::Key {
                vk_code: 0x41,
                pressed: true,
            },
            InputEvent::unicode_text("Hi"),
        ];

        for ev in events {
            let inputs = windows_impl::build_win32_inputs(ev, None);
            assert!(!inputs.is_empty(), "expected inputs for {ev:?}");
            for inp in inputs {
                unsafe {
                    if inp.r#type == windows::Win32::UI::Input::KeyboardAndMouse::INPUT_MOUSE {
                        assert_eq!(inp.Anonymous.mi.dwExtraInfo, PRISMDESK_INPUT_EXTRA_INFO);
                    } else {
                        assert_eq!(inp.Anonymous.ki.dwExtraInfo, PRISMDESK_INPUT_EXTRA_INFO);
                    }
                }
            }
        }
    }
}
