import React, { useEffect } from "react";
import { Info, Keyboard, ShieldAlert, X } from "lucide-react";
import type { ShortcutItem } from "../types/prismdesk";

interface ShortcutModalProps {
  open: boolean;
  shortcuts: ShortcutItem[];
  onClose: () => void;
}

export const ShortcutModal: React.FC<ShortcutModalProps> = ({
  open,
  shortcuts,
  onClose,
}) => {
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-labelledby="shortcut-modal-title"
    >
      <div
        className="w-full max-w-xl overflow-hidden rounded-2xl border border-white/[0.1] bg-[#111622] shadow-[0_24px_64px_-12px_rgba(0,0,0,0.85)]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-white/[0.08] px-5 py-4">
          <div className="flex items-center gap-2.5">
            <div className="flex h-8 w-8 items-center justify-center rounded-lg border border-cyan-400/25 bg-cyan-400/10 text-cyan-300">
              <Keyboard className="h-4 w-4" />
            </div>
            <div>
              <h2
                id="shortcut-modal-title"
                className="text-sm font-semibold text-slate-100"
              >
                内置串流窗口快捷键速查
              </h2>
              <p className="text-[11px] text-slate-400">
                所有热键均由 PrismDesk 原生串流窗口直接响应（键盘左侧 Ctrl + Alt + Shift）
              </p>
            </div>
          </div>

          <button
            type="button"
            onClick={onClose}
            aria-label="关闭快捷键速查"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-white/[0.06] hover:text-slate-100"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Shortcut List */}
        <div className="space-y-2.5 p-5">
          {shortcuts.map((item) => {
            const parts = item.keys.split("+").map((p) => p.trim());
            return (
              <div
                key={item.keys}
                className="flex flex-col justify-between gap-2 rounded-xl border border-white/[0.07] bg-[#0B0E14]/75 px-4 py-3 sm:flex-row sm:items-center"
              >
                <div className="space-y-0.5">
                  <div className="text-xs font-medium text-slate-100">
                    {item.action}
                  </div>
                  <div className="text-[11px] leading-relaxed text-slate-400">
                    {item.description}
                  </div>
                </div>

                <div className="flex shrink-0 flex-wrap items-center gap-1">
                  {parts.map((keycap, idx) => (
                    <React.Fragment key={`${item.keys}-${keycap}-${idx}`}>
                      <kbd className="tabular-metric rounded-md border border-white/[0.14] bg-[#182032] px-2 py-1 text-[11px] font-medium text-cyan-200 shadow-[0_2px_0_0_rgba(0,0,0,0.6)]">
                        {keycap}
                      </kbd>
                      {idx < parts.length - 1 && (
                        <span className="text-[10px] text-slate-500">+</span>
                      )}
                    </React.Fragment>
                  ))}
                </div>
              </div>
            );
          })}

          {/* Built-in HUD & SAS Notes */}
          <div className="mt-4 space-y-2 rounded-xl border border-cyan-400/20 bg-cyan-400/[0.05] p-3.5 text-[11px] leading-relaxed text-slate-300">
            <div className="flex items-start gap-2">
              <Info className="mt-0.5 h-3.5 w-3.5 shrink-0 text-cyan-400" />
              <div>
                <span className="font-medium text-cyan-200">
                  内置顶部 HUD 遥测药丸：
                </span>
                原生串流窗口内置低开销顶置 HUD（按{" "}
                <code className="tabular-metric text-slate-100">
                  Left Ctrl+Alt+Shift+S
                </code>{" "}
                切换显示），可直接查看编码格式、帧率、Tailscale RTT
                并一键切换鼠标模式、窗口模式或本地断连。
              </div>
            </div>
            <div className="flex items-start gap-2">
              <ShieldAlert className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-400" />
              <div>
                <span className="font-medium text-amber-200">
                  关于 Ctrl + Alt + Del（Windows 安全注意序列 SAS）：
                </span>
                锁屏界面可直接通过远端键盘唤醒密码输入框；标准用户态输入不伪造
                SAS，需由系统服务态显式授权触发。
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
};
