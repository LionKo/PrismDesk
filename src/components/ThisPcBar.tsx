import React from "react";
import {
  ChevronRight,
  EyeOff,
  Laptop,
  Loader2,
  MonitorSmartphone,
  Power,
  SlidersHorizontal,
  Zap,
} from "lucide-react";
import type {
  AppConfig,
  TailscaleStatus,
  UnifiedHostStatus,
} from "../types/prismdesk";

interface ThisPcBarProps {
  tailscaleStatus: TailscaleStatus | null;
  hostStatus: UnifiedHostStatus | null;
  appConfig: AppConfig | null;
  togglingAllowRemote: boolean;
  togglingPrivacy: boolean;
  togglingAutoPair: boolean;
  onToggleAllowRemote: (enabled: boolean) => void;
  onTogglePrivacy: (enabled: boolean) => void;
  onToggleAutoPair: (enabled: boolean) => void;
  onToggleAutostartMinimized: (enabled: boolean) => void;
  onOpenHostDrawer: () => void;
}

export const ThisPcBar: React.FC<ThisPcBarProps> = ({
  tailscaleStatus,
  hostStatus,
  appConfig,
  togglingAllowRemote,
  togglingPrivacy,
  togglingAutoPair,
  onToggleAllowRemote,
  onTogglePrivacy,
  onToggleAutoPair,
  onToggleAutostartMinimized,
  onOpenHostDrawer,
}) => {
  const selfNode = tailscaleStatus?.self_node ?? null;
  const hostname = selfNode?.hostname ?? "本机设备";
  const selfIp = selfNode?.tailscale_ip ?? "等待 Tailnet IP";

  const allowRemote = appConfig?.allow_remote_control ?? true;
  const serviceRunning = Boolean(hostStatus?.service_running);
  const legacyConflict = hostStatus?.legacy_conflict ?? null;
  const hasPortConflict = Boolean(legacyConflict && !serviceRunning);

  const vdaOk = Boolean(hostStatus?.vda_ok);
  const ensureOnly =
    appConfig?.host_ensure_only_display ??
    Boolean(hostStatus?.ensure_only_display);
  const headless =
    appConfig?.host_headless_mode ?? Boolean(hostStatus?.headless_mode);
  const privacyEnabled = Boolean(hostStatus?.privacy_blackout_enabled);
  const privacyReady = Boolean(
    hostStatus?.privacy_mode_ready && vdaOk && ensureOnly && headless
  );
  const autoPairSameTailnet =
    hostStatus?.auto_pair_same_tailnet ??
    appConfig?.auto_pair_same_tailnet ??
    true;
  const autostartMinimized = Boolean(appConfig?.autostart_minimized);

  const pairedCount = hostStatus?.paired_clients?.length ?? 0;
  const pendingCount = hostStatus?.pending_pair_requests?.length ?? 0;

  let statusDotClass = "bg-slate-400";
  let statusPillClass =
    "border-white/[0.1] bg-white/[0.04] text-slate-300";
  let statusLabel = "仅控制其他设备";

  if (hasPortConflict) {
    statusDotClass =
      "bg-amber-400 shadow-[0_0_8px_rgba(245,158,11,0.75)]";
    statusPillClass =
      "border-amber-500/35 bg-amber-500/[0.1] text-amber-200";
    statusLabel = "端口被旧服务占用";
  } else if (allowRemote && serviceRunning) {
    statusDotClass =
      "bg-emerald-400 shadow-[0_0_8px_rgba(16,185,129,0.8)]";
    statusPillClass =
      "border-emerald-500/30 bg-emerald-500/[0.1] text-emerald-200";
    statusLabel = "可被远程控制";
  } else if (allowRemote && !serviceRunning) {
    statusDotClass =
      "bg-amber-400 shadow-[0_0_8px_rgba(245,158,11,0.7)]";
    statusPillClass =
      "border-amber-500/30 bg-amber-500/[0.08] text-amber-200";
    statusLabel = togglingAllowRemote ? "正在启动被控服务…" : "被控服务待就绪";
  }

  return (
    <section
      aria-label="本机远控状态"
      className="obsidian-card relative overflow-hidden rounded-2xl px-4 py-3.5 sm:px-5"
    >
      {/* Subtle top-edge obsidian-cyan highlight */}
      <div
        aria-hidden="true"
        className="pointer-events-none absolute inset-x-0 top-0 h-px bg-gradient-to-r from-transparent via-cyan-400/35 to-transparent"
      />

      <div className="flex flex-wrap items-center justify-between gap-3.5">
        {/* Left: This PC Identity + Live Remote-Control State + VDA Badge */}
        <div className="flex min-w-0 flex-wrap items-center gap-3">
          <div
            className={`flex h-10 w-10 shrink-0 items-center justify-center rounded-xl border ${
              allowRemote && serviceRunning
                ? "border-emerald-400/30 bg-emerald-400/10 text-emerald-300 shadow-[0_0_20px_-8px_rgba(16,185,129,0.55)]"
                : hasPortConflict
                  ? "border-amber-400/30 bg-amber-400/10 text-amber-300"
                  : "border-cyan-400/25 bg-cyan-400/10 text-cyan-300"
            }`}
          >
            <Laptop className="h-4 w-4" />
          </div>

          <div className="min-w-0 space-y-1">
            <div className="flex flex-wrap items-center gap-2">
              <span className="rounded bg-cyan-400/15 px-1.5 py-0.5 text-[10px] font-semibold tracking-wide text-cyan-300">
                本机
              </span>
              <h2 className="truncate text-sm font-semibold tracking-tight text-slate-100">
                {hostname}
              </h2>
              <span className="tabular-metric rounded-md border border-white/[0.08] bg-[#0B0E14]/80 px-2 py-0.5 text-xs text-cyan-200">
                {selfIp}
              </span>
            </div>

            <div className="flex flex-wrap items-center gap-2 text-[11px]">
              {/* Live Status Pill */}
              <span
                title={legacyConflict ?? undefined}
                className={`inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 font-medium ${statusPillClass}`}
              >
                <span
                  className={`h-1.5 w-1.5 shrink-0 rounded-full ${statusDotClass}`}
                />
                <span>{statusLabel}</span>
              </span>

              {/* VDA Virtual Display Badge */}
              <span
                title={hostStatus?.vda_status ?? "虚拟显示器驱动状态"}
                className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 font-medium ${
                  vdaOk
                    ? "border-cyan-400/25 bg-cyan-400/[0.08] text-cyan-200"
                    : "border-white/[0.08] bg-white/[0.03] text-slate-400"
                }`}
              >
                <MonitorSmartphone className="h-3 w-3 shrink-0" />
                <span>{vdaOk ? "虚拟屏就绪" : "未检测到"}</span>
              </span>

              {allowRemote && serviceRunning && (
                <span className="tabular-metric hidden text-slate-500 sm:inline">
                  端口 {hostStatus?.listen_port ?? appConfig?.host_listen_port ?? 47989} · 活跃连接{" "}
                  {hostStatus?.active_client_count ?? 0}
                </span>
              )}
            </div>
          </div>
        </div>

        {/* Middle / Right: Master Switch + Quick Toggles + Host Details Drawer Trigger */}
        <div className="flex flex-wrap items-center gap-2">
          {/* Prominent Master Switch: 允许远程控制本机 */}
          <button
            type="button"
            role="switch"
            aria-checked={allowRemote}
            disabled={togglingAllowRemote}
            onClick={() => onToggleAllowRemote(!allowRemote)}
            title="开启后允许已授权的 Tailnet 设备远程连接本机，并自动管理后台 PrismDeskService"
            className={`inline-flex h-9 items-center gap-2.5 rounded-xl border px-3.5 text-xs font-semibold transition disabled:opacity-60 ${
              allowRemote
                ? "border-emerald-400/35 bg-emerald-500/[0.12] text-emerald-100 shadow-[0_0_22px_-10px_rgba(16,185,129,0.65)] hover:bg-emerald-500/[0.18]"
                : "border-white/[0.1] bg-[#0B0E14]/80 text-slate-300 hover:border-white/[0.18] hover:text-slate-100"
            }`}
          >
            {togglingAllowRemote && (
              <Loader2 className="h-3.5 w-3.5 animate-spin text-cyan-300" />
            )}
            <span>允许远程控制本机</span>
            <span
              className={`relative inline-flex h-4 w-7 shrink-0 items-center rounded-full transition-colors ${
                allowRemote ? "bg-emerald-400" : "bg-slate-700"
              }`}
            >
              <span
                className={`inline-block h-3 w-3 transform rounded-full bg-slate-950 shadow transition-transform ${
                  allowRemote ? "translate-x-3.5" : "translate-x-0.5"
                }`}
              />
            </span>
          </button>

          {/* Compact Quick Toggle: 同账号免 PIN */}
          <button
            type="button"
            role="switch"
            aria-checked={autoPairSameTailnet}
            disabled={togglingAutoPair}
            onClick={() => onToggleAutoPair(!autoPairSameTailnet)}
            title="开启后，同一 Tailscale 账号下的自有设备点击「连接桌面」自动交换证书免输 PIN；关闭后所有新设备需手动 PIN 审批"
            className={`inline-flex h-9 items-center gap-1.5 rounded-xl border px-2.5 text-xs font-medium transition disabled:cursor-not-allowed disabled:opacity-50 ${
              autoPairSameTailnet
                ? "border-cyan-400/35 bg-cyan-400/12 text-cyan-200"
                : "border-white/[0.08] bg-[#0B0E14]/70 text-slate-300 hover:border-white/[0.16] hover:text-slate-100"
            }`}
          >
            {togglingAutoPair ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin text-cyan-300" />
            ) : (
              <Zap
                className={`h-3.5 w-3.5 shrink-0 ${
                  autoPairSameTailnet ? "text-emerald-300" : "text-slate-400"
                }`}
              />
            )}
            <span>同账号免 PIN</span>
            <span
              className={`h-1.5 w-1.5 rounded-full ${
                autoPairSameTailnet ? "bg-emerald-400" : "bg-slate-600"
              }`}
            />
          </button>

          {/* Compact Quick Toggle: 防窥黑屏 (virtual-display-gated) */}
          <button
            type="button"
            role="switch"
            aria-checked={privacyEnabled}
            disabled={togglingPrivacy || (!privacyReady && !privacyEnabled)}
            onClick={() => onTogglePrivacy(!privacyEnabled)}
            title={
              privacyReady
                ? "开启后远程控制期间隐藏本机物理屏幕内容（基于独占虚拟屏）"
                : "需开启被控服务且虚拟屏 VDA / 独占虚拟屏 / 无头模式全部就绪后方可启用"
            }
            className={`inline-flex h-9 items-center gap-1.5 rounded-xl border px-2.5 text-xs font-medium transition disabled:cursor-not-allowed disabled:opacity-45 ${
              privacyEnabled
                ? "border-cyan-400/40 bg-cyan-400/15 text-cyan-200"
                : "border-white/[0.08] bg-[#0B0E14]/70 text-slate-300 hover:border-white/[0.16] hover:text-slate-100"
            }`}
          >
            {togglingPrivacy ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin text-cyan-300" />
            ) : (
              <EyeOff className="h-3.5 w-3.5 shrink-0" />
            )}
            <span>防窥黑屏</span>
            <span
              className={`h-1.5 w-1.5 rounded-full ${
                privacyEnabled ? "bg-cyan-400" : "bg-slate-600"
              }`}
            />
          </button>

          {/* Compact Quick Toggle: 开机自启隐藏到托盘 */}
          <button
            type="button"
            role="switch"
            aria-checked={autostartMinimized}
            onClick={() => onToggleAutostartMinimized(!autostartMinimized)}
            title="开启后开机静默启动并隐藏至系统托盘（保存于 prismdesk.json）"
            className={`inline-flex h-9 items-center gap-1.5 rounded-xl border px-2.5 text-xs font-medium transition ${
              autostartMinimized
                ? "border-cyan-400/35 bg-cyan-400/12 text-cyan-200"
                : "border-white/[0.08] bg-[#0B0E14]/70 text-slate-300 hover:border-white/[0.16] hover:text-slate-100"
            }`}
          >
            <Power className="h-3.5 w-3.5 shrink-0" />
            <span>开机自启隐藏到托盘</span>
            <span
              className={`h-1.5 w-1.5 rounded-full ${
                autostartMinimized ? "bg-cyan-400" : "bg-slate-600"
              }`}
            />
          </button>

          {/* Drawer Button: 本机被控详情 */}
          <button
            type="button"
            onClick={onOpenHostDrawer}
            className="inline-flex h-9 items-center gap-1.5 rounded-xl border border-cyan-400/30 bg-cyan-400/[0.09] px-3 text-xs font-medium text-cyan-200 transition hover:border-cyan-400/50 hover:bg-cyan-400/15"
          >
            <SlidersHorizontal className="h-3.5 w-3.5 shrink-0" />
            <span>本机被控详情</span>
            {pendingCount > 0 ? (
              <span
                title={`${pendingCount} 条待审批配对请求`}
                className="tabular-metric inline-flex h-4 min-w-[16px] items-center justify-center rounded-full bg-amber-400 px-1 text-[10px] font-bold text-slate-950"
              >
                {pendingCount}
              </span>
            ) : (
              pairedCount > 0 && (
                <span
                  title={`已授权 ${pairedCount} 台控制端设备`}
                  className="tabular-metric inline-flex h-4 min-w-[16px] items-center justify-center rounded-full border border-cyan-400/30 bg-black/35 px-1 text-[10px] font-semibold text-cyan-200"
                >
                  {pairedCount}
                </span>
              )
            )}
            <ChevronRight className="h-3.5 w-3.5 opacity-75" />
          </button>
        </div>
      </div>
    </section>
  );
};
