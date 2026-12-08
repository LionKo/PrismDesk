import React from "react";
import {
  AlertTriangle,
  CheckCircle2,
  ExternalLink,
  FileText,
  Keyboard,
  Minimize2,
  RefreshCw,
  WifiOff,
} from "lucide-react";
import type { TailscaleStatus } from "../types/prismdesk";

interface TopBarProps {
  tailscaleStatus: TailscaleStatus | null;
  isRefreshing: boolean;
  onRefresh: () => void;
  onOpenTailscaleLogin: () => void;
  onOpenShortcuts: () => void;
  onOpenLogCenter: () => void;
  onHideToTray: () => void;
  isDemoMode: boolean;
}

export const TopBar: React.FC<TopBarProps> = ({
  tailscaleStatus,
  isRefreshing,
  onRefresh,
  onOpenTailscaleLogin,
  onOpenShortcuts,
  onOpenLogCenter,
  onHideToTray,
  isDemoMode,
}) => {
  const tsInstalled = tailscaleStatus?.installed ?? false;
  const tsRunning = tailscaleStatus?.running ?? false;
  const tsLoggedIn = tailscaleStatus?.logged_in ?? false;
  const tsNeedsApproval = tailscaleStatus?.needs_approval ?? false;
  const selfIp = tailscaleStatus?.self_node?.tailscale_ip ?? null;
  const tailnetName = tailscaleStatus?.tailnet_name ?? null;

  const tsHealthy = tsInstalled && tsRunning && tsLoggedIn && !tsNeedsApproval;
  const needsLoginAction = !tsLoggedIn || tsNeedsApproval || !tsRunning;

  return (
    <header className="sticky top-0 z-30 border-b border-white/[0.08] bg-[#0B0E14]/85 backdrop-blur-xl">
      <div className="mx-auto flex max-w-[1400px] flex-wrap items-center justify-between gap-3 px-4 py-3 sm:px-6">
        {/* Left: Brand Identity */}
        <div className="flex items-center gap-3">
          <div className="relative flex h-9 w-9 shrink-0 items-center justify-center rounded-xl border border-cyan-400/30 bg-gradient-to-br from-cyan-400/20 via-[#111622] to-[#0B0E14] shadow-[0_0_20px_-6px_rgba(34,211,238,0.45)]">
            <svg
              viewBox="0 0 24 24"
              fill="none"
              className="h-5 w-5 text-cyan-400"
              aria-hidden="true"
            >
              <path
                d="M12 2.5L21 8V16L12 21.5L3 16V8L12 2.5Z"
                stroke="currentColor"
                strokeWidth="1.7"
                strokeLinejoin="round"
              />
              <path
                d="M12 2.5V12M12 12L21 8M12 12L3 8M12 12V21.5"
                stroke="currentColor"
                strokeWidth="1.4"
                strokeOpacity="0.6"
                strokeLinejoin="round"
              />
              <circle cx="12" cy="12" r="2" fill="#22D3EE" />
            </svg>
          </div>

          <div className="flex flex-col">
            <div className="flex items-center gap-2">
              <h1 className="text-[15px] font-semibold tracking-tight text-slate-100">
                PrismDesk
              </h1>
              <span className="rounded-md border border-white/[0.09] bg-white/[0.04] px-1.5 py-0.5 text-[10px] font-medium tracking-wide text-slate-400">
                一体远程桌面 · GPL-3.0
              </span>
              {isDemoMode && (
                <span
                  title="当前运行在浏览器预览模式，展示内置演示数据"
                  className="hidden rounded-md border border-cyan-400/20 bg-cyan-400/10 px-1.5 py-0.5 text-[10px] font-medium text-cyan-300 xl:inline-flex"
                >
                  UI 预览
                </span>
              )}
            </div>
            <p className="text-[11px] text-slate-500">
              内置原生串流引擎 · 自有宿主服务 · 虚拟显示器 VDA · Tailscale 底座
            </p>
          </div>
        </div>

        {/* Right: Tailscale Status Pill + Log Center + Shortcuts + Tray + Refresh */}
        <div className="flex items-center gap-1.5">
          {/* Live Tailscale Pill */}
          <div
            className={`flex items-center gap-2 rounded-xl border px-2.5 py-1.5 text-xs ${
              tsHealthy
                ? "border-emerald-500/25 bg-emerald-500/[0.07] text-emerald-200"
                : !tsInstalled
                  ? "border-rose-500/25 bg-rose-500/[0.07] text-rose-200"
                  : "border-amber-500/25 bg-amber-500/[0.08] text-amber-200"
            }`}
          >
            {tsHealthy ? (
              <CheckCircle2 className="h-3.5 w-3.5 shrink-0 text-emerald-400" />
            ) : !tsInstalled ? (
              <WifiOff className="h-3.5 w-3.5 shrink-0 text-rose-400" />
            ) : (
              <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-400" />
            )}

            <div className="flex items-center gap-2">
              {tsHealthy ? (
                <>
                  <span className="hidden max-w-[125px] truncate text-slate-300 2xl:inline">
                    {tailnetName ?? "Tailscale"}
                  </span>
                  {selfIp && (
                    <span className="tabular-metric rounded bg-black/30 px-1.5 py-0.5 text-[11px] text-emerald-300">
                      {selfIp}
                    </span>
                  )}
                </>
              ) : !tsInstalled ? (
                <span>未检测到 Tailscale</span>
              ) : !tsRunning ? (
                <span>Tailscale 未运行</span>
              ) : tsNeedsApproval ? (
                <span>等待审批</span>
              ) : (
                <span>未登录</span>
              )}
            </div>

            {needsLoginAction && tsInstalled && (
              <button
                type="button"
                onClick={onOpenTailscaleLogin}
                className="ml-0.5 inline-flex items-center gap-1 rounded-md border border-amber-400/30 bg-amber-400/15 px-2 py-0.5 text-[11px] font-medium text-amber-100 transition hover:bg-amber-400/25"
              >
                <span>{tsNeedsApproval ? "审批" : "登录"}</span>
                <ExternalLink className="h-3 w-3" />
              </button>
            )}
          </div>

          {/* Unified Log Center */}
          <button
            type="button"
            onClick={onOpenLogCenter}
            title="统一日志中心（prismdesk.log）"
            className="inline-flex h-8 items-center gap-1.5 rounded-xl border border-white/[0.08] bg-[#111622]/85 px-2.5 text-xs text-slate-300 transition hover:border-cyan-400/30 hover:text-cyan-200"
          >
            <FileText className="h-3.5 w-3.5" />
            <span className="hidden md:inline">日志中心</span>
          </button>

          {/* Shortcut Cheatsheet */}
          <button
            type="button"
            onClick={onOpenShortcuts}
            title="串流快捷键速查"
            className="inline-flex h-8 items-center gap-1.5 rounded-xl border border-white/[0.08] bg-[#111622]/85 px-2.5 text-xs text-slate-300 transition hover:border-cyan-400/30 hover:text-cyan-200"
          >
            <Keyboard className="h-3.5 w-3.5" />
            <span className="hidden xl:inline">快捷键</span>
          </button>

          {/* Minimize to Tray */}
          <button
            type="button"
            onClick={onHideToTray}
            title="最小化到系统托盘常驻后台"
            className="inline-flex h-8 items-center gap-1.5 rounded-xl border border-white/[0.08] bg-[#111622]/85 px-2.5 text-xs text-slate-300 transition hover:border-cyan-400/30 hover:text-cyan-200"
          >
            <Minimize2 className="h-3.5 w-3.5" />
            <span className="hidden lg:inline">最小化到托盘</span>
          </button>

          {/* Refresh Button */}
          <button
            type="button"
            onClick={onRefresh}
            disabled={isRefreshing}
            title="刷新设备与体检状态"
            className="inline-flex h-8 w-8 items-center justify-center rounded-xl border border-white/[0.08] bg-[#111622]/85 text-slate-300 transition hover:border-cyan-400/30 hover:text-cyan-200 disabled:opacity-50"
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${isRefreshing ? "animate-spin text-cyan-400" : ""}`}
            />
          </button>
        </div>
      </div>
    </header>
  );
};
