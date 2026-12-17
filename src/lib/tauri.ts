import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  ActiveSession,
  AppConfig,
  AppVersionInfo,
  DownloadedUpdateInfo,
  HostAudioPrivacyMode,
  HostPrivacyPolicyPatch,
  LocalDisplayProfile,
  LogComponent,
  ManualLanPeer,
  NetworkProviderMode,
  NetworkStartLoginRequest,
  NetworkStartLoginResult,
  PairedHost,
  PairingSession,
  PeerWallpaperResult,
  PendingPairRequest,
  PingResult,
  PreflightReport,
  QualityPreset,
  RemotePowerActionType,
  RemotePowerResult,
  ShortcutItem,
  StreamLaunchOptions,
  StreamTelemetrySnapshot,
  TailscalePeer,
  TailscaleStatus,
  UnifiedHostStatus,
  UnifiedLogEntry,
  UnifiedLogExport,
  UpdateCheckResult,
  UpdateDownloadProgress,
} from "../types/prismdesk";

declare global {
  interface Window {
    __TAURI_INTERNALS__?: unknown;
  }
}

export function isTauriRuntime(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.__TAURI_INTERNALS__ !== "undefined"
  );
}

/** Normalizes a peer hostname (e.g. `pd-readytowork.tail123.ts.net.` or `prismdesk-readytowork`) for reverse-loop matching. */
export function normalizePeerHostname(raw: string): string | null {
  const trimmed = raw.trim().replace(/\.+$/, "");
  if (!trimmed) return null;
  const unbracketed =
    trimmed.startsWith("[") && trimmed.endsWith("]")
      ? trimmed.slice(1, -1)
      : trimmed;
  if (/^\d{1,3}(\.\d{1,3}){3}$/.test(unbracketed) || unbracketed.includes(":")) {
    return null;
  }
  const short = trimmed.split(".")[0]?.trim().toLowerCase() ?? "";
  if (!short) return null;
  let stripped = short;
  if (short.startsWith("prismdesk-") && short.length > "prismdesk-".length) {
    stripped = short.slice("prismdesk-".length);
  } else if (short.startsWith("pd-") && short.length > "pd-".length) {
    stripped = short.slice("pd-".length);
  }
  if (
    !stripped ||
    stripped === "localhost" ||
    stripped === "client" ||
    stripped === "host" ||
    stripped === "desktop" ||
    stripped === "unknown" ||
    short === "prismdesk-client" ||
    short === "prismdesk-host" ||
    short === "pd-client" ||
    short === "pd-host" ||
    short.startsWith("moonlight-") ||
    short.startsWith("peer-")
  ) {
    return null;
  }
  return stripped;
}

/** Returns true when `peer` is the active remote controller currently controlling this PC. */
export function isPeerControllingThisHost(
  peer: TailscalePeer,
  hostStatus: UnifiedHostStatus | null
): boolean {
  if (!hostStatus || hostStatus.active_client_count <= 0) return false;
  const active = hostStatus.active_client;
  if (!active) return false;
  const peerIp = peer.tailscale_ip.trim().toLowerCase();
  const activeIp = active.client_ip.trim().toLowerCase();
  if (
    peerIp &&
    activeIp &&
    activeIp !== "127.0.0.1" &&
    activeIp !== "::1" &&
    peerIp === activeIp
  ) {
    return true;
  }
  const activeNorm = normalizePeerHostname(active.device_name);
  if (!activeNorm) return false;
  const peerHostNorm = normalizePeerHostname(peer.hostname);
  const peerDnsNorm = normalizePeerHostname(peer.dns_name);
  return peerHostNorm === activeNorm || peerDnsNorm === activeNorm;
}

const DEMO_CLASH_SNIPPET = `# Clash Verge / Mihomo 只读修复参考片段（PrismDesk 绝不自动修改您的配置）
tun:
  route-exclude-address:
    - 100.64.0.0/10
    - fd7a:115c:a1e0::/48

dns:
  fake-ip-filter:
    - "+.ts.net"
    - "100.64.0.0/10"

rules:
  - PROCESS-NAME,tailscale.exe,DIRECT
  - PROCESS-NAME,tailscaled.exe,DIRECT
  - PROCESS-NAME,PrismDeskService.exe,DIRECT
  - PROCESS-NAME,prismdesk-net.exe,DIRECT
  - IP-CIDR,100.64.0.0/10,DIRECT,no-resolve
  - IP-CIDR6,fd7a:115c:a1e0::/48,DIRECT,no-resolve`;

