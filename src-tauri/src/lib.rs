pub mod config;
pub mod diagnostics;
pub mod host_ipc;
pub mod logger;
pub mod models;
pub mod native_client;
pub mod network;
pub mod tailscale;
pub mod tray;
pub mod updater;

use crate::models::{LogComponent, LogLevel};
use tauri::Manager;

#[cfg(windows)]
fn apply_win11_window_chrome(window: &tauri::WebviewWindow, dark: bool) {
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut std::ffi::c_void,
            dw_attribute: u32,
            pv_attribute: *const std::ffi::c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWCP_ROUND: u32 = 2;

    if let Ok(hwnd) = window.hwnd() {
        let raw = hwnd.0 as *mut std::ffi::c_void;
        let dark_val: i32 = if dark { 1 } else { 0 };
        let corner_val: u32 = DWMWCP_ROUND;
        // COLORREF = 0x00BBGGRR: subtle hairline window border matching Light/Dark canvas
        let border_color: u32 = if dark { 0x0033_2823 } else { 0x00E4_DCE0 };
        unsafe {
            let _ = DwmSetWindowAttribute(
                raw,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark_val as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                raw,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&corner_val as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                raw,
                DWMWA_BORDER_COLOR,
                (&border_color as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

#[cfg(not(windows))]
fn apply_win11_window_chrome(_window: &tauri::WebviewWindow, _dark: bool) {}

static APP_DARK_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn current_app_dark_mode() -> bool {
    APP_DARK_MODE.load(std::sync::atomic::Ordering::Acquire)
}

#[tauri::command]
fn sync_window_theme(window: tauri::WebviewWindow, dark: bool) {
    APP_DARK_MODE.store(dark, std::sync::atomic::Ordering::Release);
    apply_win11_window_chrome(&window, dark);
    prismdesk_client::session::set_active_session_dark_mode(dark);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let start_minimized = std::env::args().any(|arg| arg == "--minimized");

    if !tray::acquire_single_instance_or_wake(start_minimized) {
        return;
    }

    tauri::Builder::default()
        .setup(move |app| {
            let handle = app.handle();
            tray::setup_tray(handle)?;
            tray::spawn_single_instance_wakeup_listener(handle.clone());

            let cfg = config::get_config_snapshot();
            native_client::spawn_idle_keepalive();
            logger::log_entry(
                LogLevel::Info,
                LogComponent::App,
                "prismdesk::app",
                format!(
                    "PrismDesk v{} 启动完成（允许远控本机={}，托盘常驻={}，静默启动={}，自动检查更新={}）",
                    updater::current_app_version(),
                    cfg.allow_remote_control,
                    cfg.minimize_to_tray_on_close,
                    start_minimized,
                    cfg.auto_check_updates
                ),
            );

            // Embedded network daemon auto-start: if user has saved embedded tsnet/headscale
            // credentials or explicitly selected embedded mode, start prismdesk-net in background
            // and sync host relay state without blocking UI startup.
            // IMPORTANT: When Wintun OS-level TUN mode is configured (`embedded_tun_mode` or
            // `%ProgramData%\PrismDesk\net-tun.json`), `PrismDeskService` owns `prismdesk-net --tun`
            // with `%ProgramData%\PrismDesk\tsnet-state` — NEVER race it by spawning a user-space
            // daemon on `%LOCALAPPDATA%`.
            {
                let net_cfg = cfg.clone();
                let _ = std::thread::Builder::new()
                    .name("prismdesk-net-autostart".to_string())
                    .spawn(move || {
                        use crate::models::NetworkProviderMode;
                        let control_url = if net_cfg.network_provider == NetworkProviderMode::Headscale {
                            net_cfg.headscale_control_url.as_deref()
                        } else {
                            None
                        };
                        let service_tun_configured = crate::network::is_service_tun_configured_sync();
                        if !crate::network::should_spawn_userspace_net_daemon(
                            &net_cfg,
                            service_tun_configured,
                        ) {
                            // Give PrismDeskService a brief window to bring up prismdesk-net --tun IPC
                            // right after an in-place upgrade or Windows boot; if still absent,
                            // proactively ask PrismDeskService to (re)start prismdesk-net --tun.
                            if !crate::network::wait_for_service_tun_ipc_sync(
                                std::time::Duration::from_secs(2),
                            ) {
                                let _ = crate::network::ensure_service_tun_running_via_host_sync(
                                    control_url,
                                    true,
                                );
                            }
                            return;
                        }
                        let should_boot = matches!(
                            net_cfg.network_provider,
                            NetworkProviderMode::EmbeddedTsnet | NetworkProviderMode::Headscale
                        ) || (net_cfg.network_provider == NetworkProviderMode::Auto
                            && crate::network::has_persisted_embedded_state(None));
                        if should_boot && crate::network::find_net_daemon_exe().is_some() {
                            if let Ok(()) = crate::network::ensure_net_daemon_running_sync(
                                control_url,
                                true,
                                net_cfg.allow_remote_control,
                            ) {
                                crate::network::sync_embedded_host_relay_sync(
                                    net_cfg.allow_remote_control,
                                    net_cfg.host_listen_port,
                                );
                            }
                        }
                    });
            }

            // Unified lifecycle: when remote control of this PC is enabled, ensure
            // PrismDeskService starts cleanly in a non-blocking background thread
            // without ever touching or conflicting with legacy Apollo/Sunshine services.
            if cfg.allow_remote_control {
                let _ = std::thread::Builder::new()
                    .name("prismdesk-host-autostart".to_string())
                    .spawn(|| {
                        match crate::host_ipc::get_unified_host_status_sync() {
                            Ok(status) => {
                                if status.service_running {
                                    logger::log_entry(
                                        LogLevel::Info,
                                        LogComponent::Host,
                                        "prismdesk::app",
                                        format!(
                                            "一体化生命周期检查：PrismDeskService 已在运行（端口 {}）",
                                            status.listen_port
                                        ),
                                    );
                                    return;
                                }
                                let uses_legacy_default_port =
                                    matches!(status.listen_port, 47984 | 47989 | 48010);
                                if let Some(conflict) = status.legacy_conflict.as_deref() {
                                    if uses_legacy_default_port {
                                        logger::log_entry(
                                            LogLevel::Warn,
                                            LogComponent::Host,
                                            "prismdesk::app",
                                            format!(
                                                "跳过自动启动 PrismDeskService（不干预现有服务）：{}",
                                                conflict
                                            ),
                                        );
                                        return;
                                    }
                                }
                                match crate::host_ipc::start_host_service_sync() {
                                    Ok(started) if started.service_running => {
                                        logger::log_entry(
                                            LogLevel::Info,
                                            LogComponent::Host,
                                            "prismdesk::app",
                                            format!(
                                                "一体化生命周期已自动拉起 PrismDeskService（端口 {}）",
                                                started.listen_port
                                            ),
                                        );
                                    }
                                    Ok(started) => {
                                        logger::log_entry(
                                            LogLevel::Warn,
                                            LogComponent::Host,
                                            "prismdesk::app",
                                            format!(
                                                "自动拉起 PrismDeskService 后服务尚未就绪：{}",
                                                started
                                                    .last_error
                                                    .unwrap_or_else(|| "请在本机被控详情中查看状态".to_string())
                                            ),
                                        );
                                    }
                                    Err(err) => {
                                        logger::log_entry(
                                            LogLevel::Warn,
                                            LogComponent::Host,
                                            "prismdesk::app",
                                            format!("自动拉起 PrismDeskService 失败：{}", err),
                                        );
                                    }
                                }
                            }
                            Err(err) => {
                                logger::log_entry(
                                    LogLevel::Warn,
                                    LogComponent::Host,
                                    "prismdesk::app",
                                    format!("启动期查询宿主状态失败：{}", err),
                                );
                            }
                        }
                    });
            }

            if let Some(window) = app.get_webview_window("main") {
                apply_win11_window_chrome(&window, false);
                if start_minimized {
                    let _ = window.hide();
                } else {
                    let _ = window.unminimize();
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                tray::handle_main_window_event(window, event);
            }
        })
        .invoke_handler(tauri::generate_handler![
            // Tailscale, Embedded NetworkProvider & Read-Only Preflight Diagnostics
            tailscale::get_tailscale_status,
            tailscale::ping_tailscale_peer,
            tailscale::open_tailscale_login,
            network::set_network_provider,
            network::start_network_login,
            network::logout_network_account,
            network::set_embedded_tun_mode,
            network::add_manual_lan_peer,
            network::remove_manual_lan_peer,
            diagnostics::run_preflight_diagnostics,
            // Native Embedded Streaming Client (core-client)
            native_client::connect_native_session,
            native_client::disconnect_native_session,
            native_client::get_active_sessions,
            native_client::resume::cancel_update_reconnect,
            native_client::get_session_telemetry,
            native_client::get_local_display_profile,
            native_client::remote_power_action,
            native_client::get_peer_wallpaper,
            native_client::start_native_pairing,
            native_client::get_pairing_status,
            native_client::cancel_native_pairing,
            native_client::list_paired_hosts,
            native_client::revoke_paired_host,
            native_client::get_quality_presets,
            native_client::get_shortcut_cheatsheet,
            // Unified Headless Host Service over Named Pipe (core-host)
            host_ipc::get_unified_host_status,
            host_ipc::start_host_service,
            host_ipc::stop_host_service,
            host_ipc::approve_incoming_pair,
            host_ipc::reject_incoming_pair,
            host_ipc::get_pending_pair_requests,
            host_ipc::set_host_privacy_mode,
            host_ipc::update_host_privacy_policy,
            host_ipc::set_host_auto_pair_same_tailnet,
            // Unified Config, Unified Log Center, System Tray & Auto-Updater
            config::get_app_config,
            config::update_app_config,
            logger::get_unified_logs,
            logger::export_unified_logs,
            tray::hide_to_tray,
            sync_window_theme,
            updater::get_app_version_info,
            updater::check_for_updates,
            updater::download_update,
            updater::cancel_update_download,
            updater::install_downloaded_update,
            updater::open_release_page,
        ])
        .run(tauri::generate_context!())
        .expect("error while running PrismDesk application");
}
