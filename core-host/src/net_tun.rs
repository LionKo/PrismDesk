//! Managed Wintun OS-level Tailscale (`prismdesk-net.exe --tun`) supervisor hosted by `PrismDeskService`.
//!
//! Because `PrismDeskService` runs as `LocalSystem` on Windows boot, supervising `prismdesk-net.exe --tun`
//! here achieves three goals simultaneously:
//!   1. Zero UAC prompts for enabling/running the Wintun virtual adapter (`PrismDesk`).
//!   2. Full OS-level `100.64.0.0/10` routing + MagicDNS so native Windows SMB (`\\100.x.y.z\share`),
//!      browsers, SSH, and NAS WebUIs work even after completely uninstalling official Tailscale.
//!   3. Always-online host connectivity on boot (even before Windows desktop login).
//!
//! Hard safety invariant: NEVER starts Wintun TUN if the official `Tailscale` Windows service is active.

use crate::log_ring::HostLogRing;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
const NET_IPC_PIPE: &str = r"\\.\pipe\PrismDeskNetIPC";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddedTunConfig {
    pub enabled: bool,
    #[serde(default)]
    pub control_url: Option<String>,
}

pub struct EmbeddedTunSupervisor {
    data_dir: PathBuf,
    logs: HostLogRing,
    child: Mutex<Option<Child>>,
}

impl EmbeddedTunSupervisor {
    pub fn new(data_dir: PathBuf, logs: HostLogRing) -> Self {
        Self {
            data_dir,
            logs,
            child: Mutex::new(None),
        }
    }

    pub fn config_path(&self) -> PathBuf {
        self.data_dir.join("net-tun.json")
    }

    pub fn state_dir(&self) -> PathBuf {
        self.data_dir.join("tsnet-state")
    }

    pub fn load_config(&self) -> EmbeddedTunConfig {
        let path = self.config_path();
        if !path.is_file() {
            return EmbeddedTunConfig::default();
        }
        fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save_config(&self, cfg: &EmbeddedTunConfig) -> Result<(), String> {
        let path = self.config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create TUN config dir: {e}"))?;
        }
        let body = serde_json::to_string_pretty(cfg)
            .map_err(|e| format!("Failed to serialize net-tun.json: {e}"))?;
        fs::write(&path, body.as_bytes())
            .map_err(|e| format!("Failed to write {}: {e}", path.display()))
    }

    /// Called on `PrismDeskService` startup: if `net-tun.json` has `enabled == true`,
    /// boots `prismdesk-net.exe --tun --autostart` cleanly in the background.
    pub fn boot_if_enabled(&self) {
        let cfg = self.load_config();
        if !cfg.enabled {
            return;
        }
        match self.start_tun_child(cfg.control_url.as_deref(), None) {
            Ok(()) => {
                self.logs.info(
                    "network",
                    "PrismDeskService 启动期已自动拉起内置 Wintun 整机虚拟网卡模式 (prismdesk-net --tun)",
                );
            }
            Err(err) => {
                self.logs.warn(
                    "network",
                    format!("PrismDeskService 启动期跳过 Wintun 整机虚拟网卡模式: {err}"),
                );
            }
        }
    }

    /// Enables or disables Wintun OS-level TUN mode, persisting `net-tun.json` across reboots.
    pub fn set_tun_mode(
        &self,
        enabled: bool,
        control_url: Option<String>,
        seed_state_dir: Option<PathBuf>,
    ) -> Result<bool, String> {
        let cleaned_url = control_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let next_cfg = EmbeddedTunConfig {
            enabled,
            control_url: cleaned_url.clone(),
        };

        if !enabled {
            self.save_config(&next_cfg)?;
            self.stop_tun_child();
            self.logs
                .info("network", "已关闭内置 Wintun 整机虚拟网卡模式并清理虚拟网卡/路由");
            return Ok(false);
        }

        // Start first before committing enabled=true so a conflict (e.g. official Tailscale running)
        // never leaves a broken boot-time config behind.
        self.start_tun_child(cleaned_url.as_deref(), seed_state_dir.as_deref())?;
        self.save_config(&next_cfg)?;
        self.logs
            .info("network", "已启用并持久化内置 Wintun 整机虚拟网卡模式");
        Ok(true)
    }

    pub fn shutdown(&self) {
        self.stop_tun_child();
    }