const DEMO_PRESETS: QualityPreset[] = [
  {
    id: "native_ultra",
    name: "原画 1:1 匹配本机",
    tagline: "自动匹配本机 2560×1440 @120Hz · 全范围色彩 + 锐化 · 默认推荐",
    description:
      "自动同步本机物理分辨率与刷新率，启用 HEVC 8-bit 全范围色彩 (BT.709 Full) + 轻度 CAS 文字锐化，点对点零模糊。",
    width: 2560,
    height: 1440,
    fps: 120,
    bitrate_kbps: 73000,
    codec: "hevc",
    hdr: false,
    yuv444: false,
    vsync: false,
    frame_pacing: false,
    window_mode: "borderless",
    absolute_mouse: true,
    capture_sys_keys: false,
    color_range: "full",
    sharpness: 20,
    low_latency_mode: true,
    match_local_display: true,
    show_perf_hud: false,
    badges: ["默认原画", "2560×1440 120Hz", "Full 色彩 · 零缓冲"],
    capability_note:
      "自动匹配本机显示器点对点分辨率与高刷；当前宿主支持 HEVC 8-bit / H.264 硬编（YUV 4:4:4 与 AV1 宿主硬编尚未开放）。",
    is_default: true,
  },
  {
    id: "office_1440p60",
    name: "办公极清 2K 60fps",
    tagline: "固定 2560×1440 · 代码/文档锐利文字",
    description:
      "2560×1440 @ 60fps · 45 Mbps HEVC 8-bit (BT.709 Full) · CAS 锐度 25% 强化代码与小字边缘，默认无边框全屏。",
    width: 2560,
    height: 1440,
    fps: 60,
    bitrate_kbps: 45000,
    codec: "hevc",
    hdr: false,
    yuv444: false,
    vsync: false,
    frame_pacing: false,
    window_mode: "borderless",
    absolute_mouse: true,
    capture_sys_keys: false,
    color_range: "full",
    sharpness: 25,
    low_latency_mode: true,
    match_local_display: false,
    show_perf_hud: false,
    badges: ["2K 锐利文字", "45 Mbps HEVC", "BT.709 Full"],
    capability_note:
      "SDR 模式默认 HEVC 8-bit 4:2:0 + Full 色彩；开启 HDR 后协商 HEVC Main10 (10-bit)。",
    is_default: false,
  },
  {
    id: "smooth_1440p120",
    name: "丝滑高刷 2K 120fps",
    tagline: "120Hz 高刷桌面 / 顺滑滚动与拖拽",
    description:
      "2560×1440 @ 120fps · 75 Mbps HEVC 8-bit，配合直连链路与 ALLOW_TEARING 零缓冲呈现实现极低延迟。",
    width: 2560,
    height: 1440,
    fps: 120,
    bitrate_kbps: 75000,
    codec: "hevc",
    hdr: false,
    yuv444: false,
    vsync: false,
    frame_pacing: false,
    window_mode: "borderless",
    absolute_mouse: true,
    capture_sys_keys: false,
    color_range: "full",
    sharpness: 20,
    low_latency_mode: true,
    match_local_display: false,
    show_perf_hud: false,
    badges: ["120Hz 高刷", "75 Mbps", "极速低延迟"],
    capability_note:
      "仅在 Direct 直连且控制端显示器 ≥120Hz 时推荐；双端硬编硬解保持 0 队列低延迟。",
    is_default: false,
  },
  {
    id: "esports_low_latency",
    name: "极速电竞 144fps",
    tagline: "144Hz 极限低延迟 · 零缓冲直出",
    description:
      "2560×1440 @ 144fps · 90 Mbps HEVC 8-bit · 关闭 V-Sync 与帧平滑，最小化端到端操作延迟。",
    width: 2560,
    height: 1440,
    fps: 144,
    bitrate_kbps: 90000,
    codec: "hevc",
    hdr: false,
    yuv444: false,
    vsync: false,
    frame_pacing: false,
    window_mode: "borderless",
    absolute_mouse: true,
    capture_sys_keys: false,
    color_range: "full",
    sharpness: 15,
    low_latency_mode: true,
    match_local_display: false,
    show_perf_hud: false,
    badges: ["144Hz 极速", "90 Mbps", "零队列直出"],
    capability_note:
      "需 Direct 直连与 144Hz 显示器；若中转链路丢包严重，请切回「省流 1080p」。",
    is_default: false,
  },
  {
    id: "ultra_4k60",
    name: "4K 超清原画 60fps",
    tagline: "3840×2160 · 设计审图 / 4K 大屏原画",
    description:
      "3840×2160 @ 60fps · 100 Mbps HEVC 8-bit (BT.709 Full) · 高码率保留 4K 画面细节与细腻渐变。",
    width: 3840,
    height: 2160,
    fps: 60,
    bitrate_kbps: 100000,
    codec: "hevc",
    hdr: false,
    yuv444: false,
    vsync: false,
    frame_pacing: false,
    window_mode: "borderless",
    absolute_mouse: true,
    capture_sys_keys: false,
    color_range: "full",
    sharpness: 20,
    low_latency_mode: true,
    match_local_display: false,
    show_perf_hud: false,
    badges: ["4K 原画", "100 Mbps", "BT.709 Full"],
    capability_note:
      "推荐千兆局域网或高速 Direct 直连（上行带宽 ≥ 100 Mbps）；高级设置最高支持 150 Mbps。",
    is_default: false,
  },
  {
    id: "saver_1080p",
    name: "省流稳连 1080p",
    tagline: "弱网 / 移动热点 / DERP 中继保底",
    description:
      "1920×1080 @ 60fps · 16 Mbps HEVC 8-bit · 在外出热点或 DERP 中继环境下优先保证低延迟与稳定不卡顿。",
    width: 1920,
    height: 1080,
    fps: 60,
    bitrate_kbps: 16000,
    codec: "hevc",
    hdr: false,
    yuv444: false,
    vsync: false,
    frame_pacing: false,
    window_mode: "windowed",
    absolute_mouse: true,
    capture_sys_keys: false,
    color_range: "limited",
    sharpness: 15,
    low_latency_mode: true,
    match_local_display: false,
    show_perf_hud: false,
    badges: ["省流稳连", "16 Mbps", "中继友好"],
    capability_note:
      "弱网环境下可在高级参数中进一步下调码率至 6–10 Mbps，或切换 H.264 兼容性模式。",
    is_default: false,
  },
];

const DEMO_SHORTCUTS: ShortcutItem[] = [
  {
    keys: "Ctrl + Alt + Shift + Q",
    action: "安全断开本地会话（保留远端桌面）",
    description:
      "调用内置引擎本地断连并关闭串流窗口，不会结束被控端正在运行的任何应用。",
  },
  {
    keys: "Ctrl + Alt + Shift + X",
    action: "切换窗口 / 无边框全屏",
    description: "在独立窗口与无边框全屏之间瞬时切换，原生串流窗口即时生效。",
  },
  {
    keys: "Ctrl + Alt + Shift + K",
    action: "切换系统键捕获 (Alt+Tab / Win)",
    description:
      "默认关闭，确保本地切窗顺手；开启后可将 Alt+Tab 与 Win 键发送至远端主机（也可在顶部状态栏右键菜单切换）。",
  },
  {
    keys: "Ctrl + Alt + Shift + P",
    action: "远程隐私防窥开关（黑屏 / 静音 / 键鼠锁定）",
    description:
      "一键切换远端物理屏防窥黑屏、被控端静音与本地键鼠输入拦截；物理端可随时按 Ctrl+Alt+Esc 或 Ctrl+Alt+Del 紧急解锁。",
  },
  {
    keys: "Ctrl + Alt + Shift + D",
    action: "切换实时性能监控 HUD",
    description:
      "在顶部悬浮条实时显示 RTT / 解码耗时 / 帧率 / 码率 / 队列深度，便于验证低延迟与流畅度。",
  },
  {
    keys: "Ctrl + Alt + Shift + N",
    action: "快速切换下一块显示器",
    description:
      "在远端物理屏与虚拟屏之间循环切换；也支持 Ctrl+Alt+Shift+1~4 直接跳转，或在顶部 HUD 栏一键点击切换。",
  },
];

const DEMO_TAILSCALE_STATUS: TailscaleStatus = {
  installed: true,
  running: true,
  logged_in: true,
  needs_approval: false,
  unattended_enabled: true,
  tailnet_name: "example.ts.net",
  self_node: {
    id: "self-desktop-a",
    hostname: "Desktop-A",
    dns_name: "desktop-a.example.ts.net.",
    tailscale_ip: "100.64.0.10",
    os: "windows",
    online: true,
    connection_type: "direct",
    relay: "sin",
    tailscale_rtt_ms: 0.4,
    is_self: true,
    taildrop_capable: false,
    paired: true,
    last_seen: null,
  },
  peers: [
    {
      id: "peer-workstation-b",
      hostname: "Workstation-B",
      dns_name: "workstation-b.example.ts.net.",
      tailscale_ip: "100.64.0.20",
      os: "windows",
      online: true,
      connection_type: "direct",
      relay: "sin",
      tailscale_rtt_ms: 5.1,
      is_self: false,
      taildrop_capable: true,
      paired: true,
      last_seen: null,
    },
    {
      id: "peer-laptop-c",
      hostname: "Laptop-C",
      dns_name: "laptop-c.example.ts.net.",
      tailscale_ip: "100.64.0.30",
      os: "windows",
      online: true,
      connection_type: "derp",
      relay: "tok",
      tailscale_rtt_ms: 47.8,
      is_self: false,
      taildrop_capable: true,
      paired: false,
      last_seen: null,
    },
    {
      id: "peer-mac-d",
      hostname: "MacBook-Demo",
      dns_name: "macbook-demo.example.ts.net.",
      tailscale_ip: "100.64.0.40",
      os: "macOS",
      online: false,
      connection_type: "unknown",
      relay: null,
      tailscale_rtt_ms: null,
      is_self: false,
      taildrop_capable: false,
      paired: false,
      last_seen: "2026-12-07T12:15:00Z",
    },
  ],
  error: null,
  active_provider: "embedded_tsnet",
  configured_provider: "auto",
  embedded_available: true,
  embedded_running: true,
  system_tailscale_installed: true,
  system_tailscale_logged_in: true,
  auth_url: null,
  account_email: "demo@example.com",
  control_url: null,
  host_relay_active: true,
  tun_active: false,
  tun_adapter_name: null,
  tun_capable: true,
  tun_blocked_reason: null,
  system_tailscale_service_running: false,
  backend_state: "Running",
  needs_login: false,
};

