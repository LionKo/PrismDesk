import React, { useMemo, useRef, useState, useEffect } from "react";
import {
  ArrowRight,
  Check,
  Copy,
  Keyboard,
  LayoutGrid,
  List,
  LogIn,
  Monitor,
  Power,
  Radio,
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
import { DeviceCard } from "./DeviceCard";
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
  const pairedCount = peers.filter((p) => p.paired).length;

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

  const selfNode = tailscaleStatus?.self_node ?? null;
  const hostRunning = Boolean(hostStatus?.service_running);
  const allowRemote = appConfig?.allow_remote_control ?? hostRunning;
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
    <div className="space-y-5">
      {/* Top Page Header + Controls */}
      <div className="flex flex-wrap items-end justify-between gap-4">
        <div>
          <h1 className="text-[22px] font-bold tracking-tight text-slate-900 dark:text-slate-100">
            远程设备
          </h1>
          <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
            共 {peers.length} 台设备 · {onlineCount} 台在线 · {pairedCount} 台已配对
          </p>
        </div>

        <div className="flex flex-wrap items-center gap-2.5">
          {/* Search Input */}
          <div className="relative w-56">
            <Search className="pointer-events-none absolute top-1/2 left-3 h-3.5 w-3.5 -translate-y-1/2 text-slate-400" />
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="搜索设备名或 IP…"
              className="h-9 w-full rounded-xl border border-[#E5E9F0] bg-white pr-8 pl-9 text-xs text-slate-800 placeholder-slate-400 shadow-sm shadow-slate-900/[0.02] outline-none transition focus:border-blue-500 focus:ring-2 focus:ring-blue-500/15 dark:border-white/[0.08] dark:bg-[#171A21] dark:text-slate-100 dark:placeholder-slate-500 dark:focus:border-blue-500/70"
            />
            {searchQuery && (
              <button
                type="button"
                onClick={() => setSearchQuery("")}
                aria-label="清空搜索"
                className="absolute top-1/2 right-2.5 -translate-y-1/2 text-slate-400 hover:text-slate-600 dark:hover:text-slate-200"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            )}
          </div>

          {/* Segmented Filter */}
          <div className="inline-flex h-9 items-center rounded-xl border border-[#E5E9F0] bg-slate-100/80 p-0.5 dark:border-white/[0.08] dark:bg-[#141720]">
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
                  className={`h-full rounded-[9px] px-3 text-xs font-medium transition ${
                    active
                      ? "bg-white text-slate-900 shadow-sm dark:bg-[#232836] dark:text-slate-100"
                      : "text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
                  }`}
                >
                  {tab.label}
                </button>
              );
            })}
          </div>

          {/* Grid / List Density Toggle */}
          <div className="inline-flex h-9 items-center rounded-xl border border-[#E5E9F0] bg-white p-0.5 dark:border-white/[0.08] dark:bg-[#171A21]">
            <button
              type="button"
              onClick={() => setLayoutMode("grid")}
              aria-label="卡片视图"
              title="卡片视图"
              className={`flex h-full w-8 items-center justify-center rounded-lg transition ${
                layoutMode === "grid"
                  ? "bg-blue-50 text-blue-600 dark:bg-blue-500/20 dark:text-blue-400"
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
              className={`flex h-full w-8 items-center justify-center rounded-lg transition ${
                layoutMode === "list"
                  ? "bg-blue-50 text-blue-600 dark:bg-blue-500/20 dark:text-blue-400"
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
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-blue-200/90 bg-blue-50/75 px-4 py-3 dark:border-blue-500/25 dark:bg-blue-500/[0.09]">
          <div className="flex flex-wrap items-center gap-3">
            <div className="flex items-center gap-2 text-xs font-semibold text-blue-700 dark:text-blue-300">
              <Radio className="h-4 w-4 animate-pulse" />
              <span>正在连接</span>
            </div>

            {activeSessions.map((session) => {
              const live =
                sessionTelemetry &&
                sessionTelemetry.host_ip === session.host_ip
                  ? sessionTelemetry
                  : null;
              const transportLabel =
                (live?.transport_mode ?? session.transport_mode) ===
                "embedded_tunnel"
                  ? "内置隧道"
                  : "直连";
              return (
                <div
                  key={session.session_id}
                  className="flex flex-wrap items-center gap-2 rounded-xl border border-blue-200/80 bg-white px-3 py-1.5 shadow-sm shadow-blue-900/[0.03] dark:border-white/[0.08] dark:bg-[#171A21]"
                >
                  <span className="text-xs font-semibold text-slate-900 dark:text-slate-100">
                    {session.host_name}
                  </span>
                  <span className="tabular-metric rounded-md bg-slate-100 px-1.5 py-0.5 text-[11px] font-medium text-slate-600 dark:bg-white/[0.07] dark:text-slate-300">
                    {session.width}×{session.height} ·{" "}
                    {live ? `${Math.round(live.live_fps)}` : session.fps}fps
                  </span>
                  {live && (
                    <span className="tabular-metric rounded-md bg-emerald-50 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-emerald-700 dark:bg-emerald-500/15 dark:text-emerald-300">
                      RTT {live.rtt_ms.toFixed(0)}ms · Dec{" "}
                      {live.decode_ms.toFixed(1)}ms · Q{live.pending_frames} ·{" "}
                      {(live.received_bitrate_kbps / 1000).toFixed(1)}M
                    </span>
                  )}
                  <span className="rounded-md bg-blue-50 px-1.5 py-0.5 text-[10px] font-medium text-blue-700 dark:bg-blue-500/15 dark:text-blue-300">
                    {transportLabel}
                  </span>

                  <button
                    type="button"
                    disabled={Boolean(disconnectingIps[session.host_ip])}
                    onClick={() => onDisconnectPeer(session.host_ip)}
                    className="ml-1 inline-flex items-center gap-1 rounded-lg bg-slate-100 px-2.5 py-1 text-[11px] font-medium text-slate-700 transition hover:bg-slate-200 disabled:opacity-50 dark:bg-white/[0.07] dark:text-slate-200 dark:hover:bg-white/[0.14]"
                  >
                    <span>断开连接</span>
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
                    className="inline-flex items-center gap-1 rounded-lg bg-rose-50 px-2.5 py-1 text-[11px] font-medium text-rose-600 transition hover:bg-rose-100 dark:bg-rose-500/15 dark:text-rose-300 dark:hover:bg-rose-500/25"
                  >
                    <Power className="h-3 w-3" />
                    <span>远程关机</span>
                  </button>
                </div>
              );
            })}
          </div>

          <button
            type="button"
            onClick={onOpenShortcuts}
            className="inline-flex items-center gap-1.5 rounded-xl border border-blue-200 bg-white px-3 py-1.5 text-xs font-medium text-blue-700 transition hover:bg-blue-50 dark:border-blue-500/25 dark:bg-[#171A21] dark:text-blue-300 dark:hover:bg-blue-500/15"
          >
            <Keyboard className="h-3.5 w-3.5" />
            <span>串流快捷键</span>
          </button>
        </div>
      )}

      {/* Ultra-slim 1-Line This PC Mini Strip */}
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-[#E5E9F0] bg-white px-4 py-2.5 shadow-sm shadow-slate-900/[0.02] dark:border-white/[0.07] dark:bg-[#171A21]">
        <div className="flex flex-wrap items-center gap-2.5 text-xs">
          <span
            className={`h-2 w-2 rounded-full ${
              hostRunning ? "bg-emerald-500" : "bg-slate-300 dark:bg-slate-600"
            }`}
          />
          <span className="font-semibold text-slate-800 dark:text-slate-100">
            {hostRunning ? "本机可被控" : "本机未开放被控"}
          </span>
          {selfNode && (
            <>
              <span className="text-slate-300 dark:text-slate-600">·</span>
              <span className="text-slate-600 dark:text-slate-300">
                {selfNode.hostname}
              </span>
              <button
                type="button"
                onClick={handleCopySelfIp}
                className="tabular-metric inline-flex items-center gap-1 rounded-lg bg-slate-100 px-2 py-0.5 font-mono text-[11px] font-medium text-slate-700 transition hover:bg-blue-50 hover:text-blue-600 dark:bg-white/[0.06] dark:text-slate-300 dark:hover:bg-blue-500/15 dark:hover:text-blue-300"
                title="点击复制本机 Tailscale IP"
              >
                <span>{selfNode.tailscale_ip}</span>
                {copiedSelfIp ? (
                  <Check className="h-3 w-3 text-emerald-500" />
                ) : (
                  <Copy className="h-3 w-3 opacity-60" />
                )}
              </button>
            </>
          )}
        </div>

        <div className="flex items-center gap-3">
          <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-slate-600 dark:text-slate-300">
            <span>允许远控</span>
            <button
              type="button"
              role="switch"
              aria-checked={allowRemote}
              disabled={togglingAllowRemote}
              onClick={() => onToggleAllowRemote(!allowRemote)}
              className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors disabled:opacity-50 ${
                allowRemote
                  ? "bg-blue-600 dark:bg-blue-500"
                  : "bg-slate-200 dark:bg-slate-700"
              }`}
            >
              <span
                className={`inline-block h-3.5 w-3.5 transform rounded-full bg-white shadow-sm transition-transform ${
                  allowRemote ? "translate-x-[18px]" : "translate-x-[3px]"
                }`}
              />
            </button>
          </label>

          <span className="h-3.5 w-px bg-slate-200 dark:bg-white/[0.08]" />

          <button
            type="button"
            onClick={onNavigateHost}
            className="inline-flex items-center gap-1 text-xs font-medium text-blue-600 transition hover:text-blue-700 dark:text-blue-400 dark:hover:text-blue-300"
          >
            <span>管理本机</span>
            <ArrowRight className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>

      {/* Main Device Grid / List or Empty States */}
      {!tailscaleStatus ? (
        <div className="pd-card flex flex-col items-center justify-center py-20 text-center">
          <RefreshCw className="h-6 w-6 animate-spin text-blue-500" />
          <p className="mt-3 text-sm font-medium text-slate-600 dark:text-slate-300">
            正在发现同网络中的远程设备…
          </p>
        </div>
      ) : !tsReady && tsReconnecting ? (
        <div className="pd-card flex flex-col items-center justify-center px-6 py-16 text-center">
          <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400">
            <RefreshCw className="h-6 w-6 animate-spin" />
          </div>
          <h2 className="mt-4 text-base font-semibold text-slate-900 dark:text-slate-100">
            正在自动恢复 Tailscale 连接…
          </h2>
          <p className="mt-1.5 max-w-md text-xs leading-relaxed text-slate-500 dark:text-slate-400">
            正在使用已保存的节点凭证重新接入您的 tailnet，通常数秒内自动完成，无需重新登录。
          </p>
          <div className="mt-5 flex flex-wrap items-center justify-center gap-2.5">
            <button
              type="button"
              onClick={onRefresh}
              className="inline-flex items-center gap-1.5 rounded-xl border border-slate-200 bg-white px-4 py-2 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
            >
              <RefreshCw className="h-3.5 w-3.5" />
              <span>立即刷新</span>
            </button>
            <button
              type="button"
              onClick={onOpenTailscaleLogin}
              className="inline-flex items-center gap-1.5 rounded-xl border border-slate-200 bg-white px-4 py-2 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
            >
              <LogIn className="h-3.5 w-3.5" />
              <span>打开登录 / 网络设置</span>
            </button>
          </div>
        </div>
      ) : !tsReady ? (
        <div className="pd-card flex flex-col items-center justify-center px-6 py-16 text-center">
          <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400">
            <LogIn className="h-6 w-6" />
          </div>
          <h2 className="mt-4 text-base font-semibold text-slate-900 dark:text-slate-100">
            登录账号或选择组网途径
          </h2>
          <p className="mt-1.5 max-w-md text-xs leading-relaxed text-slate-500 dark:text-slate-400">
            {tailscaleStatus.error ??
              "PrismDesk 内置 Tailscale 引擎，无需安装或启动第二个软件，直接通过 Tailscale / Headscale 登录即可自动发现全部设备，也支持免登录局域网直连。"}
          </p>
          <div className="mt-5 flex flex-wrap items-center justify-center gap-2.5">
            <button
              type="button"
              onClick={onOpenTailscaleLogin}
              className="inline-flex items-center gap-1.5 rounded-xl bg-blue-600 px-4 py-2 text-xs font-semibold text-white shadow-sm shadow-blue-600/25 transition hover:bg-blue-700"
            >
              <LogIn className="h-3.5 w-3.5" />
              <span>使用 Tailscale 登录（内置免装）</span>
            </button>
            <button
              type="button"
              onClick={onRefresh}
              className="inline-flex items-center gap-1.5 rounded-xl border border-slate-200 bg-white px-4 py-2 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
            >
              <RefreshCw className="h-3.5 w-3.5" />
              <span>重新检测</span>
            </button>
          </div>
        </div>
      ) : filteredPeers.length === 0 ? (
        <div className="pd-card flex flex-col items-center justify-center px-6 py-16 text-center">
          <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-slate-100 text-slate-400 dark:bg-white/[0.06] dark:text-slate-500">
            <Monitor className="h-6 w-6" />
          </div>
          <h2 className="mt-4 text-sm font-semibold text-slate-900 dark:text-slate-100">
            {peers.length === 0 ? "暂未发现其他设备" : "没有符合筛选条件的设备"}
          </h2>
          <p className="mt-1 max-w-sm text-xs text-slate-500 dark:text-slate-400">
            {peers.length === 0
              ? tailscaleStatus?.active_provider === "direct_lan"
                ? "当前为局域网直连模式，点击下方按钮手动添加局域网设备 IP 后即可连接。"
                : "在另一台电脑上打开 PrismDesk 并登录同一 Tailscale 账号后，设备会自动出现在这里。"
              : "尝试清空搜索关键字或切换上方的设备筛选条件。"}
          </p>
          {peers.length === 0 && tailscaleStatus?.active_provider === "direct_lan" && (
            <button
              type="button"
              onClick={onOpenTailscaleLogin}
              className="mt-4 inline-flex items-center gap-1.5 rounded-xl bg-blue-600 px-4 py-2 text-xs font-semibold text-white shadow-sm transition hover:bg-blue-700"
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
              className="mt-4 rounded-xl border border-slate-200 bg-white px-3.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
            >
              显示全部设备
            </button>
          )}
        </div>
      ) : layoutMode === "grid" ? (
        <div className="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3">
          {filteredPeers.map((peer) => (
            <DeviceCard
              key={peer.id || peer.tailscale_ip}
              peer={peer}
              viewMode="grid"
              presets={presets}
              options={getOptionsForPeer(peer)}
              isCustomized={isPeerCustomized(peer)}
              activeSession={activeSessionByIp.get(peer.tailscale_ip)}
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
          ))}
        </div>
      ) : (
        <div className="space-y-2.5">
          {filteredPeers.map((peer) => (
            <DeviceCard
              key={peer.id || peer.tailscale_ip}
              peer={peer}
              viewMode="list"
              presets={presets}
              options={getOptionsForPeer(peer)}
              isCustomized={isPeerCustomized(peer)}
              activeSession={activeSessionByIp.get(peer.tailscale_ip)}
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
          ))}
        </div>
      )}
    </div>
  );
};
