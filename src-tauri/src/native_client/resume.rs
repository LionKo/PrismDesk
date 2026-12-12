//! Recover only an explicitly announced, signed remote service upgrade.
use super::*;
use std::time::Instant;
use tauri::Emitter;

static GENERATION: AtomicU64 = AtomicU64::new(0);

pub(super) fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

#[tauri::command]
pub fn cancel_update_reconnect() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

fn ready(ip: &str, pin: &str, version: &str) -> bool {
    let Ok(ep) = crate::network::resolve_transport_endpoint_sync(ip) else {
        return false;
    };
    let _guard = EmbeddedTunnelGuard::new(ip.to_string(), ep.via_embedded_tunnel);
    let Ok(identity) = ensure_client_identity() else {
        return false;
    };
    let Ok(mut server) = GameStreamClient::new(
        &ep.transport_host,
        ep.http_port,
        ep.https_port,
        identity,
        Some(pin),
    ) else {
        return false;
    };
    server.connect_timeout = Duration::from_secs(1);
    server.io_timeout = Duration::from_secs(2);
    server.get_server_info_https().is_ok_and(|info| {
        info.pair_status && !info.is_busy() && info.prismdesk_version.as_deref() == Some(version)
    })
}

pub(super) fn watch(
    window: tauri::WebviewWindow,
    options: StreamLaunchOptions,
    active: &ActiveSession,
    epoch: u64,
) {
    let id = active.session_id.clone();
    let ip = active.host_ip.clone();
    let Some(pin) = load_pinned_host_cert(&ip) else {
        return;
    };
    let _ = thread::Builder::new()
        .name("prismdesk-update-resume".into())
        .spawn(move || {
            while session::list_active_sessions()
                .iter()
                .any(|s| s.session_id == id)
            {
                if generation() != epoch {
                    return;
                }
                thread::sleep(Duration::from_millis(750));
            }
            let Some(target) = session::take_remote_restart(&id) else {
                return;
            };
            if generation() != epoch || semver::Version::parse(&target).is_err() {
                return;
            }
            let deadline = Instant::now() + Duration::from_secs(120);
            let _ = window.emit(
                "prismdesk://update-resume",
                format!(
                    "{} 正在更新到 v{target}，服务恢复后将自动重连",
                    options.host_name
                ),
            );
            let mut message = "等待远端升级超时，可手动重新连接".to_string();
            while Instant::now() < deadline {
                thread::sleep(Duration::from_secs(3));
                if generation() != epoch
                    || !session::list_active_sessions().is_empty()
                    || !config::is_host_paired_in_config(&ip)
                    || load_pinned_host_cert(&ip).as_ref() != Some(&pin)
                {
                    message.clear();
                    break;
                }
                let Ok(_attempt) = CONNECT_IN_PROGRESS.try_lock() else {
                    message.clear();
                    break;
                };
                if !ready(&ip, &pin, &target) {
                    continue;
                }
                if generation() != epoch || Instant::now() >= deadline {
                    message.clear();
                    break;
                }
                let _ = window.emit("prismdesk://update-resume", "");
                let hwnd = webview_window_hwnd_raw(&window);
                let result = tauri::async_runtime::block_on(connect_native_session_inner(
                    options.clone(),
                    hwnd,
                    Some(&pin),
                ));
                match result {
                    Ok(next) => {
                        watch(window.clone(), options, &next, epoch);
                        message = "已恢复更新前的远程连接".into();
                    }
                    Err(e) => message = format!("更新后重连未成功，请手动连接。{e}"),
                }
                break;
            }
            let _ = window.emit("prismdesk://update-resume", "");
            if !message.is_empty() && generation() == epoch {
                let _ = window.emit("prismdesk://update-resume-result", message);
            }
        });
}
