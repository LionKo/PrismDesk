export type AppRole = "client" | "host";

export type NetworkProviderMode =
  | "auto"
  | "embedded_tsnet"
  | "system_tailscale"
  | "headscale"
  | "direct_lan";

export interface ManualLanPeer {
  id: string;
  hostname: string;
  ip: string;
  notes: string | null;
}

export interface NetworkStartLoginRequest {
  provider: NetworkProviderMode;
  control_url?: string | null;
  auth_key?: string | null;
  open_browser?: boolean;
}

export interface NetworkStartLoginResult {
  provider: NetworkProviderMode;
  already_logged_in: boolean;
  auth_url: string | null;
  backend_state: string;
  message: string;
}

export type ConnectionType = "direct" | "peer_relay" | "derp" | "unknown";

export interface TailscalePeer {
  id: string;
  hostname: string;
  dns_name: string;
  tailscale_ip: string;
  os: string;
  online: boolean;
  active?: boolean;
  connection_type: ConnectionType;
  relay: string | null;
  tailscale_rtt_ms: number | null;
  is_self: boolean;
  taildrop_capable: boolean;
  paired: boolean;
  last_seen: string | null;
}

export interface TailscaleStatus {
  installed: boolean;
  running: boolean;
  logged_in: boolean;
  needs_approval: boolean;
  unattended_enabled: boolean | null;
  tailnet_name: string | null;
  self_node: TailscalePeer | null;
  peers: TailscalePeer[];
  error: string | null;
  active_provider?: NetworkProviderMode;
  configured_provider?: NetworkProviderMode;
  embedded_available?: boolean;
  embedded_running?: boolean;
  system_tailscale_installed?: boolean;
  system_tailscale_logged_in?: boolean;
  auth_url?: string | null;
  account_email?: string | null;
  control_url?: string | null;
  host_relay_active?: boolean;
  tun_active?: boolean;
  tun_adapter_name?: string | null;
  tun_capable?: boolean;
  tun_blocked_reason?: string | null;
  system_tailscale_service_running?: boolean;
  backend_state?: string | null;
  needs_login?: boolean;
}

export interface PingResult {
  host_ip: string;
  reachable: boolean;
  tailscale_rtt_ms: number | null;
  connection_type: ConnectionType;
  relay: string | null;
  raw_output: string;
  error: string | null;
}

export type DiagnosticSeverity = "ok" | "warn" | "error" | "info";

export type DiagnosticCategory =
  | "tailscale"
  | "clash"
  | "gpu"
  | "virtual_display"
  | "host_ipc"
  | "firewall";

export interface DiagnosticItem {
  id: string;
  category: DiagnosticCategory;
  title: string;
  summary: string;
  severity: DiagnosticSeverity;
  detail: string;
  copyable_snippet: string | null;
}

export interface GpuEncoderInfo {
  name: string;
  vendor: string;
  hevc_8bit: boolean;
  hevc_10bit_hdr: boolean;
  hevc_444: boolean;
  av1_encode: boolean;
  notes: string;
}

export interface PreflightReport {
  checked_at: string;
  overall: DiagnosticSeverity;
  items: DiagnosticItem[];
  gpu_encoders: GpuEncoderInfo[];
  sudovda_status: string;
  clash_fake_ip_detected: boolean;
  host_ipc_ready: boolean;
  legacy_port_conflict: boolean;
}

export type QualityPresetId =
  | "native_ultra"
  | "office_1440p60"
  | "smooth_1440p120"
  | "esports_low_latency"
  | "ultra_4k60"
  | "saver_1080p";

export type VideoCodec = "hevc" | "h264";

export type WindowMode = "windowed" | "borderless" | "fullscreen";

export type ColorRangeMode = "limited" | "full";

export interface LocalDisplayProfile {
  width: number;
  height: number;
  refresh_hz: number;
  dpi_scale_percent: number;
  device_name: string;
}

export interface QualityPreset {
  id: QualityPresetId;
  name: string;
  tagline: string;
  description: string;
  width: number;
  height: number;
  fps: number;
  bitrate_kbps: number;
  codec: VideoCodec;
  hdr: boolean;
  yuv444: boolean;
  vsync: boolean;
  frame_pacing: boolean;
  window_mode: WindowMode;
  absolute_mouse: boolean;
  capture_sys_keys: boolean;
  color_range: ColorRangeMode;
  sharpness: number;
  low_latency_mode: boolean;
  match_local_display: boolean;
  show_perf_hud: boolean;
  badges: string[];
  capability_note: string;
  is_default: boolean;
}

