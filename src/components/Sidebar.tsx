import React, { useMemo, useState } from "react";
import {
  ArrowUpCircle,
  ChevronUp,
  Laptop,
  Loader2,
  Monitor,
  MonitorSmartphone,
  Search,
  Settings,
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
  availableUpdateVersion: string | null;
  onOpenUpdate: () => void;
}

function OsTileIcon({
  os,
  active,
}: {
  os: string;
  active: boolean;
}) {
  const lower = os.trim().toLowerCase();
  const isMac = lower.includes("mac") || lower.includes("darwin") || lower.includes("ios");
  const isLinux = lower.includes("linux");
  const isWin = lower.startsWith("win") || lower === "lan" || (!isMac && !isLinux);

  const bgClass = active
    ? "bg-[#2563EB] text-white"
    : "bg-slate-400/80 text-white dark:bg-slate-600";

  if (isWin) {
    return (
      <span
        className={`inline-flex h-[18px] w-[18px] shrink-0 items-center justify-center rounded-[4.5px] ${bgClass}`}
      >
        <svg width="10" height="10" viewBox="0 0 16 16" fill="currentColor">
          <rect x="1" y="1" width="6.2" height="6.2" rx="0.8" />
          <rect x="8.8" y="1" width="6.2" height="6.2" rx="0.8" />
          <rect x="1" y="8.8" width="6.2" height="6.2" rx="0.8" />
          <rect x="8.8" y="8.8" width="6.2" height="6.2" rx="0.8" />
        </svg>
      </span>
    );
  }

  if (isMac) {
    return (
      <span
        className={`inline-flex h-[18px] w-[18px] shrink-0 items-center justify-center rounded-[4.5px] ${bgClass}`}
      >
        <svg width="11" height="11" viewBox="0 0 24 24" fill="currentColor">
          <path d="M18.71 19.5c-.83 1.24-1.71 2.45-3.05 2.47-1.34.03-1.77-.79-3.29-.79-1.53 0-2 .77-3.27.82-1.31.05-2.3-1.32-3.14-2.53C4.25 17 2.94 12.45 4.7 9.39c.87-1.52 2.43-2.48 4.12-2.51 1.28-.02 2.5.87 3.29.87.78 0 2.26-1.07 3.81-.91.65.03 2.47.26 3.64 1.98-.09.06-2.17 1.28-2.15 3.81.03 3.02 2.65 4.03 2.68 4.04-.03.07-.42 1.44-1.38 2.83M13 3.5c.73-.83 1.94-1.46 2.94-1.5.13 1.17-.34 2.35-1.04 3.19-.69.85-1.83 1.51-2.95 1.42-.15-1.15.41-2.35 1.05-3.11z" />
        </svg>
      </span>
    );
  }

  return (
    <span
      className={`inline-flex h-[18px] w-[18px] shrink-0 items-center justify-center rounded-[4.5px] ${bgClass}`}
    >
      {isLinux ? (
        <Terminal className="h-2.5 w-2.5" strokeWidth={2.2} />
      ) : (
        <Monitor className="h-2.5 w-2.5" strokeWidth={2.2} />
      )}
    </span>
  );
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
  availableUpdateVersion,
  onOpenUpdate,
}) => {
  const [devicesOpen, setDevicesOpen] = useState(true);
  const [searchQuery, setSearchQuery] = useState("");

  const peers = tailscaleStatus?.peers ?? [];
  const pendingPairCount = hostStatus?.pending_pair_requests?.length ?? 0;
  const diagOverall = preflightReport?.overall ?? null;

  const activeSessionIps = useMemo(
    () => new Set(activeSessions.map((s) => s.host_ip)),
    [activeSessions]
  );

  const sortedPeers = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return peers
      .filter((peer) => {
        if (!q) return true;
        return (
          peer.hostname.toLowerCase().includes(q) ||
          peer.os.toLowerCase().includes(q)
        );
      })
      .sort((a, b) => {
        const aActive = activeSessionIps.has(a.tailscale_ip) ? 1 : 0;
        const bActive = activeSessionIps.has(b.tailscale_ip) ? 1 : 0;
        if (aActive !== bActive) return bActive - aActive;

        const aPrimary =
          a.online &&
          isRemoteControlSupported(a) &&
          !isPeerControllingThisHost(a, hostStatus)
            ? 1
            : 0;
        const bPrimary =
          b.online &&
          isRemoteControlSupported(b) &&
          !isPeerControllingThisHost(b, hostStatus)
            ? 1
            : 0;
        if (aPrimary !== bPrimary) return bPrimary - aPrimary;

        if (a.online !== b.online) return a.online ? -1 : 1;
        if (a.paired !== b.paired) return a.paired ? -1 : 1;
        return a.hostname.localeCompare(b.hostname);
      });
  }, [peers, searchQuery, activeSessionIps, hostStatus]);

  const renderPeerRow = (peer: TailscalePeer) => {
    const ip = peer.tailscale_ip;
    const isSelected = activeTab === "devices" && selectedPeerIp === ip;
    const isStreaming = activeSessionIps.has(ip);
    const isConnecting = Boolean(connectingIps[ip]);
    const remoteSupported = isRemoteControlSupported(peer);
    const ready = isStreaming || (peer.online && remoteSupported);

    return (
      <button
        key={peer.id || ip}
        type="button"
        onClick={() => onSelectPeer(ip)}
        title={peer.hostname}
        className={`group relative flex h-[38px] w-full items-center gap-2 rounded-lg pr-2.5 pl-3.5 text-left text-[13px] transition-colors ${
          isSelected
            ? "bg-slate-900/[0.07] font-semibold text-slate-950 dark:bg-white/[0.09] dark:text-white"
            : ready
              ? "font-medium text-slate-800 hover:bg-slate-900/[0.045] dark:text-slate-200 dark:hover:bg-white/[0.05]"
              : "font-normal text-slate-400 hover:bg-slate-900/[0.04] hover:text-slate-600 dark:text-slate-500 dark:hover:bg-white/[0.045] dark:hover:text-slate-300"
        }`}
      >
        {isSelected && (
          <span className="absolute top-1/2 left-0 h-4 w-[3px] -translate-y-1/2 rounded-full bg-blue-600 dark:bg-blue-400" />
        )}

        <span className="flex h-2 w-2 shrink-0 items-center justify-center">
          {isConnecting ? (
            <Loader2 className="h-2.5 w-2.5 animate-spin text-blue-500" />
          ) : isStreaming ? (
            <span className="h-1.5 w-1.5 rounded-full bg-blue-600 ring-2 ring-blue-500/25 dark:bg-blue-400" />
          ) : ready ? (
            <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
          ) : null}
        </span>

        <OsTileIcon os={peer.os} active={ready} />

        <span className="min-w-0 flex-1 truncate">{peer.hostname}</span>
      </button>
    );
  };

  return (
    <aside className="flex h-full w-[216px] shrink-0 flex-col justify-between pt-1.5 select-none">
      {/* Main Tree Navigation */}
      <div className="min-h-0 flex-1 space-y-1 overflow-y-auto px-2 pb-2">
        {/* Collapsible "我的设备" Tree Group */}
        <button
          type="button"
          onClick={() => {
            if (activeTab !== "devices") {
              onSelectTab("devices");
              setDevicesOpen(true);
            } else {
              setDevicesOpen((v) => !v);
            }
          }}
          className="flex h-9 w-full items-center justify-between rounded-lg px-2.5 text-[13px] font-medium text-slate-800 transition-colors hover:bg-slate-900/[0.045] dark:text-slate-200 dark:hover:bg-white/[0.05]"
        >
          <span className="flex items-center gap-2">
            <MonitorSmartphone
              className="h-4 w-4 text-slate-500 dark:text-slate-400"
              strokeWidth={1.75}
            />
            <span>我的设备</span>
          </span>
          <ChevronUp
            className={`h-3.5 w-3.5 text-slate-400 transition-transform duration-150 ${
              devicesOpen ? "" : "rotate-180"
            }`}
          />
        </button>

        {devicesOpen && (
          <div className="space-y-0.5 pb-2">
            {peers.length > 8 && (
              <div className="relative px-1 pb-1">
                <Search className="pointer-events-none absolute top-1/2 left-3.5 h-3 w-3 -translate-y-1/2 text-slate-400" />
                <input
                  type="text"
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                  placeholder="搜索"
                  className="h-7 w-full rounded-md border border-slate-900/[0.07] bg-white/80 pr-6 pl-7 text-[11.5px] text-slate-800 placeholder-slate-400 outline-none focus:border-blue-500/60 dark:border-white/[0.08] dark:bg-white/[0.05] dark:text-slate-100"
                />
                {searchQuery && (
                  <button
                    type="button"
                    onClick={() => setSearchQuery("")}
                    aria-label="清空搜索"
                    className="absolute top-1/2 right-2.5 -translate-y-1/2 text-slate-400 hover:text-slate-600"
                  >
                    <X className="h-3 w-3" />
                  </button>
                )}
              </div>
            )}

            {sortedPeers.map(renderPeerRow)}
          </div>
        )}

        {/* Quiet Host Control Entry (No Prominent Home Switch) */}
        <button
          type="button"
          onClick={() => onSelectTab("host")}
          className={`relative flex h-9 w-full items-center justify-between rounded-lg px-2.5 text-[13px] transition-colors ${
            activeTab === "host"
              ? "bg-slate-900/[0.07] font-semibold text-slate-950 dark:bg-white/[0.09] dark:text-white"
              : "font-medium text-slate-800 hover:bg-slate-900/[0.045] dark:text-slate-200 dark:hover:bg-white/[0.05]"
          }`}
        >
          {activeTab === "host" && (
            <span className="absolute top-1/2 left-0 h-4 w-[3px] -translate-y-1/2 rounded-full bg-blue-600 dark:bg-blue-400" />
          )}
          <span className="flex items-center gap-2">
            <Laptop
              className="h-4 w-4 text-slate-500 dark:text-slate-400"
              strokeWidth={1.75}
            />
            <span>本机被控</span>
          </span>
          {pendingPairCount > 0 && (
            <span className="tabular-metric flex h-4 min-w-4 items-center justify-center rounded-full bg-amber-500 px-1 text-[10px] font-bold text-white">
              {pendingPairCount}
            </span>
          )}
        </button>
      </div>

      {/* Pinned Bottom Settings Row */}
      <div className="shrink-0 space-y-1 border-t border-slate-900/[0.06] px-2 py-1.5 dark:border-white/[0.065]">
        {availableUpdateVersion && (
          <button
            type="button"
            onClick={onOpenUpdate}
            className="flex h-8 w-full items-center gap-2 rounded-lg px-2.5 text-[12px] font-medium text-blue-600 transition-colors hover:bg-blue-600/[0.08] dark:text-blue-400 dark:hover:bg-blue-500/[0.12]"
          >
            <ArrowUpCircle className="h-3.5 w-3.5 shrink-0" />
            <span className="tabular-metric truncate">
              新版本 v{availableUpdateVersion}
            </span>
          </button>
        )}

        <button
          type="button"
          onClick={() => onSelectTab("settings")}
          className={`relative flex h-9 w-full items-center justify-between rounded-lg px-2.5 text-[13px] transition-colors ${
            activeTab === "settings"
              ? "bg-slate-900/[0.07] font-semibold text-slate-950 dark:bg-white/[0.09] dark:text-white"
              : "font-medium text-slate-800 hover:bg-slate-900/[0.045] dark:text-slate-200 dark:hover:bg-white/[0.05]"
          }`}
        >
          {activeTab === "settings" && (
            <span className="absolute top-1/2 left-0 h-4 w-[3px] -translate-y-1/2 rounded-full bg-blue-600 dark:bg-blue-400" />
          )}
          <span className="flex items-center gap-2">
            <Settings
              className="h-4 w-4 text-slate-500 dark:text-slate-400"
              strokeWidth={1.75}
            />
            <span>设置</span>
          </span>
          {diagOverall === "error" && (
            <span className="h-1.5 w-1.5 rounded-full bg-rose-500" />
          )}
        </button>
      </div>
    </aside>
  );
};
