import React, { useEffect, useState } from "react";
import { Fingerprint, Loader2, X } from "lucide-react";
import type { PendingPairRequest } from "../types/prismdesk";
import { approveIncomingPair, rejectIncomingPair } from "../lib/tauri";

interface IncomingPairModalProps {
  request: PendingPairRequest | null;
  onClose: () => void;
  onResolved: (approved: boolean, request: PendingPairRequest) => void;
}

export const IncomingPairModal: React.FC<IncomingPairModalProps> = ({
  request,
  onClose,
  onResolved,
}) => {
  const [pin, setPin] = useState("");
  const [submitting, setSubmitting] = useState<"approve" | "reject" | null>(
    null
  );
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!request) {
      setPin("");
      setError(null);
      setSubmitting(null);
      return;
    }
    setPin(
      request.pin_hint && /^\d{4}$/.test(request.pin_hint)
        ? request.pin_hint
        : ""
    );
    setError(null);
  }, [request]);

  useEffect(() => {
    if (!request) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [request, onClose]);

  if (!request) return null;

  const trimmedPin = pin.trim();
  const pinValid = /^\d{4}$/.test(trimmedPin);

  const handleApprove = async () => {
    if (!pinValid) {
      setError("请输入对端显示的 4 位数字 PIN 码");
      return;
    }
    setSubmitting("approve");
    setError(null);
    try {
      const ok = await approveIncomingPair(request.request_id, trimmedPin);
      if (ok) {
        onResolved(true, request);
        onClose();
      } else {
        setError("审批未能生效，请确认 PIN 是否正确或请求已过期");
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(null);
    }
  };

  const handleReject = async () => {
    setSubmitting("reject");
    setError(null);
    try {
      await rejectIncomingPair(request.request_id);
      onResolved(false, request);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(null);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/40 p-4 backdrop-blur-[2px] dark:bg-black/65"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-labelledby="incoming-pair-title"
    >
      <div
        className="w-full max-w-md overflow-hidden rounded-xl border border-slate-900/[0.07] bg-white shadow-modal dark:border-white/[0.07] dark:bg-[#161922]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-slate-900/[0.07] px-5 py-4 dark:border-white/[0.07]">
          <h2
            id="incoming-pair-title"
            className="text-[14px] font-semibold text-slate-900 dark:text-slate-100"
          >
            收到配对请求
          </h2>

          <button
            type="button"
            onClick={onClose}
            aria-label="关闭配对审批窗口"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-900/[0.04] hover:text-slate-700 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Body */}
        <div className="space-y-4 p-5">
          {/* Compact Device Identity */}
          <div className="pd-inset space-y-1.5 px-3.5 py-3">
            <div className="flex items-center justify-between gap-2">
              <span className="truncate text-[13px] font-semibold text-slate-900 dark:text-slate-100">
                {request.client_name}
              </span>
              <span className="tabular-metric shrink-0 font-mono text-xs text-slate-500 dark:text-slate-400">
                {request.client_ip}
              </span>
            </div>
            <div
              title={request.client_cert_fingerprint}
              className="flex items-center gap-1.5 text-[11px] text-slate-400 dark:text-slate-500"
            >
              <Fingerprint className="h-3.5 w-3.5 shrink-0" />
              <span className="tabular-metric truncate font-mono">
                {request.client_cert_fingerprint}
              </span>
            </div>
          </div>

          {/* Centered 4-Digit PIN Input */}
          <div className="space-y-2">
            <div className="flex items-center justify-between">
              <label
                htmlFor="incoming-pair-pin"
                className="text-xs font-medium text-slate-600 dark:text-slate-400"
              >
                输入控制端显示的 4 位 PIN 码
              </label>
              {request.pin_hint && /^\d{4}$/.test(request.pin_hint) && (
                <span className="tabular-metric font-mono text-[11px] text-slate-400 dark:text-slate-500">
                  提示 {request.pin_hint}
                </span>
              )}
            </div>
            <input
              id="incoming-pair-pin"
              type="text"
              inputMode="numeric"
              maxLength={4}
              autoFocus
              value={pin}
              onChange={(e) => {
                setPin(e.target.value.replace(/\D/g, "").slice(0, 4));
                setError(null);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter" && pinValid && submitting === null) {
                  handleApprove();
                }
              }}
              placeholder="0000"
              className="tabular-metric w-full rounded-lg border border-slate-900/[0.12] bg-white px-4 py-3 text-center font-mono text-2xl font-bold tracking-[0.45em] text-slate-900 placeholder-slate-300 outline-none transition focus:border-blue-500 focus:ring-2 focus:ring-blue-500/20 dark:border-white/[0.12] dark:bg-[#0D0F14] dark:text-white dark:placeholder-slate-600"
            />
            {error && (
              <p className="text-xs text-rose-600 dark:text-rose-400">
                {error}
              </p>
            )}
          </div>
        </div>

        {/* Footer */}
        <div className="flex items-center justify-between gap-3 border-t border-slate-900/[0.07] px-5 py-3.5 dark:border-white/[0.07]">
          <button
            type="button"
            disabled={submitting !== null}
            onClick={handleReject}
            className="inline-flex items-center gap-1.5 rounded-lg border border-rose-500/25 bg-rose-500/[0.06] px-3.5 py-1.5 text-xs font-medium text-rose-600 transition hover:bg-rose-500/[0.12] disabled:opacity-50 dark:text-rose-400"
          >
            {submitting === "reject" && (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            )}
            <span>拒绝</span>
          </button>

          <button
            type="button"
            disabled={submitting !== null || !pinValid}
            onClick={handleApprove}
            className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-4 py-1.5 text-xs font-medium text-white transition hover:bg-blue-700 disabled:cursor-not-allowed disabled:bg-slate-200 disabled:text-slate-400 dark:bg-blue-500 dark:hover:bg-blue-400 dark:disabled:bg-white/[0.08] dark:disabled:text-slate-500"
          >
            {submitting === "approve" && (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            )}
            <span>批准</span>
          </button>
        </div>
      </div>
    </div>
  );
};
