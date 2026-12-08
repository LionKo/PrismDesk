import React from "react";
import {
  Activity,
  Apple,
  CheckCircle2,
  KeyRound,
  Keyboard,
  Laptop,
  Loader2,
  Monitor,
  Play,
  Power,
  Send,
  SlidersHorizontal,
  Terminal,
  Zap,
} from "lucide-react";
import { isTailscaleIpAddress } from "../lib/tauri";
import type {
  ActiveSession,
  ConnectionType,
  QualityPreset,
  QualityPresetId,
  StreamLaunchOptions,
  TailscalePeer,
} from "../types/prismdesk";

interface DeviceCardProps {
  peer: TailscalePeer;
  presets: QualityPreset[];
  options: StreamLaunchOptions;
  isCustomized: boolean;
  activeSession: ActiveSession | null;
  isPinging: boolean;
  isConnecting: boolean;
  isDisconnecting: boolean;
  onSelectPreset: (presetId: QualityPresetId) => void;
  onPing: () => void;
  onConnect: () => void;
  onDisconnect: () => void;
  onStartPairing: () => void;
  onOpenAdvanced: () => void;
  onOpenShortcuts: () => void;
}

function renderOsIcon(os: string) {
  const lower = os.toLowerCase();
  if (lower.includes("mac") || lower.includes("darwin") || lower.includes("ios")) {
    return <Apple className="h-4 w-4 text-slate-300" />;
  }
  if (lower.includes("linux")) {
    return <Terminal className="h-4 w-4 text-slate-300" />;
  }
  if (lower.includes("win")) {
    return <Monitor className="h-4 w-4 text-cyan-300/90" />;
  }
  return <Laptop className="h-4 w-4 text-slate-300" />;
}

function connectionBadgeMeta(type: ConnectionType, relay: string | null) {
  switch (type) {
    case "direct":
      return {
        label: "Direct",
        className:
          "border-emerald-500/30 bg-emerald-500/10 text-emerald-300",
        dot: "bg-emerald-400",
      };
    case "peer_relay":
      return {
        label: relay ? `Peer relay · ${relay}` : "Peer relay",
        className: "border-cyan-400/30 bg-cyan-400/10 text-cyan-300",
        dot: "bg-cyan-400",
      };
    case "derp":
      return {
        label: relay ? `DERP · ${relay}` : "DERP",
        className: "border-amber-500/30 bg-amber-500/10 text-amber-300",
        dot: "bg-amber-400",
      };
    default:
      return {
        label: "Unknown",
        className: "border-white/[0.1] bg-white/[0.04] text-slate-400",
        dot: "bg-slate-500",
      };
  }
}

function windowModeLabel(mode: StreamLaunchOptions["window_mode"]): string {
  switch (mode) {
    case "windowed":
      return "窗口化";
    case "borderless":
      return "无边框";
    case "fullscreen":
      return "全屏";
  }
}

