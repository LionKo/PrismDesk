import React, { useMemo, useState } from "react";
import {
  ArrowUpCircle,
  ChevronRight,
  Laptop,
  Loader2,
  LogIn,
  Monitor,
  Moon,
  RefreshCw,
  Search,
  Settings,
  Sun,
  Terminal,
  X,
} from "lucide-react";
import type {
  ActiveSession,
  PreflightReport,
  TailscalePeer,
  TailscaleStatus,
  UnifiedHostStatus,
} from "../types/prismdesk";
import { isPeerControllingThisHost } from "../lib/tauri";
import { isRemoteControlSupported } from "./DeviceCard";

const prismDeskIcon = new URL("../../src-tauri/icons/icon.svg", import.meta.url)
  .href;

export type NavTab = "devices" | "host" | "settings";
export type ThemeMode = "light" | "dark";

interface SidebarProps {
  activeTab: NavTab;
  onSelectTab: (tab: NavTab) => void;
  selectedPeerIp: string | null;
  onSelectPeer: (peerIp: string) => void;
  activeSessions: ActiveSession[];
  connectingIps: Record<string, boolean>;
  tailscaleStatus: TailscaleStatus | null;
  hostStatus: UnifiedHostStatus | null;
  preflightReport: PreflightReport | null;
  theme: ThemeMode;
  onToggleTheme: () => void;
  isRefreshing: boolean;
  onRefresh: () => void;
  onOpenTailscaleLogin: () => void;
  isDemoMode: boolean;
  appVersion: string | null;
  availableUpdateVersion: string | null;
  onOpenUpdate: () => void;
}