export interface StreamLaunchOptions {
  host_ip: string;
  host_name: string;
  app_name: string;
  preset: QualityPresetId;
  width: number;
  height: number;
  fps: number;
  bitrate_kbps: number;
  codec: VideoCodec;
  hdr: boolean;
  yuv444: boolean;
  vsync: boolean;
  frame_pacing: boolean;
  window_mode: WindowMode;
  absolute_mouse: boolean;
  capture_sys_keys: boolean;
  color_range: ColorRangeMode;
  sharpness: number;
  low_latency_mode: boolean;
  match_local_display: boolean;
  show_perf_hud: boolean;
}

export interface ActiveSession {
  network_route?: ConnectionType | null;
  session_id: string;
  host_ip: string;
  host_name: string;
  app_name: string;
  preset: QualityPresetId;
  started_at: string;
  codec: VideoCodec;
  width: number;
  height: number;
  fps: number;
  native_embedded: boolean;
  bitrate_kbps?: number;
  transport_mode?: string;
  color_range?: ColorRangeMode;
  sharpness?: number;
}

export interface StreamTelemetrySnapshot {
  host_ip: string;
  host_name: string;
  live_fps: number;
  rtt_ms: number;
  host_processing_ms: number;
  queue_ms: number;
  decode_ms: number;
  render_ms: number;
  pending_frames: number;
  received_bitrate_kbps: number;
  frames_decoded: number;
  frames_rendered: number;
  frames_skipped_present: number;
  frames_dropped: number;
  rtp_packets_lost: number;
  codec_label: string;
  color_range_full: boolean;
  sharpness: number;
  hardware_accelerated: boolean;
  transport_mode: string;
}

export interface HostStreamTelemetrySnapshot {
  capture_fps: number;
  encode_ms: number;
  capture_ms: number;
  bitrate_kbps: number;
  encoder_name: string;
  is_hardware: boolean;
  color_range_full: boolean;
  frames_encoded: number;
  frames_dropped: number;
  idr_requests: number;
}

export type PairingStage =
  | "idle"
  | "waiting_host_confirm"
  | "paired"
  | "failed";

export interface PairingSession {
  host_ip: string;
  host_name: string;
  pin: string | null;
  client_cert_fingerprint: string | null;
  stage: PairingStage;
  message: string;
  granted_baseline: string[];
}

export interface PendingPairRequest {
  request_id: string;
  client_name: string;
  client_ip: string;
  client_cert_fingerprint: string;
  pin_hint: string | null;
  requested_at: string;
  expires_at: string | null;
}

export interface PairedHost {
  host_ip: string;
  host_name: string;
  cert_fingerprint: string;
  paired_at: string;
  role: AppRole;
  app_names: string[];
}

export type HostAudioPrivacyMode = "off" | "virtual_sink" | "endpoint_mute";

export interface HostPrivacyPolicyPatch {
  privacy_blackout_enabled?: boolean;
  ensure_only_display?: boolean;
  headless_mode?: boolean;
  strict_privacy_mode?: boolean;
  mute_host_audio?: boolean;
  mute_prefer_virtual_sink?: boolean;
  lock_on_disconnect?: boolean;
  lock_on_disconnect_delay_secs?: number;
  block_local_input?: boolean;
}

export interface ActiveHostClient {
  client_ip: string;
  device_name: string;
  cert_fingerprint: string;
  origin_hosts: string[];
}

export interface UnifiedHostStatus {
  service_installed: boolean;
  service_running: boolean;
  ipc_connected: boolean;
  pipe_name: string;
  run_mode: string;
  vda_status: string;
  vda_ok: boolean;
  ensure_only_display: boolean;
  headless_mode: boolean;
  privacy_blackout_enabled: boolean;
  privacy_mode_ready: boolean;
  strict_privacy_mode: boolean;
  mute_host_audio: boolean;
  mute_prefer_virtual_sink: boolean;
  lock_on_disconnect: boolean;
  lock_on_disconnect_delay_secs: number;
  block_local_input: boolean;
  local_input_blocked_active: boolean;
  virtual_audio_detected: boolean;
  virtual_audio_name: string | null;
  audio_privacy_active_mode: HostAudioPrivacyMode;
  client_audio_preserved: boolean;
  auto_pair_same_tailnet: boolean;
  active_client_count: number;
  active_client?: ActiveHostClient | null;
  paired_clients: PairedHost[];
  pending_pair_requests: PendingPairRequest[];
  listen_port: number;
  legacy_conflict: string | null;
  last_error: string | null;
  stream_telemetry?: HostStreamTelemetrySnapshot | null;
}

