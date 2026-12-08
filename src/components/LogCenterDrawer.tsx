import React, { useCallback, useEffect, useMemo, useState } from "react";
import {
  Check,
  Copy,
  Download,
  FileText,
  Loader2,
  RefreshCw,
  Search,
  X,
} from "lucide-react";
import type {
  LogComponent,
  LogLevel,
  UnifiedLogEntry,
  UnifiedLogExport,
} from "../types/prismdesk";
import { exportUnifiedLogs, getUnifiedLogs } from "../lib/tauri";

interface LogCenterDrawerProps {
  open: boolean;
  onClose: () => void;
  onNotify: (msg: string) => void;
}

const FILTER_TABS: { value: LogComponent | "all"; label: string }[] = [
  { value: "all", label: "全部" },
  { value: "client", label: "控制端" },
  { value: "host", label: "宿主服务" },
  { value: "vda", label: "虚拟屏" },
  { value: "network", label: "网络" },
  { value: "app", label: "主程序" },
];

const COMPONENT_LABELS: Record<LogComponent, string> = {
  app: "主程序",
  client: "控制端",
  host: "宿主服务",
  vda: "虚拟屏",
  network: "网络",
};

function levelBadgeClass(level: LogLevel): string {
  switch (level) {
    case "error":
      return "border-rose-500/35 bg-rose-500/15 text-rose-300";
    case "warn":
      return "border-amber-500/35 bg-amber-500/15 text-amber-300";
    case "info":
      return "border-cyan-400/30 bg-cyan-400/10 text-cyan-300";
    default:
      return "border-white/[0.1] bg-white/[0.04] text-slate-400";
  }
}

function formatLogTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleTimeString("zh-CN", { hour12: false });
}

