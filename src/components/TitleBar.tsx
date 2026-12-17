import React, { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  Copy,
  Minus,
  Moon,
  RefreshCw,
  Square,
  Sun,
  User,
  X,
} from "lucide-react";
import { isTauriRuntime } from "../lib/tauri";
import type {
  ActiveSession,
  StreamTelemetrySnapshot,
  TailscaleStatus,
} from "../types/prismdesk";
import type { NavTab, ThemeMode } from "./Sidebar";

const prismDeskIcon = new URL("../../src-tauri/icons/icon.svg", import.meta.url)
  .href;

interface TitleBarProps {
  activeTab: NavTab;
  activeSessions: ActiveSession[];
  sessionTelemetry: StreamTelemetrySnapshot | null;
  tailscaleStatus: TailscaleStatus | null;
  theme: ThemeMode;
  isRefreshing: boolean;
  appVersion: string | null;
  isDemoMode: boolean;
  onToggleTheme: () => void;
  onRefresh: () => void;
  onOpenTailscaleLogin: () => void;
  onFocusSession: (hostIp: string) => void;
}

export const TitleBar: React.FC<TitleBarProps> = ({
  activeTab,
  activeSessions,
  sessionTelemetry,
  tailscaleStatus,
  theme,
  isRefreshing,
  appVersion,
  isDemoMode,
  onToggleTheme,
  onRefresh,
  onOpenTailscaleLogin,
  onFocusSession,
}) => {
  const inTauri = isTauriRuntime();
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    if (!inTauri) return;
    let disposed = false;
    const win = getCurrentWindow();

    const syncMax = () => {
      win
        .isMaximized()
        .then((val) => {
          if (!disposed) setMaximized(val);
        })
        .catch(() => {});
    };

    syncMax();
    let unlisten: (() => void) | null = null;
    win
      .onResized(() => syncMax())
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {});

    return () => {
      disposed = true;
      if (unlisten) unlisten();
    };
  }, [inTauri]);

  const handleMinimize = () => {
    if (!inTauri) return;
    void getCurrentWindow().minimize();
  };

  const handleToggleMaximize = () => {
    if (!inTauri) return;
    void getCurrentWindow().toggleMaximize();
  };

  const handleClose = () => {
    if (!inTauri) return;
    void getCurrentWindow().close();
  };

  const primarySession = activeSessions[0] ?? null;
  const primaryLive =
    primarySession &&
    sessionTelemetry &&
    sessionTelemetry.host_ip === primarySession.host_ip
      ? sessionTelemetry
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
  const accountTitle = tsReady
    ? tailscaleStatus?.account_email?.trim() || "组网已连接"
    : tsReconnecting
      ? "正在重连"
      : "登录 / 组网";

  return (
    <header
      data-tauri-drag-region
      onDoubleClick={(e) => {
        if ((e.target as HTMLElement).closest("button")) return;
        handleToggleMaximize();
      }}
      className="flex h-11 shrink-0 select-none items-center justify-between pr-1.5 pl-4"
    >
      {/* Left: Brand Mark + Live Stream Jump Pill (when away from devices) */}
      <div
        data-tauri-drag-region
        className="flex min-w-0 flex-1 items-center gap-3"
      >
        <div
          data-tauri-drag-region
          className="flex items-center gap-2"
          title={
            appVersion
              ? `PrismDesk v${appVersion}${isDemoMode ? " (Demo)" : ""}`
              : "PrismDesk"
          }
        >
          <img
            src={prismDeskIcon}
            alt=""
            width={20}
            height={20}
            className="pointer-events-none h-5 w-5 rounded-[5px]"
          />
          <span
            data-tauri-drag-region
            className="text-[13px] font-semibold tracking-[-0.01em] text-slate-900 dark:text-slate-100"
          >
            PrismDesk
          </span>
        </div>

        {primarySession && activeTab !== "devices" && (
          <button
            type="button"
            onClick={() => onFocusSession(primarySession.host_ip)}
            className="inline-flex max-w-xs items-center gap-1.5 rounded-full bg-blue-600/10 px-2.5 py-0.5 text-[11px] font-medium text-blue-700 transition hover:bg-blue-600/15 dark:bg-blue-500/20 dark:text-blue-300"
          >
            <span className="h-1.5 w-1.5 shrink-0 animate-pulse rounded-full bg-blue-500" />
            <span className="truncate">{primarySession.host_name}</span>
            <span className="tabular-metric shrink-0 font-mono text-[10.5px] opacity-80">
              {primaryLive
                ? `${primaryLive.rtt_ms.toFixed(0)}ms`
                : `${primarySession.fps}fps`}
            </span>
          </button>
        )}
      </div>

      {/* Right: Quiet Monochrome Utility Icons + Native Window Controls */}
      <div className="flex shrink-0 items-center gap-0.5">
        <button
          type="button"
          onClick={onRefresh}
          disabled={isRefreshing}
          aria-label="刷新"
          title="刷新"
          className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-slate-600 transition-colors hover:bg-slate-900/[0.05] hover:text-slate-950 disabled:opacity-50 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-100"
        >
          <RefreshCw
            className={`h-[15px] w-[15px] ${isRefreshing ? "animate-spin text-blue-600 dark:text-blue-400" : ""}`}
            strokeWidth={1.75}
          />
        </button>

        <button
          type="button"
          onClick={onToggleTheme}
          aria-label={theme === "light" ? "深色模式" : "浅色模式"}
          title={theme === "light" ? "深色模式" : "浅色模式"}
          className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-slate-600 transition-colors hover:bg-slate-900/[0.05] hover:text-slate-950 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-100"
        >
          {theme === "light" ? (
            <Moon className="h-[15px] w-[15px]" strokeWidth={1.75} />
          ) : (
            <Sun className="h-[15px] w-[15px]" strokeWidth={1.75} />
          )}
        </button>

        <button
          type="button"
          onClick={onOpenTailscaleLogin}
          aria-label="账号与组网"
          title={accountTitle}
          className="relative inline-flex h-8 w-8 items-center justify-center rounded-lg text-slate-600 transition-colors hover:bg-slate-900/[0.05] hover:text-slate-950 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-100"
        >
          <User className="h-[15px] w-[15px]" strokeWidth={1.75} />
          <span
            className={`absolute top-1.5 right-1.5 h-1.5 w-1.5 rounded-full ring-[1.5px] ring-[#EEF1F6] dark:ring-[#10131A] ${
              tsReady
                ? "bg-emerald-500"
                : tsReconnecting
                  ? "bg-blue-500"
                  : "bg-amber-500"
            }`}
          />
        </button>

        {inTauri && (
          <>
            <span className="mx-1 h-3.5 w-px bg-slate-900/[0.09] dark:bg-white/[0.1]" />

            <button
              type="button"
              onClick={handleMinimize}
              aria-label="最小化"
              title="最小化"
              className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-slate-600 transition-colors hover:bg-slate-900/[0.05] hover:text-slate-950 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-100"
            >
              <Minus className="h-3.5 w-3.5" strokeWidth={1.75} />
            </button>

            <button
              type="button"
              onClick={handleToggleMaximize}
              aria-label={maximized ? "还原" : "最大化"}
              title={maximized ? "还原" : "最大化"}
              className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-slate-600 transition-colors hover:bg-slate-900/[0.05] hover:text-slate-950 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-100"
            >
              {maximized ? (
                <Copy className="h-3 w-3 rotate-90" strokeWidth={1.75} />
              ) : (
                <Square className="h-3 w-3" strokeWidth={1.75} />
              )}
            </button>

            <button
              type="button"
              onClick={handleClose}
              aria-label="关闭"
              title="关闭"
              className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-slate-600 transition-colors hover:bg-rose-600 hover:text-white dark:text-slate-400 dark:hover:bg-rose-600 dark:hover:text-white"
            >
              <X className="h-4 w-4" strokeWidth={1.75} />
            </button>
          </>
        )}
      </div>
    </header>
  );
};
