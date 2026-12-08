import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  ArrowUpCircle,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Copy,
  Download,
  ExternalLink,
  Eye,
  EyeOff,
  FileText,
  Keyboard,
  Loader2,
  Minimize2,
  Moon,
  RefreshCw,
  Search,
  ShieldCheck,
  Sliders,
  Sparkles,
  Sun,
  X,
} from "lucide-react";
import type {
  AppConfig,
  AppVersionInfo,
  DownloadedUpdateInfo,
  LogComponent,
  LogLevel,
  QualityPreset,
  ShortcutItem,
  UnifiedLogEntry,
  UnifiedLogExport,
  UpdateCheckResult,
  UpdateDownloadProgress,
} from "../types/prismdesk";
import { exportUnifiedLogs, getUnifiedLogs } from "../lib/tauri";
import type { ThemeMode } from "./Sidebar";
import { formatBytes, formatPublishedDate } from "./UpdateModal";

export type SettingsSubTab = "general" | "shortcuts" | "logs";

interface SettingsViewProps {
  initialSubTab?: SettingsSubTab;
  appConfig: AppConfig | null;
  versionInfo: AppVersionInfo | null;
  updateCheck: UpdateCheckResult | null;
  checkingUpdate: boolean;
  updateError: string | null;
  downloadingUpdate: boolean;
  downloadProgress: UpdateDownloadProgress | null;
  downloadedUpdate: DownloadedUpdateInfo | null;
  installingUpdate: boolean;
  presets: QualityPreset[];
  shortcuts: ShortcutItem[];
  theme: ThemeMode;
  onSetTheme: (theme: ThemeMode) => void;
  onToggleAutostartMinimized: (enabled: boolean) => void;
  onToggleMinimizeToTrayOnClose: (enabled: boolean) => void;
  onToggleAutoCheckUpdates: (enabled: boolean) => void;
  onToggleIncludePrerelease: (enabled: boolean) => void;
  onSaveUpdateSource: (channelUrl: string | null, githubToken: string | null) => void;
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
  versionInfo,
  updateCheck,
  checkingUpdate,
  updateError,
  downloadingUpdate,
  downloadProgress,
  downloadedUpdate,
  installingUpdate,
  presets,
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
  const [subTab, setSubTab] = useState<SettingsSubTab>(initialSubTab);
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
  const autoCheckUpdates = appConfig?.auto_check_updates ?? true;
  const includePrerelease = Boolean(appConfig?.include_prerelease);
  const hasDownloadedCurrentLatest = Boolean(
    downloadedUpdate &&
      updateCheck &&
      downloadedUpdate.version === updateCheck.latest_version
  );
  const downloadPercent = downloadProgress?.percent ?? 0;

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

