//! Unified Host Remote Privacy Suite Coordinator (Phase 1 + Phase 2).
//!
//! Coordinates persistent `HostSettings`, SudoVDA display blackout, `AudioPrivacyManager`
//! (virtual sink switching + endpoint mute fallback), `LocalInputGuard` (`WH_KEYBOARD_LL` /
//! `WH_MOUSE_LL` with `Ctrl+Alt+Esc` emergency escape), and safe disconnect auto-lock with
//! cancellable delay timer.

use crate::audio_privacy::{AudioPrivacyManager, AudioPrivacyMode, AudioPrivacySnapshot};
use crate::cert::{save_host_settings, HostSettings, MAX_LOCK_ON_DISCONNECT_DELAY_SECS};
use crate::input_guard::LocalInputGuard;
use crate::log_ring::HostLogRing;
use crate::power::{default_power_executor, PowerAction, PowerExecutor};
use crate::stream::SessionCleanupReason;
use crate::vda::VirtualDisplayManager;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrivacyPolicyPatch {
    pub privacy_blackout_enabled: Option<bool>,
    pub ensure_only_display: Option<bool>,
    pub headless_mode: Option<bool>,
    pub strict_privacy_mode: Option<bool>,
    pub mute_host_audio: Option<bool>,
    pub mute_prefer_virtual_sink: Option<bool>,
    pub lock_on_disconnect: Option<bool>,
    pub lock_on_disconnect_delay_secs: Option<u32>,
    pub block_local_input: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemotePrivacyParams {
    pub all: Option<bool>,
    pub blackout: Option<bool>,
    pub mute: Option<bool>,
    pub block_input: Option<bool>,
    pub lock_on_disconnect: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePrivacyStatus {
    pub privacy_active: bool,
    pub blackout_active: bool,
    pub blackout_ready: bool,
    pub mute_active: bool,
    pub mute_mode: AudioPrivacyMode,
    pub client_audio_preserved: bool,
    pub input_blocked: bool,
    pub lock_on_disconnect: bool,
    pub message: String,
}

/// Central thread-safe coordinator for all host-side privacy protections.
pub struct HostPrivacyCoordinator {
    data_dir: PathBuf,
    settings: Mutex<HostSettings>,
    vda: Arc<VirtualDisplayManager>,
    audio_privacy: Arc<AudioPrivacyManager>,
    input_guard: Arc<LocalInputGuard>,
    logs: HostLogRing,
    power_executor: PowerExecutor,
    lock_timer_gen: Arc<AtomicU64>,
    is_mock_backend: bool,
}

impl HostPrivacyCoordinator {
    /// Creates the production Windows coordinator (read-only probes on init; never mutates OS
    /// state until a streaming session or explicit live `/privacy` command engages protection).
    pub fn new_windows(
        data_dir: PathBuf,
        settings: HostSettings,
        vda: Arc<VirtualDisplayManager>,
        logs: HostLogRing,
    ) -> Arc<Self> {
        let audio_privacy = Arc::new(AudioPrivacyManager::new_windows());
        let input_guard = Arc::new(LocalInputGuard::new_windows());
        Self::build(
            data_dir,
            settings,
            vda,
            audio_privacy,
            input_guard,
            default_power_executor(),
            logs,
            false,
        )
    }

    /// Creates a coordinator backed by custom/mock backends for deterministic unit & integration
    /// tests that exercise the full privacy state machine without mutating the developer's machine.
    pub fn new_with_backends(
        data_dir: PathBuf,
        settings: HostSettings,
        vda: Arc<VirtualDisplayManager>,
        audio_privacy: Arc<AudioPrivacyManager>,
        input_guard: Arc<LocalInputGuard>,
        power_executor: PowerExecutor,
        logs: HostLogRing,
    ) -> Arc<Self> {
        Self::build(
            data_dir,
            settings,
            vda,
            audio_privacy,
            input_guard,
            power_executor,
            logs,
            true,
        )
    }

    /// Safe no-op coordinator for tests that don't exercise live audio/input/power mutations.
    pub fn new_noop_for_tests(
        data_dir: PathBuf,
        vda: Arc<VirtualDisplayManager>,
        logs: HostLogRing,
    ) -> Arc<Self> {
        let audio_privacy = Arc::new(AudioPrivacyManager::new_noop());
        let input_guard = Arc::new(LocalInputGuard::new_noop());
        let noop_power: PowerExecutor = Arc::new(|action, delay| crate::power::PowerExecutionOutcome {
            accepted: true,
            delay_secs: delay,
            message: format!("noop {}", action.as_str()),
        });
        Self::build(
            data_dir,
            HostSettings::default(),
            vda,
            audio_privacy,
            input_guard,
            noop_power,
            logs,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        data_dir: PathBuf,
        settings: HostSettings,
        vda: Arc<VirtualDisplayManager>,
        audio_privacy: Arc<AudioPrivacyManager>,
        input_guard: Arc<LocalInputGuard>,
        power_executor: PowerExecutor,
        logs: HostLogRing,
        is_mock_backend: bool,
    ) -> Arc<Self> {
        let clean = settings.sanitized();
        let _ = vda.set_privacy_policy(clean.ensure_only_display, clean.headless_mode);

        // Wire emergency physical escape (Ctrl + Alt + Esc): immediately restores physical
        // displays & host audio privacy and records an audit warning.
        let vda_esc = vda.clone();
        let audio_esc = audio_privacy.clone();
        let logs_esc = logs.clone();
        input_guard.set_escape_callback(Arc::new(move || {
            logs_esc.warn(
                "privacy",
                "Emergency physical escape (Ctrl+Alt+Esc) triggered: local input unlocked, restoring physical displays and host audio",
            );
            let _ = vda_esc.restore_physical_displays();
            let _ = audio_esc.restore();
        }));

        Arc::new(Self {
            data_dir,
            settings: Mutex::new(clean),
            vda,
            audio_privacy,
            input_guard,
            logs,
            power_executor,
            lock_timer_gen: Arc::new(AtomicU64::new(0)),
            is_mock_backend,
        })
    }

    pub fn is_mock_backend(&self) -> bool {
        self.is_mock_backend
    }

    pub fn settings(&self) -> HostSettings {
        self.settings
            .lock()
            .expect("privacy settings mutex poisoned")
            .clone()
    }

    pub fn audio_snapshot(&self) -> AudioPrivacySnapshot {
        self.audio_privacy.snapshot()
    }

    pub fn is_input_blocked_active(&self) -> bool {
        self.input_guard.is_active()
    }

    pub fn set_auto_pair_same_tailnet(&self, enabled: bool) -> HostSettings {
        let updated = {
            let mut guard = self
                .settings
                .lock()
                .expect("privacy settings mutex poisoned");
            guard.auto_pair_same_tailnet = enabled;
            guard.clone()
        };
        if let Err(e) = save_host_settings(&self.data_dir, &updated) {
            self.logs.warn(
                "pairing",
                format!("Failed to persist auto_pair_same_tailnet={enabled}: {e}"),
            );
        } else {
            self.logs.info(
                "pairing",
                format!("Same-account Tailscale auto-pairing updated: enabled={enabled}"),
            );
        }
        updated
    }

    /// Updates persistent privacy policy fields, syncs VDA policy, and persists `host_settings.json`.
    pub fn update_policy(&self, patch: PrivacyPolicyPatch) -> HostSettings {
        let updated = {
            let mut guard = self
                .settings
                .lock()
                .expect("privacy settings mutex poisoned");
            if let Some(v) = patch.privacy_blackout_enabled {
                guard.privacy_blackout_enabled = v;
            }
            if let Some(v) = patch.ensure_only_display {
                guard.ensure_only_display = v;
            }
            if let Some(v) = patch.headless_mode {
                guard.headless_mode = v;
            }
            if let Some(v) = patch.strict_privacy_mode {
                guard.strict_privacy_mode = v;
            }
            if let Some(v) = patch.mute_host_audio {
                guard.mute_host_audio = v;
            }
            if let Some(v) = patch.mute_prefer_virtual_sink {
                guard.mute_prefer_virtual_sink = v;
            }
            if let Some(v) = patch.lock_on_disconnect {
                guard.lock_on_disconnect = v;
            }
            if let Some(v) = patch.lock_on_disconnect_delay_secs {
                guard.lock_on_disconnect_delay_secs = v.min(MAX_LOCK_ON_DISCONNECT_DELAY_SECS);
            }
            if let Some(v) = patch.block_local_input {
                guard.block_local_input = v;
            }
            guard.clone()
        };

        let vda_st = self
            .vda
            .set_privacy_policy(updated.ensure_only_display, updated.headless_mode);
        if let Err(e) = save_host_settings(&self.data_dir, &updated) {
            self.logs.warn(
                "privacy",
                format!("Failed to persist host_settings.json: {e}"),
            );
        } else {
            self.logs.info(
                "privacy",
                format!(
                    "Privacy policy updated: blackout={} (strict={}, only_display={}, headless={}, vda_ready={}), mute={} (prefer_virtual={}), lock_on_disconnect={} ({}s), block_input={}",
                    updated.privacy_blackout_enabled,
                    updated.strict_privacy_mode,
                    vda_st.ensure_only_display,
                    vda_st.headless_mode,
                    vda_st.privacy_mode_ready,
                    updated.mute_host_audio,
                    updated.mute_prefer_virtual_sink,
                    updated.lock_on_disconnect,
                    updated.lock_on_disconnect_delay_secs,
                    updated.block_local_input,
                ),
            );
        }
        updated
    }

    /// Cancels any pending delayed disconnect auto-lock timer immediately (e.g. on new session
    /// launch/resume or service shutdown).
    pub fn cancel_pending_lock(&self) {
        self.lock_timer_gen.fetch_add(1, Ordering::SeqCst);
    }

    /// Engages configured audio privacy and local input guard when a streaming session starts.
    pub fn engage_session_audio_and_input(&self, allow_os_effects: bool) {
        if !allow_os_effects && !self.is_mock_backend {
            return;
        }
        let cfg = self.settings();
        if cfg.mute_host_audio {
            match self.audio_privacy.engage(cfg.mute_prefer_virtual_sink) {
                Ok(st) => {
                    self.logs.info(
                        "privacy",
                        format!(
                            "Host audio privacy engaged: mode={}, client_audio_preserved={}, virtual_sink={:?}",
                            st.active_mode.as_str(),
                            st.client_audio_preserved,
                            st.virtual_audio_name
                        ),
                    );
                }
                Err(e) => {
                    self.logs
                        .warn("privacy", format!("Failed to engage host audio privacy: {e}"));
                }
            }
        }
        if cfg.block_local_input {
            match self.input_guard.activate() {
                Ok(active) => {
                    self.logs.info(
                        "privacy",
                        format!("Local physical input guard activated (active={active}; Ctrl+Alt+Esc to escape)"),
                    );
                }
                Err(e) => {
                    self.logs
                        .warn("privacy", format!("Failed to activate local input guard: {e}"));
                }
            }
        }
    }

    /// Applies live changes to audio privacy and local input guard when policy is updated while
    /// a session is already running.
    pub fn sync_live_session_audio_and_input(&self, allow_os_effects: bool) {
        if !allow_os_effects && !self.is_mock_backend {
            return;
        }
        let cfg = self.settings();
        if cfg.mute_host_audio {
            let _ = self.audio_privacy.engage(cfg.mute_prefer_virtual_sink);
        } else {
            let _ = self.audio_privacy.restore();
        }
        if cfg.block_local_input {
            let _ = self.input_guard.activate();
        } else {
            let _ = self.input_guard.deactivate();
        }
    }

    /// Strict teardown sequence invoked AFTER stream transport/capture threads have stopped:
    /// 1. Restore physical displays
    /// 2. Restore host audio privacy
    /// 3. Deactivate local physical input guard
    /// 4. Trigger workstation lock (only if `lock_on_disconnect` enabled AND `reason` qualifies)
    pub fn teardown_on_session_end(
        &self,
        reason: SessionCleanupReason,
        allow_os_effects: bool,
    ) {
        // Cancel any previously pending delayed lock before deciding whether to schedule a new one.
        self.cancel_pending_lock();

        let can_mutate = allow_os_effects || self.is_mock_backend;
        let vda_st = self.vda.state();
        if can_mutate || vda_st.exclusive_active || vda_st.has_restore_snapshot {
            if let Err(e) = self.vda.restore_physical_displays() {
                self.logs.warn(
                    "vda",
                    format!("Failed to restore physical displays during teardown ({reason:?}): {e}"),
                );
            }
        }

        if let Err(e) = self.audio_privacy.restore() {
            self.logs.warn(
                "privacy",
                format!("Failed to restore host audio privacy during teardown ({reason:?}): {e}"),
            );
        }

        if let Err(e) = self.input_guard.deactivate() {
            self.logs.warn(
                "privacy",
                format!("Failed to deactivate local input guard during teardown ({reason:?}): {e}"),
            );
        }

        let cfg = self.settings();
        if !cfg.lock_on_disconnect {
            return;
        }

        if !reason.should_trigger_auto_lock() {
            self.logs.info(
                "privacy",
                format!("Skipped disconnect auto-lock for non-qualifying teardown reason {reason:?}"),
            );
            return;
        }

        if !can_mutate {
            return;
        }

        self.schedule_disconnect_lock(cfg.lock_on_disconnect_delay_secs);
    }

    fn schedule_disconnect_lock(&self, delay_secs: u32) {
        let clamped = delay_secs.min(MAX_LOCK_ON_DISCONNECT_DELAY_SECS);
        let my_gen = self.lock_timer_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let exec = self.power_executor.clone();
        let logs = self.logs.clone();

        if clamped == 0 {
            let outcome = (exec)(PowerAction::Lock, 0);
            if outcome.accepted {
                logs.info(
                    "privacy",
                    format!("Disconnect auto-lock executed immediately: {}", outcome.message),
                );
            } else {
                logs.warn(
                    "privacy",
                    format!("Disconnect auto-lock did not succeed: {}", outcome.message),
                );
            }
            return;
        }

        let gen_arc = self.lock_timer_gen.clone();
        logs.info(
            "privacy",
            format!("Scheduled disconnect auto-lock in {clamped}s (cancellable on reconnect)"),
        );
        let _ = std::thread::Builder::new()
            .name("prismdesk-disconnect-lock".to_string())
            .spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(clamped as u64);
                while Instant::now() < deadline {
                    if gen_arc.load(Ordering::SeqCst) != my_gen {
                        logs.info(
                            "privacy",
                            "Cancelled pending disconnect auto-lock (new session started or service stopping)",
                        );
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                if gen_arc.load(Ordering::SeqCst) != my_gen {
                    logs.info(
                        "privacy",
                        "Cancelled pending disconnect auto-lock right before deadline",
                    );
                    return;
                }
                let outcome = (exec)(PowerAction::Lock, 0);
                if outcome.accepted {
                    logs.info(
                        "privacy",
                        format!("Delayed disconnect auto-lock executed: {}", outcome.message),
                    );
                } else {
                    logs.warn(
                        "privacy",
                        format!("Delayed disconnect auto-lock did not succeed: {}", outcome.message),
                    );
                }
            });
    }

    /// Reads the live remote privacy status without mutating OS state.
    pub fn remote_privacy_status(&self, message: impl Into<String>) -> RemotePrivacyStatus {
        let cfg = self.settings();
        let vda_st = self.vda.state();
        let audio_st = self.audio_privacy.snapshot();
        let input_blocked = self.input_guard.is_active();
        let blackout_active = vda_st.exclusive_active;
        let mute_active = audio_st.active_mode != AudioPrivacyMode::Off;
        let privacy_active = blackout_active || mute_active || input_blocked;

        RemotePrivacyStatus {
            privacy_active,
            blackout_active,
            blackout_ready: vda_st.privacy_mode_ready,
            mute_active,
            mute_mode: audio_st.active_mode,
            client_audio_preserved: audio_st.client_audio_preserved,
            input_blocked,
            lock_on_disconnect: cfg.lock_on_disconnect,
            message: message.into(),
        }
    }

    /// Applies live remote `/privacy` mutations and returns `(status, capture_target_change)`.
    /// When blackout is toggled on or off, `capture_target_change` carries
    /// `Some((use_virtual_display, target_output_name))` so the active streaming session can
    /// seamlessly reopen DXGI capture on the switched monitor.
    pub fn apply_remote_privacy_update(
        &self,
        params: RemotePrivacyParams,
        active_mode: Option<(u32, u32, u32)>,
        allow_os_effects: bool,
    ) -> (RemotePrivacyStatus, Option<(bool, Option<String>)>) {
        let has_any_mutation = params.all.is_some()
            || params.blackout.is_some()
            || params.mute.is_some()
            || params.block_input.is_some()
            || params.lock_on_disconnect.is_some();

        if !has_any_mutation {
            let _ = self.audio_privacy.refresh_detection();
            return (self.remote_privacy_status("OK"), None);
        }

        let can_mutate = allow_os_effects || self.is_mock_backend;
        let mut notes: Vec<String> = Vec::new();
        let mut capture_target_change: Option<(bool, Option<String>)> = None;

        // Resolve effective per-feature actions: explicit params override `all`.
        let want_blackout = params.blackout.or(params.all);
        let want_mute = params.mute.or(params.all);
        let want_block_input = params.block_input.or(params.all);

        if let Some(lock_val) = params.lock_on_disconnect {
            self.update_policy(PrivacyPolicyPatch {
                lock_on_disconnect: Some(lock_val),
                ..Default::default()
            });
            notes.push(if lock_val {
                "lock_on_disconnect=on".to_string()
            } else {
                "lock_on_disconnect=off".to_string()
            });
        }

        if let Some(blackout_on) = want_blackout {
            if can_mutate {
                if blackout_on {
                    let (w, h, fps) = active_mode.unwrap_or((1920, 1080, 60));
                    let _ = self.vda.refresh_detection();
                    let cur_vda = self.vda.state();
                    if !cur_vda.sudovda_ok {
                        notes.push("blackout unavailable (SudoVDA not detected)".to_string());
                    } else if !cur_vda.ensure_only_display || !cur_vda.headless_mode {
                        notes.push("blackout policy disabled on host".to_string());
                    } else {
                        match self.vda.ensure_virtual_display(w, h, fps, true) {
                            Ok(st) => {
                                let out_name = self.vda.active_virtual_output_name();
                                capture_target_change = Some((true, out_name));
                                notes.push(if st.exclusive_active {
                                    "blackout=on".to_string()
                                } else {
                                    "blackout=virtual_non_exclusive".to_string()
                                });
                            }
                            Err(e) => {
                                self.logs.warn(
                                    "vda",
                                    format!("Live /privacy blackout=1 failed: {e}"),
                                );
                                notes.push(format!("blackout failed: {e}"));
                            }
                        }
                    }
                } else {
                    match self.vda.restore_physical_displays() {
                        Ok(_) => {
                            capture_target_change = Some((false, None));
                            notes.push("blackout=off".to_string());
                        }
                        Err(e) => {
                            self.logs.warn(
                                "vda",
                                format!("Live /privacy blackout=0 restore failed: {e}"),
                            );
                            notes.push(format!("blackout restore failed: {e}"));
                        }
                    }
                }
            } else {
                notes.push("blackout skipped (test mode)".to_string());
            }
        }

        if let Some(mute_on) = want_mute {
            if can_mutate {
                let prefer_virtual = self.settings().mute_prefer_virtual_sink;
                if mute_on {
                    match self.audio_privacy.engage(prefer_virtual) {
                        Ok(st) => notes.push(format!("mute={}", st.active_mode.as_str())),
                        Err(e) => {
                            self.logs
                                .warn("privacy", format!("Live /privacy mute=1 failed: {e}"));
                            notes.push(format!("mute failed: {e}"));
                        }
                    }
                } else {
                    match self.audio_privacy.restore() {
                        Ok(_) => notes.push("mute=off".to_string()),
                        Err(e) => {
                            self.logs
                                .warn("privacy", format!("Live /privacy mute=0 failed: {e}"));
                            notes.push(format!("mute restore failed: {e}"));
                        }
                    }
                }
            } else {
                notes.push("mute skipped (test mode)".to_string());
            }
        }

        if let Some(block_on) = want_block_input {
            if can_mutate {
                if block_on {
                    match self.input_guard.activate() {
                        Ok(_) => notes.push("input_blocked=on".to_string()),
                        Err(e) => {
                            self.logs.warn(
                                "privacy",
                                format!("Live /privacy block_input=1 failed: {e}"),
                            );
                            notes.push(format!("input guard failed: {e}"));
                        }
                    }
                } else {
                    match self.input_guard.deactivate() {
                        Ok(_) => notes.push("input_blocked=off".to_string()),
                        Err(e) => {
                            self.logs.warn(
                                "privacy",
                                format!("Live /privacy block_input=0 failed: {e}"),
                            );
                            notes.push(format!("input guard deactivate failed: {e}"));
                        }
                    }
                }
            } else {
                notes.push("input_blocked skipped (test mode)".to_string());
            }
        }

        let msg = if notes.is_empty() {
            "OK".to_string()
        } else {
            notes.join("; ")
        };
        (self.remote_privacy_status(msg), capture_target_change)
    }
}

impl Drop for HostPrivacyCoordinator {
    fn drop(&mut self) {
        self.cancel_pending_lock();
        let _ = self.audio_privacy.restore();
        let _ = self.input_guard.deactivate();
    }
}
