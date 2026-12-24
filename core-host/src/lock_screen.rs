//! Bootstrap stalled first frames on locked, display-off, or static desktops.
use crate::capture::DxgiOutputInfo;
use crate::input::windows_impl::{input_desktop, thread_desktop_name};
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Power::{SetThreadExecutionState, ES_DISPLAY_REQUIRED};
use windows::Win32::System::RemoteDesktop::{
    WTSActive, WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfoEx, WTSINFOEXW,
    WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WakeAttempt {
    Initial,
    Retry,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WakeOutcome {
    WokeMouse {
        desktop: &'static str,
        locked: Option<bool>,
        redraw: bool,
    },
    DismissedScreensaver,
    SkippedInactiveSession,
    SkippedDesktopMismatch {
        thread: Option<String>,
        active: Option<String>,
    },
}

// Owned by the video thread, not by a capturer. Reopening DXGI must not repeat the move
// once a real frame has been delivered.
#[derive(Default)]
pub(crate) enum FirstFrameWake {
    #[default]
    Waiting,
    Armed(Instant),
    RetryArmed(Instant),
    Exhausted,
    Finished,
}

impl FirstFrameWake {
    const INITIAL_DELAY: Duration = Duration::from_millis(350);
    const RETRY_DELAY: Duration = Duration::from_millis(1_800);

    pub fn due(&mut self, now: Instant) -> Option<WakeAttempt> {
        match *self {
            Self::Waiting => {
                *self = Self::Armed(now + Self::INITIAL_DELAY);
                None
            }
            Self::Armed(deadline) if now >= deadline => {
                *self = Self::RetryArmed(now + Self::RETRY_DELAY);
                Some(WakeAttempt::Initial)
            }
            Self::RetryArmed(deadline) if now >= deadline => {
                *self = Self::Exhausted;
                Some(WakeAttempt::Retry)
            }
            _ => None,
        }
    }

    pub fn record_frame(&mut self) -> bool {
        let woke = matches!(self, Self::RetryArmed(_) | Self::Exhausted);
        *self = Self::Finished;
        woke
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionLockState {
    ActiveLocked,
    ActiveUnlocked,
    Inactive,
    Unknown,
}

fn query_session_lock_state() -> SessionLockState {
    let mut buffer = windows::core::PWSTR::null();
    let mut size = 0;
    unsafe {
        if WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut size,
        )
        .is_err()
            || buffer.is_null()
        {
            return SessionLockState::Unknown;
        }
        let state = if size as usize >= std::mem::size_of::<WTSINFOEXW>() {
            let info = &*buffer.0.cast::<WTSINFOEXW>();
            if info.Level != 1 {
                SessionLockState::Unknown
            } else if info.Data.WTSInfoExLevel1.SessionId == 0
                || info.Data.WTSInfoExLevel1.SessionState != WTSActive
            {
                SessionLockState::Inactive
            } else if info.Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK as i32 {
                SessionLockState::ActiveLocked
            } else {
                SessionLockState::ActiveUnlocked
            }
        } else {
            SessionLockState::Unknown
        };
        WTSFreeMemory(buffer.0.cast());
        state
    }
}

fn same_wakeable_desktop(thread: Option<&str>, active: Option<&str>) -> Option<&'static str> {
    let (Some(t), Some(a)) = (thread, active) else {
        return None;
    };
    if t.eq_ignore_ascii_case("Default") && a.eq_ignore_ascii_case("Default") {
        Some("Default")
    } else if t.eq_ignore_ascii_case("Winlogon") && a.eq_ignore_ascii_case("Winlogon") {
        Some("Winlogon")
    } else {
        None
    }
}

pub(crate) fn capture_target_allows_first_frame_wake(
    active_output: &str,
    use_virtual: bool,
    target_output: Option<&str>,
    is_exclusive_virtual: impl FnOnce(&str) -> bool,
) -> bool {
    if use_virtual {
        target_output.is_some_and(|name| active_output.eq_ignore_ascii_case(name))
            && is_exclusive_virtual(active_output)
    } else {
        target_output.map_or(true, |name| active_output.eq_ignore_ascii_case(name))
    }
}

pub(crate) fn wake_stalled_first_frame(
    attempt: WakeAttempt,
) -> Result<WakeOutcome, crate::input::InputError> {
    use crate::input::{windows_impl::inject_win32, InputEvent};

    // Reset display-idle timer and dismiss any active Screen-saver desktop window.
    crate::vda::try_wake_display_and_dismiss_screensaver();

    let session_state = query_session_lock_state();
    if matches!(session_state, SessionLockState::Inactive) {
        return Ok(WakeOutcome::SkippedInactiveSession);
    }

    let thread = thread_desktop_name();
    let active = input_desktop(false).ok();
    let Some(desktop) = same_wakeable_desktop(thread.as_deref(), active.as_deref()) else {
        if active
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case("Screen-saver"))
        {
            return Ok(WakeOutcome::DismissedScreensaver);
        }
        return Ok(WakeOutcome::SkippedDesktopMismatch { thread, active });
    };

    let (dx, redraw) = match attempt {
        WakeAttempt::Initial => (1, false),
        WakeAttempt::Retry => {
            // If the first HID nudge still did not produce a presented frame (e.g. a static
            // awake desktop where cursor motion only updated the hardware cursor overlay),
            // request a desktop repaint before nudging 1px back.
            unsafe {
                let _ = RedrawWindow(None, None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
            }
            (-1, true)
        }
    };

    // Fixed local 1px relative move only: wakes Windows display-off sessions (Reason InputHid)
    // on both locked and unlocked desktops without clicking, pressing keys, or replaying input.
    inject_win32(InputEvent::MouseMoveRelative { dx, dy: 0 }, None)?;

    let locked = match session_state {
        SessionLockState::ActiveLocked => Some(true),
        SessionLockState::ActiveUnlocked => Some(false),
        SessionLockState::Unknown | SessionLockState::Inactive => None,
    };
    Ok(WakeOutcome::WokeMouse {
        desktop,
        locked,
        redraw,
    })
}

#[test]
fn wake_requires_matching_desktops_and_is_bounded_per_stream() {
    assert_eq!(
        same_wakeable_desktop(Some("Default"), Some("default")),
        Some("Default")
    );
    assert_eq!(
        same_wakeable_desktop(Some("Winlogon"), Some("winlogon")),
        Some("Winlogon")
    );
    assert_eq!(same_wakeable_desktop(None, Some("Default")), None);
    assert_eq!(
        same_wakeable_desktop(Some("Default"), Some("Winlogon")),
        None
    );
    assert_eq!(
        same_wakeable_desktop(Some("Winlogon"), Some("Default")),
        None
    );
    assert_eq!(
        same_wakeable_desktop(Some("Screen-saver"), Some("Screen-saver")),
        None
    );

    let now = Instant::now();
    let mut wake = FirstFrameWake::default();
    assert_eq!(wake.due(now), None);
    assert_eq!(wake.due(now + Duration::from_millis(349)), None);
    assert_eq!(
        wake.due(now + Duration::from_millis(350)),
        Some(WakeAttempt::Initial)
    );
    assert_eq!(
        wake.due(now + Duration::from_millis(2_149)),
        None
    );
    assert_eq!(
        wake.due(now + Duration::from_millis(2_150)),
        Some(WakeAttempt::Retry)
    );
    assert_eq!(wake.due(now + Duration::from_secs(12)), None);
    assert!(wake.record_frame());
    assert!(!wake.record_frame());

    // Frame arriving after Initial cancels Retry permanently.
    let mut after_initial = FirstFrameWake::default();
    assert_eq!(after_initial.due(now), None);
    assert_eq!(
        after_initial.due(now + Duration::from_millis(350)),
        Some(WakeAttempt::Initial)
    );
    assert!(after_initial.record_frame());
    assert_eq!(after_initial.due(now + Duration::from_secs(10)), None);

    // Fast natural first frame prevents any wake attempt.
    let mut fast = FirstFrameWake::default();
    assert_eq!(fast.due(now), None);
    assert!(!fast.record_frame());
    assert_eq!(fast.due(now + Duration::from_secs(4)), None);
}

#[test]
fn capture_target_gate_preserves_exclusive_virtual_privacy_and_allows_physical_mode() {
    assert!(capture_target_allows_first_frame_wake(
        r"\\.\DISPLAY25",
        true,
        Some(r"\\.\display25"),
        |_| true
    ));
    // Must never wake if exclusive virtual target is not actually exclusive or mismatched.
    assert!(!capture_target_allows_first_frame_wake(
        r"\\.\DISPLAY25",
        true,
        Some(r"\\.\DISPLAY25"),
        |_| false
    ));
    assert!(!capture_target_allows_first_frame_wake(
        r"\\.\DISPLAY1",
        true,
        Some(r"\\.\DISPLAY25"),
        |_| true
    ));
    assert!(!capture_target_allows_first_frame_wake(
        r"\\.\DISPLAY25",
        true,
        None,
        |_| true
    ));
    // Physical / non-exclusive capture mode wakes on the active output when target matches or is unspecified.
    assert!(capture_target_allows_first_frame_wake(
        r"\\.\DISPLAY1",
        false,
        None,
        |_| false
    ));
    assert!(capture_target_allows_first_frame_wake(
        r"\\.\DISPLAY1",
        false,
        Some(r"\\.\display1"),
        |_| false
    ));
    assert!(!capture_target_allows_first_frame_wake(
        r"\\.\DISPLAY2",
        false,
        Some(r"\\.\DISPLAY1"),
        |_| false
    ));
}

fn on_logon_desktop() -> bool {
    thread_desktop_name().is_some_and(|name| name.eq_ignore_ascii_case("Winlogon"))
        && input_desktop(false).is_ok_and(|name| name.eq_ignore_ascii_case("Winlogon"))
}

pub(crate) struct Bootstrap {
    next: Instant,
    pub streaming: bool,
}

impl Bootstrap {
    pub fn start(output: &DxgiOutputInfo, target: Option<&str>) -> Option<Self> {
        if !target.is_some_and(|name| name.eq_ignore_ascii_case(&output.output_name))
            || !on_logon_desktop()
        {
            return None;
        }
        // A single display-idle timer reset, no persistent power policy or input injection.
        unsafe {
            let _ = SetThreadExecutionState(ES_DISPLAY_REQUIRED);
            let _ = RedrawWindow(None, None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
        }
        Some(Self {
            next: Instant::now() + Duration::from_millis(350),
            streaming: false,
        })
    }

    pub fn poll(
        &mut self,
        output: &DxgiOutputInfo,
        pixels: &mut Vec<u8>,
    ) -> Result<bool, &'static str> {
        if Instant::now() < self.next {
            return Ok(false);
        }
        self.next = Instant::now() + Duration::from_millis(200);
        if !on_logon_desktop() {
            return Err("desktop changed before copy");
        }
        copy_display(output, pixels)?;
        if !on_logon_desktop() {
            pixels.clear();
            return Err("desktop changed during copy");
        }
        if !has_content(pixels) {
            return Err("blank display surface");
        }
        self.streaming = true;
        Ok(true)
    }
}

// Ignore alpha and isolated bright pixels. A uniform placeholder must never enable input.
fn has_content(bgra: &[u8]) -> bool {
    let Some(first) = bgra.get(..3) else {
        return false;
    };
    bgra.chunks_exact(4)
        .filter(|p| p[..3].iter().zip(first).any(|(a, b)| a.abs_diff(*b) > 16))
        .take(128)
        .count()
        == 128
}

fn copy_display(output: &DxgiOutputInfo, pixels: &mut Vec<u8>) -> Result<(), &'static str> {
    let (w, h) = (output.width as i32, output.height as i32);
    if !(1..=8192).contains(&w) || !(1..=8192).contains(&h) {
        return Err("invalid dimensions");
    }
    let name: Vec<u16> = output.output_name.encode_utf16().chain([0]).collect();
    let mut info = BITMAPINFO::default();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    // The DC is bound to the selected device, never the entire multi-monitor desktop.
    unsafe {
        let device = PCWSTR(name.as_ptr());
        let src = CreateDCW(device, device, PCWSTR::null(), None);
        if src.is_invalid() {
            return Err("display DC unavailable");
        }
        let mem = CreateCompatibleDC(Some(src));
        let bitmap = CreateCompatibleBitmap(src, w, h);
        let result = (|| {
            if mem.is_invalid() || bitmap.is_invalid() {
                return Err("bitmap allocation failed");
            }
            if GetDeviceCaps(Some(src), HORZRES) != w || GetDeviceCaps(Some(src), VERTRES) != h {
                return Err("display mode changed");
            }
            let old = SelectObject(mem, bitmap.into());
            if old.is_invalid() {
                return Err("bitmap selection failed");
            }
            let copied = BitBlt(mem, 0, 0, w, h, Some(src), 0, 0, SRCCOPY);
            let _ = SelectObject(mem, old);
            copied.map_err(|_| "display copy failed")?;
            pixels.resize(w as usize * h as usize * 4, 0);
            let rows = GetDIBits(
                mem,
                bitmap,
                0,
                h as u32,
                Some(pixels.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            if rows != h {
                return Err("incomplete bitmap");
            }
            Ok(())
        })();
        if !bitmap.is_invalid() {
            let _ = DeleteObject(bitmap.into());
        }
        if !mem.is_invalid() {
            let _ = DeleteDC(mem);
        }
        let _ = DeleteDC(src);
        result
    }
}

#[test]
fn blank_alpha_noise_and_small_artifacts_never_enable_input() {
    assert!(!has_content(&[]));
    let mut frame = [20, 20, 20, 255].repeat(512);
    frame[3] = 0;
    assert!(!has_content(&frame));
    frame[4..512].fill(240);
    assert!(!has_content(&frame));
    frame[512] = 240;
    assert!(has_content(&frame));
}
