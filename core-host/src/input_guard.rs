//! Phase 2 Local Physical Input Guard (`WH_KEYBOARD_LL` + `WH_MOUSE_LL`).
//!
//! Blocks local physical keyboard & mouse input on the host while allowing remote client
//! `SendInput` events tagged with `PRISMDESK_INPUT_EXTRA_INFO`.
//!
//! Safety guarantees:
//! - Physical `Ctrl + Alt + Esc` immediately deactivates the input guard and invokes the
//!   configured emergency escape callback (restoring physical displays & audio privacy).
//! - Windows Secure Attention Sequence (`Ctrl + Alt + Del`) is never interceptable by
//!   user-mode hooks.
//! - Guaranteed `UnhookWindowsHookEx` + dedicated message-loop thread shutdown on
//!   `deactivate()` and `Drop`.

use crate::input::PRISMDESK_INPUT_EXTRA_INFO;
use std::sync::{Arc, Mutex};

pub const VK_ESCAPE_CODE: u32 = 0x1B;

/// Callback invoked asynchronously (off the hook proc) when the physical user presses
/// the emergency escape hotkey (`Ctrl + Alt + Esc`).
pub type EscapeCallback = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlInputKind {
    Keyboard {
        vk_code: u32,
        is_key_down: bool,
        ctrl_down: bool,
        alt_down: bool,
    },
    Mouse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlGuardDecision {
    Allow,
    Block,
    EmergencyEscape,
}

/// Pure, deterministic low-level hook filter decision logic.
///
/// - When `guard_active == false`: always `Allow`.
/// - When `is_injected && extra_info == PRISMDESK_INPUT_EXTRA_INFO`: always `Allow`
///   (remote client input injected by `PrismDeskService`).
/// - When physical `Ctrl + Alt + Esc` key-down arrives: `EmergencyEscape`.
/// - All other keyboard & mouse events while active: `Block`.
pub fn should_allow_ll_event(
    guard_active: bool,
    is_injected: bool,
    extra_info: usize,
    kind: LlInputKind,
) -> LlGuardDecision {
    if !guard_active {
        return LlGuardDecision::Allow;
    }
    if is_injected && extra_info == PRISMDESK_INPUT_EXTRA_INFO {
        return LlGuardDecision::Allow;
    }
    if let LlInputKind::Keyboard {
        vk_code,
        is_key_down: true,
        ctrl_down: true,
        alt_down: true,
    } = kind
    {
        if vk_code == VK_ESCAPE_CODE {
            return LlGuardDecision::EmergencyEscape;
        }
    }
    LlGuardDecision::Block
}

/// Abstract input guard backend so real Windows `WH_KEYBOARD_LL`/`WH_MOUSE_LL` hooks and
/// zero-mutation unit tests share the exact same controller lifecycle.
pub trait InputGuardBackend: Send + Sync {
    fn activate(&self, on_escape: EscapeCallback) -> Result<(), String>;
    fn deactivate(&self) -> Result<(), String>;
    fn is_active(&self) -> bool;
}

/// No-op input guard backend for safe automated tests that must not install OS hooks.
#[derive(Debug, Default)]
pub struct NoopInputGuardBackend {
    active: std::sync::atomic::AtomicBool,
}

impl InputGuardBackend for NoopInputGuardBackend {
    fn activate(&self, _on_escape: EscapeCallback) -> Result<(), String> {
        self.active.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    fn deactivate(&self) -> Result<(), String> {
        self.active.store(false, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    fn is_active(&self) -> bool {
        self.active.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// Real Windows backend spawning a dedicated message-loop thread for `WH_KEYBOARD_LL` & `WH_MOUSE_LL`.
#[derive(Default)]
pub struct WindowsInputGuardBackend {
    #[cfg(windows)]
    state: Mutex<Option<windows_impl::HookThreadHandle>>,
}

impl InputGuardBackend for WindowsInputGuardBackend {
    fn activate(&self, on_escape: EscapeCallback) -> Result<(), String> {
        #[cfg(windows)]
        {
            let mut slot = self.state.lock().expect("input_guard backend mutex poisoned");
            if let Some(ref handle) = *slot {
                if handle.is_running() {
                    return Ok(());
                }
            }
            // Clean up any exited handle (e.g. after Ctrl+Alt+Esc self-shutdown)
            if let Some(old) = slot.take() {
                old.stop_and_join();
            }
            let handle = windows_impl::HookThreadHandle::spawn(on_escape)?;
            *slot = Some(handle);
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = on_escape;
            Err("Local input guard is only supported on Windows".to_string())
        }
    }

    fn deactivate(&self) -> Result<(), String> {
        #[cfg(windows)]
        {
            let taken = {
                let mut slot = self.state.lock().expect("input_guard backend mutex poisoned");
                slot.take()
            };
            if let Some(handle) = taken {
                handle.stop_and_join();
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            Ok(())
        }
    }

    fn is_active(&self) -> bool {
        #[cfg(windows)]
        {
            let slot = self.state.lock().expect("input_guard backend mutex poisoned");
            slot.as_ref().map(|h| h.is_running()).unwrap_or(false)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}

/// High-level local physical input guard with emergency escape wiring and guaranteed `Drop` cleanup.
pub struct LocalInputGuard {
    backend: Arc<dyn InputGuardBackend>,
    escape_callback: Arc<Mutex<Option<EscapeCallback>>>,
}

impl LocalInputGuard {
    pub fn new(backend: Arc<dyn InputGuardBackend>) -> Self {
        Self {
            backend,
            escape_callback: Arc::new(Mutex::new(None)),
        }
    }

    pub fn new_windows() -> Self {
        Self::new(Arc::new(WindowsInputGuardBackend::default()))
    }

    pub fn new_noop() -> Self {
        Self::new(Arc::new(NoopInputGuardBackend::default()))
    }

    pub fn set_escape_callback(&self, cb: EscapeCallback) {
        let mut slot = self
            .escape_callback
            .lock()
            .expect("escape_callback mutex poisoned");
        *slot = Some(cb);
    }

    pub fn activate(&self) -> Result<bool, String> {
        if self.backend.is_active() {
            return Ok(true);
        }
        let cb_slot = self.escape_callback.clone();
        let backend_ref = self.backend.clone();
        let on_escape: EscapeCallback = Arc::new(move || {
            let _ = backend_ref.deactivate();
            let cb = cb_slot.lock().ok().and_then(|g| g.clone());
            if let Some(f) = cb {
                f();
            }
        });
        self.backend.activate(on_escape)?;
        Ok(self.backend.is_active())
    }

    pub fn deactivate(&self) -> Result<bool, String> {
        self.backend.deactivate()?;
        Ok(self.backend.is_active())
    }

    pub fn is_active(&self) -> bool {
        self.backend.is_active()
    }
}

impl Drop for LocalInputGuard {
    fn drop(&mut self) {
        let _ = self.backend.deactivate();
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::mpsc;
    use std::thread::JoinHandle;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_MENU, VK_RCONTROL, VK_RMENU,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, PeekMessageW, PostThreadMessageW,
        SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT,
        LLKHF_INJECTED, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL,
        WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_USER,
    };

    const LLMHF_INJECTED_FLAG: u32 = 0x0000_0001;

    static HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);
    static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
    static PHYS_LCTRL: AtomicBool = AtomicBool::new(false);
    static PHYS_RCTRL: AtomicBool = AtomicBool::new(false);
    static PHYS_LALT: AtomicBool = AtomicBool::new(false);
    static PHYS_RALT: AtomicBool = AtomicBool::new(false);
    static ESCAPE_CALLBACK: Mutex<Option<EscapeCallback>> = Mutex::new(None);

    fn reset_physical_modifiers() {
        PHYS_LCTRL.store(false, Ordering::SeqCst);
        PHYS_RCTRL.store(false, Ordering::SeqCst);
        PHYS_LALT.store(false, Ordering::SeqCst);
        PHYS_RALT.store(false, Ordering::SeqCst);
    }

    fn update_physical_modifier(vk: u32, is_down: bool, is_up: bool) {
        if !is_down && !is_up {
            return;
        }
        let val = is_down;
        if vk == VK_LCONTROL.0 as u32 {
            PHYS_LCTRL.store(val, Ordering::SeqCst);
        } else if vk == VK_RCONTROL.0 as u32 {
            PHYS_RCTRL.store(val, Ordering::SeqCst);
        } else if vk == VK_CONTROL.0 as u32 {
            PHYS_LCTRL.store(val, Ordering::SeqCst);
        } else if vk == VK_LMENU.0 as u32 {
            PHYS_LALT.store(val, Ordering::SeqCst);
        } else if vk == VK_RMENU.0 as u32 {
            PHYS_RALT.store(val, Ordering::SeqCst);
        } else if vk == VK_MENU.0 as u32 {
            PHYS_LALT.store(val, Ordering::SeqCst);
        }
    }

    fn trigger_emergency_escape() {
        if !HOOK_ACTIVE.swap(false, Ordering::SeqCst) {
            return;
        }
        reset_physical_modifiers();
        let tid = HOOK_THREAD_ID.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        let cb = ESCAPE_CALLBACK.lock().ok().and_then(|mut g| g.take());
        if let Some(f) = cb {
            // NEVER block inside WH_KEYBOARD_LL: invoke escape callback on a dedicated thread.
            let _ = std::thread::Builder::new()
                .name("prismdesk-input-escape".to_string())
                .spawn(move || f());
        }
    }

    unsafe extern "system" fn keyboard_ll_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code < 0 || !HOOK_ACTIVE.load(Ordering::Acquire) {
            return CallNextHookEx(None, code, wparam, lparam);
        }
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let is_injected = (kb.flags.0 & LLKHF_INJECTED.0) != 0;
        let extra_info = kb.dwExtraInfo;

        let msg = wparam.0 as u32;
        let is_key_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_key_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;

        // Track physical modifier presses even when blocked so Ctrl+Alt+Esc always works.
        if !(is_injected && extra_info == PRISMDESK_INPUT_EXTRA_INFO) {
            update_physical_modifier(kb.vkCode, is_key_down, is_key_up);
        }

        let ctrl_down = PHYS_LCTRL.load(Ordering::Acquire)
            || PHYS_RCTRL.load(Ordering::Acquire)
            || (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
        let alt_down = PHYS_LALT.load(Ordering::Acquire)
            || PHYS_RALT.load(Ordering::Acquire)
            || (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;

        match should_allow_ll_event(
            true,
            is_injected,
            extra_info,
            LlInputKind::Keyboard {
                vk_code: kb.vkCode,
                is_key_down,
                ctrl_down,
                alt_down,
            },
        ) {
            LlGuardDecision::Allow => CallNextHookEx(None, code, wparam, lparam),
            LlGuardDecision::Block => LRESULT(1),
            LlGuardDecision::EmergencyEscape => {
                trigger_emergency_escape();
                LRESULT(1)
            }
        }
    }

    unsafe extern "system" fn mouse_ll_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code < 0 || !HOOK_ACTIVE.load(Ordering::Acquire) {
            return CallNextHookEx(None, code, wparam, lparam);
        }
        let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        let is_injected = (ms.flags & LLMHF_INJECTED_FLAG) != 0;
        let extra_info = ms.dwExtraInfo;

        match should_allow_ll_event(true, is_injected, extra_info, LlInputKind::Mouse) {
            LlGuardDecision::Allow => CallNextHookEx(None, code, wparam, lparam),
            LlGuardDecision::Block | LlGuardDecision::EmergencyEscape => LRESULT(1),
        }
    }

    pub struct HookThreadHandle {
        thread_id: u32,
        running: Arc<AtomicBool>,
        join: Option<JoinHandle<()>>,
    }

    impl HookThreadHandle {
        pub fn spawn(on_escape: EscapeCallback) -> Result<Self, String> {
            reset_physical_modifiers();
            if let Ok(mut slot) = ESCAPE_CALLBACK.lock() {
                *slot = Some(on_escape);
            }
            HOOK_ACTIVE.store(true, Ordering::SeqCst);

            let running = Arc::new(AtomicBool::new(true));
            let running_bg = running.clone();
            let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);

            let join = std::thread::Builder::new()
                .name("prismdesk-input-guard".to_string())
                .spawn(move || unsafe {
                    // Force message queue creation before reporting thread_id to caller.
                    let mut msg = MSG::default();
                    let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
                    let tid = GetCurrentThreadId();
                    HOOK_THREAD_ID.store(tid, Ordering::Release);

                    let kb_hook: HHOOK =
                        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_ll_proc), None, 0) {
                            Ok(h) => h,
                            Err(e) => {
                                HOOK_ACTIVE.store(false, Ordering::SeqCst);
                                HOOK_THREAD_ID.store(0, Ordering::Release);
                                running_bg.store(false, Ordering::Release);
                                let _ = ready_tx.send(Err(format!(
                                    "SetWindowsHookExW(WH_KEYBOARD_LL) failed: {e}"
                                )));
                                return;
                            }
                        };

                    let mouse_hook: HHOOK =
                        match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_ll_proc), None, 0) {
                            Ok(h) => h,
                            Err(e) => {
                                let _ = UnhookWindowsHookEx(kb_hook);
                                HOOK_ACTIVE.store(false, Ordering::SeqCst);
                                HOOK_THREAD_ID.store(0, Ordering::Release);
                                running_bg.store(false, Ordering::Release);
                                let _ = ready_tx.send(Err(format!(
                                    "SetWindowsHookExW(WH_MOUSE_LL) failed: {e}"
                                )));
                                return;
                            }
                        };

                    let _ = ready_tx.send(Ok(tid));

                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }

                    let _ = UnhookWindowsHookEx(kb_hook);
                    let _ = UnhookWindowsHookEx(mouse_hook);
                    HOOK_ACTIVE.store(false, Ordering::SeqCst);
                    HOOK_THREAD_ID.store(0, Ordering::Release);
                    reset_physical_modifiers();
                    running_bg.store(false, Ordering::Release);
                })
                .map_err(|e| format!("Failed to spawn input guard thread: {e}"))?;

            match ready_rx.recv() {
                Ok(Ok(thread_id)) => Ok(Self {
                    thread_id,
                    running,
                    join: Some(join),
                }),
                Ok(Err(e)) => {
                    let _ = join.join();
                    Err(e)
                }
                Err(e) => {
                    HOOK_ACTIVE.store(false, Ordering::SeqCst);
                    let _ = join.join();
                    Err(format!("Input guard hook thread exited early: {e}"))
                }
            }
        }

        pub fn is_running(&self) -> bool {
            self.running.load(Ordering::Acquire) && HOOK_ACTIVE.load(Ordering::Acquire)
        }

        pub fn stop_and_join(mut self) {
            HOOK_ACTIVE.store(false, Ordering::SeqCst);
            reset_physical_modifiers();
            if let Ok(mut slot) = ESCAPE_CALLBACK.lock() {
                *slot = None;
            }
            if self.thread_id != 0 {
                unsafe {
                    let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(join) = self.join.take() {
                if std::thread::current().id() != join.thread().id() {
                    let _ = join.join();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct MockInputGuardBackend {
        active: AtomicBool,
        activate_calls: AtomicUsize,
        deactivate_calls: AtomicUsize,
        saved_escape: Mutex<Option<EscapeCallback>>,
    }

    impl MockInputGuardBackend {
        fn new() -> Self {
            Self {
                active: AtomicBool::new(false),
                activate_calls: AtomicUsize::new(0),
                deactivate_calls: AtomicUsize::new(0),
                saved_escape: Mutex::new(None),
            }
        }

        fn simulate_ctrl_alt_esc(&self) {
            self.active.store(false, Ordering::SeqCst);
            let cb = self.saved_escape.lock().unwrap().take();
            if let Some(f) = cb {
                f();
            }
        }
    }

    impl InputGuardBackend for MockInputGuardBackend {
        fn activate(&self, on_escape: EscapeCallback) -> Result<(), String> {
            self.activate_calls.fetch_add(1, Ordering::SeqCst);
            self.active.store(true, Ordering::SeqCst);
            *self.saved_escape.lock().unwrap() = Some(on_escape);
            Ok(())
        }

        fn deactivate(&self) -> Result<(), String> {
            self.deactivate_calls.fetch_add(1, Ordering::SeqCst);
            self.active.store(false, Ordering::SeqCst);
            *self.saved_escape.lock().unwrap() = None;
            Ok(())
        }

        fn is_active(&self) -> bool {
            self.active.load(Ordering::Acquire)
        }
    }

    #[test]
    fn ll_event_decision_allows_prismdesk_injected_and_blocks_local_physical() {
        // Inactive guard allows everything
        assert_eq!(
            should_allow_ll_event(false, false, 0, LlInputKind::Mouse),
            LlGuardDecision::Allow
        );

        // Active guard allows PrismDesk SendInput events (keyboard + mouse)
        assert_eq!(
            should_allow_ll_event(
                true,
                true,
                PRISMDESK_INPUT_EXTRA_INFO,
                LlInputKind::Mouse
            ),
            LlGuardDecision::Allow
        );
        assert_eq!(
            should_allow_ll_event(
                true,
                true,
                PRISMDESK_INPUT_EXTRA_INFO,
                LlInputKind::Keyboard {
                    vk_code: 0x41,
                    is_key_down: true,
                    ctrl_down: false,
                    alt_down: false,
                }
            ),
            LlGuardDecision::Allow
        );

        // Active guard blocks local physical mouse & keyboard
        assert_eq!(
            should_allow_ll_event(true, false, 0, LlInputKind::Mouse),
            LlGuardDecision::Block
        );
        assert_eq!(
            should_allow_ll_event(
                true,
                false,
                0,
                LlInputKind::Keyboard {
                    vk_code: 0x41,
                    is_key_down: true,
                    ctrl_down: false,
                    alt_down: false,
                }
            ),
            LlGuardDecision::Block
        );

        // Active guard blocks injected events WITHOUT PrismDesk extra info
        assert_eq!(
            should_allow_ll_event(true, true, 0x1234, LlInputKind::Mouse),
            LlGuardDecision::Block
        );
        // Non-injected event spoofing extra info is still blocked
        assert_eq!(
            should_allow_ll_event(
                true,
                false,
                PRISMDESK_INPUT_EXTRA_INFO,
                LlInputKind::Mouse
            ),
            LlGuardDecision::Block
        );
    }

    #[test]
    fn ll_event_decision_triggers_emergency_escape_on_ctrl_alt_esc_keydown_only() {
        assert_eq!(
            should_allow_ll_event(
                true,
                false,
                0,
                LlInputKind::Keyboard {
                    vk_code: VK_ESCAPE_CODE,
                    is_key_down: true,
                    ctrl_down: true,
                    alt_down: true,
                }
            ),
            LlGuardDecision::EmergencyEscape
        );

        // Esc key-up or missing Ctrl/Alt must NOT trigger escape
        assert_eq!(
            should_allow_ll_event(
                true,
                false,
                0,
                LlInputKind::Keyboard {
                    vk_code: VK_ESCAPE_CODE,
                    is_key_down: false,
                    ctrl_down: true,
                    alt_down: true,
                }
            ),
            LlGuardDecision::Block
        );
        assert_eq!(
            should_allow_ll_event(
                true,
                false,
                0,
                LlInputKind::Keyboard {
                    vk_code: VK_ESCAPE_CODE,
                    is_key_down: true,
                    ctrl_down: true,
                    alt_down: false,
                }
            ),
            LlGuardDecision::Block
        );
        assert_eq!(
            should_allow_ll_event(
                true,
                false,
                0,
                LlInputKind::Keyboard {
                    vk_code: VK_ESCAPE_CODE,
                    is_key_down: true,
                    ctrl_down: false,
                    alt_down: true,
                }
            ),
            LlGuardDecision::Block
        );
    }

    #[test]
    fn local_input_guard_deactivates_on_drop_and_invokes_escape_callback() {
        let backend = Arc::new(MockInputGuardBackend::new());
        let escaped = Arc::new(AtomicUsize::new(0));
        let escaped_clone = escaped.clone();

        {
            let guard = LocalInputGuard::new(backend.clone());
            guard.set_escape_callback(Arc::new(move || {
                escaped_clone.fetch_add(1, Ordering::SeqCst);
            }));

            assert!(guard.activate().unwrap());
            assert!(guard.is_active());
            // Idempotent activate
            assert!(guard.activate().unwrap());
            assert_eq!(backend.activate_calls.load(Ordering::SeqCst), 1);

            // Simulate Ctrl+Alt+Esc
            backend.simulate_ctrl_alt_esc();
            assert!(!guard.is_active());
            assert_eq!(escaped.load(Ordering::SeqCst), 1);

            // Re-activate and verify Drop cleans up automatically
            assert!(guard.activate().unwrap());
            assert!(guard.is_active());
        }

        assert!(!backend.is_active());
        assert!(backend.deactivate_calls.load(Ordering::SeqCst) >= 2);
    }
}
