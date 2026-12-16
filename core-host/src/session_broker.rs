//! Windows Session 0 Supervisor -> Interactive Console Session `SYSTEM` Worker broker.
//!
//! When `PrismDeskService.exe --service` runs under Windows SCM, it runs in Session 0 where
//! Windows blocks `IDXGIOutputDuplication`, WASAPI loopback, and `SendInput`.
//! This supervisor stays in Session 0, creates a `KILL_ON_JOB_CLOSE` Job Object, and launches
//! `<current_exe> --worker` inside the active interactive console session (`WTSGetActiveConsoleSessionId`)
//! with the `LocalSystem` token so DXGI capture, hardware MFT encoding, WASAPI loopback, and
//! `SendInput` all work seamlessly—including on the Lock Screen (`Winlogon`) and UAC prompts.

use crate::HostConfig;
use std::path::{Path, PathBuf};
use tokio::sync::watch;

/// Canonical shared data directory used by `PrismDeskService` in `--service` and `--worker` modes
/// so paired clients, host certificates, and logs stay in one consistent location (`C:\ProgramData\PrismDesk`).
pub fn default_service_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
            .join("PrismDesk")
    }
    #[cfg(not(windows))]
    {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("PrismDesk")
    }
}

fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| c == ' ' || c == '\t' || c == '"') {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Builds the full Win32 command line for launching `<exe_path> --worker` with forwarded CLI flags.
pub fn build_worker_command_line(exe_path: &Path, cfg: &HostConfig) -> String {
    let mut parts = vec![
        quote_win_arg(&exe_path.to_string_lossy()),
        "--worker".to_string(),
        "--pipe-name".to_string(),
        quote_win_arg(&cfg.pipe_name),
        "--data-dir".to_string(),
        quote_win_arg(&cfg.data_dir.to_string_lossy()),
        "--http-port".to_string(),
        cfg.http_port.to_string(),
        "--https-port".to_string(),
        cfg.https_port.to_string(),
        "--rtsp-port".to_string(),
        cfg.rtsp_port.to_string(),
    ];
    if !cfg.auto_start_streaming {
        parts.push("--no-autostart".to_string());
    }
    parts.join(" ")
}

/// Sentinel returned by `WTSGetActiveConsoleSessionId` when no physical console session is active.
pub const NO_ACTIVE_CONSOLE_SESSION: u32 = 0xFFFF_FFFF;

/// Returns `true` only for real interactive console sessions (never Session 0 Services or `0xFFFFFFFF`).
pub fn is_valid_interactive_console_session(session_id: u32) -> bool {
    session_id != 0 && session_id != NO_ACTIVE_CONSOLE_SESSION
}

/// Runs the Session 0 Supervisor loop until `stop_rx` transitions to `true`.
pub fn run_session_supervisor(
    cfg: &HostConfig,
    stop_rx: &watch::Receiver<bool>,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_impl::run_supervisor_loop(cfg, stop_rx)
    }
    #[cfg(not(windows))]
    {
        let _ = (cfg, stop_rx);
        Err("Session 0 supervisor is only supported on Windows".to_string())
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use crate::log_ring::HostLogRing;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::time::Duration;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID, STILL_ACTIVE, WAIT_OBJECT_0};
    use windows::Win32::Security::{
        AdjustTokenPrivileges, DuplicateTokenEx, LookupPrivilegeValueW, SecurityImpersonation,
        SetTokenInformation, TokenPrimary, TokenSessionId, LUID_AND_ATTRIBUTES,
        SE_ASSIGNPRIMARYTOKEN_NAME, SE_INCREASE_QUOTA_NAME, SE_PRIVILEGE_ENABLED, SE_TCB_NAME,
        TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_PRIVILEGES, TOKEN_ADJUST_SESSIONID,
        TOKEN_ALL_ACCESS, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_PRIVILEGES, TOKEN_QUERY,
    };
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
    use windows::Win32::System::Threading::{
        CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, OpenProcessToken,
        TerminateProcess, WaitForSingleObject, CREATE_NO_WINDOW, PROCESS_INFORMATION,
        STARTUPINFOW,
    };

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

    struct WorkerChild {
        process: OwnedHandle,
        pid: u32,
        session_id: u32,
    }

    impl WorkerChild {
        fn try_exit_code(&self) -> Option<u32> {
            let mut code = 0u32;
            unsafe {
                if GetExitCodeProcess(self.process.raw(), &mut code).is_ok()
                    && code != STILL_ACTIVE.0 as u32
                {
                    return Some(code);
                }
            }
            None
        }

        fn graceful_stop_then_terminate(&self, pipe_name: &str, timeout_ms: u32) {
            // Best-effort graceful stop over Named Pipe so the worker can stop listeners,
            // restore physical displays, and gracefully shut down prismdesk-net --tun
            // (flushing Wintun/NRPT/tailscaled.state) before process termination.
            let _ = crate::ipc::send_ipc_request_sync(
                pipe_name,
                crate::ipc::IpcRequest::StopStreamingHost,
            );
            let _ = crate::ipc::send_ipc_request_sync(
                pipe_name,
                crate::ipc::IpcRequest::RestorePhysicalDisplays,
            );
            let tun_stopped_via_worker = crate::ipc::send_ipc_request_sync(
                pipe_name,
                crate::ipc::IpcRequest::ShutdownEmbeddedTun,
            )
            .is_ok();
            if !tun_stopped_via_worker {
                // Fallback directly over \\.\pipe\PrismDeskNetIPC in case the worker IPC pipe
                // was already down, so prismdesk-net --tun still flushes state cleanly before
                // Job Object / TerminateProcess kills it.
                crate::net_tun::shutdown_existing_net_ipc_daemon();
            }
            // Give the worker a brief graceful exit window to finish flushing display
            // restoration, privacy teardown, and Wintun state before resorting to TerminateProcess.
            let graceful_wait_ms = timeout_ms.min(1500);
            unsafe {
                if graceful_wait_ms > 0
                    && WaitForSingleObject(self.process.raw(), graceful_wait_ms) == WAIT_OBJECT_0
                {
                    return;
                }
                let _ = TerminateProcess(self.process.raw(), 0);
                let _ = WaitForSingleObject(self.process.raw(), timeout_ms);
            }
        }
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn enable_privilege(token: HANDLE, priv_name: PCWSTR) {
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
        let _ = AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None);
    }

    fn create_kill_on_close_job() -> Result<OwnedHandle, String> {
        unsafe {
            let job = CreateJobObjectW(None, None)
                .map_err(|e| format!("CreateJobObjectW failed: {e}"))?;
            let owned = OwnedHandle(job);

            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                owned.raw(),
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .map_err(|e| format!("SetInformationJobObject(KILL_ON_JOB_CLOSE) failed: {e}"))?;
            Ok(owned)
        }
    }

    fn spawn_worker_in_session(
        session_id: u32,
        job: HANDLE,
        exe_path: &Path,
        cfg: &HostConfig,
        logs: &HostLogRing,
    ) -> Result<WorkerChild, String> {
        unsafe {
            let mut proc_token_raw = HANDLE::default();
            let desired_access = TOKEN_DUPLICATE
                | TOKEN_QUERY
                | TOKEN_ASSIGN_PRIMARY
                | TOKEN_ADJUST_PRIVILEGES
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID;
            if OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut proc_token_raw).is_err()
            {
                OpenProcessToken(GetCurrentProcess(), desired_access, &mut proc_token_raw)
                    .map_err(|e| format!("OpenProcessToken failed: {e}"))?;
            }
            let proc_token = OwnedHandle(proc_token_raw);

            enable_privilege(proc_token.raw(), SE_TCB_NAME);
            enable_privilege(proc_token.raw(), SE_ASSIGNPRIMARYTOKEN_NAME);
            enable_privilege(proc_token.raw(), SE_INCREASE_QUOTA_NAME);

            let mut dup_token_raw = HANDLE::default();
            DuplicateTokenEx(
                proc_token.raw(),
                TOKEN_ALL_ACCESS,
                None,
                SecurityImpersonation,
                TokenPrimary,
                &mut dup_token_raw,
            )
            .map_err(|e| format!("DuplicateTokenEx(TokenPrimary) failed: {e}"))?;
            let dup_token = OwnedHandle(dup_token_raw);

            enable_privilege(dup_token.raw(), SE_TCB_NAME);
            enable_privilege(dup_token.raw(), SE_ASSIGNPRIMARYTOKEN_NAME);
            enable_privilege(dup_token.raw(), SE_INCREASE_QUOTA_NAME);

            SetTokenInformation(
                dup_token.raw(),
                TokenSessionId,
                &session_id as *const u32 as *const c_void,
                size_of::<u32>() as u32,
            )
            .map_err(|e| format!("SetTokenInformation(TokenSessionId={session_id}) failed: {e}"))?;

            let mut desktop_wide = to_wide_null(r"winsta0\default");
            let exe_wide = to_wide_null(&exe_path.to_string_lossy());
            let cmd_line = build_worker_command_line(exe_path, cfg);
            let mut cmd_wide = to_wide_null(&cmd_line);

            let mut si = STARTUPINFOW::default();
            si.cb = size_of::<STARTUPINFOW>() as u32;
            si.lpDesktop = PWSTR(desktop_wide.as_mut_ptr());

            let mut pi = PROCESS_INFORMATION::default();
            CreateProcessAsUserW(
                Some(dup_token.raw()),
                PCWSTR(exe_wide.as_ptr()),
                Some(PWSTR(cmd_wide.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_NO_WINDOW,
                None,
                None,
                &si,
                &mut pi,
            )
            .map_err(|e| {
                format!("CreateProcessAsUserW(session={session_id}) failed: {e}")
            })?;

            if !pi.hThread.is_invalid() {
                let _ = CloseHandle(pi.hThread);
            }
            let proc_handle = OwnedHandle(pi.hProcess);

            if let Err(e) = AssignProcessToJobObject(job, proc_handle.raw()) {
                logs.warn(
                    "supervisor",
                    format!("AssignProcessToJobObject(pid={}) warning: {e}", pi.dwProcessId),
                );
            }

            Ok(WorkerChild {
                process: proc_handle,
                pid: pi.dwProcessId,
                session_id,
            })
        }
    }

    fn sleep_interruptible(total_ms: u64, stop_rx: &watch::Receiver<bool>) -> bool {
        let mut remaining = total_ms;
        while remaining > 0 {
            if *stop_rx.borrow() {
                return true;
            }
            let step = remaining.min(100);
            std::thread::sleep(Duration::from_millis(step));
            remaining -= step;
        }
        *stop_rx.borrow()
    }

    pub fn run_supervisor_loop(
        cfg: &HostConfig,
        stop_rx: &watch::Receiver<bool>,
    ) -> Result<(), String> {
        let log_path = cfg.data_dir.join("logs").join("prismdesk.log");
        let logs = HostLogRing::new(64, Some(log_path));
        let exe_path = std::env::current_exe()
            .map_err(|e| format!("Failed to resolve current_exe: {e}"))?;
        let job = create_kill_on_close_job()?;

        logs.info(
            "supervisor",
            format!(
                "Session 0 supervisor started (exe={}, data_dir={})",
                exe_path.display(),
                cfg.data_dir.display()
            ),
        );

        let mut child: Option<WorkerChild> = None;
        let mut updater = crate::signed_update::Pending::new();

        while !*stop_rx.borrow() {
            updater.poll(&logs);
            let active_session = unsafe { WTSGetActiveConsoleSessionId() };

            // Check running worker health & session alignment
            if let Some(ref cur) = child {
                if let Some(exit_code) = cur.try_exit_code() {
                    logs.warn(
                        "supervisor",
                        format!(
                            "Session {} worker (pid={}) exited with code {}; respawning after 1s",
                            cur.session_id, cur.pid, exit_code
                        ),
                    );
                    child = None;
                    if sleep_interruptible(1000, stop_rx) {
                        break;
                    }
                    continue;
                }

                if is_valid_interactive_console_session(active_session)
                    && active_session != cur.session_id
                {
                    logs.info(
                        "supervisor",
                        format!(
                            "Active console session changed ({} -> {}); migrating worker",
                            cur.session_id, active_session
                        ),
                    );
                    cur.graceful_stop_then_terminate(&cfg.pipe_name, 3000);
                    child = None;
                }
            }

            if child.is_none() {
                if !is_valid_interactive_console_session(active_session) {
                    if sleep_interruptible(1000, stop_rx) {
                        break;
                    }
                    continue;
                }

                match spawn_worker_in_session(active_session, job.raw(), &exe_path, cfg, &logs) {
                    Ok(spawned) => {
                        logs.info(
                            "supervisor",
                            format!(
                                "Spawned interactive SYSTEM worker in session {} (pid={})",
                                spawned.session_id, spawned.pid
                            ),
                        );
                        child = Some(spawned);
                    }
                    Err(e) => {
                        logs.error(
                            "supervisor",
                            format!(
                                "Failed to spawn worker in session {active_session}: {e} (retrying in 1s)"
                            ),
                        );
                        if sleep_interruptible(1000, stop_rx) {
                            break;
                        }
                        continue;
                    }
                }
            }

            if sleep_interruptible(500, stop_rx) {
                break;
            }
        }

        if let Some(cur) = child.take() {
            logs.info(
                "supervisor",
                format!(
                    "Stopping worker in session {} (pid={}) on SCM shutdown",
                    cur.session_id, cur.pid
                ),
            );
            cur.graceful_stop_then_terminate(&cfg.pipe_name, 3000);
        }

        drop(job);
        logs.info("supervisor", "Session 0 supervisor stopped cleanly");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_worker_command_line_with_quoted_paths_and_forwarded_flags() {
        let cfg = HostConfig {
            pipe_name: r"\\.\pipe\PrismDeskHostIPC".to_string(),
            data_dir: PathBuf::from(r"C:\ProgramData\PrismDesk"),
            http_port: 47989,
            https_port: 47984,
            rtsp_port: 48010,
            auto_start_streaming: false,
            ..Default::default()
        };
        let exe = Path::new(r"C:\Program Files\PrismDesk\PrismDeskService.exe");
        let cmd = build_worker_command_line(exe, &cfg);
        assert!(cmd.starts_with(r#""C:\Program Files\PrismDesk\PrismDeskService.exe" --worker"#));
        assert!(cmd.contains(r"--pipe-name \\.\pipe\PrismDeskHostIPC"));
        assert!(cmd.contains(r"--data-dir C:\ProgramData\PrismDesk"));
        assert!(cmd.contains("--http-port 47989"));
        assert!(cmd.contains("--https-port 47984"));
        assert!(cmd.contains("--rtsp-port 48010"));
        assert!(cmd.contains("--no-autostart"));
    }

    #[test]
    fn default_service_data_dir_resolves_to_programdata_prismdesk() {
        let dir = default_service_data_dir();
        assert_eq!(dir.file_name().and_then(|s| s.to_str()), Some("PrismDesk"));
    }

    #[test]
    fn rejects_session_zero_and_no_active_console_session() {
        assert!(!is_valid_interactive_console_session(0));
        assert!(!is_valid_interactive_console_session(NO_ACTIVE_CONSOLE_SESSION));
        assert!(is_valid_interactive_console_session(1));
        assert!(is_valid_interactive_console_session(2));
    }
}
