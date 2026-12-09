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
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
const NET_IPC_PIPE: &str = r"\\.\pipe\PrismDeskNetIPC";

/// Watchdog poll interval checking `prismdesk-net --tun` liveness when TUN mode is enabled.
pub const WATCHDOG_POLL_INTERVAL: Duration = Duration::from_secs(3);

/// Minimum child uptime considered stable; exceeding this resets consecutive quick-exit backoff.
pub const WATCHDOG_STABLE_UPTIME: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddedTunConfig {
    pub enabled: bool,
    #[serde(default)]
    pub control_url: Option<String>,
}

/// Deterministic respawn backoff state for `EmbeddedTunSupervisor`'s watchdog:
/// `2s -> 5s -> 10s` (capped at 10s) on consecutive quick exits, resetting once the child
/// stays alive for at least `WATCHDOG_STABLE_UPTIME` (30s).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WatchdogBackoff {
    consecutive_quick_exits: u32,
}

impl WatchdogBackoff {
    pub fn new() -> Self {
        Self {
            consecutive_quick_exits: 0,
        }
    }

    pub fn record_exit(&mut self, uptime: Option<Duration>) -> Duration {
        if uptime.is_some_and(|u| u >= WATCHDOG_STABLE_UPTIME) {
            self.consecutive_quick_exits = 0;
        }
        self.consecutive_quick_exits = self.consecutive_quick_exits.saturating_add(1);
        Self::delay_for_attempt(self.consecutive_quick_exits)
    }

    pub fn reset(&mut self) {
        self.consecutive_quick_exits = 0;
    }

    pub fn consecutive_quick_exits(&self) -> u32 {
        self.consecutive_quick_exits
    }

    pub fn delay_for_attempt(attempt: u32) -> Duration {
        match attempt {
            0 | 1 => Duration::from_secs(2),
            2 => Duration::from_secs(5),
            _ => Duration::from_secs(10),
        }
    }
}

