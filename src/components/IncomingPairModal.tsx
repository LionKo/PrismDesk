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
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-labelledby="incoming-pair-title"
    >
      <div
        className="w-full max-w-lg overflow-hidden rounded-2xl border border-amber-400/30 bg-[#111622] shadow-[0_24px_64px_-12px_rgba(0,0,0,0.85)]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-white/[0.08] px-5 py-4">
          <div className="flex items-center gap-2.5">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl border border-amber-400/30 bg-amber-400/10 text-amber-300">
              <ShieldCheck className="h-4 w-4" />
            </div>
            <div>
              <h2
                id="incoming-pair-title"
                className="text-sm font-semibold text-slate-100"
              >
                收到远程设备配对请求（应用内审批）
              </h2>
              <p className="text-[11px] text-slate-400">
                由 PrismDeskService 通过本地命名管道推送 · 原子绑定客户端证书
              </p>
            </div>
          </div>

          <button
            type="button"
            onClick={onClose}
            aria-label="关闭配对审批窗口"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-white/[0.06] hover:text-slate-100"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Body */}
        <div className="space-y-4 p-5">
          {/* Requesting Device Identity */}
          <div className="space-y-2.5 rounded-xl border border-white/[0.08] bg-[#0B0E14]/80 p-4">
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs text-slate-400">请求连接的设备</span>
              <span className="text-sm font-semibold text-slate-100">
                {request.client_name}
              </span>
            </div>
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs text-slate-400">来源 Tailscale IP</span>
              <span className="tabular-metric rounded bg-cyan-400/10 px-2 py-0.5 text-xs font-medium text-cyan-200">
                {request.client_ip}
              </span>
            </div>
            <div className="space-y-1 border-t border-white/[0.06] pt-2.5">
              <div className="flex items-center gap-1.5 text-[11px] text-slate-400">
                <Fingerprint className="h-3.5 w-3.5 text-cyan-400" />
                <span>客户端证书指纹 (SHA-256)</span>
              </div>
              <div className="tabular-metric break-all rounded-lg border border-white/[0.07] bg-[#111622] px-2.5 py-1.5 text-[11px] text-slate-200">
                {request.client_cert_fingerprint}
              </div>
            </div>
          </div>

          {/* 4-Digit PIN Input */}
          <div className="space-y-2 rounded-xl border border-cyan-400/25 bg-cyan-400/[0.05] p-4">
            <div className="flex items-center justify-between">
              <label
                htmlFor="incoming-pair-pin"
                className="text-xs font-medium text-slate-100"
              >
                核对并输入控制端显示的 4 位 PIN 码
              </label>
              {request.pin_hint && /^\d{4}$/.test(request.pin_hint) && (
                <span className="tabular-metric text-[11px] text-cyan-300">
                  对端会话 PIN 提示：{request.pin_hint}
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
              placeholder="输入 4 位 PIN"
              className="tabular-metric w-full rounded-xl border border-white/[0.14] bg-[#0B0E14] px-4 py-3 text-center text-2xl font-bold tracking-[0.45em] text-cyan-100 placeholder-slate-600 outline-none transition focus:border-cyan-400/60"
            />
            {error && <p className="text-xs text-rose-300">{error}</p>}
          </div>

          {/* Atomic Binding Summary */}
          <div className="rounded-xl border border-emerald-500/20 bg-emerald-500/[0.05] px-3.5 py-2.5 text-[11px] leading-relaxed text-slate-300">
            批准后将通过本机 ACL 命名管道把上述客户端证书指纹原子写入统一配置{" "}
            <code className="tabular-metric text-emerald-200">
              prismdesk.json
            </code>
            ，仅授予远程桌面串流与键鼠控制权限，随时可在本机被控管理页一键撤销。
          </div>
        </div>

        {/* Footer */}
        <div className="flex items-center justify-between gap-3 border-t border-white/[0.08] bg-[#0B0E14]/90 px-5 py-3.5">
          <button
            type="button"
            disabled={submitting !== null}
            onClick={handleReject}
            className="inline-flex items-center gap-1.5 rounded-xl border border-rose-500/35 bg-rose-500/12 px-4 py-2 text-xs font-semibold text-rose-200 transition hover:bg-rose-500/20 disabled:opacity-50"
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
            className="inline-flex items-center gap-1.5 rounded-xl bg-cyan-400 px-4 py-2 text-xs font-semibold text-slate-950 shadow-[0_0_20px_-6px_rgba(34,211,238,0.65)] transition hover:bg-cyan-300 disabled:cursor-not-allowed disabled:bg-slate-700 disabled:text-slate-400 disabled:shadow-none"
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
