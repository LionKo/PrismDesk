import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertCircle,
  CheckCircle2,
  Fingerprint,
  Loader2,
  RefreshCw,
  X,
} from "lucide-react";
import type { PairingSession, TailscalePeer } from "../types/prismdesk";
import {
  cancelNativePairing,
  getPairingStatus,
  listPairedHosts,
  startNativePairing,
} from "../lib/tauri";

interface PairingModalProps {
  peer: TailscalePeer | null;
  onClose: () => void;
  onPairingConfirmed: () => void;
}

export const PairingModal: React.FC<PairingModalProps> = ({
  peer,
  onClose,
  onPairingConfirmed,
}) => {
  const [session, setSession] = useState<PairingSession | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [checking, setChecking] = useState(false);
  const [checkHint, setCheckHint] = useState<string | null>(null);

  const peerRef = useRef<TailscalePeer | null>(peer);
  peerRef.current = peer;
  const confirmedNotifiedRef = useRef(false);

  const initiatePairing = useCallback(async (target: TailscalePeer) => {
    setLoading(true);
    setError(null);
    setCheckHint(null);
    confirmedNotifiedRef.current = false;
    try {
      const res = await startNativePairing(target.tailscale_ip, target.hostname);
      if (peerRef.current?.tailscale_ip === target.tailscale_ip) {
        setSession(res);
      }
    } catch (err) {
      if (peerRef.current?.tailscale_ip === target.tailscale_ip) {
        setError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (peerRef.current?.tailscale_ip === target.tailscale_ip) {
        setLoading(false);
      }
    }
  }, []);

  const handleCancel = useCallback(async () => {
    try {
      if (session?.stage !== "paired") {
        await cancelNativePairing();
      }
    } catch {
      // ignore cancel errors during close
    }
    onClose();
  }, [onClose, session?.stage]);

  useEffect(() => {
    if (!peer) {
      setSession(null);
      setError(null);
      setCheckHint(null);
      setLoading(false);
      confirmedNotifiedRef.current = false;
      return;
    }
    initiatePairing(peer);
  }, [peer, initiatePairing]);

  // Poll live backend pairing status while waiting for host confirmation
  useEffect(() => {
    if (!peer || !session || session.stage !== "waiting_host_confirm") {
      return;
    }

    let cancelled = false;
    let inFlight = false;

    const poll = async () => {
      if (cancelled || inFlight) return;
      inFlight = true;
      try {
        let statusSupported = true;
        const latest = await getPairingStatus().catch(() => {
          statusSupported = false;
          return null;
        });
        if (cancelled) return;

        if (
          latest &&
          latest.host_ip.toLowerCase() === peer.tailscale_ip.toLowerCase()
        ) {
          setSession(latest);
          if (latest.stage === "paired" && !confirmedNotifiedRef.current) {
            confirmedNotifiedRef.current = true;
            onPairingConfirmed();
          }
          return;
        }

        if (!statusSupported && !peer.paired) {
          const paired = await listPairedHosts().catch(() => null);
          if (cancelled || !paired) return;
          const isNowPaired = paired.some(
            (h) => h.host_ip.toLowerCase() === peer.tailscale_ip.toLowerCase()
          );
          if (isNowPaired) {
            setSession((prev) =>
              prev
                ? {
                    ...prev,
                    stage: "paired",
                    message: `已与 ${peer.hostname} 完成配对`,
                  }
                : prev
            );
            if (!confirmedNotifiedRef.current) {
              confirmedNotifiedRef.current = true;
              onPairingConfirmed();
            }
          }
        }
      } finally {
        inFlight = false;
      }
    };

    const timer = window.setInterval(poll, 1200);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [peer, session?.stage, onPairingConfirmed]);

  useEffect(() => {
    if (!peer) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        handleCancel();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [peer, handleCancel]);

  if (!peer) return null;

  const isPaired = session?.stage === "paired";
  const isFailed = Boolean(error) || session?.stage === "failed";
  const failureMessage =
    error ?? (session?.stage === "failed" ? session.message : null);

  const handleManualCheck = async () => {
    if (isPaired) {
      onClose();
      return;
    }
    setChecking(true);
    try {
      let statusSupported = true;
      const latest = await getPairingStatus().catch(() => {
        statusSupported = false;
        return null;
      });
      if (
        latest &&
        latest.host_ip.toLowerCase() === peer.tailscale_ip.toLowerCase()
      ) {
        setSession(latest);
        if (latest.stage === "paired") {
          if (!confirmedNotifiedRef.current) {
            confirmedNotifiedRef.current = true;
            onPairingConfirmed();
          }
          onClose();
          return;
        }
        if (latest.stage === "failed") {
          return;
        }
        setCheckHint(`尚未收到「${peer.hostname}」的批准`);
        return;
      }

      if (!statusSupported && !peer.paired) {
        const paired = await listPairedHosts().catch(
          () => [] as { host_ip: string }[]
        );
        const found = paired.some(
          (h) => h.host_ip.toLowerCase() === peer.tailscale_ip.toLowerCase()
        );
        if (found) {
          if (!confirmedNotifiedRef.current) {
            confirmedNotifiedRef.current = true;
            onPairingConfirmed();
          }
          onClose();
          return;
        }
      }

      setError(null);
      setCheckHint(`尚未收到「${peer.hostname}」的批准`);
    } finally {
      setChecking(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/40 p-4 backdrop-blur-[2px] dark:bg-black/65"
      onClick={handleCancel}
      role="dialog"
      aria-modal="true"
      aria-labelledby="pairing-modal-title"
    >
      <div
        className="w-full max-w-md overflow-hidden rounded-xl border border-slate-900/[0.07] bg-white shadow-modal dark:border-white/[0.07] dark:bg-[#161922]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-slate-900/[0.07] px-5 py-4 dark:border-white/[0.07]">
          <div className="min-w-0">
            <h2
              id="pairing-modal-title"
              className="truncate text-[14px] font-semibold text-slate-900 dark:text-slate-100"
            >
              配对 · {peer.hostname}
            </h2>
            <p className="tabular-metric mt-0.5 font-mono text-[11px] text-slate-400 dark:text-slate-500">
              {peer.tailscale_ip}
            </p>
          </div>

          <button
            type="button"
            onClick={handleCancel}
            aria-label="取消配对"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-900/[0.04] hover:text-slate-700 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Body — focused on 4-digit PIN */}
        <div className="space-y-3.5 p-5">
          <div
            className={`rounded-xl px-5 py-6 text-center ${
              isPaired
                ? "bg-emerald-500/[0.08]"
                : isFailed
                  ? "bg-rose-500/[0.08]"
                  : "pd-inset"
            }`}
          >
            {loading ? (
              <div className="flex items-center justify-center gap-2 py-4 text-xs text-slate-500 dark:text-slate-400">
                <Loader2 className="h-4 w-4 animate-spin text-blue-600 dark:text-blue-400" />
                <span>正在发起配对请求…</span>
              </div>
            ) : isPaired ? (
              <div className="flex flex-col items-center gap-2 py-2 text-emerald-700 dark:text-emerald-300">
                <CheckCircle2 className="h-8 w-8 text-emerald-500" />
                <span className="text-[13px] font-semibold">
                  已与「{peer.hostname}」完成配对
                </span>
              </div>
            ) : isFailed ? (
              <div className="flex flex-col items-center gap-2 py-2 text-xs text-rose-700 dark:text-rose-300">
                <AlertCircle className="h-6 w-6 text-rose-500" />
                <span className="max-w-sm leading-relaxed">
                  {failureMessage ?? "配对未完成，请重试。"}
                </span>
              </div>
            ) : (
              <>
                <div className="pd-section-label uppercase">配对 PIN 码</div>
                <div className="tabular-metric mt-2 font-mono text-5xl font-bold tracking-[0.28em] text-slate-900 dark:text-white">
                  {session?.pin ?? "----"}
                </div>
                <div className="mt-3 inline-flex items-center gap-1.5 text-[11.5px] text-slate-500 dark:text-slate-400">
                  <Loader2 className="h-3 w-3 animate-spin text-blue-600 dark:text-blue-400" />
                  <span>等待被控端确认…</span>
                </div>
              </>
            )}
          </div>

          {!isPaired && !isFailed && (
            <p className="text-center text-xs text-slate-600 dark:text-slate-400">
              在「{peer.hostname}」的 PrismDesk 中输入此 PIN 码批准
            </p>
          )}

          {checkHint && !isPaired && !isFailed && (
            <p className="text-center text-[11.5px] text-amber-600 dark:text-amber-400">
              {checkHint}
            </p>
          )}

          {session?.client_cert_fingerprint && (
            <div
              title={session.client_cert_fingerprint}
              className="flex items-center justify-center gap-1.5 px-2 text-[11px] text-slate-400 dark:text-slate-500"
            >
              <Fingerprint className="h-3.5 w-3.5 shrink-0" />
              <span className="tabular-metric truncate font-mono">
                {session.client_cert_fingerprint}
              </span>
            </div>
          )}
        </div>

        {/* Footer */}
        <div className="flex items-center justify-between gap-2 border-t border-slate-900/[0.07] px-5 py-3.5 dark:border-white/[0.07]">
          <div className="flex items-center gap-2">
            {!isPaired && (
              <button
                type="button"
                onClick={handleCancel}
                className="rounded-lg border border-slate-900/[0.09] bg-white px-3 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-white/[0.04] dark:text-slate-300 dark:hover:bg-white/[0.08]"
              >
                取消
              </button>
            )}
            {!isPaired && (
              <button
                type="button"
                disabled={loading}
                onClick={() => initiatePairing(peer)}
                className="inline-flex items-center gap-1.5 rounded-lg border border-slate-900/[0.09] bg-white px-3 py-1.5 text-xs font-medium text-slate-600 transition hover:bg-slate-50 disabled:opacity-50 dark:border-white/[0.1] dark:bg-white/[0.04] dark:text-slate-300 dark:hover:bg-white/[0.08]"
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`}
                />
                <span>{isFailed ? "重试" : "重新生成"}</span>
              </button>
            )}
          </div>

          {isPaired ? (
            <button
              type="button"
              onClick={onClose}
              className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-4 py-1.5 text-xs font-medium text-white transition hover:bg-blue-700 dark:bg-blue-500 dark:hover:bg-blue-400"
            >
              <span>完成</span>
            </button>
          ) : (
            <button
              type="button"
              disabled={loading || checking || isFailed}
              onClick={handleManualCheck}
              className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3.5 py-1.5 text-xs font-medium text-white transition hover:bg-blue-700 disabled:cursor-not-allowed disabled:bg-slate-200 disabled:text-slate-400 dark:bg-blue-500 dark:hover:bg-blue-400 dark:disabled:bg-white/[0.08] dark:disabled:text-slate-500"
            >
              {checking && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
              <span>检查状态</span>
            </button>
          )}
        </div>
      </div>
    </div>
  );
};