      {/* Sub-tab 1: General, Appearance, Tray, Auto-Update & Default Presets */}
      {subTab === "general" && (
        <div className="space-y-5">
          {/* Version & Auto-Update Card */}
          <div className="pd-card overflow-hidden">
            <div className="flex flex-wrap items-center justify-between gap-3 border-b border-slate-100 px-5 py-4 dark:border-white/[0.06]">
              <div className="flex items-center gap-3">
                <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-2xl bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400">
                  <ArrowUpCircle className="h-5 w-5" />
                </div>
                <div>
                  <div className="flex flex-wrap items-center gap-2">
                    <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                      版本信息与自动更新
                    </h2>
                    <span className="tabular-metric rounded-md bg-slate-100 px-2 py-0.5 font-mono text-[11px] font-semibold text-slate-700 dark:bg-white/[0.08] dark:text-slate-200">
                      {versionInfo ? versionInfo.tag : "v0.1.5"}
                    </span>
                    {versionInfo && (
                      <span className="rounded-md bg-slate-100/80 px-1.5 py-0.5 text-[10px] font-medium text-slate-500 dark:bg-white/[0.05] dark:text-slate-400">
                        Windows {versionInfo.arch} ·{" "}
                        {versionInfo.install_mode === "installed"
                          ? "安装版"
                          : "便携运行"}
                      </span>
                    )}
                  </div>
                  <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                    支持检测 GitHub Release 新版本、SHA-256 完整性校验与一键静默覆盖升级
                  </p>
                </div>
              </div>

              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  onClick={() =>
                    onOpenReleasePage(
                      updateCheck?.release_url ?? versionInfo?.releases_url
                    )
                  }
                  className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-slate-200 bg-white px-3 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200 dark:hover:bg-white/[0.08]"
                >
                  <ExternalLink className="h-3.5 w-3.5" />
                  <span>Release 页面</span>
                </button>

                <button
                  type="button"
                  disabled={checkingUpdate || downloadingUpdate || installingUpdate}
                  onClick={onCheckForUpdates}
                  className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-blue-600 px-3.5 text-xs font-semibold text-white transition hover:bg-blue-700 disabled:opacity-55"
                >
                  {checkingUpdate ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <RefreshCw className="h-3.5 w-3.5" />
                  )}
                  <span>{checkingUpdate ? "正在检查…" : "检查更新"}</span>
                </button>
              </div>
            </div>

            {/* Update Status Result Strip */}
            <div className="space-y-3 border-b border-slate-100 px-5 py-3.5 dark:border-white/[0.06]">
              {updateCheck?.update_available ? (
                <div className="space-y-3 rounded-xl border border-blue-200/80 bg-blue-50/70 p-3.5 dark:border-blue-500/25 dark:bg-blue-500/10">
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <div className="min-w-0 space-y-0.5">
                      <div className="flex flex-wrap items-center gap-2 text-xs font-semibold text-blue-900 dark:text-blue-200">
                        <span>
                          发现新版本 PrismDesk v{updateCheck.latest_version}
                        </span>
                        {updateCheck.is_prerelease && (
                          <span className="rounded-full bg-amber-100 px-2 py-0.5 text-[10px] text-amber-700 dark:bg-amber-500/20 dark:text-amber-300">
                            预发布
                          </span>
                        )}
                        {updateCheck.file_size ? (
                          <span className="tabular-metric font-mono text-[11px] font-normal text-blue-700/80 dark:text-blue-300/80">
                            ({formatBytes(updateCheck.file_size)})
                          </span>
                        ) : null}
                      </div>
                      <div className="flex flex-wrap items-center gap-2 text-[11px] text-blue-700/80 dark:text-blue-300/80">
                        {updateCheck.published_at && (
                          <span>
                            发布于 {formatPublishedDate(updateCheck.published_at)}
                          </span>
                        )}
                        {updateCheck.expected_sha256 && (
                          <span className="inline-flex items-center gap-1 text-emerald-700 dark:text-emerald-400">
                            <ShieldCheck className="h-3 w-3" />
                            <span>已匹配 SHA-256 校验值</span>
                          </span>
                        )}
                      </div>
                    </div>

                    <div className="flex flex-wrap items-center gap-2">
                      <button
                        type="button"
                        onClick={onOpenUpdateModal}
                        className="inline-flex h-8 items-center gap-1 rounded-lg border border-blue-200 bg-white px-2.5 text-xs font-medium text-blue-700 transition hover:bg-blue-50 dark:border-blue-500/30 dark:bg-[#1A2030] dark:text-blue-300"
                      >
                        <span>查看说明</span>
                      </button>

                      {downloadingUpdate ? (
                        <button
                          type="button"
                          onClick={onCancelDownloadUpdate}
                          className="inline-flex h-8 items-center gap-1 rounded-lg border border-slate-200 bg-white px-2.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
                        >
                          <X className="h-3.5 w-3.5" />
                          <span>取消下载</span>
                        </button>
                      ) : hasDownloadedCurrentLatest ? (
                        <button
                          type="button"
                          disabled={installingUpdate}
                          onClick={() => onInstallUpdate(true)}
                          className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-emerald-600 px-3 text-xs font-semibold text-white transition hover:bg-emerald-700 disabled:opacity-55"
                        >
                          {installingUpdate ? (
                            <Loader2 className="h-3.5 w-3.5 animate-spin" />
                          ) : (
                            <RefreshCw className="h-3.5 w-3.5" />
                          )}
                          <span>
                            {installingUpdate ? "正在启动更新…" : "立即重启并安装"}
                          </span>
                        </button>
                      ) : updateCheck.download_url && updateCheck.installer_name ? (
                        <button
                          type="button"
                          onClick={onStartDownloadUpdate}
                          className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-blue-600 px-3 text-xs font-semibold text-white transition hover:bg-blue-700"
                        >
                          <Download className="h-3.5 w-3.5" />
                          <span>下载并更新</span>
                        </button>
                      ) : null}
                    </div>
                  </div>

                  {downloadingUpdate && (
                    <div className="space-y-1.5 pt-1">
                      <div className="flex items-center justify-between text-[11px] text-blue-800 dark:text-blue-200">
                        <span>
                          {downloadProgress?.stage === "verifying"
                            ? "正在校验 SHA-256 完整性…"
                            : "正在下载更新包…"}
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
                      <div className="h-1.5 w-full overflow-hidden rounded-full bg-blue-100 dark:bg-blue-950/70">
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
              ) : updateCheck && !updateCheck.update_available ? (
                <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                  <div className="flex items-center gap-2 text-emerald-700 dark:text-emerald-400">
                    <CheckCircle2 className="h-4 w-4 shrink-0" />
                    <span className="font-medium">
                      当前已是最新版本（v{updateCheck.current_version}）
                    </span>
                  </div>
                  <span className="tabular-metric text-[11px] text-slate-400">
                    上次检查：{formatPublishedDate(updateCheck.checked_at)}
                  </span>
                </div>
              ) : (
                <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-slate-500 dark:text-slate-400">
                  <span>
                    {checkingUpdate
                      ? "正在连接更新源检查最新版本…"
                      : "尚未执行更新检查，点击右上角「检查更新」立即获取最新版本信息"}
                  </span>
                  <span className="tabular-metric font-mono text-[11px] text-slate-400">
                    {versionInfo?.repository ?? "LionKo/PrismDesk"}
                  </span>
                </div>
              )}

              {updateError && (
                <div className="flex items-start gap-2 rounded-xl border border-rose-200 bg-rose-50/85 px-3 py-2.5 text-xs text-rose-700 dark:border-rose-500/30 dark:bg-rose-500/10 dark:text-rose-200">
                  <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-rose-500" />
                  <span className="break-words leading-relaxed">{updateError}</span>
                </div>
              )}
            </div>

            {/* Auto-Update Preferences */}
            <div className="divide-y divide-slate-100 dark:divide-white/[0.06]">
              <div className="flex items-center justify-between gap-4 px-5 py-3.5">
                <div>
                  <div className="text-[13px] font-medium text-slate-900 dark:text-slate-100">
                    启动时自动检查更新
                  </div>
                  <div className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                    应用启动后静默检查一次新版本，发现更新时仅在顶部轻提示，不会强制打断当前会话
                  </div>
                </div>
                <SwitchButton
                  checked={autoCheckUpdates}
                  onChange={onToggleAutoCheckUpdates}
                />
              </div>

              <div className="flex items-center justify-between gap-4 px-5 py-3.5">
                <div>
                  <div className="text-[13px] font-medium text-slate-900 dark:text-slate-100">
                    包含预发布版本（Pre-release）
                  </div>
                  <div className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                    开启后可提前体验测试版或 RC 版本更新，日常使用建议保持关闭
                  </div>
                </div>
                <SwitchButton
                  checked={includePrerelease}
                  onChange={onToggleIncludePrerelease}
                />
              </div>

              {/* Collapsible Advanced Update Source / Mirror / Private Repo Token */}
              <div className="px-5 py-3">
                <button
                  type="button"
                  onClick={() => setAdvancedUpdateOpen((prev) => !prev)}
                  className="flex w-full items-center justify-between text-xs font-medium text-slate-600 transition hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-200"
                >
                  <span>
                    高级更新源设置（下载镜像加速 / 自定义清单 URL / 私有仓库 Token）
                  </span>
                  {advancedUpdateOpen ? (
                    <ChevronUp className="h-4 w-4" />
                  ) : (
                    <ChevronDown className="h-4 w-4" />
                  )}
                </button>

                {advancedUpdateOpen && (
                  <div className="mt-3 space-y-3 rounded-xl border border-slate-200/80 bg-slate-50/70 p-3.5 dark:border-white/[0.07] dark:bg-[#11141C]">
                    <div className="space-y-1">
                      <label className="block text-[11px] font-medium text-slate-700 dark:text-slate-300">
                        自定义更新清单 URL（latest.json）或 GitHub 下载镜像前缀（可选）
                      </label>
                      <input
                        type="text"
                        value={channelUrlDraft}
                        onChange={(e) => setChannelUrlDraft(e.target.value)}
                        placeholder="例如：https://ghfast.top/ 或 https://example.com/prismdesk/latest.json"
                        className="h-8 w-full rounded-lg border border-slate-200 bg-white px-2.5 font-mono text-xs text-slate-800 placeholder-slate-400 outline-none focus:border-blue-500 dark:border-white/[0.1] dark:bg-[#181C26] dark:text-slate-100"
                      />
                    </div>

                    <div className="space-y-1">
                      <label className="block text-[11px] font-medium text-slate-700 dark:text-slate-300">
                        GitHub Access Token（可选，私有仓库或解除 API 匿名限流时填写；绝不写入日志）
                      </label>
                      <div className="relative">
                        <input
                          type={showToken ? "text" : "password"}
                          value={githubTokenDraft}
                          onChange={(e) => setGithubTokenDraft(e.target.value)}
                          placeholder="github_pat_... 或 ghp_...（留空则匿名访问）"
                          className="h-8 w-full rounded-lg border border-slate-200 bg-white pr-9 pl-2.5 font-mono text-xs text-slate-800 placeholder-slate-400 outline-none focus:border-blue-500 dark:border-white/[0.1] dark:bg-[#181C26] dark:text-slate-100"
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

                    <div className="flex flex-wrap items-center justify-end gap-2 pt-1">
                      <button
                        type="button"
                        onClick={() => {
                          setChannelUrlDraft("");
                          setGithubTokenDraft("");
                          onSaveUpdateSource(null, null);
                        }}
                        className="inline-flex h-8 items-center rounded-lg border border-slate-200 bg-white px-3 text-xs font-medium text-slate-600 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-300"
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
                        className="inline-flex h-8 items-center rounded-lg bg-blue-600 px-3 text-xs font-semibold text-white transition hover:bg-blue-700"
                      >
                        保存更新源
                      </button>
                    </div>
                  </div>
                )}
              </div>
            </div>
          </div>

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
