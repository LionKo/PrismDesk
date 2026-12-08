import React, { useMemo, useState } from "react";
import {
  AlertTriangle,
  ExternalLink,
  Laptop,
  RefreshCw,
  WifiOff,
} from "lucide-react";
import type {
  ActiveSession,
  QualityPreset,
  QualityPresetId,
  StreamLaunchOptions,
  TailscalePeer,
  TailscaleStatus,
} from "../types/prismdesk";
import { DeviceCard } from "./DeviceCard";

interface DeviceGalleryProps {
  tailscaleStatus: TailscaleStatus | null;
  presets: QualityPreset[];
  activeSessions: ActiveSession[];
  getOptionsForPeer: (peer: TailscalePeer) => StreamLaunchOptions;
  isPeerCustomized: (peer: TailscalePeer) => boolean;
  pingingIps: Record<string, boolean>;
  connectingIps: Record<string, boolean>;
  disconnectingIps: Record<string, boolean>;
  onSelectPreset: (peer: TailscalePeer, presetId: QualityPresetId) => void;
  onPingPeer: (peer: TailscalePeer) => void;
  onConnectPeer: (peer: TailscalePeer) => void;
  onDisconnectPeer: (hostIp: string) => void;
  onStartPairing: (peer: TailscalePeer) => void;
  onOpenAdvanced: (peer: TailscalePeer) => void;
  onOpenShortcuts: () => void;
  onOpenTailscaleLogin: () => void;
  onRefresh: () => void;
}

type FilterMode = "all" | "online" | "paired";

