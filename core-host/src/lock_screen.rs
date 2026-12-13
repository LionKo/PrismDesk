//! Bootstrap a static Winlogon desktop when duplication reports only cursor updates.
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

// Owned by the video thread, not by a capturer. Reopening DXGI must not repeat the move.
#[derive(Default)]
pub(crate) enum FirstFrameWake {
    #[default]
    Waiting,
    Armed(Instant),
    Checked,
    Finished,
}

impl FirstFrameWake {
    pub fn due(&mut self, now: Instant) -> bool {
        match self {
            Self::Waiting => *self = Self::Armed(now + Duration::from_millis(650)),
            Self::Armed(deadline) if now >= *deadline => {
                *self = Self::Checked;
                return true;
            }
            _ => {}
        }
        false
    }

    pub fn record_frame(&mut self) -> bool {
        let checked = matches!(self, Self::Checked);
        *self = Self::Finished;
        checked
    }
}

fn locked_session() -> bool {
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
            return false;
        }
        let locked = if size as usize >= std::mem::size_of::<WTSINFOEXW>() {
            let info = &*buffer.0.cast::<WTSINFOEXW>();
            info.Level == 1
                && info.Data.WTSInfoExLevel1.SessionId != 0
                && info.Data.WTSInfoExLevel1.SessionState == WTSActive
                && info.Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK as i32
        } else {
            false
        };
        WTSFreeMemory(buffer.0.cast());
        locked
    }
}

fn same_default(thread: Option<&str>, active: Option<&str>) -> bool {
    [thread, active]
        .iter()
        .all(|name| name.is_some_and(|v| v.eq_ignore_ascii_case("Default")))
}

pub(crate) fn wake_locked_default() -> Result<bool, crate::input::InputError> {
    use crate::input::{windows_impl::inject_win32, InputEvent};
    if !same_default(
        thread_desktop_name().as_deref(),
        input_desktop(false).ok().as_deref(),
    ) || !locked_session()
    {
        return Ok(false);
    }
    // Fixed local event only. No queued controller input is forwarded or replayed.
    inject_win32(InputEvent::MouseMoveRelative { dx: 1, dy: 0 }, None)?;
    Ok(true)
}

#[test]
fn wake_requires_matching_desktops_and_is_once_per_stream() {
    assert!(same_default(Some("Default"), Some("default")));
    assert!(!same_default(None, Some("Default")));
    assert!(!same_default(Some("Default"), Some("Winlogon")));
    assert!(!same_default(Some("Winlogon"), Some("Winlogon")));
    let now = Instant::now();
    let mut wake = FirstFrameWake::default();
    assert!(!wake.due(now));
    assert!(!wake.due(now + Duration::from_millis(649)));
    assert!(wake.due(now + Duration::from_millis(650)));
    assert!(!wake.due(now + Duration::from_secs(12)));
    assert!(wake.record_frame());
    assert!(!wake.record_frame());
    let mut fast = FirstFrameWake::default();
    assert!(!fast.due(now));
    assert!(!fast.record_frame());
    assert!(!fast.due(now + Duration::from_secs(4)));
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