let demoActiveSessions: ActiveSession[] = [];
let demoActivePairing: PairingSession | null = null;
let demoPairedHosts: PairedHost[] = [
  {
    host_ip: "100.64.0.20",
    host_name: "Workstation-B",
    cert_fingerprint: "SHA256:9F:3A:7C:12:E4:8B:60:4D:11:A9:5E:2C:81:7F:03:B6",
    paired_at: "2026-12-07T10:20:00Z",
    role: "host",
    app_names: ["Desktop"],
  },
];
let demoPendingPairs: PendingPairRequest[] = [
  {
    request_id: "pair-req-demo-01",
    client_name: "Laptop-C",
    client_ip: "100.64.0.30",
    client_cert_fingerprint: "SHA256:4B:19:C8:5D:0E:72:A1:33:F6:90:24:BC:7E:51:D8:0A",
    pin_hint: "4829",
    requested_at: "2026-12-07T15:18:00Z",
    expires_at: "2026-12-07T15:23:00Z",
  },
];
let demoHostRunning = true;
let demoPrivacyBlackout = false;
let demoAutoPairSameTailnet = true;
const demoVirtualAudioDetected = true;
const demoVirtualAudioName: string | null = "Steam Streaming Speakers";
let demoAppConfig: AppConfig = {
  version: 1,
  role: "host",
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
  ignored_update_version: null,
  update_channel_url: null,
  update_github_token: null,
  network_provider: "auto",
  embedded_tun_mode: false,
  headscale_control_url: null,
  manual_lan_peers: [],
  host_listen_port: 47989,
  client_cert_path: "%LOCALAPPDATA%\\PrismDesk\\certs\\client.pem",
  client_key_path: "%LOCALAPPDATA%\\PrismDesk\\certs\\client.key",
  paired_hosts: [...demoPairedHosts],
  device_presets: {},
  recent_hosts: ["100.64.0.20"],
};
let demoLogSeq = 6;
let demoLogs: UnifiedLogEntry[] = [
  {
    id: 1,
    timestamp: "2026-12-07T15:10:01Z",
    level: "info",
    component: "app",
    source: "prismdesk::config",
    message: "已加载统一配置 %LOCALAPPDATA%\\PrismDesk\\prismdesk.json（托盘常驻已启用）",
  },
  {
    id: 2,
    timestamp: "2026-12-07T15:10:02Z",
    level: "info",
    component: "network",
    source: "prismdesk::tailscale",
    message: "系统级 Tailscale 已就绪：Desktop-A (100.64.0.10)，tailnet=example.ts.net",
  },
  {
    id: 3,
    timestamp: "2026-12-07T15:10:03Z",
    level: "info",
    component: "host",
    source: "prismdesk-service::ipc",
    message: "本地命名管道 \\\\.\\pipe\\PrismDeskHostIPC 已连接（ACL 已锁定本机用户/SYSTEM）",
  },
  {
    id: 4,
    timestamp: "2026-12-07T15:10:04Z",
    level: "info",
    component: "vda",
    source: "prismdesk-service::vda",
    message: "虚拟显示器 SudoMaker Virtual Display Adapter 状态 OK（ensure_only_display + headless_mode）",
  },
  {
    id: 5,
    timestamp: "2026-12-07T15:12:18Z",
    level: "info",
    component: "client",
    source: "prismdesk-client::decoder",
    message: "D3D11 + Media Foundation 硬件解码器就绪（HEVC 8-bit SDR / H.264）",
  },
  {
    id: 6,
    timestamp: "2026-12-07T15:18:00Z",
    level: "warn",
    component: "host",
    source: "prismdesk-service::nvhttp",
    message: "收到来自 Laptop-C (100.64.0.30) 的配对请求，等待应用内人工确认",
  },
];

function pushDemoLog(
  level: UnifiedLogEntry["level"],
  component: LogComponent,
  source: string,
  message: string
): void {
  demoLogSeq += 1;
  demoLogs.push({
    id: demoLogSeq,
    timestamp: new Date().toISOString(),
    level,
    component,
    source,
    message,
  });
}

function demoDelay(ms = 160): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

// ============================================================================
// Tailscale & Read-Only Diagnostics
// ============================================================================

export async function getTailscaleStatus(): Promise<TailscaleStatus> {
  if (!isTauriRuntime()) {
    await demoDelay();
    const pairedIps = new Set(demoPairedHosts.map((h) => h.host_ip));
    return {
      ...DEMO_TAILSCALE_STATUS,
      peers: DEMO_TAILSCALE_STATUS.peers.map((peer) => ({
        ...peer,
        paired: pairedIps.has(peer.tailscale_ip),
      })),
    };
  }
  return invoke<TailscaleStatus>("get_tailscale_status");
}

export async function pingTailscalePeer(hostIp: string): Promise<PingResult> {
  if (!isTauriRuntime()) {
    await demoDelay(220);
    const matched = DEMO_TAILSCALE_STATUS.peers.find(
      (p) => p.tailscale_ip === hostIp
    );
    if (!matched || !matched.online) {
      return {
        host_ip: hostIp,
        reachable: false,
        tailscale_rtt_ms: null,
        connection_type: "unknown",
        relay: null,
        raw_output: "timeout waiting for pong",
        error: "对端节点当前离线或不可达",
      };
    }
    const base = matched.tailscale_rtt_ms ?? 5.5;
    const jittered = Number((base + (Math.random() - 0.5) * 0.8).toFixed(1));
    return {
      host_ip: hostIp,
      reachable: true,
      tailscale_rtt_ms: Math.max(0.5, jittered),
      connection_type: matched.connection_type,
      relay: matched.relay,
      raw_output: `pong from ${matched.hostname} (${hostIp}) via ${
        matched.connection_type === "direct"
          ? "direct"
          : `DERP(${matched.relay ?? "tok"})`
      } in ${jittered}ms`,
      error: null,
    };
  }
  return invoke<PingResult>("ping_tailscale_peer", { hostIp });
}

export async function openTailscaleLogin(): Promise<string> {
  if (!isTauriRuntime()) {
    await demoDelay(120);
    return "预览模式：实际桌面端将唤起官方 Tailscale 客户端完成登录。";
  }
  return invoke<string>("open_tailscale_login");
}

export async function setNetworkProvider(
  provider: NetworkProviderMode,
  headscaleControlUrl?: string | null
): Promise<TailscaleStatus> {
  if (!isTauriRuntime()) {
    await demoDelay(150);
    demoAppConfig = {
      ...demoAppConfig,
      network_provider: provider,
      headscale_control_url: headscaleControlUrl ?? demoAppConfig.headscale_control_url ?? null,
    };
    const base = await getTailscaleStatus();
    return {
      ...base,
      active_provider: provider === "auto" ? "embedded_tsnet" : provider,
      configured_provider: provider,
      control_url: headscaleControlUrl ?? base.control_url ?? null,
    };
  }
  return invoke<TailscaleStatus>("set_network_provider", {
    provider,
    headscaleControlUrl: headscaleControlUrl ?? null,
  });
}

