import React, { useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  EyeOff,
  FileText,
  Fingerprint,
  KeyRound,
  Loader2,
  Lock,
  MonitorSmartphone,
  Play,
  Power,
  Server,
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

interface HostPanelProps {
  inDrawer?: boolean;
  hostStatus: UnifiedHostStatus | null;
  tailscaleStatus: TailscaleStatus | null;
  appConfig: AppConfig | null;
  togglingService: boolean;
  togglingPrivacy: boolean;
  togglingAutoPair: boolean;
  onToggleService: () => void;
  onTogglePrivacy: (enabled: boolean) => void;
  onToggleAutoPair: (enabled: boolean) => void;
  onUpdateVirtualDisplayConfig: (
    key: "host_ensure_only_display" | "host_headless_mode",
    value: boolean
  ) => void;
  onReviewPendingPair: (req: PendingPairRequest) => void;
  onRevokePairedClient: (hostIp: string) => Promise<void>;
  onOpenLogCenter: () => void;
}

function shortenFingerprint(fp: string): string {
  if (fp.length <= 28) return fp;
  return `${fp.slice(0, 18)}…${fp.slice(-8)}`;
}

export const HostPanel: React.FC<HostPanelProps> = ({
  inDrawer = false,
  hostStatus,
  tailscaleStatus,
  appConfig,
  togglingService,
  togglingPrivacy,
  togglingAutoPair,
  onToggleService,
  onTogglePrivacy,
  onToggleAutoPair,
  onUpdateVirtualDisplayConfig,
  onReviewPendingPair,
  onRevokePairedClient,
  onOpenLogCenter,
}) => {
  const [revokingIp, setRevokingIp] = useState<string | null>(null);

  const running = Boolean(hostStatus?.service_running);
  const ipcConnected = Boolean(hostStatus?.ipc_connected);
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

  const handleRevoke = async (hostIp: string) => {
    setRevokingIp(hostIp);
    try {
      await onRevokePairedClient(hostIp);
    } finally {
      setRevokingIp(null);
    }
  };

  return (
    <section className="space-y-4">
      {/* Header + One-Click Start/Stop Host Service */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        {!inDrawer ? (
          <div>
            <h2 className="text-sm font-semibold tracking-tight text-slate-100">
              本机被控管理（PrismDeskService 一体化宿主）
            </h2>
            <p className="mt-0.5 text-xs text-slate-400">
              通过本机 ACL 命名管道独占管理，零外部管理后台与密码，内置虚拟屏自动接管与恢复
            </p>
          </div>
        ) : (
          <div className="text-xs text-slate-400">
            通过本机 ACL 命名管道独占管理，零外部管理后台与密码
          </div>
        )}

        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={onOpenLogCenter}
            className="inline-flex items-center gap-1.5 rounded-xl border border-white/[0.09] bg-[#111622] px-3 py-2 text-xs font-medium text-slate-200 transition hover:border-cyan-400/35 hover:text-cyan-200"
          >
            <FileText className="h-3.5 w-3.5 text-cyan-400" />
            <span>查看统一日志</span>
          </button>

          <button
            type="button"
            disabled={togglingService}
            onClick={onToggleService}
            className={`inline-flex items-center gap-2 rounded-xl px-4 py-2 text-xs font-semibold transition disabled:opacity-50 ${
              running
                ? "border border-rose-500/35 bg-rose-500/15 text-rose-200 hover:bg-rose-500/25"
                : "bg-cyan-400 text-slate-950 shadow-[0_0_24px_-6px_rgba(34,211,238,0.65)] hover:bg-cyan-300"
            }`}
          >
            {togglingService ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : running ? (
              <Power className="h-3.5 w-3.5" />
            ) : (
              <Play className="h-3.5 w-3.5 fill-current" />
            )}
            <span>
              {running ? "停止本机被控服务" : "启动本机被控服务"}
            </span>
          </button>
        </div>
      </div>

      {/* Pending In-App Pair Requests Section */}
      {pendingPairs.length > 0 && (
        <div className="space-y-2.5 rounded-2xl border border-amber-400/35 bg-gradient-to-r from-amber-500/[0.1] via-[#111622]/90 to-[#111622]/90 p-4">
          <div className="flex items-center gap-2 text-xs font-semibold text-amber-200">
            <KeyRound className="h-4 w-4 text-amber-400" />
            <span>待审批的应用内配对请求 ({pendingPairs.length})</span>
          </div>

          <div className="space-y-2">
            {pendingPairs.map((req) => (
              <div
                key={req.request_id}
                className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-white/[0.08] bg-[#0B0E14]/80 px-4 py-3"
              >
                <div className="space-y-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-xs font-semibold text-slate-100">
                      {req.client_name}
                    </span>
                    <span className="tabular-metric rounded bg-cyan-400/10 px-1.5 py-0.5 text-[11px] text-cyan-200">
                      {req.client_ip}
                    </span>
                  </div>
                  <div className="tabular-metric flex items-center gap-1.5 text-[11px] text-slate-400">
                    <Fingerprint className="h-3 w-3 text-cyan-400" />
                    <span>{shortenFingerprint(req.client_cert_fingerprint)}</span>
                  </div>
                </div>

                <button
                  type="button"
                  onClick={() => onReviewPendingPair(req)}
                  className="inline-flex items-center gap-1.5 rounded-xl bg-amber-400 px-3.5 py-2 text-xs font-semibold text-slate-950 transition hover:bg-amber-300"
                >
                  <ShieldCheck className="h-3.5 w-3.5" />
                  <span>核对 PIN 并审批</span>
                </button>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* Legacy Port Conflict Advisory */}
      {hostStatus?.legacy_conflict && (
        <div className="flex items-start gap-2.5 rounded-xl border border-amber-500/30 bg-amber-500/[0.07] px-4 py-3 text-xs text-amber-200">
          <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-amber-400" />
          <span>{hostStatus.legacy_conflict}</span>
        </div>
      )}

      {/* Main Cards Grid */}
      <div
        className={`grid grid-cols-1 gap-4 ${inDrawer ? "" : "lg:grid-cols-2"}`}
      >
        {/* Card 1: PrismDeskService & Named Pipe IPC */}
        <div className="obsidian-card rounded-2xl p-5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2.5">
              <div className="flex h-9 w-9 items-center justify-center rounded-xl border border-cyan-400/25 bg-cyan-400/10 text-cyan-300">
                <Server className="h-4 w-4" />
              </div>
              <div>
                <h3 className="text-sm font-semibold text-slate-100">
                  PrismDeskService 与 Named Pipe IPC
                </h3>
                <p className="text-[11px] text-slate-400">
                  零外部 Web 管理后台 · 本机 ACL 管道独占控制
                </p>
              </div>
            </div>
            <StatusBadge
              ok={running && ipcConnected}
              okText="运行中"
              badText={running ? "管道未连接" : "已停止"}
            />
          </div>

          <div className="mt-4 grid grid-cols-2 gap-2.5">
            <MetricTile
              label="宿主运行模式"
              value={hostStatus?.run_mode ?? "stopped"}
              ok={running}
            />
            <MetricTile
              label="Named Pipe IPC"
              value={ipcConnected ? "ACL Connected" : "Disconnected"}
              ok={ipcConnected}
            />
            <MetricTile
              label="串流监听端口"
              value={`TCP ${hostStatus?.listen_port ?? 47989}`}
              ok={running}
            />
            <MetricTile
              label="当前活跃控制端"
              value={`${hostStatus?.active_client_count ?? 0} 台`}
              ok={true}
            />
          </div>

          <div className="mt-3 rounded-xl border border-white/[0.06] bg-[#0B0E14]/70 px-3 py-2 text-[11px] text-slate-400">
            <span>控制通道：</span>
            <span className="tabular-metric break-all text-slate-200">
              {hostStatus?.pipe_name ?? "\\\\.\\pipe\\PrismDeskHostIPC"}
            </span>
          </div>
        </div>

        {/* Card 2: Virtual Display VDA & Privacy Blackout */}
        <div className="obsidian-card rounded-2xl p-5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2.5">
              <div className="flex h-9 w-9 items-center justify-center rounded-xl border border-cyan-400/25 bg-cyan-400/10 text-cyan-300">
                <MonitorSmartphone className="h-4 w-4" />
              </div>
              <div>
                <h3 className="text-sm font-semibold text-slate-100">
                  虚拟显示器 VDA 与防窥黑屏
                </h3>
                <p className="text-[11px] text-slate-400">
                  自动接管匹配分辨率虚拟屏，断连或退出时自动恢复物理屏
                </p>
              </div>
            </div>
            <StatusBadge
              ok={vdaOk}
              okText={`VDA ${hostStatus?.vda_status ?? "OK"}`}
              badText="VDA 未就绪"
            />
          </div>

          <div className="mt-4 divide-y divide-white/[0.06] rounded-xl border border-white/[0.07] bg-[#0B0E14]/70">
            <CompactSwitchRow
              label="独占虚拟屏接管 (ensure_only_display)"
              subtitle="连接时仅保留匹配控制端分辨率的虚拟显示器输出"
              checked={ensureOnly}
              onChange={(v) =>
                onUpdateVirtualDisplayConfig("host_ensure_only_display", v)
              }
            />
            <CompactSwitchRow
              label="无头模式 (headless_mode)"
              subtitle="未接物理显示器或熄屏时自动拉起虚拟屏保持桌面渲染"
              checked={headless}
              onChange={(v) =>
                onUpdateVirtualDisplayConfig("host_headless_mode", v)
              }
            />
            <CompactSwitchRow
              label="物理屏防窥黑屏（强隐私模式）"
              subtitle={
                privacyReady
                  ? "虚拟屏已验证就绪，开启后远程控制期间隐藏本机物理屏幕内容"
                  : "需宿主运行且虚拟屏 VDA / ensure_only_display / headless_mode 全部就绪后方可启用"
              }
              checked={privacyEnabled}
              disabled={togglingPrivacy || (!privacyReady && !privacyEnabled)}
              icon={<EyeOff className="h-3.5 w-3.5 text-cyan-400" />}
              onChange={onTogglePrivacy}
            />
          </div>
        </div>

        {/* Card 2.5: Tailscale Same-Account Zero-PIN Auto-Pairing */}
        <div className="obsidian-card rounded-2xl p-5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2.5">
              <div className="flex h-9 w-9 items-center justify-center rounded-xl border border-cyan-400/25 bg-cyan-400/10 text-cyan-300">
                <Zap className="h-4 w-4" />
              </div>
              <div>
                <h3 className="text-sm font-semibold text-slate-100">
                  Tailscale 同账号免 PIN 自动配对
                </h3>
                <p className="text-[11px] text-slate-400">
                  仅信任同一 Tailscale 账号下的自有设备 · 零手动输入 PIN
                </p>
              </div>
            </div>
            <StatusBadge
              ok={autoPairSameTailnet}
              okText="免 PIN 已开启"
              badText="仅限手动 PIN"
            />
          </div>

          <div className="mt-4 divide-y divide-white/[0.06] rounded-xl border border-white/[0.07] bg-[#0B0E14]/70">
            <CompactSwitchRow
              label="同账号免 PIN（Auto-Pair Same Tailnet）"
              subtitle="开启后，同一 Tailscale 账号且非 Tag / 非外部共享节点发起连接时自动完成 mTLS RSA-2048 证书交换并直连；关闭后一律走应用内 4 位 PIN 审批。"
              checked={autoPairSameTailnet}
              disabled={togglingAutoPair}
              icon={<Zap className="h-3.5 w-3.5 text-emerald-300" />}
              onChange={onToggleAutoPair}
            />
          </div>

          <div className="mt-3 rounded-xl border border-white/[0.06] bg-[#0B0E14]/65 px-3 py-2 text-[11px] leading-relaxed text-slate-400">
            安全边界：宿主端在 HTTPS mTLS 握手阶段向本机{" "}
            <span className="tabular-metric text-slate-200">tailscaled</span>{" "}
            实时核验对端 IP 归属，仅当对端与本机属于同一 Tailscale UserID、无 ACL Tag 且非 Sharee 节点时才自动签发配对授权。
          </div>
        </div>

        {/* Card 3: Paired Authorized Devices with One-Click Revoke */}
        <div className="obsidian-card rounded-2xl p-5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2.5">
              <div className="flex h-9 w-9 items-center justify-center rounded-xl border border-emerald-500/25 bg-emerald-500/10 text-emerald-300">
                <ShieldCheck className="h-4 w-4" />
              </div>
              <div>
                <h3 className="text-sm font-semibold text-slate-100">
                  已授权配对设备
                </h3>
                <p className="text-[11px] text-slate-400">
                  统一存储于 prismdesk.json · 撤销后立即失效并清除证书绑定
                </p>
              </div>
            </div>
            <span className="tabular-metric rounded-md border border-white/[0.09] bg-white/[0.04] px-2 py-0.5 text-[11px] text-slate-300">
              {pairedClients.length} 台
            </span>
          </div>

          {pairedClients.length === 0 ? (
            <div className="mt-4 rounded-xl border border-white/[0.07] bg-[#0B0E14]/70 px-4 py-6 text-center text-xs text-slate-500">
              当前暂无已授权的远程控制设备。
            </div>
          ) : (
            <div className="mt-4 space-y-2">
              {pairedClients.map((client) => (
                <div
                  key={`${client.host_ip}-${client.cert_fingerprint}`}
                  className="flex items-center justify-between gap-3 rounded-xl border border-white/[0.07] bg-[#0B0E14]/75 px-3.5 py-2.5"
                >
                  <div className="min-w-0 space-y-0.5">
                    <div className="flex items-center gap-2">
                      <span className="truncate text-xs font-semibold text-slate-100">
                        {client.host_name}
                      </span>
                      <span className="tabular-metric text-[11px] text-cyan-300">
                        {client.host_ip}
                      </span>
                    </div>
                    <div className="tabular-metric truncate text-[10px] text-slate-500">
                      {shortenFingerprint(client.cert_fingerprint)}
                    </div>
                  </div>

                  <button
                    type="button"
                    disabled={revokingIp === client.host_ip}
                    onClick={() => handleRevoke(client.host_ip)}
                    className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-rose-500/30 bg-rose-500/10 px-2.5 py-1 text-[11px] font-medium text-rose-200 transition hover:bg-rose-500/20 disabled:opacity-50"
                  >
                    {revokingIp === client.host_ip ? (
                      <Loader2 className="h-3 w-3 animate-spin" />
                    ) : (
                      <Trash2 className="h-3 w-3" />
                    )}
                    <span>撤销授权</span>
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>

        {/* Card 4: Tailscale Run Unattended Advisory */}
        <div className="obsidian-card rounded-2xl p-5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2.5">
              <div className="flex h-9 w-9 items-center justify-center rounded-xl border border-cyan-400/25 bg-cyan-400/10 text-cyan-300">
                <Lock className="h-4 w-4" />
              </div>
              <div>
                <h3 className="text-sm font-semibold text-slate-100">
                  Tailscale 无人值守运行 (Run unattended)
                </h3>
                <p className="text-[11px] text-slate-400">
                  被控端独立运行建议 · 明确区分锁屏与注销状态
                </p>
              </div>
            </div>
            <span
              className={`rounded-md border px-2 py-0.5 text-[11px] font-medium ${
                unattended === true
                  ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-300"
                  : unattended === false
                    ? "border-amber-500/30 bg-amber-500/10 text-amber-300"
                    : "border-white/[0.1] bg-white/[0.04] text-slate-400"
              }`}
            >
              {unattended === true
                ? "已开启"
                : unattended === false
                  ? "未开启"
                  : "状态未知"}
            </span>
          </div>

          <div className="mt-4 space-y-2.5 text-xs">
            <div className="rounded-xl border border-white/[0.07] bg-[#0B0E14]/70 p-3">
              <div className="font-medium text-emerald-300">
                锁屏状态 (Lock Screen · Win + L)
              </div>
              <p className="mt-1 text-[11px] leading-relaxed text-slate-400">
                用户会话仍在运行，系统级{" "}
                <span className="tabular-metric text-slate-200">
                  tailscaled
                </span>{" "}
                与{" "}
                <span className="tabular-metric text-slate-200">
                  PrismDeskService
                </span>{" "}
                保持在线，控制端可直接连接并在授权后输入系统密码解锁桌面。
              </p>
            </div>

            <div className="rounded-xl border border-amber-500/20 bg-amber-500/[0.05] p-3">
              <div className="font-medium text-amber-200">
                注销 / 重启未登录状态 (Signed-out)
              </div>
              <p className="mt-1 text-[11px] leading-relaxed text-slate-400">
                若本机重启后尚未登录 Windows 桌面，请在 Tailscale 官方客户端启用{" "}
                <span className="font-medium text-slate-200">
                  Run unattended
                </span>{" "}
                保持开机即入网，配合系统服务态{" "}
                <span className="tabular-metric text-slate-200">
                  PrismDeskService
                </span>{" "}
                实现全天候直连。
              </p>
            </div>
          </div>
        </div>
      </div>
    </section>
  );
};

const StatusBadge: React.FC<{
  ok: boolean;
  okText: string;
  badText: string;
}> = ({ ok, okText, badText }) => (
  <span
    className={`inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] font-medium ${
      ok
        ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-300"
        : "border-amber-500/30 bg-amber-500/10 text-amber-300"
    }`}
  >
    {ok ? (
      <CheckCircle2 className="h-3 w-3" />
    ) : (
      <XCircle className="h-3 w-3" />
    )}
    <span>{ok ? okText : badText}</span>
  </span>
);

const MetricTile: React.FC<{ label: string; value: string; ok: boolean }> = ({
  label,
  value,
  ok,
}) => (
  <div className="rounded-xl border border-white/[0.07] bg-[#0B0E14]/70 px-3 py-2.5">
    <div className="text-[10px] text-slate-500">{label}</div>
    <div className="mt-1 flex items-center gap-1.5">
      <span
        className={`h-1.5 w-1.5 rounded-full ${
          ok ? "bg-emerald-400" : "bg-amber-400"
        }`}
      />
      <span
        className={`tabular-metric text-xs font-semibold ${
          ok ? "text-slate-100" : "text-amber-200"
        }`}
      >
        {value}
      </span>
    </div>
  </div>
);

const CompactSwitchRow: React.FC<{
  label: string;
  subtitle: string;
  checked: boolean;
  disabled?: boolean;
  icon?: React.ReactNode;
  onChange: (next: boolean) => void;
}> = ({ label, subtitle, checked, disabled, icon, onChange }) => (
  <div className="flex items-center justify-between gap-3 px-3.5 py-3">
    <div className="space-y-0.5">
      <div className="flex items-center gap-1.5 text-xs font-medium text-slate-200">
        {icon}
        <span>{label}</span>
      </div>
      <div className="text-[11px] leading-relaxed text-slate-400">
        {subtitle}
      </div>
    </div>
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={`relative inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full border transition-colors disabled:cursor-not-allowed disabled:opacity-40 ${
        checked
          ? "border-cyan-400/50 bg-cyan-400/85"
          : "border-white/[0.12] bg-slate-800"
      }`}
    >
      <span
        className={`inline-block h-3.5 w-3.5 transform rounded-full bg-white shadow transition-transform ${
          checked ? "translate-x-4" : "translate-x-0.5"
        }`}
      />
    </button>
  </div>
);
