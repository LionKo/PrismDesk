import React, { useMemo, useRef, useState, useEffect } from "react";
import {
  AlertTriangle,
  ArrowRight,
  Check,
  ChevronDown,
  Copy,
  Keyboard,
  LayoutGrid,
  List,
  LogIn,
  Monitor,
  Power,
  RefreshCw,
  Search,
  X,
} from "lucide-react";
import type {
  ActiveSession,
  AppConfig,
  QualityPreset,
  QualityPresetId,
  StreamLaunchOptions,
  StreamTelemetrySnapshot,
  TailscalePeer,
  TailscaleStatus,
  UnifiedHostStatus,
} from "../types/prismdesk";
import { DeviceCard, isRemoteControlSupported } from "./DeviceCard";
import { isPeerControllingThisHost } from "../lib/tauri";
import type { SelectablePowerAction } from "./RemotePowerModal";

type FilterMode = "all" | "online" | "paired";
type LayoutMode = "grid" | "list";

interface DevicesViewProps {
  tailscaleStatus: TailscaleStatus | null;
  hostStatus: UnifiedHostStatus | null;
  appConfig: AppConfig | null;
  presets: QualityPreset[];
  activeSessions: ActiveSession[];
  sessionTelemetry: StreamTelemetrySnapshot | null;
  getOptionsForPeer: (peer: TailscalePeer) => StreamLaunchOptions;
  isPeerCustomized: (peer: TailscalePeer) => boolean;
  pingingIps: Record<string, boolean>;
  connectingIps: Record<string, boolean>;
  disconnectingIps: Record<string, boolean>;
  togglingAllowRemote: boolean;
  onSelectPreset: (peer: TailscalePeer, presetId: QualityPresetId) => void;
  onPingPeer: (peer: TailscalePeer) => void;
  onConnectPeer: (peer: TailscalePeer) => void;
  onDisconnectPeer: (hostIp: string) => void;
  onStartPairing: (peer: TailscalePeer) => void;
  onOpenAdvanced: (peer: TailscalePeer) => void;
  onOpenRemotePower: (
    hostIp: string,
    hostName: string,
    action: SelectablePowerAction
  ) => void;
  onRevokePairing: (hostIp: string) => void;
  onToggleAllowRemote: (enabled: boolean) => void;
  onNavigateHost: () => void;
  onOpenShortcuts: () => void;
  onOpenTailscaleLogin: () => void;
  onRefresh: () => void;
  onNotify: (msg: string) => void;
}

