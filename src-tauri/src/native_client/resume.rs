//! Resume after a verified update notice or a launch-bound video stall.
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

fn ready(ip: &str, pin: &str, version: Option<&str>) -> bool {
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
        info.pair_status && !info.is_busy() && version.is_none_or(|v| info.prismdesk_version.as_deref() == Some(v))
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
            if generation() != epoch {
                return;
            }
            let (version, timeout, prompt, mut message) = match &target {
                session::RemoteRestart::Update(v) if semver::Version::parse(v).is_ok() => (
                    Some(v.as_str()), 120,
                    format!("{} 正在更新到 v{v}，服务恢复后将自动重连", options.host_name),
                    "等待远端升级超时，可手动重新连接".to_string(),
                ),
                session::RemoteRestart::VideoStall => (
                    None, 30,
                    format!("{} 画面停滞，正在恢复串流，将自动重连一次", options.host_name),
                    "等待串流恢复超时，请手动连接".to_string(),
                ),
                _ => return,
            };
            let deadline = Instant::now() + Duration::from_secs(timeout);
            let _ = window.emit("prismdesk://update-resume", prompt);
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
                if !ready(&ip, &pin, version) {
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
                    version.is_none(),
                ));
                match result {
                    Ok(next) => {
                        watch(window.clone(), options, &next, epoch);
                        message = if version.is_some() {
                            "已恢复更新前的远程连接"
                        } else {
                            "已重新连接，请确认远程画面"
                        }.into();
                    }
                    Err(e) => message = format!("自动重连未成功，请手动连接。{e}"),
                }
                break;
            }
            let _ = window.emit("prismdesk://update-resume", "");
            if !message.is_empty() && generation() == epoch {
                let _ = window.emit("prismdesk://update-resume-result", message);
            }
        });
}
