import React, { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Copy, Minus, Square, X } from "lucide-react";
import { isTauriRuntime } from "../lib/tauri";
import type {
  ActiveSession,
  StreamTelemetrySnapshot,
} from "../types/prismdesk";

interface TitleBarProps {
  activeSessions: ActiveSession[];
  sessionTelemetry: StreamTelemetrySnapshot | null;
  onFocusDevices: () => void;
}

export const TitleBar: React.FC<TitleBarProps> = ({
  activeSessions,
  sessionTelemetry,
  onFocusDevices,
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
        if ((e.target as HTMLElement).closest("button")) return;
        handleToggleMaximize();
      }}
      className="flex h-10 shrink-0 select-none items-center justify-between border-b border-slate-900/[0.05] bg-[#F6F7F9]/85 pl-4 backdrop-blur-md dark:border-white/[0.05] dark:bg-[#0B0D12]/85"
    >
      {/* Left drag spacer / live stream pill */}
      <div
        data-tauri-drag-region
        className="flex min-w-0 flex-1 items-center gap-2.5"
      >
        {primarySession ? (
          <button
            type="button"
            onClick={onFocusDevices}
            title="查看当前串流会话"
            className="inline-flex max-w-md items-center gap-2 rounded-full border border-blue-500/20 bg-blue-500/[0.07] px-2.5 py-1 text-[11.5px] transition hover:bg-blue-500/[0.12] dark:border-blue-400/20 dark:bg-blue-500/[0.12] dark:hover:bg-blue-500/[0.18]"
          >
            <span className="relative flex h-2 w-2 shrink-0">
              <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-blue-400 opacity-60" />
              <span className="relative inline-flex h-2 w-2 rounded-full bg-blue-500" />
            </span>
            <span className="truncate font-medium text-blue-700 dark:text-blue-300">
              {primarySession.host_name}
            </span>
            <span className="tabular-metric shrink-0 font-mono text-[10.5px] text-blue-600/75 dark:text-blue-300/75">
              {primaryLive
                ? `${primaryLive.rtt_ms.toFixed(0)}ms · ${Math.round(primaryLive.live_fps)}fps`
                : `${primarySession.height}p · ${primarySession.fps}fps`}
            </span>
            {activeSessions.length > 1 && (
              <span className="tabular-metric rounded-full bg-blue-600/15 px-1.5 text-[10px] font-semibold text-blue-700 dark:bg-blue-400/20 dark:text-blue-200">
                +{activeSessions.length - 1}
              </span>
            )}
          </button>
        ) : null}
      </div>

      {/* Right native-style Windows 11 window controls */}
      {inTauri ? (
        <div className="flex h-full shrink-0 items-stretch">
          <button
            type="button"
            onClick={handleMinimize}
            aria-label="最小化"
            title="最小化"
            className="inline-flex w-11 items-center justify-center text-slate-500 transition-colors hover:bg-slate-900/[0.06] hover:text-slate-900 dark:text-slate-400 dark:hover:bg-white/[0.07] dark:hover:text-slate-100"
          >
            <Minus className="h-3.5 w-3.5" strokeWidth={1.75} />
          </button>
          <button
            type="button"
            onClick={handleToggleMaximize}
            aria-label={maximized ? "向下还原" : "最大化"}
            title={maximized ? "向下还原" : "最大化"}
            className="inline-flex w-11 items-center justify-center text-slate-500 transition-colors hover:bg-slate-900/[0.06] hover:text-slate-900 dark:text-slate-400 dark:hover:bg-white/[0.07] dark:hover:text-slate-100"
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
            className="inline-flex w-11 items-center justify-center text-slate-500 transition-colors hover:bg-rose-600 hover:text-white dark:text-slate-400 dark:hover:bg-rose-600 dark:hover:text-white"
          >
            <X className="h-4 w-4" strokeWidth={1.75} />
          </button>
        </div>
      ) : (
        <div className="pr-4 text-[11px] font-medium text-slate-400 dark:text-slate-500">
          Preview Mode
        </div>
      )}
    </header>
  );
};