export const DeviceCard: React.FC<DeviceCardProps> = ({
  peer,
  presets,
  options,
  isCustomized,
  activeSession,
  isPinging,
  isConnecting,
  isDisconnecting,
  onSelectPreset,
  onPing,
  onConnect,
  onDisconnect,
  onStartPairing,
  onOpenAdvanced,
  onOpenShortcuts,
}) => {
  const linkMeta = connectionBadgeMeta(peer.connection_type, peer.relay);
  const isTailscalePeer = isTailscaleIpAddress(peer.tailscale_ip);
  const canZeroPinConnect = !peer.paired && peer.online && isTailscalePeer;
  const selectedPreset =
    presets.find((p) => p.id === options.preset) ?? presets[0] ?? null;

  const codecLabel =
    options.codec === "hevc"
      ? options.hdr
        ? "HEVC Main10 10-bit"
        : "HEVC 8-bit"
      : "H.264 8-bit";

  const bitrateMbps = (options.bitrate_kbps / 1000).toFixed(
    options.bitrate_kbps % 1000 === 0 ? 0 : 1
  );

  return (
    <article
      className={`obsidian-card flex flex-col justify-between rounded-2xl p-5 ${
        activeSession
          ? "border-cyan-400/40 shadow-[0_0_0_1px_rgba(34,211,238,0.18),0_18px_40px_-16px_rgba(0,0,0,0.8)]"
          : ""
      } ${!peer.online ? "opacity-75" : ""}`}
    >
      <div>
        {/* Card Header */}
        <div className="flex items-start justify-between gap-3">
          <div className="flex min-w-0 items-center gap-3">
            <div className="relative flex h-10 w-10 shrink-0 items-center justify-center rounded-xl border border-white/[0.09] bg-[#0B0E14]/90">
              {renderOsIcon(peer.os)}
              <span
                title={peer.online ? "在线" : "离线"}
                className={`absolute -right-1 -top-1 h-2.5 w-2.5 rounded-full border-2 border-[#111622] ${
                  peer.online
                    ? "bg-emerald-400 shadow-[0_0_8px_rgba(16,185,129,0.8)]"
                    : "bg-slate-600"
                }`}
              />
            </div>

            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <h3 className="truncate text-[15px] font-semibold tracking-tight text-slate-100">
                  {peer.hostname}
                </h3>
                <span className="rounded bg-white/[0.05] px-1.5 py-0.5 text-[10px] font-medium uppercase text-slate-400">
                  {peer.os}
                </span>
              </div>
              <div className="mt-0.5 flex items-center gap-2 text-xs text-slate-400">
                <span className="tabular-metric text-slate-300">
                  {peer.tailscale_ip}
                </span>
                {!peer.online && (
                  <span className="text-[11px] text-slate-500">· 离线</span>
                )}
              </div>
            </div>
          </div>

          {/* Right Badges: Paired + Optional Taildrop */}
          <div className="flex shrink-0 flex-wrap items-center justify-end gap-1.5">
            {peer.taildrop_capable && (
              <span
                title="此节点支持 Tailscale Taildrop 文件直传"
                className="inline-flex items-center gap-1 rounded-md border border-white/[0.09] bg-white/[0.04] px-2 py-0.5 text-[10px] font-medium text-slate-300"
              >
                <Send className="h-2.5 w-2.5 text-cyan-400" />
                <span>Taildrop</span>
              </span>
            )}
            {peer.paired ? (
              <span className="inline-flex items-center gap-1 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-2 py-0.5 text-[10px] font-medium text-emerald-300">
                <CheckCircle2 className="h-3 w-3" />
                <span>已配对</span>
              </span>
            ) : canZeroPinConnect ? (
              <span
                title="同一 Tailscale 账号设备，点击连接桌面自动完成证书交换"
                className="inline-flex items-center gap-1 rounded-md border border-cyan-400/35 bg-gradient-to-r from-cyan-400/15 to-emerald-400/15 px-2 py-0.5 text-[10px] font-medium text-cyan-200"
              >
                <Zap className="h-3 w-3 text-emerald-300" />
                <span>免 PIN 直连</span>
              </span>
            ) : (
              <span className="inline-flex items-center gap-1 rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 text-[10px] font-medium text-amber-300">
                <KeyRound className="h-3 w-3" />
                <span>未配对</span>
              </span>
            )}
          </div>
        </div>

        {/* Network Telemetry Bar */}
        <div className="mt-4 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-white/[0.07] bg-[#0B0E14]/70 px-3 py-2">
          <div className="flex flex-wrap items-center gap-2">
            <span
              className={`tabular-metric inline-flex items-center gap-1.5 rounded-md border px-2 py-0.5 text-[11px] font-medium ${linkMeta.className}`}
            >
              <span className={`h-1.5 w-1.5 rounded-full ${linkMeta.dot}`} />
              <span>{linkMeta.label}</span>
            </span>

            <div className="flex items-baseline gap-1.5 pl-1">
              <span className="text-[11px] text-slate-500">Tailscale RTT</span>
              <span className="tabular-metric text-xs font-semibold text-slate-100">
                {peer.tailscale_rtt_ms !== null
                  ? `${peer.tailscale_rtt_ms.toFixed(1)} ms`
                  : "-- ms"}
              </span>
            </div>
          </div>

          <button
            type="button"
            disabled={!peer.online || isPinging}
            onClick={onPing}
            title="执行 Tailscale ping 探测当前链路与 RTT"
            className="inline-flex items-center gap-1 rounded-md border border-white/[0.08] bg-[#161C2B] px-2 py-1 text-[11px] font-medium text-slate-300 transition hover:border-cyan-400/35 hover:text-cyan-200 disabled:cursor-not-allowed disabled:opacity-45"
          >
            {isPinging ? (
              <Loader2 className="h-3 w-3 animate-spin text-cyan-400" />
            ) : (
              <Activity className="h-3 w-3 text-cyan-400" />
            )}
            <span>{isPinging ? "探测中" : "Ping 测速"}</span>
          </button>
        </div>

        {/* 3 Scene Presets Selector */}
        <div className="mt-4 space-y-2.5">
          <div className="flex items-center justify-between">
            <span className="text-[11px] font-medium text-slate-400">
              画质场景预设
            </span>
            <button
              type="button"
              onClick={onOpenAdvanced}
              className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] text-slate-400 transition hover:bg-white/[0.05] hover:text-cyan-300"
            >
              <SlidersHorizontal className="h-3 w-3" />
              <span>高级参数</span>
              {isCustomized && (
                <span
                  title="已自定义参数"
                  className="h-1.5 w-1.5 rounded-full bg-cyan-400"
                />
              )}
            </button>
          </div>

          <div className="grid grid-cols-3 gap-1.5">
            {presets.map((preset) => {
              const active = options.preset === preset.id;
              return (
                <button
                  key={preset.id}
                  type="button"
                  onClick={() => onSelectPreset(preset.id)}
                  className={`flex flex-col items-start rounded-xl border px-2.5 py-2 text-left transition ${
                    active
                      ? "border-cyan-400/45 bg-cyan-400/[0.11] text-cyan-100 shadow-[inset_0_0_0_1px_rgba(34,211,238,0.18)]"
                      : "border-white/[0.07] bg-[#0B0E14]/55 text-slate-400 hover:border-white/[0.15] hover:text-slate-200"
                  }`}
                >
                  <div className="flex w-full items-center justify-between gap-1">
                    <span className="truncate text-[11px] font-semibold">
                      {preset.name.split(" ")[0]}
                    </span>
                    {preset.is_default && (
                      <span className="rounded bg-cyan-400/15 px-1 py-0.5 text-[9px] font-medium text-cyan-300">
                        默认
                      </span>
                    )}
                  </div>
                  <span className="tabular-metric mt-0.5 text-[10px] opacity-85">
                    {preset.id === "saver_1080p"
                      ? "1080p"
                      : `${preset.height}p${preset.fps}`}
                  </span>
                </button>
              );
            })}
          </div>

          {/* Active Spec Summary Line */}
          <div className="rounded-xl border border-white/[0.06] bg-[#0B0E14]/55 px-3 py-2 text-[11px] leading-relaxed">
            <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1">
              <div className="tabular-metric flex items-center gap-1.5 text-slate-200">
                <span>
                  {options.width}×{options.height}
                </span>
                <span className="text-slate-600">·</span>
                <span>{options.fps}fps</span>
                <span className="text-slate-600">·</span>
                <span>{bitrateMbps} Mbps</span>
                <span className="text-slate-600">·</span>
                <span className="text-cyan-200">{codecLabel}</span>
              </div>
              <div className="flex items-center gap-1.5 text-[10px] text-slate-300">
                <span className="rounded bg-white/[0.05] px-1.5 py-0.5">
                  {options.absolute_mouse ? "1:1 绝对鼠标" : "相对鼠标"}
                </span>
                <span className="rounded bg-white/[0.05] px-1.5 py-0.5">
                  {windowModeLabel(options.window_mode)}
                </span>
              </div>
            </div>

            {options.preset === "smooth_1440p120" && (
              <p className="mt-1 text-[10px] text-amber-300/90">
                需被控端硬编、控制端硬解与本地显示器均支持 120Hz 且链路畅通。
              </p>
            )}
            {options.preset === "saver_1080p" && (
              <p className="mt-1 text-[10px] text-slate-400">
                低码率起步，适合弱网或临时 DERP 中转，可在高级参数中进一步下调码率。
              </p>
            )}
            {options.preset === "office_1440p60" && selectedPreset && (
              <p className="mt-1 text-[10px] text-slate-400">
                SDR 诚实使用 HEVC 8-bit · 内置原生窗口与顶置 HUD · V-Sync 默认关。
              </p>
            )}
          </div>
        </div>
      </div>

      {/* Primary Action Footer */}
      <div className="mt-5 border-t border-white/[0.07] pt-4">
        {activeSession ? (
          <div className="space-y-2">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2 text-xs text-emerald-300">
                <span className="h-2 w-2 animate-pulse rounded-full bg-emerald-400 shadow-[0_0_8px_rgba(16,185,129,0.9)]" />
                <span className="font-medium">原生串流中</span>
                <span className="tabular-metric text-[11px] text-slate-400">
                  {activeSession.width}×{activeSession.height}@{activeSession.fps}
                </span>
              </div>

              <button
                type="button"
                onClick={onOpenShortcuts}
                className="inline-flex items-center gap-1 rounded-lg border border-white/[0.08] bg-white/[0.04] px-2 py-1 text-[11px] text-slate-300 transition hover:border-cyan-400/35 hover:text-cyan-200"
              >
                <Keyboard className="h-3 w-3" />
                <span>快捷键</span>
              </button>
            </div>

            <button
              type="button"
              disabled={isDisconnecting}
              onClick={onDisconnect}
              className="flex w-full items-center justify-center gap-2 rounded-xl border border-rose-500/35 bg-rose-500/15 px-4 py-2.5 text-xs font-semibold text-rose-200 transition hover:border-rose-400/60 hover:bg-rose-500/25 disabled:opacity-50"
            >
              {isDisconnecting ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <Power className="h-3.5 w-3.5" />
              )}
              <span>本地断开会话</span>
            </button>
            <p className="text-center text-[10px] text-slate-500">
              仅关闭本机原生串流窗口，保留远端桌面与正在运行的应用
            </p>
          </div>
        ) : peer.paired || canZeroPinConnect ? (
          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={!peer.online || isConnecting}
              onClick={onConnect}
              className="flex flex-1 items-center justify-center gap-2 rounded-xl bg-cyan-400 px-4 py-2.5 text-xs font-semibold text-slate-950 shadow-[0_0_24px_-6px_rgba(34,211,238,0.65)] transition hover:bg-cyan-300 disabled:cursor-not-allowed disabled:bg-slate-800 disabled:text-slate-500 disabled:shadow-none"
            >
              {isConnecting ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <Play className="h-3.5 w-3.5 fill-current" />
              )}
              <span>
                {!peer.online
                  ? "设备离线"
                  : isConnecting
                    ? canZeroPinConnect
                      ? "自动配对并连接..."
                      : "正在建立原生串流..."
                    : "连接桌面"}
              </span>
            </button>

            {canZeroPinConnect && (
              <button
                type="button"
                disabled={isConnecting}
                onClick={onStartPairing}
                title="目标为其他 Tailscale 账号、关闭免 PIN 或第三方宿主时，点击使用 4 位 PIN 手动配对"
                className="inline-flex shrink-0 items-center gap-1 rounded-xl border border-white/[0.1] bg-[#0B0E14]/75 px-3 py-2.5 text-xs font-medium text-slate-300 transition hover:border-cyan-400/40 hover:text-cyan-200 disabled:cursor-not-allowed disabled:opacity-50"
              >
                <KeyRound className="h-3.5 w-3.5 text-cyan-300" />
                <span>PIN 配对</span>
              </button>
            )}
          </div>
        ) : (
          <button
            type="button"
            disabled={!peer.online}
            onClick={onStartPairing}
            className="flex w-full items-center justify-center gap-2 rounded-xl border border-cyan-400/40 bg-cyan-400/12 px-4 py-2.5 text-xs font-semibold text-cyan-200 transition hover:bg-cyan-400/20 disabled:cursor-not-allowed disabled:border-white/[0.08] disabled:bg-slate-800/70 disabled:text-slate-500"
          >
            <KeyRound className="h-3.5 w-3.5" />
            <span>{peer.online ? "发起安全配对" : "设备离线（无法配对）"}</span>
          </button>
        )}
      </div>
    </article>
  );
};