function getPeerOsIcon(os: string) {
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

function formatCompactRtt(rtt: number | null): string | null {
  if (rtt === null || !Number.isFinite(rtt)) return null;
  return `${rtt < 10 ? rtt.toFixed(1) : Math.round(rtt)}ms`;
}

function getAccountInitials(email: string | null | undefined, fallback: string): string {
  const clean = (email ?? "").trim();
  if (clean) {
    const local = clean.split("@")[0] ?? clean;
    const parts = local.split(/[._-]+/).filter(Boolean);
    if (parts.length >= 2) {
      return `${parts[0][0]}${parts[1][0]}`.toUpperCase();
    }
    return local.slice(0, 2).toUpperCase();
  }
  return fallback.slice(0, 2).toUpperCase();
}

export const Sidebar: React.FC<SidebarProps> = ({
  activeTab,
  onSelectTab,
  selectedPeerIp,
  onSelectPeer,
  activeSessions,
  connectingIps,
  tailscaleStatus,
  hostStatus,
  preflightReport,
  theme,
  onToggleTheme,
  isRefreshing,
  onRefresh,
  onOpenTailscaleLogin,
  isDemoMode,
  appVersion,
  availableUpdateVersion,
  onOpenUpdate,
}) => {
  const [searchQuery, setSearchQuery] = useState("");

  const peers = tailscaleStatus?.peers ?? [];
  const onlinePeerCount = peers.filter((p) => p.online).length;
  const pendingPairCount = hostStatus?.pending_pair_requests?.length ?? 0;

  const activeSessionIps = useMemo(
    () => new Set(activeSessions.map((s) => s.host_ip)),
    [activeSessions]
  );

  const { primaryPeers, secondaryPeers } = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    const filtered = peers
      .filter((peer) => {
        if (!q) return true;
        return (
          peer.hostname.toLowerCase().includes(q) ||
          peer.os.toLowerCase().includes(q) ||
          peer.tailscale_ip.toLowerCase().includes(q)
        );
      })
      .sort((a, b) => {
        const aActive = activeSessionIps.has(a.tailscale_ip) ? 1 : 0;
        const bActive = activeSessionIps.has(b.tailscale_ip) ? 1 : 0;
        if (aActive !== bActive) return bActive - aActive;
        if (a.online !== b.online) return a.online ? -1 : 1;
        if (a.paired !== b.paired) return a.paired ? -1 : 1;
        return a.hostname.localeCompare(b.hostname);
      });

    const primary: TailscalePeer[] = [];
    const secondary: TailscalePeer[] = [];
    for (const peer of filtered) {
      const ip = peer.tailscale_ip;
      const isPrimary =
        activeSessionIps.has(ip) ||
        Boolean(connectingIps[ip]) ||
        (peer.online &&
          isRemoteControlSupported(peer) &&
          !isPeerControllingThisHost(peer, hostStatus));
      (isPrimary ? primary : secondary).push(peer);
    }
    return { primaryPeers: primary, secondaryPeers: secondary };
  }, [peers, searchQuery, activeSessionIps, connectingIps, hostStatus]);

  const tsReady = Boolean(
    tailscaleStatus?.installed &&
      tailscaleStatus?.running &&
      tailscaleStatus?.logged_in
  );
  const tsReconnecting = Boolean(
    tailscaleStatus &&
      !tailscaleStatus.logged_in &&
      !tailscaleStatus.needs_login &&
      (tailscaleStatus.backend_state === "Starting" ||
        tailscaleStatus.backend_state === "NoState")
  );
  const diagOverall = preflightReport?.overall ?? null;
  const activeProvider = tailscaleStatus?.active_provider ?? "embedded_tsnet";
  const providerShortName =
    activeProvider === "headscale"
      ? "Headscale"
      : activeProvider === "direct_lan"
        ? "局域网"
        : "Tailscale";
  const accountDisplayLabel =
    tailscaleStatus?.account_email?.trim() || providerShortName;
  const accountInitials = getAccountInitials(
    tailscaleStatus?.account_email,
    activeProvider === "direct_lan" ? "LN" : providerShortName
  );
  const hostRunning = Boolean(hostStatus?.service_running);

  const renderPeerRow = (peer: TailscalePeer, muted: boolean) => {
    const ip = peer.tailscale_ip;
    const isSelected = activeTab === "devices" && selectedPeerIp === ip;
    const isStreaming = activeSessionIps.has(ip);
    const isConnecting = Boolean(connectingIps[ip]);
    const isRelay =
      peer.connection_type === "derp" || peer.connection_type === "peer_relay";
    const rttText = peer.online ? formatCompactRtt(peer.tailscale_rtt_ms) : null;
    const OsIcon = getPeerOsIcon(peer.os);

    const dotClass = isStreaming
      ? "bg-blue-500"
      : !peer.online
        ? "bg-slate-400/70 dark:bg-slate-600"
        : isRelay
          ? "bg-amber-500"
          : "bg-emerald-500";

    return (
      <button
        key={peer.id || ip}
        type="button"
        onClick={() => onSelectPeer(ip)}
        title={peer.hostname}
        className={`group relative flex h-10 w-full items-center gap-2.5 rounded-[10px] border px-2.5 text-left transition-all duration-150 ${
          isSelected
            ? "border-slate-900/[0.07] bg-white text-slate-950 shadow-[0_2px_8px_-3px_rgba(15,23,42,0.09)] dark:border-blue-400/25 dark:bg-[#192030] dark:text-white dark:shadow-[inset_0_1px_0_rgba(255,255,255,0.05)]"
            : "border-transparent text-slate-700 hover:bg-white/60 dark:text-slate-300 dark:hover:bg-white/[0.045]"
        } ${muted && !isSelected ? "opacity-55 hover:opacity-85" : ""}`}
      >
        {isSelected && (
          <span className="absolute top-1/2 left-0.5 h-4 w-[3px] -translate-y-1/2 rounded-full bg-blue-600 dark:bg-blue-400" />
        )}

        <span
          className={`relative flex h-5 w-5 shrink-0 items-center justify-center ${
            isSelected
              ? "text-blue-600 dark:text-blue-400"
              : "text-slate-500 dark:text-slate-400"
          }`}
        >
          <OsIcon className="h-[15px] w-[15px]" strokeWidth={1.85} />
          <span
            className={`absolute -right-0.5 -bottom-0.5 h-[7px] w-[7px] rounded-full ring-[1.5px] ${
              isSelected
                ? "ring-white dark:ring-[#192030]"
                : "ring-[#EEF1F7] dark:ring-[#111520]"
            } ${dotClass}`}
          />
        </span>

        <span className="min-w-0 flex-1 truncate text-[12.5px] font-semibold tracking-[-0.01em]">
          {peer.hostname}
        </span>

        {isConnecting ? (
          <Loader2 className="h-3 w-3 shrink-0 animate-spin text-blue-500" />
        ) : isStreaming ? (
          <span className="shrink-0 text-[10.5px] font-semibold text-blue-600 dark:text-blue-400">
            串流中
          </span>
        ) : !muted && rttText ? (
          <span
            className={`tabular-metric shrink-0 font-mono text-[10.5px] font-semibold ${
              isRelay
                ? "text-amber-600 dark:text-amber-400"
                : "text-emerald-600 dark:text-emerald-400"
            }`}
          >
            {rttText}
          </span>
        ) : null}
      </button>
    );
  };

  return (
    <aside className="flex h-full w-[232px] shrink-0 flex-col border-r border-slate-900/[0.065] bg-[#EEF1F7] select-none dark:border-white/[0.07] dark:bg-[#111520]">
      {/* Brand Header — integrated draggable top region */}
      <div
        data-tauri-drag-region
        className="flex h-12 shrink-0 items-center justify-between px-3.5"
      >
        <div data-tauri-drag-region className="flex min-w-0 items-center gap-2">
          <div
            data-tauri-drag-region
            className="flex h-6 w-6 shrink-0 items-center justify-center overflow-hidden rounded-[7px]"
          >
            <img
              src={prismDeskIcon}
              alt=""
              width={24}
              height={24}
              className="pointer-events-none h-6 w-6"
            />
          </div>
          <span
            data-tauri-drag-region
            className="truncate text-[13.5px] font-bold tracking-[-0.02em] text-slate-900 dark:text-slate-100"
            title={
              appVersion
                ? `PrismDesk v${appVersion}${isDemoMode ? " (Demo)" : ""}`
                : "PrismDesk"
            }
          >
            PrismDesk
          </span>
        </div>

        <div className="flex shrink-0 items-center gap-0.5">
          <button
            type="button"
            onClick={onToggleTheme}
            title={theme === "light" ? "深色模式" : "浅色模式"}
            aria-label={theme === "light" ? "切换到深色模式" : "切换到浅色模式"}
            className="flex h-7 w-7 items-center justify-center rounded-lg text-slate-400 transition-colors hover:bg-slate-900/[0.055] hover:text-slate-800 dark:text-slate-500 dark:hover:bg-white/[0.07] dark:hover:text-slate-100"
          >
            {theme === "light" ? (
              <Moon className="h-3.5 w-3.5" />
            ) : (
              <Sun className="h-3.5 w-3.5" />
            )}
          </button>
          <button
            type="button"
            onClick={onRefresh}
            disabled={isRefreshing}
            title="刷新"
            aria-label="刷新状态"
            className="flex h-7 w-7 items-center justify-center rounded-lg text-slate-400 transition-colors hover:bg-slate-900/[0.055] hover:text-slate-800 disabled:opacity-50 dark:text-slate-500 dark:hover:bg-white/[0.07] dark:hover:text-slate-100"
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${isRefreshing ? "animate-spin text-blue-600 dark:text-blue-400" : ""}`}
            />
          </button>
        </div>
      </div>

      {/* Primary Device TAB + Nested Device List */}
      <div className="flex min-h-0 flex-1 flex-col gap-1.5 px-2.5 pt-1 pb-2">
        <button
          type="button"
          onClick={() => onSelectTab("devices")}
          className={`flex h-9 w-full shrink-0 items-center justify-between rounded-[10px] px-2.5 text-[12.5px] font-semibold transition-colors ${
            activeTab === "devices"
              ? "bg-blue-600/[0.1] text-blue-600 dark:bg-blue-500/[0.16] dark:text-blue-400"
              : "text-slate-600 hover:bg-slate-900/[0.045] hover:text-slate-900 dark:text-slate-300 dark:hover:bg-white/[0.05] dark:hover:text-white"
          }`}
        >
          <span className="flex items-center gap-2">
            <Monitor className="h-4 w-4" />
            <span>设备</span>
          </span>
          {onlinePeerCount > 0 && (
            <span className="tabular-metric text-[11px] font-bold opacity-85">
              {onlinePeerCount}
            </span>
          )}
        </button>

        {peers.length > 0 && (
          <div className="relative shrink-0">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 h-3 w-3 -translate-y-1/2 text-slate-400 dark:text-slate-500" />
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="搜索"
              className="h-8 w-full rounded-[9px] border border-slate-900/[0.07] bg-white pr-7 pl-7 text-[11.5px] text-slate-800 placeholder-slate-400 outline-none transition focus:border-blue-500/60 dark:border-white/[0.075] dark:bg-[#171D2A] dark:text-slate-100 dark:placeholder-slate-500 dark:focus:border-blue-400/60"
            />
            {searchQuery && (
              <button
                type="button"
                onClick={() => setSearchQuery("")}
                aria-label="清空搜索"
                className="absolute top-1/2 right-2 -translate-y-1/2 text-slate-400 hover:text-slate-600 dark:hover:text-slate-200"
              >
                <X className="h-3 w-3" />
              </button>
            )}
          </div>
        )}

        {/* Single-line Device List */}
        <div className="min-h-0 flex-1 space-y-0.5 overflow-y-auto pt-0.5">
          {primaryPeers.map((peer) => renderPeerRow(peer, false))}

          {primaryPeers.length > 0 && secondaryPeers.length > 0 && (
            <div className="mx-1.5 my-2 h-px bg-slate-900/[0.07] dark:bg-white/[0.07]" />
          )}

          {secondaryPeers.map((peer) => renderPeerRow(peer, true))}
        </div>
      </div>

      {/* Minimal Sidebar Footer */}
      <div className="shrink-0 space-y-1.5 border-t border-slate-900/[0.065] p-2.5 dark:border-white/[0.07]">
        {availableUpdateVersion && (
          <button
            type="button"
            onClick={onOpenUpdate}
            className="flex w-full items-center justify-between gap-2 rounded-[10px] border border-blue-500/20 bg-blue-600/[0.07] px-2.5 py-1.5 text-left transition-colors hover:bg-blue-600/[0.12] dark:border-blue-400/20 dark:bg-blue-500/[0.14] dark:hover:bg-blue-500/[0.2]"
          >
            <div className="flex min-w-0 items-center gap-1.5">
              <ArrowUpCircle className="h-3.5 w-3.5 shrink-0 text-blue-600 dark:text-blue-400" />
              <span className="tabular-metric truncate text-[11.5px] font-semibold text-blue-700 dark:text-blue-300">
                v{availableUpdateVersion}
              </span>
            </div>
            <ChevronRight className="h-3.5 w-3.5 shrink-0 text-blue-500/70" />
          </button>
        )}

        {/* Secondary Navigation Row: Host & Settings */}
        <div className="grid grid-cols-2 gap-1">
          <button
            type="button"
            onClick={() => onSelectTab("host")}
            className={`relative flex h-8 items-center justify-center gap-1.5 rounded-[9px] px-2 text-[12px] font-semibold transition-colors ${
              activeTab === "host"
                ? "bg-white text-slate-950 shadow-[0_1px_2px_rgba(15,23,42,0.06)] dark:bg-[#192030] dark:text-white"
                : "text-slate-600 hover:bg-slate-900/[0.045] hover:text-slate-900 dark:text-slate-400 dark:hover:bg-white/[0.055] dark:hover:text-slate-100"
            }`}
          >
            <span
              className={`h-1.5 w-1.5 rounded-full ${
                hostRunning
                  ? "bg-emerald-500"
                  : "bg-slate-400/70 dark:bg-slate-600"
              }`}
            />
            <span>本机</span>
            {pendingPairCount > 0 && (
              <span className="tabular-metric ml-0.5 flex h-4 min-w-4 items-center justify-center rounded-full bg-amber-500 px-1 text-[9.5px] font-bold text-white">
                {pendingPairCount}
              </span>
            )}
          </button>

          <button
            type="button"
            onClick={() => onSelectTab("settings")}
            className={`relative flex h-8 items-center justify-center gap-1.5 rounded-[9px] px-2 text-[12px] font-semibold transition-colors ${
              activeTab === "settings"
                ? "bg-white text-slate-950 shadow-[0_1px_2px_rgba(15,23,42,0.06)] dark:bg-[#192030] dark:text-white"
                : "text-slate-600 hover:bg-slate-900/[0.045] hover:text-slate-900 dark:text-slate-400 dark:hover:bg-white/[0.055] dark:hover:text-slate-100"
            }`}
          >
            <Settings className="h-3.5 w-3.5" />
            <span>设置</span>
            {diagOverall === "error" && (
              <span className="h-1.5 w-1.5 rounded-full bg-rose-500" />
            )}
          </button>
        </div>

        {/* Network / Account Entry (No IP Displayed) */}
        {tsReady ? (
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            title={providerShortName}
            className="group flex h-9 w-full items-center justify-between gap-2 rounded-[10px] border border-slate-900/[0.07] bg-white px-2.5 text-left transition-colors hover:border-slate-900/[0.14] dark:border-white/[0.075] dark:bg-[#171D2A] dark:hover:border-white/[0.15]"
          >
            <div className="flex min-w-0 items-center gap-2">
              <span className="flex h-5 w-5 shrink-0 items-center justify-center rounded-md bg-gradient-to-br from-blue-600 to-cyan-500 text-[9.5px] font-bold text-white">
                {accountInitials}
              </span>
              <span className="truncate text-[11.5px] font-semibold text-slate-700 dark:text-slate-200">
                {accountDisplayLabel}
              </span>
            </div>
            <ChevronRight className="h-3.5 w-3.5 shrink-0 text-slate-400 transition-transform group-hover:translate-x-0.5 dark:text-slate-500" />
          </button>
        ) : tsReconnecting ? (
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            className="flex h-9 w-full items-center gap-2 rounded-[10px] border border-blue-500/20 bg-blue-500/[0.07] px-2.5 text-left transition-colors hover:bg-blue-500/[0.12] dark:border-blue-400/20 dark:bg-blue-500/[0.12]"
          >
            <RefreshCw className="h-3.5 w-3.5 shrink-0 animate-spin text-blue-500" />
            <span className="truncate text-[11.5px] font-semibold text-slate-700 dark:text-slate-200">
              正在重连…
            </span>
          </button>
        ) : (
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            className="flex h-9 w-full items-center justify-between gap-2 rounded-[10px] border border-amber-500/25 bg-amber-500/[0.08] px-2.5 text-left transition-colors hover:bg-amber-500/[0.14] dark:border-amber-400/25 dark:bg-amber-500/[0.12]"
          >
            <div className="flex min-w-0 items-center gap-2">
              <span className="h-2 w-2 shrink-0 rounded-full bg-amber-500" />
              <span className="truncate text-[11.5px] font-semibold text-amber-800 dark:text-amber-300">
                登录 / 组网
              </span>
            </div>
            <LogIn className="h-3.5 w-3.5 shrink-0 text-amber-600/80 dark:text-amber-400/80" />
          </button>
        )}
      </div>
    </aside>
  );
};
