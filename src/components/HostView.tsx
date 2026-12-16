import React, { useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  EyeOff,
  KeyRound,
  KeyboardOff,
  Loader2,
  Lock,
  Volume2,
  VolumeX,
  Zap,
} from "lucide-react";
import type {
  AppConfig,
  HostPrivacyPolicyPatch,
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
  updatingPrivacyPolicy: boolean;
  togglingAutoPair: boolean;
  onToggleAllowRemote: (enabled: boolean) => void;
  onUpdatePrivacyPolicy: (
    patch: HostPrivacyPolicyPatch,
    successMessage?: string
  ) => void;
  onToggleAutoPair: (enabled: boolean) => void;
  onReviewPendingPair: (req: PendingPairRequest) => void;
  onPairRejected: (req: PendingPairRequest) => void;
  onRevokePairedClient: (hostIp: string) => Promise<void>;
  onNotify: (msg: string) => void;
}

const LOCK_DELAY_OPTIONS: { value: number; label: string }[] = [
  { value: 0, label: "立即" },
  { value: 5, label: "5s" },
  { value: 15, label: "15s" },
  { value: 30, label: "30s" },
];

function shortenFingerprint(fp: string): string {
  if (fp.length <= 26) return fp;
  return `${fp.slice(0, 14)}…${fp.slice(-8)}`;
}

