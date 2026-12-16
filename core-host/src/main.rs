use prismdesk_host::ipc::{serve_named_pipe, DEFAULT_PIPE_NAME};
use prismdesk_host::session_broker::default_service_data_dir;
use prismdesk_host::{HostConfig, HostEngine};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchMode {
    Foreground,
    Service,
    Worker,
}

fn parse_cli_config() -> (HostConfig, LaunchMode) {
    let mut cfg = HostConfig::default();
    let mut mode = LaunchMode::Foreground;
    let mut data_dir_explicit = false;
    let mut args = std::env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--service" => {
                mode = LaunchMode::Service;
                cfg.run_mode = "windows_service".to_string();
            }
            "--worker" => {
                mode = LaunchMode::Worker;
                cfg.run_mode = "windows_service_worker".to_string();
            }
            "--foreground" => {
                mode = LaunchMode::Foreground;
                cfg.run_mode = "user_foreground".to_string();
            }
            "--no-autostart" => {
                cfg.auto_start_streaming = false;
            }
            "--pipe-name" => {
                if let Some(v) = args.next() {
                    cfg.pipe_name = v;
                }
            }
            "--data-dir" => {
                if let Some(v) = args.next() {
                    cfg.data_dir = PathBuf::from(v);
                    data_dir_explicit = true;
                }
            }
            "--http-port" => {
                if let Some(v) = args.next().and_then(|s| s.parse().ok()) {
                    cfg.http_port = v;
                }
            }
            "--https-port" => {
                if let Some(v) = args.next().and_then(|s| s.parse().ok()) {
                    cfg.https_port = v;
                }
            }
            "--rtsp-port" => {
                if let Some(v) = args.next().and_then(|s| s.parse().ok()) {
                    cfg.rtsp_port = v;
                }
            }
            "--help" | "-h" => {
                println!(
                    "PrismDeskService — Unified Headless Remote Host\n\
                     Usage: prismdesk-service.exe [--service | --worker | --foreground] [--no-autostart]\n\
                     \t[--pipe-name {DEFAULT_PIPE_NAME}] [--data-dir <path>]\n\
                     \t[--http-port 47989] [--https-port 47984] [--rtsp-port 48010]"
                );
                std::process::exit(0);
            }
            _ => {}
        }
    }

    if !data_dir_explicit && matches!(mode, LaunchMode::Service | LaunchMode::Worker) {
        cfg.data_dir = default_service_data_dir();
    }

    (cfg, mode)
}

fn run_engine_blocking(cfg: HostConfig, external_stop: Option<watch::Receiver<bool>>) -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("Failed to build Tokio runtime: {e}"))?;

    rt.block_on(async move {
        let pipe_name = cfg.pipe_name.clone();
        let engine = Arc::new(HostEngine::new(cfg)?);

        // If Wintun OS-level TUN mode is enabled in %ProgramData%\PrismDesk\net-tun.json,
        // boot prismdesk-net.exe --tun in the background immediately (even before desktop login).
        {
            let sup = engine.tun_supervisor.clone();
            std::thread::Builder::new()
                .name("prismdesk-tun-autostart".to_string())
                .spawn(move || sup.boot_if_enabled())
                .ok();
        }

        engine.boot_streaming_listeners().await;

        let (stop_tx, stop_rx) = watch::channel(false);
        if let Some(mut ext) = external_stop {
            let tx_clone = stop_tx.clone();
            tokio::spawn(async move {
                while ext.changed().await.is_ok() {
                    if *ext.borrow() {
                        let _ = tx_clone.send(true);
                        break;
                    }
                }
            });
        } else {
            let tx_clone = stop_tx.clone();
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                let _ = tx_clone.send(true);
            });
        }

        #[cfg(windows)]
        {
            serve_named_pipe(pipe_name, engine.clone(), stop_rx)
                .await
                .map_err(|e| format!("Named Pipe IPC server exited with error: {e}"))?;
        }
        #[cfg(not(windows))]
        {
            let _ = (pipe_name, stop_rx);
        }

        engine.stop_streaming_listeners();
        engine.tun_supervisor.shutdown();
        Ok(())
    })
}

