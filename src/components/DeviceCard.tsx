import React, { useEffect, useRef, useState } from "react";
import {
  Activity,
  Check,
  ChevronDown,
  Copy,
  KeyRound,
  Laptop,
  Loader2,
  Lock,
  Monitor,
  MoreHorizontal,
  Play,
  Power,
  RotateCcw,
  SlidersHorizontal,
  Terminal,
  Trash2,
} from "lucide-react";
import type {
  ActiveSession,
  QualityPreset,
  QualityPresetId,
  StreamLaunchOptions,
  TailscalePeer,
} from "../types/prismdesk";
import { isTailscaleIpAddress } from "../lib/tauri";
import type { SelectablePowerAction } from "./RemotePowerModal";

interface DeviceCardProps {
  peer: TailscalePeer;
  viewMode: "grid" | "list";
  presets: QualityPreset[];
  options: StreamLaunchOptions;
  isCustomized: boolean;
  activeSession?: ActiveSession;
  controllingThisHost?: boolean;
  pinging: boolean;
  connecting: boolean;
  disconnecting: boolean;
  onSelectPreset: (presetId: QualityPresetId) => void;
  onConnect: () => void;
  onDisconnect: () => void;
  onStartPairing: () => void;
  onOpenAdvanced: () => void;
  onPing: () => void;
  onOpenRemotePower: (action: SelectablePowerAction) => void;
  onRevokePairing: () => void;
  onNotify: (msg: string) => void;
}

function getShortPresetLabel(
  preset: QualityPreset,
  options: StreamLaunchOptions,
  isCustomized: boolean
): string {
  if (
    isCustomized &&
    (options.width !== preset.width ||
      options.height !== preset.height ||
      options.fps !== preset.fps)
  ) {
    return `${options.height}p${options.fps}`;
  }
  if (preset.id === "native_ultra") return "原画 1:1";
  if (preset.id === "office_1440p60") return "2K 60";
  if (preset.id === "smooth_1440p120") return "2K 120";
  if (preset.id === "esports_low_latency") return "144Hz";
  if (preset.id === "ultra_4k60") return "4K 60";
  if (preset.id === "saver_1080p") return "1080p";
  return `${preset.height}p${preset.fps}`;
}

function getOsIcon(os: string) {
  const lower = os.toLowerCase();
  if (
    lower.includes("mac") ||
    lower.includes("darwin") ||
    lower.includes("ios")
  ) {
    return Laptop;
  }
  if (lower.includes("linux")) {
    return Terminal;
  }
  return Monitor;
}

function getOsLabel(os: string): string {
  const lower = os.trim().toLowerCase();
  if (lower.includes("win")) return "Windows";
  if (lower.includes("mac") || lower.includes("darwin")) return "macOS";
  if (lower.includes("ios")) return "iOS";
  if (lower.includes("android")) return "Android";
  if (lower.includes("linux")) return "Linux";
  if (lower.includes("freebsd")) return "FreeBSD";
  if (lower === "lan") return "局域网";
  return os || "Desktop";
}

function isRemoteControlSupported(peer: TailscalePeer): boolean {
  if (peer.paired) return true;
  const lower = peer.os.trim().toLowerCase();
  return lower.includes("win") || lower === "lan";
}

function formatRouteStatus(peer: TailscalePeer): {
  text: string;
  hint: string;
  tone: "emerald" | "amber" | "muted";
} {
  if (!peer.online) {
    return { text: "离线", hint: "设备离线", tone: "muted" };
  }
  const rtt =
    peer.tailscale_rtt_ms !== null
      ? `${peer.tailscale_rtt_ms < 10 ? peer.tailscale_rtt_ms.toFixed(1) : Math.round(peer.tailscale_rtt_ms)}ms`
      : null;

  if (peer.connection_type === "direct") {
    return {
      text: rtt ?? "直连",
      hint: rtt ? `直连 ${rtt} · 点击测速` : "直连 · 点击测速",
      tone: "emerald",
    };
  }
  if (
    peer.connection_type === "derp" ||
    peer.connection_type === "peer_relay"
  ) {
    return {
      text: rtt ? `${rtt} · 中转` : "中转",
      hint: "经由中继节点 · 点击测速",
      tone: "amber",
    };
  }
  return {
    text: rtt ?? "在线",
    hint: "在线 · 点击测速",
    tone: "emerald",
  };
}

