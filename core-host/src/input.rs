use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum InputError {
    #[error("Win32 SendInput failed: injected {sent} of {expected} events")]
    SendInputFailed { sent: u32, expected: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    X1,
    X2,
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

/// Returns true if a Windows virtual-key code requires `KEYEVENTF_EXTENDEDKEY`.
pub fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x21..=0x28 // PageUp..Down, End, Home, Arrows
        | 0x2D // Insert
        | 0x2E // Delete
        | 0x5B // LWin
        | 0x5C // RWin
        | 0x5D // Apps
        | 0xA3 // RCtrl
        | 0xA5 // RAlt
        | 0x6F // Numpad Divide
    )
}

/// Real Win32 `SendInput` keyboard & 1:1 absolute/relative mouse injector.
#[derive(Debug, Default, Clone)]
pub struct Win32InputInjector;

impl Win32InputInjector {
    pub fn new() -> Self {
        Self
    }

    pub fn inject(&self, event: InputEvent) -> Result<(), InputError> {
        #[cfg(windows)]
        {
            windows_impl::inject_win32(event)
        }
        #[cfg(not(windows))]
        {
            let _ = event;
            Ok(())
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, OpenInputDesktop, SetThreadDesktop, DESKTOP_ACCESS_FLAGS,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
        KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE,
        MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
        MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
    };

    pub fn build_win32_input(event: InputEvent) -> INPUT {
        match event {
            InputEvent::MouseMoveRelative { dx, dy } => INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx,
                        dy,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
            InputEvent::MouseMoveAbsolute {
                x,
                y,
                ref_width,
                ref_height,
            } => {
                let (nx, ny) = normalize_absolute_mouse(x, y, ref_width, ref_height);
                INPUT {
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
                            dwExtraInfo: 0,
                        },
                    },
                }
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
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouseData: data,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                }
            }
            InputEvent::MouseScrollVertical { delta } => INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: (delta as i32) as u32,
                        dwFlags: MOUSEEVENTF_WHEEL,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
            InputEvent::MouseScrollHorizontal { delta } => INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: (delta as i32) as u32,
                        dwFlags: MOUSEEVENTF_HWHEEL,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
            InputEvent::Key { vk_code, pressed } => {
                let scancode = unsafe { MapVirtualKeyW(vk_code as u32, MAPVK_VK_TO_VSC) as u16 };
                let mut flags = KEYBD_EVENT_FLAGS(0);
                if scancode != 0 {
                    flags |= KEYEVENTF_SCANCODE;
                }
                if is_extended_vk(vk_code) {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                if !pressed {
                    flags |= KEYEVENTF_KEYUP;
                }
                INPUT {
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
                            dwExtraInfo: 0,
                        },
                    },
                }
            }
        }
    }

    const DESKTOP_FULL_ACCESS: u32 = 0x01FF;
    const DESKTOP_INPUT_FALLBACK_ACCESS: u32 = 0x0001 | 0x0040 | 0x0080 | 0x0100;

    fn attach_thread_to_input_desktop() {
        unsafe {
            let desk = OpenInputDesktop(
                Default::default(),
                false,
                DESKTOP_ACCESS_FLAGS(DESKTOP_FULL_ACCESS),
            )
            .or_else(|_| {
                OpenInputDesktop(
                    Default::default(),
                    false,
                    DESKTOP_ACCESS_FLAGS(DESKTOP_INPUT_FALLBACK_ACCESS),
                )
            });
            if let Ok(desk) = desk {
                let _ = SetThreadDesktop(desk);
                let _ = CloseDesktop(desk);
            }
        }
    }

    pub fn inject_win32(event: InputEvent) -> Result<(), InputError> {
        let input = build_win32_input(event);
        let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
        if sent == 1 {
            return Ok(());
        }
        // Active input desktop may have switched to Winlogon (Lock Screen) or Secure Desktop (UAC).
        // Re-attach the control thread to the active input desktop and retry SendInput once.
        attach_thread_to_input_desktop();
        let retry_sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
        if retry_sent != 1 {
            return Err(InputError::SendInputFailed {
                sent: retry_sent,
                expected: 1,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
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
    fn identifies_extended_virtual_keys() {
        assert!(is_extended_vk(0x25)); // Left Arrow
        assert!(is_extended_vk(0x2E)); // Delete
        assert!(is_extended_vk(0x5B)); // LWin
        assert!(!is_extended_vk(0x41)); // 'A'
    }
}
