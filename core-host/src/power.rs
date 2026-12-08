//! Safe Windows remote power execution (`shutdown`, `reboot`, `lock`, `cancel_shutdown`)
//! for authenticated mTLS `/power` requests on `PrismDeskService`.
//!
//! Handles both interactive user-mode sessions (`user_background`) and elevated `LocalSystem`
//! service/worker sessions (`--service` / `--worker`), returning immediately so the HTTP 200
//! response flushes cleanly before any scheduled shutdown/reboot takes effect.

use std::sync::Arc;

pub const DEFAULT_POWER_DELAY_SECS: u32 = 5;
pub const MAX_POWER_DELAY_SECS: u32 = 3600;

/// Supported remote power actions on the PrismDesk host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Shutdown,
    Reboot,
    Lock,
    CancelShutdown,
    SendSas,
}

impl PowerAction {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "shutdown" => Ok(Self::Shutdown),
            "reboot" => Ok(Self::Reboot),
            "lock" => Ok(Self::Lock),
            "cancel_shutdown" => Ok(Self::CancelShutdown),
            "sas" | "cad" | "ctrl_alt_del" => Ok(Self::SendSas),
            other => Err(format!(
                "Unsupported power action '{other}' (expected shutdown, reboot, lock, cancel_shutdown, or sas)"
            )),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Shutdown => "shutdown",
            Self::Reboot => "reboot",
            Self::Lock => "lock",
            Self::CancelShutdown => "cancel_shutdown",
            Self::SendSas => "sas",
        }
    }

    /// Normalizes the requested delay in seconds.
    /// Shutdown/reboot always preserve at least 1s (default 5s when omitted or 0)
    /// so the HTTP 200 response completes cleanly and the user has time to cancel.
    pub fn normalize_delay(&self, requested: Option<u32>) -> u32 {
        match self {
            Self::Shutdown | Self::Reboot => match requested {
                None | Some(0) => DEFAULT_POWER_DELAY_SECS,
                Some(d) => d.clamp(1, MAX_POWER_DELAY_SECS),
            },
            Self::Lock | Self::CancelShutdown | Self::SendSas => 0,
        }
    }
}

/// Result of attempting to execute a remote power action on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerExecutionOutcome {
    pub accepted: bool,
    pub delay_secs: u32,
    pub message: String,
}

/// Injectable executor so unit/integration tests can verify `/power` routing and mTLS auth
/// without ever shutting down, rebooting, or locking the developer's machine.
pub type PowerExecutor =
    Arc<dyn Fn(PowerAction, u32) -> PowerExecutionOutcome + Send + Sync>;

pub fn default_power_executor() -> PowerExecutor {
    Arc::new(execute_power_action)
}

/// Builds the exact argument list for Windows `shutdown.exe`.
pub fn build_shutdown_exe_args(action: PowerAction, delay_secs: u32) -> Option<Vec<String>> {
    let delay = action.normalize_delay(Some(delay_secs));
    match action {
        PowerAction::Shutdown => Some(vec![
            "/s".to_string(),
            "/t".to_string(),
            delay.to_string(),
            "/f".to_string(),
            "/c".to_string(),
            "PrismDesk 远程关机".to_string(),
        ]),
        PowerAction::Reboot => Some(vec![
            "/r".to_string(),
            "/t".to_string(),
            delay.to_string(),
            "/f".to_string(),
            "/c".to_string(),
            "PrismDesk 远程重启".to_string(),
        ]),
        PowerAction::CancelShutdown => Some(vec!["/a".to_string()]),
        PowerAction::Lock | PowerAction::SendSas => None,
    }
}

/// Interprets a `shutdown.exe` exit code into a user-friendly `PowerExecutionOutcome`.
pub fn interpret_shutdown_exit_code(
    action: PowerAction,
    delay_secs: u32,
    exit_code: Option<i32>,
) -> PowerExecutionOutcome {
    let delay = action.normalize_delay(Some(delay_secs));
    match (action, exit_code) {
        (PowerAction::Shutdown, Some(0)) => PowerExecutionOutcome {
            accepted: true,
            delay_secs: delay,
            message: format!("已计划在 {delay} 秒后关闭远端主机"),
        },
        (PowerAction::Reboot, Some(0)) => PowerExecutionOutcome {
            accepted: true,
            delay_secs: delay,
            message: format!("已计划在 {delay} 秒后重启远端主机"),
        },
        (PowerAction::CancelShutdown, Some(0)) => PowerExecutionOutcome {
            accepted: true,
            delay_secs: 0,
            message: "已取消远端主机的关机/重启计划".to_string(),
        },
        (PowerAction::Shutdown | PowerAction::Reboot, Some(1190)) => PowerExecutionOutcome {
            accepted: false,
            delay_secs: delay,
            message: "远端主机已有正在进行的关机或重启计划，请先取消后再重试".to_string(),
        },
        (PowerAction::CancelShutdown, Some(1116)) => PowerExecutionOutcome {
            accepted: false,
            delay_secs: 0,
            message: "当前没有待取消的关机或重启计划".to_string(),
        },
        (_, Some(5)) => PowerExecutionOutcome {
            accepted: false,
            delay_secs: delay,
            message: "远端主机权限不足，无法执行电源操作（需要关机权限）".to_string(),
        },
        (_, code) => PowerExecutionOutcome {
            accepted: false,
            delay_secs: delay,
            message: format!(
                "远端电源命令 {} 执行失败（退出码 {}）",
                action.as_str(),
                code.map(|c| c.to_string())
                    .unwrap_or_else(|| "unknown".to_string())
            ),
        },
    }
}

