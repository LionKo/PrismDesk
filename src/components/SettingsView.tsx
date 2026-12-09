import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Download,
  ExternalLink,
  Eye,
  EyeOff,
  Loader2,
  Moon,
  RefreshCw,
  Search,
  Sun,
  X,
} from "lucide-react";
import type {
  AppConfig,
  AppVersionInfo,
  DiagnosticSeverity,
  DownloadedUpdateInfo,
  LogComponent,
  LogLevel,
  ShortcutItem,
  UnifiedLogEntry,
  UnifiedLogExport,
  UpdateCheckResult,
  UpdateDownloadProgress,
} from "../types/prismdesk";
import { exportUnifiedLogs, getUnifiedLogs } from "../lib/tauri";
import type { ThemeMode } from "./Sidebar";
import { formatBytes } from "./UpdateModal";

export type SettingsSubTab = "general" | "diagnostics" | "shortcuts" | "logs";

interface SettingsViewProps {
  subTab: SettingsSubTab;
  onSelectSubTab: (tab: SettingsSubTab) => void;
  diagnosticsSlot: React.ReactNode;
  diagnosticsSeverity?: DiagnosticSeverity | null;
  appConfig: AppConfig | null;
  versionInfo: AppVersionInfo | null;
  updateCheck: UpdateCheckResult | null;
  checkingUpdate: boolean;
  updateError: string | null;
  downloadingUpdate: boolean;
  downloadProgress: UpdateDownloadProgress | null;
  downloadedUpdate: DownloadedUpdateInfo | null;
  installingUpdate: boolean;
  shortcuts: ShortcutItem[];
  theme: ThemeMode;
  onSetTheme: (theme: ThemeMode) => void;
  onToggleAutostartMinimized: (enabled: boolean) => void;
  onToggleMinimizeToTrayOnClose: (enabled: boolean) => void;
  onToggleAutoCheckUpdates: (enabled: boolean) => void;
  onToggleIncludePrerelease: (enabled: boolean) => void;
  onSaveUpdateSource: (
    channelUrl: string | null,
    githubToken: string | null
  ) => void;
  onCheckForUpdates: () => void;
  onStartDownloadUpdate: () => void;
  onCancelDownloadUpdate: () => void;
  onInstallUpdate: (silent: boolean) => void;
  onOpenUpdateModal: () => void;
  onOpenReleasePage: (url?: string | null) => void;
  onHideToTray: () => void;
  onNotify: (msg: string) => void;
}

const LOG_FILTER_TABS: { value: LogComponent | "all"; label: string }[] = [
  { value: "all", label: "全部" },
  { value: "client", label: "控制端" },
  { value: "host", label: "宿主" },
  { value: "vda", label: "虚拟屏" },
  { value: "network", label: "网络" },
  { value: "app", label: "主程序" },
];

const COMPONENT_LABELS: Record<LogComponent, string> = {
  app: "主程序",
  client: "控制端",
  host: "宿主",
  vda: "虚拟屏",
  network: "网络",
};

function logLevelTextClass(level: LogLevel): string {
  switch (level) {
    case "error":
      return "text-rose-600 dark:text-rose-400";
    case "warn":
      return "text-amber-600 dark:text-amber-400";
    case "info":
      return "text-blue-600 dark:text-blue-400";
    default:
      return "text-slate-400 dark:text-slate-500";
  }
}

function formatLogTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleTimeString("zh-CN", { hour12: false });
}

