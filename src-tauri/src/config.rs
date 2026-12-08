use crate::logger;
use crate::models::{AppConfig, LogComponent, LogLevel, PairedHost};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

static CONFIG_CACHE: OnceLock<Mutex<AppConfig>> = OnceLock::new();

pub fn prismdesk_data_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("PRISMDESK_DATA_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("PrismDesk")
}

pub fn config_file_path() -> PathBuf {
    prismdesk_data_dir().join("prismdesk.json")
}

pub fn certs_dir_path() -> PathBuf {
    prismdesk_data_dir().join("certs")
}

fn sanitize_config(cfg: &mut AppConfig) {
    if cfg.version == 0 {
        cfg.version = 1;
    }
    if cfg.host_listen_port == 0 {
        cfg.host_listen_port = 47989;
    }
    cfg.host_lock_on_disconnect_delay_secs = cfg.host_lock_on_disconnect_delay_secs.min(60);
    for ov in cfg.device_presets.values_mut() {
        if let Some(w) = ov.width.as_mut() {
            *w = (*w).clamp(320, 7680);
        }
        if let Some(h) = ov.height.as_mut() {
            *h = (*h).clamp(240, 4320);
        }
        if let Some(fps) = ov.fps.as_mut() {
            *fps = (*fps).clamp(15, 240);
        }
        if let Some(br) = ov.bitrate_kbps.as_mut() {
            *br = (*br).clamp(500, 150_000);
        }
        if let Some(s) = ov.sharpness.as_mut() {
            *s = (*s).min(100);
        }
    }
}

pub fn load_config_from_path(path: &Path) -> Result<AppConfig, String> {
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read config {}: {}", path.display(), e))?;
    let mut cfg: AppConfig = serde_json::from_str(&raw)
        .map_err(|e| format!("failed to parse config {}: {}", path.display(), e))?;
    sanitize_config(&mut cfg);
    Ok(cfg)
}

pub fn save_config_to_path(path: &Path, cfg: &AppConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create config dir {}: {}", parent.display(), e))?;
    }
    let payload = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("failed to serialize config: {}", e))?;
    let tmp_path = path.with_extension("json.tmp");
    fs::write(&tmp_path, payload.as_bytes())
        .map_err(|e| format!("failed to write temp config {}: {}", tmp_path.display(), e))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp_path, path)
        .map_err(|e| format!("failed to commit config {}: {}", path.display(), e))?;
    Ok(())
}

fn cache() -> &'static Mutex<AppConfig> {
    CONFIG_CACHE.get_or_init(|| {
        let path = config_file_path();
        let loaded = load_config_from_path(&path).unwrap_or_else(|err| {
            logger::log_entry(
                LogLevel::Warn,
                LogComponent::App,
                "prismdesk::config",
                format!("使用默认配置（加载失败：{}）", err),
            );
            AppConfig::default()
        });
        Mutex::new(loaded)
    })
}

pub fn get_config_snapshot() -> AppConfig {
    let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.clone()
}

pub fn mutate_config<F>(mutator: F) -> Result<AppConfig, String>
where
    F: FnOnce(&mut AppConfig),
{
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    mutator(&mut guard);
    sanitize_config(&mut guard);
    let path = config_file_path();
    save_config_to_path(&path, &guard)?;
    Ok(guard.clone())
}

pub fn list_paired_hosts_from_config() -> Vec<PairedHost> {
    get_config_snapshot().paired_hosts
}

pub fn is_host_paired_in_config(host_ip: &str) -> bool {
    let needle = host_ip.trim();
    if needle.is_empty() {
        return false;
    }
    get_config_snapshot()
        .paired_hosts
        .iter()
        .any(|h| h.host_ip.eq_ignore_ascii_case(needle) && !h.cert_fingerprint.trim().is_empty())
}

pub fn upsert_paired_host(host: PairedHost) -> Result<AppConfig, String> {
    let ip = host.host_ip.clone();
    mutate_config(|cfg| {
        cfg.paired_hosts
            .retain(|existing| !existing.host_ip.eq_ignore_ascii_case(&ip));
        cfg.paired_hosts.push(host);
        cfg.recent_hosts.retain(|r| !r.eq_ignore_ascii_case(&ip));
        cfg.recent_hosts.insert(0, ip);
        cfg.recent_hosts.truncate(8);
    })
}