export async function startNetworkLogin(
  request: NetworkStartLoginRequest
): Promise<NetworkStartLoginResult> {
  if (!isTauriRuntime()) {
    await demoDelay(220);
    return {
      provider: request.provider,
      already_logged_in: true,
      auth_url: null,
      backend_state: "Running",
      message: "预览模式：内置 Tailscale 登录已就绪。",
    };
  }
  return invoke<NetworkStartLoginResult>("start_network_login", { request });
}

export async function logoutNetworkAccount(): Promise<TailscaleStatus> {
  if (!isTauriRuntime()) {
    await demoDelay(160);
    const base = await getTailscaleStatus();
    return {
      ...base,
      logged_in: false,
      peers: [],
      account_email: null,
      error: "已退出内置 Tailscale 账号，请重新登录。",
    };
  }
  return invoke<TailscaleStatus>("logout_network_account");
}

export async function setEmbeddedTunMode(
  enabled: boolean
): Promise<TailscaleStatus> {
  if (!isTauriRuntime()) {
    await demoDelay(220);
    demoAppConfig = {
      ...demoAppConfig,
      embedded_tun_mode: enabled,
    };
    const base = await getTailscaleStatus();
    return {
      ...base,
      tun_active: enabled,
      tun_adapter_name: enabled ? "PrismDesk" : null,
    };
  }
  return invoke<TailscaleStatus>("set_embedded_tun_mode", { enabled });
}

export async function addManualLanPeer(
  hostname: string,
  ip: string,
  notes?: string | null
): Promise<TailscaleStatus> {
  if (!isTauriRuntime()) {
    await demoDelay(120);
    const entry: ManualLanPeer = {
      id: `lan-${ip.replace(/[.:]/g, "-")}`,
      hostname,
      ip,
      notes: notes ?? null,
    };
    const current = demoAppConfig.manual_lan_peers ?? [];
    demoAppConfig = {
      ...demoAppConfig,
      manual_lan_peers: [...current.filter((p) => p.ip !== ip), entry],
    };
    return getTailscaleStatus();
  }
  return invoke<TailscaleStatus>("add_manual_lan_peer", {
    hostname,
    ip,
    notes: notes ?? null,
  });
}

export async function removeManualLanPeer(ip: string): Promise<TailscaleStatus> {
  if (!isTauriRuntime()) {
    await demoDelay(120);
    const current = demoAppConfig.manual_lan_peers ?? [];
    demoAppConfig = {
      ...demoAppConfig,
      manual_lan_peers: current.filter((p) => p.ip !== ip),
    };
    return getTailscaleStatus();
  }
  return invoke<TailscaleStatus>("remove_manual_lan_peer", { ip });
}

export async function runPreflightDiagnostics(
  targetHostIp?: string | null
): Promise<PreflightReport> {
  if (!isTauriRuntime()) {
    await demoDelay(200);
    return {
      checked_at: new Date().toISOString(),
      overall: "warn",
      items: [
        {
          id: "ts-health",
          category: "tailscale",
          title: "系统级 Tailscale 运行正常",
          summary: "Wintun 内核态直通已就绪 · 已登录 example.ts.net",
          severity: "ok",
          detail:
            "检测到系统级 Tailscale 服务运行中，已完整保留您的 Profile、DNS 与路由策略。",
          copyable_snippet: null,
        },
        {
          id: "clash-readonly",
          category: "clash",
          title: "检测到 Clash Verge TUN（只读体检）",
          summary: "建议确认 100.64.0.0/10 路由排除与进程直连规则",
          severity: "warn",
          detail:
            "Clash 诊断保持 100% 只读，绝不自动改写您的 Clash 配置。若发现 MagicDNS 落入 198.18.0.0/15 Fake-IP 或直连降级为 DERP，请手动复制下方规则。",
          copyable_snippet: DEMO_CLASH_SNIPPET,
        },
        {
          id: "gpu-inventory",
          category: "gpu",
          title: "GPU 硬编解码引擎（Media Foundation / D3D11）",
          summary: "GPU 硬编解码已就绪 · HEVC 8-bit (SDR) · 按硬件能力自动协商",
          severity: "ok",
          detail:
            "直接调用 Windows 11 内置 Media Foundation D3D11VA 硬编/硬解：依据实际显卡自动协商 HEVC 8/10-bit、YUV 4:4:4 与 AV1 能力，跨机不兼容时自动回退至 4:2:0。",
          copyable_snippet: null,
        },
        {
          id: "vda-status",
          category: "virtual_display",
          title: "内置虚拟显示器 VDA 正常",
          summary: "SudoMaker Virtual Display Adapter 状态 OK",
          severity: "ok",
          detail:
            "虚拟显示器驱动处于就绪状态，被控连接时由 PrismDeskService 自动接管独占虚拟屏，断连或异常退出时自动恢复物理屏。",
          copyable_snippet: null,
        },
        {
          id: "host-ipc",
          category: "host_ipc",
          title: "宿主服务 IPC 管道已连接",
          summary: "\\\\.\\pipe\\PrismDeskHostIPC · 本地 ACL 保护 · 零外部 WebUI",
          severity: demoHostRunning ? "ok" : "warn",
          detail:
            "PrismDeskService 通过本机 ACL 保护命名管道受控管理，不暴露任何管理后台端口，无需外部管理密码。",
          copyable_snippet: null,
        },
      ],
      gpu_encoders: [
        {
          name: "Demo NVIDIA GPU (NVENC)",
          vendor: "NVIDIA (NVENC via MFT)",
          hevc_8bit: true,
          hevc_10bit_hdr: true,
          hevc_444: true,
          av1_encode: false,
          notes:
            "支持 HEVC 8/10-bit 与 YUV 4:4:4 硬编；SDR 模式诚实使用 HEVC 8-bit。",
        },
        {
          name: "Demo AMD GPU (AMF)",
          vendor: "AMD (AMF via MFT)",
          hevc_8bit: true,
          hevc_10bit_hdr: true,
          hevc_444: false,
          av1_encode: false,
          notes:
            "支持 HEVC 4:2:0 硬编/硬解；接收 4:4:4 流时自动回退 4:2:0。",
        },
      ],
      sudovda_status: "OK",
      clash_fake_ip_detected: true,
      host_ipc_ready: demoHostRunning,
      legacy_port_conflict: false,
    };
  }
  return invoke<PreflightReport>("run_preflight_diagnostics", {
    targetHostIp: targetHostIp ?? null,
  });
}

// ============================================================================
// Native Embedded Streaming Client (core-client)
// ============================================================================

