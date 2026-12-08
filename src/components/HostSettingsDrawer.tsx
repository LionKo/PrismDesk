import React, { useEffect } from "react";
import { Server, X } from "lucide-react";
import type {
  AppConfig,
  PendingPairRequest,
  TailscaleStatus,
  UnifiedHostStatus,
} from "../types/prismdesk";
import { HostPanel } from "./HostPanel";

interface HostSettingsDrawerProps {
  open: boolean;
  hostStatus: UnifiedHostStatus | null;
  tailscaleStatus: TailscaleStatus | null;
  appConfig: AppConfig | null;
  togglingService: boolean;
  togglingPrivacy: boolean;
  togglingAutoPair: boolean;
  onToggleService: () => void;
  onTogglePrivacy: (enabled: boolean) => void;
  onToggleAutoPair: (enabled: boolean) => void;
  onUpdateVirtualDisplayConfig: (
    key: "host_ensure_only_display" | "host_headless_mode",
    value: boolean
  ) => void;
  onReviewPendingPair: (req: PendingPairRequest) => void;
  onRevokePairedClient: (hostIp: string) => Promise<void>;
  onOpenLogCenter: () => void;
  onClose: () => void;
}

export const HostSettingsDrawer: React.FC<HostSettingsDrawerProps> = ({
  open,
  hostStatus,
  tailscaleStatus,
  appConfig,
  togglingService,
  togglingPrivacy,
  togglingAutoPair,
  onToggleService,
  onTogglePrivacy,
  onToggleAutoPair,
  onUpdateVirtualDisplayConfig,
  onReviewPendingPair,
  onRevokePairedClient,
  onOpenLogCenter,
  onClose,
}) => {
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  const selfName = tailscaleStatus?.self_node?.hostname ?? "本机";
  const selfIp = tailscaleStatus?.self_node?.tailscale_ip ?? null;

  return (
    <div
      className="fixed inset-0 z-40 flex justify-end bg-black/65 backdrop-blur-sm"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-labelledby="host-settings-drawer-title"
    >
      <aside
        className="flex h-full w-full max-w-2xl flex-col border-l border-white/[0.09] bg-[#0E131D] shadow-[-24px_0_64px_-12px_rgba(0,0,0,0.85)]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Drawer Header */}
        <div className="flex items-center justify-between border-b border-white/[0.08] px-6 py-4">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl border border-cyan-400/25 bg-cyan-400/10 text-cyan-300">
              <Server className="h-4 w-4" />
            </div>
            <div>
              <h2
                id="host-settings-drawer-title"
                className="text-sm font-semibold text-slate-100"
              >
                本机被控详情 · {selfName}
              </h2>
              <p className="tabular-metric text-[11px] text-slate-400">
                {selfIp ? `${selfIp} · ` : ""}
                PrismDeskService 一体化宿主 · 本地 ACL 命名管道
              </p>
            </div>
          </div>

          <button
            type="button"
            onClick={onClose}
            aria-label="关闭本机被控详情抽屉"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-white/[0.06] hover:text-slate-100"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Drawer Body */}
        <div className="flex-1 overflow-y-auto px-6 py-5">
          <HostPanel
            inDrawer
            hostStatus={hostStatus}
            tailscaleStatus={tailscaleStatus}
            appConfig={appConfig}
            togglingService={togglingService}
            togglingPrivacy={togglingPrivacy}
            togglingAutoPair={togglingAutoPair}
            onToggleService={onToggleService}
            onTogglePrivacy={onTogglePrivacy}
            onToggleAutoPair={onToggleAutoPair}
            onUpdateVirtualDisplayConfig={onUpdateVirtualDisplayConfig}
            onReviewPendingPair={onReviewPendingPair}
            onRevokePairedClient={onRevokePairedClient}
            onOpenLogCenter={onOpenLogCenter}
          />
        </div>
      </aside>
    </div>
  );
};