export const DevicesView: React.FC<DevicesViewProps> = ({
  tailscaleStatus,
  hostStatus,
  appConfig,
  presets,
  activeSessions,
  sessionTelemetry,
  getOptionsForPeer,
  isPeerCustomized,
  pingingIps,
  connectingIps,
  disconnectingIps,
  togglingAllowRemote,
  onSelectPreset,
  onPingPeer,
  onConnectPeer,
  onDisconnectPeer,
  onStartPairing,
  onOpenAdvanced,
  onOpenRemotePower,
  onRevokePairing,
  onToggleAllowRemote,
  onNavigateHost,
  onOpenShortcuts,
  onOpenTailscaleLogin,
  onRefresh,
  onNotify,
}) => {
  const [searchQuery, setSearchQuery] = useState("");
  const [filterMode, setFilterMode] = useState<FilterMode>("all");
  const [layoutMode, setLayoutMode] = useState<LayoutMode>("grid");
  const [otherOpen, setOtherOpen] = useState(false);
  const [copiedSelfIp, setCopiedSelfIp] = useState(false);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const peers = tailscaleStatus?.peers ?? [];
  const onlineCount = peers.filter((p) => p.online).length;

  const activeSessionByIp = useMemo(() => {
    const map = new Map<string, ActiveSession>();
    for (const s of activeSessions) {
      map.set(s.host_ip, s);
    }
    return map;
  }, [activeSessions]);

  const filteredPeers = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return peers
      .filter((peer) => {
        if (filterMode === "online" && !peer.online) return false;
        if (filterMode === "paired" && !peer.paired) return false;
        if (!q) return true;
        return (
          peer.hostname.toLowerCase().includes(q) ||
          peer.tailscale_ip.toLowerCase().includes(q) ||
          peer.os.toLowerCase().includes(q)
        );
      })
      .sort((a, b) => {
        const aActive = activeSessionByIp.has(a.tailscale_ip) ? 1 : 0;
        const bActive = activeSessionByIp.has(b.tailscale_ip) ? 1 : 0;
        if (aActive !== bActive) return bActive - aActive;
        if (a.online !== b.online) return a.online ? -1 : 1;
        if (a.paired !== b.paired) return a.paired ? -1 : 1;
        return a.hostname.localeCompare(b.hostname);
      });
  }, [peers, filterMode, searchQuery, activeSessionByIp]);

  const computers: TailscalePeer[] = [];
  const others: TailscalePeer[] = [];
  for (const peer of filteredPeers) {
    const ip = peer.tailscale_ip;
    const primary = activeSessionByIp.has(ip) || connectingIps[ip] ||
      (peer.online && isRemoteControlSupported(peer) && !isPeerControllingThisHost(peer, hostStatus));
    (primary ? computers : others).push(peer);
  }
  const forceShowOthers = !computers.length || !!searchQuery.trim() || filterMode !== "all";
  const showOthers = forceShowOthers || otherOpen;
  const renderDevice = (peer: TailscalePeer, mode: LayoutMode) => (
    <DeviceCard
      key={peer.id || peer.tailscale_ip}
      peer={peer}
      viewMode={mode}
      presets={presets}
      options={getOptionsForPeer(peer)}
      isCustomized={isPeerCustomized(peer)}
      activeSession={activeSessionByIp.get(peer.tailscale_ip)}
      controllingThisHost={isPeerControllingThisHost(peer, hostStatus)}
      pinging={Boolean(pingingIps[peer.tailscale_ip])}
      connecting={Boolean(connectingIps[peer.tailscale_ip])}
      disconnecting={Boolean(disconnectingIps[peer.tailscale_ip])}
      onSelectPreset={(presetId) => onSelectPreset(peer, presetId)}
      onConnect={() => onConnectPeer(peer)}
      onDisconnect={() => onDisconnectPeer(peer.tailscale_ip)}
      onStartPairing={() => onStartPairing(peer)}
      onOpenAdvanced={() => onOpenAdvanced(peer)}
      onPing={() => onPingPeer(peer)}
      onOpenRemotePower={(action) =>
        onOpenRemotePower(peer.tailscale_ip, peer.hostname, action)
      }
      onRevokePairing={() => onRevokePairing(peer.tailscale_ip)}
      onNotify={onNotify}
    />
  );

  const selfNode = tailscaleStatus?.self_node ?? null;
  const hostRunning = Boolean(hostStatus?.service_running);
  const allowRemote = appConfig?.allow_remote_control ?? hostRunning;
  const activeIncomingController =
    (hostStatus?.active_client_count ?? 0) > 0
      ? hostStatus?.active_client ?? null
      : null;
  const activeIncomingLabel = activeIncomingController
    ? activeIncomingController.device_name?.trim()
      ? `${activeIncomingController.device_name.trim()} (${activeIncomingController.client_ip})`
      : activeIncomingController.client_ip
    : null;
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

  const handleCopySelfIp = async () => {
    if (!selfNode?.tailscale_ip) return;
    try {
      await navigator.clipboard.writeText(selfNode.tailscale_ip);
      setCopiedSelfIp(true);
      onNotify(`已复制本机地址 ${selfNode.tailscale_ip}`);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedSelfIp(false);
        copyTimerRef.current = null;
      }, 1800);
    } catch {
      onNotify("剪贴板不可用");
    }
  };

  return (
    <div className="space-y-4">
      {/* Top Page Header + Lightweight Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-baseline gap-2.5">
          <h1 className="text-[20px] font-semibold tracking-[-0.02em] text-slate-900 dark:text-slate-100">
            远程设备
          </h1>
          {peers.length > 0 && (
            <span className="tabular-metric text-xs font-normal text-slate-400 dark:text-slate-500">
              {onlineCount}/{peers.length} 在线
            </span>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {/* Search Input */}
          <div className="relative w-48">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-slate-400" />
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="搜索设备或 IP…"
              className="h-8 w-full rounded-lg border border-transparent bg-slate-900/[0.04] pr-7 pl-8 text-xs text-slate-800 placeholder-slate-400 outline-none transition focus:border-blue-500/60 focus:bg-white focus:ring-2 focus:ring-blue-500/10 dark:bg-white/[0.045] dark:text-slate-100 dark:placeholder-slate-500 dark:focus:border-blue-500/60 dark:focus:bg-[#161922]"
            />
            {searchQuery && (
              <button
                type="button"
                onClick={() => setSearchQuery("")}
                aria-label="清空搜索"
                className="absolute top-1/2 right-2 -translate-y-1/2 text-slate-400 hover:text-slate-600 dark:hover:text-slate-200"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            )}
          </div>

          {/* Segmented Filter */}
          <div className="inline-flex h-8 items-center rounded-lg bg-slate-900/[0.04] p-0.5 dark:bg-white/[0.045]">
            {(
              [
                { id: "all", label: "全部" },
                { id: "online", label: "在线" },
                { id: "paired", label: "已配对" },
              ] as { id: FilterMode; label: string }[]
            ).map((tab) => {
              const active = filterMode === tab.id;
              return (
                <button
                  key={tab.id}
                  type="button"
                  onClick={() => setFilterMode(tab.id)}
                  className={`h-full rounded-md px-2.5 text-xs font-medium transition ${
                    active
                      ? "bg-white text-slate-900 shadow-[0_1px_2px_rgba(15,23,42,0.06)] dark:bg-[#232836] dark:text-slate-100 dark:shadow-none"
                      : "text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
                  }`}
                >
                  {tab.label}
                </button>
              );
            })}
          </div>

          {/* Grid / List Density Toggle */}
          <div className="inline-flex h-8 items-center rounded-lg bg-slate-900/[0.04] p-0.5 dark:bg-white/[0.045]">
            <button
              type="button"
              onClick={() => setLayoutMode("grid")}
              aria-label="卡片视图"
              title="卡片视图"
              className={`flex h-full w-7 items-center justify-center rounded-md transition ${
                layoutMode === "grid"
                  ? "bg-white text-slate-900 shadow-[0_1px_2px_rgba(15,23,42,0.06)] dark:bg-[#232836] dark:text-slate-100 dark:shadow-none"
                  : "text-slate-400 hover:text-slate-700 dark:hover:text-slate-200"
              }`}
            >
              <LayoutGrid className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              onClick={() => setLayoutMode("list")}
              aria-label="列表视图"
              title="列表视图"
              className={`flex h-full w-7 items-center justify-center rounded-md transition ${
                layoutMode === "list"
                  ? "bg-white text-slate-900 shadow-[0_1px_2px_rgba(15,23,42,0.06)] dark:bg-[#232836] dark:text-slate-100 dark:shadow-none"
                  : "text-slate-400 hover:text-slate-700 dark:hover:text-slate-200"
              }`}
            >
              <List className="h-3.5 w-3.5" />
            </button>
          </div>
        </div>
      </div>

      {/* Active Sessions Bar (Only shown when >= 1 session is active) */}
      {activeSessions.length > 0 && (
        <div className="flex flex-wrap items-center justify-between gap-2.5 rounded-xl border border-blue-500/20 bg-blue-500/[0.05] px-3.5 py-2 dark:border-blue-500/25 dark:bg-blue-500/[0.08]">
          <div className="flex flex-wrap items-center gap-3">
            <div className="flex items-center gap-1.5 text-xs font-medium text-blue-600 dark:text-blue-400">
              <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-blue-500" />
              <span>串流中</span>
            </div>

            {activeSessions.map((session) => {
              const routeLabel = session.transport_mode === "lan"
                ? "局域网直连"
                : session.network_route === "direct"
                  ? "P2P 直连"
                  : session.network_route === "derp"
                    ? "DERP 中继"
                    : session.network_route === "peer_relay"
                      ? "节点中继"
                      : session.network_route === "unknown" ? "线路探测中" : null;
              const live =
                sessionTelemetry &&
                sessionTelemetry.host_ip === session.host_ip
                  ? sessionTelemetry
                  : null;
              return (
                <div
                  key={session.session_id}
                  className="flex flex-wrap items-center gap-2.5 text-xs"
                >
                  <span className="font-semibold text-slate-900 dark:text-slate-100">
                    {session.host_name}
                  </span>
                  {routeLabel && (
                    <span className={session.network_route === "derp"
                      ? "text-amber-700 dark:text-amber-400"
                      : "text-slate-600 dark:text-slate-300"}>
                      {routeLabel}
                    </span>
                  )}
                  <span className="tabular-metric font-mono text-[11px] text-slate-500 dark:text-slate-400">
                    {live
                      ? `${live.rtt_ms.toFixed(0)}ms · ${Math.round(live.live_fps)}fps · ${(live.received_bitrate_kbps / 1000).toFixed(1)}Mbps`
                      : `${session.width}×${session.height} · ${session.fps}fps`}
                  </span>

                  <div className="flex items-center gap-1">
                    <button
                      type="button"
                      disabled={Boolean(disconnectingIps[session.host_ip])}
                      onClick={() => onDisconnectPeer(session.host_ip)}
                      className="rounded-md bg-white/80 px-2 py-0.5 text-[11px] font-medium text-slate-700 transition hover:bg-white disabled:opacity-50 dark:bg-white/[0.08] dark:text-slate-200 dark:hover:bg-white/[0.14]"
                    >
                      断开
                    </button>
                    <button
                      type="button"
                      onClick={() =>
                        onOpenRemotePower(
                          session.host_ip,
                          session.host_name,
                          "shutdown"
                        )
                      }
                      className="inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11px] font-medium text-rose-600 transition hover:bg-rose-500/10 dark:text-rose-400"
                    >
                      <Power className="h-3 w-3" />
                      <span>电源</span>
                    </button>
                  </div>
                </div>
              );
            })}
          </div>

          <button
            type="button"
            onClick={onOpenShortcuts}
            className="inline-flex items-center gap-1 text-xs font-medium text-slate-500 transition hover:text-blue-600 dark:text-slate-400 dark:hover:text-blue-400"
          >
            <Keyboard className="h-3.5 w-3.5" />
            <span>快捷键</span>
          </button>
        </div>
      )}

      {/* Incoming Remote Control Banner (Prevent reverse-loop blackout) */}
      {(hostStatus?.active_client_count ?? 0) > 0 && (
        <div className="flex flex-wrap items-center justify-between gap-2.5 rounded-xl border border-amber-500/25 bg-amber-500/[0.06] px-3.5 py-2 text-xs text-amber-800 dark:border-amber-500/30 dark:bg-amber-500/10 dark:text-amber-200">
          <div className="flex items-center gap-2">
            <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-500" />
            <span>
              本机正被{" "}
              <strong className="font-semibold">
                {activeIncomingLabel ?? "远端设备"}
              </strong>{" "}
              远控中 · 已自动禁止反向远控主控端，防止双端显示器黑屏死锁
            </span>
          </div>
        </div>
      )}

      {/* Subtle Single-Line This PC Status Strip (no heavy white card) */}
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg bg-slate-900/[0.03] px-3.5 py-2 dark:bg-white/[0.035]">
        <div className="flex flex-wrap items-center gap-2 text-xs">
          <span
            className={`h-1.5 w-1.5 rounded-full ${
              hostRunning
                ? "bg-emerald-500"
                : "bg-slate-400/70 dark:bg-slate-500"
            }`}
          />
          <span className="font-medium text-slate-700 dark:text-slate-200">
            {hostRunning ? "本机可被控" : "本机未开放"}
          </span>
          {selfNode && (
            <>
              <span className="text-slate-300 dark:text-slate-600">·</span>
              <span className="text-slate-500 dark:text-slate-400">
                {selfNode.hostname}
              </span>
              <button
                type="button"
                onClick={handleCopySelfIp}
                className="group tabular-metric inline-flex items-center gap-1 rounded px-1 py-0.5 font-mono text-[11.5px] text-slate-500 transition hover:bg-slate-900/[0.05] hover:text-slate-900 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
                title="点击复制本机 IP"
              >
                <span>{selfNode.tailscale_ip}</span>
                {copiedSelfIp ? (
                  <Check className="h-3 w-3 text-emerald-500" />
                ) : (
                  <Copy className="h-3 w-3 opacity-0 transition group-hover:opacity-70" />
                )}
              </button>
            </>
          )}
        </div>

        <div className="flex items-center gap-3">
          <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-slate-500 dark:text-slate-400">
            <span>被控</span>
            <button
              type="button"
              role="switch"
              aria-checked={allowRemote}
              aria-label="允许远程控制本机"
              disabled={togglingAllowRemote}
              onClick={() => onToggleAllowRemote(!allowRemote)}
              className={`relative inline-flex h-[18px] w-8 shrink-0 items-center rounded-full transition-colors disabled:opacity-50 ${
                allowRemote
                  ? "bg-blue-600 dark:bg-blue-500"
                  : "bg-slate-300/90 dark:bg-slate-700"
              }`}
            >
              <span
                className={`inline-block h-3.5 w-3.5 transform rounded-full bg-white shadow-sm transition-transform ${
                  allowRemote ? "translate-x-[16px]" : "translate-x-[2px]"
                }`}
              />
            </button>
          </label>

          <span className="h-3 w-px bg-slate-900/10 dark:bg-white/10" />

          <button
            type="button"
            onClick={onNavigateHost}
            className="inline-flex items-center gap-1 text-xs font-medium text-slate-500 transition hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-100"
          >
            <span>管理</span>
            <ArrowRight className="h-3 w-3" />
          </button>
        </div>
      </div>

      {/* Main Device Grid / List or Empty States */}
      {!tailscaleStatus ? (
        <div className="pd-card flex flex-col items-center justify-center py-20 text-center">
          <RefreshCw className="h-5 w-5 animate-spin text-slate-400" />
          <p className="mt-3 text-xs text-slate-500 dark:text-slate-400">
            正在发现远程设备…
          </p>
        </div>
      ) : !tsReady && tsReconnecting ? (
        <div className="pd-card flex flex-col items-center justify-center px-6 py-16 text-center">
          <RefreshCw className="h-6 w-6 animate-spin text-blue-500" />
          <h2 className="mt-3.5 text-sm font-semibold text-slate-900 dark:text-slate-100">
            正在恢复网络连接…
          </h2>
          <p className="mt-1 max-w-sm text-xs text-slate-500 dark:text-slate-400">
            正在使用已保存凭证自动重连，通常数秒内完成
          </p>
          <div className="mt-4 flex flex-wrap items-center justify-center gap-2">
            <button
              type="button"
              onClick={onRefresh}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-slate-900/10 bg-white px-3 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
            >
              <RefreshCw className="h-3.5 w-3.5" />
              <span>刷新</span>
            </button>
            <button
              type="button"
              onClick={onOpenTailscaleLogin}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-slate-900/10 bg-white px-3 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
            >
              <LogIn className="h-3.5 w-3.5" />
              <span>网络设置</span>
            </button>
          </div>
        </div>
      ) : !tsReady ? (
        <div className="pd-card flex flex-col items-center justify-center px-6 py-16 text-center">
          <div className="flex h-10 w-10 items-center justify-center rounded-xl bg-slate-900/[0.04] text-slate-500 dark:bg-white/[0.06] dark:text-slate-400">
            <LogIn className="h-5 w-5" />
          </div>
          <h2 className="mt-3.5 text-sm font-semibold text-slate-900 dark:text-slate-100">
            未接入远程网络
          </h2>
          <p className="mt-1 max-w-sm text-xs text-slate-500 dark:text-slate-400">
            {tailscaleStatus.error ??
              "登录 Tailscale / Headscale 或配置局域网 IP 以发现设备"}
          </p>
          <div className="mt-4 flex flex-wrap items-center justify-center gap-2">
            <button
              type="button"
              onClick={onOpenTailscaleLogin}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-blue-600 px-3.5 text-xs font-medium text-white transition hover:bg-blue-700 dark:bg-blue-500 dark:hover:bg-blue-400"
            >
              <LogIn className="h-3.5 w-3.5" />
              <span>登录 / 组网</span>
            </button>
            <button
              type="button"
              onClick={onRefresh}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-slate-900/10 bg-white px-3 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
            >
              <RefreshCw className="h-3.5 w-3.5" />
              <span>重新检测</span>
            </button>
          </div>
        </div>
      ) : filteredPeers.length === 0 ? (
        <div className="pd-card flex flex-col items-center justify-center px-6 py-16 text-center">
          <div className="flex h-10 w-10 items-center justify-center rounded-xl bg-slate-900/[0.04] text-slate-400 dark:bg-white/[0.05] dark:text-slate-500">
            <Monitor className="h-5 w-5" />
          </div>
          <h2 className="mt-3.5 text-sm font-semibold text-slate-900 dark:text-slate-100">
            {peers.length === 0 ? "暂未发现其他设备" : "无匹配设备"}
          </h2>
          <p className="mt-1 max-w-sm text-xs text-slate-500 dark:text-slate-400">
            {peers.length === 0
              ? tailscaleStatus?.active_provider === "direct_lan"
                ? "添加局域网设备 IP 后即可连接"
                : "在另一台设备登录同一账号后将自动出现"
              : "尝试清空搜索词或切换筛选条件"}
          </p>
          {peers.length === 0 &&
            tailscaleStatus?.active_provider === "direct_lan" && (
              <button
                type="button"
                onClick={onOpenTailscaleLogin}
                className="mt-4 inline-flex h-8 items-center gap-1.5 rounded-lg bg-blue-600 px-3.5 text-xs font-medium text-white transition hover:bg-blue-700 dark:bg-blue-500 dark:hover:bg-blue-400"
              >
                <LogIn className="h-3.5 w-3.5" />
                <span>添加局域网设备</span>
              </button>
            )}
          {(searchQuery || filterMode !== "all") && (
            <button
              type="button"
              onClick={() => {
                setSearchQuery("");
                setFilterMode("all");
              }}
              className="mt-4 h-8 rounded-lg border border-slate-900/10 bg-white px-3 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
            >
              显示全部
            </button>
          )}
        </div>
      ) : (
        <div className="space-y-5">
          {computers.length > 0 && (
            <section>
              <h2 className="mb-2.5 text-sm font-semibold text-slate-700 dark:text-slate-200">
                远控电脑 · {computers.length}
              </h2>
              <div className={layoutMode === "grid"
                ? "grid grid-cols-[repeat(auto-fit,minmax(min(100%,340px),1fr))] gap-4"
                : "space-y-2"}>
                {computers.map((peer) => renderDevice(peer, layoutMode))}
              </div>
            </section>
          )}
          {others.length > 0 && (
            <section>
              <button
                type="button"
                aria-expanded={showOthers}
                onClick={() => setOtherOpen(!showOthers)}
                disabled={forceShowOthers}
                className="flex w-full items-center gap-2 py-2 text-sm font-medium text-slate-600 enabled:hover:text-blue-600 dark:text-slate-300"
              >
                {!forceShowOthers && <ChevronDown className={`h-4 w-4 transition-transform ${showOthers ? "" : "-rotate-90"}`} />}
                其他设备 · {others.length}
                <span className="text-xs font-normal text-slate-500 dark:text-slate-400">
                  {computers.length ? "当前无法连接" : "当前没有可连接的电脑"}
                </span>
              </button>
              {showOthers && (
                <div className="mt-1 space-y-2">
                  {others.map((peer) => renderDevice(peer, "list"))}
                </div>
              )}
            </section>
          )}
        </div>
      )}
    </div>
  );
};
