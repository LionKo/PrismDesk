import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  Copy,
  Download,
  FileText,
  Keyboard,
  Loader2,
  Minimize2,
  Moon,
  RefreshCw,
  Search,
  Sliders,
  Sparkles,
  Sun,
} from "lucide-react";
import type {
  AppConfig,
  LogComponent,
  LogLevel,
  QualityPreset,
  ShortcutItem,
  UnifiedLogEntry,
  UnifiedLogExport,
} from "../types/prismdesk";
import { exportUnifiedLogs, getUnifiedLogs } from "../lib/tauri";
import type { ThemeMode } from "./Sidebar";

export type SettingsSubTab = "general" | "shortcuts" | "logs";

interface SettingsViewProps {
  initialSubTab?: SettingsSubTab;
  appConfig: AppConfig | null;
  presets: QualityPreset[];
  shortcuts: ShortcutItem[];
  theme: ThemeMode;
  onSetTheme: (theme: ThemeMode) => void;
  onToggleAutostartMinimized: (enabled: boolean) => void;
  onToggleMinimizeToTrayOnClose: (enabled: boolean) => void;
  onHideToTray: () => void;
  onNotify: (msg: string) => void;
}

const LOG_FILTER_TABS: { value: LogComponent | "all"; label: string }[] = [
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

function logLevelClass(level: LogLevel): string {
  switch (level) {
    case "error":
      return "border-rose-200 bg-rose-50 text-rose-700 dark:border-rose-500/30 dark:bg-rose-500/15 dark:text-rose-300";
    case "warn":
      return "border-amber-200 bg-amber-50 text-amber-700 dark:border-amber-500/30 dark:bg-amber-500/15 dark:text-amber-300";
    case "info":
      return "border-blue-200 bg-blue-50 text-blue-700 dark:border-blue-500/30 dark:bg-blue-500/15 dark:text-blue-300";
    default:
      return "border-slate-200 bg-slate-100 text-slate-500 dark:border-white/[0.1] dark:bg-white/[0.05] dark:text-slate-400";
  }
}

function formatLogTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleTimeString("zh-CN", { hour12: false });
}