/// Pure decision helper: returns `true` only when the watchdog is allowed to respawn
/// `prismdesk-net --tun` (enabled in memory + persisted config, not shutting down, and
/// matching generation counter so disable/shutdown races never respawn).
pub fn should_watchdog_respawn(
    desired_enabled: bool,
    shutting_down: bool,
    config_enabled: bool,
    observed_gen: u64,
    current_gen: u64,
) -> bool {
    desired_enabled && !shutting_down && config_enabled && observed_gen == current_gen
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildHealth {
    Alive,
    Exited,
    Missing,
}

/// Pure decision helper for idempotent & self-healing `set_tun_mode(true, ...)`:
/// returns `true` when `prismdesk-net --tun` must be (re)spawned (child missing/exited,
/// IPC unreachable, or `control_url` changed), and `false` when already healthy with matching config.
pub fn should_spawn_on_enable(
    child_health: ChildHealth,
    ipc_alive: bool,
    current_control_url: Option<&str>,
    desired_control_url: Option<&str>,
) -> bool {
    match child_health {
        ChildHealth::Exited | ChildHealth::Missing => true,
        ChildHealth::Alive => !ipc_alive || current_control_url != desired_control_url,
    }
}

struct ChildSlot {
    child: Option<Child>,
    control_url: Option<String>,
    spawned_at: Option<Instant>,
}

struct WatchdogControl {
    desired_enabled: bool,
    shutting_down: bool,
    generation: u64,
    watchdog_running: bool,
}

struct SupervisorInner {
    data_dir: PathBuf,
    logs: HostLogRing,
    /// Serializes start/stop/respawn operations so concurrent IPC & watchdog never race.
    op_lock: Mutex<()>,
    child: Mutex<ChildSlot>,
    control: Mutex<WatchdogControl>,
    wake_cv: Condvar,
}

pub struct EmbeddedTunSupervisor {
    inner: Arc<SupervisorInner>,
}

impl Drop for EmbeddedTunSupervisor {
    fn drop(&mut self) {
        self.signal_stop(true);
    }
}

impl EmbeddedTunSupervisor {
    pub fn new(data_dir: PathBuf, logs: HostLogRing) -> Self {
        Self {
            inner: Arc::new(SupervisorInner {
                data_dir,
                logs,
                op_lock: Mutex::new(()),
                child: Mutex::new(ChildSlot {
                    child: None,
                    control_url: None,
                    spawned_at: None,
                }),
                control: Mutex::new(WatchdogControl {
                    desired_enabled: false,
                    shutting_down: false,
                    generation: 0,
                    watchdog_running: false,
                }),
                wake_cv: Condvar::new(),
            }),
        }
    }

    pub fn config_path(&self) -> PathBuf {
        self.inner.config_path()
    }

    pub fn state_dir(&self) -> PathBuf {
        self.inner.state_dir()
    }

    pub fn load_config(&self) -> EmbeddedTunConfig {
        self.inner.load_config()
    }

    pub fn save_config(&self, cfg: &EmbeddedTunConfig) -> Result<(), String> {
        self.inner.save_config(cfg)
    }

    fn signal_stop(&self, shutting_down: bool) {
        let mut ctrl = self.inner.control.lock().unwrap_or_else(|e| e.into_inner());
        ctrl.desired_enabled = false;
        if shutting_down {
            ctrl.shutting_down = true;
        }
        ctrl.generation = ctrl.generation.wrapping_add(1);
        self.inner.wake_cv.notify_all();
    }

    /// Called on `PrismDeskService` startup: if `net-tun.json` has `enabled == true`,
    /// boots `prismdesk-net.exe --tun --autostart` cleanly in the background and arms
    /// the supervisor watchdog to self-heal unexpected exits.
    pub fn boot_if_enabled(&self) {
        let cfg = self.load_config();
        if !cfg.enabled {
            return;
        }
        {
            let mut ctrl = self.inner.control.lock().unwrap_or_else(|e| e.into_inner());
            if ctrl.shutting_down {
                return;
            }
            ctrl.desired_enabled = true;
            ctrl.generation = ctrl.generation.wrapping_add(1);
        }
        let _op = self.inner.op_lock.lock().unwrap_or_else(|e| e.into_inner());
        match self
            .inner
            .start_tun_child_locked(cfg.control_url.as_deref(), None)
        {
            Ok(()) => {
                self.inner.logs.info(
                    "network",
                    "PrismDeskService 启动期已自动拉起内置 Wintun 整机虚拟网卡模式 (prismdesk-net --tun)",
                );
            }
            Err(err) => {
                self.inner.logs.warn(
                    "network",
                    format!("PrismDeskService 启动期跳过 Wintun 整机虚拟网卡模式: {err}"),
                );
            }
        }
        drop(_op);
        SupervisorInner::ensure_watchdog_started(&self.inner);
    }

    /// Enables or disables Wintun OS-level TUN mode, persisting `net-tun.json` across reboots.
    /// - When `enabled == false`: suppresses watchdog respawn immediately, stops `prismdesk-net --tun`
    ///   cleanly so `tailscaled.state` flushes to disk, then reverse-migrates state from
    ///   `%ProgramData%` back to `user_state_dir` (or `seed_state_dir` fallback) if missing.
    /// - When `enabled == true`: idempotent & self-healing — reaps any dead child and spawns a fresh
    ///   `prismdesk-net --tun` if missing/exited/unresponsive or if `control_url` changed, and arms
    ///   the supervisor watchdog.
    pub fn set_tun_mode(
        &self,
        enabled: bool,
        control_url: Option<String>,
        seed_state_dir: Option<PathBuf>,
        user_state_dir: Option<PathBuf>,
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
            // Suppress any in-flight watchdog respawn immediately before acquiring op_lock.
            self.signal_stop(false);
            let _op = self.inner.op_lock.lock().unwrap_or_else(|e| e.into_inner());
            self.save_config(&next_cfg)?;
            self.inner.stop_tun_child_locked();
            if let Some(dst_root) = user_state_dir.or(seed_state_dir) {
                let copied = reverse_migrate_tsnet_state_if_missing(&self.state_dir(), &dst_root);
                if copied > 0 {
                    self.inner.logs.info(
                        "network",
                        format!(
                            "已将 {} 份系统级 Tailscale 登录态安全回迁至用户目录 {}",
                            copied,
                            dst_root.display()
                        ),
                    );
                }
            }
            self.inner
                .logs
                .info("network", "已关闭内置 Wintun 整机虚拟网卡模式并清理虚拟网卡/路由");
            return Ok(false);
        }

        let _op = self.inner.op_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (health, cur_url, _) = self.inner.reap_and_probe_child_health();
        let ipc_alive = if health == ChildHealth::Alive {
            ping_net_ipc()
        } else {
            false
        };
        let need_spawn = should_spawn_on_enable(
            health,
            ipc_alive,
            cur_url.as_deref(),
            cleaned_url.as_deref(),
        );

        if need_spawn {
            // Start first before committing enabled=true so a conflict (e.g. official Tailscale
            // running) never leaves a broken boot-time config behind.
            self.inner
                .start_tun_child_locked(cleaned_url.as_deref(), seed_state_dir.as_deref())?;
        } else if let Some(seed_root) = seed_state_dir.as_deref() {
            migrate_tsnet_state_if_missing(seed_root, &self.state_dir());
        }

        self.save_config(&next_cfg)?;
        {
            let mut ctrl = self.inner.control.lock().unwrap_or_else(|e| e.into_inner());
            ctrl.shutting_down = false;
            ctrl.desired_enabled = true;
            ctrl.generation = ctrl.generation.wrapping_add(1);
            self.inner.wake_cv.notify_all();
        }
        drop(_op);
        SupervisorInner::ensure_watchdog_started(&self.inner);
        self.inner
            .logs
            .info("network", "已启用并持久化内置 Wintun 整机虚拟网卡模式");
        Ok(true)
    }

    pub fn shutdown(&self) {
        self.signal_stop(true);
        let _op = self.inner.op_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.inner.stop_tun_child_locked();
    }
}