export const SettingsView: React.FC<SettingsViewProps> = ({
  subTab,
  onSelectSubTab,
  diagnosticsSlot,
  diagnosticsSeverity,
  appConfig,
  versionInfo,
  updateCheck,
  checkingUpdate,
  updateError,
  downloadingUpdate,
  downloadProgress,
  downloadedUpdate,
  installingUpdate,
  shortcuts,
  theme,
  onSetTheme,
  onToggleAutostartMinimized,
  onToggleMinimizeToTrayOnClose,
  onToggleAutoCheckUpdates,
  onToggleIncludePrerelease,
  onSaveUpdateSource,
  onCheckForUpdates,
  onStartDownloadUpdate,
  onCancelDownloadUpdate,
  onInstallUpdate,
  onOpenUpdateModal,
  onOpenReleasePage,
  onHideToTray,
  onNotify,
}) => {
  const [advancedUpdateOpen, setAdvancedUpdateOpen] = useState(false);
  const [channelUrlDraft, setChannelUrlDraft] = useState(
    appConfig?.update_channel_url ?? ""
  );
  const [githubTokenDraft, setGithubTokenDraft] = useState(
    appConfig?.update_github_token ?? ""
  );
  const [showToken, setShowToken] = useState(false);

  useEffect(() => {
    setChannelUrlDraft(appConfig?.update_channel_url ?? "");
    setGithubTokenDraft(appConfig?.update_github_token ?? "");
  }, [appConfig?.update_channel_url, appConfig?.update_github_token]);

  // Unified Log Center state
  const [activeLogComp, setActiveLogComp] = useState<LogComponent | "all">(
    "all"
  );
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
      onNotify(`已复制 ${visibleLogs.length} 条日志`);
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
  const autoCheckUpdates = appConfig?.auto_check_updates ?? true;
  const includePrerelease = Boolean(appConfig?.include_prerelease);
  const hasDownloadedCurrentLatest = Boolean(
    downloadedUpdate &&
      updateCheck &&
      downloadedUpdate.version === updateCheck.latest_version
  );
  const downloadPercent = downloadProgress?.percent ?? 0;

  return (
    <div className="max-w-[840px] space-y-5">
      {/* Page Header + Clean 4-Tab Segmented Control */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h1 className="text-[20px] font-semibold tracking-[-0.02em] text-slate-900 dark:text-slate-100">
          设置
        </h1>

        <div className="inline-flex h-8 items-center rounded-lg bg-slate-900/[0.04] p-0.5 dark:bg-white/[0.045]">
          {(
            [
              { id: "general", label: "常规" },
              { id: "diagnostics", label: "诊断" },
              { id: "shortcuts", label: "快捷键" },
              { id: "logs", label: "日志" },
            ] as { id: SettingsSubTab; label: string }[]
          ).map((tab) => {
            const active = subTab === tab.id;
            const showDiagDot =
              tab.id === "diagnostics" &&
              (diagnosticsSeverity === "error" ||
                diagnosticsSeverity === "warn");

            return (
              <button
                key={tab.id}
                type="button"
                onClick={() => onSelectSubTab(tab.id)}
                className={`inline-flex h-full items-center gap-1.5 rounded-md px-3 text-xs font-medium transition ${
                  active
                    ? "bg-white text-slate-900 shadow-[0_1px_2px_rgba(15,23,42,0.06)] dark:bg-[#232836] dark:text-slate-100 dark:shadow-none"
                    : "text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
                }`}
              >
                <span>{tab.label}</span>
                {showDiagDot && (
                  <span
                    className={`h-1.5 w-1.5 rounded-full ${
                      diagnosticsSeverity === "error"
                        ? "bg-rose-500"
                        : "bg-amber-500"
                    }`}
                  />
                )}
              </button>
            );
          })}
        </div>
      </div>

      {/* Sub-tab 1: General (Spacious single-column, zero verbose subtitles, zero preset cards) */}
      {subTab === "general" && (
        <div className="space-y-6">
          {/* Group 1: General */}
          <div>
            <div className="pd-section-label mb-2 px-0.5">通用</div>
            <div className="pd-card divide-y divide-slate-900/[0.06] overflow-hidden dark:divide-white/[0.06]">
              {/* Appearance Inline Segmented Control */}
              <div className="flex items-center justify-between gap-4 px-5 py-3.5">
                <span className="text-[13px] font-medium text-slate-900 dark:text-slate-100">
                  外观
                </span>
                <div className="inline-flex h-7 items-center rounded-lg bg-slate-900/[0.04] p-0.5 dark:bg-white/[0.045]">
                  <button
                    type="button"
                    onClick={() => onSetTheme("light")}
                    className={`inline-flex h-full items-center gap-1.5 rounded-md px-2.5 text-xs font-medium transition ${
                      theme === "light"
                        ? "bg-white text-slate-900 shadow-[0_1px_2px_rgba(15,23,42,0.06)] dark:bg-[#232836] dark:text-slate-100 dark:shadow-none"
                        : "text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
                    }`}
                  >
                    <Sun className="h-3.5 w-3.5" />
                    <span>浅色</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => onSetTheme("dark")}
                    className={`inline-flex h-full items-center gap-1.5 rounded-md px-2.5 text-xs font-medium transition ${
                      theme === "dark"
                        ? "bg-white text-slate-900 shadow-[0_1px_2px_rgba(15,23,42,0.06)] dark:bg-[#232836] dark:text-slate-100 dark:shadow-none"
                        : "text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
                    }`}
                  >
                    <Moon className="h-3.5 w-3.5" />
                    <span>深色</span>
                  </button>
                </div>
              </div>

              {/* Autostart Minimized */}
              <div className="flex items-center justify-between gap-4 px-5 py-3.5">
                <span className="text-[13px] font-medium text-slate-900 dark:text-slate-100">
                  开机自启并隐藏到托盘
                </span>
                <SwitchButton
                  checked={autostartMinimized}
                  onChange={onToggleAutostartMinimized}
                />
              </div>

              {/* Minimize to Tray on Close */}
              <div className="flex items-center justify-between gap-4 px-5 py-3.5">
                <span className="text-[13px] font-medium text-slate-900 dark:text-slate-100">
                  关闭窗口时最小化到托盘
                </span>
                <div className="flex items-center gap-3">
                  <button
                    type="button"
                    onClick={onHideToTray}
                    className="text-xs font-medium text-slate-400 transition hover:text-slate-700 dark:text-slate-500 dark:hover:text-slate-200"
                  >
                    立即隐藏
                  </button>
                  <SwitchButton
                    checked={minimizeToTrayOnClose}
                    onChange={onToggleMinimizeToTrayOnClose}
                  />
                </div>
              </div>
            </div>
          </div>

          {/* Group 2: Updates */}
          <div>
            <div className="pd-section-label mb-2 px-0.5">更新</div>
            <div className="pd-card divide-y divide-slate-900/[0.06] overflow-hidden dark:divide-white/[0.06]">
              {/* Version & Check Row */}
              <div className="px-5 py-4">
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="flex flex-wrap items-baseline gap-2">
                    <span className="text-[13px] font-semibold text-slate-900 dark:text-slate-100">
                      PrismDesk
                    </span>
                    <span className="tabular-metric font-mono text-xs text-slate-500 dark:text-slate-400">
                      {versionInfo ? versionInfo.tag : "—"}
                    </span>
                    {versionInfo && (
                      <span className="text-[11px] text-slate-400 dark:text-slate-500">
                        Windows {versionInfo.arch}
                      </span>
                    )}
                    {updateCheck && !updateCheck.update_available && (
                      <span className="text-[11.5px] font-medium text-emerald-600 dark:text-emerald-400">
                        已是最新
                      </span>
                    )}
                  </div>

                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      onClick={() =>
                        onOpenReleasePage(
                          updateCheck?.release_url ?? versionInfo?.releases_url
                        )
                      }
                      className="inline-flex h-8 items-center gap-1 rounded-lg px-2.5 text-xs font-medium text-slate-500 transition hover:bg-slate-900/[0.04] hover:text-slate-800 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
                    >
                      <span>Release</span>
                      <ExternalLink className="h-3 w-3" />
                    </button>

                    <button
                      type="button"
                      disabled={
                        checkingUpdate || downloadingUpdate || installingUpdate
                      }
                      onClick={onCheckForUpdates}
                      className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-slate-900/10 bg-white px-3 text-xs font-medium text-slate-700 transition hover:bg-slate-50 disabled:opacity-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200 dark:hover:bg-white/[0.08]"
                    >
                      {checkingUpdate ? (
                        <Loader2 className="h-3.5 w-3.5 animate-spin" />
                      ) : (
                        <RefreshCw className="h-3.5 w-3.5" />
                      )}
                      <span>{checkingUpdate ? "检查中…" : "检查更新"}</span>
                    </button>
                  </div>
                </div>

                {/* Inline Update Available Strip (Only rendered when update available) */}
                {updateCheck?.update_available && (
                  <div className="mt-3.5 space-y-2.5 rounded-lg bg-blue-500/[0.06] px-3.5 py-3 dark:bg-blue-500/[0.1]">
                    <div className="flex flex-wrap items-center justify-between gap-2.5">
                      <div className="flex flex-wrap items-center gap-2 text-xs">
                        <span className="font-semibold text-blue-700 dark:text-blue-300">
                          发现新版本 v{updateCheck.latest_version}
                        </span>
                        {updateCheck.is_prerelease && (
                          <span className="text-[11px] font-medium text-amber-600 dark:text-amber-400">
                            预发布
                          </span>
                        )}
                        {updateCheck.file_size ? (
                          <span className="tabular-metric font-mono text-[11px] text-slate-500 dark:text-slate-400">
                            {formatBytes(updateCheck.file_size)}
                          </span>
                        ) : null}
                      </div>

                      <div className="flex flex-wrap items-center gap-1.5">
                        <button
                          type="button"
                          onClick={onOpenUpdateModal}
                          className="h-7 rounded-md px-2.5 text-xs font-medium text-blue-700 transition hover:bg-blue-500/10 dark:text-blue-300"
                        >
                          查看说明
                        </button>

                        {downloadingUpdate ? (
                          <button
                            type="button"
                            onClick={onCancelDownloadUpdate}
                            className="inline-flex h-7 items-center gap-1 rounded-md bg-white px-2.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:bg-white/[0.08] dark:text-slate-200"
                          >
                            <X className="h-3 w-3" />
                            <span>取消</span>
                          </button>
                        ) : hasDownloadedCurrentLatest ? (
                          <button
                            type="button"
                            disabled={installingUpdate}
                            onClick={() => onInstallUpdate(true)}
                            className="inline-flex h-7 items-center gap-1.5 rounded-md bg-emerald-600 px-3 text-xs font-medium text-white transition hover:bg-emerald-700 disabled:opacity-55"
                          >
                            {installingUpdate ? (
                              <Loader2 className="h-3 w-3 animate-spin" />
                            ) : (
                              <RefreshCw className="h-3 w-3" />
                            )}
                            <span>
                              {installingUpdate ? "安装中…" : "重启并安装"}
                            </span>
                          </button>
                        ) : updateCheck.download_url &&
                          updateCheck.installer_name ? (
                          <button
                            type="button"
                            onClick={onStartDownloadUpdate}
                            className="inline-flex h-7 items-center gap-1.5 rounded-md bg-blue-600 px-3 text-xs font-medium text-white transition hover:bg-blue-700 dark:bg-blue-500 dark:hover:bg-blue-400"
                          >
                            <Download className="h-3 w-3" />
                            <span>下载更新</span>
                          </button>
                        ) : null}
                      </div>
                    </div>

                    {downloadingUpdate && (
                      <div className="space-y-1.5">
                        <div className="flex items-center justify-between text-[11px] text-slate-600 dark:text-slate-300">
                          <span>
                            {downloadProgress?.stage === "verifying"
                              ? "正在校验完整性…"
                              : "正在下载…"}
                          </span>
                          <span className="tabular-metric font-mono">
                            {formatBytes(downloadProgress?.downloaded_bytes ?? 0)}
                            {downloadProgress?.total_bytes
                              ? ` / ${formatBytes(downloadProgress.total_bytes)}`
                              : ""}
                            {downloadProgress && downloadProgress.speed_bps > 0
                              ? ` · ${formatBytes(downloadProgress.speed_bps)}/s`
                              : ""}
                          </span>
                        </div>
                        <div className="h-1.5 w-full overflow-hidden rounded-full bg-blue-500/15">
                          <div
                            className="h-full rounded-full bg-blue-600 transition-all duration-150 dark:bg-blue-400"
                            style={{
                              width: `${Math.min(100, Math.max(4, downloadPercent))}%`,
                            }}
                          />
                        </div>
                      </div>
                    )}
                  </div>
                )}

                {updateError && (
                  <div className="mt-3 flex items-start gap-2 rounded-lg bg-rose-500/[0.07] px-3 py-2 text-xs text-rose-700 dark:text-rose-300">
                    <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-rose-500" />
                    <span className="break-words">{updateError}</span>
                  </div>
                )}
              </div>

              {/* Auto-Check on Launch */}
              <div className="flex items-center justify-between gap-4 px-5 py-3.5">
                <span className="text-[13px] font-medium text-slate-900 dark:text-slate-100">
                  启动时自动检查更新
                </span>
                <SwitchButton
                  checked={autoCheckUpdates}
                  onChange={onToggleAutoCheckUpdates}
                />
              </div>

              {/* Include Pre-release */}
              <div className="flex items-center justify-between gap-4 px-5 py-3.5">
                <span className="text-[13px] font-medium text-slate-900 dark:text-slate-100">
                  接收预发布版本
                </span>
                <SwitchButton
                  checked={includePrerelease}
                  onChange={onToggleIncludePrerelease}
                />
              </div>

              {/* Collapsible Custom Update Source */}
              <div className="px-5 py-3.5">
                <button
                  type="button"
                  onClick={() => setAdvancedUpdateOpen((prev) => !prev)}
                  className="flex w-full items-center justify-between text-xs font-medium text-slate-500 transition hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-200"
                >
                  <span>自定义更新源</span>
                  {advancedUpdateOpen ? (
                    <ChevronDown className="h-3.5 w-3.5" />
                  ) : (
                    <ChevronRight className="h-3.5 w-3.5" />
                  )}
                </button>

                {advancedUpdateOpen && (
                  <div className="pd-inset mt-3 space-y-3 p-3.5">
                    <div className="space-y-1">
                      <label className="block text-[11px] font-medium text-slate-600 dark:text-slate-300">
                        更新清单 / 镜像地址
                      </label>
                      <input
                        type="text"
                        value={channelUrlDraft}
                        onChange={(e) => setChannelUrlDraft(e.target.value)}
                        placeholder="https://ghfast.top/ 或 latest.json URL"
                        className="h-8 w-full rounded-lg border border-slate-900/10 bg-white px-2.5 font-mono text-xs text-slate-800 placeholder-slate-400 outline-none focus:border-blue-500 dark:border-white/[0.1] dark:bg-[#161922] dark:text-slate-100"
                      />
                    </div>

                    <div className="space-y-1">
                      <label className="block text-[11px] font-medium text-slate-600 dark:text-slate-300">
                        GitHub Token（可选）
                      </label>
                      <div className="relative">
                        <input
                          type={showToken ? "text" : "password"}
                          value={githubTokenDraft}
                          onChange={(e) => setGithubTokenDraft(e.target.value)}
                          placeholder="github_pat_... 或 ghp_..."
                          className="h-8 w-full rounded-lg border border-slate-900/10 bg-white pr-8 pl-2.5 font-mono text-xs text-slate-800 placeholder-slate-400 outline-none focus:border-blue-500 dark:border-white/[0.1] dark:bg-[#161922] dark:text-slate-100"
                        />
                        <button
                          type="button"
                          onClick={() => setShowToken((prev) => !prev)}
                          aria-label={showToken ? "隐藏 Token" : "显示 Token"}
                          className="absolute top-1/2 right-2 -translate-y-1/2 rounded p-1 text-slate-400 hover:text-slate-700 dark:hover:text-slate-200"
                        >
                          {showToken ? (
                            <EyeOff className="h-3.5 w-3.5" />
                          ) : (
                            <Eye className="h-3.5 w-3.5" />
                          )}
                        </button>
                      </div>
                    </div>

                    <div className="flex items-center justify-end gap-2 pt-0.5">
                      <button
                        type="button"
                        onClick={() => {
                          setChannelUrlDraft("");
                          setGithubTokenDraft("");
                          onSaveUpdateSource(null, null);
                        }}
                        className="inline-flex h-7 items-center rounded-md px-2.5 text-xs font-medium text-slate-500 transition hover:bg-slate-900/[0.05] hover:text-slate-800 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
                      >
                        恢复默认
                      </button>
                      <button
                        type="button"
                        onClick={() =>
                          onSaveUpdateSource(
                            channelUrlDraft.trim() || null,
                            githubTokenDraft.trim() || null
                          )
                        }
                        className="inline-flex h-7 items-center rounded-md bg-blue-600 px-3 text-xs font-medium text-white transition hover:bg-blue-700 dark:bg-blue-500 dark:hover:bg-blue-400"
                      >
                        保存
                      </button>
                    </div>
                  </div>
                )}
              </div>
            </div>
          </div>
        </div>
      )}

      {/* Sub-tab 2: Diagnostics (Injected Slot) */}
      {subTab === "diagnostics" && <>{diagnosticsSlot}</>}

      {/* Sub-tab 3: Clean Desktop Keyboard Shortcuts Table */}
      {subTab === "shortcuts" && (
        <div className="pd-card divide-y divide-slate-900/[0.06] overflow-hidden dark:divide-white/[0.06]">
          {shortcuts.map((item) => (
            <div
              key={item.keys}
              title={item.description}
              className="flex items-center justify-between gap-4 px-5 py-3"
            >
              <span className="text-[13px] font-medium text-slate-800 dark:text-slate-100">
                {item.action}
              </span>

              <div className="flex shrink-0 items-center gap-1">
                {item.keys.split("+").map((part, idx) => (
                  <React.Fragment key={`${item.keys}-${idx}`}>
                    {idx > 0 && (
                      <span className="text-[10px] text-slate-400">+</span>
                    )}
                    <kbd className="pd-kbd">{part.trim()}</kbd>
                  </React.Fragment>
                ))}
              </div>
            </div>
          ))}
        </div>
      )}

      {/* Sub-tab 4: De-boxed High-Density Terminal Log Stream */}
      {subTab === "logs" && (
        <div className="space-y-3">
          {/* Compact Top Toolbar */}
          <div className="flex flex-wrap items-center justify-between gap-2.5">
            <div className="flex flex-wrap items-center gap-1">
              {LOG_FILTER_TABS.map((tab) => {
                const active = activeLogComp === tab.value;
                return (
                  <button
                    key={tab.value}
                    type="button"
                    onClick={() => setActiveLogComp(tab.value)}
                    className={`h-7 rounded-md px-2.5 text-xs font-medium transition ${
                      active
                        ? "bg-slate-900/[0.07] text-slate-900 dark:bg-white/[0.1] dark:text-slate-100"
                        : "text-slate-500 hover:bg-slate-900/[0.04] hover:text-slate-800 dark:text-slate-400 dark:hover:bg-white/[0.05] dark:hover:text-slate-200"
                    }`}
                  >
                    {tab.label}
                  </button>
                );
              })}
            </div>

            <div className="flex flex-wrap items-center gap-1.5">
              <div className="relative w-44">
                <Search className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-slate-400" />
                <input
                  type="text"
                  value={logQuery}
                  onChange={(e) => setLogQuery(e.target.value)}
                  placeholder="过滤关键词…"
                  className="h-8 w-full rounded-lg border border-transparent bg-slate-900/[0.04] pr-2.5 pl-8 text-xs text-slate-800 placeholder-slate-400 outline-none transition focus:border-blue-500/60 focus:bg-white dark:bg-white/[0.045] dark:text-slate-100 dark:placeholder-slate-500 dark:focus:bg-[#161922]"
                />
              </div>

              <button
                type="button"
                onClick={handleCopyVisibleLogs}
                disabled={visibleLogs.length === 0}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-slate-900/10 bg-white px-2.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 disabled:opacity-45 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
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
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-blue-600 px-3 text-xs font-medium text-white transition hover:bg-blue-700 disabled:opacity-50 dark:bg-blue-500 dark:hover:bg-blue-400"
              >
                {exporting ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Download className="h-3.5 w-3.5" />
                )}
                <span>导出</span>
              </button>

              <button
                type="button"
                onClick={() => loadLogs(activeLogComp)}
                disabled={logsLoading}
                aria-label="刷新日志"
                title="刷新日志"
                className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-slate-500 transition hover:bg-slate-900/[0.05] hover:text-slate-800 disabled:opacity-50 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 ${logsLoading ? "animate-spin text-blue-500" : ""}`}
                />
              </button>
            </div>
          </div>

          {exportInfo && (
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-emerald-500/[0.08] px-3.5 py-2 text-[11px] text-emerald-700 dark:text-emerald-300">
              <span className="tabular-metric font-mono">
                {exportInfo.log_path} · {exportInfo.entry_count} 条（已脱敏{" "}
                {exportInfo.redacted_count} 处）
              </span>
              <button
                type="button"
                onClick={() => setExportInfo(null)}
                className="font-medium hover:underline"
              >
                收起
              </button>
            </div>
          )}

          {/* Single-Line Monospace Log Stream */}
          <div className="pd-card overflow-hidden">
            <div className="max-h-[480px] overflow-y-auto">
              {logsLoading && logs.length === 0 ? (
                <div className="flex items-center justify-center gap-2 py-12 text-xs text-slate-400">
                  <Loader2 className="h-4 w-4 animate-spin text-blue-500" />
                  <span>正在加载日志…</span>
                </div>
              ) : visibleLogs.length === 0 ? (
                <div className="py-12 text-center text-xs text-slate-400 dark:text-slate-500">
                  暂无日志记录
                </div>
              ) : (
                <div className="divide-y divide-slate-900/[0.04] dark:divide-white/[0.04]">
                  {visibleLogs.map((entry) => (
                    <div
                      key={`${entry.id}-${entry.timestamp}`}
                      title={entry.source}
                      className="flex items-baseline gap-2.5 px-3.5 py-1.5 font-mono text-[11px] leading-relaxed transition hover:bg-slate-900/[0.02] dark:hover:bg-white/[0.02]"
                    >
                      <span className="tabular-metric shrink-0 text-slate-400 dark:text-slate-500">
                        {formatLogTime(entry.timestamp)}
                      </span>
                      <span
                        className={`w-10 shrink-0 font-semibold uppercase ${logLevelTextClass(
                          entry.level
                        )}`}
                      >
                        {entry.level}
                      </span>
                      <span className="w-12 shrink-0 truncate font-sans text-[11px] text-slate-500 dark:text-slate-400">
                        {COMPONENT_LABELS[entry.component] ?? entry.component}
                      </span>
                      <span className="min-w-0 flex-1 break-words text-slate-700 dark:text-slate-200">
                        {entry.message}
                      </span>
                    </div>
                  ))}
                </div>
              )}
            </div>

            <div className="flex items-center justify-between border-t border-slate-900/[0.06] px-4 py-2 text-[11px] text-slate-400 dark:border-white/[0.06] dark:text-slate-500">
              <span className="tabular-metric">{visibleLogs.length} 条记录</span>
              <span className="tabular-metric truncate font-mono">
                %LOCALAPPDATA%\PrismDesk\logs\prismdesk.log
              </span>
            </div>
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
    className={`relative inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full transition-colors ${
      checked ? "bg-blue-600 dark:bg-blue-500" : "bg-slate-200 dark:bg-slate-700"
    }`}
  >
    <span
      className={`inline-block h-3.5 w-3.5 transform rounded-full bg-white shadow-sm transition-transform ${
        checked ? "translate-x-[19px]" : "translate-x-[3px]"
      }`}
    />
  </button>
);
