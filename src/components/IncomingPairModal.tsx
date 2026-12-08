import React, { useEffect, useState } from "react";
import {
  CheckCircle2,
  Fingerprint,
  Loader2,
  ShieldCheck,
  X,
  XCircle,
} from "lucide-react";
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
      setError("请输入对端控制设备显示的 4 位数字 PIN 码");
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
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/45 p-4 backdrop-blur-[2px] dark:bg-black/70"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-labelledby="incoming-pair-title"
    >
      <div
        className="w-full max-w-lg overflow-hidden rounded-2xl border border-[#E5E9F0] bg-white shadow-modal dark:border-white/[0.09] dark:bg-[#171A21]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-slate-100 px-5 py-4 dark:border-white/[0.07]">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-amber-50 text-amber-600 dark:bg-amber-500/15 dark:text-amber-400">
              <ShieldCheck className="h-4 w-4" />
            </div>
            <div>
              <h2
                id="incoming-pair-title"
                className="text-sm font-semibold text-slate-900 dark:text-slate-100"
              >
                收到远程设备配对请求
              </h2>
              <p className="text-[11px] text-slate-500 dark:text-slate-400">
                核对设备身份与 4 位 PIN 后批准接入本机
              </p>
            </div>
          </div>

          <button
            type="button"
            onClick={onClose}
            aria-label="关闭配对审批窗口"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Body */}
        <div className="space-y-4 p-5">
          {/* Requesting Device Identity */}
          <div className="pd-inset space-y-2.5 p-4">
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs text-slate-500 dark:text-slate-400">
                请求连接的设备
              </span>
              <span className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                {request.client_name}
              </span>
            </div>
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs text-slate-500 dark:text-slate-400">
                来源 Tailscale IP
              </span>
              <span className="tabular-metric rounded-md bg-blue-50 px-2 py-0.5 font-mono text-xs font-medium text-blue-700 dark:bg-blue-500/15 dark:text-blue-300">
                {request.client_ip}
              </span>
            </div>
            <div className="space-y-1 border-t border-slate-200/80 pt-2.5 dark:border-white/[0.07]">
              <div className="flex items-center gap-1.5 text-[11px] text-slate-500 dark:text-slate-400">
                <Fingerprint className="h-3.5 w-3.5 text-blue-500" />
                <span>客户端证书指纹 (SHA-256)</span>
              </div>
              <div className="tabular-metric break-all rounded-lg border border-slate-200/80 bg-white px-2.5 py-1.5 font-mono text-[11px] text-slate-700 dark:border-white/[0.07] dark:bg-[#171A21] dark:text-slate-200">
                {request.client_cert_fingerprint}
              </div>
            </div>
          </div>

          {/* 4-Digit PIN Input */}
          <div className="space-y-2 rounded-xl border border-blue-200/80 bg-blue-50/50 p-4 dark:border-blue-500/25 dark:bg-blue-500/[0.07]">
            <div className="flex items-center justify-between">
              <label
                htmlFor="incoming-pair-pin"
                className="text-xs font-semibold text-slate-900 dark:text-slate-100"
              >
                输入控制端显示的 4 位 PIN 码
              </label>
              {request.pin_hint && /^\d{4}$/.test(request.pin_hint) && (
                <span className="tabular-metric text-[11px] font-medium text-blue-600 dark:text-blue-400">
                  对端提示：{request.pin_hint}
                </span>
              )}
            </div>
            <input
              id="incoming-pair-pin"
              type="text"
              inputMode="numeric"
              maxLength={4}
              value={pin}
              onChange={(e) => {
                setPin(e.target.value.replace(/\D/g, "").slice(0, 4));
                setError(null);
              }}
              placeholder="0000"
              className="tabular-metric w-full rounded-xl border border-slate-200 bg-white px-4 py-3 text-center font-mono text-2xl font-bold tracking-[0.45em] text-slate-900 placeholder-slate-300 outline-none transition focus:border-blue-500 focus:ring-2 focus:ring-blue-500/20 dark:border-white/[0.12] dark:bg-[#111319] dark:text-white dark:placeholder-slate-600"
            />
            {error && (
              <p className="text-xs font-medium text-rose-600 dark:text-rose-400">
                {error}
              </p>
            )}
          </div>

          {/* Summary */}
          <div className="rounded-xl border border-emerald-200/80 bg-emerald-50/50 px-3.5 py-2.5 text-[11px] leading-relaxed text-slate-600 dark:border-emerald-500/20 dark:bg-emerald-500/[0.06] dark:text-slate-300">
            批准后将绑定上述设备证书指纹，仅授予远程桌面串流与键鼠控制权限，随时可在「本机被控」页一键撤销。
          </div>
        </div>

        {/* Footer */}
        <div className="flex items-center justify-between gap-3 border-t border-slate-100 bg-slate-50/70 px-5 py-3.5 dark:border-white/[0.07] dark:bg-[#13161D]">
          <button
            type="button"
            disabled={submitting !== null}
            onClick={handleReject}
            className="inline-flex items-center gap-1.5 rounded-xl border border-rose-200 bg-rose-50 px-4 py-2 text-xs font-semibold text-rose-600 transition hover:bg-rose-100 disabled:opacity-50 dark:border-rose-500/30 dark:bg-rose-500/15 dark:text-rose-300 dark:hover:bg-rose-500/25"
          >
            {submitting === "reject" ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <XCircle className="h-3.5 w-3.5" />
            )}
            <span>拒绝请求</span>
          </button>

          <button
            type="button"
            disabled={submitting !== null || !pinValid}
            onClick={handleApprove}
            className="inline-flex items-center gap-1.5 rounded-xl bg-blue-600 px-4 py-2 text-xs font-semibold text-white shadow-sm shadow-blue-600/20 transition hover:bg-blue-700 disabled:cursor-not-allowed disabled:bg-slate-200 disabled:text-slate-400 disabled:shadow-none dark:bg-blue-500 dark:hover:bg-blue-400 dark:disabled:bg-white/[0.08]"
          >
            {submitting === "approve" ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <CheckCircle2 className="h-3.5 w-3.5" />
            )}
            <span>核对并批准配对</span>
          </button>
        </div>
      </div>
    </div>
  );
};
