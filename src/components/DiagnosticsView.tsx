import React, { useEffect, useRef, useState } from "react";
import {
  Activity,
  AlertTriangle,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Copy,
  Cpu,
  Info,
  RefreshCw,
  XCircle,
} from "lucide-react";
import type {
  DiagnosticSeverity,
  HostStreamTelemetrySnapshot,
  PreflightReport,
  StreamTelemetrySnapshot,
} from "../types/prismdesk";

interface DiagnosticsViewProps {
  report: PreflightReport | null;
  sessionTelemetry: StreamTelemetrySnapshot | null;
  hostStreamTelemetry: HostStreamTelemetrySnapshot | null;
  loading: boolean;
  onRefresh: () => void;
  onNotify: (msg: string) => void;
}

function severityMeta(severity: DiagnosticSeverity) {
  switch (severity) {
    case "ok":
      return {
        label: "正常",
        dot: "bg-emerald-500",
        icon: CheckCircle2,
        iconClass: "text-emerald-500",
        textClass: "text-emerald-600 dark:text-emerald-400",
      };
    case "warn":
      return {
        label: "需关注",
        dot: "bg-amber-500",
        icon: AlertTriangle,
        iconClass: "text-amber-500",
        textClass: "text-amber-600 dark:text-amber-400",
      };
    case "error":
      return {
        label: "异常",
        dot: "bg-rose-500",
        icon: XCircle,
        iconClass: "text-rose-500",
        textClass: "text-rose-600 dark:text-rose-400",
      };
    default:
      return {
        label: "提示",
        dot: "bg-blue-500",
        icon: Info,
        iconClass: "text-blue-500",
        textClass: "text-blue-600 dark:text-blue-400",
      };
  }
}