export const HostView: React.FC<HostViewProps> = ({
  hostStatus,
  tailscaleStatus,
  appConfig,
  togglingService,
  updatingPrivacyPolicy,
  togglingAutoPair,
  onToggleAllowRemote,
  onUpdatePrivacyPolicy,
  onToggleAutoPair,
  onReviewPendingPair,
  onPairRejected,
  onRevokePairedClient,
  onNotify,
}) => {
  const [copiedIp, setCopiedIp] = useState(false);
  const [revokingIp, setRevokingIp] = useState<string | null>(null);
  const [rejectingId, setRejectingId] = useState<string | null>(null);
  const [advancedOpen, setAdvancedOpen] = useState(false);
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
    hostStatus?.ensure_only_display ??
    appConfig?.host_ensure_only_display ??
    true;
  const headless =
    hostStatus?.headless_mode ?? appConfig?.host_headless_mode ?? true;
  const privacyEnabled =
    hostStatus?.privacy_blackout_enabled ??
    appConfig?.host_privacy_blackout ??
    false;
  const privacyReady = Boolean(
    hostStatus?.privacy_mode_ready && vdaOk && ensureOnly && headless
  );
  const strictPrivacyMode =
    hostStatus?.strict_privacy_mode ??
    appConfig?.host_strict_privacy_mode ??
    false;
  const muteHostAudio =
    hostStatus?.mute_host_audio ?? appConfig?.host_mute_audio ?? false;
  const mutePreferVirtualSink =
    hostStatus?.mute_prefer_virtual_sink ??
    appConfig?.host_mute_prefer_virtual_sink ??
    true;
  const lockOnDisconnect =
    hostStatus?.lock_on_disconnect ??
    appConfig?.host_lock_on_disconnect ??
    false;
  const lockDelaySecs =
    hostStatus?.lock_on_disconnect_delay_secs ??
    appConfig?.host_lock_on_disconnect_delay_secs ??
    0;
  const blockLocalInput =
    hostStatus?.block_local_input ?? appConfig?.host_block_local_input ?? false;
  const localInputBlockedActive = Boolean(
    hostStatus?.local_input_blocked_active
  );
  const virtualAudioDetected = Boolean(hostStatus?.virtual_audio_detected);
  const virtualAudioName = hostStatus?.virtual_audio_name ?? null;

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
    <div className="pd-view-enter space-y-5">
      {/* Page Title */}
      <h1 className="text-[22px] font-semibold tracking-[-0.025em] text-slate-900 dark:text-slate-50">
        本机被控
      </h1>

      {/* Clean Single-Layer Hero Card (No gradient bar, no nested switch box) */}
      <div className="pd-card p-5">
        <div className="flex flex-wrap items-center justify-between gap-5">
          {/* Left: Host Identity + Direct Click-to-Copy Monospace IP */}
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2 text-xs">
              <span className="font-medium text-slate-600 dark:text-slate-300">
                {selfName}
              </span>
              <span className="text-slate-300 dark:text-slate-600">·</span>
              <span className="inline-flex items-center gap-1.5 text-slate-500 dark:text-slate-400">
                <span
                  className={`h-1.5 w-1.5 rounded-full ${
                    running
                      ? "bg-emerald-500"
                      : "bg-slate-300 dark:bg-slate-600"
                  }`}
                />
                <span>{running ? "运行中" : "已关闭"}</span>
              </span>
              {(hostStatus?.active_client_count ?? 0) > 0 && (
                <>
                  <span className="text-slate-300 dark:text-slate-600">·</span>
                  <span className="tabular-metric font-medium text-blue-600 dark:text-blue-400">
                    {hostStatus?.active_client?.device_name
                      ? `正被 ${hostStatus.active_client.device_name} 远控`
                      : `${hostStatus?.active_client_count} 台连接中`}
                  </span>
                </>
              )}
            </div>

            <div className="mt-1.5 flex items-center gap-2">
              {selfNode?.tailscale_ip ? (
                <button
                  type="button"
                  onClick={handleCopyIp}
                  title="点击复制本机地址"
                  className="group inline-flex items-center gap-2 rounded-lg py-0.5 text-left transition hover:text-blue-600 dark:hover:text-blue-400"
                >
                  <span className="tabular-metric font-mono text-[22px] font-semibold tracking-tight text-slate-900 transition group-hover:text-blue-600 dark:text-white dark:group-hover:text-blue-400">
                    {selfIp}
                  </span>
                  {copiedIp ? (
                    <span className="inline-flex items-center gap-1 text-xs font-medium text-emerald-600 dark:text-emerald-400">
                      <Check className="h-3.5 w-3.5" />
                      <span>已复制</span>
                    </span>
                  ) : (
                    <Copy className="h-3.5 w-3.5 text-slate-400 opacity-0 transition group-hover:opacity-100" />
                  )}
                </button>
              ) : (
                <span className="tabular-metric font-mono text-[20px] font-semibold text-slate-400 dark:text-slate-500">
                  {selfIp}
                </span>
              )}
            </div>
          </div>

          {/* Right: Unboxed Master Switch */}
          <label className="inline-flex cursor-pointer items-center gap-3">
            <span className="text-[13px] font-medium text-slate-700 dark:text-slate-200">
              允许远程控制
            </span>
            <button
              type="button"
              role="switch"
              aria-checked={allowRemote}
              disabled={togglingService}
              onClick={() => onToggleAllowRemote(!allowRemote)}
              className={`relative inline-flex h-6 w-11 shrink-0 cursor-pointer items-center rounded-full transition-colors disabled:opacity-50 ${
                allowRemote
                  ? "bg-blue-600 dark:bg-blue-500"
                  : "bg-slate-200 dark:bg-slate-700"
              }`}
            >
              <span
                className={`inline-flex h-4 w-4 transform items-center justify-center rounded-full bg-white shadow-sm transition-transform ${
                  allowRemote ? "translate-x-[24px]" : "translate-x-[4px]"
                }`}
              >
                {togglingService && (
                  <Loader2 className="h-2.5 w-2.5 animate-spin text-blue-600" />
                )}
              </span>
            </button>
          </label>
        </div>

        {/* Legacy Port Conflict Advisory */}
        {hostStatus?.legacy_conflict && (
          <div className="mt-3.5 flex items-start gap-2 rounded-lg bg-amber-500/[0.08] px-3 py-2 text-xs text-amber-800 dark:text-amber-200">
            <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-amber-500" />
            <span>{hostStatus.legacy_conflict}</span>
          </div>
        )}
      </div>

      {/* Pending Pair Requests (Single-layer amber card, no nested white sub-cards) */}
      {pendingPairs.length > 0 && (
        <div className="overflow-hidden rounded-xl border border-amber-500/30 bg-amber-500/[0.06] dark:bg-amber-500/[0.08]">
          <div className="flex items-center justify-between border-b border-amber-500/15 px-4 py-2.5">
            <div className="flex items-center gap-2 text-xs font-semibold text-amber-900 dark:text-amber-200">
              <KeyRound className="h-3.5 w-3.5 text-amber-600 dark:text-amber-400" />
              <span>待审批配对 ({pendingPairs.length})</span>
            </div>
          </div>

          <div className="divide-y divide-amber-500/15">
            {pendingPairs.map((req) => (
              <div
                key={req.request_id}
                className="flex flex-wrap items-center justify-between gap-3 px-4 py-2.5"
              >
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-[13px] font-medium text-slate-900 dark:text-slate-100">
                      {req.client_name}
                    </span>
                    <span className="tabular-metric font-mono text-[11.5px] text-slate-500 dark:text-slate-400">
                      {req.client_ip}
                    </span>
                    <span
                      title={req.client_cert_fingerprint}
                      className="tabular-metric font-mono text-[11px] text-slate-400 dark:text-slate-500"
                    >
                      {shortenFingerprint(req.client_cert_fingerprint)}
                    </span>
                  </div>
                </div>

                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    disabled={rejectingId === req.request_id}
                    onClick={() => handleQuickReject(req)}
                    className="inline-flex h-7 items-center gap-1 rounded-lg px-2.5 text-xs font-medium text-slate-600 transition hover:bg-rose-500/10 hover:text-rose-600 disabled:opacity-50 dark:text-slate-300 dark:hover:text-rose-400"
                  >
                    {rejectingId === req.request_id && (
                      <Loader2 className="h-3 w-3 animate-spin" />
                    )}
                    <span>拒绝</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => onReviewPendingPair(req)}
                    className="inline-flex h-7 items-center rounded-lg bg-blue-600 px-3 text-xs font-medium text-white transition hover:bg-blue-700 dark:bg-blue-500 dark:hover:bg-blue-400"
                  >
                    批准
                  </button>
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* Main 2-Column Workspace: Left 7 Cols (Privacy + Access/Display), Right 5 Cols (Authorized Devices) */}
      <div className="grid grid-cols-1 gap-5 lg:grid-cols-12">
        {/* Left 7 Cols */}
        <div className="space-y-5 lg:col-span-7">
          {/* Section 1: Privacy Protection (Progressive Disclosure) */}
          <div>
            <div className="mb-2 flex items-center justify-between px-0.5">
              <div className="flex items-center gap-2">
                <span className="pd-section-label">隐私保护</span>
                {updatingPrivacyPolicy && (
                  <Loader2 className="h-3 w-3 animate-spin text-blue-500" />
                )}
              </div>
              <kbd
                title="串流中快捷键一键切换防窥状态"
                className="pd-kbd hidden sm:inline-block"
              >
                Ctrl+Alt+Shift+P
              </kbd>
            </div>

            <div className="pd-card divide-y divide-slate-900/[0.06] overflow-hidden dark:divide-white/[0.06]">
              {/* 1. Privacy Blackout */}
              <div className="px-4 py-3.5">
                <ToggleRow
                  icon={<EyeOff className="h-4 w-4" />}
                  title="防窥黑屏"
                  hint="连接时熄灭物理屏"
                  meta={
                    privacyEnabled && !privacyReady ? (
                      <span className="text-[11px] font-medium text-amber-600 dark:text-amber-400">
                        虚拟屏待就绪
                      </span>
                    ) : null
                  }
                  checked={privacyEnabled}
                  disabled={updatingPrivacyPolicy}
                  onChange={(next) =>
                    onUpdatePrivacyPolicy(
                      { privacy_blackout_enabled: next },
                      next ? "已开启防窥黑屏" : "已关闭防窥黑屏"
                    )
                  }
                />

                {privacyEnabled && (
                  <div className="mt-3 ml-6 flex items-center justify-between gap-3 border-l border-slate-900/[0.08] pl-3.5 dark:border-white/[0.08]">
                    <div className="min-w-0">
                      <div className="text-xs font-medium text-slate-700 dark:text-slate-200">
                        严格校验
                      </div>
                      <p className="mt-0.5 text-[11px] text-slate-400 dark:text-slate-500">
                        虚拟屏异常时拒绝回退物理屏
                      </p>
                    </div>
                    <ToggleSwitch
                      checked={strictPrivacyMode}
                      disabled={updatingPrivacyPolicy}
                      size="sm"
                      onChange={(next) =>
                        onUpdatePrivacyPolicy(
                          { strict_privacy_mode: next },
                          next ? "已开启严格防窥校验" : "已关闭严格防窥校验"
                        )
                      }
                    />
                  </div>
                )}
              </div>

              {/* 2. Mute Host Audio */}
              <div className="px-4 py-3.5">
                <ToggleRow
                  icon={
                    muteHostAudio ? (
                      <VolumeX className="h-4 w-4" />
                    ) : (
                      <Volume2 className="h-4 w-4" />
                    )
                  }
                  title="远程静音"
                  hint="抑制本机外放"
                  meta={
                    virtualAudioDetected ? (
                      <span
                        title={virtualAudioName ?? undefined}
                        className="text-[11px] text-slate-400 dark:text-slate-500"
                      >
                        虚拟声卡
                      </span>
                    ) : null
                  }
                  checked={muteHostAudio}
                  disabled={updatingPrivacyPolicy}
                  onChange={(next) =>
                    onUpdatePrivacyPolicy(
                      { mute_host_audio: next },
                      next ? "已开启远程静音" : "已关闭远程静音"
                    )
                  }
                />

                {muteHostAudio && (
                  <div className="mt-3 ml-6 space-y-2 border-l border-slate-900/[0.08] pl-3.5 dark:border-white/[0.08]">
                    <div className="flex items-center justify-between gap-3">
                      <div className="min-w-0">
                        <div className="text-xs font-medium text-slate-700 dark:text-slate-200">
                          优先虚拟声卡
                        </div>
                        <p className="mt-0.5 text-[11px] text-slate-400 dark:text-slate-500">
                          保留控制端声音
                        </p>
                      </div>
                      <ToggleSwitch
                        checked={mutePreferVirtualSink}
                        disabled={updatingPrivacyPolicy}
                        size="sm"
                        onChange={(next) =>
                          onUpdatePrivacyPolicy(
                            { mute_prefer_virtual_sink: next },
                            next
                              ? "已设为优先使用虚拟声卡"
                              : "已设为纯物理端点静音"
                          )
                        }
                      />
                    </div>

                    {!virtualAudioDetected && (
                      <p className="text-[11px] text-amber-600 dark:text-amber-400">
                        未检测到虚拟声卡，静音时控制端亦无声
                      </p>
                    )}
                  </div>
                )}
              </div>

              {/* 3. Lock on Disconnect */}
              <div className="px-4 py-3.5">
                <ToggleRow
                  icon={<Lock className="h-4 w-4" />}
                  title="断连自动锁屏"
                  checked={lockOnDisconnect}
                  disabled={updatingPrivacyPolicy}
                  onChange={(next) =>
                    onUpdatePrivacyPolicy(
                      { lock_on_disconnect: next },
                      next ? "已开启断连自动锁屏" : "已关闭断连自动锁屏"
                    )
                  }
                />

                {lockOnDisconnect && (
                  <div className="mt-3 ml-6 flex flex-wrap items-center justify-between gap-2 border-l border-slate-900/[0.08] pl-3.5 dark:border-white/[0.08]">
                    <span className="text-xs text-slate-500 dark:text-slate-400">
                      锁屏延迟
                    </span>
                    <div className="inline-flex items-center rounded-lg bg-slate-900/[0.04] p-0.5 dark:bg-white/[0.045]">
                      {LOCK_DELAY_OPTIONS.map((opt) => {
                        const active = lockDelaySecs === opt.value;
                        return (
                          <button
                            key={opt.value}
                            type="button"
                            disabled={updatingPrivacyPolicy}
                            onClick={() => {
                              if (active) return;
                              onUpdatePrivacyPolicy(
                                { lock_on_disconnect_delay_secs: opt.value },
                                opt.value === 0
                                  ? "已设为断连后立即锁屏"
                                  : `已设为断连 ${opt.value} 秒后锁屏`
                              );
                            }}
                            className={`tabular-metric rounded-md px-2.5 py-1 text-[11px] font-medium transition disabled:opacity-50 ${
                              active
                                ? "bg-white text-slate-900 shadow-[0_1px_2px_rgba(15,23,42,0.06)] dark:bg-[#232836] dark:text-slate-100 dark:shadow-none"
                                : "text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
                            }`}
                          >
                            {opt.label}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                )}
              </div>

              {/* 4. Block Local Input */}
              <div className="px-4 py-3.5">
                <ToggleRow
                  icon={<KeyboardOff className="h-4 w-4" />}
                  title="锁定本地键鼠"
                  hint="本机按 Ctrl+Alt+Esc 随时解锁"
                  checked={blockLocalInput}
                  disabled={updatingPrivacyPolicy}
                  onChange={(next) =>
                    onUpdatePrivacyPolicy(
                      { block_local_input: next },
                      next
                        ? "已开启锁定本地键鼠（Ctrl+Alt+Esc 随时解锁）"
                        : "已关闭锁定本地键鼠"
                    )
                  }
                />

                {blockLocalInput && (
                  <div className="mt-2.5 ml-6 border-l border-slate-900/[0.08] pl-3.5 text-[11px] text-slate-500 dark:border-white/[0.08] dark:text-slate-400">
                    {localInputBlockedActive ? (
                      <span className="font-medium text-rose-600 dark:text-rose-400">
                        当前已拦截本地输入 · 按 Ctrl+Alt+Esc 或 Ctrl+Alt+Del 解除
                      </span>
                    ) : (
                      <span>远端连入时自动生效 · 断连后自动释放</span>
                    )}
                  </div>
                )}
              </div>
            </div>
          </div>

          {/* Section 2: Access & Display (+ Collapsible Advanced Service Status) */}
          <div>
            <div className="pd-section-label mb-2 px-0.5">访问与显示</div>
            <div className="pd-card divide-y divide-slate-900/[0.06] overflow-hidden dark:divide-white/[0.06]">
              <div className="px-4 py-3.5">
                <ToggleRow
                  icon={<Zap className="h-4 w-4" />}
                  title="同账号免密配对"
                  hint="同 Tailscale 账号免 PIN 自动绑定"
                  checked={autoPairSameTailnet}
                  disabled={togglingAutoPair}
                  onChange={onToggleAutoPair}
                />
              </div>

              <div className="px-4 py-3">
                <button
                  type="button"
                  onClick={() => setAdvancedOpen((v) => !v)}
                  className="flex w-full items-center justify-between text-xs font-medium text-slate-500 transition hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
                >
                  <span>高级显示与服务状态</span>
                  {advancedOpen ? (
                    <ChevronDown className="h-3.5 w-3.5" />
                  ) : (
                    <ChevronRight className="h-3.5 w-3.5" />
                  )}
                </button>

                {advancedOpen && (
                  <div className="mt-3 space-y-3 border-t border-slate-900/[0.06] pt-3 dark:border-white/[0.06]">
                    <div className="flex items-center justify-between gap-3">
                      <div>
                        <div className="text-[13px] font-medium text-slate-800 dark:text-slate-200">
                          自动匹配控制端分辨率
                        </div>
                        <div className="mt-0.5 text-[11px] text-slate-400 dark:text-slate-500">
                          连入时由虚拟屏独占输出
                        </div>
                      </div>
                      <ToggleSwitch
                        checked={ensureOnly}
                        disabled={updatingPrivacyPolicy}
                        size="sm"
                        onChange={(v) =>
                          onUpdatePrivacyPolicy(
                            { ensure_only_display: v },
                            v
                              ? "已开启自动匹配控制端分辨率"
                              : "已关闭自动匹配控制端分辨率"
                          )
                        }
                      />
                    </div>

                    <div className="flex items-center justify-between gap-3">
                      <div>
                        <div className="text-[13px] font-medium text-slate-800 dark:text-slate-200">
                          无头熄屏兼容
                        </div>
                        <div className="mt-0.5 text-[11px] text-slate-400 dark:text-slate-500">
                          未接显示器或合盖时保持渲染
                        </div>
                      </div>
                      <ToggleSwitch
                        checked={headless}
                        disabled={updatingPrivacyPolicy}
                        size="sm"
                        onChange={(v) =>
                          onUpdatePrivacyPolicy(
                            { headless_mode: v },
                            v ? "已开启无头熄屏兼容" : "已关闭无头熄屏兼容"
                          )
                        }
                      />
                    </div>

                    <div className="pd-inset tabular-metric px-3 py-2 font-mono text-[11px] text-slate-500 dark:text-slate-400">
                      TCP {hostStatus?.listen_port ?? 47989} · 虚拟屏{" "}
                      {vdaOk ? "就绪" : "异常"} · 虚拟声卡{" "}
                      {virtualAudioDetected ? "就绪" : "无"} · 无人值守{" "}
                      {unattended === true
                        ? "已开启"
                        : unattended === false
                          ? "未开启"
                          : "未知"}
                    </div>
                  </div>
                )}
              </div>
            </div>
          </div>
        </div>

        {/* Right 5 Cols: Authorized Devices (Clean Divider List, No Nested Cards) */}
        <div className="lg:col-span-5">
          <div className="pd-section-label mb-2 px-0.5">
            已授权设备 ({pairedClients.length})
          </div>

          <div className="pd-card overflow-hidden">
            {pairedClients.length === 0 ? (
              <div className="px-4 py-12 text-center text-xs text-slate-400 dark:text-slate-500">
                暂无已授权设备
              </div>
            ) : (
              <div className="divide-y divide-slate-900/[0.06] dark:divide-white/[0.06]">
                {pairedClients.map((client) => (
                  <div
                    key={`${client.host_ip}-${client.cert_fingerprint}`}
                    className="flex items-center justify-between gap-3 px-4 py-3"
                  >
                    <div className="min-w-0">
                      <div className="flex items-center gap-2">
                        <span className="truncate text-[13px] font-medium text-slate-900 dark:text-slate-100">
                          {client.host_name}
                        </span>
                        <span className="tabular-metric shrink-0 font-mono text-[11.5px] text-slate-500 dark:text-slate-400">
                          {client.host_ip}
                        </span>
                      </div>
                      <div
                        title={client.cert_fingerprint}
                        className="tabular-metric mt-0.5 truncate font-mono text-[10.5px] text-slate-400 dark:text-slate-500"
                      >
                        {shortenFingerprint(client.cert_fingerprint)}
                      </div>
                    </div>

                    <button
                      type="button"
                      disabled={revokingIp === client.host_ip}
                      onClick={() => handleRevoke(client.host_ip)}
                      className="inline-flex shrink-0 items-center gap-1 rounded-md px-2 py-1 text-xs font-medium text-slate-400 transition hover:bg-rose-500/[0.08] hover:text-rose-600 disabled:opacity-50 dark:text-slate-500 dark:hover:bg-rose-500/15 dark:hover:text-rose-400"
                    >
                      {revokingIp === client.host_ip && (
                        <Loader2 className="h-3 w-3 animate-spin" />
                      )}
                      <span>撤销</span>
                    </button>
                  </div>
                ))}
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};

const ToggleSwitch: React.FC<{
  checked: boolean;
  disabled?: boolean;
  size?: "md" | "sm";
  onChange: (next: boolean) => void;
}> = ({ checked, disabled, size = "md", onChange }) => (
  <button
    type="button"
    role="switch"
    aria-checked={checked}
    disabled={disabled}
    onClick={() => onChange(!checked)}
    className={`relative inline-flex shrink-0 cursor-pointer items-center rounded-full transition-colors disabled:cursor-not-allowed disabled:opacity-40 ${
      size === "sm" ? "h-[18px] w-8" : "h-5 w-9"
    } ${
      checked
        ? "bg-blue-600 dark:bg-blue-500"
        : "bg-slate-200 dark:bg-slate-700"
    }`}
  >
    <span
      className={`inline-block transform rounded-full bg-white shadow-sm transition-transform ${
        size === "sm"
          ? `h-3.5 w-3.5 ${checked ? "translate-x-[16px]" : "translate-x-[2px]"}`
          : `h-3.5 w-3.5 ${checked ? "translate-x-[19px]" : "translate-x-[3px]"}`
      }`}
    />
  </button>
);

interface ToggleRowProps {
  icon: React.ReactNode;
  title: string;
  hint?: string;
  meta?: React.ReactNode;
  checked: boolean;
  disabled?: boolean;
  onChange: (next: boolean) => void;
}

const ToggleRow: React.FC<ToggleRowProps> = ({
  icon,
  title,
  hint,
  meta,
  checked,
  disabled,
  onChange,
}) => (
  <div className="flex items-center justify-between gap-4">
    <div className="flex min-w-0 items-start gap-2.5">
      <span className="mt-0.5 shrink-0 text-slate-400 dark:text-slate-500">
        {icon}
      </span>
      <div className="min-w-0">
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-[13px] font-medium text-slate-900 dark:text-slate-100">
            {title}
          </span>
          {meta}
        </div>
        {hint && (
          <p className="mt-0.5 text-[11.5px] text-slate-500 dark:text-slate-400">
            {hint}
          </p>
        )}
      </div>
    </div>

    <ToggleSwitch checked={checked} disabled={disabled} onChange={onChange} />
  </div>
);