export async function connectNativeSession(
  options: StreamLaunchOptions
): Promise<ActiveSession> {
  if (!isTauriRuntime()) {
    await demoDelay(200);
    const alreadyPaired = demoPairedHosts.some(
      (h) => h.host_ip === options.host_ip
    );
    if (!alreadyPaired && isTailscaleIpAddress(options.host_ip)) {
      const autoPaired: PairedHost = {
        host_ip: options.host_ip,
        host_name: options.host_name,
        cert_fingerprint:
          "SHA256:A1:4E:9C:08:7B:21:5D:3F:88:1C:6A:90:E4:2B:77:51",
        paired_at: new Date().toISOString(),
        role: "host",
        app_names: ["Desktop"],
      };
      demoPairedHosts = [...demoPairedHosts, autoPaired];
      demoAppConfig.paired_hosts = [...demoPairedHosts];
      pushDemoLog(
        "info",
        "client",
        "prismdesk::autopair",
        `Tailscale 同账号免 PIN 自动配对成功 -> ${options.host_name} (${options.host_ip})`
      );
    }
    const session: ActiveSession = {
      session_id: `sess-${Date.now()}`,
      host_ip: options.host_ip,
      host_name: options.host_name,
      app_name: options.app_name || "Desktop",
      preset: options.preset,
      started_at: new Date().toISOString(),
      codec: options.codec,
      width: options.width,
      height: options.height,
      fps: options.fps,
      native_embedded: true,
      bitrate_kbps: options.bitrate_kbps,
      transport_mode: "direct",
      color_range: options.color_range,
      sharpness: options.sharpness,
    };
    demoActiveSessions = [
      ...demoActiveSessions.filter((s) => s.host_ip !== options.host_ip),
      session,
    ];
    pushDemoLog(
      "info",
      "client",
      "prismdesk-client::session",
      `已通过内置原生引擎连接 ${options.host_name} (${options.host_ip}) · ${options.width}x${options.height}@${options.fps} ${options.codec.toUpperCase()}`
    );
    return session;
  }
  return invoke<ActiveSession>("connect_native_session", { options });
}

export async function disconnectNativeSession(hostIp: string): Promise<boolean> {
  if (!isTauriRuntime()) {
    await demoDelay(120);
    const before = demoActiveSessions.length;
    demoActiveSessions = demoActiveSessions.filter((s) => s.host_ip !== hostIp);
    pushDemoLog(
      "info",
      "client",
      "prismdesk-client::session",
      `已本地断开 ${hostIp} 会话（远端桌面与应用继续运行）`
    );
    return demoActiveSessions.length < before;
  }
  return invoke<boolean>("disconnect_native_session", { hostIp });
}

export async function getActiveSessions(): Promise<ActiveSession[]> {
  if (!isTauriRuntime()) {
    await demoDelay(60);
    return [...demoActiveSessions];
  }
  return invoke<ActiveSession[]>("get_active_sessions");
}

export async function getLocalDisplayProfile(): Promise<LocalDisplayProfile> {
  if (!isTauriRuntime()) {
    return {
      width: typeof window !== "undefined" ? Math.round(window.screen.width * (window.devicePixelRatio || 1)) : 2560,
      height: typeof window !== "undefined" ? Math.round(window.screen.height * (window.devicePixelRatio || 1)) : 1440,
      refresh_hz: 120,
      dpi_scale_percent: typeof window !== "undefined" ? Math.round((window.devicePixelRatio || 1) * 100) : 100,
      device_name: "Primary Display",
    };
  }
  return invoke<LocalDisplayProfile>("get_local_display_profile");
}

export async function getSessionTelemetry(): Promise<StreamTelemetrySnapshot | null> {
  if (!isTauriRuntime()) {
    const active = demoActiveSessions[0];
    if (!active) return null;
    return {
      host_ip: active.host_ip,
      host_name: active.host_name,
      live_fps: active.fps - 0.2,
      rtt_ms: 4.8,
      host_processing_ms: 2.6,
      queue_ms: 0.4,
      decode_ms: 1.5,
      render_ms: 0.7,
      pending_frames: 0,
      received_bitrate_kbps: active.bitrate_kbps ?? 45000,
      frames_decoded: 3600,
      frames_rendered: 3600,
      frames_skipped_present: 0,
      frames_dropped: 0,
      rtp_packets_lost: 0,
      codec_label: active.codec === "hevc" ? "HEVC 8-bit" : "H.264",
      color_range_full: active.color_range === "full",
      sharpness: active.sharpness ?? 20,
      hardware_accelerated: true,
      transport_mode: active.transport_mode ?? "direct",
    };
  }
  return invoke<StreamTelemetrySnapshot | null>("get_session_telemetry");
}

export async function startNativePairing(
  hostIp: string,
  hostName: string
): Promise<PairingSession> {
  if (!isTauriRuntime()) {
    await demoDelay(200);
    const pin = String(Math.floor(1000 + Math.random() * 9000));
    pushDemoLog(
      "info",
      "client",
      "prismdesk-client::gamestream",
      `已向 ${hostName} (${hostIp}) 发起原生配对请求（PIN=${pin}），等待被控端 PrismDesk 应用内确认`
    );
    const session: PairingSession = {
      host_ip: hostIp,
      host_name: hostName,
      pin,
      client_cert_fingerprint:
        "SHA256:7E:2B:91:C4:30:F1:8A:5D:6B:19:44:E2:0C:77:AA:13",
      stage: "waiting_host_confirm",
      message: `请在被控端「${hostName}」的 PrismDesk 主界面确认配对请求，并核对 4 位 PIN 与客户端证书指纹。`,
      granted_baseline: [
        "证书指纹原子绑定，无需任何第三方管理后台或外部密码",
        "仅授予远程桌面串流与键鼠控制权限",
        "配对凭证统一持久化于 prismdesk.json 与内置证书目录",
      ],
    };
    demoActivePairing = session;
    return { ...session };
  }
  return invoke<PairingSession>("start_native_pairing", { hostIp, hostName });
}

export async function getPairingStatus(): Promise<PairingSession | null> {
  if (!isTauriRuntime()) {
    await demoDelay(60);
    return demoActivePairing ? { ...demoActivePairing } : null;
  }
  return invoke<PairingSession | null>("get_pairing_status");
}

export async function cancelNativePairing(): Promise<boolean> {
  if (!isTauriRuntime()) {
    await demoDelay(100);
    const had = demoActivePairing !== null;
    demoActivePairing = null;
    return had;
  }
  return invoke<boolean>("cancel_native_pairing");
}

export async function listPairedHosts(): Promise<PairedHost[]> {
  if (!isTauriRuntime()) {
    await demoDelay(80);
    return [...demoPairedHosts];
  }
  return invoke<PairedHost[]>("list_paired_hosts");
}

export async function revokePairedHost(hostIp: string): Promise<boolean> {
  if (!isTauriRuntime()) {
    await demoDelay(120);
    const before = demoPairedHosts.length;
    demoPairedHosts = demoPairedHosts.filter((h) => h.host_ip !== hostIp);
    demoAppConfig.paired_hosts = [...demoPairedHosts];
    pushDemoLog(
      "warn",
      "host",
      "prismdesk-service::pairing",
      `已撤销设备 ${hostIp} 的配对授权并清理对应证书绑定`
    );
    return demoPairedHosts.length < before;
  }
  return invoke<boolean>("revoke_paired_host", { hostIp });
}

export async function getQualityPresets(): Promise<QualityPreset[]> {
  if (!isTauriRuntime()) {
    return DEMO_PRESETS;
  }
  return invoke<QualityPreset[]>("get_quality_presets");
}

export async function getShortcutCheatsheet(): Promise<ShortcutItem[]> {
  if (!isTauriRuntime()) {
    return DEMO_SHORTCUTS;
  }
  return invoke<ShortcutItem[]>("get_shortcut_cheatsheet");
}

// ============================================================================
// Unified Host Service over Named Pipe (core-host)
// ============================================================================

