import React, { useEffect, useState } from "react";
import {
  AlertTriangle,
  Loader2,
  Lock,
  Power,
  RotateCcw,
  X,
} from "lucide-react";
import type { RemotePowerActionType } from "../types/prismdesk";

export type SelectablePowerAction = Exclude<
  RemotePowerActionType,
  "cancel_shutdown"
>;

export interface RemotePowerTarget {
  hostIp: string;
  hostName: string;
  initialAction?: SelectablePowerAction;
}

interface RemotePowerModalProps {
  target: RemotePowerTarget | null;
  submitting: boolean;
  onConfirm: (
    hostIp: string,
    hostName: string,
    action: SelectablePowerAction
  ) => Promise<void>;
  onClose: () => void;
}

const POWER_OPTIONS: {
  id: SelectablePowerAction;
  title: string;
  subtitle: string;
  badge: string;
  icon: React.ComponentType<{ className?: string }>;
  warning: string | null;
  confirmLabel: string;
  accentActive: string;
  iconActive: string;
  buttonClass: string;
}[] = [
  {
    id: "shutdown",
    title: "远程关机",
    subtitle: "关闭远端电源",
    badge: "5 秒后",
    icon: Power,
    warning: "下发后 5 秒内可撤销；关机后需物理或 WOL 唤醒",
    confirmLabel: "确认关机",
    accentActive:
      "border-rose-500/60 bg-rose-500/[0.06] dark:border-rose-500/50 dark:bg-rose-500/[0.08]",
    iconActive: "text-rose-600 dark:text-rose-400",
    buttonClass:
      "bg-rose-600 text-white hover:bg-rose-700 dark:bg-rose-600 dark:hover:bg-rose-500",
  },
  {
    id: "reboot",
    title: "远程重启",
    subtitle: "重启远端系统",
    badge: "5 秒后",
    icon: RotateCcw,
    warning: "重启期间会话将断开，5 秒内可撤销",
    confirmLabel: "确认重启",
    accentActive:
      "border-amber-500/60 bg-amber-500/[0.06] dark:border-amber-500/50 dark:bg-amber-500/[0.08]",
    iconActive: "text-amber-600 dark:text-amber-400",
    buttonClass:
      "bg-amber-600 text-white hover:bg-amber-700 dark:bg-amber-500 dark:text-slate-950 dark:hover:bg-amber-400",
  },
  {
    id: "lock",
    title: "锁定屏幕",
    subtitle: "立即锁定屏幕",
    badge: "立即",
    icon: Lock,
    warning: null,
    confirmLabel: "立即锁屏",
    accentActive:
      "border-blue-600 bg-blue-50/70 dark:border-blue-500 dark:bg-blue-500/[0.12]",
    iconActive: "text-blue-600 dark:text-blue-400",
    buttonClass:
      "bg-blue-600 text-white hover:bg-blue-700 dark:bg-blue-500 dark:hover:bg-blue-400",
  },
];

export const RemotePowerModal: React.FC<RemotePowerModalProps> = ({
  target,
  submitting,
  onConfirm,
  onClose,
}) => {
  const [selected, setSelected] = useState<SelectablePowerAction>("shutdown");

  useEffect(() => {
    if (target) {
      setSelected(target.initialAction ?? "shutdown");
    }
  }, [target]);

  useEffect(() => {
    if (!target) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !submitting) {
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [target, submitting, onClose]);

  if (!target) return null;

  const activeOption =
    POWER_OPTIONS.find((opt) => opt.id === selected) ?? POWER_OPTIONS[0];

  const handleSubmit = async () => {
    await onConfirm(target.hostIp, target.hostName, selected);
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/40 p-4 backdrop-blur-[2px] dark:bg-black/65"
      onClick={() => {
        if (!submitting) onClose();
      }}
      role="dialog"
      aria-modal="true"
      aria-labelledby="remote-power-modal-title"
    >
      <div
        className="w-full max-w-[420px] overflow-hidden rounded-xl border border-slate-900/[0.07] bg-white shadow-modal dark:border-white/[0.07] dark:bg-[#161922]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-slate-900/[0.07] px-5 py-4 dark:border-white/[0.07]">
          <div className="min-w-0">
            <h2
              id="remote-power-modal-title"
              className="text-[14px] font-semibold text-slate-900 dark:text-slate-100"
            >
              远端电源
            </h2>
            <p className="tabular-metric mt-0.5 truncate font-mono text-[11px] text-slate-400 dark:text-slate-500">
              {target.hostName} · {target.hostIp}
            </p>
          </div>

          <button
            type="button"
            disabled={submitting}
            onClick={onClose}
            aria-label="关闭远端电源管理"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-900/[0.04] hover:text-slate-700 disabled:opacity-40 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Body */}
        <div className="space-y-3.5 p-5">
          <div className="space-y-2">
            {POWER_OPTIONS.map((option) => {
              const Icon = option.icon;
              const isSelected = selected === option.id;
              return (
                <button
                  key={option.id}
                  type="button"
                  disabled={submitting}
                  onClick={() => setSelected(option.id)}
                  className={`flex w-full items-center justify-between gap-3 rounded-lg border px-3.5 py-3 text-left transition ${
                    isSelected
                      ? option.accentActive
                      : "border-slate-900/[0.07] bg-transparent hover:border-slate-900/[0.14] hover:bg-slate-900/[0.02] dark:border-white/[0.07] dark:hover:border-white/[0.14] dark:hover:bg-white/[0.03]"
                  }`}
                >
                  <div className="flex items-center gap-3">
                    <Icon
                      className={`h-4 w-4 shrink-0 transition-colors ${
                        isSelected
                          ? option.iconActive
                          : "text-slate-400 dark:text-slate-500"
                      }`}
                    />
                    <div>
                      <div className="text-[13px] font-medium text-slate-900 dark:text-slate-100">
                        {option.title}
                      </div>
                      <div className="mt-0.5 text-[11.5px] text-slate-500 dark:text-slate-400">
                        {option.subtitle}
                      </div>
                    </div>
                  </div>

                  <span className="shrink-0 text-[11px] font-medium text-slate-400 dark:text-slate-500">
                    {option.badge}
                  </span>
                </button>
              );
            })}
          </div>

          {/* Contextual Warning (shutdown / reboot only) */}
          {activeOption.warning && (
            <div
              className={`flex items-center gap-2 rounded-lg px-3 py-2 text-[11.5px] ${
                selected === "shutdown"
                  ? "bg-rose-500/[0.08] text-rose-700 dark:text-rose-300"
                  : "bg-amber-500/[0.08] text-amber-800 dark:text-amber-300"
              }`}
            >
              <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
              <span>{activeOption.warning}</span>
            </div>
          )}
        </div>

        {/* Footer */}
        <div className="flex items-center justify-end gap-2 border-t border-slate-900/[0.07] px-5 py-3.5 dark:border-white/[0.07]">
          <button
            type="button"
            disabled={submitting}
            onClick={onClose}
            className="rounded-lg border border-slate-900/[0.09] bg-white px-3.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 disabled:opacity-50 dark:border-white/[0.1] dark:bg-white/[0.04] dark:text-slate-300 dark:hover:bg-white/[0.08]"
          >
            取消
          </button>
          <button
            type="button"
            disabled={submitting}
            onClick={handleSubmit}
            className={`inline-flex items-center gap-1.5 rounded-lg px-4 py-1.5 text-xs font-medium transition disabled:opacity-60 ${activeOption.buttonClass}`}
          >
            {submitting && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
            <span>{submitting ? "正在下发…" : activeOption.confirmLabel}</span>
          </button>
        </div>
      </div>
    </div>
  );
};