fn main() {
    let (cfg, mode) = parse_cli_config();

    #[cfg(windows)]
    if mode == LaunchMode::Service {
        if let Err(e) = win_service::run_as_windows_service(cfg) {
            eprintln!("PrismDeskService SCM error: {e}");
            std::process::exit(1);
        }
        return;
    }

    if let Err(e) = run_engine_blocking(cfg, None) {
        eprintln!("PrismDeskService error: {e}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod win_service {
    use super::*;
    use std::sync::OnceLock;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::System::Services::{
        RegisterServiceCtrlHandlerExW, SetServiceStatus, StartServiceCtrlDispatcherW,
        SERVICE_ACCEPT_PRESHUTDOWN, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
        SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_PRESHUTDOWN, SERVICE_CONTROL_SHUTDOWN,
        SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS,
        SERVICE_STATUS_HANDLE, SERVICE_STOPPED, SERVICE_STOP_PENDING, SERVICE_TABLE_ENTRYW,
        SERVICE_WIN32_OWN_PROCESS,
    };

    const SERVICE_NAME: &str = "PrismDeskService";

    static SERVICE_CFG: OnceLock<HostConfig> = OnceLock::new();
    static SERVICE_STOP_TX: OnceLock<watch::Sender<bool>> = OnceLock::new();
    static SERVICE_STATUS_HANDLE_CELL: OnceLock<usize> = OnceLock::new();

    fn set_state(
        handle: SERVICE_STATUS_HANDLE,
        state: windows::Win32::System::Services::SERVICE_STATUS_CURRENT_STATE,
        controls: u32,
        wait_hint_ms: u32,
    ) {
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: controls,
            dwWin32ExitCode: 0,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: 0,
            dwWaitHint: wait_hint_ms,
        };
        unsafe {
            let _ = SetServiceStatus(handle, &status);
        }
    }

    unsafe extern "system" fn service_ctrl_handler(
        control: u32,
        _event_type: u32,
        _event_data: *mut std::ffi::c_void,
        _context: *mut std::ffi::c_void,
    ) -> u32 {
        match control {
            SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN | SERVICE_CONTROL_PRESHUTDOWN => {
                if let Some(&raw_h) = SERVICE_STATUS_HANDLE_CELL.get() {
                    set_state(
                        SERVICE_STATUS_HANDLE(raw_h as *mut _),
                        SERVICE_STOP_PENDING,
                        0,
                        8000,
                    );
                }
                if let Some(tx) = SERVICE_STOP_TX.get() {
                    let _ = tx.send(true);
                }
                0
            }
            SERVICE_CONTROL_INTERROGATE => 0,
            _ => 0,
        }
    }

    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
        let name_wide: Vec<u16> = SERVICE_NAME.encode_utf16().chain(std::iter::once(0)).collect();
        let Ok(handle) = RegisterServiceCtrlHandlerExW(
            PCWSTR(name_wide.as_ptr()),
            Some(service_ctrl_handler),
            None,
        ) else {
            return;
        };
        let _ = SERVICE_STATUS_HANDLE_CELL.set(handle.0 as usize);
        set_state(handle, SERVICE_START_PENDING, 0, 3000);

        let (stop_tx, stop_rx) = watch::channel(false);
        let _ = SERVICE_STOP_TX.set(stop_tx);

        set_state(
            handle,
            SERVICE_RUNNING,
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_PRESHUTDOWN,
            3000,
        );

        let cfg = SERVICE_CFG.get().cloned().unwrap_or_default();
        let _ = prismdesk_host::session_broker::run_session_supervisor(&cfg, &stop_rx);

        set_state(handle, SERVICE_STOPPED, 0, 0);
    }

    pub fn run_as_windows_service(cfg: HostConfig) -> Result<(), String> {
        let _ = SERVICE_CFG.set(cfg);
        let mut name_wide: Vec<u16> = SERVICE_NAME.encode_utf16().chain(std::iter::once(0)).collect();
        let table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: PWSTR(name_wide.as_mut_ptr()),
                lpServiceProc: Some(service_main),
            },
            SERVICE_TABLE_ENTRYW::default(),
        ];
        unsafe {
            StartServiceCtrlDispatcherW(table.as_ptr())
                .map_err(|e| format!("StartServiceCtrlDispatcherW failed: {e}"))
        }
    }
}
