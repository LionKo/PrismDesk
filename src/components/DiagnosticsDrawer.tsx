import React, { useEffect, useState } from "react";
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Copy,
  Cpu,
  Info,
  RefreshCw,
  ShieldCheck,
  X,
  XCircle,
} from "lucide-react";
import type {
  DiagnosticCategory,
  DiagnosticSeverity,
  PreflightReport,
} from "../types/prismdesk";

interface DiagnosticsDrawerProps {
  open: boolean;
  report: PreflightReport | null;
  focusCategory: DiagnosticCategory | null;
  loading: boolean;
  onRefresh: () => void;
  onClose: () => void;
  onNotify: (msg: string) => void;
}

function severityMeta(severity: DiagnosticSeverity) {
  switch (severity) {
    case "ok":
      return {
        label: "正常",
        badge: "border-emerald-500/30 bg-emerald-500/10 text-emerald-300",
        icon: CheckCircle2,
        iconClass: "text-emerald-400",
      };
    case "warn":
      return {
        label: "需关注",
        badge: "border-amber-500/30 bg-amber-500/10 text-amber-300",
        icon: AlertTriangle,
        iconClass: "text-amber-400",
      };
    case "error":
      return {
        label: "异常",
        badge: "border-rose-500/30 bg-rose-500/10 text-rose-300",
        icon: XCircle,
        iconClass: "text-rose-400",
      };
    default:
      return {
        label: "提示",
        badge: "border-cyan-400/30 bg-cyan-400/10 text-cyan-300",
        icon: Info,
        iconClass: "text-cyan-400",
      };
  }
}

const CATEGORY_LABELS: Record<DiagnosticCategory, string> = {
  tailscale: "Tailscale 网络底座",
  clash: "Clash 路由体检 (只读)",
  gpu: "GPU 硬编解码",
  virtual_display: "虚拟屏 VDA",
  host_ipc: "宿主服务 IPC",
  firewall: "流媒体端口防火墙",
};

