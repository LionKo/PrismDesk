import React from "react";
import {
  ArrowUpCircle,
  ChevronRight,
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
            className={`tabular-metric rounded-md px-1.5 py-0.5 text-[10.5px] font-medium ${
              activeTab === "devices"
                ? "bg-blue-600/10 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400"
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
          <span className="tabular-metric flex h-[18px] min-w-[18px] items-center justify-center rounded-full bg-amber-500 px-1 text-[10px] font-semibold text-white shadow-sm">
            {pendingPairCount}
          </span>
        ) : undefined,
    },
    {
      id: "settings",
      label: "设置",
      icon: Settings,
      badge:
        diagOverall === "error" ? (
          <span
            className="h-1.5 w-1.5 rounded-full bg-rose-500 ring-2 ring-rose-500/20"
            title="存在异常项"
          />
        ) : availableUpdateVersion ? (
          <span
            className="h-1.5 w-1.5 rounded-full bg-blue-500 ring-2 ring-blue-500/20"
            title={`发现新版本 v${availableUpdateVersion}`}
          />
        ) : undefined,
    },
  ];

  return (
    <aside className="flex h-full w-[216px] shrink-0 flex-col border-r border-slate-900/[0.065] bg-[#EFF1F5] select-none dark:border-white/[0.06] dark:bg-[#0F1218]">
      {/* Brand Header — integrated draggable top region */}
      <div
        data-tauri-drag-region
        className="flex items-center gap-2.5 px-4 pt-3.5 pb-5"
      >
        <div
          data-tauri-drag-region
          className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-white shadow-[0_1px_3px_rgba(15,23,42,0.08)] ring-1 ring-slate-900/[0.06] dark:bg-[#171C27] dark:shadow-none dark:ring-white/[0.08]"
        >
          <img
            src={prismDeskIcon}
            alt=""
            width={22}
            height={22}
            className="pointer-events-none h-[22px] w-[22px]"
          />
        </div>
        <div data-tauri-drag-region className="min-w-0 flex-1">
          <div
            data-tauri-drag-region
            className="truncate text-[13.5px] leading-tight font-semibold tracking-[-0.02em] text-slate-900 dark:text-slate-100"
          >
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
                  className={`tabular-metric rounded font-mono text-[10px] leading-none font-medium transition-colors ${
                    availableUpdateVersion
                      ? "bg-blue-500/12 px-1 py-0.5 text-blue-600 hover:bg-blue-500/20 dark:bg-blue-500/20 dark:text-blue-300"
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
      <nav className="flex-1 space-y-1 px-3" aria-label="主导航">
        {navItems.map((item) => {
          const Icon = item.icon;
          const active = activeTab === item.id;
          return (
            <button
              key={item.id}
              type="button"
              onClick={() => onSelectTab(item.id)}
              className={`group relative flex w-full items-center justify-between rounded-xl px-3 py-2 text-[13px] font-medium transition-all duration-150 ${
                active
                  ? "bg-white text-slate-950 shadow-[0_1px_2px_rgba(15,23,42,0.06),0_0_0_1px_rgba(15,23,42,0.04)] dark:bg-[#191E2A] dark:text-white dark:shadow-[inset_0_1px_0_rgba(255,255,255,0.06),0_1px_2px_rgba(0,0,0,0.3)]"
                  : "text-slate-600 hover:bg-slate-900/[0.04] hover:text-slate-900 dark:text-slate-400 dark:hover:bg-white/[0.045] dark:hover:text-slate-100"
              }`}
            >
              {active && (
                <span className="absolute top-1/2 left-1 h-4 w-[3px] -translate-y-1/2 rounded-full bg-blue-600 dark:bg-blue-400" />
              )}
              <span className="flex items-center gap-2.5 pl-0.5">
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
      <div className="space-y-2 p-3">
        {/* Available Update Compact Pill */}
        {availableUpdateVersion && (
          <button
            type="button"
            onClick={onOpenUpdate}
            className="flex w-full items-center justify-between gap-2 rounded-xl border border-blue-500/20 bg-blue-600/[0.07] px-3 py-2 text-left transition-colors hover:bg-blue-600/[0.12] dark:border-blue-400/20 dark:bg-blue-500/[0.12] dark:hover:bg-blue-500/[0.18]"
          >
            <div className="flex min-w-0 items-center gap-2">
              <ArrowUpCircle className="h-3.5 w-3.5 shrink-0 text-blue-600 dark:text-blue-400" />
              <span className="tabular-metric truncate text-[12px] font-medium text-blue-700 dark:text-blue-300">
                新版本 v{availableUpdateVersion}
              </span>
            </div>
            <ChevronRight className="h-3.5 w-3.5 shrink-0 text-blue-500/70" />
          </button>
        )}

        {/* Network Pathway Card */}
        {tsReady ? (
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            title="管理账号或切换组网方式"
            className="group w-full rounded-xl border border-slate-900/[0.06] bg-white/80 px-3 py-2.5 text-left shadow-[0_1px_2px_rgba(15,23,42,0.03)] transition-all hover:border-slate-900/[0.12] hover:bg-white dark:border-white/[0.065] dark:bg-white/[0.03] dark:shadow-none dark:hover:border-white/[0.12] dark:hover:bg-white/[0.055]"
          >
            <div className="flex items-center justify-between gap-2">
              <div className="flex min-w-0 items-center gap-2">
                <span className="relative flex h-2 w-2 shrink-0">
                  <span className="absolute inline-flex h-full w-full rounded-full bg-emerald-400/40" />
                  <span className="relative inline-flex h-2 w-2 rounded-full bg-emerald-500" />
                </span>
                <span className="truncate text-[12px] font-medium text-slate-800 dark:text-slate-100">
                  {providerTitle}
                </span>
              </div>
              <ChevronRight className="h-3.5 w-3.5 shrink-0 text-slate-300 transition-transform group-hover:translate-x-0.5 group-hover:text-slate-500 dark:text-slate-600 dark:group-hover:text-slate-400" />
            </div>
            {(tailscaleStatus?.account_email || selfIp) && (
              <div className="tabular-metric mt-1 truncate pl-4 font-mono text-[10.5px] text-slate-400 dark:text-slate-500">
                {tailscaleStatus?.account_email ?? selfIp}
              </div>
            )}
          </button>
        ) : tsReconnecting ? (
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            title="管理账号或切换组网方式"
            className="flex w-full items-center gap-2 rounded-xl border border-blue-500/20 bg-blue-500/[0.06] px-3 py-2.5 text-left transition-colors hover:bg-blue-500/[0.1] dark:border-blue-400/20 dark:bg-blue-500/[0.1]"
          >
            <RefreshCw className="h-3.5 w-3.5 shrink-0 animate-spin text-blue-500 dark:text-blue-400" />
            <span className="truncate text-[12px] font-medium text-slate-700 dark:text-slate-200">
              正在恢复连接…
            </span>
          </button>
        ) : (
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            className="flex w-full items-center justify-between gap-2 rounded-xl border border-amber-500/25 bg-amber-500/[0.07] px-3 py-2.5 text-left transition-colors hover:bg-amber-500/[0.12] dark:border-amber-400/25 dark:bg-amber-500/[0.1]"
          >
            <div className="flex min-w-0 items-center gap-2">
              <span className="h-2 w-2 shrink-0 rounded-full bg-amber-500" />
              <span className="truncate text-[12px] font-medium text-amber-800 dark:text-amber-300">
                登录 / 组网
              </span>
            </div>
            <LogIn className="h-3.5 w-3.5 shrink-0 text-amber-600/80 dark:text-amber-400/80" />
          </button>
        )}

        {/* Bottom Utility Row: Segmented Theme Switch + Refresh */}
        <div className="flex items-center justify-between gap-2 pt-1">
          <button
            type="button"
            onClick={onToggleTheme}
            className="inline-flex h-8 items-center gap-1 rounded-xl bg-slate-900/[0.045] p-0.5 text-[11px] font-medium dark:bg-white/[0.05]"
            title={theme === "light" ? "切换到深色模式" : "切换到浅色模式"}
            aria-label={theme === "light" ? "切换到深色模式" : "切换到浅色模式"}
          >
            <span
              className={`inline-flex h-7 items-center gap-1 rounded-[10px] px-2 transition-all ${
                theme === "light"
                  ? "bg-white text-slate-900 shadow-sm dark:bg-transparent dark:text-slate-400"
                  : "text-slate-400 hover:text-slate-600 dark:text-slate-500"
              }`}
            >
              <Sun className="h-3.5 w-3.5" />
              <span>浅</span>
            </span>
            <span
              className={`inline-flex h-7 items-center gap-1 rounded-[10px] px-2 transition-all ${
                theme === "dark"
                  ? "bg-[#212736] text-slate-100 shadow-sm"
                  : "text-slate-400 hover:text-slate-600"
              }`}
            >
              <Moon className="h-3.5 w-3.5" />
              <span>深</span>
            </span>
          </button>

          <button
            type="button"
            onClick={onRefresh}
            disabled={isRefreshing}
            aria-label="刷新状态"
            title="刷新设备与网络状态"
            className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl text-slate-500 transition-colors hover:bg-slate-900/[0.055] hover:text-slate-900 disabled:opacity-50 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-100"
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
