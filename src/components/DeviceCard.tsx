import React, { useEffect, useRef, useState } from "react";
import {
  Activity,
  Check,
  ChevronDown,
  KeyRound,
  Keyboard,
  Loader2,
  Lock,
  MoreHorizontal,
  Play,
  Power,
  RotateCcw,
  SlidersHorizontal,
  Trash2,
} from "lucide-react";
import type {
  ActiveSession,
  QualityPreset,
  QualityPresetId,
  StreamLaunchOptions,
  StreamTelemetrySnapshot,
  TailscalePeer,
} from "../types/prismdesk";
import { isTailscaleIpAddress } from "../lib/tauri";
import type { SelectablePowerAction } from "./RemotePowerModal";

interface DeviceCardProps {
  peer: TailscalePeer;
  presets: QualityPreset[];
  options: StreamLaunchOptions;
  isCustomized: boolean;
  activeSession?: ActiveSession;
  sessionTelemetry?: StreamTelemetrySnapshot | null;
  controllingThisHost?: boolean;
  pinging: boolean;
  connecting: boolean;
  disconnecting: boolean;
  onSelectPreset: (presetId: QualityPresetId) => void;
  onConnect: () => void;
  onDisconnect: () => void;
  onStartPairing: () => void;
  onOpenAdvanced: () => void;
  onOpenShortcuts: () => void;
  onPing: () => void;
  onOpenRemotePower: (action: SelectablePowerAction) => void;
  onRevokePairing: () => void;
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

function getOsLabel(os: string): string {
  const lower = os.trim().toLowerCase();
  if (lower.startsWith("win")) return "Windows";
  if (lower.includes("mac") || lower.includes("darwin")) return "macOS";
  if (lower.includes("ios")) return "iOS";
  if (lower.includes("android")) return "Android";
  if (lower.includes("linux")) return "Linux";
  if (lower.includes("freebsd")) return "FreeBSD";
  if (lower === "lan") return "局域网";
  return os || "Desktop";
}

export function isRemoteControlSupported(peer: TailscalePeer): boolean {
  if (peer.paired) return true;
  const lower = peer.os.trim().toLowerCase();
  return lower.startsWith("win") || lower === "lan";
}

function formatRouteStatus(peer: TailscalePeer): {
  text: string;
  tone: "emerald" | "amber" | "muted";
} {
  if (!peer.online) {
    return { text: "离线", tone: "muted" };
  }
  const rtt =
    peer.tailscale_rtt_ms !== null
      ? `${peer.tailscale_rtt_ms < 10 ? peer.tailscale_rtt_ms.toFixed(1) : Math.round(peer.tailscale_rtt_ms)}ms`
      : null;

  if (
    peer.connection_type === "derp" ||
    peer.connection_type === "peer_relay"
  ) {
    return {
      text: rtt ? `${rtt} · 中转` : "中转",
      tone: "amber",
    };
  }
  return {
    text: rtt ?? "在线",
    tone: "emerald",
  };
}

function getWallpaperStyle(
  hostname: string,
  active: boolean
): React.CSSProperties {
  if (!active) {
    return {
      background:
        "radial-gradient(ellipse 70% 70% at 50% 20%, rgba(148, 163, 184, 0.14), transparent 65%), linear-gradient(145deg, #1E2430 0%, #151923 100%)",
    };
  }
  let hash = 0;
  for (let i = 0; i < hostname.length; i++) {
    hash = (hash * 31 + hostname.charCodeAt(i)) | 0;
  }
  const variant = Math.abs(hash) % 3;
  if (variant === 1) {
    return {
      background:
        "radial-gradient(ellipse 75% 75% at 20% 22%, rgba(45, 212, 191, 0.38), transparent 58%), radial-gradient(ellipse 75% 75% at 85% 84%, rgba(59, 130, 246, 0.42), transparent 58%), linear-gradient(135deg, #0D1729 0%, #115E59 52%, #1E293B 100%)",
    };
  }
  if (variant === 2) {
    return {
      background:
        "radial-gradient(ellipse 75% 75% at 78% 20%, rgba(129, 140, 248, 0.44), transparent 58%), radial-gradient(ellipse 75% 75% at 18% 82%, rgba(56, 189, 248, 0.36), transparent 58%), linear-gradient(135deg, #17153B 0%, #2E236C 48%, #0F172A 100%)",
    };
  }
  return {
    background:
      "radial-gradient(ellipse 75% 75% at 86% 18%, rgba(56, 189, 248, 0.45), transparent 58%), radial-gradient(ellipse 75% 75% at 14% 88%, rgba(129, 140, 248, 0.44), transparent 58%), linear-gradient(135deg, #131E46 0%, #1D3B9C 48%, #0E172A 100%)",
  };
}

export const DeviceCard: React.FC<DeviceCardProps> = ({
  peer,
  presets,
  options,
  isCustomized,
  activeSession,
  sessionTelemetry,
  controllingThisHost = false,
  pinging,
  connecting,
  disconnecting,
  onSelectPreset,
  onConnect,
  onDisconnect,
  onStartPairing,
  onOpenAdvanced,
  onOpenShortcuts,
  onPing,
  onOpenRemotePower,
  onRevokePairing,
}) => {
  const [menuOpen, setMenuOpen] = useState(false);
  const [presetOpen, setPresetOpen] = useState(false);

  const menuRef = useRef<HTMLDivElement>(null);
  const presetRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    setMenuOpen(false);
    setPresetOpen(false);
  }, [peer.tailscale_ip]);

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

  const liveRoute = activeSession?.network_route;
  const route = formatRouteStatus(
    liveRoute
      ? {
          ...peer,
          online: true,
          connection_type: liveRoute,
          tailscale_rtt_ms:
            activeSession.transport_mode !== "lan" &&
            peer.connection_type === liveRoute
              ? peer.tailscale_rtt_ms
              : null,
        }
      : peer
  );
  const currentPreset =
    presets.find((p) => p.id === options.preset) ?? presets[0];
  const remoteSupported = isRemoteControlSupported(peer);
  const isConnected = Boolean(activeSession);
  const liveTelemetry =
    activeSession &&
    sessionTelemetry &&
    sessionTelemetry.host_ip === activeSession.host_ip
      ? sessionTelemetry
      : null;

  const canZeroPinConnect =
    remoteSupported &&
    !peer.paired &&
    peer.online &&
    isTailscaleIpAddress(peer.tailscale_ip);
  const canConnect =
    remoteSupported && peer.online && (peer.paired || canZeroPinConnect);
  const stageActive = isConnected || (peer.online && remoteSupported);

  const hasOverflowActions =
    peer.online || (remoteSupported && peer.online) || peer.paired;

  const routeDotClass =
    route.tone === "emerald"
      ? "bg-emerald-400 shadow-[0_0_7px_#34D399]"
      : route.tone === "amber"
        ? "bg-amber-400 shadow-[0_0_6px_#FBBF24]"
        : "bg-slate-400";

  return (
    <div className="pd-view-enter flex h-full min-h-0 flex-col gap-5">
      {/* Minimal Device Header: Hostname + Essential Action Buttons */}
      <div className="flex shrink-0 items-center justify-between gap-4">
        <h1
          title={peer.hostname}
          className="min-w-0 truncate text-[24px] leading-tight font-bold tracking-[-0.025em] text-slate-900 dark:text-slate-50"
        >
          {peer.hostname}
        </h1>

        <div className="flex shrink-0 items-center gap-2">
          <button
            type="button"
            disabled={!remoteSupported}
            onClick={onOpenAdvanced}
            className="inline-flex h-9 items-center gap-1.5 rounded-[10px] border border-slate-900/[0.08] bg-white px-3 text-[12.5px] font-medium text-slate-600 transition hover:border-slate-900/[0.15] hover:text-slate-950 disabled:cursor-not-allowed disabled:opacity-35 dark:border-white/[0.08] dark:bg-[#171D2A] dark:text-slate-300 dark:hover:border-white/[0.16] dark:hover:text-white"
          >
            <SlidersHorizontal className="h-3.5 w-3.5" />
            <span>画质</span>
          </button>

          <button
            type="button"
            disabled={!remoteSupported || !peer.online}
            onClick={() => onOpenRemotePower("shutdown")}
            className="inline-flex h-9 items-center gap-1.5 rounded-[10px] border border-slate-900/[0.08] bg-white px-3 text-[12.5px] font-medium text-slate-600 transition hover:border-slate-900/[0.15] hover:text-slate-950 disabled:cursor-not-allowed disabled:opacity-35 dark:border-white/[0.08] dark:bg-[#171D2A] dark:text-slate-300 dark:hover:border-white/[0.16] dark:hover:text-white"
          >
            <Power className="h-3.5 w-3.5" />
            <span>电源</span>
          </button>

          {hasOverflowActions && (
            <div ref={menuRef} className="relative">
              <button
                type="button"
                onClick={() => {
                  setPresetOpen(false);
                  setMenuOpen((v) => !v);
                }}
                aria-label="更多"
                className="inline-flex h-9 w-9 items-center justify-center rounded-[10px] border border-slate-900/[0.08] bg-white text-slate-500 transition hover:border-slate-900/[0.15] hover:text-slate-950 dark:border-white/[0.08] dark:bg-[#171D2A] dark:text-slate-400 dark:hover:border-white/[0.16] dark:hover:text-white"
              >
                <MoreHorizontal className="h-4 w-4" />
              </button>

              {menuOpen && (
                <div className="pd-popover absolute top-full right-0 z-40 mt-1.5 w-44">
                  <button
                    type="button"
                    disabled={!peer.online || pinging}
                    onClick={() => {
                      setMenuOpen(false);
                      onPing();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-900/[0.045] disabled:cursor-not-allowed disabled:opacity-40 dark:text-slate-200 dark:hover:bg-white/[0.06]"
                  >
                    <Activity className="h-3.5 w-3.5 text-slate-400" />
                    <span>{pinging ? "测速中…" : "测速"}</span>
                  </button>

                  {remoteSupported && !peer.paired && peer.online && (
                    <button
                      type="button"
                      onClick={() => {
                        setMenuOpen(false);
                        onStartPairing();
                      }}
                      className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-900/[0.045] dark:text-slate-200 dark:hover:bg-white/[0.06]"
                    >
                      <KeyRound className="h-3.5 w-3.5 text-slate-400" />
                      <span>PIN 配对</span>
                    </button>
                  )}

                  {remoteSupported && peer.online && (
                    <>
                      <div className="my-1 border-t border-slate-900/[0.06] dark:border-white/[0.07]" />
                      <button
                        type="button"
                        onClick={() => {
                          setMenuOpen(false);
                          onOpenRemotePower("lock");
                        }}
                        className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-900/[0.045] dark:text-slate-200 dark:hover:bg-white/[0.06]"
                      >
                        <Lock className="h-3.5 w-3.5 text-slate-400" />
                        <span>锁屏</span>
                      </button>
                      <button
                        type="button"
                        onClick={() => {
                          setMenuOpen(false);
                          onOpenRemotePower("reboot");
                        }}
                        className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-900/[0.045] dark:text-slate-200 dark:hover:bg-white/[0.06]"
                      >
                        <RotateCcw className="h-3.5 w-3.5 text-slate-400" />
                        <span>重启</span>
                      </button>
                      <button
                        type="button"
                        onClick={() => {
                          setMenuOpen(false);
                          onOpenRemotePower("shutdown");
                        }}
                        className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-rose-600 transition hover:bg-rose-500/[0.08] dark:text-rose-400 dark:hover:bg-rose-500/15"
                      >
                        <Power className="h-3.5 w-3.5" />
                        <span>关机</span>
                      </button>
                    </>
                  )}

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
          )}
        </div>
      </div>

      {/* Single-Device Hero Visual Canvas */}
      <section
        style={getWallpaperStyle(peer.hostname, stageActive)}
        className={`relative flex min-h-[340px] flex-1 flex-col justify-between overflow-hidden rounded-[22px] p-5 transition-shadow duration-200 ${
          isConnected
            ? "shadow-[0_0_0_2.5px_rgba(37,99,235,0.85),0_18px_44px_-14px_rgba(15,23,42,0.32)] dark:shadow-[0_0_0_2.5px_rgba(59,130,246,0.9),0_22px_50px_-14px_rgba(0,0,0,0.75)]"
            : "shadow-[0_14px_38px_-14px_rgba(15,23,42,0.24),0_0_0_1px_rgba(15,23,42,0.06)] dark:shadow-[0_18px_46px_-14px_rgba(0,0,0,0.72),0_0_0_1px_rgba(255,255,255,0.08)]"
        }`}
      >
        {/* Diagonal Light Sheen */}
        <div
          aria-hidden="true"
          className="pointer-events-none absolute inset-0"
          style={{
            background:
              "linear-gradient(115deg, transparent 32%, rgba(255, 255, 255, 0.075) 49%, transparent 66%)",
          }}
        />

        {/* Stylized Minimal Desktop Silhouette */}
        <div
          aria-hidden="true"
          className={`pointer-events-none absolute inset-x-10 top-16 bottom-9 flex flex-col gap-3.5 rounded-[15px] border border-white/[0.17] bg-white/[0.08] p-4 backdrop-blur-[8px] transition-opacity duration-200 ${
            stageActive ? "opacity-100" : "opacity-30"
          }`}
        >
          <div className="flex items-center justify-between">
            <span className="h-1.5 w-20 rounded-full bg-white/30" />
            <div className="flex items-center gap-1.5">
              <span className="h-[3px] w-2.5 rounded-full bg-white/40" />
              <span className="h-[3px] w-2.5 rounded-full bg-white/40" />
              <span className="h-[3px] w-2.5 rounded-full bg-white/40" />
            </div>
          </div>

          <div className="grid flex-1 grid-cols-[110px_1fr] gap-3.5">
            <div className="flex flex-col gap-2.5 rounded-xl bg-white/[0.08] p-3">
              <span className="h-1.5 w-3/4 rounded-full bg-white/25" />
              <span className="h-1.5 w-11/12 rounded-full bg-white/15" />
              <span className="h-1.5 w-3/5 rounded-full bg-white/10" />
            </div>
            <div className="flex flex-col justify-center gap-3 px-2">
              <span className="h-2 w-4/5 rounded-full bg-white/20" />
              <span className="h-2 w-3/5 rounded-full bg-white/15" />
              <span className="h-2 w-2/3 rounded-full bg-white/10" />
            </div>
          </div>
        </div>

        {/* Minimal Centered Taskbar */}
        <div
          aria-hidden="true"
          className="pointer-events-none absolute inset-x-0 bottom-0 flex h-5 items-center justify-center gap-2 border-t border-white/10 bg-[#080C16]/50"
        >
          <span className="h-2 w-2 rounded-[2px] bg-blue-400" />
          <span className="h-2 w-2 rounded-[2px] bg-white/55" />
          <span className="h-2 w-2 rounded-[2px] bg-white/55" />
          <span className="h-2 w-2 rounded-[2px] bg-white/55" />
        </div>

        {/* Top Overlay: OS Pill & Latency / Telemetry Pill */}
        <div className="relative z-10 flex items-center justify-between gap-2">
          <span className="inline-flex items-center rounded-full border border-white/15 bg-slate-950/45 px-3 py-1 text-[11.5px] font-semibold text-white/95 backdrop-blur-md">
            {getOsLabel(peer.os)}
          </span>

          {isConnected ? (
            <span className="tabular-metric inline-flex items-center gap-2 rounded-full border border-blue-300/50 bg-blue-600/90 px-3 py-1 font-mono text-[11.5px] font-semibold text-white backdrop-blur-md">
              <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-emerald-300" />
              <span>
                {liveTelemetry
                  ? `${Math.round(liveTelemetry.live_fps)}fps · ${liveTelemetry.rtt_ms.toFixed(0)}ms · ${(liveTelemetry.received_bitrate_kbps / 1000).toFixed(0)}M`
                  : `${activeSession?.height}p · ${activeSession?.fps}fps`}
              </span>
            </span>
          ) : (
            <button
              type="button"
              disabled={!peer.online || pinging}
              onClick={onPing}
              className="tabular-metric inline-flex items-center gap-1.5 rounded-full border border-white/15 bg-slate-950/45 px-3 py-1 text-[11.5px] font-semibold text-white/95 backdrop-blur-md transition enabled:hover:bg-slate-950/70 disabled:cursor-default"
            >
              <span className={`h-1.5 w-1.5 rounded-full ${routeDotClass}`} />
              <span>{pinging ? "测速中…" : route.text}</span>
            </button>
          )}
        </div>

        {/* Center-Bottom Floating Action Dock */}
        <div className="relative z-20 mb-4 flex items-center justify-center gap-2.5">
          {isConnected ? (
            <>
              <button
                type="button"
                disabled={disconnecting}
                onClick={onDisconnect}
                className="inline-flex h-11 items-center gap-2 rounded-full border border-rose-400/50 bg-rose-600/90 px-6 text-[13.5px] font-bold text-white shadow-[0_10px_24px_-6px_rgba(225,29,72,0.55)] backdrop-blur-md transition hover:bg-rose-600 active:scale-[0.985] disabled:opacity-55"
              >
                {disconnecting ? (
                  <Loader2 className="h-4 w-4 animate-spin" />
                ) : (
                  <Power className="h-4 w-4" />
                )}
                <span>{disconnecting ? "断开中…" : "断开"}</span>
              </button>

              <button
                type="button"
                onClick={onOpenShortcuts}
                className="inline-flex h-11 items-center gap-1.5 rounded-full border border-white/20 bg-slate-950/55 px-4 text-[12.5px] font-semibold text-white/95 backdrop-blur-md transition hover:bg-slate-950/75"
              >
                <Keyboard className="h-3.5 w-3.5" />
                <span>快捷键</span>
              </button>
            </>
          ) : controllingThisHost ? (
            <span className="inline-flex h-10 select-none items-center gap-2 rounded-full border border-amber-400/40 bg-amber-950/65 px-5 text-[13px] font-semibold text-amber-200 backdrop-blur-md">
              <Lock className="h-3.5 w-3.5" />
              <span>正在远控本机</span>
            </span>
          ) : connecting ? (
            <button
              type="button"
              disabled
              className="inline-flex h-11 items-center gap-2 rounded-full bg-gradient-to-br from-blue-600 to-blue-500 px-7 text-[14px] font-bold text-white opacity-90 shadow-[0_10px_28px_-4px_rgba(37,99,235,0.68)]"
            >
              <Loader2 className="h-4 w-4 animate-spin" />
              <span>连接中…</span>
            </button>
          ) : !remoteSupported ? (
            <span className="inline-flex h-10 select-none items-center rounded-full border border-white/15 bg-slate-950/60 px-5 text-[13px] font-semibold text-white/75 backdrop-blur-md">
              暂不支持
            </span>
          ) : !peer.online ? (
            <span className="inline-flex h-10 select-none items-center rounded-full border border-white/15 bg-slate-950/60 px-5 text-[13px] font-semibold text-white/75 backdrop-blur-md">
              离线
            </span>
          ) : (
            <>
              {canConnect ? (
                <button
                  type="button"
                  onClick={onConnect}
                  className="inline-flex h-11 items-center gap-2 rounded-full bg-gradient-to-br from-blue-600 to-blue-500 px-7 text-[14px] font-bold text-white shadow-[0_10px_28px_-4px_rgba(37,99,235,0.68),inset_0_1px_0_rgba(255,255,255,0.22)] transition hover:-translate-y-0.5 hover:brightness-105 active:translate-y-0 active:scale-[0.985]"
                >
                  <Play className="h-3.5 w-3.5 fill-current" />
                  <span>进入桌面</span>
                </button>
              ) : (
                <button
                  type="button"
                  onClick={onStartPairing}
                  className="inline-flex h-11 items-center gap-2 rounded-full bg-gradient-to-br from-amber-500 to-amber-400 px-6 text-[14px] font-bold text-slate-950 shadow-[0_10px_28px_-4px_rgba(245,158,11,0.55)] transition hover:-translate-y-0.5 hover:brightness-105 active:translate-y-0"
                >
                  <KeyRound className="h-4 w-4" />
                  <span>PIN 配对</span>
                </button>
              )}

              {/* Preset Selector Pill */}
              <div ref={presetRef} className="relative">
                <button
                  type="button"
                  onClick={() => {
                    setMenuOpen(false);
                    setPresetOpen((v) => !v);
                  }}
                  className="inline-flex h-11 items-center gap-1.5 rounded-full border border-white/20 bg-slate-950/55 px-4 text-[12.5px] font-semibold text-white/95 backdrop-blur-md transition hover:bg-slate-950/75"
                >
                  <span className="tabular-metric">
                    {currentPreset
                      ? getShortPresetLabel(currentPreset, options, isCustomized)
                      : "原画 1:1"}
                  </span>
                  {isCustomized && (
                    <span className="h-1.5 w-1.5 rounded-full bg-blue-400" />
                  )}
                  <ChevronDown className="h-3.5 w-3.5 opacity-80" />
                </button>

                {presetOpen && (
                  <div className="pd-popover absolute right-0 bottom-full z-40 mb-2 max-h-[45vh] w-56 overflow-y-auto">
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
                              ? "bg-blue-500/10 font-semibold text-blue-600 dark:bg-blue-500/15 dark:text-blue-300"
                              : "text-slate-700 hover:bg-slate-900/[0.045] dark:text-slate-300 dark:hover:bg-white/[0.06]"
                          }`}
                        >
                          <div>
                            <div>{p.name}</div>
                            <div className="tabular-metric font-mono text-[10px] opacity-65">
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
                      className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-600 transition hover:bg-slate-900/[0.045] hover:text-slate-900 dark:text-slate-300 dark:hover:bg-white/[0.06]"
                    >
                      <SlidersHorizontal className="h-3.5 w-3.5 text-slate-400" />
                      <span>高级画质</span>
                    </button>
                  </div>
                )}
              </div>
            </>
          )}
        </div>
      </section>
    </div>
  );
};
