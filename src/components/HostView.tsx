import React, { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  Copy,
  EyeOff,
  Fingerprint,
  KeyRound,
  Laptop,
  Loader2,
  Lock,
  MonitorSmartphone,
  ShieldCheck,
  Trash2,
  XCircle,
  Zap,
} from "lucide-react";
import type {
  AppConfig,
  PendingPairRequest,
  TailscaleStatus,
  UnifiedHostStatus,
} from "../types/prismdesk";
import { rejectIncomingPair } from "../lib/tauri";

interface HostViewProps {
  hostStatus: UnifiedHostStatus | null;
  tailscaleStatus: TailscaleStatus | null;
  appConfig: AppConfig | null;
  togglingService: boolean;
  togglingPrivacy: boolean;
  togglingAutoPair: boolean;
  onToggleAllowRemote: (enabled: boolean) => void;
  onTogglePrivacy: (enabled: boolean) => void;
  onToggleAutoPair: (enabled: boolean) => void;
  onUpdateVirtualDisplayConfig: (
    key: "host_ensure_only_display" | "host_headless_mode",
    value: boolean
  ) => void;
  onReviewPendingPair: (req: PendingPairRequest) => void;
  onPairRejected: (req: PendingPairRequest) => void;
  onRevokePairedClient: (hostIp: string) => Promise<void>;
  onNotify: (msg: string) => void;
}

function shortenFingerprint(fp: string): string {
  if (fp.length <= 28) return fp;
  return `${fp.slice(0, 18)}…${fp.slice(-8)}`;
}

