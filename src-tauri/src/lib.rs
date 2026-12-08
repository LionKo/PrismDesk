pub mod config;
pub mod diagnostics;
pub mod host_ipc;
pub mod logger;
pub mod models;
pub mod native_client;
pub mod tailscale;
pub mod tray;
pub mod updater;

use crate::models::{LogComponent, LogLevel};
use tauri::Manager;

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

            if start_minimized {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                }
            } else if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                tray::handle_main_window_event(window, event);
            }
        })
        .invoke_handler(tauri::generate_handler![
            // Tailscale & Read-Only Preflight Diagnostics
            tailscale::get_tailscale_status,
            tailscale::ping_tailscale_peer,
            tailscale::open_tailscale_login,
            diagnostics::run_preflight_diagnostics,
            // Native Embedded Streaming Client (core-client)
            native_client::connect_native_session,
            native_client::disconnect_native_session,
            native_client::get_active_sessions,
            native_client::remote_power_action,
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
