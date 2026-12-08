import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertCircle,
  CheckCircle2,
  Fingerprint,
  KeyRound,
  Loader2,
  RefreshCw,
  ShieldCheck,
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

const DEFAULT_BASELINE = [
  "客户端证书指纹原子绑定，零外部管理后台与密码",
  "仅授予远程桌面串流与键鼠控制权限",
  "可随时在「本机被控」或设备菜单中一键撤销授权",
];

export const PairingModal: React.FC<PairingModalProps> = ({
  peer,
  onClose,
  onPairingConfirmed,
}) => {
  const [session, setSession] = useState<PairingSession | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [checking, setChecking] = useState(false);

  const peerRef = useRef<TailscalePeer | null>(peer);
  peerRef.current = peer;
  const confirmedNotifiedRef = useRef(false);

  const initiatePairing = useCallback(async (target: TailscalePeer) => {
    setLoading(true);
    setError(null);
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
                    message: `已与 ${peer.hostname} (${peer.tailscale_ip}) 完成配对，现在可以直接连接。`,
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
        setSession((prev) =>
          prev
            ? {
                ...prev,
                message: `尚未收到「${peer.hostname}」的批准结果，请确认已在被控端输入上方 4 位 PIN 并批准。`,
              }
            : prev
        );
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
      setSession((prev) =>
        prev
          ? {
              ...prev,
              message: `尚未收到「${peer.hostname}」的批准结果，请确认已在被控端输入上方 4 位 PIN 并批准。`,
            }
          : prev
      );
    } finally {
      setChecking(false);
    }
  };

  const baselineItems =
    session && session.granted_baseline.length > 0
      ? session.granted_baseline
      : DEFAULT_BASELINE;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/45 p-4 backdrop-blur-[2px] dark:bg-black/70"
      onClick={handleCancel}
      role="dialog"
      aria-modal="true"
      aria-labelledby="pairing-modal-title"
    >
      <div
        className="w-full max-w-lg overflow-hidden rounded-2xl border border-[#E5E9F0] bg-white shadow-modal dark:border-white/[0.09] dark:bg-[#171A21]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-slate-100 px-5 py-4 dark:border-white/[0.07]">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400">
              <KeyRound className="h-4 w-4" />
            </div>
            <div>
              <h2
                id="pairing-modal-title"
                className="text-sm font-semibold text-slate-900 dark:text-slate-100"
              >
                安全配对 · {peer.hostname}
              </h2>
              <p className="tabular-metric font-mono text-[11px] text-slate-500 dark:text-slate-400">
                {peer.tailscale_ip}
              </p>
            </div>
          </div>

          <button
            type="button"
            onClick={handleCancel}
            aria-label="取消配对"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Body */}
        <div className="space-y-4 p-5">
          {/* PIN / Status Card */}
          <div
            className={`rounded-2xl border px-6 py-5 text-center ${
              isPaired
                ? "border-emerald-200 bg-emerald-50/70 dark:border-emerald-500/30 dark:bg-emerald-500/10"
                : isFailed
                  ? "border-rose-200 bg-rose-50/70 dark:border-rose-500/30 dark:bg-rose-500/10"
                  : "border-blue-200 bg-blue-50/60 dark:border-blue-500/25 dark:bg-blue-500/[0.08]"
            }`}
          >
            <div
              className={`text-[11px] font-semibold uppercase tracking-widest ${
                isPaired
                  ? "text-emerald-700 dark:text-emerald-400"
                  : isFailed
                    ? "text-rose-700 dark:text-rose-400"
                    : "text-blue-700 dark:text-blue-300"
              }`}
            >
              {isPaired
                ? "配对已完成"
                : isFailed
                  ? "配对失败"
                  : "4 位安全配对 PIN 码"}
            </div>

            {loading ? (
              <div className="mt-3 flex items-center justify-center gap-2 py-2 text-xs text-slate-600 dark:text-slate-300">
                <Loader2 className="h-4 w-4 animate-spin text-blue-600 dark:text-blue-400" />
                <span>正在发起加密配对请求…</span>
              </div>
            ) : isPaired ? (
              <div className="mt-3 flex flex-col items-center gap-2 py-1 text-emerald-700 dark:text-emerald-300">
                <CheckCircle2 className="h-9 w-9 text-emerald-500" />
                <span className="text-sm font-semibold">
                  已成功与「{peer.hostname}」完成配对
                </span>
              </div>
            ) : isFailed ? (
              <div className="mt-3 flex flex-col items-center gap-2 text-xs text-rose-700 dark:text-rose-300">
                <AlertCircle className="h-6 w-6 text-rose-500" />
                <span className="max-w-md leading-relaxed">
                  {failureMessage ?? "配对未完成，请重试。"}
                </span>
              </div>
            ) : (
              <>
                <div className="tabular-metric mt-2 font-mono text-5xl font-bold tracking-[0.28em] text-slate-900 dark:text-white">
                  {session?.pin ?? "----"}
                </div>
                <div className="mt-2 inline-flex items-center gap-1.5 text-[11px] font-medium text-blue-600 dark:text-blue-400">
                  <Loader2 className="h-3 w-3 animate-spin" />
                  <span>正在等待被控端确认…</span>
                </div>
              </>
            )}

            {session?.client_cert_fingerprint && (
              <div className="mt-3 inline-flex max-w-full items-center gap-1.5 rounded-lg border border-slate-200/80 bg-white/85 px-2.5 py-1 text-[10px] text-slate-600 dark:border-white/[0.08] dark:bg-black/30 dark:text-slate-300">
                <Fingerprint className="h-3.5 w-3.5 shrink-0 text-blue-500" />
                <span className="tabular-metric truncate font-mono">
                  {session.client_cert_fingerprint}
                </span>
              </div>
            )}

            {!isFailed && (
              <p className="mt-2.5 text-xs leading-relaxed text-slate-600 dark:text-slate-400">
                {session?.message ??
                  "请在被控端 PrismDesk 主界面确认配对请求，并核对上方 4 位 PIN 与指纹。"}
              </p>
            )}
          </div>

          {/* Steps */}
          {!isPaired && (
            <div className="pd-inset space-y-2 p-4">
              <div className="text-xs font-semibold text-slate-800 dark:text-slate-200">
                被控端确认步骤
              </div>
              <ol className="space-y-2 text-xs leading-relaxed text-slate-600 dark:text-slate-300">
                <li className="flex gap-2.5">
                  <span className="tabular-metric flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-blue-100 text-[11px] font-semibold text-blue-700 dark:bg-blue-500/20 dark:text-blue-300">
                    1
                  </span>
                  <span>
                    在被控端{" "}
                    <strong className="text-slate-900 dark:text-slate-100">
                      {peer.hostname}
                    </strong>{" "}
                    打开 PrismDesk 主窗口。
                  </span>
                </li>
                <li className="flex gap-2.5">
                  <span className="tabular-metric flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-blue-100 text-[11px] font-semibold text-blue-700 dark:bg-blue-500/20 dark:text-blue-300">
                    2
                  </span>
                  <span>
                    点击顶部待审批配对提醒，输入上方 4 位 PIN 并批准。
                  </span>
                </li>
                <li className="flex gap-2.5">
                  <span className="tabular-metric flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-blue-100 text-[11px] font-semibold text-blue-700 dark:bg-blue-500/20 dark:text-blue-300">
                    3
                  </span>
                  <span>批准后本窗口会自动同步，随后即可直接点击连接。</span>
                </li>
              </ol>
            </div>
          )}

          {/* Security Baseline */}
          <div className="rounded-xl border border-emerald-200/80 bg-emerald-50/50 p-3.5 dark:border-emerald-500/20 dark:bg-emerald-500/[0.06]">
            <div className="flex items-center gap-1.5 text-xs font-semibold text-emerald-700 dark:text-emerald-400">
              <ShieldCheck className="h-4 w-4 shrink-0" />
              <span>安全配对说明</span>
            </div>
            <ul className="mt-2 space-y-1.5 text-[11px] text-slate-600 dark:text-slate-300">
              {baselineItems.map((rule) => (
                <li key={rule} className="flex items-start gap-2">
                  <CheckCircle2 className="mt-0.5 h-3.5 w-3.5 shrink-0 text-emerald-500" />
                  <span>{rule}</span>
                </li>
              ))}
            </ul>
          </div>
        </div>

        {/* Footer */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-slate-100 bg-slate-50/70 px-5 py-3.5 dark:border-white/[0.07] dark:bg-[#13161D]">
          <div className="flex items-center gap-2">
            {!isPaired && (
              <button
                type="button"
                onClick={handleCancel}
                className="rounded-xl border border-slate-200 bg-white px-3.5 py-2 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-300"
              >
                取消配对
              </button>
            )}
            {!isPaired && (
              <button
                type="button"
                disabled={loading}
                onClick={() => initiatePairing(peer)}
                className="inline-flex items-center gap-1.5 rounded-xl border border-slate-200 bg-white px-3 py-2 text-xs font-medium text-slate-600 transition hover:bg-slate-50 disabled:opacity-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-300"
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`}
                />
                <span>{isFailed ? "重新发起" : "重新生成 PIN"}</span>
              </button>
            )}
          </div>

          {isPaired ? (
            <button
              type="button"
              onClick={onClose}
              className="inline-flex items-center gap-1.5 rounded-xl bg-emerald-600 px-4 py-2 text-xs font-semibold text-white transition hover:bg-emerald-700"
            >
              <CheckCircle2 className="h-3.5 w-3.5" />
              <span>完成</span>
            </button>
          ) : (
            <button
              type="button"
              disabled={loading || checking || isFailed}
              onClick={handleManualCheck}
              className="inline-flex items-center gap-1.5 rounded-xl bg-blue-600 px-4 py-2 text-xs font-semibold text-white shadow-sm shadow-blue-600/20 transition hover:bg-blue-700 disabled:cursor-not-allowed disabled:bg-slate-200 disabled:text-slate-400 disabled:shadow-none dark:bg-blue-500 dark:hover:bg-blue-400 dark:disabled:bg-white/[0.08]"
            >
              {checking ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <CheckCircle2 className="h-3.5 w-3.5" />
              )}
              <span>检查配对状态</span>
            </button>
          )}
        </div>
      </div>
    </div>
  );
};
