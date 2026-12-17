import React from "react";
import { LogIn, Monitor, RefreshCw } from "lucide-react";
import type {
  ActiveSession,
  QualityPreset,
  QualityPresetId,
  StreamLaunchOptions,
  StreamTelemetrySnapshot,
  TailscalePeer,
  TailscaleStatus,
  UnifiedHostStatus,
} from "../types/prismdesk";
import { DeviceCard } from "./DeviceCard";
import { isPeerControllingThisHost } from "../lib/tauri";
import type { SelectablePowerAction } from "./RemotePowerModal";

interface DevicesViewProps {
  tailscaleStatus: TailscaleStatus | null;
  hostStatus: UnifiedHostStatus | null;
  selectedPeer: TailscalePeer | null;
  selectedPeerWallpaper: string | null;
  presets: QualityPreset[];
  activeSessions: ActiveSession[];
  sessionTelemetry: StreamTelemetrySnapshot | null;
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
  onOpenRemotePower: (
    hostIp: string,
    hostName: string,
    action: SelectablePowerAction
  ) => void;
  onRevokePairing: (hostIp: string) => void;
  onOpenShortcuts: () => void;
  onOpenTailscaleLogin: () => void;
  onRefresh: () => void;
}

export const DevicesView: React.FC<DevicesViewProps> = ({
  tailscaleStatus,
  hostStatus,
  selectedPeer,
  selectedPeerWallpaper,
  presets,
  activeSessions,
  sessionTelemetry,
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
  onOpenRemotePower,
  onRevokePairing,
  onOpenShortcuts,
  onOpenTailscaleLogin,
  onRefresh,
}) => {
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

  if (!tailscaleStatus) {
    return (
      <div className="flex h-full min-h-[360px] flex-col items-center justify-center text-center">
        <RefreshCw className="h-5 w-5 animate-spin text-slate-400" />
        <p className="mt-3 text-xs font-medium text-slate-500 dark:text-slate-400">
          加载中…
        </p>
      </div>
    );
  }

  if (!tsReady && tsReconnecting) {
    return (
      <div className="flex h-full min-h-[360px] flex-col items-center justify-center text-center">
        <RefreshCw className="h-6 w-6 animate-spin text-blue-500" />
        <h2 className="mt-3.5 text-sm font-semibold text-slate-900 dark:text-slate-100">
          正在重连
        </h2>
        <div className="mt-4 flex items-center gap-2">
          <button
            type="button"
            onClick={onRefresh}
            className="pd-btn-secondary h-8 px-3.5 text-xs"
          >
            <RefreshCw className="h-3.5 w-3.5" />
            <span>刷新</span>
          </button>
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            className="pd-btn-secondary h-8 px-3.5 text-xs"
          >
            <LogIn className="h-3.5 w-3.5" />
            <span>网络设置</span>
          </button>
        </div>
      </div>
    );
  }

  if (!tsReady) {
    return (
      <div className="flex h-full min-h-[360px] flex-col items-center justify-center text-center">
        <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-slate-900/[0.045] text-slate-500 dark:bg-white/[0.06] dark:text-slate-400">
          <LogIn className="h-5 w-5" />
        </div>
        <h2 className="mt-3.5 text-sm font-semibold text-slate-900 dark:text-slate-100">
          未接入网络
        </h2>
        {tailscaleStatus.error && (
          <p className="mt-1.5 max-w-sm text-xs text-slate-500 dark:text-slate-400">
            {tailscaleStatus.error}
          </p>
        )}
        <div className="mt-4 flex items-center gap-2">
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            className="pd-btn-primary h-9 px-4 text-xs"
          >
            <LogIn className="h-3.5 w-3.5" />
            <span>登录 / 组网</span>
          </button>
          <button
            type="button"
            onClick={onRefresh}
            className="pd-btn-secondary h-9 px-3.5 text-xs"
          >
            <RefreshCw className="h-3.5 w-3.5" />
            <span>重试</span>
          </button>
        </div>
      </div>
    );
  }

  if (!selectedPeer) {
    return (
      <div className="flex h-full min-h-[360px] flex-col items-center justify-center text-center">
        <div className="flex h-12 w-12 items-center justify-center rounded-2xl bg-slate-900/[0.045] text-slate-400 dark:bg-white/[0.06] dark:text-slate-500">
          <Monitor className="h-5 w-5" />
        </div>
        <h2 className="mt-3.5 text-sm font-semibold text-slate-900 dark:text-slate-100">
          暂无设备
        </h2>
        {tailscaleStatus.active_provider === "direct_lan" && (
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            className="pd-btn-primary mt-4 h-9 px-4 text-xs"
          >
            <LogIn className="h-3.5 w-3.5" />
            <span>添加设备</span>
          </button>
        )}
      </div>
    );
  }

  const activeSession = activeSessions.find(
    (s) => s.host_ip === selectedPeer.tailscale_ip
  );

  return (
    <DeviceCard
      peer={selectedPeer}
      wallpaperDataUrl={selectedPeerWallpaper}
      presets={presets}
      options={getOptionsForPeer(selectedPeer)}
      isCustomized={isPeerCustomized(selectedPeer)}
      activeSession={activeSession}
      sessionTelemetry={sessionTelemetry}
      controllingThisHost={isPeerControllingThisHost(selectedPeer, hostStatus)}
      pinging={Boolean(pingingIps[selectedPeer.tailscale_ip])}
      connecting={Boolean(connectingIps[selectedPeer.tailscale_ip])}
      disconnecting={Boolean(disconnectingIps[selectedPeer.tailscale_ip])}
      onSelectPreset={(presetId) => onSelectPreset(selectedPeer, presetId)}
      onConnect={() => onConnectPeer(selectedPeer)}
      onDisconnect={() => onDisconnectPeer(selectedPeer.tailscale_ip)}
      onStartPairing={() => onStartPairing(selectedPeer)}
      onOpenAdvanced={() => onOpenAdvanced(selectedPeer)}
      onOpenShortcuts={onOpenShortcuts}
      onPing={() => onPingPeer(selectedPeer)}
      onOpenRemotePower={(action) =>
        onOpenRemotePower(
          selectedPeer.tailscale_ip,
          selectedPeer.hostname,
          action
        )
      }
      onRevokePairing={() => onRevokePairing(selectedPeer.tailscale_ip)}
    />
  );
};
