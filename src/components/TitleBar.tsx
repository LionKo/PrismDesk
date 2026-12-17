import React, { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Copy, Minus, Square, X } from "lucide-react";
import { isTauriRuntime } from "../lib/tauri";
import type {
  ActiveSession,
  StreamTelemetrySnapshot,
} from "../types/prismdesk";
import type { NavTab } from "./Sidebar";

interface TitleBarProps {
  activeTab: NavTab;
  activeSessions: ActiveSession[];
  sessionTelemetry: StreamTelemetrySnapshot | null;
  hostRunning: boolean;
  allowRemote: boolean;
  togglingAllowRemote: boolean;
  onToggleAllowRemote: (enabled: boolean) => void;
  onFocusSession: (hostIp: string) => void;
}

export const TitleBar: React.FC<TitleBarProps> = ({
  activeTab,
  activeSessions,
  sessionTelemetry,
  hostRunning,
  allowRemote,
  togglingAllowRemote,
  onToggleAllowRemote,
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

  return (
    <header
      data-tauri-drag-region
      onDoubleClick={(e) => {
        if ((e.target as HTMLElement).closest("button, label")) return;
        handleToggleMaximize();
      }}
      className="flex h-12 shrink-0 select-none items-center justify-between pl-6"
    >
      {/* Left: Quiet This-PC Switch Pill + Live Stream Pill (when off devices tab) */}
      <div
        data-tauri-drag-region
        className="flex min-w-0 flex-1 items-center gap-2.5"
      >
        <div className="inline-flex items-center gap-2 rounded-full border border-slate-900/[0.07] bg-white px-2.5 py-1 text-[11.5px] font-semibold text-slate-600 shadow-[0_1px_2px_rgba(15,23,42,0.03)] dark:border-white/[0.075] dark:bg-[#171D2A] dark:text-slate-300 dark:shadow-none">
          <span
            className={`h-1.5 w-1.5 rounded-full ${
              hostRunning
                ? "bg-emerald-500"
                : "bg-slate-400/70 dark:bg-slate-600"
            }`}
          />
          <span>本机被控</span>
          <button
            type="button"
            role="switch"
            aria-checked={allowRemote}
            aria-label="允许远程控制本机"
            disabled={togglingAllowRemote}
            onClick={() => onToggleAllowRemote(!allowRemote)}
            className={`relative inline-flex h-[16px] w-[28px] shrink-0 items-center rounded-full transition-colors disabled:opacity-50 ${
              allowRemote
                ? "bg-blue-600 dark:bg-blue-500"
                : "bg-slate-300 dark:bg-slate-700"
            }`}
          >
            <span
              className={`inline-block h-3 w-3 transform rounded-full bg-white shadow-sm transition-transform ${
                allowRemote ? "translate-x-[14px]" : "translate-x-[2px]"
              }`}
            />
          </button>
        </div>

        {primarySession && activeTab !== "devices" && (
          <button
            type="button"
            onClick={() => onFocusSession(primarySession.host_ip)}
            className="inline-flex max-w-xs items-center gap-2 rounded-full border border-blue-500/20 bg-blue-500/[0.08] px-2.5 py-1 text-[11px] transition hover:bg-blue-500/[0.14] dark:border-blue-400/25 dark:bg-blue-500/[0.14] dark:hover:bg-blue-500/[0.2]"
          >
            <span className="h-1.5 w-1.5 shrink-0 animate-pulse rounded-full bg-blue-500" />
            <span className="truncate font-semibold text-blue-700 dark:text-blue-300">
              {primarySession.host_name}
            </span>
            <span className="tabular-metric shrink-0 font-mono text-[10.5px] text-blue-600/80 dark:text-blue-300/80">
              {primaryLive
                ? `${primaryLive.rtt_ms.toFixed(0)}ms · ${Math.round(primaryLive.live_fps)}fps`
                : `${primarySession.height}p · ${primarySession.fps}fps`}
            </span>
          </button>
        )}
      </div>

      {/* Right native-style Windows 11 window controls */}
      {inTauri ? (
        <div className="flex h-full shrink-0 items-center pr-1.5">
          <button
            type="button"
            onClick={handleMinimize}
            aria-label="最小化"
            title="最小化"
            className="inline-flex h-8 w-9 items-center justify-center rounded-lg text-slate-500 transition-colors hover:bg-slate-900/[0.06] hover:text-slate-900 dark:text-slate-400 dark:hover:bg-white/[0.07] dark:hover:text-slate-100"
          >
            <Minus className="h-3.5 w-3.5" strokeWidth={1.75} />
          </button>
          <button
            type="button"
            onClick={handleToggleMaximize}
            aria-label={maximized ? "向下还原" : "最大化"}
            title={maximized ? "向下还原" : "最大化"}
            className="inline-flex h-8 w-9 items-center justify-center rounded-lg text-slate-500 transition-colors hover:bg-slate-900/[0.06] hover:text-slate-900 dark:text-slate-400 dark:hover:bg-white/[0.07] dark:hover:text-slate-100"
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
            className="inline-flex h-8 w-9 items-center justify-center rounded-lg text-slate-500 transition-colors hover:bg-rose-600 hover:text-white dark:text-slate-400 dark:hover:bg-rose-600 dark:hover:text-white"
          >
            <X className="h-4 w-4" strokeWidth={1.75} />
          </button>
        </div>
      ) : null}
    </header>
  );
};