export async function getUnifiedHostStatus(): Promise<UnifiedHostStatus> {
  if (!isTauriRuntime()) {
    await demoDelay(140);
    const muteActive = demoHostRunning && demoAppConfig.host_mute_audio;
    const audioMode: HostAudioPrivacyMode = !muteActive
      ? "off"
      : demoAppConfig.host_mute_prefer_virtual_sink && demoVirtualAudioDetected
        ? "virtual_sink"
        : "endpoint_mute";
    return {
      service_installed: true,
      service_running: demoHostRunning,
      ipc_connected: demoHostRunning,
      pipe_name: "\\\\.\\pipe\\PrismDeskHostIPC",
      run_mode: demoHostRunning ? "service" : "stopped",
      vda_status: "OK",
      vda_ok: true,
      ensure_only_display: demoAppConfig.host_ensure_only_display,
      headless_mode: demoAppConfig.host_headless_mode,
      privacy_blackout_enabled: demoPrivacyBlackout,
      privacy_mode_ready:
        demoHostRunning &&
        demoAppConfig.host_ensure_only_display &&
        demoAppConfig.host_headless_mode,
      strict_privacy_mode: demoAppConfig.host_strict_privacy_mode,
      mute_host_audio: demoAppConfig.host_mute_audio,
      mute_prefer_virtual_sink: demoAppConfig.host_mute_prefer_virtual_sink,
      lock_on_disconnect: demoAppConfig.host_lock_on_disconnect,
      lock_on_disconnect_delay_secs:
        demoAppConfig.host_lock_on_disconnect_delay_secs,
      block_local_input: demoAppConfig.host_block_local_input,
      local_input_blocked_active:
        demoHostRunning &&
        demoActiveSessions.length > 0 &&
        demoAppConfig.host_block_local_input,
      virtual_audio_detected: demoVirtualAudioDetected,
      virtual_audio_name: demoVirtualAudioName,
      audio_privacy_active_mode: audioMode,
      client_audio_preserved: audioMode !== "endpoint_mute",
      auto_pair_same_tailnet: demoAutoPairSameTailnet,
      active_client_count: demoActiveSessions.length,
      paired_clients: [...demoPairedHosts],
      pending_pair_requests: [...demoPendingPairs],
      listen_port: demoAppConfig.host_listen_port,
      legacy_conflict: null,
      last_error: null,
    };
  }
  return invoke<UnifiedHostStatus>("get_unified_host_status");
}

export async function startHostService(): Promise<UnifiedHostStatus> {
  if (!isTauriRuntime()) {
    await demoDelay(220);
    demoHostRunning = true;
    pushDemoLog(
      "info",
      "host",
      "prismdesk-service",
      "已启动本机被控宿主服务 PrismDeskService（Named Pipe IPC 已就绪）"
    );
    return getUnifiedHostStatus();
  }
  return invoke<UnifiedHostStatus>("start_host_service");
}

export async function stopHostService(): Promise<UnifiedHostStatus> {
  if (!isTauriRuntime()) {
    await demoDelay(200);
    demoHostRunning = false;
    pushDemoLog(
      "info",
      "host",
      "prismdesk-service",
      "已停止本机被控宿主服务并恢复物理显示器拓扑"
    );
    return getUnifiedHostStatus();
  }
  return invoke<UnifiedHostStatus>("stop_host_service");
}

export async function approveIncomingPair(
  requestId: string,
  pin: string
): Promise<boolean> {
  if (!isTauriRuntime()) {
    await demoDelay(180);
    const req = demoPendingPairs.find((p) => p.request_id === requestId);
    if (!req) return false;
    demoPendingPairs = demoPendingPairs.filter(
      (p) => p.request_id !== requestId
    );
    demoPairedHosts.push({
      host_ip: req.client_ip,
      host_name: req.client_name,
      cert_fingerprint: req.client_cert_fingerprint,
      paired_at: new Date().toISOString(),
      role: "client",
      app_names: ["Desktop"],
    });
    demoAppConfig.paired_hosts = [...demoPairedHosts];
    pushDemoLog(
      "info",
      "host",
      "prismdesk-service::pairing",
      `已在应用内批准 ${req.client_name} (${req.client_ip}) 的配对（PIN=${pin}，证书指纹已原子写入）`
    );
    return true;
  }
  return invoke<boolean>("approve_incoming_pair", { requestId, pin });
}

export async function rejectIncomingPair(requestId: string): Promise<boolean> {
  if (!isTauriRuntime()) {
    await demoDelay(140);
    const before = demoPendingPairs.length;
    demoPendingPairs = demoPendingPairs.filter(
      (p) => p.request_id !== requestId
    );
    pushDemoLog(
      "warn",
      "host",
      "prismdesk-service::pairing",
      `已拒绝待审批配对请求 ${requestId}`
    );
    return demoPendingPairs.length < before;
  }
  return invoke<boolean>("reject_incoming_pair", { requestId });
}

export async function getPendingPairRequests(): Promise<PendingPairRequest[]> {
  if (!isTauriRuntime()) {
    await demoDelay(80);
    return [...demoPendingPairs];
  }
  return invoke<PendingPairRequest[]>("get_pending_pair_requests");
}

export async function setHostPrivacyMode(
  enabled: boolean
): Promise<UnifiedHostStatus> {
  if (!isTauriRuntime()) {
    await demoDelay(160);
    demoPrivacyBlackout = enabled;
    demoAppConfig.host_privacy_blackout = enabled;
    pushDemoLog(
      "info",
      "vda",
      "prismdesk-service::vda",
      enabled
        ? "已开启物理屏防窥黑屏模式（仅在虚拟屏就绪且独占捕获时生效）"
        : "已关闭物理屏防窥黑屏模式"
    );
    return getUnifiedHostStatus();
  }
  return invoke<UnifiedHostStatus>("set_host_privacy_mode", { enabled });
}

export async function updateHostPrivacyPolicy(
  policy: HostPrivacyPolicyPatch
): Promise<UnifiedHostStatus> {
  if (!isTauriRuntime()) {
    await demoDelay(150);
    const changes: string[] = [];

    if (typeof policy.privacy_blackout_enabled === "boolean") {
      demoPrivacyBlackout = policy.privacy_blackout_enabled;
      demoAppConfig.host_privacy_blackout = policy.privacy_blackout_enabled;
      changes.push(`防窥黑屏=${policy.privacy_blackout_enabled}`);
    }
    if (typeof policy.ensure_only_display === "boolean") {
      demoAppConfig.host_ensure_only_display = policy.ensure_only_display;
      changes.push(`独占虚拟屏=${policy.ensure_only_display}`);
    }
    if (typeof policy.headless_mode === "boolean") {
      demoAppConfig.host_headless_mode = policy.headless_mode;
      changes.push(`无头兼容=${policy.headless_mode}`);
    }
    if (typeof policy.strict_privacy_mode === "boolean") {
      demoAppConfig.host_strict_privacy_mode = policy.strict_privacy_mode;
      changes.push(`严格防窥=${policy.strict_privacy_mode}`);
    }
    if (typeof policy.mute_host_audio === "boolean") {
      demoAppConfig.host_mute_audio = policy.mute_host_audio;
      changes.push(`被控静音=${policy.mute_host_audio}`);
    }
    if (typeof policy.mute_prefer_virtual_sink === "boolean") {
      demoAppConfig.host_mute_prefer_virtual_sink =
        policy.mute_prefer_virtual_sink;
      changes.push(`优先虚拟声卡=${policy.mute_prefer_virtual_sink}`);
    }
    if (typeof policy.lock_on_disconnect === "boolean") {
      demoAppConfig.host_lock_on_disconnect = policy.lock_on_disconnect;
      changes.push(`断连锁屏=${policy.lock_on_disconnect}`);
    }
    if (typeof policy.lock_on_disconnect_delay_secs === "number") {
      demoAppConfig.host_lock_on_disconnect_delay_secs = Math.min(
        60,
        Math.max(0, Math.round(policy.lock_on_disconnect_delay_secs))
      );
      changes.push(
        `锁屏延迟=${demoAppConfig.host_lock_on_disconnect_delay_secs}s`
      );
    }
    if (typeof policy.block_local_input === "boolean") {
      demoAppConfig.host_block_local_input = policy.block_local_input;
      changes.push(`禁本地键鼠=${policy.block_local_input}`);
    }

    pushDemoLog(
      "info",
      "host",
      "prismdesk-service::privacy",
      `已同步远程隐私策略至宿主服务（${changes.join("，") || "无变更"}）`
    );
    return getUnifiedHostStatus();
  }
  return invoke<UnifiedHostStatus>("update_host_privacy_policy", { policy });
}

