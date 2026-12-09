import React from "react";
import {
  Activity,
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

const prismDeskIcon = new URL("../../src-tauri/icons/icon.svg", import.meta.url).href;

export type NavTab = "devices" | "host" | "diagnostics" | "settings";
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
            className={`tabular-metric rounded-full px-2 py-0.5 text-[11px] font-medium ${
              activeTab === "devices"
                ? "bg-blue-600/15 text-blue-700 dark:bg-blue-400/20 dark:text-blue-300"
                : "bg-slate-100 text-slate-500 dark:bg-white/[0.06] dark:text-slate-400"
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
          <span className="tabular-metric flex h-5 min-w-[20px] items-center justify-center rounded-full bg-amber-500 px-1.5 text-[10px] font-semibold text-white">
            {pendingPairCount}
          </span>
        ) : hostRunning ? (
          <span
            className="h-2 w-2 rounded-full bg-emerald-500"
            title="本机可被控"
          />
        ) : undefined,
    },
    {
      id: "diagnostics",
      label: "网络体检",
      icon: Activity,
      badge:
        diagOverall === "error" ? (
          <span className="h-2 w-2 rounded-full bg-rose-500" title="存在异常项" />
        ) : diagOverall === "warn" ? (
          <span className="h-2 w-2 rounded-full bg-amber-500" title="存在提醒项" />
        ) : undefined,
    },
    {
      id: "settings",
      label: "系统设置",
      icon: Settings,
      badge: availableUpdateVersion ? (
        <span
          className="rounded-full bg-blue-600 px-1.5 py-0.5 text-[10px] font-semibold text-white dark:bg-blue-500"
          title={`发现新版本 v${availableUpdateVersion}`}
        >
          新
        </span>
      ) : undefined,
    },
  ];

  return (
    <aside className="flex h-full w-[216px] shrink-0 flex-col border-r border-[#E5E9F0] bg-white select-none dark:border-white/[0.07] dark:bg-[#141720]">
      {/* Brand Header */}
      <div className="flex items-center gap-2.5 px-4 pt-5 pb-5">
        <img
          src={prismDeskIcon}
          alt=""
          width={36}
          height={36}
          className="h-9 w-9 shrink-0"
        />
        <div className="min-w-0">
          <div className="flex items-center gap-1.5">
            <span className="text-[15px] font-bold tracking-tight text-slate-900 dark:text-slate-100">
              PrismDesk
            </span>
            {appVersion && (
              <button
                type="button"
                onClick={onOpenUpdate}
                title={
                  availableUpdateVersion
                    ? `当前 v${appVersion} · 发现新版本 v${availableUpdateVersion}`
                    : `当前版本 v${appVersion} · 点击检查更新`
                }
                className={`tabular-metric rounded-md px-1.5 py-0.5 font-mono text-[10px] font-semibold transition ${
                  availableUpdateVersion
                    ? "bg-blue-600 text-white hover:bg-blue-700 dark:bg-blue-500 dark:hover:bg-blue-400"
                    : "bg-slate-100 text-slate-500 hover:bg-slate-200/80 hover:text-slate-700 dark:bg-white/[0.07] dark:text-slate-400 dark:hover:bg-white/[0.12] dark:hover:text-slate-200"
                }`}
              >
                v{appVersion}
              </button>
            )}
          </div>
          <div className="flex items-center gap-1.5">
            <span className="truncate text-[11px] text-slate-400 dark:text-slate-500">
              极速远程控制
            </span>
            {isDemoMode && (
              <span className="rounded bg-blue-50 px-1 py-0.5 text-[9px] font-semibold uppercase tracking-wide text-blue-600 dark:bg-blue-500/15 dark:text-blue-300">
                Demo
              </span>
            )}
          </div>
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
              className={`group flex w-full items-center justify-between rounded-xl px-3 py-2.5 text-[13px] font-medium transition-all duration-150 ${
                active
                  ? "bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400"
                  : "text-slate-600 hover:bg-slate-100/80 hover:text-slate-900 dark:text-slate-400 dark:hover:bg-white/[0.05] dark:hover:text-slate-100"
              }`}
            >
              <span className="flex items-center gap-2.5">
                <Icon
                  className={`h-[17px] w-[17px] transition-colors ${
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
      <div className="space-y-2.5 border-t border-[#E5E9F0] p-3 dark:border-white/[0.07]">
        {/* Available Update Compact Pill */}
        {availableUpdateVersion && (
          <button
            type="button"
            onClick={onOpenUpdate}
            className="flex w-full items-center justify-between gap-2 rounded-xl border border-blue-200 bg-blue-50/90 px-3 py-2 text-left transition hover:bg-blue-100/80 dark:border-blue-500/30 dark:bg-blue-500/15 dark:hover:bg-blue-500/20"
          >
            <div className="flex min-w-0 items-center gap-2">
              <ArrowUpCircle className="h-4 w-4 shrink-0 text-blue-600 dark:text-blue-400" />
              <div className="min-w-0">
                <div className="truncate text-[11px] font-semibold text-blue-800 dark:text-blue-200">
                  发现新版本 v{availableUpdateVersion}
                </div>
                <div className="truncate text-[10px] text-blue-600/85 dark:text-blue-300/80">
                  点击查看并一键更新
                </div>
              </div>
            </div>
          </button>
        )}

        {/* Compact Account / Network Pathway Status Card (always clickable to switch pathway or sign out) */}
        {tsReady ? (
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            title="点击管理账号或切换组网登录途径"
            className="w-full rounded-xl border border-slate-200/80 bg-slate-50/90 px-3 py-2.5 text-left transition hover:border-blue-300 hover:bg-blue-50/40 dark:border-white/[0.06] dark:bg-[#1B1F2A] dark:hover:border-blue-500/35"
          >
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-1.5">
                <span className="relative flex h-2 w-2">
                  <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-emerald-400 opacity-50" />
                  <span className="relative inline-flex h-2 w-2 rounded-full bg-emerald-500" />
                </span>
                <span className="text-[11px] font-semibold text-slate-700 dark:text-slate-200">
                  {providerTitle}
                </span>
              </div>
              <span className="tabular-metric text-[10px] font-medium text-emerald-600 dark:text-emerald-400">
                {onlinePeerCount} 台在线
              </span>
            </div>
            {(tailscaleStatus?.account_email || selfIp) && (
              <div className="tabular-metric mt-1 truncate font-mono text-[11px] text-slate-500 dark:text-slate-400">
                {tailscaleStatus?.account_email ?? selfIp}
              </div>
            )}
          </button>
        ) : tsReconnecting ? (
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            className="flex w-full items-center justify-between rounded-xl border border-blue-200/80 bg-blue-50/70 px-3 py-2.5 text-left transition hover:bg-blue-100/70 dark:border-blue-500/25 dark:bg-blue-500/10 dark:hover:bg-blue-500/15"
          >
            <div className="min-w-0">
              <div className="flex items-center gap-1.5">
                <RefreshCw className="h-3 w-3 animate-spin text-blue-600 dark:text-blue-400" />
                <span className="text-[11px] font-semibold text-blue-800 dark:text-blue-300">
                  正在恢复连接…
                </span>
              </div>
              <p className="mt-0.5 truncate text-[10px] text-blue-700/80 dark:text-blue-400/80">
                点击打开登录 / 网络设置
              </p>
            </div>
          </button>
        ) : (
          <button
            type="button"
            onClick={onOpenTailscaleLogin}
            className="flex w-full items-center justify-between rounded-xl border border-amber-200 bg-amber-50/80 px-3 py-2.5 text-left transition hover:bg-amber-100/70 dark:border-amber-500/25 dark:bg-amber-500/10 dark:hover:bg-amber-500/15"
          >
            <div className="min-w-0">
              <div className="flex items-center gap-1.5">
                <span className="h-2 w-2 rounded-full bg-amber-500" />
                <span className="text-[11px] font-semibold text-amber-800 dark:text-amber-300">
                  登录 / 组网方式
                </span>
              </div>
              <p className="mt-0.5 truncate text-[10px] text-amber-700/80 dark:text-amber-400/80">
                内置 Tailscale 免装直连
              </p>
            </div>
            <LogIn className="h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
          </button>
        )}

        {/* Bottom Action Row: Theme Toggle + Refresh */}
        <div className="flex items-center gap-1.5">
          <button
            type="button"
            onClick={onToggleTheme}
            className="flex flex-1 items-center justify-center gap-1.5 rounded-xl border border-[#E5E9F0] bg-white px-2.5 py-2 text-xs font-medium text-slate-600 transition hover:border-slate-300 hover:bg-slate-50 hover:text-slate-900 dark:border-white/[0.08] dark:bg-[#1B1F2A] dark:text-slate-300 dark:hover:border-white/[0.15] dark:hover:text-white"
            title={theme === "light" ? "切换到深色模式" : "切换到浅色模式"}
          >
            {theme === "light" ? (
              <>
                <Sun className="h-3.5 w-3.5 text-amber-500" />
                <span>浅色</span>
              </>
            ) : (
              <>
                <Moon className="h-3.5 w-3.5 text-blue-400" />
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
            className="flex h-[34px] w-[36px] shrink-0 items-center justify-center rounded-xl border border-[#E5E9F0] bg-white text-slate-500 transition hover:border-slate-300 hover:bg-slate-50 hover:text-slate-900 disabled:opacity-50 dark:border-white/[0.08] dark:bg-[#1B1F2A] dark:text-slate-400 dark:hover:border-white/[0.15] dark:hover:text-white"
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
