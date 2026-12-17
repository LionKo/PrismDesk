import React, { useEffect, useId, useRef, useState } from "react";
import {
  Activity,
  Check,
  KeyRound,
  Keyboard,
  Loader2,
  Monitor,
  MoreVertical,
  Power,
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
  wallpaperDataUrl?: string | null;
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

export function isRemoteControlSupported(peer: TailscalePeer): boolean {
  if (peer.paired) return true;
  const lower = peer.os.trim().toLowerCase();
  return lower.startsWith("win") || lower === "lan";
}

function formatRttActionLabel(peer: TailscalePeer): string {
  if (!peer.online) return "离线";
  if (peer.tailscale_rtt_ms !== null && Number.isFinite(peer.tailscale_rtt_ms)) {
    const ms =
      peer.tailscale_rtt_ms < 10
        ? peer.tailscale_rtt_ms.toFixed(1)
        : Math.round(peer.tailscale_rtt_ms);
    if (
      peer.connection_type === "derp" ||
      peer.connection_type === "peer_relay"
    ) {
      return `${ms}ms 中转`;
    }
    return `${ms}ms`;
  }
  return "测速";
}

function FallbackSilkCover({
  hostname,
  active,
}: {
  hostname: string;
  active: boolean;
}) {
  const uid = useId().replace(/:/g, "");
  let hash = 0;
  for (let i = 0; i < hostname.length; i++) {
    hash = (hash * 31 + hostname.charCodeAt(i)) | 0;
  }
  const variant = active ? Math.abs(hash) % 2 : 2;

  if (variant === 2) {
    return (
      <svg
        viewBox="0 0 640 340"
        preserveAspectRatio="xMidYMid slice"
        className="h-full w-full"
        aria-hidden="true"
      >
        <defs>
          <linearGradient id={`${uid}-obg`} x1="0" y1="0" x2="1" y2="1">
            <stop offset="0%" stopColor="#1E232E" />
            <stop offset="100%" stopColor="#131720" />
          </linearGradient>
          <linearGradient id={`${uid}-os1`} x1="0%" y1="100%" x2="100%" y2="0%">
            <stop offset="0%" stopColor="#475569" stopOpacity="0.08" />
            <stop offset="55%" stopColor="#94A3B8" stopOpacity="0.24" />
            <stop offset="100%" stopColor="#334155" stopOpacity="0.06" />
          </linearGradient>
          <filter id={`${uid}-oblur`}>
            <feGaussianBlur stdDeviation="10" />
          </filter>
        </defs>
        <rect width="640" height="340" fill={`url(#${uid}-obg)`} />
        <path
          d="M-30 270 C130 205, 250 85, 430 112 C545 128, 600 176, 680 145 L680 280 L-30 280 Z"
          fill={`url(#${uid}-os1)`}
          filter={`url(#${uid}-oblur)`}
        />
      </svg>
    );
  }

  if (variant === 1) {
    return (
      <svg
        viewBox="0 0 640 340"
        preserveAspectRatio="xMidYMid slice"
        className="h-full w-full"
        aria-hidden="true"
      >
        <defs>
          <linearGradient id={`${uid}-tbg`} x1="0" y1="0" x2="1" y2="1">
            <stop offset="0%" stopColor="#06191E" />
            <stop offset="50%" stopColor="#0B333C" />
            <stop offset="100%" stopColor="#0A1626" />
          </linearGradient>
          <linearGradient id={`${uid}-ts1`} x1="0%" y1="100%" x2="100%" y2="0%">
            <stop offset="0%" stopColor="#0F766E" stopOpacity="0.15" />
            <stop offset="48%" stopColor="#2DD4BF" stopOpacity="0.65" />
            <stop offset="82%" stopColor="#CCFBF1" stopOpacity="0.82" />
            <stop offset="100%" stopColor="#0284C7" stopOpacity="0.2" />
          </linearGradient>
          <linearGradient id={`${uid}-ts2`} x1="20%" y1="0%" x2="90%" y2="100%">
            <stop offset="0%" stopColor="#A5F3FC" stopOpacity="0.65" />
            <stop offset="55%" stopColor="#0EA5E9" stopOpacity="0.48" />
            <stop offset="100%" stopColor="#0F172A" stopOpacity="0.2" />
          </linearGradient>
          <filter id={`${uid}-tblur`}>
            <feGaussianBlur stdDeviation="8" />
          </filter>
        </defs>
        <rect width="640" height="340" fill={`url(#${uid}-tbg)`} />
        <path
          d="M-40 270 C120 198, 250 72, 425 96 C540 112, 605 170, 680 132 L680 280 C540 285, 415 208, 255 245 C130 275, 45 305, -40 270 Z"
          fill={`url(#${uid}-ts1)`}
          filter={`url(#${uid}-tblur)`}
        />
        <path
          d="M40 325 C165 200, 315 122, 480 148 C575 162, 630 212, 680 198 L680 340 L40 340 Z"
          fill={`url(#${uid}-ts2)`}
          opacity="0.68"
        />
      </svg>
    );
  }

  return (
    <svg
      viewBox="0 0 640 340"
      preserveAspectRatio="xMidYMid slice"
      className="h-full w-full"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id={`${uid}-bg1`} x1="0" y1="0" x2="1" y2="1">
          <stop offset="0%" stopColor="#051025" />
          <stop offset="45%" stopColor="#0B224B" />
          <stop offset="100%" stopColor="#071124" />
        </linearGradient>
        <radialGradient id={`${uid}-ga`} cx="56%" cy="38%" r="52%">
          <stop offset="0%" stopColor="#38BDF8" stopOpacity="0.72" />
          <stop offset="52%" stopColor="#2563EB" stopOpacity="0.34" />
          <stop offset="100%" stopColor="#0B224B" stopOpacity="0" />
        </radialGradient>
        <radialGradient id={`${uid}-gb`} cx="30%" cy="68%" r="45%">
          <stop offset="0%" stopColor="#818CF8" stopOpacity="0.5" />
          <stop offset="65%" stopColor="#1E3A8A" stopOpacity="0.16" />
          <stop offset="100%" stopColor="#051025" stopOpacity="0" />
        </radialGradient>
        <linearGradient id={`${uid}-w1`} x1="0%" y1="100%" x2="100%" y2="0%">
          <stop offset="0%" stopColor="#1D4ED8" stopOpacity="0.1" />
          <stop offset="42%" stopColor="#38BDF8" stopOpacity="0.62" />
          <stop offset="76%" stopColor="#BAE6FD" stopOpacity="0.88" />
          <stop offset="100%" stopColor="#60A5FA" stopOpacity="0.18" />
        </linearGradient>
        <linearGradient id={`${uid}-w2`} x1="15%" y1="0%" x2="90%" y2="100%">
          <stop offset="0%" stopColor="#E0F2FE" stopOpacity="0.72" />
          <stop offset="45%" stopColor="#3B82F6" stopOpacity="0.58" />
          <stop offset="100%" stopColor="#1E1B4B" stopOpacity="0.15" />
        </linearGradient>
        <linearGradient id={`${uid}-w3`} x1="0%" y1="50%" x2="100%" y2="50%">
          <stop offset="0%" stopColor="#0EA5E9" stopOpacity="0" />
          <stop offset="50%" stopColor="#7DD3FC" stopOpacity="0.48" />
          <stop offset="100%" stopColor="#6366F1" stopOpacity="0.12" />
        </linearGradient>
        <filter id={`${uid}-sblur`}>
          <feGaussianBlur stdDeviation="20" />
        </filter>
        <filter id={`${uid}-fblur`}>
          <feGaussianBlur stdDeviation="6" />
        </filter>
      </defs>
      <rect width="640" height="340" fill={`url(#${uid}-bg1)`} />
      <ellipse
        cx="360"
        cy="130"
        rx="310"
        ry="185"
        fill={`url(#${uid}-ga)`}
        filter={`url(#${uid}-sblur)`}
      />
      <ellipse
        cx="190"
        cy="235"
        rx="250"
        ry="150"
        fill={`url(#${uid}-gb)`}
        filter={`url(#${uid}-sblur)`}
      />
      <path
        d="M-40 275 C110 215, 225 65, 405 88 C525 104, 595 162, 680 128 L680 265 C555 280, 420 202, 265 242 C145 272, 45 310, -40 275 Z"
        fill={`url(#${uid}-w1)`}
        filter={`url(#${uid}-fblur)`}
      />
      <path
        d="M35 315 C155 190, 295 112, 465 138 C565 154, 620 210, 675 195 L675 340 L35 340 Z"
        fill={`url(#${uid}-w2)`}
        opacity="0.72"
      />
      <path
        d="M-20 218 C145 148, 315 198, 495 96 C575 50, 625 68, 675 55 L675 112 C565 148, 465 195, 310 212 C165 228, 70 250, -20 218 Z"
        fill={`url(#${uid}-w3)`}
        filter={`url(#${uid}-fblur)`}
      />
    </svg>
  );
}

export const DeviceCard: React.FC<DeviceCardProps> = ({
  peer,
  wallpaperDataUrl,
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
  const needsManualPin =
    remoteSupported && peer.online && !peer.paired && !canZeroPinConnect;
  const coverClickable =
    !controllingThisHost &&
    !connecting &&
    !disconnecting &&
    (isConnected || canConnect || needsManualPin);
  const coverActive = isConnected || (peer.online && remoteSupported);

  const hasOverflowActions =
    peer.online || (remoteSupported && !peer.paired && peer.online) || peer.paired;

  const handleCoverClick = () => {
    if (!coverClickable) return;
    if (isConnected) {
      onDisconnect();
    } else if (canConnect) {
      onConnect();
    } else if (needsManualPin) {
      onStartPairing();
    }
  };

  const statusPill = isConnected
    ? {
        label: "串流中",
        cls: "bg-blue-600 text-white",
        dot: "bg-white",
      }
    : !peer.online
      ? {
          label: "离线",
          cls: "bg-slate-900/[0.07] text-slate-500 dark:bg-white/[0.08] dark:text-slate-400",
          dot: "bg-slate-400",
        }
      : !remoteSupported
        ? {
            label: "暂不支持",
            cls: "bg-slate-900/[0.07] text-slate-500 dark:bg-white/[0.08] dark:text-slate-400",
            dot: "bg-slate-400",
          }
        : {
            label: "在线",
            cls: "bg-[#1B1F27] text-white dark:bg-white/[0.13] dark:text-slate-50",
            dot: "bg-emerald-400",
          };

  return (
    <div className="pd-view-enter flex flex-col gap-4">
      {/* Title Row: [● 在线] HOSTNAME [⋮] */}
      <div className="flex items-center gap-2.5">
        <span
          className={`inline-flex h-6 shrink-0 items-center gap-1.5 rounded-full px-2.5 text-[11.5px] font-semibold ${statusPill.cls}`}
        >
          <span className={`h-1.5 w-1.5 rounded-full ${statusPill.dot}`} />
          <span>{statusPill.label}</span>
        </span>

        <h1
          title={peer.hostname}
          className="min-w-0 truncate text-[21px] leading-tight font-bold tracking-[-0.02em] text-slate-900 dark:text-slate-50"
        >
          {peer.hostname}
        </h1>

        {hasOverflowActions && (
          <div ref={menuRef} className="relative shrink-0">
            <button
              type="button"
              onClick={() => {
                setPresetOpen(false);
                setMenuOpen((v) => !v);
              }}
              aria-label="更多"
              className="inline-flex h-7 w-7 items-center justify-center rounded-lg text-slate-500 transition-colors hover:bg-slate-900/[0.05] hover:text-slate-900 dark:text-slate-400 dark:hover:bg-white/[0.07] dark:hover:text-slate-100"
            >
              <MoreVertical className="h-4 w-4" />
            </button>

            {menuOpen && (
              <div className="pd-popover absolute top-full left-0 z-40 mt-1 w-40">
                {peer.online && (
                  <button
                    type="button"
                    disabled={pinging}
                    onClick={() => {
                      setMenuOpen(false);
                      onPing();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-900/[0.045] disabled:opacity-40 dark:text-slate-200 dark:hover:bg-white/[0.06]"
                  >
                    <Activity className="h-3.5 w-3.5 text-slate-400" />
                    <span>{pinging ? "测速中…" : "测速"}</span>
                  </button>
                )}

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

                {peer.paired && (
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
                )}
              </div>
            )}
          </div>
        )}
      </div>

      {/* Unified UU Hero Card (Full-Bleed Real Wallpaper Cover + Flush Action Strip) */}
      <section className="flex flex-col rounded-xl border border-slate-900/[0.08] bg-white shadow-[0_2px_14px_-6px_rgba(15,23,42,0.08)] dark:border-white/[0.08] dark:bg-[#1B202C] dark:shadow-[0_12px_32px_-12px_rgba(0,0,0,0.55)]">
        {/* Clickable Full-Bleed Cover */}
        <button
          type="button"
          onClick={handleCoverClick}
          disabled={!coverClickable}
          className={`group relative block aspect-[16/8.4] max-h-[340px] w-full overflow-hidden rounded-t-[11px] bg-[#0F172A] text-center focus:outline-none ${
            coverClickable ? "cursor-pointer" : "cursor-default"
          }`}
        >
          {/* Wallpaper Visual (Real Remote Host Wallpaper with Smooth Fallback) */}
          <div
            className={`absolute inset-0 transition-transform duration-300 ease-out ${
              coverClickable ? "group-hover:scale-[1.025]" : ""
            }`}
          >
            <FallbackSilkCover hostname={peer.hostname} active={coverActive} />
            {wallpaperDataUrl && (
              <img
                src={wallpaperDataUrl}
                alt=""
                className={`absolute inset-0 h-full w-full object-cover transition-opacity duration-300 ${
                  coverActive ? "opacity-100" : "opacity-45 grayscale-[35%]"
                }`}
              />
            )}
          </div>

          {/* Subtle Bottom Vignette Scrim for Unboxed White CTA Legibility */}
          <div
            aria-hidden="true"
            className="pointer-events-none absolute inset-0 bg-gradient-to-b from-black/[0.02] via-black/[0.08] to-black/60"
          />

          {/* Live Stream Telemetry Pill (only while streaming) */}
          {isConnected && (
            <span className="tabular-metric absolute top-3 right-3 inline-flex items-center gap-1.5 rounded-full border border-white/15 bg-slate-950/60 px-2.5 py-1 font-mono text-[11px] font-semibold text-white backdrop-blur-md">
              <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-emerald-400" />
              <span>
                {liveTelemetry
                  ? `${Math.round(liveTelemetry.live_fps)}fps · ${liveTelemetry.rtt_ms.toFixed(0)}ms · ${(liveTelemetry.received_bitrate_kbps / 1000).toFixed(0)}M`
                  : `${activeSession?.height}p · ${activeSession?.fps}fps`}
              </span>
            </span>
          )}

          {/* Centered Unboxed CTA Text (UU Signature) */}
          <span
            className={`absolute bottom-5 left-1/2 inline-flex -translate-x-1/2 items-center gap-1.5 text-[15px] font-medium tracking-[0.02em] whitespace-nowrap drop-shadow-[0_2px_10px_rgba(0,0,0,0.6)] ${
              coverClickable ? "text-white" : "text-white/70"
            }`}
          >
            {connecting ? (
              <>
                <Loader2 className="h-4 w-4 animate-spin" />
                <span>连接中…</span>
              </>
            ) : disconnecting ? (
              <>
                <Loader2 className="h-4 w-4 animate-spin" />
                <span>断开中…</span>
              </>
            ) : isConnected ? (
              <span>断开连接</span>
            ) : controllingThisHost ? (
              <span>正在远控本机</span>
            ) : !remoteSupported ? (
              <span>暂不支持</span>
            ) : !peer.online ? (
              <span>设备离线</span>
            ) : needsManualPin ? (
              <>
                <span>PIN 配对</span>
                <span className="inline-block transition-transform duration-200 group-hover:translate-x-1">
                  →
                </span>
              </>
            ) : (
              <>
                <span>进入桌面</span>
                <span className="inline-block transition-transform duration-200 group-hover:translate-x-1">
                  →
                </span>
              </>
            )}
          </span>
        </button>

        {/* Flush Attached Bottom Action Bar */}
        <div className="flex h-[50px] items-center rounded-b-[11px] border-t border-slate-900/[0.06] bg-white dark:border-white/[0.06] dark:bg-[#1B202C]">
          {/* Cell 1: Quality Preset Selector */}
          <div ref={presetRef} className="relative flex h-full flex-1">
            <button
              type="button"
              disabled={!remoteSupported || (!peer.online && !isConnected)}
              onClick={() => {
                setMenuOpen(false);
                setPresetOpen((v) => !v);
              }}
              className="flex h-full w-full items-center justify-center gap-1.5 rounded-bl-[11px] text-[12.5px] font-medium text-slate-800 transition-colors hover:bg-slate-900/[0.04] disabled:cursor-not-allowed disabled:opacity-35 dark:text-slate-200 dark:hover:bg-white/[0.05]"
            >
              <Monitor className="h-3.5 w-3.5 text-slate-500 dark:text-slate-400" />
              <span className="tabular-metric truncate">
                {currentPreset
                  ? getShortPresetLabel(currentPreset, options, isCustomized)
                  : "原画 1:1"}
              </span>
              {isCustomized && (
                <span className="h-1.5 w-1.5 rounded-full bg-blue-500" />
              )}
            </button>

            {presetOpen && (
              <div className="pd-popover absolute top-full left-2 z-40 mt-1.5 max-h-[42vh] w-56 overflow-y-auto">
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
              </div>
            )}
          </div>

          <span className="h-4 w-px shrink-0 bg-slate-900/[0.08] dark:bg-white/[0.08]" />

          {/* Cell 2: Advanced Quality Drawer */}
          <button
            type="button"
            disabled={!remoteSupported}
            onClick={onOpenAdvanced}
            className="flex h-full flex-1 items-center justify-center gap-1.5 text-[12.5px] font-medium text-slate-800 transition-colors hover:bg-slate-900/[0.04] disabled:cursor-not-allowed disabled:opacity-35 dark:text-slate-200 dark:hover:bg-white/[0.05]"
          >
            <SlidersHorizontal className="h-3.5 w-3.5 text-slate-500 dark:text-slate-400" />
            <span>高级画质</span>
          </button>

          <span className="h-4 w-px shrink-0 bg-slate-900/[0.08] dark:bg-white/[0.08]" />

          {/* Cell 3: Live Latency / Ping */}
          <button
            type="button"
            disabled={!peer.online || pinging}
            onClick={onPing}
            className="flex h-full flex-1 items-center justify-center gap-1.5 text-[12.5px] font-medium text-slate-800 transition-colors hover:bg-slate-900/[0.04] disabled:cursor-not-allowed disabled:opacity-35 dark:text-slate-200 dark:hover:bg-white/[0.05]"
          >
            <Activity className="h-3.5 w-3.5 text-slate-500 dark:text-slate-400" />
            <span className="tabular-metric font-mono text-[12px]">
              {pinging ? "测速中…" : formatRttActionLabel(peer)}
            </span>
          </button>

          <span className="h-4 w-px shrink-0 bg-slate-900/[0.08] dark:bg-white/[0.08]" />

          {/* Cell 4: Remote Power */}
          <button
            type="button"
            disabled={!remoteSupported || !peer.online}
            onClick={() => onOpenRemotePower("shutdown")}
            className="flex h-full flex-1 items-center justify-center gap-1.5 text-[12.5px] font-medium text-slate-800 transition-colors hover:bg-slate-900/[0.04] disabled:cursor-not-allowed disabled:opacity-35 dark:text-slate-200 dark:hover:bg-white/[0.05]"
          >
            <Power className="h-3.5 w-3.5 text-slate-500 dark:text-slate-400" />
            <span>远程电源</span>
          </button>

          <span className="h-4 w-px shrink-0 bg-slate-900/[0.08] dark:bg-white/[0.08]" />

          {/* Cell 5: Compact Shortcuts Icon */}
          <button
            type="button"
            onClick={onOpenShortcuts}
            title="快捷键"
            aria-label="快捷键"
            className="flex h-full w-12 shrink-0 items-center justify-center rounded-br-[11px] text-slate-500 transition-colors hover:bg-slate-900/[0.04] hover:text-slate-900 dark:text-slate-400 dark:hover:bg-white/[0.05] dark:hover:text-slate-100"
          >
            <Keyboard className="h-4 w-4" />
          </button>
        </div>
      </section>
    </div>
  );
};