export const SettingsView: React.FC<SettingsViewProps> = ({
  initialSubTab = "general",
  appConfig,
  presets,
  shortcuts,
  theme,
  onSetTheme,
  onToggleAutostartMinimized,
  onToggleMinimizeToTrayOnClose,
  onHideToTray,
  onNotify,
}) => {
  const [subTab, setSubTab] = useState<SettingsSubTab>(initialSubTab);

  useEffect(() => {
    setSubTab(initialSubTab);
  }, [initialSubTab]);

  // Unified Log Center state
  const [activeLogComp, setActiveLogComp] = useState<LogComponent | "all">("all");
  const [logQuery, setLogQuery] = useState("");
  const [logs, setLogs] = useState<UnifiedLogEntry[]>([]);
  const [logsLoading, setLogsLoading] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [exportInfo, setExportInfo] = useState<UnifiedLogExport | null>(null);
  const [copiedLogs, setCopiedLogs] = useState(false);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const loadLogs = useCallback(
    async (comp: LogComponent | "all") => {
      setLogsLoading(true);
      try {
        const res = await getUnifiedLogs(comp === "all" ? null : comp, 250);
        setLogs(res);
      } catch (err) {
        onNotify(
          `加载日志失败：${err instanceof Error ? err.message : String(err)}`
        );
      } finally {
        setLogsLoading(false);
      }
    },
    [onNotify]
  );

  useEffect(() => {
    if (subTab === "logs") {
      loadLogs(activeLogComp);
    }
  }, [subTab, activeLogComp, loadLogs]);

  const visibleLogs = useMemo(() => {
    const q = logQuery.trim().toLowerCase();
    if (!q) return logs;
    return logs.filter(
      (e) =>
        e.message.toLowerCase().includes(q) ||
        e.source.toLowerCase().includes(q) ||
        e.level.toLowerCase().includes(q)
    );
  }, [logs, logQuery]);

  const handleCopyVisibleLogs = async () => {
    const text = visibleLogs
      .map(
        (e) =>
          `[${e.timestamp}] [${e.level.toUpperCase()}] [${e.component}] (${e.source}) ${e.message}`
      )
      .join("\n");
    try {
      await navigator.clipboard.writeText(text);
      setCopiedLogs(true);
      onNotify(`已复制 ${visibleLogs.length} 条日志到剪贴板`);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedLogs(false);
        copyTimerRef.current = null;
      }, 1800);
    } catch {
      onNotify("剪贴板不可用，请使用导出功能");
    }
  };

  const handleExportLogs = async () => {
    setExporting(true);
    try {
      const res = await exportUnifiedLogs();
      setExportInfo(res);
      try {
        await navigator.clipboard.writeText(res.content);
        onNotify(
          `已导出 ${res.entry_count} 条脱敏日志并复制（脱敏 ${res.redacted_count} 处）`
        );
      } catch {
        onNotify(
          `已导出 ${res.entry_count} 条脱敏日志（脱敏 ${res.redacted_count} 处）`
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

  const autostartMinimized = Boolean(appConfig?.autostart_minimized);
  const minimizeToTrayOnClose = appConfig?.minimize_to_tray_on_close ?? true;

  return (
    <div className="space-y-5">
      {/* Page Header + Segmented Sub-tabs */}
      <div className="flex flex-wrap items-end justify-between gap-4">
        <div>
          <h1 className="text-[22px] font-bold tracking-tight text-slate-900 dark:text-slate-100">
            系统设置
          </h1>
          <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
            自定义界面主题、默认画质策略、托盘行为与运行日志
          </p>
        </div>

        <div className="inline-flex h-9 items-center rounded-xl border border-[#E5E9F0] bg-slate-100/80 p-0.5 dark:border-white/[0.08] dark:bg-[#141720]">
          {(
            [
              { id: "general", label: "常规与画质", icon: Sliders },
              { id: "shortcuts", label: "快捷键速查", icon: Keyboard },
              { id: "logs", label: "统一日志中心", icon: FileText },
            ] as {
              id: SettingsSubTab;
              label: string;
              icon: React.ComponentType<{ className?: string }>;
            }[]
          ).map((tab) => {
            const Icon = tab.icon;
            const active = subTab === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                onClick={() => setSubTab(tab.id)}
                className={`inline-flex h-full items-center gap-1.5 rounded-[9px] px-3 text-xs font-medium transition ${
                  active
                    ? "bg-white text-slate-900 shadow-sm dark:bg-[#232836] dark:text-slate-100"
                    : "text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
                }`}
              >
                <Icon className="h-3.5 w-3.5" />
                <span>{tab.label}</span>
              </button>
            );
          })}
        </div>
      </div>

      {/* Sub-tab 1: General, Appearance, Tray & Default Presets */}
      {subTab === "general" && (
        <div className="space-y-5">
          {/* Appearance & Window/Tray Preferences */}
          <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
            {/* Appearance Card */}
            <div className="pd-card p-5">
              <div className="flex items-center gap-2 text-sm font-semibold text-slate-900 dark:text-slate-100">
                <Sparkles className="h-4 w-4 text-blue-600 dark:text-blue-400" />
                <span>外观主题</span>
              </div>
              <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                默认提供清爽通透的浅色外观，也可随时切换静谧深色主题
              </p>

              <div className="mt-4 grid grid-cols-2 gap-3">
                <button
                  type="button"
                  onClick={() => onSetTheme("light")}
                  className={`flex items-center gap-3 rounded-xl border p-3.5 text-left transition ${
                    theme === "light"
                      ? "border-blue-600 bg-blue-50/70 ring-1 ring-blue-600/20 dark:border-blue-500 dark:bg-blue-500/15"
                      : "border-slate-200 bg-white hover:border-slate-300 dark:border-white/[0.08] dark:bg-[#1B1F2A]"
                  }`}
                >
                  <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-amber-50 text-amber-500 dark:bg-amber-500/15">
                    <Sun className="h-4 w-4" />
                  </div>
                  <div>
                    <div className="text-xs font-semibold text-slate-900 dark:text-slate-100">
                      浅色模式
                    </div>
                    <div className="text-[11px] text-slate-500 dark:text-slate-400">
                      清爽明亮 · 默认
                    </div>
                  </div>
                </button>

                <button
                  type="button"
                  onClick={() => onSetTheme("dark")}
                  className={`flex items-center gap-3 rounded-xl border p-3.5 text-left transition ${
                    theme === "dark"
                      ? "border-blue-500 bg-blue-50/70 ring-1 ring-blue-500/25 dark:bg-blue-500/15"
                      : "border-slate-200 bg-white hover:border-slate-300 dark:border-white/[0.08] dark:bg-[#1B1F2A]"
                  }`}
                >
                  <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-slate-900 text-blue-400 dark:bg-blue-500/20">
                    <Moon className="h-4 w-4" />
                  </div>
                  <div>
                    <div className="text-xs font-semibold text-slate-900 dark:text-slate-100">
                      深色模式
                    </div>
                    <div className="text-[11px] text-slate-500 dark:text-slate-400">
                      低眩光 · 夜间护眼
                    </div>
                  </div>
                </button>
              </div>
            </div>

            {/* Window & Tray Card */}
            <div className="pd-card overflow-hidden">
              <div className="flex items-center justify-between border-b border-slate-100 px-5 py-3.5 dark:border-white/[0.06]">
                <div className="flex items-center gap-2 text-sm font-semibold text-slate-900 dark:text-slate-100">
                  <Minimize2 className="h-4 w-4 text-blue-600 dark:text-blue-400" />
                  <span>窗口与托盘行为</span>
                </div>
                <button
                  type="button"
                  onClick={onHideToTray}
                  className="inline-flex items-center gap-1 rounded-lg border border-slate-200 bg-slate-50 px-2.5 py-1 text-[11px] font-medium text-slate-700 transition hover:bg-slate-100 dark:border-white/[0.1] dark:bg-[#202430] dark:text-slate-200 dark:hover:bg-white/[0.1]"
                >
                  <Minimize2 className="h-3 w-3" />
                  <span>最小化到托盘</span>
                </button>
              </div>

              <div className="divide-y divide-slate-100 dark:divide-white/[0.06]">
                <div className="flex items-center justify-between gap-4 px-5 py-3.5">
                  <div>
                    <div className="text-[13px] font-medium text-slate-900 dark:text-slate-100">
                      开机自启并隐藏到托盘
                    </div>
                    <div className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                      登录系统后静默驻留后台，随时响应远程连接
                    </div>
                  </div>
                  <SwitchButton
                    checked={autostartMinimized}
                    onChange={onToggleAutostartMinimized}
                  />
                </div>

                <div className="flex items-center justify-between gap-4 px-5 py-3.5">
                  <div>
                    <div className="text-[13px] font-medium text-slate-900 dark:text-slate-100">
                      关闭窗口时最小化到托盘
                    </div>
                    <div className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                      点击右上角关闭按钮时驻留托盘而不退出程序
                    </div>
                  </div>
                  <SwitchButton
                    checked={minimizeToTrayOnClose}
                    onChange={onToggleMinimizeToTrayOnClose}
                  />
                </div>
              </div>
            </div>
          </div>

          {/* Built-in Quality Presets Reference Cards */}
          <div className="space-y-3">
            <div className="flex items-center justify-between">
              <div>
                <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                  内置串流画质预设
                </h2>
                <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                  在「远程设备」卡片上可随时为每台设备独立切换预设或微调码率与编码器
                </p>
              </div>
            </div>

            <div className="grid grid-cols-1 gap-4 md:grid-cols-3">
              {presets.map((preset) => (
                <div
                  key={preset.id}
                  className={`pd-card flex flex-col justify-between p-5 ${
                    preset.is_default
                      ? "border-blue-300 ring-1 ring-blue-500/15 dark:border-blue-500/40"
                      : ""
                  }`}
                >
                  <div>
                    <div className="flex items-center justify-between gap-2">
                      <h3 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                        {preset.name}
                      </h3>
                      {preset.is_default && (
                        <span className="rounded-full bg-blue-50 px-2 py-0.5 text-[10px] font-semibold text-blue-600 dark:bg-blue-500/15 dark:text-blue-300">
                          默认推荐
                        </span>
                      )}
                    </div>

                    <div className="tabular-metric mt-2 flex items-baseline gap-2">
                      <span className="text-lg font-bold text-slate-900 dark:text-white">
                        {preset.width}×{preset.height}
                      </span>
                      <span className="text-xs font-semibold text-blue-600 dark:text-blue-400">
                        {preset.fps} FPS
                      </span>
                      <span className="text-xs text-slate-400">
                        · {(preset.bitrate_kbps / 1000).toFixed(0)} Mbps
                      </span>
                    </div>

                    <p className="mt-2.5 text-xs leading-relaxed text-slate-500 dark:text-slate-400">
                      {preset.tagline}
                    </p>
                  </div>

                  <div className="mt-4 flex flex-wrap gap-1.5 border-t border-slate-100 pt-3 dark:border-white/[0.06]">
                    {preset.badges.map((badge) => (
                      <span
                        key={badge}
                        className="rounded-md bg-slate-100 px-2 py-0.5 text-[10px] font-medium text-slate-600 dark:bg-white/[0.06] dark:text-slate-300"
                      >
                        {badge}
                      </span>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          </div>
        </div>
      )}

      {/* Sub-tab 2: Keyboard Shortcuts Cheatsheet */}
      {subTab === "shortcuts" && (
        <div className="pd-card overflow-hidden">
          <div className="border-b border-slate-100 px-5 py-4 dark:border-white/[0.06]">
            <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
              远程串流快捷键速查
            </h2>
            <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
              在原生串流窗口聚焦时生效；默认保留本机 Alt+Tab 与 Win 键，顶部悬浮条自动隐藏
            </p>
          </div>

          <div className="grid grid-cols-1 gap-3 p-5 md:grid-cols-2">
            {shortcuts.map((item) => (
              <div
                key={item.keys}
                className="pd-inset flex flex-col justify-between gap-2.5 p-4"
              >
                <div>
                  <div className="text-[13px] font-semibold text-slate-900 dark:text-slate-100">
                    {item.action}
                  </div>
                  <p className="mt-1 text-xs leading-relaxed text-slate-500 dark:text-slate-400">
                    {item.description}
                  </p>
                </div>

                <div className="flex flex-wrap items-center gap-1 pt-1">
                  {item.keys.split("+").map((part, idx) => (
                    <React.Fragment key={`${item.keys}-${idx}`}>
                      {idx > 0 && (
                        <span className="text-[10px] text-slate-400">+</span>
                      )}
                      <kbd className="tabular-metric rounded-lg border border-slate-200 bg-white px-2 py-0.5 font-mono text-[11px] font-semibold text-slate-700 shadow-sm dark:border-white/[0.12] dark:bg-[#1E222E] dark:text-slate-200">
                        {part.trim()}
                      </kbd>
                    </React.Fragment>
                  ))}
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* Sub-tab 3: Unified Log Center */}
      {subTab === "logs" && (
        <div className="pd-card flex flex-col overflow-hidden">
          {/* Log Toolbar Header */}
          <div className="flex flex-wrap items-center justify-between gap-3 border-b border-slate-100 px-5 py-3.5 dark:border-white/[0.06]">
            <div className="flex flex-wrap items-center gap-1">
              {LOG_FILTER_TABS.map((tab) => {
                const active = activeLogComp === tab.value;
                return (
                  <button
                    key={tab.value}
                    type="button"
                    onClick={() => setActiveLogComp(tab.value)}
                    className={`rounded-lg px-2.5 py-1 text-xs font-medium transition ${
                      active
                        ? "bg-blue-50 text-blue-700 dark:bg-blue-500/15 dark:text-blue-300"
                        : "text-slate-500 hover:bg-slate-100 hover:text-slate-800 dark:text-slate-400 dark:hover:bg-white/[0.05] dark:hover:text-slate-200"
                    }`}
                  >
                    {tab.label}
                  </button>
                );
              })}
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <div className="relative w-48">
                <Search className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-slate-400" />
                <input
                  type="text"
                  value={logQuery}
                  onChange={(e) => setLogQuery(e.target.value)}
                  placeholder="过滤日志关键词…"
                  className="h-8 w-full rounded-lg border border-slate-200 bg-slate-50 pr-2.5 pl-8 text-xs text-slate-800 placeholder-slate-400 outline-none focus:border-blue-500 focus:bg-white dark:border-white/[0.08] dark:bg-[#111319] dark:text-slate-100"
                />
              </div>

              <button
                type="button"
                onClick={handleCopyVisibleLogs}
                disabled={visibleLogs.length === 0}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-slate-200 bg-white px-2.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 disabled:opacity-45 dark:border-white/[0.08] dark:bg-[#1E222E] dark:text-slate-200"
              >
                {copiedLogs ? (
                  <>
                    <Check className="h-3.5 w-3.5 text-emerald-500" />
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
                onClick={handleExportLogs}
                disabled={exporting}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-blue-600 px-3 text-xs font-semibold text-white transition hover:bg-blue-700 disabled:opacity-50"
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
                onClick={() => loadLogs(activeLogComp)}
                disabled={logsLoading}
                aria-label="刷新日志"
                className="inline-flex h-8 w-8 items-center justify-center rounded-lg border border-slate-200 bg-white text-slate-600 transition hover:bg-slate-50 disabled:opacity-50 dark:border-white/[0.08] dark:bg-[#1E222E] dark:text-slate-300"
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 ${logsLoading ? "animate-spin text-blue-500" : ""}`}
                />
              </button>
            </div>
          </div>

          {exportInfo && (
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-emerald-200 bg-emerald-50/70 px-5 py-2 text-[11px] text-emerald-800 dark:border-emerald-500/20 dark:bg-emerald-500/10 dark:text-emerald-300">
              <span className="tabular-metric font-mono">
                {exportInfo.log_path} · 共 {exportInfo.entry_count} 条（已脱敏{" "}
                {exportInfo.redacted_count} 处）
              </span>
              <button
                type="button"
                onClick={() => setExportInfo(null)}
                className="font-medium underline-offset-2 hover:underline"
              >
                收起
              </button>
            </div>
          )}

          {/* Log Stream List */}
          <div className="max-h-[460px] overflow-y-auto p-4">
            {logsLoading && logs.length === 0 ? (
              <div className="flex items-center justify-center gap-2 py-12 text-xs text-slate-500">
                <Loader2 className="h-4 w-4 animate-spin text-blue-500" />
                <span>正在加载运行日志…</span>
              </div>
            ) : visibleLogs.length === 0 ? (
              <div className="py-12 text-center text-xs text-slate-400">
                当前筛选条件下暂无日志记录
              </div>
            ) : (
              <div className="space-y-1.5">
                {visibleLogs.map((entry) => (
                  <div
                    key={`${entry.id}-${entry.timestamp}`}
                    className="rounded-xl border border-slate-200/70 bg-slate-50/70 px-3.5 py-2.5 text-xs dark:border-white/[0.06] dark:bg-[#111319]"
                  >
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="tabular-metric font-mono text-[11px] text-slate-400">
                        {formatLogTime(entry.timestamp)}
                      </span>
                      <span
                        className={`tabular-metric rounded border px-1.5 py-0.5 text-[10px] font-semibold uppercase ${logLevelClass(
                          entry.level
                        )}`}
                      >
                        {entry.level}
                      </span>
                      <span className="rounded bg-slate-200/70 px-1.5 py-0.5 text-[10px] font-medium text-slate-600 dark:bg-white/[0.07] dark:text-slate-300">
                        {COMPONENT_LABELS[entry.component] ?? entry.component}
                      </span>
                      <span className="tabular-metric font-mono text-[11px] text-slate-400">
                        {entry.source}
                      </span>
                    </div>
                    <p className="mt-1.5 break-words font-mono text-[11px] leading-relaxed text-slate-700 dark:text-slate-200">
                      {entry.message}
                    </p>
                  </div>
                ))}
              </div>
            )}
          </div>

          <div className="flex items-center justify-between border-t border-slate-100 bg-slate-50/60 px-5 py-2.5 text-[11px] text-slate-400 dark:border-white/[0.06] dark:bg-[#13161D]">
            <span className="tabular-metric">当前显示 {visibleLogs.length} 条记录</span>
            <span className="tabular-metric font-mono">
              %LOCALAPPDATA%\PrismDesk\logs\prismdesk.log
            </span>
          </div>
        </div>
      )}
    </div>
  );
};

const SwitchButton: React.FC<{
  checked: boolean;
  onChange: (next: boolean) => void;
}> = ({ checked, onChange }) => (
  <button
    type="button"
    role="switch"
    aria-checked={checked}
    onClick={() => onChange(!checked)}
    className={`relative inline-flex h-6 w-10 shrink-0 cursor-pointer items-center rounded-full transition-colors ${
      checked ? "bg-blue-600 dark:bg-blue-500" : "bg-slate-200 dark:bg-slate-700"
    }`}
  >
    <span
      className={`inline-block h-4 w-4 transform rounded-full bg-white shadow-sm transition-transform ${
        checked ? "translate-x-[21px]" : "translate-x-[3px]"
      }`}
    />
  </button>
);
