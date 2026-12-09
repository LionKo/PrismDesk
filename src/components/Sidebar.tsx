import React from "react";
import {
  ArrowUpCircle,
  Laptop,
  LogIn,
  Monitor,
  Moon,
  RefreshCw,
  Settings,
  Sun,
} from "lucide-react";
import type {
  PreflightReport,
  TailscaleStatus,
  UnifiedHostStatus,
} from "../types/prismdesk";

const prismDeskIcon = new URL("../../src-tauri/icons/icon.svg", import.meta.url)
  .href;

export type NavTab = "devices" | "host" | "settings";
export type ThemeMode = "light" | "dark";

interface SidebarProps {
  activeTab: NavTab;
  onSelectTab: (tab: NavTab) => void;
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

export const Sidebar: React.FC<SidebarProps> = ({
  activeTab,
  onSelectTab,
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
  const peers = tailscaleStatus?.peers ?? [];
  const onlinePeerCount = peers.filter((p) => p.online).length;
  const pendingPairCount = hostStatus?.pending_pair_requests?.length ?? 0;
  const hostRunning = Boolean(hostStatus?.service_running);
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
  const selfIp = tailscaleStatus?.self_node?.tailscale_ip ?? null;
  const diagOverall = preflightReport?.overall ?? null;
  const activeProvider = tailscaleStatus?.active_provider ?? "embedded_tsnet";
  const providerTitle =
    activeProvider === "embedded_tsnet"
      ? tailscaleStatus?.tun_active
        ? "Tailscale 整机直连"
        : "Tailscale 内置"
      : activeProvider === "headscale"
        ? tailscaleStatus?.tun_active
          ? "Headscale 整机直连"
          : "Headscale 内置"
        : activeProvider === "direct_lan"
          ? "局域网直连"
          : "系统 Tailscale";

  const navItems: {
    id: NavTab;
    label: string;
    icon: React.ComponentType<{ className?: string }>;
    badge?: React.ReactNode;
  }[] = [
    {
      id: "devices",
      label: "远程设备",
      icon: Monitor,
      badge:
        onlinePeerCount > 0 ? (
          <span
            className={`tabular-metric text-[11px] font-medium ${
              activeTab === "devices"
                ? "text-blue-600/80 dark:text-blue-400/80"
                : "text-slate-400 dark:text-slate-500"
            }`}
          >
            {onlinePeerCount}
          </span>
        ) : undefined,
    },
    {
      id: "host",
      label: "本机被控",
      icon: Laptop,
      badge:
        pendingPairCount > 0 ? (
          <span className="tabular-metric flex h-[18px] min-w-[18px] items-center justify-center rounded-full bg-amber-500 px-1 text-[10px] font-semibold text-white">
            {pendingPairCount}
          </span>
        ) : hostRunning ? (
          <span
            className="h-1.5 w-1.5 rounded-full bg-emerald-500"
            title="本机可被控"
          />
        ) : undefined,
    },
    {
      id: "settings",
      label: "设置",
      icon: Settings,
      badge:
        diagOverall === "error" ? (
          <span className="h-1.5 w-1.5 rounded-full bg-rose-500" title="存在异常项" />
        ) : diagOverall === "warn" ? (
          <span className="h-1.5 w-1.5 rounded-full bg-amber-500" title="存在提醒项" />
        ) : availableUpdateVersion ? (
          <span
            className="h-1.5 w-1.5 rounded-full bg-blue-500"
            title={`发现新版本 v${availableUpdateVersion}`}
          />
        ) : undefined,
    },
  ];

  return (
    <aside className="flex h-full w-[200px] shrink-0 flex-col border-r border-slate-900/[0.07] bg-[#F2F4F7] select-none dark:border-white/[0.06] dark:bg-[#11141B]">
      {/* Brand Header */}
      <div className="flex items-center gap-2.5 px-3.5 pt-4 pb-4">
        <img
          src={prismDeskIcon}
          alt=""
          width={28}
          height={28}
          className="h-7 w-7 shrink-0"
        />
        <div className="min-w-0 flex-1">
          <div className="truncate text-[14px] leading-tight font-semibold tracking-[-0.015em] text-slate-900 dark:text-slate-100">
            PrismDesk
          </div>
          {(appVersion || isDemoMode) && (
            <div className="mt-0.5 flex items-center gap-1.5">
              {appVersion && (
                <button
                  type="button"
                  onClick={onOpenUpdate}
                  title={
                    availableUpdateVersion
                      ? `当前 v${appVersion} · 发现新版本 v${availableUpdateVersion}`
                      : `当前版本 v${appVersion} · 点击检查更新`
                  }
                  className={`tabular-metric rounded font-mono text-[10.5px] leading-none font-medium transition-colors ${
                    availableUpdateVersion
                      ? "bg-blue-500/10 px-1 py-0.5 text-blue-600 hover:bg-blue-500/15 dark:bg-blue-500/15 dark:text-blue-400 dark:hover:bg-blue-500/25"
                      : "text-slate-400 hover:text-slate-600 dark:text-slate-500 dark:hover:text-slate-300"
                  }`}
                >
                  v{appVersion}
                </button>
              )}
              {isDemoMode && (
                <span className="rounded bg-slate-900/[0.06] px-1 py-[1px] text-[9px] leading-tight font-medium uppercase tracking-wide text-slate-500 dark:bg-white/[0.08] dark:text-slate-400">
                  Demo
                </span>
              )}
            </div>
          )}
        </div>
      </div>

      {/* Primary Navigation */}
      <nav className="flex-1 space-y-0.5 px-2.5" aria-label="主导航">
        {navItems.map((item) => {
          const Icon = item.icon;
          const active = activeTab === item.id;
          return (
            <button
              key={item.id}
              type="button"
              onClick={() => onSelectTab(item.id)}
              className={`group flex w-full items-center justify-between rounded-lg px-2.5 py-2 text-[13px] font-medium transition-colors duration-150 ${
                active
                  ? "bg-blue-600/[0.09] text-blue-600 dark:bg-blue-500/[0.14] dark:text-blue-400"
                  : "text-slate-600 hover:bg-slate-900/[0.045] hover:text-slate-900 dark:text-slate-400 dark:hover:bg-white/[0.05] dark:hover:text-slate-100"
              }`}
            >
              <span className="flex items-center gap-2.5">
                <Icon
                  className={`h-4 w-4 transition-colors ${
                    active
                      ? "text-blue-600 dark:text-blue-400"
                      : "text-slate-400 group-hover:text-slate-600 dark:text-slate-500 dark:group-hover:text-slate-300"
                  }`}
                />
                <span>{item.label}</span>
              </span>
              {item.badge}
            </button>
          );
        })}
      </nav>

      {/* Sidebar Footer */}
      <div className="space-y-1.5 border-t border-slate-900/[0.07] p-2.5 dark:border-white/[0.06]">
        {/* Available Update Single-Line Compact Pill */}
        {availableUpdateVersion && (
          <button
            type="button"
            onClick={onOpenUpdate}
            className="flex w-full items-center gap-2 rounded-lg bg-blue-600/[0.08] px-2.5 py-1.5 text-left transition-colors hover:bg-blue-600/[0.13] dark:bg-blue-500/[0.14] dark:hover:bg-blue-500/[0.2]"
          >
            <ArrowUpCircle className="h-3.5 w-3.5 shrink-0 text-blue-600 dark:text-blue-400" />
            <span className="tabular-metric truncate text-[12px] font-medium text-blue-700 dark:text-blue-300">
              新版本 v{availableUpdateVersion}
            </span>
          </button>
        )}

        {/* Compact Account / Network Pathway Status Row */}
        {tsReady ? (
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            title="管理账号或切换组网方式"
            className="w-full rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-slate-900/[0.045] dark:hover:bg-white/[0.05]"
          >
            <div className="flex items-center gap-2">
              <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-emerald-500" />
              <span className="truncate text-[12px] font-medium text-slate-700 dark:text-slate-200">
                {providerTitle}
              </span>
            </div>
            {(tailscaleStatus?.account_email || selfIp) && (
              <div className="tabular-metric mt-0.5 truncate pl-3.5 font-mono text-[11px] text-slate-400 dark:text-slate-500">
                {tailscaleStatus?.account_email ?? selfIp}
              </div>
            )}
          </button>
        ) : tsReconnecting ? (
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            title="管理账号或切换组网方式"
            className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-slate-900/[0.045] dark:hover:bg-white/[0.05]"
          >
            <RefreshCw className="h-3 w-3 shrink-0 animate-spin text-blue-500 dark:text-blue-400" />
            <span className="truncate text-[12px] font-medium text-slate-700 dark:text-slate-200">
              正在恢复连接…
            </span>
          </button>
        ) : (
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            className="flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-slate-900/[0.045] dark:hover:bg-white/[0.05]"
          >
            <div className="flex min-w-0 items-center gap-2">
              <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-amber-500" />
              <span className="truncate text-[12px] font-medium text-amber-700 dark:text-amber-300">
                登录 / 组网
              </span>
            </div>
            <LogIn className="h-3.5 w-3.5 shrink-0 text-slate-400 dark:text-slate-500" />
          </button>
        )}

        {/* Bottom Action Row: Borderless Theme Toggle + Refresh */}
        <div className="flex items-center justify-between gap-1 pt-0.5">
          <button
            type="button"
            onClick={onToggleTheme}
            className="flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 text-[12px] font-medium text-slate-500 transition-colors hover:bg-slate-900/[0.045] hover:text-slate-900 dark:text-slate-400 dark:hover:bg-white/[0.05] dark:hover:text-slate-100"
            title={theme === "light" ? "切换到深色模式" : "切换到浅色模式"}
          >
            {theme === "light" ? (
              <>
                <Sun className="h-3.5 w-3.5 text-slate-500 dark:text-slate-400" />
                <span>浅色</span>
              </>
            ) : (
              <>
                <Moon className="h-3.5 w-3.5 text-slate-400" />
                <span>深色</span>
              </>
            )}
          </button>

          <button
            type="button"
            onClick={onRefresh}
            disabled={isRefreshing}
            aria-label="刷新状态"
            title="刷新设备与网络状态"
            className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-slate-500 transition-colors hover:bg-slate-900/[0.045] hover:text-slate-900 disabled:opacity-50 dark:text-slate-400 dark:hover:bg-white/[0.05] dark:hover:text-slate-100"
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${isRefreshing ? "animate-spin text-blue-600 dark:text-blue-400" : ""}`}
            />
          </button>
        </div>
      </div>
    </aside>
  );
};
