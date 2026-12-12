use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppRole {
    Client,
    Host,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkProviderMode {
    #[default]
    Auto,
    EmbeddedTsnet,
    SystemTailscale,
    Headscale,
    DirectLan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualLanPeer {
    pub id: String,
    pub hostname: String,
    pub ip: String,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkStartLoginRequest {
    pub provider: NetworkProviderMode,
    #[serde(default)]
    pub control_url: Option<String>,
    #[serde(default)]
    pub auth_key: Option<String>,
    #[serde(default = "default_true")]
    pub open_browser: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkStartLoginResult {
    pub provider: NetworkProviderMode,
    pub already_logged_in: bool,
    pub auth_url: Option<String>,
    pub backend_state: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionType {
    Direct,
    PeerRelay,
    Derp,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TailscalePeer {
    pub id: String,
    pub hostname: String,
    pub dns_name: String,
    pub tailscale_ip: String,
    pub os: String,
    pub online: bool,
    #[serde(default)]
    pub active: bool,
    pub connection_type: ConnectionType,
    pub relay: Option<String>,
    pub tailscale_rtt_ms: Option<f64>,
    pub is_self: bool,
    pub taildrop_capable: bool,
    pub paired: bool,
    pub last_seen: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TailscaleStatus {
    pub installed: bool,
    pub running: bool,
    pub logged_in: bool,
    pub needs_approval: bool,
    pub unattended_enabled: Option<bool>,
    pub tailnet_name: Option<String>,
    pub self_node: Option<TailscalePeer>,
    pub peers: Vec<TailscalePeer>,
    pub error: Option<String>,
    #[serde(default)]
    pub active_provider: NetworkProviderMode,
    #[serde(default)]
    pub configured_provider: NetworkProviderMode,
    #[serde(default)]
    pub embedded_available: bool,
    #[serde(default)]
    pub embedded_running: bool,
    #[serde(default)]
    pub system_tailscale_installed: bool,
    #[serde(default)]
    pub system_tailscale_logged_in: bool,
    #[serde(default)]
    pub auth_url: Option<String>,
    #[serde(default)]
    pub account_email: Option<String>,
    #[serde(default)]
    pub control_url: Option<String>,
    #[serde(default)]
    pub host_relay_active: bool,
    #[serde(default)]
    pub tun_active: bool,
    #[serde(default)]
    pub tun_adapter_name: Option<String>,
    #[serde(default)]
    pub tun_capable: bool,
    #[serde(default)]
    pub tun_blocked_reason: Option<String>,
    #[serde(default)]
    pub system_tailscale_service_running: bool,
    #[serde(default)]
    pub backend_state: Option<String>,
    #[serde(default)]
    pub needs_login: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PingResult {
    pub host_ip: String,
    pub reachable: bool,
    pub tailscale_rtt_ms: Option<f64>,
    pub connection_type: ConnectionType,
    pub relay: Option<String>,
    pub raw_output: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Ok,
    Warn,
    Error,
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCategory {
    Tailscale,
    Clash,
    Gpu,
    VirtualDisplay,
    HostIpc,
    Firewall,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticItem {
    pub id: String,
    pub category: DiagnosticCategory,
    pub title: String,
    pub summary: String,
    pub severity: DiagnosticSeverity,
    pub detail: String,
    pub copyable_snippet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuEncoderInfo {
    pub name: String,
    pub vendor: String,
    pub hevc_8bit: bool,
    pub hevc_10bit_hdr: bool,
    pub hevc_444: bool,
    pub av1_encode: bool,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightReport {
    pub checked_at: String,
    pub overall: DiagnosticSeverity,
    pub items: Vec<DiagnosticItem>,
    pub gpu_encoders: Vec<GpuEncoderInfo>,
    pub sudovda_status: String,
    pub clash_fake_ip_detected: bool,
    pub host_ipc_ready: bool,
    pub legacy_port_conflict: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityPresetId {
    #[serde(rename = "native_ultra")]
    NativeUltra,
    #[serde(rename = "office_1440p60")]
    Office1440p60,
    #[serde(rename = "smooth_1440p120")]
    Smooth1440p120,
    #[serde(rename = "esports_low_latency")]
    EsportsLowLatency,
    #[serde(rename = "ultra_4k60")]
    Ultra4k60,
    #[serde(rename = "saver_1080p")]
    Saver1080p,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorRangeMode {
    #[default]
    Limited,
    Full,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalDisplayProfile {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub dpi_scale_percent: u32,
    pub device_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    Hevc,
    H264,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowMode {
    Windowed,
    Borderless,
    Fullscreen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityPreset {
    pub id: QualityPresetId,
    pub name: String,
    pub tagline: String,
    pub description: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub codec: VideoCodec,
    pub hdr: bool,
    pub yuv444: bool,
    pub vsync: bool,
    pub frame_pacing: bool,
    pub window_mode: WindowMode,
    pub absolute_mouse: bool,
    pub capture_sys_keys: bool,
    #[serde(default)]
    pub color_range: ColorRangeMode,
    #[serde(default)]
    pub sharpness: u8,
    #[serde(default = "default_true")]
    pub low_latency_mode: bool,
    #[serde(default)]
    pub match_local_display: bool,
    #[serde(default)]
    pub show_perf_hud: bool,
    pub badges: Vec<String>,
    pub capability_note: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamLaunchOptions {
    pub host_ip: String,
    pub host_name: String,
    pub app_name: String,
    pub preset: QualityPresetId,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub codec: VideoCodec,
    pub hdr: bool,
    pub yuv444: bool,
    pub vsync: bool,
    pub frame_pacing: bool,
    pub window_mode: WindowMode,
    pub absolute_mouse: bool,
    pub capture_sys_keys: bool,
    #[serde(default)]
    pub color_range: ColorRangeMode,
    #[serde(default)]
    pub sharpness: u8,
    #[serde(default = "default_true")]
    pub low_latency_mode: bool,
    #[serde(default)]
    pub match_local_display: bool,
    #[serde(default)]
    pub show_perf_hud: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveSession {
    #[serde(default)]
    pub network_route: Option<ConnectionType>,
    pub session_id: String,
    pub host_ip: String,
    pub host_name: String,
    pub app_name: String,
    pub preset: QualityPresetId,
    pub started_at: String,
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub native_embedded: bool,
    #[serde(default)]
    pub bitrate_kbps: u32,
    #[serde(default)]
    pub transport_mode: String,
    #[serde(default)]
    pub color_range: ColorRangeMode,
    #[serde(default)]
    pub sharpness: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamTelemetrySnapshot {
    pub host_ip: String,
    pub host_name: String,
    pub live_fps: f32,
    pub rtt_ms: f32,
    pub host_processing_ms: f32,
    pub queue_ms: f32,
    pub decode_ms: f32,
    pub render_ms: f32,
    pub pending_frames: u32,
    pub received_bitrate_kbps: u32,
    pub frames_decoded: u64,
    pub frames_rendered: u64,
    pub frames_skipped_present: u64,
    pub frames_dropped: u64,
    pub rtp_packets_lost: u64,
    pub codec_label: String,
    pub color_range_full: bool,
    pub sharpness: u8,
    pub hardware_accelerated: bool,
    pub transport_mode: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostStreamTelemetrySnapshot {
    pub capture_fps: f32,
    pub encode_ms: f32,
    pub capture_ms: f32,
    pub bitrate_kbps: u32,
    pub encoder_name: String,
    pub is_hardware: bool,
    pub color_range_full: bool,
    pub frames_encoded: u64,
    pub frames_dropped: u64,
    pub idr_requests: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairingStage {
    Idle,
    WaitingHostConfirm,
    Paired,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingSession {
    pub host_ip: String,
    pub host_name: String,
    pub pin: Option<String>,
    pub client_cert_fingerprint: Option<String>,
    pub stage: PairingStage,
    pub message: String,
    pub granted_baseline: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPairRequest {
    pub request_id: String,
    pub client_name: String,
    pub client_ip: String,
    pub client_cert_fingerprint: String,
    pub pin_hint: Option<String>,
    pub requested_at: String,
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedHost {
    pub host_ip: String,
    pub host_name: String,
    pub cert_fingerprint: String,
    pub paired_at: String,
    pub role: AppRole,
    pub app_names: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPrivacyPolicyPatch {
    #[serde(default)]
    pub privacy_blackout_enabled: Option<bool>,
    #[serde(default)]
    pub ensure_only_display: Option<bool>,
    #[serde(default)]
    pub headless_mode: Option<bool>,
    #[serde(default)]
    pub strict_privacy_mode: Option<bool>,
    #[serde(default)]
    pub mute_host_audio: Option<bool>,
    #[serde(default)]
    pub mute_prefer_virtual_sink: Option<bool>,
    #[serde(default)]
    pub lock_on_disconnect: Option<bool>,
    #[serde(default)]
    pub lock_on_disconnect_delay_secs: Option<u32>,
    #[serde(default)]
    pub block_local_input: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveHostClient {
    pub client_ip: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub cert_fingerprint: String,
    #[serde(default)]
    pub origin_hosts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnifiedHostStatus {
    pub service_installed: bool,
    pub service_running: bool,
    pub ipc_connected: bool,
    pub pipe_name: String,
    pub run_mode: String,
    pub vda_status: String,
    pub vda_ok: bool,
    pub ensure_only_display: bool,
    pub headless_mode: bool,
    pub privacy_blackout_enabled: bool,
    pub privacy_mode_ready: bool,
    #[serde(default)]
    pub strict_privacy_mode: bool,
    #[serde(default)]
    pub mute_host_audio: bool,
    #[serde(default = "default_true")]
    pub mute_prefer_virtual_sink: bool,
    #[serde(default)]
    pub lock_on_disconnect: bool,
    #[serde(default)]
    pub lock_on_disconnect_delay_secs: u32,
    #[serde(default)]
    pub block_local_input: bool,
    #[serde(default)]
    pub local_input_blocked_active: bool,
    #[serde(default)]
    pub virtual_audio_detected: bool,
    #[serde(default)]
    pub virtual_audio_name: Option<String>,
    #[serde(default = "default_audio_privacy_mode")]
    pub audio_privacy_active_mode: String,
    #[serde(default = "default_true")]
    pub client_audio_preserved: bool,
    #[serde(default = "default_true")]
    pub auto_pair_same_tailnet: bool,
    pub active_client_count: u32,
    #[serde(default)]
    pub active_client: Option<ActiveHostClient>,
    pub paired_clients: Vec<PairedHost>,
    pub pending_pair_requests: Vec<PendingPairRequest>,
    pub listen_port: u16,
    pub legacy_conflict: Option<String>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub stream_telemetry: Option<HostStreamTelemetrySnapshot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogComponent {
    App,
    Client,
    Host,
    Vda,
    Network,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedLogEntry {
    pub id: u64,
    pub timestamp: String,
    pub level: LogLevel,
    pub component: LogComponent,
    pub source: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedLogExport {
    pub exported_at: String,
    pub log_path: String,
    pub entry_count: usize,
    pub redacted_count: usize,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePresetOverride {
    pub preset: QualityPresetId,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub fps: Option<u32>,
    #[serde(default)]
    pub bitrate_kbps: Option<u32>,
    #[serde(default)]
    pub codec: Option<VideoCodec>,
    #[serde(default)]
    pub hdr: Option<bool>,
    #[serde(default)]
    pub yuv444: Option<bool>,
    #[serde(default)]
    pub vsync: Option<bool>,
    #[serde(default)]
    pub frame_pacing: Option<bool>,
    #[serde(default)]
    pub window_mode: Option<WindowMode>,
    #[serde(default)]
    pub absolute_mouse: Option<bool>,
    #[serde(default)]
    pub capture_sys_keys: Option<bool>,
    #[serde(default)]
    pub color_range: Option<ColorRangeMode>,
    #[serde(default)]
    pub sharpness: Option<u8>,
    #[serde(default)]
    pub low_latency_mode: Option<bool>,
    #[serde(default)]
    pub match_local_display: Option<bool>,
    #[serde(default)]
    pub show_perf_hud: Option<bool>,
}

fn default_true() -> bool {
    true
}

fn default_audio_privacy_mode() -> String {
    "off".to_string()
}

fn default_role_host() -> AppRole {
    AppRole::Host
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    pub version: u32,
    #[serde(default = "default_role_host")]
    pub role: AppRole,
    #[serde(default = "default_true")]
    pub allow_remote_control: bool,
    pub minimize_to_tray_on_close: bool,
    pub autostart_minimized: bool,
    pub host_ensure_only_display: bool,
    pub host_headless_mode: bool,
    pub host_privacy_blackout: bool,
    #[serde(default)]
    pub host_strict_privacy_mode: bool,
    #[serde(default)]
    pub host_mute_audio: bool,
    #[serde(default = "default_true")]
    pub host_mute_prefer_virtual_sink: bool,
    #[serde(default)]
    pub host_lock_on_disconnect: bool,
    #[serde(default)]
    pub host_lock_on_disconnect_delay_secs: u32,
    #[serde(default)]
    pub host_block_local_input: bool,
    #[serde(default = "default_true")]
    pub auto_pair_same_tailnet: bool,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub include_prerelease: bool,
    #[serde(default)]
    pub ignored_update_version: Option<String>,
    #[serde(default)]
    pub update_channel_url: Option<String>,
    #[serde(default)]
    pub update_github_token: Option<String>,
    #[serde(default)]
    pub network_provider: NetworkProviderMode,
    #[serde(default)]
    pub embedded_tun_mode: bool,
    #[serde(default)]
    pub headscale_control_url: Option<String>,
    #[serde(default)]
    pub manual_lan_peers: Vec<ManualLanPeer>,
    pub host_listen_port: u16,
    pub client_cert_path: Option<String>,
    pub client_key_path: Option<String>,
    pub paired_hosts: Vec<PairedHost>,
    pub device_presets: HashMap<String, DevicePresetOverride>,
    pub recent_hosts: Vec<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: 1,
            role: AppRole::Host,
            allow_remote_control: true,
            minimize_to_tray_on_close: true,
            autostart_minimized: false,
            host_ensure_only_display: true,
            host_headless_mode: true,
            host_privacy_blackout: false,
            host_strict_privacy_mode: false,
            host_mute_audio: false,
            host_mute_prefer_virtual_sink: true,
            host_lock_on_disconnect: false,
            host_lock_on_disconnect_delay_secs: 0,
            host_block_local_input: false,
            auto_pair_same_tailnet: true,
            auto_check_updates: true,
            include_prerelease: false,
            ignored_update_version: None,
            update_channel_url: None,
            update_github_token: None,
            network_provider: NetworkProviderMode::Auto,
            embedded_tun_mode: false,
            headscale_control_url: None,
            manual_lan_peers: Vec::new(),
            host_listen_port: 47989,
            client_cert_path: None,
            client_key_path: None,
            paired_hosts: Vec::new(),
            device_presets: HashMap::new(),
            recent_hosts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutItem {
    pub keys: String,
    pub action: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePowerResult {
    pub host_ip: String,
    pub action: String,
    pub accepted: bool,
    pub delay_secs: u32,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppVersionInfo {
    pub product_name: String,
    pub version: String,
    pub tag: String,
    pub platform: String,
    pub arch: String,
    pub repository: String,
    pub releases_url: String,
    pub install_mode: String,
    pub build_profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub latest_tag: String,
    pub update_available: bool,
    pub is_prerelease: bool,
    pub published_at: Option<String>,
    pub release_name: Option<String>,
    pub release_notes: String,
    pub release_url: String,
    pub installer_name: Option<String>,
    pub download_url: Option<String>,
    pub asset_api_url: Option<String>,
    pub expected_sha256: Option<String>,
    pub file_size: Option<u64>,
    pub checked_at: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateDownloadProgress {
    pub version: String,
    pub stage: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<f64>,
    pub speed_bps: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadedUpdateInfo {
    pub version: String,
    pub installer_name: String,
    pub installer_path: String,
    pub file_size: u64,
    pub sha256: String,
    pub sha256_verified: bool,
    pub reused_cached: bool,
}