    fn start_tun_child(
        &self,
        control_url: Option<&str>,
        seed_state_dir: Option<&Path>,
    ) -> Result<(), String> {
        if is_official_tailscale_service_running() {
            return Err(
                "检测到官方 Tailscale 系统服务正在运行。为防止 100.64.0.0/10 路由与虚拟网卡冲突，请先退出/停止（或卸载）官方 Tailscale 后再开启整机虚拟网卡模式。"
                    .to_string(),
            );
        }

        let net_exe = find_sibling_net_exe().ok_or_else(|| {
            "未在 PrismDeskService 同级目录找到 prismdesk-net.exe，请先完成完整安装或构建。"
                .to_string()
        })?;
        let wintun_dll = net_exe
            .parent()
            .map(|p| p.join("wintun.dll"))
            .filter(|p| p.is_file())
            .ok_or_else(|| {
                format!(
                    "未在 {} 同级目录找到官方签名 wintun.dll，无法启动 Wintun 虚拟网卡。",
                    net_exe.display()
                )
            })?;
        let _ = wintun_dll;

        // Migrate existing user-space tsnet credentials on first switch so user stays logged in!
        if let Some(seed_root) = seed_state_dir {
            migrate_tsnet_state_if_missing(seed_root, &self.state_dir());
        }

        // Stop any existing user-space or previous TUN daemon cleanly so Named Pipe is free.
        self.stop_tun_child();
        shutdown_existing_net_ipc_daemon();

        let state_dir = self.state_dir();
        let _ = fs::create_dir_all(&state_dir);

        let mut cmd = Command::new(&net_exe);
        cmd.arg("--tun")
            .arg("--autostart")
            .arg("--state-dir")
            .arg(&state_dir);
        if let Some(url) = control_url.map(str::trim).filter(|s| !s.is_empty()) {
            cmd.arg("--control-url").arg(url);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("启动 {} --tun 失败: {e}", net_exe.display()))?;

        {
            let mut guard = self.child.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(child);
        }

        // Wait up to 4 seconds for Named Pipe IPC to come online
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if ping_net_ipc() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(80));
        }

        Err("已启动 prismdesk-net.exe --tun 但等待本地 IPC 就绪超时，请查看系统权限与 wintun.dll。".to_string())
    }

    fn stop_tun_child(&self) {
        shutdown_existing_net_ipc_daemon();
        let mut guard = self.child.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut child) = guard.take() {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
        }
    }
}

fn find_sibling_net_exe() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "prismdesk-net.exe"
    } else {
        "prismdesk-net"
    };
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            let sibling = dir.join(name);
            if sibling.is_file() {
                return Some(sibling);
            }
            for ancestor in dir.ancestors().take(4) {
                let c = ancestor.join("core-net").join(name);
                if c.is_file() {
                    return Some(c);
                }
            }
        }
    }
    None
}

fn migrate_tsnet_state_if_missing(seed_root: &Path, dst_root: &Path) {
    for sub in ["tailscale", "headscale"] {
        let src_file = seed_root.join(sub).join("tailscaled.state");
        let dst_dir = dst_root.join(sub);
        let dst_file = dst_dir.join("tailscaled.state");
        if src_file.is_file() && !dst_file.is_file() {
            if fs::create_dir_all(&dst_dir).is_ok() {
                let _ = fs::copy(&src_file, &dst_file);
            }
        }
    }
}

#[cfg(windows)]
fn is_official_tailscale_service_running() -> bool {
    let sc = Path::new(r"C:\Windows\System32\sc.exe");
    if !sc.is_file() {
        return false;
    }
    let mut cmd = Command::new(sc);
    cmd.args(["query", "Tailscale"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let Ok(out) = cmd.output() else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout).to_ascii_uppercase();
    text.contains("RUNNING") || text.contains("START_PENDING")
}

#[cfg(not(windows))]
fn is_official_tailscale_service_running() -> bool {
    false
}

#[cfg(windows)]
fn ping_net_ipc() -> bool {
    let Ok(mut pipe) = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(NET_IPC_PIPE)
    else {
        return false;
    };
    if pipe
        .write_all(b"{\"method\":\"ping\"}\n")
        .and_then(|_| pipe.flush())
        .is_err()
    {
        return false;
    }
    let mut line = String::new();
    let mut reader = BufReader::new(pipe);
    reader.read_line(&mut line).is_ok() && line.contains("\"ok\":true")
}

#[cfg(not(windows))]
fn ping_net_ipc() -> bool {
    false
}

#[cfg(windows)]
fn shutdown_existing_net_ipc_daemon() {
    if let Ok(mut pipe) = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(NET_IPC_PIPE)
    {
        let _ = pipe.write_all(b"{\"method\":\"shutdown\"}\n");
        let _ = pipe.flush();
        let mut line = String::new();
        let _ = BufReader::new(pipe).read_line(&mut line);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && ping_net_ipc() {
            std::thread::sleep(Duration::from_millis(80));
        }
    }
}

#[cfg(not(windows))]
fn shutdown_existing_net_ipc_daemon() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_embedded_tun_config_and_state_migration() {
        let base = std::env::temp_dir().join(format!(
            "prismdesk-net-tun-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let seed = base.join("seed");
        let host_dir = base.join("host");
        fs::create_dir_all(seed.join("tailscale")).unwrap();
        fs::write(seed.join("tailscale").join("tailscaled.state"), b"demo-state").unwrap();

        let logs = HostLogRing::new(16, None);
        let sup = EmbeddedTunSupervisor::new(host_dir.clone(), logs);
        assert!(!sup.load_config().enabled);

        let cfg = EmbeddedTunConfig {
            enabled: true,
            control_url: Some("https://hs.example.com".to_string()),
        };
        sup.save_config(&cfg).unwrap();
        assert_eq!(sup.load_config(), cfg);

        migrate_tsnet_state_if_missing(&seed, &sup.state_dir());
        assert_eq!(
            fs::read(sup.state_dir().join("tailscale").join("tailscaled.state")).unwrap(),
            b"demo-state"
        );

        let _ = fs::remove_dir_all(&base);
    }
}