export const LogCenterDrawer: React.FC<LogCenterDrawerProps> = ({
  open,
  onClose,
  onNotify,
}) => {
  const [activeComponent, setActiveComponent] = useState<LogComponent | "all">(
    "all"
  );
  const [query, setQuery] = useState("");
  const [entries, setEntries] = useState<UnifiedLogEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [exportInfo, setExportInfo] = useState<UnifiedLogExport | null>(null);
  const [copied, setCopied] = useState(false);

  const loadLogs = useCallback(
    async (comp: LogComponent | "all") => {
      setLoading(true);
      try {
        const res = await getUnifiedLogs(comp === "all" ? null : comp, 250);
        setEntries(res);
      } catch (err) {
        onNotify(
          `加载日志失败：${err instanceof Error ? err.message : String(err)}`
        );
      } finally {
        setLoading(false);
      }
    },
    [onNotify]
  );

  useEffect(() => {
    if (!open) return;
    loadLogs(activeComponent);
  }, [open, activeComponent, loadLogs]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  const visibleEntries = useMemo(() => {
    const trimmed = query.trim().toLowerCase();
    if (!trimmed) return entries;
    return entries.filter(
      (e) =>
        e.message.toLowerCase().includes(trimmed) ||
        e.source.toLowerCase().includes(trimmed) ||
        e.level.toLowerCase().includes(trimmed)
    );
  }, [entries, query]);

  if (!open) return null;

  const handleCopyVisible = async () => {
    const text = visibleEntries
      .map(
        (e) =>
          `[${e.timestamp}] [${e.level.toUpperCase()}] [${e.component}] (${e.source}) ${e.message}`
      )
      .join("\n");
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      onNotify(`已复制 ${visibleEntries.length} 条统一日志到剪贴板`);
      setTimeout(() => setCopied(false), 2000);
    } catch {
      onNotify("剪贴板不可用，请使用导出功能查看完整日志");
    }
  };

  const handleExport = async () => {
    setExporting(true);
    try {
      const res = await exportUnifiedLogs();
      setExportInfo(res);
      try {
        await navigator.clipboard.writeText(res.content);
        onNotify(
          `已导出 ${res.entry_count} 条统一日志并复制（自动脱敏 ${res.redacted_count} 处）`
        );
      } catch {
        onNotify(
          `已导出 ${res.entry_count} 条统一日志（自动脱敏 ${res.redacted_count} 处）`
        );
      }
    } catch (err) {
      onNotify(
        `导出日志失败：${err instanceof Error ? err.message : String(err)}`
      );
    } finally {
      setExporting(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex justify-end bg-black/65 backdrop-blur-sm"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-labelledby="log-center-title"
    >
      <aside
        className="flex h-full w-full max-w-3xl flex-col border-l border-white/[0.09] bg-[#0E131D] shadow-[-24px_0_64px_-12px_rgba(0,0,0,0.85)]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-white/[0.08] px-6 py-4">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl border border-cyan-400/25 bg-cyan-400/10 text-cyan-300">
              <FileText className="h-4 w-4" />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h2
                  id="log-center-title"
                  className="text-sm font-semibold text-slate-100"
                >
                  统一日志中心
                </h2>
                <span className="tabular-metric rounded-md border border-white/[0.09] bg-white/[0.04] px-1.5 py-0.5 text-[10px] text-slate-400">
                  prismdesk.log
                </span>
              </div>
              <p className="text-[11px] text-slate-400">
                出问题只查这一个地方 · 实时汇总控制端、宿主服务、虚拟屏与网络诊断日志
              </p>
            </div>
          </div>

          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={handleCopyVisible}
              disabled={visibleEntries.length === 0}
              className="inline-flex items-center gap-1.5 rounded-lg border border-white/[0.09] bg-[#161C2B] px-2.5 py-1.5 text-xs text-slate-200 transition hover:border-cyan-400/35 hover:text-cyan-200 disabled:opacity-45"
            >
              {copied ? (
                <>
                  <Check className="h-3.5 w-3.5 text-emerald-400" />
                  <span>已复制</span>
                </>
              ) : (
                <>
                  <Copy className="h-3.5 w-3.5" />
                  <span>复制</span>
                </>
              )}
            </button>

            <button
              type="button"
              onClick={handleExport}
              disabled={exporting}
              className="inline-flex items-center gap-1.5 rounded-lg border border-cyan-400/30 bg-cyan-400/12 px-2.5 py-1.5 text-xs font-medium text-cyan-200 transition hover:bg-cyan-400/20 disabled:opacity-50"
            >
              {exporting ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <Download className="h-3.5 w-3.5" />
              )}
              <span>导出脱敏日志</span>
            </button>

            <button
              type="button"
              onClick={() => loadLogs(activeComponent)}
              disabled={loading}
              aria-label="刷新日志"
              className="inline-flex h-8 w-8 items-center justify-center rounded-lg border border-white/[0.09] bg-[#161C2B] text-slate-300 transition hover:border-cyan-400/35 hover:text-cyan-200 disabled:opacity-50"
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${loading ? "animate-spin text-cyan-400" : ""}`}
              />
            </button>

            <button
              type="button"
              onClick={onClose}
              aria-label="关闭统一日志中心"
              className="rounded-lg p-1.5 text-slate-400 transition hover:bg-white/[0.06] hover:text-slate-100"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>

        {/* Filter & Search Toolbar */}
        <div className="flex flex-wrap items-center justify-between gap-2.5 border-b border-white/[0.07] bg-[#0B0E14]/70 px-6 py-3">
          <div className="flex flex-wrap items-center gap-1">
            {FILTER_TABS.map((tab) => {
              const active = activeComponent === tab.value;
              return (
                <button
                  key={tab.value}
                  type="button"
                  onClick={() => setActiveComponent(tab.value)}
                  className={`rounded-lg px-2.5 py-1 text-xs font-medium transition ${
                    active
                      ? "bg-cyan-400/15 text-cyan-200 shadow-[inset_0_0_0_1px_rgba(34,211,238,0.3)]"
                      : "text-slate-400 hover:bg-white/[0.04] hover:text-slate-200"
                  }`}
                >
                  {tab.label}
                </button>
              );
            })}
          </div>

          <div className="relative w-full sm:w-56">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-slate-500" />
            <input
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="过滤关键词或模块..."
              className="w-full rounded-lg border border-white/[0.09] bg-[#111622] py-1.5 pl-8 pr-3 text-xs text-slate-200 placeholder-slate-500 outline-none transition focus:border-cyan-400/45"
            />
          </div>
        </div>

        {/* Export Banner */}
        {exportInfo && (
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-emerald-500/20 bg-emerald-500/[0.06] px-6 py-2 text-[11px] text-emerald-200">
            <span className="tabular-metric">
              日志文件：{exportInfo.log_path} · 共 {exportInfo.entry_count}{" "}
              条（已自动脱敏 {exportInfo.redacted_count} 处敏感字段）
            </span>
            <button
              type="button"
              onClick={() => setExportInfo(null)}
              className="text-emerald-300/80 hover:text-emerald-200"
            >
              收起
            </button>
          </div>
        )}

        {/* Log Stream */}
        <div className="flex-1 overflow-y-auto px-6 py-4">
          {loading && entries.length === 0 ? (
            <div className="flex items-center justify-center gap-2 py-16 text-xs text-slate-400">
              <Loader2 className="h-4 w-4 animate-spin text-cyan-400" />
              <span>正在读取统一日志...</span>
            </div>
          ) : visibleEntries.length === 0 ? (
            <div className="rounded-xl border border-white/[0.07] bg-[#111622]/60 p-10 text-center text-xs text-slate-400">
              当前筛选条件下暂无日志记录。
            </div>
          ) : (
            <div className="space-y-1.5">
              {visibleEntries.map((entry) => (
                <div
                  key={`${entry.id}-${entry.timestamp}`}
                  className="rounded-xl border border-white/[0.06] bg-[#111622]/75 px-3.5 py-2.5 text-xs transition hover:border-white/[0.12]"
                >
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="tabular-metric text-[11px] text-slate-500">
                      {formatLogTime(entry.timestamp)}
                    </span>
                    <span
                      className={`tabular-metric rounded border px-1.5 py-0.2 text-[10px] font-semibold uppercase ${levelBadgeClass(
                        entry.level
                      )}`}
                    >
                      {entry.level}
                    </span>
                    <span className="rounded bg-white/[0.05] px-1.5 py-0.5 text-[10px] font-medium text-slate-300">
                      {COMPONENT_LABELS[entry.component] ?? entry.component}
                    </span>
                    <span className="tabular-metric text-[11px] text-slate-500">
                      {entry.source}
                    </span>
                  </div>
                  <p className="mt-1.5 break-words font-mono text-[11px] leading-relaxed text-slate-200">
                    {entry.message}
                  </p>
                </div>
              ))}
            </div>
          )}
        </div>

        {/* Footer */}
        <div className="flex items-center justify-between border-t border-white/[0.08] bg-[#0B0E14]/90 px-6 py-3 text-[11px] text-slate-500">
          <span className="tabular-metric">
            当前显示 {visibleEntries.length} 条记录
          </span>
          <span className="tabular-metric">
            %LOCALAPPDATA%\PrismDesk\logs\prismdesk.log
          </span>
        </div>
      </aside>
    </div>
  );
};
