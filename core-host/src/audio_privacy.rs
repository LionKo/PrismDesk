//! Phase 1 + Phase 2 Host Audio Privacy for `PrismDeskService`.
//!
//! - **Phase 2 (Preferred — Virtual Sink Switching)**: Detects an installed virtual audio
//!   render sink (e.g. Steam Streaming Speakers, VB-Cable, VoiceMeeter, PrismDesk Audio) and
//!   uses Windows COM `IPolicyConfig::SetDefaultEndpoint` across `eConsole`, `eMultimedia`, and
//!   `eCommunications` to route host audio to the silent virtual sink. Physical host speakers
//!   go 100% silent while WASAPI Loopback captures full audio for the remote client.
//! - **Phase 1 (Fallback — Endpoint Mute)**: When `prefer_virtual_sink == false` or no virtual
//!   sink is installed, mutes the host's default render endpoint via `IAudioEndpointVolume`
//!   while saving the prior mute state so an already-muted host is never unexpectedly unmuted
//!   on disconnect or Drop.

use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

/// Case-insensitive friendly name substrings matching supported virtual audio render sinks.
pub const VIRTUAL_AUDIO_NAME_PATTERNS: &[&str] = &[
    "steam streaming",
    "vb-audio",
    "cable input",
    "virtual audio",
    "voicemeeter",
    "prismdesk audio",
    "sudomaker",
];

