import React, { useEffect, useState } from "react";
import {
  AlertTriangle,
  Loader2,
  Lock,
  Monitor,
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
  warning: string;
  confirmLabel: string;
  accentActive: string;
  iconActive: string;
  buttonClass: string;
}[] = [
  {
    id: "shutdown",
    title: "远程关机",
    subtitle: "安全关闭远端系统电源",
    badge: "5 秒后执行",
    icon: Power,
    warning:
      "关机后远端设备将离线，需物理开机或通过局域网 WOL 唤醒。下发指令后 5 秒内可随时撤销。",
    confirmLabel: "确认关机 (5秒后)",
    accentActive:
      "border-rose-500 bg-rose-50/70 ring-1 ring-rose-500/20 dark:border-rose-500/70 dark:bg-rose-500/10 dark:ring-rose-500/20",
    iconActive: "bg-rose-100 text-rose-600 dark:bg-rose-500/20 dark:text-rose-400",
    buttonClass:
      "bg-rose-600 text-white hover:bg-rose-700 shadow-sm shadow-rose-600/25 dark:bg-rose-600 dark:hover:bg-rose-500",
  },
  {
    id: "reboot",
    title: "远程重启",
    subtitle: "重新启动远端操作系统",
    badge: "5 秒后执行",
    icon: RotateCcw,
    warning:
      "重启期间当前串流会话将断开；若远端已开启 Tailscale 无人值守服务，启动完成后可重新连接。",
    confirmLabel: "确认重启 (5秒后)",
    accentActive:
      "border-amber-500 bg-amber-50/70 ring-1 ring-amber-500/20 dark:border-amber-500/70 dark:bg-amber-500/10 dark:ring-amber-500/20",
    iconActive:
      "bg-amber-100 text-amber-600 dark:bg-amber-500/20 dark:text-amber-400",
    buttonClass:
      "bg-amber-600 text-white hover:bg-amber-700 shadow-sm shadow-amber-600/25 dark:bg-amber-500 dark:text-slate-950 dark:hover:bg-amber-400",
  },
  {
    id: "lock",
    title: "锁定远端屏幕",
    subtitle: "立即锁屏并保护隐私",
    badge: "立即执行",
    icon: Lock,
    warning:
      "立即锁定远端 Windows 屏幕，保持正在运行的应用不退出，后续仍可直接重新连入解锁。",
    confirmLabel: "立即锁屏",
    accentActive:
      "border-blue-600 bg-blue-50/70 ring-1 ring-blue-600/20 dark:border-blue-500/70 dark:bg-blue-500/10 dark:ring-blue-500/20",
    iconActive: "bg-blue-100 text-blue-600 dark:bg-blue-500/20 dark:text-blue-400",
    buttonClass:
      "bg-blue-600 text-white hover:bg-blue-700 shadow-sm shadow-blue-600/25 dark:bg-blue-500 dark:hover:bg-blue-400",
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
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/45 p-4 backdrop-blur-[2px] dark:bg-black/70"
      onClick={() => {
        if (!submitting) onClose();
      }}
      role="dialog"
      aria-modal="true"
      aria-labelledby="remote-power-modal-title"
    >
      <div
        className="w-full max-w-[460px] overflow-hidden rounded-2xl border border-[#E5E9F0] bg-white shadow-modal dark:border-white/[0.09] dark:bg-[#171A21]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-slate-100 px-5 py-4 dark:border-white/[0.07]">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-rose-50 text-rose-600 dark:bg-rose-500/15 dark:text-rose-400">
              <Power className="h-[18px] w-[18px]" />
            </div>
            <div>
              <h2
                id="remote-power-modal-title"
                className="text-[15px] font-semibold text-slate-900 dark:text-slate-100"
              >
                远端电源管理
              </h2>
              <div className="mt-0.5 flex items-center gap-1.5 text-xs text-slate-500 dark:text-slate-400">
                <Monitor className="h-3 w-3" />
                <span className="font-medium text-slate-700 dark:text-slate-300">
                  {target.hostName}
                </span>
                <span>·</span>
                <span className="tabular-metric font-mono text-[11px]">
                  {target.hostIp}
                </span>
              </div>
            </div>
          </div>

          <button
            type="button"
            disabled={submitting}
            onClick={onClose}
            aria-label="关闭远端电源管理"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-100 hover:text-slate-700 disabled:opacity-40 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Body */}
        <div className="space-y-4 p-5">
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
                  className={`flex w-full items-center justify-between gap-3 rounded-xl border p-3.5 text-left transition-all ${
                    isSelected
                      ? option.accentActive
                      : "border-slate-200/80 bg-white hover:border-slate-300 hover:bg-slate-50/70 dark:border-white/[0.07] dark:bg-[#1B1F2A]/60 dark:hover:border-white/[0.15]"
                  }`}
                >
                  <div className="flex items-center gap-3">
                    <div
                      className={`flex h-9 w-9 shrink-0 items-center justify-center rounded-xl transition-colors ${
                        isSelected
                          ? option.iconActive
                          : "bg-slate-100 text-slate-500 dark:bg-white/[0.06] dark:text-slate-400"
                      }`}
                    >
                      <Icon className="h-4 w-4" />
                    </div>
                    <div>
                      <div className="text-[13px] font-semibold text-slate-900 dark:text-slate-100">
                        {option.title}
                      </div>
                      <div className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                        {option.subtitle}
                      </div>
                    </div>
                  </div>

                  <span
                    className={`shrink-0 rounded-full px-2.5 py-0.5 text-[11px] font-medium ${
                      isSelected
                        ? "bg-white/80 text-slate-800 shadow-sm dark:bg-black/25 dark:text-slate-200"
                        : "bg-slate-100 text-slate-500 dark:bg-white/[0.06] dark:text-slate-400"
                    }`}
                  >
                    {option.badge}
                  </span>
                </button>
              );
            })}
          </div>

          {/* Contextual Safety Warning */}
          <div
            className={`flex items-start gap-2.5 rounded-xl border px-3.5 py-3 text-xs leading-relaxed ${
              selected === "shutdown"
                ? "border-rose-200 bg-rose-50/70 text-rose-800 dark:border-rose-500/25 dark:bg-rose-500/10 dark:text-rose-200"
                : selected === "reboot"
                  ? "border-amber-200 bg-amber-50/70 text-amber-800 dark:border-amber-500/25 dark:bg-amber-500/10 dark:text-amber-200"
                  : "border-blue-200 bg-blue-50/70 text-blue-800 dark:border-blue-500/25 dark:bg-blue-500/10 dark:text-blue-200"
            }`}
          >
            <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 opacity-85" />
            <span>{activeOption.warning}</span>
          </div>
        </div>

        {/* Footer */}
        <div className="flex items-center justify-end gap-2.5 border-t border-slate-100 bg-slate-50/70 px-5 py-3.5 dark:border-white/[0.07] dark:bg-[#13161D]">
          <button
            type="button"
            disabled={submitting}
            onClick={onClose}
            className="rounded-xl border border-slate-200 bg-white px-4 py-2 text-xs font-medium text-slate-700 transition hover:bg-slate-50 disabled:opacity-50 dark:border-white/[0.1] dark:bg-[#1C202B] dark:text-slate-300 dark:hover:bg-white/[0.08]"
          >
            取消
          </button>
          <button
            type="button"
            disabled={submitting}
            onClick={handleSubmit}
            className={`inline-flex items-center gap-1.5 rounded-xl px-4 py-2 text-xs font-semibold transition disabled:opacity-60 ${activeOption.buttonClass}`}
          >
            {submitting && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
            <span>{submitting ? "正在下发指令…" : activeOption.confirmLabel}</span>
          </button>
        </div>
      </div>
    </div>
  );
};
