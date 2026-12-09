import React, { useEffect } from "react";
import { X } from "lucide-react";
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
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/40 p-4 backdrop-blur-[2px] dark:bg-black/65"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-labelledby="shortcut-modal-title"
    >
      <div
        className="w-full max-w-md overflow-hidden rounded-xl border border-slate-900/[0.07] bg-white shadow-modal dark:border-white/[0.07] dark:bg-[#161922]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-slate-900/[0.07] px-5 py-4 dark:border-white/[0.07]">
          <h2
            id="shortcut-modal-title"
            className="text-[14px] font-semibold text-slate-900 dark:text-slate-100"
          >
            串流快捷键
          </h2>

          <button
            type="button"
            onClick={onClose}
            aria-label="关闭快捷键窗口"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-900/[0.04] hover:text-slate-700 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="max-h-[68vh] divide-y divide-slate-900/[0.06] overflow-y-auto px-5 dark:divide-white/[0.06]">
          {shortcuts.map((item) => (
            <div
              key={item.keys}
              title={item.description}
              className="flex items-center justify-between gap-4 py-3"
            >
              <span className="text-[13px] font-medium text-slate-800 dark:text-slate-200">
                {item.action}
              </span>
              <div className="flex shrink-0 flex-wrap items-center gap-1">
                {item.keys.split("+").map((part, idx) => (
                  <React.Fragment key={`${item.keys}-${idx}`}>
                    {idx > 0 && (
                      <span className="text-[10px] text-slate-400">+</span>
                    )}
                    <kbd className="pd-kbd">{part.trim()}</kbd>
                  </React.Fragment>
                ))}
              </div>
            </div>
          ))}
        </div>

        <div className="flex items-center justify-end border-t border-slate-900/[0.07] px-5 py-3 dark:border-white/[0.07]">
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg border border-slate-900/[0.09] bg-white px-3.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-white/[0.04] dark:text-slate-200 dark:hover:bg-white/[0.08]"
          >
            完成
          </button>
        </div>
      </div>
    </div>
  );
};