export const DeviceGallery: React.FC<DeviceGalleryProps> = ({
  tailscaleStatus,
  presets,
  activeSessions,
  getOptionsForPeer,
  isPeerCustomized,
  pingingIps,
  connectingIps,
  disconnectingIps,
  onSelectPreset,
  onPingPeer,
  onConnectPeer,
  onDisconnectPeer,
  onStartPairing,
  onOpenAdvanced,
  onOpenShortcuts,
  onOpenTailscaleLogin,
  onRefresh,
}) => {
  const [filter, setFilter] = useState<FilterMode>("all");

  const remotePeers = useMemo(() => {
    const raw = (tailscaleStatus?.peers ?? []).filter((p) => !p.is_self);
    return [...raw].sort((a, b) => {
      if (a.online !== b.online) return a.online ? -1 : 1;
      if (a.paired !== b.paired) return a.paired ? -1 : 1;
      return a.hostname.localeCompare(b.hostname);
    });
  }, [tailscaleStatus]);

  const filteredPeers = useMemo(() => {
    switch (filter) {
      case "online":
        return remotePeers.filter((p) => p.online);
      case "paired":
        return remotePeers.filter((p) => p.paired);
      default:
        return remotePeers;
    }
  }, [remotePeers, filter]);

  const onlineCount = remotePeers.filter((p) => p.online).length;
  const pairedCount = remotePeers.filter((p) => p.paired).length;

  const tsUnavailable =
    tailscaleStatus !== null &&
    (!tailscaleStatus.installed ||
      !tailscaleStatus.running ||
      !tailscaleStatus.logged_in ||
      tailscaleStatus.needs_approval);

  return (
    <section className="space-y-4">
      {/* Unified "My Devices" Header + Filter Bar */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-2.5">
          <h2 className="text-sm font-semibold tracking-tight text-slate-100">
            我的设备
          </h2>
          <span className="tabular-metric rounded-md border border-white/[0.08] bg-[#111622]/80 px-2 py-0.5 text-[11px] text-slate-400">
            Tailnet 共 {remotePeers.length} 台 · 在线 {onlineCount} 台
          </span>
        </div>

        {/* Filter Tabs */}
        <div className="flex items-center gap-1 rounded-xl border border-white/[0.08] bg-[#111622]/80 p-1 text-xs">
          <FilterTab
            active={filter === "all"}
            label="全部"
            count={remotePeers.length}
            onClick={() => setFilter("all")}
          />
          <FilterTab
            active={filter === "online"}
            label="在线"
            count={onlineCount}
            onClick={() => setFilter("online")}
          />
          <FilterTab
            active={filter === "paired"}
            label="已配对"
            count={pairedCount}
            onClick={() => setFilter("paired")}
          />
        </div>
      </div>

      {/* Tailscale Auth/Install Warning Banner */}
      {tsUnavailable && tailscaleStatus && (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-amber-500/30 bg-amber-500/[0.07] px-5 py-4">
          <div className="flex items-start gap-3">
            {tailscaleStatus.installed ? (
              <AlertTriangle className="mt-0.5 h-5 w-5 shrink-0 text-amber-400" />
            ) : (
              <WifiOff className="mt-0.5 h-5 w-5 shrink-0 text-rose-400" />
            )}
            <div className="space-y-1">
              <div className="text-xs font-semibold text-amber-100">
                {!tailscaleStatus.installed
                  ? "未检测到系统级 Tailscale"
                  : !tailscaleStatus.running
                    ? "系统 Tailscale 服务当前未运行"
                    : tailscaleStatus.needs_approval
                      ? "本机正在等待 Tailnet 管理员审批"
                      : "系统 Tailscale 尚未登录账号"}
              </div>
              <p className="text-[11px] leading-relaxed text-amber-200/80">
                {tailscaleStatus.error ??
                  "PrismDesk 复用系统级 Tailscale 内核态 Wintun 通道，绝不修改您现有的 Profile、Exit Node 或企业路由策略。"}
              </p>
            </div>
          </div>

          <div className="flex items-center gap-2">
            {tailscaleStatus.installed && (
              <button
                type="button"
                onClick={onOpenTailscaleLogin}
                className="inline-flex items-center gap-1.5 rounded-xl bg-amber-400 px-3.5 py-2 text-xs font-semibold text-slate-950 transition hover:bg-amber-300"
              >
                <span>打开 Tailscale 登录 / 审批</span>
                <ExternalLink className="h-3.5 w-3.5" />
              </button>
            )}
            <button
              type="button"
              onClick={onRefresh}
              className="inline-flex items-center gap-1.5 rounded-xl border border-white/[0.12] bg-[#111622] px-3 py-2 text-xs text-slate-200 transition hover:border-cyan-400/35"
            >
              <RefreshCw className="h-3.5 w-3.5" />
              <span>重新检测</span>
            </button>
          </div>
        </div>
      )}

      {/* Bento Device Grid */}
      {filteredPeers.length === 0 ? (
        <div className="obsidian-surface flex flex-col items-center justify-center rounded-2xl px-6 py-14 text-center">
          <Laptop className="h-8 w-8 text-slate-600" />
          <p className="mt-3 text-sm font-medium text-slate-300">
            {remotePeers.length === 0
              ? "当前 Tailnet 下暂未发现其他对端设备"
              : "当前筛选条件下没有匹配设备"}
          </p>
          <p className="mt-1 max-w-md text-xs text-slate-500">
            {remotePeers.length === 0
              ? "请确认目标被控电脑已加入同一个 Tailscale 网络并保持在线，然后点击右上角刷新按钮。"
              : "可切换至「全部」查看所有已发现的 Tailscale 节点。"}
          </p>
        </div>
      ) : (
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-2 xl:grid-cols-3">
          {filteredPeers.map((peer) => {
            const activeSession =
              activeSessions.find((s) => s.host_ip === peer.tailscale_ip) ?? null;

            return (
              <DeviceCard
                key={peer.id}
                peer={peer}
                presets={presets}
                options={getOptionsForPeer(peer)}
                isCustomized={isPeerCustomized(peer)}
                activeSession={activeSession}
                isPinging={Boolean(pingingIps[peer.tailscale_ip])}
                isConnecting={Boolean(connectingIps[peer.tailscale_ip])}
                isDisconnecting={Boolean(disconnectingIps[peer.tailscale_ip])}
                onSelectPreset={(presetId) => onSelectPreset(peer, presetId)}
                onPing={() => onPingPeer(peer)}
                onConnect={() => onConnectPeer(peer)}
                onDisconnect={() => onDisconnectPeer(peer.tailscale_ip)}
                onStartPairing={() => onStartPairing(peer)}
                onOpenAdvanced={() => onOpenAdvanced(peer)}
                onOpenShortcuts={onOpenShortcuts}
              />
            );
          })}
        </div>
      )}
    </section>
  );
};

const FilterTab: React.FC<{
  active: boolean;
  label: string;
  count: number;
  onClick: () => void;
}> = ({ active, label, count, onClick }) => (
  <button
    type="button"
    onClick={onClick}
    className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 text-xs font-medium transition ${
      active
        ? "bg-white/[0.09] text-slate-100"
        : "text-slate-400 hover:text-slate-200"
    }`}
  >
    <span>{label}</span>
    <span className="tabular-metric rounded bg-black/35 px-1.5 py-0.2 text-[10px] text-slate-300">
      {count}
    </span>
  </button>
);