export const DiagnosticsView: React.FC<DiagnosticsViewProps> = ({
  report,
  sessionTelemetry,
  hostStreamTelemetry,
  loading,
  onRefresh,
  onNotify,
}) => {
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [expandedItems, setExpandedItems] = useState<Record<string, boolean>>(
    {}
  );
  const [expandedSnippets, setExpandedSnippets] = useState<
    Record<string, boolean>
  >({});
  const [gpuExpanded, setGpuExpanded] = useState(false);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const handleCopySnippet = async (id: string, snippet: string) => {
    try {
      await navigator.clipboard.writeText(snippet);
      setCopiedId(id);
      onNotify("已复制参考规则到剪贴板");
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedId((curr) => (curr === id ? null : curr));
        copyTimerRef.current = null;
      }, 2000);
    } catch {
      onNotify("剪贴板不可用，请手动选中复制");
    }
  };

  const items = report?.items ?? [];
  const okCount = items.filter(
    (item) => item.severity === "ok" || item.severity === "info"
  ).length;
  const issueCount = items.filter(
    (item) => item.severity === "warn" || item.severity === "error"
  ).length;
  const overallMeta = report ? severityMeta(report.overall) : null;

  const isItemExpanded = (id: string, severity: DiagnosticSeverity) => {
    if (id in expandedItems) return expandedItems[id];
    return severity === "warn" || severity === "error";
  };

  const toggleItem = (id: string, severity: DiagnosticSeverity) => {
    setExpandedItems((prev) => ({
      ...prev,
      [id]: !isItemExpanded(id, severity),
    }));
  };

  const toggleSnippet = (id: string) => {
    setExpandedSnippets((prev) => ({
      ...prev,
      [id]: !prev[id],
    }));
  };

  return (
    <div className="space-y-4">
      {/* Compact Single-Line Status Header */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-2 text-xs">
          {overallMeta ? (
            <>
              <span className={`h-1.5 w-1.5 rounded-full ${overallMeta.dot}`} />
              <span className="tabular-metric font-medium text-slate-700 dark:text-slate-200">
                {okCount} 项正常
                {issueCount > 0 ? ` · ${issueCount} 项需关注` : ""}
              </span>
            </>
          ) : (
            <span className="text-slate-400 dark:text-slate-500">
              {loading ? "正在检测环境…" : "尚未执行检测"}
            </span>
          )}
        </div>

        <button
          type="button"
          onClick={onRefresh}
          disabled={loading}
          className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-slate-900/10 bg-white px-3 text-xs font-medium text-slate-700 transition hover:bg-slate-50 disabled:opacity-55 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200 dark:hover:bg-white/[0.08]"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
          <span>{loading ? "检测中…" : "重新检测"}</span>
        </button>
      </div>

      {/* Live Stream Telemetry (Only shown during active streaming) */}
      {(sessionTelemetry || hostStreamTelemetry) && (
        <div>
          <div className="pd-section-label mb-2 px-0.5">实时串流遥测</div>
          <div className="pd-card space-y-3.5 p-4">
            {sessionTelemetry && (
              <div className="space-y-2.5">
                <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                  <div className="flex items-center gap-1.5 font-medium text-slate-800 dark:text-slate-200">
                    <Activity className="h-3.5 w-3.5 text-slate-400" />
                    <span>
                      {sessionTelemetry.host_name} ({sessionTelemetry.host_ip})
                    </span>
                  </div>
                  <span className="tabular-metric font-mono text-[11px] text-slate-500 dark:text-slate-400">
                    {sessionTelemetry.codec_label} ·{" "}
                    {sessionTelemetry.color_range_full ? "Full" : "Limited"} ·{" "}
                    {sessionTelemetry.hardware_accelerated ? "硬解" : "软解"} ·{" "}
                    {sessionTelemetry.transport_mode === "embedded_tunnel"
                      ? "内置隧道"
                      : "直连"}
                  </span>
                </div>

                <div className="grid grid-cols-2 gap-2 sm:grid-cols-4 lg:grid-cols-7">
                  <TelemetryCell
                    label="帧率"
                    value={`${sessionTelemetry.live_fps.toFixed(1)} fps`}
                  />
                  <TelemetryCell
                    label="RTT"
                    value={`${sessionTelemetry.rtt_ms.toFixed(1)} ms`}
                  />
                  <TelemetryCell
                    label="采集+编码"
                    value={`${sessionTelemetry.host_processing_ms.toFixed(1)} ms`}
                  />
                  <TelemetryCell
                    label="解码/渲染"
                    value={`${sessionTelemetry.decode_ms.toFixed(1)}/${sessionTelemetry.render_ms.toFixed(1)}ms`}
                  />
                  <TelemetryCell
                    label="队列"
                    value={`Q${sessionTelemetry.pending_frames} (${sessionTelemetry.queue_ms.toFixed(1)}ms)`}
                    warn={sessionTelemetry.pending_frames >= 3}
                  />
                  <TelemetryCell
                    label="码率"
                    value={`${(sessionTelemetry.received_bitrate_kbps / 1000).toFixed(1)} Mbps`}
                  />
                  <TelemetryCell
                    label="丢帧/跳过"
                    value={`${sessionTelemetry.frames_dropped}/${sessionTelemetry.frames_skipped_present}`}
                    warn={sessionTelemetry.frames_dropped > 0}
                  />
                </div>
              </div>
            )}

            {hostStreamTelemetry && (
              <div className="space-y-2.5 border-t border-slate-900/[0.06] pt-3 dark:border-white/[0.06]">
                <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                  <span className="font-medium text-slate-800 dark:text-slate-200">
                    本机编码管线
                  </span>
                  <span className="tabular-metric font-mono text-[11px] text-slate-500 dark:text-slate-400">
                    {hostStreamTelemetry.encoder_name || "Hardware MFT"} ·{" "}
                    {hostStreamTelemetry.is_hardware ? "硬编" : "软编"} ·{" "}
                    {hostStreamTelemetry.color_range_full
                      ? "BT.709 Full"
                      : "BT.709 Limited"}
                  </span>
                </div>
                <div className="grid grid-cols-2 gap-2 sm:grid-cols-5">
                  <TelemetryCell
                    label="采集帧率"
                    value={`${hostStreamTelemetry.capture_fps.toFixed(1)} fps`}
                  />
                  <TelemetryCell
                    label="采集耗时"
                    value={`${hostStreamTelemetry.capture_ms.toFixed(1)} ms`}
                  />
                  <TelemetryCell
                    label="编码耗时"
                    value={`${hostStreamTelemetry.encode_ms.toFixed(1)} ms`}
                  />
                  <TelemetryCell
                    label="目标码率"
                    value={`${(hostStreamTelemetry.bitrate_kbps / 1000).toFixed(1)} Mbps`}
                  />
                  <TelemetryCell
                    label="丢帧/IDR"
                    value={`${hostStreamTelemetry.frames_dropped}/${hostStreamTelemetry.idr_requests}`}
                    warn={hostStreamTelemetry.frames_dropped > 0}
                  />
                </div>
              </div>
            )}
          </div>
        </div>
      )}

      {/* Legacy Port Conflict Advisory */}
      {report?.legacy_port_conflict && (
        <div className="flex items-start gap-2.5 rounded-xl border border-amber-500/25 bg-amber-500/[0.07] px-3.5 py-2.5 text-xs text-amber-800 dark:text-amber-200">
          <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-500" />
          <span>
            检测到旧版串流服务占用默认端口（47984 / 47989），建议停用旧版服务或调整监听端口。
          </span>
        </div>
      )}

      {/* Unified Diagnostic Checklist Card */}
      {!report ? (
        <div className="pd-card flex items-center justify-center gap-2 py-14 text-xs text-slate-400">
          <RefreshCw className="h-4 w-4 animate-spin text-blue-500" />
          <span>正在检测本机环境…</span>
        </div>
      ) : (
        <div className="pd-card divide-y divide-slate-900/[0.06] overflow-hidden dark:divide-white/[0.06]">
          {items.map((item) => {
            const meta = severityMeta(item.severity);
            const StatusIcon = meta.icon;
            const expanded = isItemExpanded(item.id, item.severity);
            const snippetOpen = Boolean(expandedSnippets[item.id]);

            return (
              <div key={item.id} className="px-4 py-3">
                <button
                  type="button"
                  onClick={() => toggleItem(item.id, item.severity)}
                  className="flex w-full items-center justify-between gap-3 text-left"
                >
                  <div className="flex min-w-0 items-center gap-2.5">
                    <StatusIcon
                      className={`h-4 w-4 shrink-0 ${meta.iconClass}`}
                    />
                    <span className="truncate text-[13px] font-medium text-slate-900 dark:text-slate-100">
                      {item.title}
                    </span>
                  </div>

                  <div className="flex min-w-0 shrink-0 items-center gap-2">
                    {!expanded && (
                      <span className="hidden max-w-[260px] truncate text-xs text-slate-400 sm:inline dark:text-slate-500">
                        {item.summary}
                      </span>
                    )}
                    {expanded ? (
                      <ChevronDown className="h-3.5 w-3.5 shrink-0 text-slate-400" />
                    ) : (
                      <ChevronRight className="h-3.5 w-3.5 shrink-0 text-slate-400" />
                    )}
                  </div>
                </button>

                {expanded && (
                  <div className="mt-2 space-y-2.5 pl-[26px]">
                    <p className="text-xs font-medium text-slate-700 dark:text-slate-300">
                      {item.summary}
                    </p>
                    {item.detail && (
                      <p className="text-[11.5px] leading-relaxed text-slate-500 dark:text-slate-400">
                        {item.detail}
                      </p>
                    )}

                    {/* Collapsed-by-default Read-Only Reference Snippet Bar */}
                    {item.copyable_snippet && (
                      <div className="overflow-hidden rounded-lg bg-slate-900/[0.03] dark:bg-white/[0.035]">
                        <div className="flex items-center justify-between gap-2 px-3 py-2">
                          <span className="text-[11.5px] font-medium text-slate-600 dark:text-slate-300">
                            参考规则（只读）
                          </span>
                          <div className="flex items-center gap-1.5">
                            <button
                              type="button"
                              onClick={() => toggleSnippet(item.id)}
                              className="inline-flex h-6 items-center gap-1 rounded-md px-2 text-[11px] font-medium text-slate-500 transition hover:bg-slate-900/[0.05] hover:text-slate-800 dark:text-slate-400 dark:hover:bg-white/[0.07] dark:hover:text-slate-200"
                            >
                              <span>{snippetOpen ? "收起" : "查看"}</span>
                              {snippetOpen ? (
                                <ChevronDown className="h-3 w-3" />
                              ) : (
                                <ChevronRight className="h-3 w-3" />
                              )}
                            </button>
                            <button
                              type="button"
                              onClick={() =>
                                handleCopySnippet(
                                  item.id,
                                  item.copyable_snippet!
                                )
                              }
                              className="inline-flex h-6 items-center gap-1 rounded-md bg-white px-2 text-[11px] font-medium text-blue-600 shadow-[0_1px_2px_rgba(15,23,42,0.05)] transition hover:bg-blue-50 dark:bg-blue-500/15 dark:text-blue-300 dark:shadow-none dark:hover:bg-blue-500/25"
                            >
                              {copiedId === item.id ? (
                                <>
                                  <Check className="h-3 w-3 text-emerald-500" />
                                  <span>已复制</span>
                                </>
                              ) : (
                                <>
                                  <Copy className="h-3 w-3" />
                                  <span>复制</span>
                                </>
                              )}
                            </button>
                          </div>
                        </div>

                        {snippetOpen && (
                          <pre className="tabular-metric max-h-60 overflow-auto border-t border-slate-900/[0.06] p-3 font-mono text-[11px] leading-relaxed text-slate-700 dark:border-white/[0.06] dark:text-slate-300">
                            {item.copyable_snippet}
                          </pre>
                        )}
                      </div>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}

      {/* Collapsible GPU Hardware Capability Disclosure (Collapsed by default) */}
      {report && report.gpu_encoders.length > 0 && (
        <div className="pd-card overflow-hidden">
          <button
            type="button"
            onClick={() => setGpuExpanded((v) => !v)}
            className="flex w-full items-center justify-between px-4 py-3 text-left transition hover:bg-slate-900/[0.02] dark:hover:bg-white/[0.02]"
          >
            <div className="flex items-center gap-2.5">
              <Cpu className="h-4 w-4 text-slate-400" />
              <span className="text-[13px] font-medium text-slate-800 dark:text-slate-200">
                GPU 硬件编解码 ({report.gpu_encoders.length})
              </span>
            </div>
            {gpuExpanded ? (
              <ChevronDown className="h-3.5 w-3.5 text-slate-400" />
            ) : (
              <ChevronRight className="h-3.5 w-3.5 text-slate-400" />
            )}
          </button>

          {gpuExpanded && (
            <div className="divide-y divide-slate-900/[0.06] border-t border-slate-900/[0.06] dark:divide-white/[0.06] dark:border-white/[0.06]">
              {report.gpu_encoders.map((gpu) => (
                <div
                  key={`${gpu.vendor}-${gpu.name}`}
                  className="space-y-2 px-4 py-3"
                >
                  <div className="flex flex-wrap items-baseline justify-between gap-2">
                    <span className="text-[13px] font-medium text-slate-900 dark:text-slate-100">
                      {gpu.name}
                    </span>
                    <span className="text-[11px] text-slate-400 dark:text-slate-500">
                      {gpu.vendor}
                    </span>
                  </div>

                  <div className="flex flex-wrap items-center gap-3 text-[11px]">
                    <CapabilityFlag label="HEVC 8-bit" supported={gpu.hevc_8bit} />
                    <CapabilityFlag
                      label="HDR Main10"
                      supported={gpu.hevc_10bit_hdr}
                    />
                    <CapabilityFlag label="YUV 4:4:4" supported={gpu.hevc_444} />
                    <CapabilityFlag label="AV1 硬编" supported={gpu.av1_encode} />
                  </div>

                  {gpu.notes && (
                    <p className="text-[11px] text-slate-500 dark:text-slate-400">
                      {gpu.notes}
                    </p>
                  )}
                </div>
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
};

const TelemetryCell: React.FC<{
  label: string;
  value: string;
  warn?: boolean;
}> = ({ label, value, warn = false }) => (
  <div className="pd-inset px-2.5 py-2">
    <div className="text-[10px] text-slate-400 dark:text-slate-500">{label}</div>
    <div
      className={`tabular-metric mt-0.5 truncate font-mono text-[11.5px] font-semibold ${
        warn
          ? "text-amber-600 dark:text-amber-400"
          : "text-slate-800 dark:text-slate-100"
      }`}
    >
      {value}
    </div>
  </div>
);

const CapabilityFlag: React.FC<{ label: string; supported: boolean }> = ({
  label,
  supported,
}) => (
  <span
    className={`tabular-metric inline-flex items-center gap-1.5 ${
      supported
        ? "text-slate-700 dark:text-slate-200"
        : "text-slate-400 line-through opacity-60 dark:text-slate-500"
    }`}
  >
    <span
      className={`h-1.5 w-1.5 rounded-full ${
        supported ? "bg-emerald-500" : "bg-slate-300 dark:bg-slate-600"
      }`}
    />
    <span>{label}</span>
  </span>
);