export async function setHostAutoPairSameTailnet(
  enabled: boolean
): Promise<UnifiedHostStatus> {
  if (!isTauriRuntime()) {
    await demoDelay(140);
    demoAutoPairSameTailnet = enabled;
    demoAppConfig.auto_pair_same_tailnet = enabled;
    pushDemoLog(
      "info",
      "host",
      "prismdesk-service::autopair",
      enabled
        ? "已开启 Tailscale 同账号免 PIN 自动配对（仅限同一账号、非 Tag、非外部共享节点）"
        : "已关闭 Tailscale 同账号免 PIN 自动配对（新控制端需在应用内手动核对 PIN）"
    );
    return getUnifiedHostStatus();
  }
  return invoke<UnifiedHostStatus>("set_host_auto_pair_same_tailnet", {
    enabled,
  });
}

export function isTailscaleIpAddress(ip: string): boolean {
  const trimmed = ip.trim();
  if (!trimmed) return false;
  const lower = trimmed.toLowerCase();
  if (lower.startsWith("fd7a:115c:a1e0:")) {
    return true;
  }
  const parts = trimmed.split(".");
  if (parts.length !== 4) return false;
  const octets = parts.map((p) => (/^\d+$/.test(p) ? Number(p) : -1));
  if (octets.some((n) => n < 0 || n > 255)) return false;
  return octets[0] === 100 && octets[1] >= 64 && octets[1] <= 127;
}

// ============================================================================
// Unified Config, Unified Log Center & System Tray
// ============================================================================

export async function getAppConfig(): Promise<AppConfig> {
  if (!isTauriRuntime()) {
    await demoDelay(60);
    return { ...demoAppConfig };
  }
  return invoke<AppConfig>("get_app_config");
}

export async function updateAppConfig(config: AppConfig): Promise<AppConfig> {
  if (!isTauriRuntime()) {
    await demoDelay(100);
    demoPrivacyBlackout = config.host_privacy_blackout;
    demoAutoPairSameTailnet = config.auto_pair_same_tailnet;
    demoAppConfig = {
      ...config,
      paired_hosts: [...demoAppConfig.paired_hosts],
      recent_hosts: [...demoAppConfig.recent_hosts],
      client_cert_path: demoAppConfig.client_cert_path,
      client_key_path: demoAppConfig.client_key_path,
    };
    pushDemoLog(
      "info",
      "app",
      "prismdesk::config",
      `已保存统一配置（允许远程控制本机=${config.allow_remote_control}，最小化到托盘=${config.minimize_to_tray_on_close}，开机自启隐藏=${config.autostart_minimized}）`
    );
    return { ...demoAppConfig };
  }
  return invoke<AppConfig>("update_app_config", { config });
}

export async function getUnifiedLogs(
  component?: LogComponent | null,
  limit?: number | null
): Promise<UnifiedLogEntry[]> {
  if (!isTauriRuntime()) {
    await demoDelay(80);
    const filtered = component
      ? demoLogs.filter((entry) => entry.component === component)
      : demoLogs;
    const cap = limit ?? 200;
    return filtered.slice(-cap).reverse();
  }
  return invoke<UnifiedLogEntry[]>("get_unified_logs", {
    component: component ?? null,
    limit: limit ?? null,
  });
}

export async function exportUnifiedLogs(): Promise<UnifiedLogExport> {
  if (!isTauriRuntime()) {
    await demoDelay(120);
    const lines = demoLogs.map(
      (e) =>
        `[${e.timestamp}] [${e.level.toUpperCase()}] [${e.component}] (${e.source}) ${e.message}`
    );
    return {
      exported_at: new Date().toISOString(),
      log_path: "%LOCALAPPDATA%\\PrismDesk\\logs\\prismdesk.log",
      entry_count: lines.length,
      redacted_count: 0,
      content: lines.join("\n"),
    };
  }
  return invoke<UnifiedLogExport>("export_unified_logs");
}

export async function hideToTray(): Promise<boolean> {
  if (!isTauriRuntime()) {
    await demoDelay(80);
    pushDemoLog(
      "info",
      "app",
      "prismdesk::tray",
      "预览模式：桌面端将隐藏主窗口并常驻系统托盘"
    );
    return true;
  }
  return invoke<boolean>("hide_to_tray");
}

// ============================================================================
// Remote Power Control (Shutdown / Reboot / Lock / Cancel)
// ============================================================================

export async function remotePowerAction(
  hostIp: string,
  action: RemotePowerActionType
): Promise<RemotePowerResult> {
  if (!isTauriRuntime()) {
    await demoDelay(220);
    const matched = DEMO_TAILSCALE_STATUS.peers.find(
      (p) => p.tailscale_ip === hostIp
    );
    const name = matched?.hostname ?? hostIp;
    const actionLabel: Record<RemotePowerActionType, string> = {
      shutdown: "远程关机",
      reboot: "远程重启",
      lock: "锁定远端屏幕",
      cancel_shutdown: "取消计划关机/重启",
    };

    if (matched && !matched.online && action !== "cancel_shutdown") {
      return {
        host_ip: hostIp,
        action,
        accepted: false,
        delay_secs: 0,
        message: `${name} 当前处于离线状态，无法执行${actionLabel[action]}`,
      };
    }

    const delaySecs =
      action === "shutdown" || action === "reboot" ? 5 : 0;

    pushDemoLog(
      action === "cancel_shutdown" ? "info" : "warn",
      "client",
      "prismdesk::remote_power",
      `已向 ${name} (${hostIp}) 下发电源指令：${actionLabel[action]}${
        delaySecs > 0 ? `（${delaySecs} 秒后生效）` : ""
      }`
    );

    const messageMap: Record<RemotePowerActionType, string> = {
      shutdown: `已安排 ${name} 在 ${delaySecs} 秒后安全关机`,
      reboot: `已安排 ${name} 在 ${delaySecs} 秒后重新启动`,
      lock: `已立即锁定 ${name} 的桌面屏幕`,
      cancel_shutdown: `已取消 ${name} 的待执行关机/重启计划`,
    };

    return {
      host_ip: hostIp,
      action,
      accepted: true,
      delay_secs: delaySecs,
      message: messageMap[action],
    };
  }

  return invoke<RemotePowerResult>("remote_power_action", { hostIp, action });
}

// ============================================================================
// Version Info & Auto-Updater
// ============================================================================

