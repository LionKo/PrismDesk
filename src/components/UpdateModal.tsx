import React, { useEffect } from "react";
import {
  AlertCircle,
  ArrowRight,
  CheckCircle2,
  Download,
  ExternalLink,
  Loader2,
  RefreshCw,
  ShieldCheck,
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
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !downloading && !installing) {
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, downloading, installing, onClose]);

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
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/40 p-4 backdrop-blur-[2px] dark:bg-black/65"
      onClick={() => {
        if (!downloading && !installing) onClose();
      }}
      role="dialog"
      aria-modal="true"
      aria-label="软件更新"
    >
      <div
        className="w-full max-w-lg overflow-hidden rounded-xl border border-slate-900/[0.07] bg-white shadow-modal dark:border-white/[0.07] dark:bg-[#161922]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-start justify-between gap-3 border-b border-slate-900/[0.07] px-5 py-4 dark:border-white/[0.07]">
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-[14px] font-semibold text-slate-900 dark:text-slate-100">
                发现新版本
              </h2>
              {updateCheck.is_prerelease && (
                <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                  预发布
                </span>
              )}
            </div>
            <div className="tabular-metric mt-1 flex flex-wrap items-center gap-1.5 font-mono text-xs text-slate-500 dark:text-slate-400">
              <span>v{updateCheck.current_version}</span>
              <ArrowRight className="h-3 w-3 text-slate-400" />
              <span className="font-semibold text-blue-600 dark:text-blue-400">
                v{updateCheck.latest_version}
              </span>
              {updateCheck.file_size ? (
                <span className="text-slate-400 dark:text-slate-500">
                  · {formatBytes(updateCheck.file_size)}
                </span>
              ) : null}
            </div>
          </div>

          <button
            type="button"
            onClick={onClose}
            aria-label="关闭更新弹窗"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-900/[0.04] hover:text-slate-700 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Body */}
        <div className="space-y-3.5 px-5 py-4">
          {/* Compact Meta Row */}
          {(updateCheck.published_at || updateCheck.expected_sha256) && (
            <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-slate-400 dark:text-slate-500">
              <span className="tabular-metric">
                {updateCheck.published_at
                  ? formatPublishedDate(updateCheck.published_at)
                  : ""}
              </span>
              {updateCheck.expected_sha256 && (
                <span className="inline-flex items-center gap-1 text-emerald-600 dark:text-emerald-400">
                  <ShieldCheck className="h-3.5 w-3.5" />
                  <span>SHA-256 校验</span>
                </span>
              )}
            </div>
          )}

          {/* Release Notes — borderless soft inset */}
          <div className="pd-inset p-3.5">
            <div className="pd-section-label mb-1.5">更新内容</div>
            <div className="max-h-48 overflow-y-auto whitespace-pre-wrap break-words text-xs leading-relaxed text-slate-600 dark:text-slate-300">
              {updateCheck.release_notes.trim()
                ? updateCheck.release_notes.trim()
                : "暂无详细更新说明，可前往 Release 页面查看。"}
            </div>
          </div>

          {/* Download Progress */}
          {downloading && (
            <div className="pd-inset space-y-2 p-3.5">
              <div className="flex items-center justify-between text-xs">
                <span className="inline-flex items-center gap-1.5 font-medium text-slate-800 dark:text-slate-200">
                  <Loader2 className="h-3.5 w-3.5 animate-spin text-blue-600 dark:text-blue-400" />
                  <span>
                    {downloadProgress?.stage === "verifying"
                      ? "正在校验 SHA-256…"
                      : "正在下载更新包…"}
                  </span>
                </span>
                <span className="tabular-metric font-mono text-[11px] font-semibold text-blue-600 dark:text-blue-400">
                  {downloadProgress?.percent !== null &&
                  downloadProgress?.percent !== undefined
                    ? `${percent.toFixed(0)}%`
                    : formatBytes(downloadProgress?.downloaded_bytes ?? 0)}
                </span>
              </div>

              <div className="h-1.5 w-full overflow-hidden rounded-full bg-slate-200 dark:bg-white/[0.08]">
                <div
                  className="h-full rounded-full bg-blue-600 transition-all duration-150 dark:bg-blue-500"
                  style={{ width: `${Math.min(100, Math.max(4, percent))}%` }}
                />
              </div>

              <div className="tabular-metric flex items-center justify-between font-mono text-[11px] text-slate-500 dark:text-slate-400">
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
            <div className="flex items-start gap-2.5 rounded-lg bg-emerald-500/[0.08] px-3.5 py-3 text-xs">
              <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0 text-emerald-600 dark:text-emerald-400" />
              <div className="min-w-0 space-y-0.5">
                <div className="font-medium text-emerald-900 dark:text-emerald-200">
                  更新包已就绪（{formatBytes(downloadedUpdate.file_size)}）
                  {downloadedUpdate.reused_cached ? " · 本地缓存" : ""}
                </div>
                <p className="text-[11.5px] text-emerald-800/80 dark:text-emerald-300/80">
                  {downloadedUpdate.sha256_verified
                    ? "校验通过，将自动更新并重启（保留现有配置）"
                    : "下载完成，将自动更新并重启（保留现有配置）"}
                </p>
              </div>
            </div>
          )}

          {/* Error Box */}
          {error && (
            <div className="flex items-start gap-2 rounded-lg bg-rose-500/[0.08] p-3 text-xs text-rose-700 dark:text-rose-300">
              <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-rose-500" />
              <span className="break-words leading-relaxed">{error}</span>
            </div>
          )}
        </div>

        {/* Footer Actions */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-slate-900/[0.07] px-5 py-3.5 dark:border-white/[0.07]">
          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() => onOpenReleasePage(updateCheck.release_url)}
              className="inline-flex items-center gap-1 rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-500 transition hover:bg-slate-900/[0.04] hover:text-slate-800 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
            >
              <ExternalLink className="h-3.5 w-3.5" />
              <span>Release</span>
            </button>
            {!downloading && !installing && (
              <button
                type="button"
                onClick={() => {
                  onIgnoreVersion(updateCheck.latest_version);
                  onClose();
                }}
                className="rounded-lg px-2.5 py-1.5 text-xs font-medium text-slate-500 transition hover:bg-slate-900/[0.04] hover:text-slate-800 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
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
                className="inline-flex items-center gap-1.5 rounded-lg border border-slate-900/[0.09] bg-white px-3.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-white/[0.04] dark:text-slate-200 dark:hover:bg-white/[0.08]"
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
                  className="inline-flex items-center gap-1.5 rounded-lg border border-slate-900/[0.09] bg-white px-3 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 disabled:opacity-50 dark:border-white/[0.1] dark:bg-white/[0.04] dark:text-slate-200 dark:hover:bg-white/[0.08]"
                >
                  <span>向导安装</span>
                </button>
                <button
                  type="button"
                  disabled={installing}
                  onClick={() => onInstallUpdate(true)}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3.5 py-1.5 text-xs font-medium text-white transition hover:bg-blue-700 disabled:opacity-55 dark:bg-blue-500 dark:hover:bg-blue-400"
                >
                  {installing ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <RefreshCw className="h-3.5 w-3.5" />
                  )}
                  <span>{installing ? "正在启动…" : "重启并安装"}</span>
                </button>
              </>
            ) : hasDownloadableInstaller ? (
              <button
                type="button"
                onClick={onStartDownload}
                className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-4 py-1.5 text-xs font-medium text-white transition hover:bg-blue-700 dark:bg-blue-500 dark:hover:bg-blue-400"
              >
                <Download className="h-3.5 w-3.5" />
                <span>下载更新</span>
              </button>
            ) : (
              <button
                type="button"
                onClick={() => onOpenReleasePage(updateCheck.release_url)}
                className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-4 py-1.5 text-xs font-medium text-white transition hover:bg-blue-700 dark:bg-blue-500 dark:hover:bg-blue-400"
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