pub fn remove_paired_host(host_ip: &str) -> Result<bool, String> {
    let target = host_ip.trim().to_string();
    let mut removed = false;
    mutate_config(|cfg| {
        let before = cfg.paired_hosts.len();
        cfg.paired_hosts
            .retain(|h| !h.host_ip.eq_ignore_ascii_case(&target));
        removed = cfg.paired_hosts.len() < before;
    })?;
    Ok(removed)
}

pub fn record_recent_host(host_ip: &str) -> Result<AppConfig, String> {
    let target = host_ip.trim().to_string();
    mutate_config(|cfg| {
        if target.is_empty() {
            return;
        }
        cfg.recent_hosts
            .retain(|r| !r.eq_ignore_ascii_case(&target));
        cfg.recent_hosts.insert(0, target);
        cfg.recent_hosts.truncate(8);
    })
}

/// Merges user-editable preference fields from `incoming` onto `current` while preserving
/// backend-owned pairing/certificate/history records (`paired_hosts`, `recent_hosts`,
/// `client_cert_path`, `client_key_path`) so UI writes never clobber concurrent auto-pair/pair updates.
pub fn merge_user_preferences_preserving_backend_fields(
    current: &AppConfig,
    incoming: AppConfig,
) -> AppConfig {
    let mut merged = incoming;
    merged.paired_hosts = current.paired_hosts.clone();
    merged.recent_hosts = current.recent_hosts.clone();
    merged.client_cert_path = current.client_cert_path.clone();
    merged.client_key_path = current.client_key_path.clone();
    merged
}

#[tauri::command]
pub fn get_app_config() -> Result<AppConfig, String> {
    Ok(get_config_snapshot())
}