/// Executes a validated remote power action on the local host OS.
pub fn execute_power_action(action: PowerAction, delay_secs: u32) -> PowerExecutionOutcome {
    #[cfg(windows)]
    {
        windows_impl::execute(action, delay_secs)
    }
    #[cfg(not(windows))]
    {
        let delay = action.normalize_delay(Some(delay_secs));
        PowerExecutionOutcome {
            accepted: false,
            delay_secs: delay,
            message: "Remote power actions are only supported on Windows hosts".to_string(),
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::mem::size_of;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, LUID};
    use windows::Win32::Security::{
        AdjustTokenPrivileges, DuplicateTokenEx, LookupPrivilegeValueW, SecurityImpersonation,
        TokenPrimary, LUID_AND_ATTRIBUTES, SE_ASSIGNPRIMARYTOKEN_NAME, SE_INCREASE_QUOTA_NAME,
        SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME, SE_TCB_NAME, TOKEN_ADJUST_PRIVILEGES,
        TOKEN_ALL_ACCESS, TOKEN_PRIVILEGES, TOKEN_QUERY,
    };
    use windows::Win32::System::RemoteDesktop::{
        ProcessIdToSessionId, WTSGetActiveConsoleSessionId, WTSQueryUserToken,
    };
    use windows::Win32::System::Threading::{
        CreateProcessAsUserW, GetCurrentProcess, GetCurrentProcessId, OpenProcessToken,
        WaitForSingleObject, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
    };

    const NO_ACTIVE_CONSOLE_SESSION: u32 = 0xFFFF_FFFF;
    const ERROR_NO_TOKEN_CODE: u32 = 1008;

    #[link(name = "user32")]
    extern "system" {
        fn LockWorkStation() -> i32;
    }

    struct OwnedHandle(HANDLE);

    impl OwnedHandle {
        fn raw(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn system32_exe(name: &str) -> PathBuf {
        let sysroot = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let candidate = sysroot.join("System32").join(name);
        if candidate.exists() {
            candidate
        } else {
            PathBuf::from(name)
        }
    }

    fn enable_current_process_privilege(priv_name: PCWSTR) {
        unsafe {
            let mut raw_token = HANDLE::default();
            if OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
                &mut raw_token,
            )
            .is_err()
            {
                return;
            }
            let token = OwnedHandle(raw_token);
            let mut luid = LUID::default();
            if LookupPrivilegeValueW(None, priv_name, &mut luid).is_err() {
                return;
            }
            let tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            let _ = AdjustTokenPrivileges(token.raw(), false, Some(&tp), 0, None, None);
        }
    }

    pub fn execute(action: PowerAction, delay_secs: u32) -> PowerExecutionOutcome {
        let delay = action.normalize_delay(Some(delay_secs));
        if action == PowerAction::Lock {
            return lock_active_console_session();
        }
        if action == PowerAction::SendSas {
            return send_ctrl_alt_del_sas();
        }

        // Best-effort enable SeShutdownPrivilege on current token before spawning shutdown.exe.
        enable_current_process_privilege(SE_SHUTDOWN_NAME);

        let Some(args) = build_shutdown_exe_args(action, delay) else {
            return PowerExecutionOutcome {
                accepted: false,
                delay_secs: delay,
                message: "内部错误：缺少电源命令参数".to_string(),
            };
        };

        let exe = system32_exe("shutdown.exe");
        match Command::new(&exe)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .status()
        {
            Ok(status) => interpret_shutdown_exit_code(action, delay, status.code()),
            Err(err) => PowerExecutionOutcome {
                accepted: false,
                delay_secs: delay,
                message: format!("无法启动系统关机程序 ({}): {err}", exe.display()),
            },
        }
    }

    fn send_ctrl_alt_del_sas() -> PowerExecutionOutcome {
        use windows::core::PCSTR;
        use windows::Win32::Foundation::FreeLibrary;
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        use windows::Win32::System::Registry::{
            RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_SET_VALUE,
            REG_DWORD, REG_OPTION_NON_VOLATILE,
        };

        enable_current_process_privilege(SE_TCB_NAME);

        // Best-effort enable SoftwareSASGeneration = 3 (services + apps) when running elevated/SYSTEM.
        unsafe {
            let subkey = to_wide_null(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System");
            let val_name = to_wide_null("SoftwareSASGeneration");
            let mut hkey = HKEY::default();
            if RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(subkey.as_ptr()),
                Some(0),
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey,
                None,
            )
            .is_ok()
            {
                let v: u32 = 3;
                let _ = RegSetValueExW(
                    hkey,
                    PCWSTR(val_name.as_ptr()),
                    Some(0),
                    REG_DWORD,
                    Some(&v.to_le_bytes()),
                );
                let _ = RegCloseKey(hkey);
            }
        }

        let dll_path = system32_exe("sas.dll");
        let dll_wide = to_wide_null(&dll_path.to_string_lossy());
        unsafe {
            let Ok(hmod) = LoadLibraryW(PCWSTR(dll_wide.as_ptr())) else {
                return PowerExecutionOutcome {
                    accepted: false,
                    delay_secs: 0,
                    message: "未能加载系统 sas.dll，无法注入 Ctrl+Alt+Del".to_string(),
                };
            };
            let proc = GetProcAddress(hmod, PCSTR(b"SendSAS\0".as_ptr()));
            let Some(func) = proc else {
                let _ = FreeLibrary(hmod);
                return PowerExecutionOutcome {
                    accepted: false,
                    delay_secs: 0,
                    message: "sas.dll 中未找到 SendSAS 入口".to_string(),
                };
            };
            let send_sas: extern "system" fn(i32) = std::mem::transmute(func);
            // AsUser = FALSE (0) allows LocalSystem service/worker to inject Secure Attention Sequence
            send_sas(0);
            let _ = FreeLibrary(hmod);
        }

        PowerExecutionOutcome {
            accepted: true,
            delay_secs: 0,
            message: "已向远端主机发送 Ctrl+Alt+Del (SAS)".to_string(),
        }
    }

    fn lock_active_console_session() -> PowerExecutionOutcome {
        let active_session = unsafe { WTSGetActiveConsoleSessionId() };
        if active_session == NO_ACTIVE_CONSOLE_SESSION {
            return PowerExecutionOutcome {
                accepted: false,
                delay_secs: 0,
                message: "当前没有可锁定的活动桌面会话".to_string(),
            };
        }

        let mut current_session: u32 = 0;
        let has_current_session =
            unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut current_session).is_ok() };

        // Direct LockWorkStation works cleanly when running as the logged-in interactive user
        // inside the active console session (e.g. `user_background` mode).
        if has_current_session && current_session != 0 && current_session == active_session {
            if unsafe { LockWorkStation() } != 0 {
                return PowerExecutionOutcome {
                    accepted: true,
                    delay_secs: 0,
                    message: "已锁定远端主机屏幕".to_string(),
                };
            }
        }

        // Fallback for Session 0 SCM service or Session 1 LocalSystem worker:
        // query the active console user's token and launch `rundll32 user32.dll,LockWorkStation`
        // inside their interactive desktop (`winsta0\default`).
        enable_current_process_privilege(SE_TCB_NAME);
        enable_current_process_privilege(SE_ASSIGNPRIMARYTOKEN_NAME);
        enable_current_process_privilege(SE_INCREASE_QUOTA_NAME);

        let mut raw_user_token = HANDLE::default();
        let query_res = unsafe { WTSQueryUserToken(active_session, &mut raw_user_token) };
        if let Err(err) = query_res {
            let code = unsafe { GetLastError().0 };
            if code == ERROR_NO_TOKEN_CODE {
                return PowerExecutionOutcome {
                    accepted: false,
                    delay_secs: 0,
                    message: "当前桌面未登录用户或已处于锁屏状态".to_string(),
                };
            }
            return PowerExecutionOutcome {
                accepted: false,
                delay_secs: 0,
                message: format!(
                    "当前服务会话无法直接锁定屏幕（WTSQueryUserToken 失败，错误码 {code}: {err}）"
                ),
            };
        }
        let user_token = OwnedHandle(raw_user_token);

        let mut raw_primary = HANDLE::default();
        if let Err(err) = unsafe {
            DuplicateTokenEx(
                user_token.raw(),
                TOKEN_ALL_ACCESS,
                None,
                SecurityImpersonation,
                TokenPrimary,
                &mut raw_primary,
            )
        } {
            return PowerExecutionOutcome {
                accepted: false,
                delay_secs: 0,
                message: format!("复制活动会话令牌失败，无法锁屏: {err}"),
            };
        }
        let primary_token = OwnedHandle(raw_primary);

        let rundll = system32_exe("rundll32.exe");
        let cmd_str = format!("\"{}\" user32.dll,LockWorkStation", rundll.display());
        let mut cmd_wide = to_wide_null(&cmd_str);
        let mut desktop_wide = to_wide_null(r"winsta0\default");

        let mut si = STARTUPINFOW::default();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = PWSTR(desktop_wide.as_mut_ptr());

        let mut pi = PROCESS_INFORMATION::default();
        let spawn_res = unsafe {
            CreateProcessAsUserW(
                Some(primary_token.raw()),
                PCWSTR::null(),
                Some(PWSTR(cmd_wide.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_NO_WINDOW,
                None,
                PCWSTR::null(),
                &si,
                &mut pi,
            )
        };

        match spawn_res {
            Ok(()) => {
                let proc_handle = OwnedHandle(pi.hProcess);
                let _thread_handle = OwnedHandle(pi.hThread);
                unsafe {
                    let _ = WaitForSingleObject(proc_handle.raw(), 2_000);
                }
                PowerExecutionOutcome {
                    accepted: true,
                    delay_secs: 0,
                    message: "已锁定远端主机屏幕".to_string(),
                }
            }
            Err(err) => PowerExecutionOutcome {
                accepted: false,
                delay_secs: 0,
                message: format!("在活动桌面会话中执行锁屏失败: {err}"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_action_parses_case_insensitively_and_rejects_invalid() {
        assert_eq!(PowerAction::parse("shutdown").unwrap(), PowerAction::Shutdown);
        assert_eq!(PowerAction::parse(" REBOOT ").unwrap(), PowerAction::Reboot);
        assert_eq!(PowerAction::parse("Lock").unwrap(), PowerAction::Lock);
        assert_eq!(
            PowerAction::parse("cancel_shutdown").unwrap(),
            PowerAction::CancelShutdown
        );
        assert_eq!(PowerAction::parse("sas").unwrap(), PowerAction::SendSas);
        assert_eq!(
            PowerAction::parse("ctrl_alt_del").unwrap(),
            PowerAction::SendSas
        );
        assert!(PowerAction::parse("").is_err());
        assert!(PowerAction::parse("sleep").is_err());
        assert!(PowerAction::parse("shutdown /f").is_err());
    }

    #[test]
    fn power_action_delay_normalization_protects_response_window() {
        assert_eq!(PowerAction::Shutdown.normalize_delay(None), 5);
        assert_eq!(PowerAction::Shutdown.normalize_delay(Some(0)), 5);
        assert_eq!(PowerAction::Shutdown.normalize_delay(Some(5)), 5);
        assert_eq!(PowerAction::Reboot.normalize_delay(Some(99_999)), 3600);
        assert_eq!(PowerAction::Lock.normalize_delay(Some(10)), 0);
        assert_eq!(PowerAction::CancelShutdown.normalize_delay(Some(10)), 0);
    }

    #[test]
    fn builds_expected_windows_shutdown_exe_arguments() {
        assert_eq!(
            build_shutdown_exe_args(PowerAction::Shutdown, 5).unwrap(),
            vec!["/s", "/t", "5", "/f", "/c", "PrismDesk 远程关机"]
        );
        assert_eq!(
            build_shutdown_exe_args(PowerAction::Reboot, 0).unwrap(),
            vec!["/r", "/t", "5", "/f", "/c", "PrismDesk 远程重启"]
        );
        assert_eq!(
            build_shutdown_exe_args(PowerAction::CancelShutdown, 10).unwrap(),
            vec!["/a"]
        );
        assert!(build_shutdown_exe_args(PowerAction::Lock, 0).is_none());
    }

    #[test]
    fn interprets_shutdown_exe_exit_codes_cleanly() {
        let ok = interpret_shutdown_exit_code(PowerAction::Shutdown, 5, Some(0));
        assert!(ok.accepted);
        assert_eq!(ok.delay_secs, 5);
        assert!(ok.message.contains("5"));

        let already = interpret_shutdown_exit_code(PowerAction::Reboot, 5, Some(1190));
        assert!(!already.accepted);
        assert!(already.message.contains("已有正在进行"));

        let none_pending = interpret_shutdown_exit_code(PowerAction::CancelShutdown, 0, Some(1116));
        assert!(!none_pending.accepted);
        assert!(none_pending.message.contains("没有待取消"));

        let denied = interpret_shutdown_exit_code(PowerAction::Shutdown, 5, Some(5));
        assert!(!denied.accepted);
        assert!(denied.message.contains("权限不足"));
    }
}
