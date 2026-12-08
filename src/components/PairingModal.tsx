import React, { useEffect, useState } from "react";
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
import { cancelNativePairing, startNativePairing } from "../lib/tauri";

interface PairingModalProps {
  peer: TailscalePeer | null;
  onClose: () => void;
  onPairingConfirmed: () => void;
}

const DEFAULT_BASELINE = [
  "证书指纹原子绑定，无需任何第三方管理后台或外部管理员密码",
  "仅授予远程桌面串流与键鼠控制权限",
  "配对凭证统一持久化于 prismdesk.json 与内置证书目录",
];

export const PairingModal: React.FC<PairingModalProps> = ({
  peer,
  onClose,
  onPairingConfirmed,
}) => {
  const [session, setSession] = useState<PairingSession | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const initiatePairing = async (target: TailscalePeer) => {
    setLoading(true);
    setError(null);
    try {
      const res = await startNativePairing(target.tailscale_ip, target.hostname);
      setSession(res);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    if (!peer) {
      setSession(null);
      setError(null);
      return;
    }
    initiatePairing(peer);
  }, [peer]);

  useEffect(() => {
    if (!peer) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        handleCancel();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [peer]);

  if (!peer) return null;

  const handleCancel = async () => {
    try {
      await cancelNativePairing();
    } catch {
      // ignore cancel errors during close
    }
    onClose();
  };

  const baselineItems =
    session && session.granted_baseline.length > 0
      ? session.granted_baseline
      : DEFAULT_BASELINE;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
      onClick={handleCancel}
      role="dialog"
      aria-modal="true"
      aria-labelledby="pairing-modal-title"
    >
      <div
        className="w-full max-w-lg overflow-hidden rounded-2xl border border-white/[0.1] bg-[#111622] shadow-[0_24px_64px_-12px_rgba(0,0,0,0.85)]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-white/[0.08] px-5 py-4">
          <div className="flex items-center gap-2.5">
            <div className="flex h-8 w-8 items-center justify-center rounded-lg border border-cyan-400/30 bg-cyan-400/10 text-cyan-300">
              <KeyRound className="h-4 w-4" />
            </div>
            <div>
              <h2
                id="pairing-modal-title"
                className="text-sm font-semibold text-slate-100"
              >
                应用内原生安全配对 · {peer.hostname}
              </h2>
              <p className="tabular-metric text-[11px] text-slate-400">
                目标节点：{peer.tailscale_ip} · 客户端证书指纹原子绑定
              </p>
            </div>
          </div>

          <button
            type="button"
            onClick={handleCancel}
            aria-label="取消配对"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-white/[0.06] hover:text-slate-100"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Body */}
        <div className="space-y-4 p-5">
          {/* PIN Display Card */}
          <div className="rounded-2xl border border-cyan-400/25 bg-gradient-to-b from-cyan-400/[0.08] to-[#0B0E14] px-6 py-5 text-center">
            <div className="text-[11px] font-medium uppercase tracking-widest text-cyan-300/80">
              4 位原生配对 PIN 码
            </div>

            {loading ? (
              <div className="mt-3 flex items-center justify-center gap-2 py-2 text-sm text-slate-300">
                <Loader2 className="h-5 w-5 animate-spin text-cyan-400" />
                <span>正在发起原生 TLS 握手与配对会话...</span>
              </div>
            ) : error ? (
              <div className="mt-3 flex flex-col items-center gap-2 text-xs text-rose-300">
                <AlertCircle className="h-5 w-5 text-rose-400" />
                <span>{error}</span>
              </div>
            ) : (
              <div className="tabular-metric mt-2 text-5xl font-bold tracking-[0.3em] text-slate-50 drop-shadow-[0_0_20px_rgba(34,211,238,0.35)]">
                {session?.pin ?? "----"}
              </div>
            )}

            {session?.client_cert_fingerprint && (
              <div className="mt-3 inline-flex max-w-full items-center gap-1.5 rounded-lg border border-white/[0.09] bg-black/35 px-2.5 py-1 text-[10px] text-slate-300">
                <Fingerprint className="h-3.5 w-3.5 shrink-0 text-cyan-400" />
                <span className="tabular-metric truncate">
                  {session.client_cert_fingerprint}
                </span>
              </div>
            )}

            <p className="mt-2.5 text-xs leading-relaxed text-slate-400">
              {session?.message ??
                "请在被控端 PrismDesk 主界面确认配对请求并核对 PIN 与客户端证书指纹。"}
            </p>
          </div>

          {/* Step-by-Step Host Confirmation */}
          <div className="space-y-2 rounded-xl border border-white/[0.08] bg-[#0B0E14]/75 p-4">
            <div className="text-xs font-semibold text-slate-200">
              被控端 PrismDesk 应用内确认步骤
            </div>
            <ol className="space-y-2 text-xs leading-relaxed text-slate-300">
              <li className="flex gap-2.5">
                <span className="tabular-metric flex h-5 w-5 shrink-0 items-center justify-center rounded-full border border-cyan-400/30 bg-cyan-400/10 text-[11px] font-semibold text-cyan-300">
                  1
                </span>
                <span>
                  在被控端{" "}
                  <strong className="text-slate-100">{peer.hostname}</strong>{" "}
                  打开 PrismDesk 主窗口（或单击系统托盘图标唤起）。
                </span>
              </li>
              <li className="flex gap-2.5">
                <span className="tabular-metric flex h-5 w-5 shrink-0 items-center justify-center rounded-full border border-cyan-400/30 bg-cyan-400/10 text-[11px] font-semibold text-cyan-300">
                  2
                </span>
                <span>
                  在顶部提示条或「本机被控管理」页点击待审批请求，核对控制端名称与证书指纹后输入上方
                  4 位 PIN 并批准。
                </span>
              </li>
              <li className="flex gap-2.5">
                <span className="tabular-metric flex h-5 w-5 shrink-0 items-center justify-center rounded-full border border-cyan-400/30 bg-cyan-400/10 text-[11px] font-semibold text-cyan-300">
                  3
                </span>
                <span>
                  批准完成后返回本窗口，点击下方「已完成确认，刷新状态」即可一键直连桌面。
                </span>
              </li>
            </ol>
          </div>

          {/* Security Baseline */}
          <div className="rounded-xl border border-emerald-500/20 bg-emerald-500/[0.05] p-3.5">
            <div className="flex items-center gap-1.5 text-xs font-semibold text-emerald-300">
              <ShieldCheck className="h-4 w-4 shrink-0" />
              <span>一体化配对安全基线</span>
            </div>
            <ul className="mt-2 space-y-1.5 text-[11px] text-slate-300">
              {baselineItems.map((rule) => (
                <li key={rule} className="flex items-start gap-2">
                  <CheckCircle2 className="mt-0.5 h-3.5 w-3.5 shrink-0 text-emerald-400/80" />
                  <span>{rule}</span>
                </li>
              ))}
            </ul>
          </div>
        </div>

        {/* Footer */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-white/[0.08] bg-[#0B0E14]/90 px-5 py-3.5">
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={handleCancel}
              className="rounded-xl border border-white/[0.1] bg-[#161C2B] px-3.5 py-2 text-xs text-slate-300 transition hover:border-white/[0.2]"
            >
              取消配对
            </button>
            <button
              type="button"
              disabled={loading}
              onClick={() => initiatePairing(peer)}
              className="inline-flex items-center gap-1.5 rounded-xl border border-white/[0.09] bg-white/[0.04] px-3 py-2 text-xs text-slate-300 transition hover:border-cyan-400/30 hover:text-cyan-200 disabled:opacity-50"
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`}
              />
              <span>重新生成 PIN</span>
            </button>
          </div>

          <button
            type="button"
            onClick={() => {
              onPairingConfirmed();
              onClose();
            }}
            className="inline-flex items-center gap-1.5 rounded-xl bg-cyan-400 px-4 py-2 text-xs font-semibold text-slate-950 shadow-[0_0_20px_-6px_rgba(34,211,238,0.65)] transition hover:bg-cyan-300"
          >
            <CheckCircle2 className="h-3.5 w-3.5" />
            <span>已完成确认，刷新状态</span>
          </button>
        </div>
      </div>
    </div>
  );
};