export const DiagnosticsDrawer: React.FC<DiagnosticsDrawerProps> = ({
  open,
  report,
  focusCategory,
  loading,
  onRefresh,
  onClose,
  onNotify,
}) => {
  const [copiedId, setCopiedId] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  const handleCopySnippet = async (id: string, snippet: string) => {
    try {
      await navigator.clipboard.writeText(snippet);
      setCopiedId(id);
      onNotify("已复制 Clash 只读修复片段到剪贴板");
      setTimeout(() => setCopiedId((curr) => (curr === id ? null : curr)), 2200);
    } catch {
      onNotify("剪贴板不可用，请手动选中片段复制");
    }
  };

  const overallMeta = report ? severityMeta(report.overall) : null;

  return (
    <div
      className="fixed inset-0 z-50 flex justify-end bg-black/65 backdrop-blur-sm"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-labelledby="diagnostics-drawer-title"
    >
      <aside
        className="flex h-full w-full max-w-2xl flex-col border-l border-white/[0.09] bg-[#0E131D] shadow-[-24px_0_64px_-12px_rgba(0,0,0,0.85)]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Drawer Header */}
        <div className="flex items-center justify-between border-b border-white/[0.08] px-6 py-4">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl border border-cyan-400/25 bg-cyan-400/10 text-cyan-300">
              <ShieldCheck className="h-4 w-4" />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h2
                  id="diagnostics-drawer-title"
                  className="text-sm font-semibold text-slate-100"
                >
                  只读环境与链路体检详情
                </h2>
                {overallMeta && (
                  <span
                    className={`rounded-md border px-1.5 py-0.5 text-[10px] font-medium ${overallMeta.badge}`}
                  >
                    总体：{overallMeta.label}
                  </span>
                )}
              </div>
              <p className="text-[11px] text-slate-400">
                保持 100% 只读，绝不自动改写您的 Clash 配置或系统路由
              </p>
            </div>
          </div>

          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={onRefresh}
              disabled={loading}
              className="inline-flex items-center gap-1.5 rounded-lg border border-white/[0.09] bg-[#161C2B] px-2.5 py-1.5 text-xs text-slate-200 transition hover:border-cyan-400/35 hover:text-cyan-200 disabled:opacity-50"
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${loading ? "animate-spin text-cyan-400" : ""}`}
              />
              <span>重新体检</span>
            </button>
            <button
              type="button"
              onClick={onClose}
              aria-label="关闭体检抽屉"
              className="rounded-lg p-1.5 text-slate-400 transition hover:bg-white/[0.06] hover:text-slate-100"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>

        {/* Drawer Body */}
        <div className="flex-1 space-y-5 overflow-y-auto px-6 py-5">
          {/* Read-only Pledge Callout */}
          <div className="flex items-start gap-2.5 rounded-xl border border-cyan-400/20 bg-cyan-400/[0.05] px-4 py-3 text-xs leading-relaxed text-slate-300">
            <Info className="mt-0.5 h-4 w-4 shrink-0 text-cyan-400" />
            <div>
              <span className="font-medium text-cyan-200">
                100% 只读零破坏原则：
              </span>
              体检仅探测路由出口网卡、MagicDNS Fake-IP（
              <span className="tabular-metric text-slate-200">
                198.18.0.0/15
              </span>
              ）、Windows Media Foundation GPU 硬件能力、虚拟显示器 VDA 与本机{" "}
              <span className="tabular-metric text-slate-200">
                PrismDeskHostIPC
              </span>{" "}
              命名管道，绝不静默修改任何 Clash 配置或系统路由策略。
            </div>
          </div>

          {report?.legacy_port_conflict && (
            <div className="flex items-start gap-2.5 rounded-xl border border-amber-500/30 bg-amber-500/[0.07] px-4 py-3 text-xs text-amber-200">
              <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-amber-400" />
              <span>
                检测到本机存在旧版独立串流服务占用默认端口（47984/47989）。如需切换至
                PrismDesk 一体化宿主服务，可先停用旧版服务或调整本机监听端口。
              </span>
            </div>
          )}

          {/* Diagnostic Items */}
          {!report ? (
            <div className="rounded-xl border border-white/[0.08] bg-[#111622]/70 p-8 text-center text-xs text-slate-400">
              正在采集本机只读体检报告...
            </div>
          ) : (
            <div className="space-y-3">
              {report.items.map((item) => {
                const meta = severityMeta(item.severity);
                const StatusIcon = meta.icon;
                const isFocused = focusCategory === item.category;

                return (
                  <div
                    key={item.id}
                    className={`rounded-xl border p-4 transition ${
                      isFocused
                        ? "border-cyan-400/45 bg-[#151D2E] shadow-[0_0_0_1px_rgba(34,211,238,0.18)]"
                        : "border-white/[0.08] bg-[#111622]/80"
                    }`}
                  >
                    <div className="flex items-start justify-between gap-3">
                      <div className="flex items-start gap-2.5">
                        <StatusIcon
                          className={`mt-0.5 h-4 w-4 shrink-0 ${meta.iconClass}`}
                        />
                        <div className="space-y-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="text-xs font-semibold text-slate-100">
                              {item.title}
                            </span>
                            <span className="rounded bg-white/[0.05] px-1.5 py-0.5 text-[10px] text-slate-400">
                              {CATEGORY_LABELS[item.category]}
                            </span>
                          </div>
                          <p className="text-xs text-slate-300">{item.summary}</p>
                        </div>
                      </div>
                      <span
                        className={`shrink-0 rounded-md border px-1.5 py-0.5 text-[10px] font-medium ${meta.badge}`}
                      >
                        {meta.label}
                      </span>
                    </div>

                    <p className="mt-2.5 pl-6 text-[11px] leading-relaxed text-slate-400">
                      {item.detail}
                    </p>

                    {/* Copyable Clash Fix Snippet */}
                    {item.copyable_snippet && (
                      <div className="mt-3 ml-6 overflow-hidden rounded-xl border border-amber-400/25 bg-[#090C12]">
                        <div className="flex items-center justify-between gap-2 border-b border-white/[0.07] bg-amber-500/[0.06] px-3 py-2">
                          <span className="text-[11px] font-medium text-amber-200">
                            可复制修复参考片段 · 保持 100% 只读，绝不自动改写您的 Clash 配置
                          </span>
                          <button
                            type="button"
                            onClick={() =>
                              handleCopySnippet(item.id, item.copyable_snippet!)
                            }
                            className="inline-flex shrink-0 items-center gap-1 rounded-md border border-cyan-400/30 bg-cyan-400/15 px-2 py-1 text-[11px] font-medium text-cyan-200 transition hover:bg-cyan-400/25"
                          >
                            {copiedId === item.id ? (
                              <>
                                <Check className="h-3 w-3 text-emerald-300" />
                                <span>已复制</span>
                              </>
                            ) : (
                              <>
                                <Copy className="h-3 w-3" />
                                <span>一键复制</span>
                              </>
                            )}
                          </button>
                        </div>
                        <pre className="tabular-metric overflow-x-auto p-3 text-[11px] leading-relaxed text-slate-300">
                          {item.copyable_snippet}
                        </pre>
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}

          {/* GPU Hardware Capability Matrix */}
          {report && report.gpu_encoders.length > 0 && (
            <div className="space-y-3 pt-2">
              <div className="flex items-center justify-between">
                <div className="flex items-center gap-2">
                  <Cpu className="h-4 w-4 text-cyan-400" />
                  <h3 className="text-xs font-semibold uppercase tracking-wider text-slate-200">
                    GPU 硬件编解码能力矩阵
                  </h3>
                </div>
                <span className="text-[11px] text-slate-500">
                  Direct3D 11 + Windows Media Foundation 原生硬编解码
                </span>
              </div>

              <div className="space-y-2.5">
                {report.gpu_encoders.map((gpu) => (
                  <div
                    key={`${gpu.vendor}-${gpu.name}`}
                    className="rounded-xl border border-white/[0.08] bg-[#111622]/85 p-4"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div>
                        <div className="text-xs font-semibold text-slate-100">
                          {gpu.name}
                        </div>
                        <div className="text-[11px] text-slate-400">
                          {gpu.vendor}
                        </div>
                      </div>

                      <div className="flex flex-wrap items-center gap-1.5">
                        <CapabilityPill
                          label="HEVC 8-bit"
                          supported={gpu.hevc_8bit}
                        />
                        <CapabilityPill
                          label="Main10 (HDR)"
                          supported={gpu.hevc_10bit_hdr}
                        />
                        <CapabilityPill
                          label="YUV 4:4:4"
                          supported={gpu.hevc_444}
                        />
                        <CapabilityPill
                          label="AV1 硬编"
                          supported={gpu.av1_encode}
                        />
                      </div>
                    </div>

                    <p className="mt-2.5 text-[11px] leading-relaxed text-slate-400">
                      {gpu.notes}
                    </p>
                  </div>
                ))}
              </div>

              <div className="rounded-xl border border-white/[0.07] bg-[#0B0E14]/80 px-3.5 py-2.5 text-[11px] leading-relaxed text-slate-400">
                <span className="font-medium text-slate-300">
                  编解码诚实声明：
                </span>
                默认 SDR 预设诚实使用{" "}
                <span className="tabular-metric text-slate-200">
                  HEVC 8-bit
                </span>
                ，仅开启 HDR 时启用{" "}
                <span className="tabular-metric text-slate-200">
                  HEVC Main10 (10-bit)
                </span>
                ；不支持 AV1 硬编的显卡默认关闭 AV1；不支持 4:4:4 硬解的显卡在接收 4:4:4 流时自动回退 4:2:0。
              </div>
            </div>
          )}
        </div>
      </aside>
    </div>
  );
};

const CapabilityPill: React.FC<{ label: string; supported: boolean }> = ({
  label,
  supported,
}) => (
  <span
    className={`tabular-metric inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[10px] font-medium ${
      supported
        ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-300"
        : "border-white/[0.08] bg-white/[0.03] text-slate-500"
    }`}
  >
    <span
      className={`h-1.5 w-1.5 rounded-full ${
        supported ? "bg-emerald-400" : "bg-slate-600"
      }`}
    />
    {label}
  </span>
);