export const HostView: React.FC<HostViewProps> = ({
  hostStatus,
  tailscaleStatus,
  appConfig,
  togglingService,
  togglingPrivacy,
  togglingAutoPair,
  onToggleAllowRemote,
  onTogglePrivacy,
  onToggleAutoPair,
  onUpdateVirtualDisplayConfig,
  onReviewPendingPair,
  onPairRejected,
  onRevokePairedClient,
  onNotify,
}) => {
  const [copiedIp, setCopiedIp] = useState(false);
  const [revokingIp, setRevokingIp] = useState<string | null>(null);
  const [rejectingId, setRejectingId] = useState<string | null>(null);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const selfNode = tailscaleStatus?.self_node ?? null;
  const selfName = selfNode?.hostname ?? "本机设备";
  const selfIp = selfNode?.tailscale_ip ?? "尚未分配 IP";

  const running = Boolean(hostStatus?.service_running);
  const allowRemote = appConfig?.allow_remote_control ?? running;
  const vdaOk = Boolean(hostStatus?.vda_ok);
  const ensureOnly =
    appConfig?.host_ensure_only_display ??
    Boolean(hostStatus?.ensure_only_display);
  const headless =
    appConfig?.host_headless_mode ?? Boolean(hostStatus?.headless_mode);
  const privacyEnabled = Boolean(hostStatus?.privacy_blackout_enabled);
  const privacyReady = Boolean(
    hostStatus?.privacy_mode_ready && vdaOk && ensureOnly && headless
  );
  const autoPairSameTailnet =
    hostStatus?.auto_pair_same_tailnet ??
    appConfig?.auto_pair_same_tailnet ??
    true;
  const unattended = tailscaleStatus?.unattended_enabled ?? null;
  const pendingPairs = hostStatus?.pending_pair_requests ?? [];
  const pairedClients = hostStatus?.paired_clients ?? [];

  const handleCopyIp = async () => {
    if (!selfNode?.tailscale_ip) return;
    try {
      await navigator.clipboard.writeText(selfNode.tailscale_ip);
      setCopiedIp(true);
      onNotify(`已复制本机地址 ${selfNode.tailscale_ip}`);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedIp(false);
        copyTimerRef.current = null;
      }, 1800);
    } catch {
      onNotify("剪贴板不可用");
    }
  };

  const handleRevoke = async (hostIp: string) => {
    setRevokingIp(hostIp);
    try {
      await onRevokePairedClient(hostIp);
    } finally {
      setRevokingIp(null);
    }
  };

  const handleQuickReject = async (req: PendingPairRequest) => {
    setRejectingId(req.request_id);
    try {
      await rejectIncomingPair(req.request_id);
      onPairRejected(req);
    } catch (err) {
      onNotify(
        `拒绝请求失败：${err instanceof Error ? err.message : String(err)}`
      );
    } finally {
      setRejectingId(null);
    }
  };

  return (
    <div className="space-y-5">
      {/* Page Title */}
      <div>
        <h1 className="text-[22px] font-bold tracking-tight text-slate-900 dark:text-slate-100">
          本机被控
        </h1>
        <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
          管理本机的远程访问权限、隐私防窥与已授权控制设备
        </p>
      </div>

      {/* Hero Status Card (UU远程 / ToDesk signature "This PC" banner) */}
      <div className="pd-card relative overflow-hidden p-6">
        <div
          className={`pointer-events-none absolute inset-x-0 top-0 h-1 ${
            running
              ? "bg-gradient-to-r from-blue-600 via-blue-500 to-emerald-500"
              : "bg-slate-200 dark:bg-white/[0.06]"
          }`}
        />

        <div className="flex flex-wrap items-center justify-between gap-6">
          {/* Left: Device Identity + Large IP + Copy */}
          <div className="flex items-center gap-4">
            <div
              className={`flex h-14 w-14 shrink-0 items-center justify-center rounded-2xl ${
                running
                  ? "bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400"
                  : "bg-slate-100 text-slate-400 dark:bg-white/[0.06] dark:text-slate-500"
              }`}
            >
              <Laptop className="h-7 w-7" />
            </div>

            <div>
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-sm font-semibold text-slate-700 dark:text-slate-200">
                  {selfName}
                </span>
                <span
                  className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-[11px] font-medium ${
                    running
                      ? "bg-emerald-50 text-emerald-700 dark:bg-emerald-500/15 dark:text-emerald-400"
                      : "bg-slate-100 text-slate-500 dark:bg-white/[0.06] dark:text-slate-400"
                  }`}
                >
                  <span
                    className={`h-1.5 w-1.5 rounded-full ${
                      running ? "bg-emerald-500" : "bg-slate-400"
                    }`}
                  />
                  <span>{running ? "服务运行中 · 等待连接" : "已关闭被控"}</span>
                </span>
                {(hostStatus?.active_client_count ?? 0) > 0 && (
                  <span className="tabular-metric rounded-full bg-blue-50 px-2.5 py-0.5 text-[11px] font-semibold text-blue-700 dark:bg-blue-500/15 dark:text-blue-300">
                    {hostStatus?.active_client_count} 台正在控制
                  </span>
                )}
              </div>

              <div className="mt-2 flex flex-wrap items-center gap-2.5">
                <span className="tabular-metric font-mono text-2xl font-bold tracking-tight text-slate-900 dark:text-white">
                  {selfIp}
                </span>
                {selfNode?.tailscale_ip && (
                  <button
                    type="button"
                    onClick={handleCopyIp}
                    className="inline-flex items-center gap-1.5 rounded-xl border border-slate-200 bg-slate-50 px-3 py-1.5 text-xs font-medium text-slate-700 transition hover:border-blue-300 hover:bg-blue-50 hover:text-blue-700 dark:border-white/[0.1] dark:bg-[#202430] dark:text-slate-200 dark:hover:border-blue-500/40 dark:hover:text-blue-300"
                  >
                    {copiedIp ? (
                      <>
                        <Check className="h-3.5 w-3.5 text-emerald-500" />
                        <span>已复制</span>
                      </>
                    ) : (
                      <>
                        <Copy className="h-3.5 w-3.5" />
                        <span>复制地址</span>
                      </>
                    )}
                  </button>
                )}
              </div>
            </div>
          </div>

          {/* Right: Prominent Master Switch */}
          <div className="flex items-center gap-4 rounded-2xl border border-slate-200/80 bg-slate-50/80 px-5 py-3.5 dark:border-white/[0.07] dark:bg-[#111319]">
            <div>
              <div className="text-[13px] font-semibold text-slate-900 dark:text-slate-100">
                允许远程控制本机
              </div>
              <div className="mt-0.5 text-[11px] text-slate-500 dark:text-slate-400">
                {running ? "已开放加密通道，随时可接入" : "开启后其他设备可连接此电脑"}
              </div>
            </div>

            <button
              type="button"
              role="switch"
              aria-checked={allowRemote}
              disabled={togglingService}
              onClick={() => onToggleAllowRemote(!allowRemote)}
              className={`relative inline-flex h-7 w-12 shrink-0 cursor-pointer items-center rounded-full transition-colors disabled:opacity-50 ${
                allowRemote
                  ? "bg-blue-600 dark:bg-blue-500"
                  : "bg-slate-300 dark:bg-slate-700"
              }`}
            >
              <span
                className={`inline-flex h-5 w-5 transform items-center justify-center rounded-full bg-white shadow transition-transform ${
                  allowRemote ? "translate-x-[24px]" : "translate-x-[4px]"
                }`}
              >
                {togglingService && (
                  <Loader2 className="h-3 w-3 animate-spin text-blue-600" />
                )}
              </span>
            </button>
          </div>
        </div>

        {/* Legacy Port Conflict Advisory */}
        {hostStatus?.legacy_conflict && (
          <div className="mt-4 flex items-start gap-2.5 rounded-xl border border-amber-200 bg-amber-50/80 px-4 py-3 text-xs text-amber-800 dark:border-amber-500/25 dark:bg-amber-500/10 dark:text-amber-200">
            <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-amber-500" />
            <span>{hostStatus.legacy_conflict}</span>
          </div>
        )}
      </div>

      {/* Pending Pair Requests Card (when > 0) */}
      {pendingPairs.length > 0 && (
        <div className="rounded-2xl border border-amber-200 bg-amber-50/60 p-5 dark:border-amber-500/30 dark:bg-amber-500/[0.08]">
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-2 text-sm font-semibold text-amber-900 dark:text-amber-200">
              <KeyRound className="h-4 w-4 text-amber-600 dark:text-amber-400" />
              <span>待审批的配对请求 ({pendingPairs.length})</span>
            </div>
            <span className="text-xs text-amber-700/80 dark:text-amber-300/80">
              核对对端 4 位 PIN 后方可授权
            </span>
          </div>

          <div className="mt-3.5 space-y-2.5">
            {pendingPairs.map((req) => (
              <div
                key={req.request_id}
                className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-amber-200/80 bg-white px-4 py-3 shadow-sm dark:border-white/[0.08] dark:bg-[#171A21]"
              >
                <div className="min-w-0 space-y-0.5">
                  <div className="flex items-center gap-2">
                    <span className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                      {req.client_name}
                    </span>
                    <span className="tabular-metric rounded-md bg-slate-100 px-2 py-0.5 font-mono text-[11px] font-medium text-slate-600 dark:bg-white/[0.07] dark:text-slate-300">
                      {req.client_ip}
                    </span>
                  </div>
                  <div className="tabular-metric flex items-center gap-1.5 font-mono text-[11px] text-slate-400">
                    <Fingerprint className="h-3 w-3 text-blue-500" />
                    <span>{shortenFingerprint(req.client_cert_fingerprint)}</span>
                  </div>
                </div>

                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    disabled={rejectingId === req.request_id}
                    onClick={() => handleQuickReject(req)}
                    className="inline-flex items-center gap-1 rounded-xl border border-slate-200 bg-white px-3 py-1.5 text-xs font-medium text-slate-600 transition hover:border-rose-200 hover:bg-rose-50 hover:text-rose-600 disabled:opacity-50 dark:border-white/[0.1] dark:bg-[#202430] dark:text-slate-300 dark:hover:bg-rose-500/15 dark:hover:text-rose-300"
                  >
                    {rejectingId === req.request_id ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <XCircle className="h-3.5 w-3.5" />
                    )}
                    <span>拒绝</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => onReviewPendingPair(req)}
                    className="inline-flex items-center gap-1.5 rounded-xl bg-blue-600 px-3.5 py-1.5 text-xs font-semibold text-white shadow-sm shadow-blue-600/20 transition hover:bg-blue-700"
                  >
                    <ShieldCheck className="h-3.5 w-3.5" />
                    <span>核对 PIN 并批准</span>
                  </button>
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* Main 2-Column Settings & Paired Clients */}
      <div className="grid grid-cols-1 gap-5 lg:grid-cols-12">
        {/* Left 7 Cols: Security, Privacy & Display Controls */}
        <div className="space-y-5 lg:col-span-7">
          <div className="pd-card overflow-hidden">
            <div className="border-b border-slate-100 px-5 py-3.5 dark:border-white/[0.06]">
              <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                隐私与配对策略
              </h2>
            </div>

            <div className="divide-y divide-slate-100 dark:divide-white/[0.06]">
              <SettingToggleRow
                icon={<EyeOff className="h-4 w-4 text-blue-600 dark:text-blue-400" />}
                title="隐私防窥黑屏"
                description={
                  privacyReady
                    ? "远程连接时自动熄灭本机物理屏幕，保护办公隐私"
                    : "需开启被控服务且虚拟显示器处于独占无头模式后方可启用"
                }
                checked={privacyEnabled}
                disabled={togglingPrivacy || (!privacyReady && !privacyEnabled)}
                onChange={onTogglePrivacy}
              />

              <SettingToggleRow
                icon={<Zap className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />}
                title="同账号免密配对"
                description="同一 Tailscale 账号下的自有设备首次连接时自动完成证书绑定，无需手动输入 PIN"
                checked={autoPairSameTailnet}
                disabled={togglingAutoPair}
                onChange={onToggleAutoPair}
              />

              <SettingToggleRow
                icon={
                  <MonitorSmartphone className="h-4 w-4 text-indigo-600 dark:text-indigo-400" />
                }
                title="自动匹配控制端分辨率"
                description="连接时由虚拟显示器独占输出，断连后自动恢复本机物理屏幕排列"
                checked={ensureOnly}
                onChange={(v) =>
                  onUpdateVirtualDisplayConfig("host_ensure_only_display", v)
                }
              />

              <SettingToggleRow
                icon={<Laptop className="h-4 w-4 text-slate-500 dark:text-slate-400" />}
                title="无头熄屏兼容模式"
                description="本机未接显示器或合盖熄屏时保持虚拟桌面正常渲染"
                checked={headless}
                onChange={(v) =>
                  onUpdateVirtualDisplayConfig("host_headless_mode", v)
                }
              />
            </div>
          </div>

          {/* Unattended Running Tips */}
          <div className="pd-card p-5">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Lock className="h-4 w-4 text-slate-500 dark:text-slate-400" />
                <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                  锁屏与无人值守说明
                </h2>
              </div>
              <span
                className={`rounded-full px-2.5 py-0.5 text-[11px] font-medium ${
                  unattended === true
                    ? "bg-emerald-50 text-emerald-700 dark:bg-emerald-500/15 dark:text-emerald-400"
                    : unattended === false
                      ? "bg-amber-50 text-amber-700 dark:bg-amber-500/15 dark:text-amber-400"
                      : "bg-slate-100 text-slate-500 dark:bg-white/[0.06] dark:text-slate-400"
                }`}
              >
                无人值守：
                {unattended === true
                  ? "已开启"
                  : unattended === false
                    ? "未开启"
                    : "未知"}
              </span>
            </div>

            <div className="mt-3.5 grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div className="pd-inset p-3.5">
                <div className="text-xs font-semibold text-slate-800 dark:text-slate-200">
                  锁屏状态 (Win + L)
                </div>
                <p className="mt-1 text-[11px] leading-relaxed text-slate-500 dark:text-slate-400">
                  系统服务保持在线，控制端可直接连入并输入锁屏密码恢复工作区。
                </p>
              </div>
              <div className="pd-inset p-3.5">
                <div className="text-xs font-semibold text-slate-800 dark:text-slate-200">
                  重启未登录桌面
                </div>
                <p className="mt-1 text-[11px] leading-relaxed text-slate-500 dark:text-slate-400">
                  在 Tailscale 客户端勾选「Run unattended」即可实现开机即上线。
                </p>
              </div>
            </div>
          </div>
        </div>

        {/* Right 5 Cols: Paired Authorized Clients */}
        <div className="lg:col-span-5">
          <div className="pd-card flex h-full flex-col overflow-hidden">
            <div className="flex items-center justify-between border-b border-slate-100 px-5 py-3.5 dark:border-white/[0.06]">
              <div className="flex items-center gap-2">
                <ShieldCheck className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />
                <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                  已授权控制端
                </h2>
              </div>
              <span className="tabular-metric rounded-full bg-slate-100 px-2.5 py-0.5 text-[11px] font-medium text-slate-600 dark:bg-white/[0.06] dark:text-slate-300">
                {pairedClients.length} 台
              </span>
            </div>

            <div className="flex-1 p-4">
              {pairedClients.length === 0 ? (
                <div className="flex h-full min-h-[200px] flex-col items-center justify-center rounded-xl border border-dashed border-slate-200 px-4 py-8 text-center dark:border-white/[0.08]">
                  <ShieldCheck className="h-7 w-7 text-slate-300 dark:text-slate-600" />
                  <p className="mt-2.5 text-xs font-medium text-slate-600 dark:text-slate-300">
                    暂无已授权设备
                  </p>
                  <p className="mt-1 text-[11px] text-slate-400 dark:text-slate-500">
                    完成配对的控制设备将显示在此处，随时可撤销
                  </p>
                </div>
              ) : (
                <div className="space-y-2.5">
                  {pairedClients.map((client) => (
                    <div
                      key={`${client.host_ip}-${client.cert_fingerprint}`}
                      className="flex items-center justify-between gap-3 rounded-xl border border-slate-200/80 bg-slate-50/70 px-3.5 py-3 dark:border-white/[0.06] dark:bg-[#111319]"
                    >
                      <div className="min-w-0">
                        <div className="flex items-center gap-2">
                          <span className="truncate text-[13px] font-semibold text-slate-900 dark:text-slate-100">
                            {client.host_name}
                          </span>
                          <span className="tabular-metric font-mono text-[11px] text-blue-600 dark:text-blue-400">
                            {client.host_ip}
                          </span>
                        </div>
                        <div className="tabular-metric mt-0.5 truncate font-mono text-[10px] text-slate-400 dark:text-slate-500">
                          {shortenFingerprint(client.cert_fingerprint)}
                        </div>
                      </div>

                      <button
                        type="button"
                        disabled={revokingIp === client.host_ip}
                        onClick={() => handleRevoke(client.host_ip)}
                        className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-[11px] font-medium text-slate-600 transition hover:border-rose-200 hover:bg-rose-50 hover:text-rose-600 disabled:opacity-50 dark:border-white/[0.08] dark:bg-[#1B1F2A] dark:text-slate-300 dark:hover:border-rose-500/30 dark:hover:bg-rose-500/15 dark:hover:text-rose-300"
                      >
                        {revokingIp === client.host_ip ? (
                          <Loader2 className="h-3 w-3 animate-spin" />
                        ) : (
                          <Trash2 className="h-3 w-3" />
                        )}
                        <span>撤销</span>
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </div>

            {/* Subtle Service Info Footer */}
            <div className="flex flex-wrap items-center justify-between gap-2 border-t border-slate-100 bg-slate-50/60 px-5 py-3 text-[11px] text-slate-500 dark:border-white/[0.06] dark:bg-[#13161D] dark:text-slate-400">
              <span className="tabular-metric">
                端口 TCP {hostStatus?.listen_port ?? 47989} · 虚拟屏{" "}
                {vdaOk ? "就绪" : "待检"}
              </span>
              <span>零外部管理后台 · 本地证书绑定</span>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
};

interface SettingToggleRowProps {
  icon: React.ReactNode;
  title: string;
  description: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (next: boolean) => void;
}

const SettingToggleRow: React.FC<SettingToggleRowProps> = ({
  icon,
  title,
  description,
  checked,
  disabled,
  onChange,
}) => (
  <div className="flex items-center justify-between gap-4 px-5 py-4">
    <div className="flex items-start gap-3">
      <div className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-slate-100/90 dark:bg-white/[0.05]">
        {icon}
      </div>
      <div>
        <div className="text-[13px] font-semibold text-slate-900 dark:text-slate-100">
          {title}
        </div>
        <p className="mt-0.5 text-xs leading-relaxed text-slate-500 dark:text-slate-400">
          {description}
        </p>
      </div>
    </div>

    <button
      type="button"
      role="switch"
      aria-checked={checked}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={`relative inline-flex h-6 w-10 shrink-0 cursor-pointer items-center rounded-full transition-colors disabled:cursor-not-allowed disabled:opacity-40 ${
        checked
          ? "bg-blue-600 dark:bg-blue-500"
          : "bg-slate-200 dark:bg-slate-700"
      }`}
    >
      <span
        className={`inline-block h-4 w-4 transform rounded-full bg-white shadow-sm transition-transform ${
          checked ? "translate-x-[21px]" : "translate-x-[3px]"
        }`}
      />
    </button>
  </div>
);