const DEMO_CURRENT_VERSION = "0.1.5";
const demoProgressListeners = new Set<(p: UpdateDownloadProgress) => void>();
let demoDownloadCancelled = false;

export async function getAppVersionInfo(): Promise<AppVersionInfo> {
  if (!isTauriRuntime()) {
    return {
      product_name: "PrismDesk",
      version: DEMO_CURRENT_VERSION,
      tag: `v${DEMO_CURRENT_VERSION}`,
      platform: "windows",
      arch: "x64",
      repository: "LionKo/PrismDesk",
      releases_url: "https://github.com/LionKo/PrismDesk/releases",
      install_mode: "installed",
      build_profile: "release",
    };
  }
  return invoke<AppVersionInfo>("get_app_version_info");
}

export async function checkForUpdates(
  includePrerelease?: boolean
): Promise<UpdateCheckResult> {
  if (!isTauriRuntime()) {
    await demoDelay(380);
    const latest = includePrerelease ? "0.1.6-rc.1" : "0.1.6";
    const result: UpdateCheckResult = {
      current_version: DEMO_CURRENT_VERSION,
      latest_version: latest,
      latest_tag: `v${latest}`,
      update_available: true,
      is_prerelease: Boolean(includePrerelease),
      published_at: new Date().toISOString(),
      release_name: `PrismDesk v${latest}`,
      release_notes:
        "### 更新亮点\n- 新增界面版本号展示与应用内自动更新\n- 支持下载进度实时显示、SHA-256 完整性校验与一键静默升级重启\n- 优化四合一安装包覆盖升级体验（保留已有被控角色与开机自启设置）",
      release_url: `https://github.com/LionKo/PrismDesk/releases/tag/v${latest}`,
      installer_name: `PrismDesk-Setup-${latest}-x64.exe`,
      download_url: `https://github.com/LionKo/PrismDesk/releases/download/v${latest}/PrismDesk-Setup-${latest}-x64.exe`,
      asset_api_url: null,
      expected_sha256:
        "9a512fe5baa4a9bc0dc8d974929704faea1409a900cddb9e5174dcf1928f6e52",
      file_size: 3_480_000,
      checked_at: new Date().toISOString(),
      source: "demo_mock",
    };
    pushDemoLog(
      "info",
      "app",
      "prismdesk::updater",
      `预览模式检查更新完成：当前 v${DEMO_CURRENT_VERSION}，最新 v${latest}`
    );
    return result;
  }
  return invoke<UpdateCheckResult>("check_for_updates", {
    includePrerelease: includePrerelease ?? null,
  });
}

export async function subscribeUpdateDownloadProgress(
  handler: (progress: UpdateDownloadProgress) => void
): Promise<() => void> {
  if (!isTauriRuntime()) {
    demoProgressListeners.add(handler);
    return () => {
      demoProgressListeners.delete(handler);
    };
  }
  const unlisten = await listen<UpdateDownloadProgress>(
    "prismdesk://update-progress",
    (event) => {
      handler(event.payload);
    }
  );
  return unlisten;
}

export async function subscribeTrayQuickConnect(
  handler: (hostIp: string) => void
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  const unlisten = await listen<string>(
    "prismdesk://tray-quick-connect",
    (event) => {
      if (typeof event.payload === "string" && event.payload.trim()) {
        handler(event.payload.trim());
      }
    }
  );
  return unlisten;
}

export async function subscribeDisplayProfileChanged(
  handler: (profile: LocalDisplayProfile) => void
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  const unlisten = await listen<LocalDisplayProfile>(
    "prismdesk://display-profile-changed",
    (event) => {
      if (event.payload && typeof event.payload.width === "number") {
        handler(event.payload);
      }
    }
  );
  return unlisten;
}

export async function downloadUpdate(params: {
  downloadUrl: string;
  assetApiUrl?: string | null;
  installerName: string;
  expectedSha256?: string | null;
  version: string;
}): Promise<DownloadedUpdateInfo> {
  if (!isTauriRuntime()) {
    demoDownloadCancelled = false;
    const total = 3_480_000;
    const steps = 10;
    for (let i = 1; i <= steps; i++) {
      if (demoDownloadCancelled) {
        throw new Error("已取消下载");
      }
      await demoDelay(120);
      const downloaded = Math.round((total * i) / steps);
      const progress: UpdateDownloadProgress = {
        version: params.version,
        stage: i < steps ? "downloading" : "verifying",
        downloaded_bytes: downloaded,
        total_bytes: total,
        percent: (i / steps) * 100,
        speed_bps: 2_900_000,
      };
      demoProgressListeners.forEach((fn) => fn(progress));
    }
    await demoDelay(160);
    demoProgressListeners.forEach((fn) =>
      fn({
        version: params.version,
        stage: "ready",
        downloaded_bytes: total,
        total_bytes: total,
        percent: 100,
        speed_bps: 0,
      })
    );
    return {
      version: params.version,
      installer_name: params.installerName,
      installer_path: `%LOCALAPPDATA%\\PrismDesk\\updates\\${params.installerName}`,
      file_size: total,
      sha256:
        params.expectedSha256 ??
        "9a512fe5baa4a9bc0dc8d974929704faea1409a900cddb9e5174dcf1928f6e52",
      sha256_verified: Boolean(params.expectedSha256),
      reused_cached: false,
    };
  }
  return invoke<DownloadedUpdateInfo>("download_update", {
    downloadUrl: params.downloadUrl,
    assetApiUrl: params.assetApiUrl ?? null,
    installerName: params.installerName,
    expectedSha256: params.expectedSha256 ?? null,
    version: params.version,
  });
}

export async function cancelUpdateDownload(): Promise<boolean> {
  if (!isTauriRuntime()) {
    demoDownloadCancelled = true;
    return true;
  }
  return invoke<boolean>("cancel_update_download");
}

export async function installDownloadedUpdate(params: {
  installerPath: string;
  expectedSha256?: string | null;
  silent?: boolean;
}): Promise<boolean> {
  if (!isTauriRuntime()) {
    await demoDelay(180);
    pushDemoLog(
      "info",
      "app",
      "prismdesk::updater",
      `预览模式：将启动 ${params.installerPath} 执行${params.silent !== false ? "静默" : "向导"}升级并自动重启`
    );
    return true;
  }
  return invoke<boolean>("install_downloaded_update", {
    installerPath: params.installerPath,
    expectedSha256: params.expectedSha256 ?? null,
    silent: params.silent ?? true,
  });
}

export async function openReleasePage(url?: string | null): Promise<boolean> {
  if (!isTauriRuntime()) {
    if (typeof window !== "undefined") {
      window.open(
        url || "https://github.com/LionKo/PrismDesk/releases",
        "_blank",
        "noopener,noreferrer"
      );
    }
    return true;
  }
  return invoke<boolean>("open_release_page", { url: url ?? null });
}

export async function syncWindowTheme(dark: boolean): Promise<void> {
  if (!isTauriRuntime()) return;
  try {
    await invoke("sync_window_theme", { dark });
  } catch {
    // non-fatal on unsupported platforms
  }
}

export async function getPeerWallpaper(
  hostIp: string,
  knownEtag?: string | null
): Promise<PeerWallpaperResult | null> {
  if (!isTauriRuntime()) {
    return null;
  }
  try {
    return await invoke<PeerWallpaperResult | null>("get_peer_wallpaper", {
      hostIp,
      knownEtag: knownEtag ?? null,
    });
  } catch {
    return null;
  }
}