#[tauri::command]
pub fn update_app_config(config: AppConfig) -> Result<AppConfig, String> {
    let updated = mutate_config(|cfg| {
        *cfg = merge_user_preferences_preserving_backend_fields(cfg, config);
    })?;
    let allow_remote = updated.allow_remote_control;
    let listen_port = updated.host_listen_port;
    let _ = std::thread::Builder::new()
        .name("prismdesk-net-host-relay-sync".to_string())
        .spawn(move || {
            crate::network::sync_embedded_host_relay_sync(allow_remote, listen_port);
        });
    logger::log_entry(
        LogLevel::Info,
        LogComponent::App,
        "prismdesk::config",
        format!(
            "已保存统一配置 prismdesk.json（允许远控本机={}，同账号免PIN={}，托盘常驻={}，开机自启隐藏={}，宿主端口={}）",
            updated.allow_remote_control,
            updated.auto_pair_same_tailnet,
            updated.minimize_to_tray_on_close,
            updated.autostart_minimized,
            updated.host_listen_port
        ),
    );
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AppRole, ColorRangeMode, DevicePresetOverride, QualityPresetId};

    #[test]
    fn roundtrip_unified_config_json() {
        let tmp = std::env::temp_dir().join(format!(
            "prismdesk-config-test-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let path = tmp.join("prismdesk.json");

        let mut cfg = AppConfig::default();
        assert!(cfg.allow_remote_control);
        assert!(cfg.auto_pair_same_tailnet);
        cfg.role = AppRole::Host;
        cfg.allow_remote_control = false;
        cfg.auto_pair_same_tailnet = false;
        cfg.minimize_to_tray_on_close = true;
        cfg.autostart_minimized = true;
        cfg.paired_hosts.push(PairedHost {
            host_ip: "100.64.0.20".into(),
            host_name: "Workstation-B".into(),
            cert_fingerprint: "SHA256:AA:BB:CC".into(),
            paired_at: "2026-12-07T00:00:00Z".into(),
            role: AppRole::Host,
            app_names: vec!["Desktop".into()],
        });
        cfg.device_presets.insert(
            "100.64.0.20".into(),
            DevicePresetOverride {
                preset: QualityPresetId::Office1440p60,
                width: Some(2560),
                height: Some(1440),
                fps: Some(60),
                bitrate_kbps: Some(40000),
                codec: None,
                hdr: Some(false),
                yuv444: Some(false),
                vsync: Some(false),
                frame_pacing: Some(false),
                window_mode: None,
                absolute_mouse: Some(true),
                capture_sys_keys: Some(false),
                color_range: Some(ColorRangeMode::Full),
                sharpness: Some(25),
                low_latency_mode: Some(true),
                match_local_display: Some(false),
                show_perf_hud: Some(false),
            },
        );

        save_config_to_path(&path, &cfg).expect("save config");
        let loaded = load_config_from_path(&path).expect("load config");
        assert_eq!(loaded.role, AppRole::Host);
        assert!(!loaded.allow_remote_control);
        assert!(!loaded.auto_pair_same_tailnet);
        assert!(loaded.autostart_minimized);
        assert_eq!(loaded.paired_hosts.len(), 1);
        assert_eq!(loaded.paired_hosts[0].host_name, "Workstation-B");
        assert_eq!(
            loaded
                .device_presets
                .get("100.64.0.20")
                .and_then(|p| p.bitrate_kbps),
            Some(40000)
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn legacy_config_without_allow_remote_control_defaults_to_true() {
        let tmp = std::env::temp_dir().join(format!(
            "prismdesk-legacy-config-test-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        fs::create_dir_all(&tmp).expect("mkdir");
        let path = tmp.join("prismdesk.json");
        let legacy_json = r#"{
            "version": 1,
            "role": "client",
            "minimize_to_tray_on_close": true,
            "autostart_minimized": false,
            "host_ensure_only_display": true,
            "host_headless_mode": true,
            "host_privacy_blackout": false,
            "host_listen_port": 47989,
            "client_cert_path": null,
            "client_key_path": null,
            "paired_hosts": [],
            "device_presets": {},
            "recent_hosts": []
        }"#;
        fs::write(&path, legacy_json).expect("write legacy json");

        let loaded = load_config_from_path(&path).expect("load legacy config");
        assert!(loaded.allow_remote_control);
        assert!(loaded.auto_pair_same_tailnet);
        assert_eq!(loaded.role, AppRole::Client);
        assert!(!loaded.host_strict_privacy_mode);
        assert!(!loaded.host_mute_audio);
        assert!(loaded.host_mute_prefer_virtual_sink);
        assert!(!loaded.host_lock_on_disconnect);
        assert_eq!(loaded.host_lock_on_disconnect_delay_secs, 0);
        assert!(!loaded.host_block_local_input);
        assert!(loaded.auto_check_updates);
        assert!(!loaded.include_prerelease);
        assert!(loaded.ignored_update_version.is_none());
        assert!(loaded.update_channel_url.is_none());
        assert!(loaded.update_github_token.is_none());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn privacy_suite_config_fields_roundtrip_and_clamp_lock_delay() {
        let tmp = std::env::temp_dir().join(format!(
            "prismdesk-privacy-config-test-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let path = tmp.join("prismdesk.json");

        let mut cfg = AppConfig::default();
        cfg.host_privacy_blackout = true;
        cfg.host_strict_privacy_mode = true;
        cfg.host_mute_audio = true;
        cfg.host_mute_prefer_virtual_sink = false;
        cfg.host_lock_on_disconnect = true;
        cfg.host_lock_on_disconnect_delay_secs = 120;
        cfg.host_block_local_input = true;

        save_config_to_path(&path, &cfg).expect("save privacy config");
        let loaded = load_config_from_path(&path).expect("load privacy config");
        assert!(loaded.host_privacy_blackout);
        assert!(loaded.host_strict_privacy_mode);
        assert!(loaded.host_mute_audio);
        assert!(!loaded.host_mute_prefer_virtual_sink);
        assert!(loaded.host_lock_on_disconnect);
        assert_eq!(loaded.host_lock_on_disconnect_delay_secs, 60);
        assert!(loaded.host_block_local_input);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn update_app_config_preserves_backend_managed_pairing_and_cert_fields() {
        let mut current = AppConfig::default();
        current.paired_hosts.push(PairedHost {
            host_ip: "100.64.0.99".into(),
            host_name: "Workstation-Host".into(),
            cert_fingerprint: "SHA256:112233".into(),
            paired_at: "2026-12-08T00:00:00Z".into(),
            role: AppRole::Host,
            app_names: vec!["Desktop".into()],
        });
        current.recent_hosts = vec!["100.64.0.99".into()];
        current.client_cert_path = Some(r"C:\certs\client.pem".into());
        current.client_key_path = Some(r"C:\certs\client.key".into());

        // Simulate stale frontend AppConfig that has empty paired_hosts/recent_hosts/cert paths
        let mut incoming = AppConfig::default();
        incoming.allow_remote_control = false;
        incoming.host_privacy_blackout = true;
        incoming.minimize_to_tray_on_close = false;
        incoming.paired_hosts.clear();
        incoming.recent_hosts.clear();
        incoming.client_cert_path = None;
        incoming.client_key_path = None;

        let merged = merge_user_preferences_preserving_backend_fields(&current, incoming);
        assert!(!merged.allow_remote_control);
        assert!(merged.host_privacy_blackout);
        assert!(!merged.minimize_to_tray_on_close);
        assert_eq!(merged.paired_hosts.len(), 1);
        assert_eq!(merged.paired_hosts[0].host_ip, "100.64.0.99");
        assert_eq!(merged.recent_hosts, vec!["100.64.0.99"]);
        assert_eq!(
            merged.client_cert_path.as_deref(),
            Some(r"C:\certs\client.pem")
        );
        assert_eq!(
            merged.client_key_path.as_deref(),
            Some(r"C:\certs\client.key")
        );
    }

    #[test]
    fn legacy_device_preset_override_deserializes_and_clamps_extended_fields() {
        let tmp = std::env::temp_dir().join(format!(
            "prismdesk-preset-compat-test-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        fs::create_dir_all(&tmp).expect("mkdir");
        let path = tmp.join("prismdesk.json");
        let json = r#"{
            "version": 1,
            "role": "client",
            "minimize_to_tray_on_close": true,
            "autostart_minimized": false,
            "host_ensure_only_display": true,
            "host_headless_mode": true,
            "host_privacy_blackout": false,
            "host_listen_port": 47989,
            "client_cert_path": null,
            "client_key_path": null,
            "paired_hosts": [],
            "device_presets": {
                "100.64.0.20": {
                    "preset": "office_1440p60",
                    "bitrate_kbps": 40000,
                    "codec": "hevc",
                    "hdr": false,
                    "yuv444": false,
                    "vsync": false,
                    "frame_pacing": false,
                    "window_mode": "borderless",
                    "absolute_mouse": true,
                    "capture_sys_keys": false
                },
                "100.64.0.30": {
                    "preset": "native_ultra",
                    "width": 99999,
                    "height": 100,
                    "fps": 999,
                    "bitrate_kbps": 500000,
                    "color_range": "full",
                    "sharpness": 200,
                    "low_latency_mode": true,
                    "match_local_display": true,
                    "show_perf_hud": true
                }
            },
            "recent_hosts": []
        }"#;
        fs::write(&path, json).expect("write json");

        let loaded = load_config_from_path(&path).expect("load compat config");
        let legacy_ov = loaded.device_presets.get("100.64.0.20").expect("legacy override");
        assert_eq!(legacy_ov.preset, QualityPresetId::Office1440p60);
        assert_eq!(legacy_ov.width, None);
        assert_eq!(legacy_ov.color_range, None);
        assert_eq!(legacy_ov.sharpness, None);

        let new_ov = loaded.device_presets.get("100.64.0.30").expect("new override");
        assert_eq!(new_ov.preset, QualityPresetId::NativeUltra);
        assert_eq!(new_ov.width, Some(7680));
        assert_eq!(new_ov.height, Some(240));
        assert_eq!(new_ov.fps, Some(240));
        assert_eq!(new_ov.bitrate_kbps, Some(150_000));
        assert_eq!(new_ov.color_range, Some(ColorRangeMode::Full));
        assert_eq!(new_ov.sharpness, Some(100));
        assert_eq!(new_ov.low_latency_mode, Some(true));
        assert_eq!(new_ov.match_local_display, Some(true));
        assert_eq!(new_ov.show_perf_hud, Some(true));

        let _ = fs::remove_dir_all(&tmp);
    }
}