impl SupervisorInner {
    fn config_path(&self) -> PathBuf {
        self.data_dir.join("net-tun.json")
    }

    fn state_dir(&self) -> PathBuf {
        self.data_dir.join("tsnet-state")
    }

    fn load_config(&self) -> EmbeddedTunConfig {
        let path = self.config_path();
        if !path.is_file() {
            return EmbeddedTunConfig::default();
        }
        fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    fn save_config(&self, cfg: &EmbeddedTunConfig) -> Result<(), String> {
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

    /// Probes the tracked `prismdesk-net --tun` child process via `try_wait()`, reaping it
    /// cleanly if it has already exited. Returns `(health, current_control_url, uptime)`.
    fn reap_and_probe_child_health(&self) -> (ChildHealth, Option<String>, Option<Duration>) {
        let mut slot = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let cur_url = slot.control_url.clone();
        let uptime = slot.spawned_at.map(|t| t.elapsed());
        let Some(ref mut child) = slot.child else {
            return (ChildHealth::Missing, cur_url, None);
        };
        match child.try_wait() {
            Ok(None) => (ChildHealth::Alive, cur_url, uptime),
            Ok(Some(_)) | Err(_) => {
                let _ = slot.child.take();
                slot.spawned_at = None;
                (ChildHealth::Exited, cur_url, uptime)
            }
        }
    }

    fn ensure_watchdog_started(inner: &Arc<Self>) {
        {
            let mut ctrl = inner.control.lock().unwrap_or_else(|e| e.into_inner());
            if ctrl.shutting_down || !ctrl.desired_enabled || ctrl.watchdog_running {
                return;
            }
            ctrl.watchdog_running = true;
        }
        let weak: Weak<Self> = Arc::downgrade(inner);
        let spawned = std::thread::Builder::new()
            .name("prismdesk-tun-watchdog".to_string())
            .spawn(move || Self::watchdog_loop(weak));
        if spawned.is_err() {
            let mut ctrl = inner.control.lock().unwrap_or_else(|e| e.into_inner());
            ctrl.watchdog_running = false;
        }
    }

    fn watchdog_loop(weak: Weak<Self>) {
        let mut backoff = WatchdogBackoff::new();

        loop {
            let Some(inner) = weak.upgrade() else {
                break;
            };

            let observed_gen = {
                let ctrl = inner.control.lock().unwrap_or_else(|e| e.into_inner());
                let (mut ctrl, _) = inner
                    .wake_cv
                    .wait_timeout(ctrl, WATCHDOG_POLL_INTERVAL)
                    .unwrap_or_else(|e| e.into_inner());
                if ctrl.shutting_down || !ctrl.desired_enabled {
                    ctrl.watchdog_running = false;
                    break;
                }
                ctrl.generation
            };

            let (health, _cur_url, uptime) = inner.reap_and_probe_child_health();
            match health {
                ChildHealth::Alive => {
                    if uptime.is_some_and(|u| u >= WATCHDOG_STABLE_UPTIME) {
                        backoff.reset();
                    }
                    continue;
                }
                ChildHealth::Missing => {
                    if ping_net_ipc() {
                        continue;
                    }
                }
                ChildHealth::Exited => {}
            }

            let cfg = inner.load_config();
            let can_respawn = {
                let ctrl = inner.control.lock().unwrap_or_else(|e| e.into_inner());
                should_watchdog_respawn(
                    ctrl.desired_enabled,
                    ctrl.shutting_down,
                    cfg.enabled,
                    observed_gen,
                    ctrl.generation,
                )
            };
            if !can_respawn {
                continue;
            }

            let delay = backoff.record_exit(uptime);
            inner.logs.warn(
                "network",
                format!(
                    "检测到 prismdesk-net --tun 异常退出，将在 {}s 后自动拉起恢复 (attempt={})",
                    delay.as_secs(),
                    backoff.consecutive_quick_exits()
                ),
            );

            // Interruptible backoff wait: immediately aborted if TUN is disabled or service stops.
            let still_allowed = {
                let ctrl = inner.control.lock().unwrap_or_else(|e| e.into_inner());
                let (mut ctrl, _) = inner
                    .wake_cv
                    .wait_timeout(ctrl, delay)
                    .unwrap_or_else(|e| e.into_inner());
                if ctrl.shutting_down || !ctrl.desired_enabled {
                    ctrl.watchdog_running = false;
                    break;
                }
                should_watchdog_respawn(
                    ctrl.desired_enabled,
                    ctrl.shutting_down,
                    inner.load_config().enabled,
                    observed_gen,
                    ctrl.generation,
                )
            };
            if !still_allowed {
                continue;
            }

            let _op = inner.op_lock.lock().unwrap_or_else(|e| e.into_inner());
            let fresh_cfg = inner.load_config();
            let recheck_allowed = {
                let ctrl = inner.control.lock().unwrap_or_else(|e| e.into_inner());
                should_watchdog_respawn(
                    ctrl.desired_enabled,
                    ctrl.shutting_down,
                    fresh_cfg.enabled,
                    observed_gen,
                    ctrl.generation,
                )
            };
            if !recheck_allowed {
                continue;
            }

            // Skip respawn if another path (e.g. set_tun_mode(true)) already revived the child.
            let (recheck_health, _, _) = inner.reap_and_probe_child_health();
            if recheck_health == ChildHealth::Alive && ping_net_ipc() {
                continue;
            }

            match inner.start_tun_child_locked(fresh_cfg.control_url.as_deref(), None) {
                Ok(()) => {
                    inner.logs.info(
                        "network",
                        "Watchdog 已自动恢复内置 Wintun 整机虚拟网卡模式 (prismdesk-net --tun)",
                    );
                }
                Err(err) => {
                    inner.logs.warn(
                        "network",
                        format!("Watchdog 自动拉起 prismdesk-net --tun 失败，稍后重试: {err}"),
                    );
                }
            }
        }
    }

    fn start_tun_child_locked(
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
        self.stop_tun_child_locked();
        shutdown_existing_net_ipc_daemon();

        let state_dir = self.state_dir();
        let _ = fs::create_dir_all(&state_dir);

        let cleaned_url = control_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let mut cmd = Command::new(&net_exe);
        cmd.arg("--tun")
            .arg("--autostart")
            .arg("--state-dir")
            .arg(&state_dir);
        if let Some(ref url) = cleaned_url {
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
            let mut slot = self.child.lock().unwrap_or_else(|e| e.into_inner());
            slot.child = Some(child);
            slot.control_url = cleaned_url;
            slot.spawned_at = Some(Instant::now());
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

    fn stop_tun_child_locked(&self) {
        shutdown_existing_net_ipc_daemon();
        let child_opt = {
            let mut slot = self.child.lock().unwrap_or_else(|e| e.into_inner());
            slot.spawned_at = None;
            slot.child.take()
        };
        if let Some(mut child) = child_opt {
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

fn copy_state_file_atomic_inheriting_acl(src_file: &Path, dst_file: &Path) -> bool {
    let Ok(bytes) = fs::read(src_file) else {
        return false;
    };
    let Some(dst_dir) = dst_file.parent() else {
        return false;
    };
    if fs::create_dir_all(dst_dir).is_err() {
        return false;
    }
    // Writing a freshly created temp file inside `dst_dir` ensures Windows inherits the
    // destination directory's ACL (so a LocalSystem -> %LOCALAPPDATA% reverse copy stays
    // readable/writable by the interactive user), and rename makes it atomic.
    let tmp_name = format!(
        ".tailscaled.state.tmp-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let tmp_file = dst_dir.join(tmp_name);
    if fs::write(&tmp_file, &bytes).is_err() {
        let _ = fs::remove_file(&tmp_file);
        return false;
    }
    if fs::rename(&tmp_file, dst_file).is_err() {
        let _ = fs::remove_file(&tmp_file);
        return false;
    }
    true
}

pub fn migrate_tsnet_state_if_missing(seed_root: &Path, dst_root: &Path) -> usize {
    let mut copied = 0usize;
    for sub in ["tailscale", "headscale"] {
        let src_file = seed_root.join(sub).join("tailscaled.state");
        let dst_file = dst_root.join(sub).join("tailscaled.state");
        if src_file.is_file() && !dst_file.is_file() {
            if copy_state_file_atomic_inheriting_acl(&src_file, &dst_file) {
                copied += 1;
            }
        }
    }
    copied
}

/// Safely copies flushed `tailscaled.state` files from `%ProgramData%\PrismDesk\tsnet-state`
/// back to the interactive user's `user_state_dir` whenever the user-space copy is missing.
pub fn reverse_migrate_tsnet_state_if_missing(service_state_root: &Path, user_state_root: &Path) -> usize {
    migrate_tsnet_state_if_missing(service_state_root, user_state_root)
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
pub fn shutdown_existing_net_ipc_daemon() {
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
pub fn shutdown_existing_net_ipc_daemon() {}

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

        assert_eq!(migrate_tsnet_state_if_missing(&seed, &sup.state_dir()), 1);
        assert_eq!(
            fs::read(sup.state_dir().join("tailscale").join("tailscaled.state")).unwrap(),
            b"demo-state"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn disabling_tun_reverse_migrates_state_without_overwriting_existing_user_state() {
        let base = std::env::temp_dir().join(format!(
            "prismdesk-net-tun-reverse-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let host_dir = base.join("programdata");
        let user_state = base.join("localappdata_tsnet");

        // Service has both tailscale and headscale state saved in %ProgramData%
        let svc_ts = host_dir.join("tsnet-state").join("tailscale");
        let svc_hs = host_dir.join("tsnet-state").join("headscale");
        fs::create_dir_all(&svc_ts).unwrap();
        fs::create_dir_all(&svc_hs).unwrap();
        fs::write(svc_ts.join("tailscaled.state"), b"service-tailscale-auth").unwrap();
        fs::write(svc_hs.join("tailscaled.state"), b"service-headscale-auth").unwrap();

        // User already has headscale state, but is missing tailscale state
        fs::create_dir_all(user_state.join("headscale")).unwrap();
        fs::write(
            user_state.join("headscale").join("tailscaled.state"),
            b"existing-user-headscale",
        )
        .unwrap();

        let logs = HostLogRing::new(16, None);
        let sup = EmbeddedTunSupervisor::new(host_dir.clone(), logs);
        sup.save_config(&EmbeddedTunConfig {
            enabled: true,
            control_url: None,
        })
        .unwrap();

        let active = sup
            .set_tun_mode(false, None, None, Some(user_state.clone()))
            .unwrap();
        assert!(!active);
        assert!(!sup.load_config().enabled);

        // Missing tailscale state was safely reverse-migrated to user_state_dir
        assert_eq!(
            fs::read(user_state.join("tailscale").join("tailscaled.state")).unwrap(),
            b"service-tailscale-auth"
        );
        // Existing user headscale state was NOT clobbered
        assert_eq!(
            fs::read(user_state.join("headscale").join("tailscaled.state")).unwrap(),
            b"existing-user-headscale"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn watchdog_backoff_escalates_and_resets_after_stable_uptime() {
        let mut backoff = WatchdogBackoff::new();
        assert_eq!(backoff.consecutive_quick_exits(), 0);

        // Consecutive quick exits escalate 2s -> 5s -> 10s (capped)
        assert_eq!(
            backoff.record_exit(Some(Duration::from_secs(1))),
            Duration::from_secs(2)
        );
        assert_eq!(backoff.consecutive_quick_exits(), 1);

        assert_eq!(
            backoff.record_exit(Some(Duration::from_secs(5))),
            Duration::from_secs(5)
        );
        assert_eq!(backoff.consecutive_quick_exits(), 2);

        assert_eq!(
            backoff.record_exit(Some(Duration::from_secs(10))),
            Duration::from_secs(10)
        );
        assert_eq!(backoff.consecutive_quick_exits(), 3);

        assert_eq!(
            backoff.record_exit(Some(Duration::from_secs(2))),
            Duration::from_secs(10)
        );
        assert_eq!(backoff.consecutive_quick_exits(), 4);

        // Once child stayed alive >= 30s (WATCHDOG_STABLE_UPTIME), next exit resets backoff to 2s!
        assert_eq!(
            backoff.record_exit(Some(WATCHDOG_STABLE_UPTIME)),
            Duration::from_secs(2)
        );
        assert_eq!(backoff.consecutive_quick_exits(), 1);

        backoff.reset();
        assert_eq!(backoff.consecutive_quick_exits(), 0);
    }

    #[test]
    fn watchdog_suppresses_respawn_when_disabled_shutting_down_or_stale_generation() {
        // Allowed only when desired_enabled && !shutting_down && config_enabled && generation matches
        assert!(should_watchdog_respawn(true, false, true, 5, 5));

        // Disabled via set_tun_mode(false)
        assert!(!should_watchdog_respawn(false, false, true, 5, 5));
        assert!(!should_watchdog_respawn(true, false, false, 5, 5));

        // Shutting down (service stop / session switch / drop)
        assert!(!should_watchdog_respawn(true, true, true, 5, 5));

        // Generation bumped concurrently (e.g. disable+re-enable race)
        assert!(!should_watchdog_respawn(true, false, true, 5, 6));
    }

    #[test]
    fn dead_child_is_reaped_and_set_tun_mode_enable_respawns_when_exited_or_url_changed() {
        // Policy matrix for idempotent / self-healing set_tun_mode(true, ...)
        assert!(should_spawn_on_enable(ChildHealth::Missing, false, None, None));
        assert!(should_spawn_on_enable(ChildHealth::Exited, false, None, None));
        assert!(should_spawn_on_enable(ChildHealth::Exited, true, None, None));
        assert!(should_spawn_on_enable(ChildHealth::Alive, false, None, None));
        // Alive + IPC responsive + matching control_url -> idempotent no-op!
        assert!(!should_spawn_on_enable(ChildHealth::Alive, true, None, None));
        assert!(!should_spawn_on_enable(
            ChildHealth::Alive,
            true,
            Some("https://hs.example.com"),
            Some("https://hs.example.com"),
        ));
        // Alive + IPC responsive + control_url changed -> must restart with new control_url!
        assert!(should_spawn_on_enable(
            ChildHealth::Alive,
            true,
            None,
            Some("https://hs.example.com"),
        ));

        // Live reap test with a real short-lived process that exits immediately
        let base = std::env::temp_dir().join(format!(
            "prismdesk-net-tun-reap-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let logs = HostLogRing::new(16, None);
        let sup = EmbeddedTunSupervisor::new(base.clone(), logs);

        #[cfg(windows)]
        let mut cmd = {
            let mut c = Command::new("cmd.exe");
            c.args(["/C", "exit", "0"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW);
            c
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut c = Command::new("true");
            c.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            c
        };

        let mut child = cmd.spawn().expect("spawn short-lived dummy child");
        // Wait until process exits so try_wait() is guaranteed to see Some(status)
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }

        {
            let mut slot = sup.inner.child.lock().unwrap();
            slot.child = Some(child);
            slot.control_url = Some("https://hs.example.com".to_string());
            slot.spawned_at = Some(Instant::now());
        }

        let (health, url, _) = sup.inner.reap_and_probe_child_health();
        assert_eq!(health, ChildHealth::Exited);
        assert_eq!(url.as_deref(), Some("https://hs.example.com"));
        assert!(
            sup.inner.child.lock().unwrap().child.is_none(),
            "dead child handle must be reaped cleanly"
        );
        assert!(should_spawn_on_enable(
            health,
            false,
            url.as_deref(),
            Some("https://hs.example.com")
        ));

        // Calling shutdown() suppresses respawn cleanly
        sup.shutdown();
        let ctrl = sup.inner.control.lock().unwrap();
        assert!(ctrl.shutting_down);
        assert!(!ctrl.desired_enabled);
        drop(ctrl);

        let _ = fs::remove_dir_all(&base);
    }
}