/// Returns `true` if a Windows audio render endpoint's friendly name matches a known virtual sink.
pub fn is_virtual_audio_sink_name(friendly_name: &str) -> bool {
    let lower = friendly_name.to_ascii_lowercase();
    VIRTUAL_AUDIO_NAME_PATTERNS
        .iter()
        .any(|pat| lower.contains(pat))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioPrivacyMode {
    Off,
    VirtualSink,
    EndpointMute,
}

impl AudioPrivacyMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::VirtualSink => "virtual_sink",
            Self::EndpointMute => "endpoint_mute",
        }
    }

    /// Client still receives full audio when privacy is off or routed via a virtual render sink.
    /// Direct endpoint mute silences WASAPI loopback as well.
    pub fn client_audio_preserved(&self) -> bool {
        !matches!(self, Self::EndpointMute)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioEndpointInfo {
    pub id: String,
    pub friendly_name: String,
    pub is_virtual: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioPrivacySnapshot {
    pub active_mode: AudioPrivacyMode,
    pub virtual_audio_detected: bool,
    pub virtual_audio_name: Option<String>,
    pub client_audio_preserved: bool,
}

/// Abstract audio privacy backend so live Windows Core Audio COM (`IMMDeviceEnumerator`,
/// `IPolicyConfig`, `IAudioEndpointVolume`) and zero-mutation unit tests share the exact same
/// state machine.
pub trait AudioPrivacyBackend: Send + Sync {
    fn list_render_endpoints(&self) -> Result<Vec<AudioEndpointInfo>, String>;
    fn get_default_render_endpoint_id(&self) -> Result<Option<String>, String>;
    fn set_default_render_endpoint(&self, device_id: &str) -> Result<(), String>;
    fn get_default_render_mute(&self) -> Result<bool, String>;
    fn set_default_render_mute(&self, muted: bool) -> Result<(), String>;
}

/// Real Windows Core Audio backend (`IMMDeviceEnumerator` + `IPolicyConfig` + `IAudioEndpointVolume`).
#[derive(Debug, Default)]
pub struct WindowsAudioPrivacyBackend;

impl AudioPrivacyBackend for WindowsAudioPrivacyBackend {
    fn list_render_endpoints(&self) -> Result<Vec<AudioEndpointInfo>, String> {
        #[cfg(windows)]
        {
            windows_impl::list_render_endpoints_live()
        }
        #[cfg(not(windows))]
        {
            Ok(Vec::new())
        }
    }

    fn get_default_render_endpoint_id(&self) -> Result<Option<String>, String> {
        #[cfg(windows)]
        {
            windows_impl::get_default_render_endpoint_id_live()
        }
        #[cfg(not(windows))]
        {
            Ok(None)
        }
    }

    fn set_default_render_endpoint(&self, device_id: &str) -> Result<(), String> {
        #[cfg(windows)]
        {
            windows_impl::set_default_render_endpoint_live(device_id)
        }
        #[cfg(not(windows))]
        {
            let _ = device_id;
            Err("Audio endpoint switching is only supported on Windows".to_string())
        }
    }

    fn get_default_render_mute(&self) -> Result<bool, String> {
        #[cfg(windows)]
        {
            windows_impl::get_default_render_mute_live()
        }
        #[cfg(not(windows))]
        {
            Ok(false)
        }
    }

    fn set_default_render_mute(&self, muted: bool) -> Result<(), String> {
        #[cfg(windows)]
        {
            windows_impl::set_default_render_mute_live(muted)
        }
        #[cfg(not(windows))]
        {
            let _ = muted;
            Err("Audio endpoint mute is only supported on Windows".to_string())
        }
    }
}

/// Read-only / no-op backend for safe automated tests that must not touch host OS audio.
#[derive(Debug, Default)]
pub struct NoopAudioPrivacyBackend;

impl AudioPrivacyBackend for NoopAudioPrivacyBackend {
    fn list_render_endpoints(&self) -> Result<Vec<AudioEndpointInfo>, String> {
        Ok(Vec::new())
    }

    fn get_default_render_endpoint_id(&self) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn set_default_render_endpoint(&self, _device_id: &str) -> Result<(), String> {
        Ok(())
    }

    fn get_default_render_mute(&self) -> Result<bool, String> {
        Ok(false)
    }

    fn set_default_render_mute(&self, _muted: bool) -> Result<(), String> {
        Ok(())
    }
}

struct AudioPrivacyInner {
    active_mode: AudioPrivacyMode,
    saved_default_endpoint_id: Option<String>,
    saved_prior_muted: Option<bool>,
    cached_virtual_sink: Option<AudioEndpointInfo>,
}

/// Manages Phase 1 (endpoint mute) + Phase 2 (virtual render sink switching) host audio privacy
/// with guaranteed restoration on disconnect or `Drop`.
pub struct AudioPrivacyManager {
    backend: Arc<dyn AudioPrivacyBackend>,
    inner: Mutex<AudioPrivacyInner>,
}

impl AudioPrivacyManager {
    pub fn new(backend: Arc<dyn AudioPrivacyBackend>) -> Self {
        let initial_virtual = Self::find_virtual_sink(backend.as_ref());
        Self {
            backend,
            inner: Mutex::new(AudioPrivacyInner {
                active_mode: AudioPrivacyMode::Off,
                saved_default_endpoint_id: None,
                saved_prior_muted: None,
                cached_virtual_sink: initial_virtual,
            }),
        }
    }

    pub fn new_windows() -> Self {
        Self::new(Arc::new(WindowsAudioPrivacyBackend))
    }

    pub fn new_noop() -> Self {
        Self::new(Arc::new(NoopAudioPrivacyBackend))
    }

    fn find_virtual_sink(backend: &dyn AudioPrivacyBackend) -> Option<AudioEndpointInfo> {
        let endpoints = backend.list_render_endpoints().ok()?;
        endpoints
            .into_iter()
            .find(|ep| ep.is_virtual || is_virtual_audio_sink_name(&ep.friendly_name))
    }

    fn build_snapshot(inner: &AudioPrivacyInner) -> AudioPrivacySnapshot {
        AudioPrivacySnapshot {
            active_mode: inner.active_mode,
            virtual_audio_detected: inner.cached_virtual_sink.is_some(),
            virtual_audio_name: inner
                .cached_virtual_sink
                .as_ref()
                .map(|ep| ep.friendly_name.clone()),
            client_audio_preserved: inner.active_mode.client_audio_preserved(),
        }
    }

    /// Re-enumerates active render endpoints (100% read-only) and refreshes virtual sink status.
    pub fn refresh_detection(&self) -> AudioPrivacySnapshot {
        let virtual_sink = Self::find_virtual_sink(self.backend.as_ref());
        let mut guard = self.inner.lock().expect("audio_privacy mutex poisoned");
        guard.cached_virtual_sink = virtual_sink;
        Self::build_snapshot(&guard)
    }

    pub fn snapshot(&self) -> AudioPrivacySnapshot {
        let guard = self.inner.lock().expect("audio_privacy mutex poisoned");
        Self::build_snapshot(&guard)
    }

    /// Engages host audio privacy:
    /// - If `prefer_virtual_sink` is `true` and a virtual audio sink is detected, switches the
    ///   default render endpoint to the virtual sink (Phase 2), falling back to endpoint mute
    ///   if switching fails.
    /// - Otherwise mutes the default render endpoint (Phase 1) while saving the prior mute state.
    pub fn engage(&self, prefer_virtual_sink: bool) -> Result<AudioPrivacySnapshot, String> {
        let virtual_sink = Self::find_virtual_sink(self.backend.as_ref());
        let mut guard = self.inner.lock().expect("audio_privacy mutex poisoned");
        guard.cached_virtual_sink = virtual_sink.clone();

        let desired_mode = if prefer_virtual_sink && virtual_sink.is_some() {
            AudioPrivacyMode::VirtualSink
        } else {
            AudioPrivacyMode::EndpointMute
        };

        if guard.active_mode == desired_mode {
            return Ok(Self::build_snapshot(&guard));
        }

        // If transitioning between modes (e.g. EndpointMute <-> VirtualSink), cleanly restore first.
        if guard.active_mode != AudioPrivacyMode::Off {
            self.restore_locked(&mut guard)?;
        }

        if desired_mode == AudioPrivacyMode::VirtualSink {
            if let Some(sink) = virtual_sink {
                let prev_default = self
                    .backend
                    .get_default_render_endpoint_id()
                    .ok()
                    .flatten();
                let already_on_sink = prev_default
                    .as_deref()
                    .map(|id| id.eq_ignore_ascii_case(&sink.id))
                    .unwrap_or(false);

                if already_on_sink {
                    guard.saved_default_endpoint_id = None;
                    guard.active_mode = AudioPrivacyMode::VirtualSink;
                    return Ok(Self::build_snapshot(&guard));
                }

                if self.backend.set_default_render_endpoint(&sink.id).is_ok() {
                    guard.saved_default_endpoint_id = prev_default;
                    guard.active_mode = AudioPrivacyMode::VirtualSink;
                    return Ok(Self::build_snapshot(&guard));
                }
                // Fall through to Phase 1 endpoint mute if IPolicyConfig switch fails.
            }
        }

        // Phase 1 fallback: endpoint mute, remembering prior mute state.
        let prior_muted = self.backend.get_default_render_mute()?;
        if !prior_muted {
            self.backend.set_default_render_mute(true)?;
        }
        guard.saved_prior_muted = Some(prior_muted);
        guard.active_mode = AudioPrivacyMode::EndpointMute;
        Ok(Self::build_snapshot(&guard))
    }

    /// Restores the original default audio endpoint or prior mute state.
    /// Never unmutes a host that was already muted before audio privacy engaged.
    pub fn restore(&self) -> Result<AudioPrivacySnapshot, String> {
        let mut guard = self.inner.lock().expect("audio_privacy mutex poisoned");
        self.restore_locked(&mut guard)?;
        Ok(Self::build_snapshot(&guard))
    }

    fn restore_locked(&self, guard: &mut AudioPrivacyInner) -> Result<(), String> {
        let mode = guard.active_mode;
        guard.active_mode = AudioPrivacyMode::Off;
        match mode {
            AudioPrivacyMode::Off => Ok(()),
            AudioPrivacyMode::VirtualSink => {
                if let Some(prev_id) = guard.saved_default_endpoint_id.take() {
                    self.backend.set_default_render_endpoint(&prev_id)?;
                }
                Ok(())
            }
            AudioPrivacyMode::EndpointMute => {
                if let Some(prior_muted) = guard.saved_prior_muted.take() {
                    if !prior_muted {
                        self.backend.set_default_render_mute(false)?;
                    }
                }
                Ok(())
            }
        }
    }
}

impl Drop for AudioPrivacyManager {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.inner.lock() {
            let _ = self.restore_locked(&mut guard);
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::ffi::c_void;
    use windows::core::{GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR};
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        eCommunications, eConsole, eMultimedia, eRender, ERole, IMMDevice, IMMDeviceEnumerator,
        MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
        STGM_READ,
    };

    /// Undocumented Windows Core Audio `CPolicyConfigClient` CLSID:
    /// `{870af99c-171d-4f9e-af0d-e63df40c2bc9}`
    const CLSID_CPOLICY_CONFIG_CLIENT: GUID = GUID::from_values(
        0x870A_F99C,
        0x171D,
        0x4F9E,
        [0xAF, 0x0D, 0xE6, 0x3D, 0xF4, 0x0C, 0x2B, 0xC9],
    );

    /// Windows 7/8/10/11 `IPolicyConfig` IID:
    /// `{f8679f50-850a-41cf-9c72-430f290290c8}`
    const IID_IPOLICY_CONFIG: GUID = GUID::from_values(
        0xF867_9F50,
        0x850A,
        0x41CF,
        [0x9C, 0x72, 0x43, 0x0F, 0x29, 0x02, 0x90, 0xC8],
    );

    #[repr(C)]
    struct IPolicyConfigVtbl {
        query_interface: usize,
        add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        get_mix_format: usize,
        get_device_format: usize,
        reset_device_format: usize,
        set_device_format: usize,
        get_processing_period: usize,
        set_processing_period: usize,
        get_share_mode: usize,
        set_share_mode: usize,
        get_property_value: usize,
        set_property_value: usize,
        set_default_endpoint:
            unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT,
        set_endpoint_visibility: usize,
    }

    struct OwnedPolicyConfig(*mut c_void);

    impl OwnedPolicyConfig {
        unsafe fn create() -> Result<Self, String> {
            let unk: IUnknown = CoCreateInstance(&CLSID_CPOLICY_CONFIG_CLIENT, None, CLSCTX_ALL)
                .map_err(|e| format!("CoCreateInstance(CPolicyConfigClient) failed: {e}"))?;
            let mut raw_ptr: *mut c_void = std::ptr::null_mut();
            unk.query(&IID_IPOLICY_CONFIG, &mut raw_ptr)
                .ok()
                .map_err(|e| format!("QueryInterface(IPolicyConfig) failed: {e}"))?;
            if raw_ptr.is_null() {
                return Err("QueryInterface(IPolicyConfig) returned null pointer".to_string());
            }
            Ok(Self(raw_ptr))
        }

        unsafe fn set_default_endpoint(&self, device_id: &[u16], role: ERole) -> Result<(), String> {
            let vtbl = *(self.0 as *mut *const IPolicyConfigVtbl);
            let hr = ((*vtbl).set_default_endpoint)(self.0, PCWSTR(device_id.as_ptr()), role);
            hr.ok()
                .map_err(|e| format!("IPolicyConfig::SetDefaultEndpoint(role={role:?}) failed: {e}"))
        }
    }

    impl Drop for OwnedPolicyConfig {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let vtbl = *(self.0 as *mut *const IPolicyConfigVtbl);
                    ((*vtbl).release)(self.0);
                }
            }
        }
    }

    unsafe fn pwstr_to_string_and_free(pwstr: PWSTR) -> String {
        if pwstr.is_null() {
            return String::new();
        }
        let s = pwstr.to_string().unwrap_or_default();
        CoTaskMemFree(Some(pwstr.0 as *const c_void));
        s
    }

    unsafe fn read_device_friendly_name(device: &IMMDevice) -> String {
        let Ok(store) = device.OpenPropertyStore(STGM_READ) else {
            return String::new();
        };
        let Ok(prop) = store.GetValue(&PKEY_Device_FriendlyName) else {
            return String::new();
        };
        if let Ok(pwstr) = PropVariantToStringAlloc(&prop) {
            return pwstr_to_string_and_free(pwstr);
        }
        String::new()
    }

    pub fn list_render_endpoints_live() -> Result<Vec<AudioEndpointInfo>, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("MMDeviceEnumerator failed: {e}"))?;
            let collection = enumerator
                .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
                .map_err(|e| format!("EnumAudioEndpoints failed: {e}"))?;
            let count = collection
                .GetCount()
                .map_err(|e| format!("IMMDeviceCollection::GetCount failed: {e}"))?;

            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count {
                let Ok(device) = collection.Item(i) else {
                    continue;
                };
                let Ok(id_pwstr) = device.GetId() else {
                    continue;
                };
                let id = pwstr_to_string_and_free(id_pwstr);
                let friendly_name = read_device_friendly_name(&device);
                let is_virtual = is_virtual_audio_sink_name(&friendly_name);
                out.push(AudioEndpointInfo {
                    id,
                    friendly_name,
                    is_virtual,
                });
            }
            Ok(out)
        }
    }

    pub fn get_default_render_endpoint_id_live() -> Result<Option<String>, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("MMDeviceEnumerator failed: {e}"))?;
            let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
                return Ok(None);
            };
            let id_pwstr = device
                .GetId()
                .map_err(|e| format!("IMMDevice::GetId failed: {e}"))?;
            let id = pwstr_to_string_and_free(id_pwstr);
            if id.is_empty() {
                Ok(None)
            } else {
                Ok(Some(id))
            }
        }
    }

    pub fn set_default_render_endpoint_live(device_id: &str) -> Result<(), String> {
        if device_id.is_empty() {
            return Err("Empty audio endpoint device ID".to_string());
        }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let policy = OwnedPolicyConfig::create()?;
            let wide: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
            for role in [eConsole, eMultimedia, eCommunications] {
                policy.set_default_endpoint(&wide, role)?;
            }
            Ok(())
        }
    }

    pub fn get_default_render_mute_live() -> Result<bool, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("MMDeviceEnumerator failed: {e}"))?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| format!("GetDefaultAudioEndpoint failed: {e}"))?;
            let vol: IAudioEndpointVolume = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Activate IAudioEndpointVolume failed: {e}"))?;
            let muted = vol
                .GetMute()
                .map_err(|e| format!("IAudioEndpointVolume::GetMute failed: {e}"))?;
            Ok(muted.as_bool())
        }
    }

    pub fn set_default_render_mute_live(muted: bool) -> Result<(), String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| format!("MMDeviceEnumerator failed: {e}"))?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| format!("GetDefaultAudioEndpoint failed: {e}"))?;
            let vol: IAudioEndpointVolume = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| format!("Activate IAudioEndpointVolume failed: {e}"))?;
            vol.SetMute(muted, std::ptr::null())
                .map_err(|e| format!("IAudioEndpointVolume::SetMute failed: {e}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockAudioPrivacyBackend {
        endpoints: Mutex<Vec<AudioEndpointInfo>>,
        default_id: Mutex<Option<String>>,
        muted: Mutex<bool>,
        fail_switch: Mutex<bool>,
        switch_history: Mutex<Vec<String>>,
        mute_history: Mutex<Vec<bool>>,
    }

    impl MockAudioPrivacyBackend {
        fn new(endpoints: Vec<AudioEndpointInfo>, default_id: &str, initially_muted: bool) -> Self {
            Self {
                endpoints: Mutex::new(endpoints),
                default_id: Mutex::new(Some(default_id.to_string())),
                muted: Mutex::new(initially_muted),
                fail_switch: Mutex::new(false),
                switch_history: Mutex::new(Vec::new()),
                mute_history: Mutex::new(Vec::new()),
            }
        }
    }

    impl AudioPrivacyBackend for MockAudioPrivacyBackend {
        fn list_render_endpoints(&self) -> Result<Vec<AudioEndpointInfo>, String> {
            Ok(self.endpoints.lock().unwrap().clone())
        }

        fn get_default_render_endpoint_id(&self) -> Result<Option<String>, String> {
            Ok(self.default_id.lock().unwrap().clone())
        }

        fn set_default_render_endpoint(&self, device_id: &str) -> Result<(), String> {
            if *self.fail_switch.lock().unwrap() {
                return Err("simulated IPolicyConfig error".to_string());
            }
            *self.default_id.lock().unwrap() = Some(device_id.to_string());
            self.switch_history
                .lock()
                .unwrap()
                .push(device_id.to_string());
            Ok(())
        }

        fn get_default_render_mute(&self) -> Result<bool, String> {
            Ok(*self.muted.lock().unwrap())
        }

        fn set_default_render_mute(&self, muted: bool) -> Result<(), String> {
            *self.muted.lock().unwrap() = muted;
            self.mute_history.lock().unwrap().push(muted);
            Ok(())
        }
    }

    #[test]
    fn recognizes_known_virtual_audio_sink_friendly_names() {
        assert!(is_virtual_audio_sink_name("Speakers (Steam Streaming Speakers)"));
        assert!(is_virtual_audio_sink_name("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(is_virtual_audio_sink_name("VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)"));
        assert!(is_virtual_audio_sink_name("PrismDesk Audio Virtual Sink"));
        assert!(is_virtual_audio_sink_name("SudoMaker Virtual Audio"));
        assert!(!is_virtual_audio_sink_name("Speakers (Realtek High Definition Audio)"));
        assert!(!is_virtual_audio_sink_name("LG ULTRAGEAR (NVIDIA High Definition Audio)"));
    }

    #[test]
    fn phase2_virtual_sink_switch_preserves_client_audio_and_restores_on_drop() {
        let backend = Arc::new(MockAudioPrivacyBackend::new(
            vec![
                AudioEndpointInfo {
                    id: "{0.0.0.00000000}.{speakers}".into(),
                    friendly_name: "Speakers (Realtek Audio)".into(),
                    is_virtual: false,
                },
                AudioEndpointInfo {
                    id: "{0.0.0.00000000}.{vbcable}".into(),
                    friendly_name: "CABLE Input (VB-Audio Virtual Cable)".into(),
                    is_virtual: true,
                },
            ],
            "{0.0.0.00000000}.{speakers}",
            false,
        ));

        {
            let mgr = AudioPrivacyManager::new(backend.clone());
            let initial = mgr.snapshot();
            assert!(initial.virtual_audio_detected);
            assert_eq!(
                initial.virtual_audio_name.as_deref(),
                Some("CABLE Input (VB-Audio Virtual Cable)")
            );
            assert_eq!(initial.active_mode, AudioPrivacyMode::Off);
            assert!(initial.client_audio_preserved);

            let engaged = mgr.engage(true).unwrap();
            assert_eq!(engaged.active_mode, AudioPrivacyMode::VirtualSink);
            assert!(engaged.client_audio_preserved);
            assert_eq!(
                backend.default_id.lock().unwrap().as_deref(),
                Some("{0.0.0.00000000}.{vbcable}")
            );
            assert!(backend.mute_history.lock().unwrap().is_empty());
            // Drop must restore original physical speakers automatically!
        }

        assert_eq!(
            backend.default_id.lock().unwrap().as_deref(),
            Some("{0.0.0.00000000}.{speakers}")
        );
        assert_eq!(
            backend.switch_history.lock().unwrap().as_slice(),
            &[
                "{0.0.0.00000000}.{vbcable}".to_string(),
                "{0.0.0.00000000}.{speakers}".to_string(),
            ]
        );
    }

    #[test]
    fn phase1_endpoint_mute_fallback_preserves_preexisting_user_mute_state() {
        // Case A: Host was unmuted -> engage mutes, restore unmutes.
        let backend_unmuted = Arc::new(MockAudioPrivacyBackend::new(
            vec![AudioEndpointInfo {
                id: "{speakers}".into(),
                friendly_name: "Speakers (Realtek)".into(),
                is_virtual: false,
            }],
            "{speakers}",
            false,
        ));
        let mgr_a = AudioPrivacyManager::new(backend_unmuted.clone());
        let st = mgr_a.engage(true).unwrap();
        assert_eq!(st.active_mode, AudioPrivacyMode::EndpointMute);
        assert!(!st.client_audio_preserved);
        assert!(*backend_unmuted.muted.lock().unwrap());

        let restored = mgr_a.restore().unwrap();
        assert_eq!(restored.active_mode, AudioPrivacyMode::Off);
        assert!(restored.client_audio_preserved);
        assert!(!*backend_unmuted.muted.lock().unwrap());

        // Case B: User already had host muted -> restore MUST NOT unmute!
        let backend_already_muted = Arc::new(MockAudioPrivacyBackend::new(
            vec![AudioEndpointInfo {
                id: "{speakers}".into(),
                friendly_name: "Speakers (Realtek)".into(),
                is_virtual: false,
            }],
            "{speakers}",
            true,
        ));
        let mgr_b = AudioPrivacyManager::new(backend_already_muted.clone());
        let st_b = mgr_b.engage(false).unwrap();
        assert_eq!(st_b.active_mode, AudioPrivacyMode::EndpointMute);
        assert!(*backend_already_muted.muted.lock().unwrap());
        mgr_b.restore().unwrap();
        assert!(*backend_already_muted.muted.lock().unwrap());
        assert!(backend_already_muted.mute_history.lock().unwrap().is_empty());
    }

    #[test]
    fn falls_back_to_endpoint_mute_when_virtual_sink_switch_fails_or_not_preferred() {
        let backend = Arc::new(MockAudioPrivacyBackend::new(
            vec![
                AudioEndpointInfo {
                    id: "{speakers}".into(),
                    friendly_name: "Speakers (Realtek)".into(),
                    is_virtual: false,
                },
                AudioEndpointInfo {
                    id: "{steam}".into(),
                    friendly_name: "Steam Streaming Speakers".into(),
                    is_virtual: true,
                },
            ],
            "{speakers}",
            false,
        ));
        *backend.fail_switch.lock().unwrap() = true;

        let mgr = AudioPrivacyManager::new(backend.clone());
        let st = mgr.engage(true).unwrap();
        assert_eq!(st.active_mode, AudioPrivacyMode::EndpointMute);
        assert!(*backend.muted.lock().unwrap());
        mgr.restore().unwrap();
        assert!(!*backend.muted.lock().unwrap());

        // When switch succeeds but prefer_virtual_sink == false -> still uses EndpointMute
        *backend.fail_switch.lock().unwrap() = false;
        let st2 = mgr.engage(false).unwrap();
        assert_eq!(st2.active_mode, AudioPrivacyMode::EndpointMute);
        assert!(backend.switch_history.lock().unwrap().is_empty());
        mgr.restore().unwrap();
    }

    #[test]
    fn live_readonly_windows_audio_endpoint_enumeration_never_mutates_audio() {
        let backend = WindowsAudioPrivacyBackend;
        // Strictly read-only enumeration: safe on headless CI or live developer desktop.
        let _ = backend.list_render_endpoints();
        let _ = backend.get_default_render_endpoint_id();
    }
}
