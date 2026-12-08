import React, { useEffect, useRef, useState } from "react";
import {
  Activity,
  AlertTriangle,
  Check,
  CheckCircle2,
  Copy,
  Cpu,
  Info,
  RefreshCw,
  ShieldCheck,
  XCircle,
} from "lucide-react";
import type {
  DiagnosticCategory,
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

function severityStyle(severity: DiagnosticSeverity) {
  switch (severity) {
    case "ok":
      return {
        label: "正常",
        badge:
          "bg-emerald-50 text-emerald-700 border-emerald-200 dark:bg-emerald-500/15 dark:text-emerald-400 dark:border-emerald-500/25",
        icon: CheckCircle2,
        iconClass: "text-emerald-500",
      };
    case "warn":
      return {
        label: "需关注",
        badge:
          "bg-amber-50 text-amber-700 border-amber-200 dark:bg-amber-500/15 dark:text-amber-400 dark:border-amber-500/25",
        icon: AlertTriangle,
        iconClass: "text-amber-500",
      };
    case "error":
      return {
        label: "异常",
        badge:
          "bg-rose-50 text-rose-700 border-rose-200 dark:bg-rose-500/15 dark:text-rose-400 dark:border-rose-500/25",
        icon: XCircle,
        iconClass: "text-rose-500",
      };
    default:
      return {
        label: "提示",
        badge:
          "bg-blue-50 text-blue-700 border-blue-200 dark:bg-blue-500/15 dark:text-blue-400 dark:border-blue-500/25",
        icon: Info,
        iconClass: "text-blue-500",
      };
  }
}

const CATEGORY_LABELS: Record<DiagnosticCategory, string> = {
  tailscale: "Tailscale 网络",
  clash: "Clash 代理路由",
  gpu: "GPU 硬编解码",
  virtual_display: "虚拟显示器",
  host_ipc: "宿主服务通道",
  firewall: "防火墙端口",
};

export const DiagnosticsView: React.FC<DiagnosticsViewProps> = ({
  report,
  sessionTelemetry,
  hostStreamTelemetry,
  loading,
  onRefresh,
  onNotify,
}) => {
  const [copiedId, setCopiedId] = useState<string | null>(null);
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
      onNotify("已复制 Clash 只读参考规则到剪贴板");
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

  const overallMeta = report ? severityStyle(report.overall) : null;

  return (
    <div className="space-y-5">
      {/* Page Header */}
      <div className="flex flex-wrap items-end justify-between gap-4">
        <div>
          <div className="flex items-center gap-2.5">
            <h1 className="text-[22px] font-bold tracking-tight text-slate-900 dark:text-slate-100">
              网络体检
            </h1>
            {overallMeta && (
              <span
                className={`rounded-full border px-2.5 py-0.5 text-[11px] font-semibold ${overallMeta.badge}`}
              >
                总体：{overallMeta.label}
              </span>
            )}
          </div>
          <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
            100% 只读环境体检，仅探测网络路由、显卡编解码能力与驱动状态，绝不自动改写本地配置
          </p>
        </div>

        <button
          type="button"
          onClick={onRefresh}
          disabled={loading}
          className="inline-flex h-9 items-center gap-1.5 rounded-xl bg-blue-600 px-4 text-xs font-semibold text-white shadow-sm shadow-blue-600/20 transition hover:bg-blue-700 disabled:opacity-55 dark:bg-blue-500 dark:hover:bg-blue-400"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
          <span>{loading ? "正在体检…" : "重新体检"}</span>
        </button>
      </div>

      {/* Overview Summary Strip */}
      {report && (
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
          <SummaryTile
            label="代理路由检测"
            value={report.clash_fake_ip_detected ? "发现 Clash TUN" : "路由清爽"}
            ok={!report.clash_fake_ip_detected}
          />
          <SummaryTile
            label="虚拟显示器"
            value={report.sudovda_status || "OK"}
            ok={report.sudovda_status.toUpperCase().includes("OK")}
          />
          <SummaryTile
            label="宿主服务通道"
            value={report.host_ipc_ready ? "已连接" : "未连接"}
            ok={report.host_ipc_ready}
          />
          <SummaryTile
            label="端口占用状态"
            value={report.legacy_port_conflict ? "存在端口冲突" : "无冲突"}
            ok={!report.legacy_port_conflict}
          />
        </div>
      )}

      {/* Live Stream Telemetry Verification Panel (Client & Host Pipeline Breakdown) */}
      {(sessionTelemetry || hostStreamTelemetry) && (
        <div className="pd-card space-y-4 p-5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <Activity className="h-4 w-4 text-blue-600 dark:text-blue-400" />
              <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                实时串流端到端性能遥测
              </h2>
            </div>
            <span className="text-[11px] text-slate-400 dark:text-slate-500">
              串流窗口按 Ctrl+Alt+Shift+D 可随时开关顶部 HUD
            </span>
          </div>

          {sessionTelemetry && (
            <div className="space-y-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <span className="font-semibold text-slate-700 dark:text-slate-200">
                  控制端接收与渲染 · {sessionTelemetry.host_name} ({sessionTelemetry.host_ip})
                </span>
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="tabular-metric rounded-md bg-blue-50 px-2 py-0.5 text-[10px] font-semibold text-blue-700 dark:bg-blue-500/15 dark:text-blue-300">
                    {sessionTelemetry.codec_label} ·{" "}
                    {sessionTelemetry.color_range_full ? "Full" : "Limited"} · 锐化{" "}
                    {sessionTelemetry.sharpness}%
                  </span>
                  <span className="rounded-md bg-emerald-50 px-2 py-0.5 text-[10px] font-semibold text-emerald-700 dark:bg-emerald-500/15 dark:text-emerald-300">
                    {sessionTelemetry.hardware_accelerated ? "D3D11 硬解" : "软件解码"} ·{" "}
                    {sessionTelemetry.transport_mode === "embedded_tunnel"
                      ? "内置隧道"
                      : "直连"}
                  </span>
                </div>
              </div>

              <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-4 lg:grid-cols-7">
                <TelemetryCell
                  label="实时帧率"
                  value={`${sessionTelemetry.live_fps.toFixed(1)} fps`}
                />
                <TelemetryCell
                  label="网络 RTT"
                  value={`${sessionTelemetry.rtt_ms.toFixed(1)} ms`}
                />
                <TelemetryCell
                  label="宿主采集+编码"
                  value={`${sessionTelemetry.host_processing_ms.toFixed(1)} ms`}
                />
                <TelemetryCell
                  label="解码 / 渲染"
                  value={`${sessionTelemetry.decode_ms.toFixed(1)} / ${sessionTelemetry.render_ms.toFixed(1)} ms`}
                />
                <TelemetryCell
                  label="队列深度"
                  value={`Q${sessionTelemetry.pending_frames} (${sessionTelemetry.queue_ms.toFixed(1)}ms)`}
                  warn={sessionTelemetry.pending_frames >= 3}
                />
                <TelemetryCell
                  label="实时码率"
                  value={`${(sessionTelemetry.received_bitrate_kbps / 1000).toFixed(1)} Mbps`}
                />
                <TelemetryCell
                  label="丢帧 / 跳过呈现"
                  value={`${sessionTelemetry.frames_dropped} / ${sessionTelemetry.frames_skipped_present}`}
                  warn={sessionTelemetry.frames_dropped > 0}
                />
              </div>
            </div>
          )}

          {hostStreamTelemetry && (
            <div className="space-y-2.5 border-t border-slate-100 pt-3.5 dark:border-white/[0.06]">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <span className="font-semibold text-slate-700 dark:text-slate-200">
                  本机被控采集与编码管线
                </span>
                <span className="tabular-metric rounded-md bg-slate-100 px-2 py-0.5 text-[10px] font-medium text-slate-600 dark:bg-white/[0.07] dark:text-slate-300">
                  {hostStreamTelemetry.encoder_name || "Hardware MFT"} ·{" "}
                  {hostStreamTelemetry.is_hardware ? "硬编" : "软编"} ·{" "}
                  {hostStreamTelemetry.color_range_full ? "BT.709 Full" : "BT.709 Limited"}
                </span>
              </div>
              <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-5">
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
                  label="编码丢帧 / IDR"
                  value={`${hostStreamTelemetry.frames_dropped} / ${hostStreamTelemetry.idr_requests}`}
                  warn={hostStreamTelemetry.frames_dropped > 0}
                />
              </div>
            </div>
          )}
        </div>
      )}

      {/* Legacy Port Conflict Callout */}
      {report?.legacy_port_conflict && (
        <div className="flex items-start gap-3 rounded-2xl border border-amber-200 bg-amber-50/80 px-4 py-3.5 text-xs leading-relaxed text-amber-900 dark:border-amber-500/25 dark:bg-amber-500/10 dark:text-amber-200">
          <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-amber-500" />
          <span>
            检测到本机存在旧版串流服务占用默认端口（47984 / 47989）。建议停用旧版服务或调整监听端口以启用 PrismDesk 一体化宿主服务。
          </span>
        </div>
      )}

      {/* Diagnostic Checklist */}
      {!report ? (
        <div className="pd-card flex items-center justify-center gap-2 py-16 text-xs text-slate-500">
          <RefreshCw className="h-4 w-4 animate-spin text-blue-500" />
          <span>正在采集本机只读体检报告…</span>
        </div>
      ) : (
        <div className="space-y-3">
          {report.items.map((item) => {
            const meta = severityStyle(item.severity);
            const StatusIcon = meta.icon;
            return (
              <div key={item.id} className="pd-card p-4 sm:p-5">
                <div className="flex items-start justify-between gap-3">
                  <div className="flex items-start gap-3">
                    <StatusIcon
                      className={`mt-0.5 h-4 w-4 shrink-0 ${meta.iconClass}`}
                    />
                    <div>
                      <div className="flex flex-wrap items-center gap-2">
                        <h3 className="text-[13px] font-semibold text-slate-900 dark:text-slate-100">
                          {item.title}
                        </h3>
                        <span className="rounded-md bg-slate-100 px-2 py-0.5 text-[10px] font-medium text-slate-500 dark:bg-white/[0.06] dark:text-slate-400">
                          {CATEGORY_LABELS[item.category]}
                        </span>
                      </div>
                      <p className="mt-1 text-xs font-medium text-slate-700 dark:text-slate-300">
                        {item.summary}
                      </p>
                      <p className="mt-1 text-xs leading-relaxed text-slate-500 dark:text-slate-400">
                        {item.detail}
                      </p>
                    </div>
                  </div>

                  <span
                    className={`shrink-0 rounded-full border px-2.5 py-0.5 text-[11px] font-medium ${meta.badge}`}
                  >
                    {meta.label}
                  </span>
                </div>

                {/* Read-only Copyable Clash Rules Block */}
                {item.copyable_snippet && (
                  <div className="mt-3.5 ml-7 overflow-hidden rounded-xl border border-slate-200 bg-slate-50/90 dark:border-white/[0.08] dark:bg-[#111319]">
                    <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-200/80 bg-slate-100/70 px-3.5 py-2 dark:border-white/[0.06] dark:bg-white/[0.03]">
                      <span className="text-[11px] font-medium text-slate-600 dark:text-slate-300">
                        Clash 只读参考规则（手动复制到配置文件，PrismDesk 绝不自动改写）
                      </span>
                      <button
                        type="button"
                        onClick={() =>
                          handleCopySnippet(item.id, item.copyable_snippet!)
                        }
                        className="inline-flex items-center gap-1.5 rounded-lg border border-blue-200 bg-white px-2.5 py-1 text-[11px] font-semibold text-blue-600 transition hover:bg-blue-50 dark:border-blue-500/30 dark:bg-blue-500/15 dark:text-blue-300 dark:hover:bg-blue-500/25"
                      >
                        {copiedId === item.id ? (
                          <>
                            <Check className="h-3 w-3 text-emerald-500" />
                            <span>已复制</span>
                          </>
                        ) : (
                          <>
                            <Copy className="h-3 w-3" />
                            <span>一键复制规则</span>
                          </>
                        )}
                      </button>
                    </div>
                    <pre className="tabular-metric overflow-x-auto p-3.5 font-mono text-[11px] leading-relaxed text-slate-700 dark:text-slate-300">
                      {item.copyable_snippet}
                    </pre>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}

      {/* GPU Hardware Capability Summary */}
      {report && report.gpu_encoders.length > 0 && (
        <div className="space-y-3 pt-1">
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-2">
              <Cpu className="h-4 w-4 text-blue-600 dark:text-blue-400" />
              <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                GPU 硬件编解码能力
              </h2>
            </div>
            <span className="text-[11px] text-slate-400 dark:text-slate-500">
              按双端硬件自动协商最佳编码格式
            </span>
          </div>

          <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
            {report.gpu_encoders.map((gpu) => (
              <div
                key={`${gpu.vendor}-${gpu.name}`}
                className="pd-card flex flex-col justify-between p-4"
              >
                <div>
                  <div className="text-[13px] font-semibold text-slate-900 dark:text-slate-100">
                    {gpu.name}
                  </div>
                  <div className="mt-0.5 text-[11px] text-slate-500 dark:text-slate-400">
                    {gpu.vendor}
                  </div>
                  <div className="mt-3 flex flex-wrap gap-1.5">
                    <CapabilityBadge label="HEVC 8-bit" supported={gpu.hevc_8bit} />
                    <CapabilityBadge
                      label="HDR Main10"
                      supported={gpu.hevc_10bit_hdr}
                    />
                    <CapabilityBadge label="YUV 4:4:4" supported={gpu.hevc_444} />
                    <CapabilityBadge label="AV1 硬编" supported={gpu.av1_encode} />
                  </div>
                </div>
                <p className="mt-3 text-[11px] leading-relaxed text-slate-500 dark:text-slate-400">
                  {gpu.notes}
                </p>
              </div>
            ))}
          </div>

          <div className="flex items-center gap-2 rounded-xl border border-slate-200/80 bg-white/80 px-4 py-2.5 text-[11px] text-slate-500 dark:border-white/[0.06] dark:bg-[#171A21]/70 dark:text-slate-400">
            <ShieldCheck className="h-3.5 w-3.5 shrink-0 text-emerald-500" />
            <span>
              默认 SDR 使用 HEVC 8-bit，开启 HDR 后自动协商 Main10；跨机不支持 YUV 4:4:4 时自动回退至 4:2:0。
            </span>
          </div>
        </div>
      )}
    </div>
  );
};

const SummaryTile: React.FC<{ label: string; value: string; ok: boolean }> = ({
  label,
  value,
  ok,
}) => (
  <div className="pd-card px-4 py-3.5">
    <div className="text-[11px] text-slate-500 dark:text-slate-400">{label}</div>
    <div className="mt-1.5 flex items-center gap-2">
      <span
        className={`h-2 w-2 rounded-full ${
          ok ? "bg-emerald-500" : "bg-amber-500"
        }`}
      />
      <span className="truncate text-[13px] font-semibold text-slate-900 dark:text-slate-100">
        {value}
      </span>
    </div>
  </div>
);

const TelemetryCell: React.FC<{
  label: string;
  value: string;
  warn?: boolean;
}> = ({ label, value, warn = false }) => (
  <div className="pd-inset px-3 py-2">
    <div className="text-[10px] text-slate-500 dark:text-slate-400">{label}</div>
    <div
      className={`tabular-metric mt-1 truncate font-mono text-xs font-semibold ${
        warn
          ? "text-amber-600 dark:text-amber-400"
          : "text-slate-900 dark:text-slate-100"
      }`}
    >
      {value}
    </div>
  </div>
);

const CapabilityBadge: React.FC<{ label: string; supported: boolean }> = ({
  label,
  supported,
}) => (
  <span
    className={`tabular-metric inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[10px] font-medium ${
      supported
        ? "border-emerald-200 bg-emerald-50 text-emerald-700 dark:border-emerald-500/25 dark:bg-emerald-500/15 dark:text-emerald-400"
        : "border-slate-200 bg-slate-50 text-slate-400 dark:border-white/[0.07] dark:bg-white/[0.03] dark:text-slate-500"
    }`}
  >
    <span
      className={`h-1.5 w-1.5 rounded-full ${
        supported ? "bg-emerald-500" : "bg-slate-300 dark:bg-slate-600"
      }`}
    />
    {label}
  </span>
);