export type LogComponent = "app" | "client" | "host" | "vda" | "network";

export type LogLevel = "trace" | "debug" | "info" | "warn" | "error";

export interface UnifiedLogEntry {
  id: number;
  timestamp: string;
  level: LogLevel;
  component: LogComponent;
  source: string;
  message: string;
}

export interface UnifiedLogExport {
  exported_at: string;
  log_path: string;
  entry_count: number;
  redacted_count: number;
  content: string;
}

export interface DevicePresetOverride {
  preset: QualityPresetId;
  width?: number | null;
  height?: number | null;
  fps?: number | null;
  bitrate_kbps: number | null;
  codec: VideoCodec | null;
  hdr: boolean | null;
  yuv444: boolean | null;
  vsync: boolean | null;
  frame_pacing: boolean | null;
  window_mode: WindowMode | null;
  absolute_mouse: boolean | null;
  capture_sys_keys: boolean | null;
  color_range?: ColorRangeMode | null;
  sharpness?: number | null;
  low_latency_mode?: boolean | null;
  match_local_display?: boolean | null;
  show_perf_hud?: boolean | null;
}

export interface AppConfig {
  version: number;
  role: AppRole;
  allow_remote_control: boolean;
  minimize_to_tray_on_close: boolean;
  autostart_minimized: boolean;
  host_ensure_only_display: boolean;
  host_headless_mode: boolean;
  host_privacy_blackout: boolean;
  host_strict_privacy_mode: boolean;
  host_mute_audio: boolean;
  host_mute_prefer_virtual_sink: boolean;
  host_lock_on_disconnect: boolean;
  host_lock_on_disconnect_delay_secs: number;
  host_block_local_input: boolean;
  auto_pair_same_tailnet: boolean;
  auto_check_updates: boolean;
  include_prerelease: boolean;
  ignored_update_version: string | null;
  update_channel_url: string | null;
  update_github_token: string | null;
  network_provider?: NetworkProviderMode;
  embedded_tun_mode?: boolean;
  headscale_control_url?: string | null;
  manual_lan_peers?: ManualLanPeer[];
  host_listen_port: number;
  client_cert_path: string | null;
  client_key_path: string | null;
  paired_hosts: PairedHost[];
  device_presets: Record<string, DevicePresetOverride>;
  recent_hosts: string[];
}

export interface ShortcutItem {
  keys: string;
  action: string;
  description: string;
}

export type RemotePowerActionType =
  | "shutdown"
  | "reboot"
  | "lock"
  | "cancel_shutdown";

export interface RemotePowerResult {
  host_ip: string;
  action: RemotePowerActionType;
  accepted: boolean;
  delay_secs: number;
  message: string;
}

export interface PeerWallpaperResult {
  host_ip: string;
  etag: string;
  not_modified: boolean;
  data_url: string | null;
}

export interface AppVersionInfo {
  product_name: string;
  version: string;
  tag: string;
  platform: string;
  arch: string;
  repository: string;
  releases_url: string;
  install_mode: "installed" | "portable" | string;
  build_profile: string;
}

export interface UpdateCheckResult {
  current_version: string;
  latest_version: string;
  latest_tag: string;
  update_available: boolean;
  is_prerelease: boolean;
  published_at: string | null;
  release_name: string | null;
  release_notes: string;
  release_url: string;
  installer_name: string | null;
  download_url: string | null;
  asset_api_url: string | null;
  expected_sha256: string | null;
  file_size: number | null;
  checked_at: string;
  source: string;
}

export interface UpdateDownloadProgress {
  version: string;
  stage: "downloading" | "verifying" | "ready" | string;
  downloaded_bytes: number;
  total_bytes: number | null;
  percent: number | null;
  speed_bps: number;
}

export interface DownloadedUpdateInfo {
  version: string;
  installer_name: string;
  installer_path: string;
  file_size: number;
  sha256: string;
  sha256_verified: boolean;
  reused_cached: boolean;
}
