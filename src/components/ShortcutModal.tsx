import React, { useEffect } from "react";
import { Keyboard, X } from "lucide-react";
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
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/45 p-4 backdrop-blur-[2px] dark:bg-black/70"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-labelledby="shortcut-modal-title"
    >
      <div
        className="w-full max-w-xl overflow-hidden rounded-2xl border border-[#E5E9F0] bg-white shadow-modal dark:border-white/[0.09] dark:bg-[#171A21]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-slate-100 px-5 py-4 dark:border-white/[0.07]">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400">
              <Keyboard className="h-4 w-4" />
            </div>
            <div>
              <h2
                id="shortcut-modal-title"
                className="text-sm font-semibold text-slate-900 dark:text-slate-100"
              >
                远程串流快捷键
              </h2>
              <p className="text-[11px] text-slate-500 dark:text-slate-400">
                串流窗口聚焦时生效 · 顶部操作条默认自动隐藏
              </p>
            </div>
          </div>

          <button
            type="button"
            onClick={onClose}
            aria-label="关闭快捷键窗口"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="max-h-[68vh] space-y-2.5 overflow-y-auto p-5">
          {shortcuts.map((item) => (
            <div
              key={item.keys}
              className="pd-inset flex flex-col justify-between gap-2 px-4 py-3 sm:flex-row sm:items-center"
            >
              <div className="space-y-0.5">
                <div className="text-xs font-semibold text-slate-900 dark:text-slate-100">
                  {item.action}
                </div>
                <p className="text-[11px] leading-relaxed text-slate-500 dark:text-slate-400">
                  {item.description}
                </p>
              </div>
              <div className="flex shrink-0 flex-wrap items-center gap-1">
                {item.keys.split("+").map((part, idx) => (
                  <React.Fragment key={`${item.keys}-${idx}`}>
                    {idx > 0 && (
                      <span className="text-[10px] text-slate-400">+</span>
                    )}
                    <kbd className="tabular-metric rounded-lg border border-slate-200 bg-white px-2 py-0.5 font-mono text-[10px] font-semibold text-slate-700 shadow-sm dark:border-white/[0.12] dark:bg-[#1E222E] dark:text-slate-200">
                      {part.trim()}
                    </kbd>
                  </React.Fragment>
                ))}
              </div>
            </div>
          ))}
        </div>

        <div className="flex items-center justify-end border-t border-slate-100 bg-slate-50/70 px-5 py-3 dark:border-white/[0.07] dark:bg-[#13161D]">
          <button
            type="button"
            onClick={onClose}
            className="rounded-xl bg-blue-600 px-4 py-1.5 text-xs font-semibold text-white transition hover:bg-blue-700"
          >
            知道了
          </button>
        </div>
      </div>
    </div>
  );
};
