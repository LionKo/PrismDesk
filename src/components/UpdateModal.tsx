import React from "react";
import {
  AlertCircle,
  ArrowRight,
  CheckCircle2,
  Download,
  ExternalLink,
  Loader2,
  RefreshCw,
  ShieldCheck,
  Sparkles,
  X,
} from "lucide-react";
import type {
  DownloadedUpdateInfo,
  UpdateCheckResult,
  UpdateDownloadProgress,
} from "../types/prismdesk";

interface UpdateModalProps {
  open: boolean;
  updateCheck: UpdateCheckResult | null;
  downloading: boolean;
  downloadProgress: UpdateDownloadProgress | null;
  downloadedUpdate: DownloadedUpdateInfo | null;
  installing: boolean;
  error: string | null;
  onStartDownload: () => void;
  onCancelDownload: () => void;
  onInstallUpdate: (silent: boolean) => void;
  onIgnoreVersion: (version: string) => void;
  onOpenReleasePage: (url: string) => void;
  onClose: () => void;
}

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || bytes < 0) return "未知大小";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  }
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function formatPublishedDate(iso: string | null | undefined): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  });
}

export const UpdateModal: React.FC<UpdateModalProps> = ({
  open,
  updateCheck,
  downloading,
  downloadProgress,
  downloadedUpdate,
  installing,
  error,
  onStartDownload,
  onCancelDownload,
  onInstallUpdate,
  onIgnoreVersion,
  onOpenReleasePage,
  onClose,
}) => {
  if (!open || !updateCheck) return null;

  const isDownloadedForThisVersion =
    downloadedUpdate !== null &&
    downloadedUpdate.version === updateCheck.latest_version;
  const hasDownloadableInstaller = Boolean(
    updateCheck.download_url && updateCheck.installer_name
  );
  const percent = downloadProgress?.percent ?? 0;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/45 p-4 backdrop-blur-[2px]"
      role="dialog"
      aria-modal="true"
      aria-label="软件更新"
    >
      <div className="pd-card w-full max-w-lg overflow-hidden shadow-2xl">
        {/* Header */}
        <div className="flex items-start justify-between gap-3 border-b border-slate-100 px-5 py-4 dark:border-white/[0.06]">
          <div className="flex items-center gap-3">
            <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-2xl bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400">
              <Sparkles className="h-5 w-5" />
            </div>
            <div>
              <div className="flex flex-wrap items-center gap-2">
                <h2 className="text-sm font-bold text-slate-900 dark:text-slate-100">
                  发现 PrismDesk 新版本
                </h2>
                {updateCheck.is_prerelease && (
                  <span className="rounded-full bg-amber-100 px-2 py-0.5 text-[10px] font-semibold text-amber-700 dark:bg-amber-500/20 dark:text-amber-300">
                    预发布版
                  </span>
                )}
              </div>
              <div className="tabular-metric mt-1 flex items-center gap-1.5 font-mono text-xs text-slate-500 dark:text-slate-400">
                <span>v{updateCheck.current_version}</span>
                <ArrowRight className="h-3 w-3 text-slate-400" />
                <span className="font-semibold text-blue-600 dark:text-blue-400">
                  v{updateCheck.latest_version}
                </span>
                {updateCheck.file_size ? (
                  <span className="text-slate-400">
                    · {formatBytes(updateCheck.file_size)}
                  </span>
                ) : null}
              </div>
            </div>
          </div>

          <button
            type="button"
            onClick={onClose}
            aria-label="关闭更新弹窗"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Body */}
        <div className="space-y-4 px-5 py-4">
          {/* Meta row */}
          <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-slate-500 dark:text-slate-400">
            <div className="flex flex-wrap items-center gap-2">
              {updateCheck.published_at && (
                <span>发布时间：{formatPublishedDate(updateCheck.published_at)}</span>
              )}
              {updateCheck.installer_name && (
                <span className="tabular-metric rounded bg-slate-100 px-1.5 py-0.5 font-mono text-[10px] text-slate-600 dark:bg-white/[0.06] dark:text-slate-300">
                  {updateCheck.installer_name}
                </span>
              )}
            </div>
            {updateCheck.expected_sha256 && (
              <span className="inline-flex items-center gap-1 text-emerald-600 dark:text-emerald-400">
                <ShieldCheck className="h-3.5 w-3.5" />
                <span>支持 SHA-256 校验</span>
              </span>
            )}
          </div>

          {/* Release Notes */}
          <div className="rounded-xl border border-slate-200/80 bg-slate-50/80 p-3.5 dark:border-white/[0.07] dark:bg-[#11141C]">
            <div className="mb-1.5 text-[11px] font-semibold text-slate-700 dark:text-slate-200">
              更新说明
            </div>
            <div className="max-h-48 overflow-y-auto whitespace-pre-wrap break-words text-xs leading-relaxed text-slate-600 dark:text-slate-300">
              {updateCheck.release_notes.trim()
                ? updateCheck.release_notes.trim()
                : "该版本未附带详细更新日志，可点击下方按钮在 GitHub Release 页面查看完整变更记录。"}
            </div>
          </div>

          {/* Download Progress */}
          {downloading && (
            <div className="space-y-2 rounded-xl border border-blue-200/80 bg-blue-50/60 p-3.5 dark:border-blue-500/25 dark:bg-blue-500/10">
              <div className="flex items-center justify-between text-xs">
                <span className="inline-flex items-center gap-1.5 font-medium text-blue-700 dark:text-blue-300">
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  <span>
                    {downloadProgress?.stage === "verifying"
                      ? "正在校验安装包 SHA-256 完整性…"
                      : "正在下载 PrismDesk 更新包…"}
                  </span>
                </span>
                <span className="tabular-metric font-mono text-[11px] font-semibold text-blue-700 dark:text-blue-300">
                  {downloadProgress?.percent !== null &&
                  downloadProgress?.percent !== undefined
                    ? `${percent.toFixed(0)}%`
                    : formatBytes(downloadProgress?.downloaded_bytes ?? 0)}
                </span>
              </div>

              <div className="h-2 w-full overflow-hidden rounded-full bg-blue-100 dark:bg-blue-950/60">
                <div
                  className="h-full rounded-full bg-blue-600 transition-all duration-150 dark:bg-blue-400"
                  style={{ width: `${Math.min(100, Math.max(4, percent))}%` }}
                />
              </div>

              <div className="tabular-metric flex items-center justify-between text-[11px] text-blue-700/80 dark:text-blue-300/80">
                <span>
                  {formatBytes(downloadProgress?.downloaded_bytes ?? 0)}
                  {downloadProgress?.total_bytes
                    ? ` / ${formatBytes(downloadProgress.total_bytes)}`
                    : ""}
                </span>
                <span>
                  {downloadProgress && downloadProgress.speed_bps > 0
                    ? `${formatBytes(downloadProgress.speed_bps)}/s`
                    : ""}
                </span>
              </div>
            </div>
          )}

          {/* Downloaded & Verified Ready Box */}
          {isDownloadedForThisVersion && !downloading && (
            <div className="flex items-start gap-2.5 rounded-xl border border-emerald-200 bg-emerald-50/80 p-3.5 text-xs dark:border-emerald-500/25 dark:bg-emerald-500/10">
              <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0 text-emerald-600 dark:text-emerald-400" />
              <div className="min-w-0 space-y-1">
                <div className="font-semibold text-emerald-900 dark:text-emerald-200">
                  更新包已就绪（{formatBytes(downloadedUpdate.file_size)}）
                  {downloadedUpdate.reused_cached ? " · 复用本地已校验缓存" : ""}
                </div>
                <p className="text-[11px] leading-relaxed text-emerald-800/85 dark:text-emerald-300/85">
                  {downloadedUpdate.sha256_verified
                    ? "SHA-256 完整性校验已通过。"
                    : "安装包下载完成。"}{" "}
                  点击安装后将请求 Windows 管理员权限，自动更新主程序与后台服务并重新启动 PrismDesk（保留您的配对记录与隐私策略）。
                </p>
              </div>
            </div>
          )}

          {/* Error Box */}
          {error && (
            <div className="flex items-start gap-2 rounded-xl border border-rose-200 bg-rose-50/90 p-3 text-xs text-rose-700 dark:border-rose-500/30 dark:bg-rose-500/10 dark:text-rose-200">
              <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-rose-500" />
              <span className="break-words leading-relaxed">{error}</span>
            </div>
          )}
        </div>

        {/* Footer Actions */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-slate-100 bg-slate-50/70 px-5 py-3.5 dark:border-white/[0.06] dark:bg-[#13161E]">
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => onOpenReleasePage(updateCheck.release_url)}
              className="inline-flex items-center gap-1 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-600 transition hover:bg-slate-200/60 hover:text-slate-900 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-100"
            >
              <ExternalLink className="h-3.5 w-3.5" />
              <span>Release 页面</span>
            </button>
            {!downloading && !installing && (
              <button
                type="button"
                onClick={() => {
                  onIgnoreVersion(updateCheck.latest_version);
                  onClose();
                }}
                className="rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-500 transition hover:bg-slate-200/60 hover:text-slate-800 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
              >
                忽略此版本
              </button>
            )}
          </div>

          <div className="flex items-center gap-2">
            {downloading ? (
              <button
                type="button"
                onClick={onCancelDownload}
                className="inline-flex items-center gap-1.5 rounded-xl border border-slate-200 bg-white px-3.5 py-2 text-xs font-semibold text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
              >
                <X className="h-3.5 w-3.5" />
                <span>取消下载</span>
              </button>
            ) : isDownloadedForThisVersion ? (
              <>
                <button
                  type="button"
                  disabled={installing}
                  onClick={() => onInstallUpdate(false)}
                  className="inline-flex items-center gap-1.5 rounded-xl border border-slate-200 bg-white px-3 py-2 text-xs font-medium text-slate-700 transition hover:bg-slate-50 disabled:opacity-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
                >
                  <span>向导安装</span>
                </button>
                <button
                  type="button"
                  disabled={installing}
                  onClick={() => onInstallUpdate(true)}
                  className="inline-flex items-center gap-1.5 rounded-xl bg-blue-600 px-4 py-2 text-xs font-semibold text-white transition hover:bg-blue-700 disabled:opacity-55"
                >
                  {installing ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <RefreshCw className="h-3.5 w-3.5" />
                  )}
                  <span>{installing ? "正在启动更新…" : "立即重启并安装"}</span>
                </button>
              </>
            ) : hasDownloadableInstaller ? (
              <button
                type="button"
                onClick={onStartDownload}
                className="inline-flex items-center gap-1.5 rounded-xl bg-blue-600 px-4 py-2 text-xs font-semibold text-white transition hover:bg-blue-700"
              >
                <Download className="h-3.5 w-3.5" />
                <span>立即下载更新</span>
              </button>
            ) : (
              <button
                type="button"
                onClick={() => onOpenReleasePage(updateCheck.release_url)}
                className="inline-flex items-center gap-1.5 rounded-xl bg-blue-600 px-4 py-2 text-xs font-semibold text-white transition hover:bg-blue-700"
              >
                <ExternalLink className="h-3.5 w-3.5" />
                <span>前往下载</span>
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};