export const DeviceCard: React.FC<DeviceCardProps> = ({
  peer,
  viewMode,
  presets,
  options,
  isCustomized,
  activeSession,
  controllingThisHost = false,
  pinging,
  connecting,
  disconnecting,
  onSelectPreset,
  onConnect,
  onDisconnect,
  onStartPairing,
  onOpenAdvanced,
  onPing,
  onOpenRemotePower,
  onRevokePairing,
  onNotify,
}) => {
  const [copiedIp, setCopiedIp] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const [presetOpen, setPresetOpen] = useState(false);

  const menuRef = useRef<HTMLDivElement>(null);
  const presetRef = useRef<HTMLDivElement>(null);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    if (!menuOpen && !presetOpen) return;
    const handlePointerDown = (e: MouseEvent) => {
      if (
        menuOpen &&
        menuRef.current &&
        !menuRef.current.contains(e.target as Node)
      ) {
        setMenuOpen(false);
      }
      if (
        presetOpen &&
        presetRef.current &&
        !presetRef.current.contains(e.target as Node)
      ) {
        setPresetOpen(false);
      }
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setMenuOpen(false);
        setPresetOpen(false);
      }
    };
    document.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [menuOpen, presetOpen]);

  const OsIcon = getOsIcon(peer.os);
  // A peer list refresh can lag behind the stream, especially after a route change.
  const liveRoute = activeSession?.network_route;
  const route = formatRouteStatus(
    liveRoute
      ? {
          ...peer,
          online: true,
          connection_type: liveRoute,
          tailscale_rtt_ms:
            activeSession.transport_mode !== "lan" && peer.connection_type === liveRoute
              ? peer.tailscale_rtt_ms
              : null,
        }
      : peer,
  );
  const currentPreset =
    presets.find((p) => p.id === options.preset) ?? presets[0];
  const remoteSupported = isRemoteControlSupported(peer);
  const isConnected = Boolean(activeSession);
  const canZeroPinConnect =
    remoteSupported &&
    !peer.paired &&
    peer.online &&
    isTailscaleIpAddress(peer.tailscale_ip);
  const canConnect =
    remoteSupported && peer.online && (peer.paired || canZeroPinConnect);

  const handleCopyIp = async () => {
    try {
      await navigator.clipboard.writeText(peer.tailscale_ip);
      setCopiedIp(true);
      onNotify(`已复制 ${peer.hostname} 的地址 ${peer.tailscale_ip}`);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedIp(false);
        copyTimerRef.current = null;
      }, 1800);
    } catch {
      onNotify("剪贴板不可用");
    }
  };

  const routeDotClass =
    route.tone === "emerald"
      ? "bg-emerald-500"
      : route.tone === "amber"
        ? "bg-amber-500"
        : "bg-slate-300 dark:bg-slate-600";

  const routeTextClass =
    route.tone === "amber"
      ? "text-amber-600 dark:text-amber-400"
      : route.tone === "emerald"
        ? "text-slate-600 dark:text-slate-300"
        : "text-slate-400 dark:text-slate-500";

  const renderPrimaryButton = (compact = false) => {
    const baseSize = compact
      ? "h-8 px-3.5 text-xs"
      : "h-8 flex-1 px-3.5 text-xs";

    if (isConnected) {
      return (
        <button
          type="button"
          onClick={onDisconnect}
          disabled={disconnecting}
          className={`inline-flex items-center justify-center gap-1.5 rounded-lg border border-rose-500/25 bg-rose-500/[0.08] font-medium text-rose-600 transition hover:bg-rose-500/[0.14] disabled:opacity-50 dark:border-rose-500/30 dark:bg-rose-500/15 dark:text-rose-300 dark:hover:bg-rose-500/25 ${baseSize}`}
        >
          {disconnecting ? (
            <Loader2 className="h-3.5 w-3.5 animate-spin" />
          ) : (
            <Power className="h-3.5 w-3.5" />
          )}
          <span>{disconnecting ? "断开中…" : "断开"}</span>
        </button>
      );
    }

    if (controllingThisHost) {
      return (
        <span
          title="该设备正在远控本机，已禁止反向远控以防止双端显示器黑屏死锁"
          className={`inline-flex cursor-not-allowed select-none items-center justify-center gap-1.5 rounded-lg border border-amber-500/30 bg-amber-500/[0.08] font-medium text-amber-700 dark:border-amber-500/35 dark:bg-amber-500/15 dark:text-amber-300 ${baseSize}`}
        >
          <Lock className="h-3 w-3" />
          <span>正在远控本机</span>
        </span>
      );
    }

    if (connecting) {
      return (
        <button
          type="button"
          disabled
          className={`inline-flex items-center justify-center gap-1.5 rounded-lg bg-blue-600/85 font-medium text-white dark:bg-blue-500/85 ${baseSize}`}
        >
          <Loader2 className="h-3.5 w-3.5 animate-spin" />
          <span>连接中…</span>
        </button>
      );
    }

    if (!remoteSupported) {
      return (
        <span
          title={`${getOsLabel(peer.os)} 设备暂不支持作为远控被控端`}
          className={`inline-flex select-none items-center justify-center rounded-lg border border-slate-900/[0.06] font-normal text-slate-400 dark:border-white/[0.06] dark:text-slate-500 ${baseSize}`}
        >
          暂不支持
        </span>
      );
    }

    if (!peer.online) {
      return (
        <span
          className={`inline-flex select-none items-center justify-center rounded-lg border border-slate-900/[0.06] font-normal text-slate-400 dark:border-white/[0.06] dark:text-slate-500 ${baseSize}`}
        >
          离线
        </span>
      );
    }

    if (canConnect) {
      return (
        <button
          type="button"
          onClick={onConnect}
          className={`inline-flex items-center justify-center gap-1.5 rounded-lg bg-blue-600 font-medium text-white shadow-[0_1px_2px_rgba(37,99,235,0.28)] transition hover:bg-blue-700 active:scale-[0.99] dark:bg-blue-500 dark:hover:bg-blue-400 ${baseSize}`}
        >
          <Play className="h-3 w-3 fill-current" />
          <span>连接</span>
        </button>
      );
    }

    return (
      <button
        type="button"
        onClick={onStartPairing}
        className={`inline-flex items-center justify-center gap-1.5 rounded-lg border border-amber-500/30 bg-amber-500/[0.09] font-medium text-amber-700 transition hover:bg-amber-500/[0.16] dark:border-amber-500/35 dark:bg-amber-500/15 dark:text-amber-300 dark:hover:bg-amber-500/25 ${baseSize}`}
      >
        <KeyRound className="h-3.5 w-3.5" />
        <span>配对</span>
      </button>
    );
  };

  const renderPresetSelector = () => {
    if (!remoteSupported) return null;
    return (
      <div ref={presetRef} className="relative">
        <button
          type="button"
          onClick={() => {
            setMenuOpen(false);
            setPresetOpen((v) => !v);
          }}
          title="切换串流画质预设"
          className="inline-flex h-8 items-center gap-1 rounded-lg bg-slate-900/[0.035] px-2.5 text-[11.5px] font-medium text-slate-600 transition hover:bg-slate-900/[0.07] hover:text-slate-900 dark:bg-white/[0.045] dark:text-slate-300 dark:hover:bg-white/[0.09] dark:hover:text-slate-100"
        >
          <span className="tabular-metric">
            {currentPreset
              ? getShortPresetLabel(currentPreset, options, isCustomized)
              : "原画 1:1"}
          </span>
          {isCustomized && (
            <span
              className="h-1.5 w-1.5 rounded-full bg-blue-600 dark:bg-blue-400"
              title="已自定义高级参数"
            />
          )}
          <ChevronDown className="h-3 w-3 text-slate-400" />
        </button>

        {presetOpen && (
          <div className="absolute right-0 bottom-full z-30 mb-1.5 w-56 overflow-hidden rounded-xl border border-slate-900/[0.08] bg-white p-1.5 shadow-popover dark:border-white/[0.1] dark:bg-[#1C202B]">
            <div className="px-2.5 py-1 text-[10px] font-medium tracking-wide text-slate-400 dark:text-slate-500">
              画质预设
            </div>
            {presets.map((p) => {
              const active = p.id === options.preset;
              return (
                <button
                  key={p.id}
                  type="button"
                  onClick={() => {
                    onSelectPreset(p.id);
                    setPresetOpen(false);
                  }}
                  className={`flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-left text-xs transition ${
                    active
                      ? "bg-blue-500/10 font-medium text-blue-600 dark:bg-blue-500/15 dark:text-blue-300"
                      : "text-slate-700 hover:bg-slate-900/[0.04] dark:text-slate-300 dark:hover:bg-white/[0.06]"
                  }`}
                >
                  <div>
                    <div>{p.name}</div>
                    <div className="tabular-metric text-[10px] opacity-65">
                      {p.width}×{p.height} · {p.fps}fps ·{" "}
                      {(p.bitrate_kbps / 1000).toFixed(0)}M
                    </div>
                  </div>
                  {active && <Check className="h-3.5 w-3.5 shrink-0" />}
                </button>
              );
            })}
            <div className="my-1 border-t border-slate-900/[0.06] dark:border-white/[0.07]" />
            <button
              type="button"
              onClick={() => {
                setPresetOpen(false);
                onOpenAdvanced();
              }}
              className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-600 transition hover:bg-slate-900/[0.04] hover:text-slate-900 dark:text-slate-300 dark:hover:bg-white/[0.06]"
            >
              <SlidersHorizontal className="h-3.5 w-3.5 text-slate-400" />
              <span>高级画质设置…</span>
            </button>
          </div>
        )}
      </div>
    );
  };

  const renderMoreMenu = () => (
    <div ref={menuRef} className="relative">
      <button
        type="button"
        onClick={() => {
          setPresetOpen(false);
          setMenuOpen((v) => !v);
        }}
        aria-label={`更多操作 · ${peer.hostname}`}
        className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-slate-400 transition hover:bg-slate-900/[0.05] hover:text-slate-700 dark:text-slate-500 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
      >
        <MoreHorizontal className="h-4 w-4" />
      </button>

      {menuOpen && (
        <div className="absolute right-0 bottom-full z-30 mb-1.5 w-44 overflow-hidden rounded-xl border border-slate-900/[0.08] bg-white p-1.5 shadow-popover dark:border-white/[0.1] dark:bg-[#1C202B]">
          <button
            type="button"
            onClick={() => {
              setMenuOpen(false);
              onOpenAdvanced();
            }}
            className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-900/[0.04] dark:text-slate-200 dark:hover:bg-white/[0.06]"
          >
            <SlidersHorizontal className="h-3.5 w-3.5 text-slate-400" />
            <span>高级画质设置</span>
          </button>

          <button
            type="button"
            disabled={!peer.online || pinging}
            onClick={() => {
              setMenuOpen(false);
              onPing();
            }}
            className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-900/[0.04] disabled:cursor-not-allowed disabled:opacity-40 dark:text-slate-200 dark:hover:bg-white/[0.06]"
          >
            <Activity className="h-3.5 w-3.5 text-slate-400" />
            <span>{pinging ? "测速中…" : "测试延迟"}</span>
          </button>

          {!peer.paired && peer.online && (
            <button
              type="button"
              onClick={() => {
                setMenuOpen(false);
                onStartPairing();
              }}
              className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-900/[0.04] dark:text-slate-200 dark:hover:bg-white/[0.06]"
            >
              <KeyRound className="h-3.5 w-3.5 text-slate-400" />
              <span>手动 PIN 配对</span>
            </button>
          )}

          <div className="my-1 border-t border-slate-900/[0.06] dark:border-white/[0.07]" />

          <button
            type="button"
            disabled={!peer.online || !remoteSupported}
            onClick={() => {
              setMenuOpen(false);
              onOpenRemotePower("shutdown");
            }}
            className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-rose-600 transition hover:bg-rose-500/[0.08] disabled:cursor-not-allowed disabled:opacity-40 dark:text-rose-400 dark:hover:bg-rose-500/15"
          >
            <Power className="h-3.5 w-3.5" />
            <span>远程关机</span>
          </button>

          <button
            type="button"
            disabled={!peer.online || !remoteSupported}
            onClick={() => {
              setMenuOpen(false);
              onOpenRemotePower("reboot");
            }}
            className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-900/[0.04] disabled:cursor-not-allowed disabled:opacity-40 dark:text-slate-200 dark:hover:bg-white/[0.06]"
          >
            <RotateCcw className="h-3.5 w-3.5 text-slate-400" />
            <span>远程重启</span>
          </button>

          <button
            type="button"
            disabled={!peer.online || !remoteSupported}
            onClick={() => {
              setMenuOpen(false);
              onOpenRemotePower("lock");
            }}
            className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-900/[0.04] disabled:cursor-not-allowed disabled:opacity-40 dark:text-slate-200 dark:hover:bg-white/[0.06]"
          >
            <Lock className="h-3.5 w-3.5 text-slate-400" />
            <span>远程锁屏</span>
          </button>

          {peer.paired && (
            <>
              <div className="my-1 border-t border-slate-900/[0.06] dark:border-white/[0.07]" />
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false);
                  onRevokePairing();
                }}
                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-500 transition hover:bg-rose-500/[0.08] hover:text-rose-600 dark:text-slate-400 dark:hover:bg-rose-500/15 dark:hover:text-rose-400"
              >
                <Trash2 className="h-3.5 w-3.5" />
                <span>撤销配对</span>
              </button>
            </>
          )}
        </div>
      )}
    </div>
  );

  // Compact List Layout
  if (viewMode === "list") {
    return (
      <div
        className={`pd-card-interactive flex flex-wrap items-center justify-between gap-3 px-4 py-2.5 ${
          isConnected
            ? "border-blue-500/45 ring-1 ring-blue-500/15 dark:border-blue-500/50"
            : !peer.online
              ? "opacity-75"
              : ""
        }`}
      >
        <div className="flex min-w-0 items-center gap-3">
          <div
            className={`relative flex h-9 w-9 shrink-0 items-center justify-center rounded-lg ${
              isConnected
                ? "bg-blue-600 text-white"
                : "bg-slate-900/[0.04] text-slate-500 dark:bg-white/[0.06] dark:text-slate-400"
            }`}
          >
            <OsIcon className="h-[18px] w-[18px]" />
            <span
              className={`absolute -right-0.5 -bottom-0.5 h-2 w-2 rounded-full ring-2 ring-white dark:ring-[#161922] ${
                isConnected
                  ? "bg-blue-400"
                  : peer.online
                    ? "bg-emerald-500"
                    : "bg-slate-300 dark:bg-slate-600"
              }`}
            />
          </div>

          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <h3 className="truncate text-[13.5px] font-semibold text-slate-900 dark:text-slate-100">
                {peer.hostname}
              </h3>
              {isConnected && (
                <span className="inline-flex shrink-0 items-center gap-1 text-[10.5px] font-medium text-blue-600 dark:text-blue-400">
                  <span className="h-1.5 w-1.5 rounded-full bg-blue-500" />
                  <span>串流中</span>
                </span>
              )}
              <button
                type="button"
                disabled={!peer.online || pinging}
                onClick={onPing}
                title={route.hint}
                className={`tabular-metric inline-flex shrink-0 items-center gap-1.5 rounded px-1.5 py-0.5 text-[11px] font-medium transition hover:bg-slate-900/[0.04] disabled:cursor-default disabled:hover:bg-transparent dark:hover:bg-white/[0.05] ${routeTextClass}`}
              >
                <span className={`h-1.5 w-1.5 rounded-full ${routeDotClass}`} />
                <span>{pinging ? "测速中…" : route.text}</span>
              </button>
            </div>

            <div className="mt-0.5 flex items-center gap-1.5 text-[11.5px] text-slate-400 dark:text-slate-500">
              <button
                type="button"
                onClick={handleCopyIp}
                title="点击复制 IP"
                className="group tabular-metric inline-flex items-center font-mono text-slate-500 transition hover:text-blue-600 dark:text-slate-400 dark:hover:text-blue-400"
              >
                <span>{peer.tailscale_ip}</span>
                {copiedIp ? (
                  <Check className="ml-1 h-3 w-3 shrink-0 text-emerald-500" />
                ) : (
                  <Copy className="h-3 w-0 shrink-0 overflow-hidden opacity-0 transition-all duration-150 group-hover:ml-1 group-hover:w-3 group-hover:opacity-75" />
                )}
              </button>
              <span>·</span>
              <span>{getOsLabel(peer.os)}</span>
            </div>
          </div>
        </div>

        <div className="flex items-center gap-1.5">
          {renderPresetSelector()}
          {renderPrimaryButton(true)}
          {renderMoreMenu()}
        </div>
      </div>
    );
  }

  // Clean Minimalist Grid Card Layout
  return (
    <div
      className={`pd-card-interactive flex flex-col justify-between p-4 ${
        isConnected
          ? "border-blue-500/45 ring-1 ring-blue-500/15 dark:border-blue-500/50"
          : !peer.online
            ? "opacity-75"
            : ""
      }`}
    >
      {/* Header: Neutral Emblem + Hostname/IP+OS + Light Latency Text */}
      <div className="flex items-start justify-between gap-2.5">
        <div className="flex min-w-0 items-center gap-3">
          <div
            className={`relative flex h-9 w-9 shrink-0 items-center justify-center rounded-lg transition-colors ${
              isConnected
                ? "bg-blue-600 text-white"
                : "bg-slate-900/[0.04] text-slate-500 dark:bg-white/[0.06] dark:text-slate-400"
            }`}
          >
            <OsIcon className="h-[18px] w-[18px]" />
            <span
              className={`absolute -right-0.5 -bottom-0.5 h-2 w-2 rounded-full ring-2 ring-white dark:ring-[#161922] ${
                isConnected
                  ? "bg-blue-400"
                  : peer.online
                    ? "bg-emerald-500"
                    : "bg-slate-300 dark:bg-slate-600"
              }`}
            />
          </div>

          <div className="min-w-0">
            <div className="flex items-center gap-1.5">
              <h3 className="truncate text-[14px] font-semibold tracking-[-0.01em] text-slate-900 dark:text-slate-100">
                {peer.hostname}
              </h3>
              {isConnected && (
                <span className="inline-flex shrink-0 items-center gap-1 text-[10.5px] font-medium text-blue-600 dark:text-blue-400">
                  <span className="h-1.5 w-1.5 rounded-full bg-blue-500" />
                  <span>串流中</span>
                </span>
              )}
            </div>

            <div className="mt-0.5 flex items-center gap-1.5 text-[11.5px] text-slate-400 dark:text-slate-500">
              <button
                type="button"
                onClick={handleCopyIp}
                title="点击复制 IP"
                className="group tabular-metric inline-flex min-w-0 items-center font-mono text-slate-500 transition hover:text-blue-600 dark:text-slate-400 dark:hover:text-blue-400"
              >
                <span className="truncate">{peer.tailscale_ip}</span>
                {copiedIp ? (
                  <Check className="ml-1 h-3 w-3 shrink-0 text-emerald-500" />
                ) : (
                  <Copy className="h-3 w-0 shrink-0 overflow-hidden opacity-0 transition-all duration-150 group-hover:ml-1 group-hover:w-3 group-hover:opacity-75" />
                )}
              </button>
              <span className="shrink-0">·</span>
              <span className="shrink-0">{getOsLabel(peer.os)}</span>
            </div>
          </div>
        </div>

        <button
          type="button"
          disabled={!peer.online || pinging}
          onClick={onPing}
          title={route.hint}
          className={`tabular-metric inline-flex shrink-0 items-center gap-1.5 rounded-md px-1.5 py-0.5 text-[11px] font-medium transition hover:bg-slate-900/[0.04] disabled:cursor-default disabled:hover:bg-transparent dark:hover:bg-white/[0.05] ${routeTextClass}`}
        >
          <span className={`h-1.5 w-1.5 rounded-full ${routeDotClass}`} />
          <span>{pinging ? "测速中…" : route.text}</span>
        </button>
      </div>

      {/* Bottom Action Row: Primary CTA is the unmistakable focal point */}
      <div className="mt-4 flex items-center gap-1.5">
        {renderPrimaryButton(false)}
        {renderPresetSelector()}
        {renderMoreMenu()}
      </div>
    </div>
  );
};
