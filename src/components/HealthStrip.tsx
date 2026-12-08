import React from "react";
import {
  Activity,
  ChevronRight,
  Cpu,
  MonitorSmartphone,
  Network,
  ServerCog,
  Waypoints,
} from "lucide-react";
import type {
  DiagnosticCategory,
  DiagnosticSeverity,
  PreflightReport,
} from "../types/prismdesk";

interface HealthStripProps {
  report: PreflightReport | null;
  loading: boolean;
  onOpenDiagnostics: (category?: DiagnosticCategory) => void;
}

interface PillConfig {
  category: DiagnosticCategory;
  label: string;
  icon: React.ComponentType<{ className?: string }>;
}

const HEALTH_PILLS: PillConfig[] = [
  { category: "tailscale", label: "Tailscale", icon: Network },
  { category: "clash", label: "Clash 路由体检 (只读)", icon: Waypoints },
  { category: "gpu", label: "GPU 硬编解码", icon: Cpu },
  {
    category: "virtual_display",
    label: "虚拟屏 VDA",
    icon: MonitorSmartphone,
  },
  { category: "host_ipc", label: "宿主服务 IPC", icon: ServerCog },
];

function severityDotClass(severity: DiagnosticSeverity | undefined): string {
  switch (severity) {
    case "ok":
      return "bg-emerald-400 shadow-[0_0_8px_rgba(16,185,129,0.7)]";
    case "warn":
      return "bg-amber-400 shadow-[0_0_8px_rgba(245,158,11,0.7)]";
    case "error":
      return "bg-rose-400 shadow-[0_0_8px_rgba(244,63,94,0.7)]";
    case "info":
      return "bg-cyan-400 shadow-[0_0_8px_rgba(34,211,238,0.65)]";
    default:
      return "bg-slate-500";
  }
}

function severityPillBorder(severity: DiagnosticSeverity | undefined): string {
  switch (severity) {
    case "ok":
      return "border-white/[0.08] hover:border-emerald-400/35";
    case "warn":
      return "border-amber-500/30 bg-amber-500/[0.06] hover:border-amber-400/50";
    case "error":
      return "border-rose-500/30 bg-rose-500/[0.07] hover:border-rose-400/50";
    default:
      return "border-white/[0.08] hover:border-cyan-400/35";
  }
}

function resolveCategorySeverity(
  report: PreflightReport | null,
  category: DiagnosticCategory
): DiagnosticSeverity | undefined {
  if (!report) return undefined;
  const matching = report.items.filter((i) => i.category === category);
  if (matching.length === 0) return undefined;
  if (matching.some((i) => i.severity === "error")) return "error";
  if (matching.some((i) => i.severity === "warn")) return "warn";
  if (matching.some((i) => i.severity === "ok")) return "ok";
  return "info";
}

function formatCheckTime(iso?: string): string {
  if (!iso) return "--:--:--";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "--:--:--";
  return d.toLocaleTimeString("zh-CN", { hour12: false });
}

export const HealthStrip: React.FC<HealthStripProps> = ({
  report,
  loading,
  onOpenDiagnostics,
}) => {
  return (
    <section
      aria-label="只读环境体检条"
      className="obsidian-surface rounded-2xl px-3.5 py-2.5"
    >
      <div className="flex flex-wrap items-center justify-between gap-2.5">
        <div className="flex flex-wrap items-center gap-2">
          <span className="mr-1 inline-flex items-center gap-1.5 text-[11px] font-medium uppercase tracking-wider text-slate-400">
            <Activity className="h-3.5 w-3.5 text-cyan-400" />
            <span>环境体检</span>
          </span>

          {HEALTH_PILLS.map((pill) => {
            const severity = resolveCategorySeverity(report, pill.category);
            const Icon = pill.icon;
            const item = report?.items.find((i) => i.category === pill.category);

            return (
              <button
                key={pill.category}
                type="button"
                onClick={() => onOpenDiagnostics(pill.category)}
                title={item?.summary ?? pill.label}
                className={`group inline-flex items-center gap-2 rounded-lg border bg-[#0B0E14]/65 px-2.5 py-1 text-xs text-slate-200 transition ${severityPillBorder(
                  severity
                )}`}
              >
                <span
                  className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                    loading
                      ? "animate-pulse bg-slate-500"
                      : severityDotClass(severity)
                  }`}
                />
                <Icon className="h-3.5 w-3.5 text-slate-400 transition group-hover:text-cyan-300" />
                <span className="whitespace-nowrap">{pill.label}</span>
              </button>
            );
          })}
        </div>

        <div className="flex items-center gap-3">
          {report && (
            <span className="tabular-metric hidden text-[11px] text-slate-500 xl:inline">
              检查于 {formatCheckTime(report.checked_at)}
            </span>
          )}
          <button
            type="button"
            onClick={() => onOpenDiagnostics()}
            className="inline-flex items-center gap-1 rounded-lg border border-cyan-400/25 bg-cyan-400/[0.08] px-2.5 py-1 text-xs font-medium text-cyan-300 transition hover:border-cyan-400/45 hover:bg-cyan-400/15"
          >
            <span>查看体检详情</span>
            <ChevronRight className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>
    </section>
  );
};
