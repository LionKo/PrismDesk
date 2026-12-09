import React, { useEffect, useRef, useState } from "react";
import {
  Check,
  Copy,
  ExternalLink,
  KeyRound,
  Loader2,
  LogIn,
  LogOut,
  Plus,
  RefreshCw,
  Trash2,
  X,
} from "lucide-react";
import type {
  AppConfig,
  NetworkProviderMode,
  NetworkStartLoginResult,
  TailscaleStatus,
} from "../types/prismdesk";
import {
  addManualLanPeer,
  getTailscaleStatus,
  logoutNetworkAccount,
  removeManualLanPeer,
  setEmbeddedTunMode,
  setNetworkProvider,
  startNetworkLogin,
} from "../lib/tauri";

interface NetworkAuthModalProps {
  open: boolean;
  tailscaleStatus: TailscaleStatus | null;
  appConfig: AppConfig | null;
  onClose: () => void;
  onStatusUpdated: (status: TailscaleStatus) => void;
  onRefreshAll: () => void;
  onNotify: (msg: string, kind?: "info" | "success" | "error") => void;
}

type ModalTab = "embedded_tsnet" | "system_tailscale" | "headscale" | "direct_lan";

function providerToTab(mode?: NetworkProviderMode): ModalTab {
  switch (mode) {
    case "system_tailscale":
      return "system_tailscale";
    case "headscale":
      return "headscale";
    case "direct_lan":
      return "direct_lan";
    default:
      return "embedded_tsnet";
  }
}

const TABS: { id: ModalTab; label: string }[] = [
  { id: "embedded_tsnet", label: "Tailscale" },
  { id: "system_tailscale", label: "系统 Tailscale" },
  { id: "headscale", label: "Headscale" },
  { id: "direct_lan", label: "局域网" },
];

export const NetworkAuthModal: React.FC<NetworkAuthModalProps> = ({
  open,
  tailscaleStatus,
  appConfig,
  onClose,
  onStatusUpdated,
  onRefreshAll,
  onNotify,
}) => {
  const [selectedTab, setSelectedTab] = useState<ModalTab>("embedded_tsnet");
  const [busy, setBusy] = useState(false);
  const [loginResult, setLoginResult] = useState<NetworkStartLoginResult | null>(null);
  const [copiedUrl, setCopiedUrl] = useState(false);

  // Headscale inputs
  const [headscaleUrl, setHeadscaleUrl] = useState(
    appConfig?.headscale_control_url ?? ""
  );
  const [headscaleAuthKey, setHeadscaleAuthKey] = useState("");

  // Manual LAN peer inputs
  const [lanHostname, setLanHostname] = useState("");
  const [lanIp, setLanIp] = useState("");
  const [lanNotes, setLanNotes] = useState("");

  const wasOpenRef = useRef(false);

  // Initialize modal tab/drafts ONLY on closed -> open transition so background status polls
  // or onRefreshAll() never clear loginResult (active OAuth URL), snap tabs, or overwrite drafts.
  useEffect(() => {
    if (open && !wasOpenRef.current) {
      setSelectedTab(providerToTab(tailscaleStatus?.active_provider));
      setHeadscaleUrl(appConfig?.headscale_control_url ?? tailscaleStatus?.control_url ?? "");
      setLoginResult(null);
    }
    wasOpenRef.current = open;
  }, [
    open,
    tailscaleStatus?.active_provider,
    appConfig?.headscale_control_url,
    tailscaleStatus?.control_url,
  ]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !busy) {
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, busy, onClose]);

  // Poll status while waiting for browser OAuth completion
  const activeAuthUrl = loginResult?.auth_url || tailscaleStatus?.auth_url || null;
  const awaitingOAuth =
    open &&
    Boolean(activeAuthUrl) &&
    !tailscaleStatus?.logged_in &&
    (selectedTab === "embedded_tsnet" || selectedTab === "headscale");

  useEffect(() => {
    if (!awaitingOAuth) return;
    let cancelled = false;
    const timer = window.setInterval(async () => {
      try {
        const next = await getTailscaleStatus();
        if (cancelled) return;
        onStatusUpdated(next);
        if (next.logged_in) {
          setLoginResult(null);
          onNotify("登录成功，已自动同步设备列表", "success");
          onRefreshAll();
        }
      } catch {
        // ignore transient polling error
      }
    }, 2000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [awaitingOAuth, onNotify, onRefreshAll, onStatusUpdated]);

  if (!open) return null;

  const activeProvider = tailscaleStatus?.active_provider ?? "embedded_tsnet";
  const isEmbeddedLoggedIn =
    (activeProvider === "embedded_tsnet" || activeProvider === "headscale") &&
    Boolean(tailscaleStatus?.logged_in);
  const embeddedAvailable = tailscaleStatus?.embedded_available !== false;
  const tunActive = Boolean(tailscaleStatus?.tun_active);
  const tunCapable = Boolean(tailscaleStatus?.tun_capable);
  const tunBlockedReason = tailscaleStatus?.tun_blocked_reason ?? null;
  const sysTsServiceRunning = Boolean(tailscaleStatus?.system_tailscale_service_running);
  const lanPeers = appConfig?.manual_lan_peers ?? [];

  const handleToggleTunMode = async (nextEnabled: boolean) => {
    setBusy(true);
    try {
      const next = await setEmbeddedTunMode(nextEnabled);
      onStatusUpdated(next);
      onRefreshAll();
      onNotify(
        nextEnabled
          ? "已启用整机虚拟网卡 (Wintun)"
          : "已关闭整机虚拟网卡模式",
        "success"
      );
    } catch (err) {
      onNotify(
        `${nextEnabled ? "启用" : "关闭"}整机虚拟网卡失败：${
          err instanceof Error ? err.message : String(err)
        }`,
        "error"
      );
    } finally {
      setBusy(false);
    }
  };

  const handleEmbeddedLogin = async (provider: "embedded_tsnet" | "headscale") => {
    if (provider === "headscale" && !headscaleUrl.trim()) {
      onNotify("请先填写 Headscale 控制面地址", "error");
      return;
    }
    setBusy(true);
    try {
      const res = await startNetworkLogin({
        provider,
        control_url: provider === "headscale" ? headscaleUrl.trim() : null,
        auth_key:
          provider === "headscale" && headscaleAuthKey.trim()
            ? headscaleAuthKey.trim()
            : null,
        open_browser: true,
      });
      setLoginResult(res);
      onNotify(res.message, res.already_logged_in ? "success" : "info");
      onRefreshAll();
    } catch (err) {
      onNotify(
        `启动登录失败：${err instanceof Error ? err.message : String(err)}`,
        "error"
      );
    } finally {
      setBusy(false);
    }
  };

  const handleLogoutEmbedded = async () => {
    setBusy(true);
    try {
      const next = await logoutNetworkAccount();
      setLoginResult(null);
      onStatusUpdated(next);
      onNotify("已退出内置 Tailscale 账号", "info");
      onRefreshAll();
    } catch (err) {
      onNotify(
        `退出登录失败：${err instanceof Error ? err.message : String(err)}`,
        "error"
      );
    } finally {
      setBusy(false);
    }
  };

  const handleSwitchProvider = async (
    mode: NetworkProviderMode,
    controlUrl?: string | null
  ) => {
    setBusy(true);
    try {
      const next = await setNetworkProvider(mode, controlUrl ?? null);
      onStatusUpdated(next);
      onRefreshAll();
      const labels: Record<NetworkProviderMode, string> = {
        auto: "自动模式",
        embedded_tsnet: "Tailscale",
        system_tailscale: "系统 Tailscale",
        headscale: "Headscale",
        direct_lan: "局域网",
      };
      onNotify(`已切换至「${labels[mode]}」`, "success");
    } catch (err) {
      onNotify(
        `切换组网方式失败：${err instanceof Error ? err.message : String(err)}`,
        "error"
      );
    } finally {
      setBusy(false);
    }
  };

  const handleOpenSystemLogin = async () => {
    setBusy(true);
    try {
      const res = await startNetworkLogin({
        provider: "system_tailscale",
        open_browser: true,
      });
      onNotify(res.message, "info");
      onRefreshAll();
    } catch (err) {
      onNotify(
        `打开系统 Tailscale 失败：${err instanceof Error ? err.message : String(err)}`,
        "error"
      );
    } finally {
      setBusy(false);
    }
  };

  const handleAddLanPeer = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!lanIp.trim()) {
      onNotify("请输入局域网设备 IP（如 192.168.1.50）", "error");
      return;
    }
    setBusy(true);
    try {
      if (activeProvider !== "direct_lan") {
        await setNetworkProvider("direct_lan", null);
      }
      const next = await addManualLanPeer(
        lanHostname.trim() || lanIp.trim(),
        lanIp.trim(),
        lanNotes.trim() || null
      );
      setLanHostname("");
      setLanIp("");
      setLanNotes("");
      onStatusUpdated(next);
      onRefreshAll();
      onNotify("已添加局域网设备", "success");
    } catch (err) {
      onNotify(
        `添加失败：${err instanceof Error ? err.message : String(err)}`,
        "error"
      );
    } finally {
      setBusy(false);
    }
  };

  const handleRemoveLanPeer = async (ip: string) => {
    setBusy(true);
    try {
      const next = await removeManualLanPeer(ip);
      onStatusUpdated(next);
      onRefreshAll();
      onNotify(`已移除局域网设备 ${ip}`, "info");
    } catch (err) {
      onNotify(
        `移除失败：${err instanceof Error ? err.message : String(err)}`,
        "error"
      );
    } finally {
      setBusy(false);
    }
  };

  const handleCopyAuthUrl = async (url: string) => {
    try {
      await navigator.clipboard.writeText(url);
      setCopiedUrl(true);
      onNotify("已复制授权链接", "success");
      window.setTimeout(() => setCopiedUrl(false), 1800);
    } catch {
      onNotify("剪贴板不可用", "error");
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/40 p-4 backdrop-blur-[2px] dark:bg-black/65"
      onClick={() => {
        if (!busy) onClose();
      }}
      role="dialog"
      aria-modal="true"
      aria-labelledby="network-auth-modal-title"
    >
      <div
        className="w-full max-w-xl overflow-hidden rounded-xl border border-slate-900/[0.07] bg-white shadow-modal dark:border-white/[0.07] dark:bg-[#161922]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between px-5 pt-4 pb-3">
          <h2
            id="network-auth-modal-title"
            className="text-[14px] font-semibold text-slate-900 dark:text-slate-100"
          >
            账号与组网
          </h2>
          <button
            type="button"
            onClick={onClose}
            aria-label="关闭弹窗"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-900/[0.04] hover:text-slate-700 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Single-row 4-Segment Tab Bar */}
        <div className="border-b border-slate-900/[0.07] px-5 pb-3.5 dark:border-white/[0.07]">
          <div className="pd-inset grid grid-cols-4 gap-1 p-1">
            {TABS.map((t) => {
              const selected = selectedTab === t.id;
              const isActiveNow = activeProvider === t.id;
              return (
                <button
                  key={t.id}
                  type="button"
                  onClick={() => setSelectedTab(t.id)}
                  className={`flex items-center justify-center gap-1.5 rounded-md px-2 py-1.5 text-xs font-medium transition ${
                    selected
                      ? "bg-white text-slate-900 shadow-sm dark:bg-[#232836] dark:text-slate-100 dark:shadow-none"
                      : "text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
                  }`}
                >
                  {isActiveNow && (
                    <span
                      className="h-1.5 w-1.5 shrink-0 rounded-full bg-emerald-500"
                      title="当前生效"
                    />
                  )}
                  <span className="truncate">{t.label}</span>
                </button>
              );
            })}
          </div>
        </div>

        {/* Selected Pathway Panel */}
        <div className="p-5">
          {selectedTab === "embedded_tsnet" && (
            <div className="space-y-4">
              {!embeddedAvailable && (
                <div className="rounded-lg bg-amber-500/[0.08] px-3.5 py-2.5 text-xs text-amber-800 dark:text-amber-200">
                  未检测到内置引擎 <code className="font-mono">prismdesk-net.exe</code>，请先构建或切换其他组网方式。
                </div>
              )}

              {/* Block 1: Account Status / Login Primary Area */}
              {activeProvider === "embedded_tsnet" && isEmbeddedLoggedIn ? (
                <div className="pd-inset flex flex-wrap items-center justify-between gap-3 px-4 py-3.5">
                  <div className="min-w-0 space-y-1">
                    <div className="flex items-center gap-2 text-[13px] font-medium text-slate-900 dark:text-slate-100">
                      <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-emerald-500" />
                      <span className="truncate">
                        {tailscaleStatus?.account_email || "已登录 Tailscale"}
                      </span>
                    </div>
                    <div className="flex flex-wrap items-center gap-2 text-xs text-slate-500 dark:text-slate-400">
                      {tailscaleStatus?.self_node?.tailscale_ip && (
                        <span className="tabular-metric font-mono text-[11.5px]">
                          {tailscaleStatus.self_node.tailscale_ip}
                        </span>
                      )}
                      {tailscaleStatus?.tailnet_name && (
                        <span className="text-[11px] text-slate-400 dark:text-slate-500">
                          · {tailscaleStatus.tailnet_name}
                        </span>
                      )}
                    </div>
                  </div>

                  <button
                    type="button"
                    disabled={busy}
                    onClick={handleLogoutEmbedded}
                    className="inline-flex items-center gap-1.5 rounded-lg border border-slate-900/[0.09] bg-white px-3 py-1.5 text-xs font-medium text-rose-600 transition hover:bg-rose-50 disabled:opacity-50 dark:border-white/[0.1] dark:bg-white/[0.04] dark:text-rose-400 dark:hover:bg-rose-500/15"
                  >
                    {busy ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <LogOut className="h-3.5 w-3.5" />
                    )}
                    <span>退出登录</span>
                  </button>
                </div>
              ) : (
                <div className="space-y-3">
                  {activeAuthUrl && (
                    <div className="pd-inset space-y-1.5 px-3.5 py-3">
                      <div className="flex items-center justify-between gap-2 text-xs font-medium text-slate-700 dark:text-slate-200">
                        <span className="flex items-center gap-1.5">
                          <Loader2 className="h-3.5 w-3.5 animate-spin text-blue-600 dark:text-blue-400" />
                          <span>等待浏览器完成授权…</span>
                        </span>
                        <button
                          type="button"
                          onClick={() => handleCopyAuthUrl(activeAuthUrl)}
                          className="inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11px] font-medium text-blue-600 transition hover:bg-blue-500/10 dark:text-blue-400"
                        >
                          {copiedUrl ? (
                            <Check className="h-3 w-3 text-emerald-500" />
                          ) : (
                            <Copy className="h-3 w-3" />
                          )}
                          <span>复制链接</span>
                        </button>
                      </div>
                      <p className="truncate font-mono text-[11px] text-slate-400 dark:text-slate-500">
                        {activeAuthUrl}
                      </p>
                    </div>
                  )}

                  <div className="flex flex-wrap items-center gap-2">
                    <button
                      type="button"
                      disabled={busy || !embeddedAvailable}
                      onClick={() => handleEmbeddedLogin("embedded_tsnet")}
                      className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-4 py-2 text-xs font-medium text-white transition hover:bg-blue-700 disabled:opacity-50 dark:bg-blue-500 dark:hover:bg-blue-400"
                    >
                      {busy ? (
                        <Loader2 className="h-3.5 w-3.5 animate-spin" />
                      ) : (
                        <LogIn className="h-3.5 w-3.5" />
                      )}
                      <span>
                        {activeAuthUrl ? "重新打开授权页" : "使用 Tailscale 登录"}
                      </span>
                    </button>

                    {activeProvider !== "embedded_tsnet" && embeddedAvailable && (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => handleSwitchProvider("embedded_tsnet")}
                        className="rounded-lg border border-slate-900/[0.09] bg-white px-3.5 py-2 text-xs font-medium text-slate-700 transition hover:bg-slate-50 disabled:opacity-50 dark:border-white/[0.1] dark:bg-white/[0.04] dark:text-slate-200 dark:hover:bg-white/[0.08]"
                      >
                        仅切换模式
                      </button>
                    )}
                  </div>
                </div>
              )}

              {/* Block 2: Clean Single-Row Wintun Toggle */}
              {embeddedAvailable && (
                <div className="border-t border-slate-900/[0.06] pt-3.5 dark:border-white/[0.06]">
                  <div className="flex items-start justify-between gap-4">
                    <div className="min-w-0">
                      <div className="flex items-center gap-2">
                        <span className="text-[13px] font-medium text-slate-900 dark:text-slate-100">
                          整机虚拟网卡 (Wintun)
                        </span>
                        {tunActive && (
                          <span
                            title={tailscaleStatus?.tun_adapter_name || "PrismDesk"}
                            className="inline-flex items-center gap-1 text-[11px] font-medium text-emerald-600 dark:text-emerald-400"
                          >
                            <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                            <span>已激活</span>
                          </span>
                        )}
                      </div>
                      <p className="mt-0.5 text-[11.5px] text-slate-500 dark:text-slate-400">
                        支持资源管理器 SMB 与全系统直连
                      </p>
                      {!tunActive && (sysTsServiceRunning || tunBlockedReason) && (
                        <p className="mt-1 text-[11px] text-amber-600 dark:text-amber-400">
                          {tunBlockedReason ??
                            "检测到官方 Tailscale 正在运行，请先停止后再开启"}
                        </p>
                      )}
                    </div>

                    <button
                      type="button"
                      role="switch"
                      aria-checked={tunActive}
                      disabled={busy || (!tunActive && !tunCapable)}
                      onClick={() => handleToggleTunMode(!tunActive)}
                      className={`relative mt-0.5 inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full transition-colors disabled:cursor-not-allowed disabled:opacity-45 ${
                        tunActive
                          ? "bg-blue-600 dark:bg-blue-500"
                          : "bg-slate-200 dark:bg-slate-700"
                      }`}
                      title={
                        tunActive
                          ? "关闭整机虚拟网卡模式"
                          : tunCapable
                            ? "开启整机虚拟网卡模式"
                            : tunBlockedReason ?? "暂不可用"
                      }
                    >
                      <span
                        className={`inline-block h-3.5 w-3.5 transform rounded-full bg-white shadow-sm transition-transform ${
                          tunActive ? "translate-x-[18px]" : "translate-x-[3px]"
                        }`}
                      />
                    </button>
                  </div>
                </div>
              )}
            </div>
          )}

          {selectedTab === "system_tailscale" && (
            <div className="space-y-4">
              <div className="pd-inset flex items-center justify-between gap-3 px-4 py-3">
                <div className="flex items-center gap-2 text-[13px] font-medium text-slate-800 dark:text-slate-200">
                  <span
                    className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                      tailscaleStatus?.system_tailscale_installed
                        ? "bg-emerald-500"
                        : "bg-slate-400"
                    }`}
                  />
                  <span>
                    {tailscaleStatus?.system_tailscale_installed
                      ? "已检测到系统 Tailscale"
                      : "未检测到系统 Tailscale"}
                  </span>
                </div>
                {activeProvider === "system_tailscale" && (
                  <span className="text-[11px] font-medium text-emerald-600 dark:text-emerald-400">
                    使用中
                  </span>
                )}
              </div>

              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => handleSwitchProvider("system_tailscale")}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-4 py-2 text-xs font-medium text-white transition hover:bg-blue-700 disabled:opacity-50 dark:bg-blue-500 dark:hover:bg-blue-400"
                >
                  {busy ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Check className="h-3.5 w-3.5" />
                  )}
                  <span>使用系统 Tailscale</span>
                </button>
                <button
                  type="button"
                  disabled={busy}
                  onClick={handleOpenSystemLogin}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-slate-900/[0.09] bg-white px-3.5 py-2 text-xs font-medium text-slate-700 transition hover:bg-slate-50 disabled:opacity-50 dark:border-white/[0.1] dark:bg-white/[0.04] dark:text-slate-200 dark:hover:bg-white/[0.08]"
                >
                  <ExternalLink className="h-3.5 w-3.5" />
                  <span>打开客户端登录</span>
                </button>
              </div>
            </div>
          )}

          {selectedTab === "headscale" && (
            <div className="space-y-4">
              <div className="space-y-3">
                <div>
                  <label className="mb-1.5 block text-xs font-medium text-slate-700 dark:text-slate-300">
                    控制面地址
                  </label>
                  <input
                    type="url"
                    value={headscaleUrl}
                    onChange={(e) => setHeadscaleUrl(e.target.value)}
                    placeholder="https://headscale.yourdomain.com"
                    className="h-9 w-full rounded-lg border border-slate-900/[0.1] bg-white px-3 text-xs text-slate-900 placeholder-slate-400 outline-none transition focus:border-blue-500 focus:ring-2 focus:ring-blue-500/15 dark:border-white/[0.1] dark:bg-[#0D0F14] dark:text-slate-100"
                  />
                </div>
                <div>
                  <label className="mb-1.5 block text-xs font-medium text-slate-700 dark:text-slate-300">
                    预授权密钥（可选）
                  </label>
                  <div className="relative">
                    <KeyRound className="pointer-events-none absolute top-1/2 left-3 h-3.5 w-3.5 -translate-y-1/2 text-slate-400" />
                    <input
                      type="password"
                      value={headscaleAuthKey}
                      onChange={(e) => setHeadscaleAuthKey(e.target.value)}
                      placeholder="hskey-auth-..."
                      className="h-9 w-full rounded-lg border border-slate-900/[0.1] bg-white pr-3 pl-9 text-xs text-slate-900 placeholder-slate-400 outline-none transition focus:border-blue-500 focus:ring-2 focus:ring-blue-500/15 dark:border-white/[0.1] dark:bg-[#0D0F14] dark:text-slate-100"
                    />
                  </div>
                </div>
              </div>

              {activeAuthUrl && (
                <div className="pd-inset space-y-1.5 px-3.5 py-3">
                  <div className="flex items-center justify-between gap-2 text-xs font-medium text-slate-700 dark:text-slate-200">
                    <span>注册授权链接</span>
                    <button
                      type="button"
                      onClick={() => handleCopyAuthUrl(activeAuthUrl)}
                      className="inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11px] font-medium text-blue-600 transition hover:bg-blue-500/10 dark:text-blue-400"
                    >
                      {copiedUrl ? (
                        <Check className="h-3 w-3 text-emerald-500" />
                      ) : (
                        <Copy className="h-3 w-3" />
                      )}
                      <span>复制</span>
                    </button>
                  </div>
                  <p className="truncate font-mono text-[11px] text-slate-400 dark:text-slate-500">
                    {activeAuthUrl}
                  </p>
                </div>
              )}

              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  disabled={busy || !embeddedAvailable}
                  onClick={() => handleEmbeddedLogin("headscale")}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-4 py-2 text-xs font-medium text-white transition hover:bg-blue-700 disabled:opacity-50 dark:bg-blue-500 dark:hover:bg-blue-400"
                >
                  {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                  <span>连接并登录</span>
                </button>
                {activeProvider === "headscale" && isEmbeddedLoggedIn && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={handleLogoutEmbedded}
                    className="inline-flex items-center gap-1.5 rounded-lg border border-slate-900/[0.09] bg-white px-3.5 py-2 text-xs font-medium text-rose-600 transition hover:bg-rose-50 disabled:opacity-50 dark:border-white/[0.1] dark:bg-white/[0.04] dark:text-rose-400 dark:hover:bg-rose-500/15"
                  >
                    <LogOut className="h-3.5 w-3.5" />
                    <span>断开节点</span>
                  </button>
                )}
              </div>
            </div>
          )}

          {selectedTab === "direct_lan" && (
            <div className="space-y-4">
              {activeProvider !== "direct_lan" && (
                <div className="pd-inset flex items-center justify-between gap-2 px-3.5 py-2.5 text-xs">
                  <span className="text-slate-600 dark:text-slate-300">
                    免账号，通过局域网 IP 与 PIN 配对直连
                  </span>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => handleSwitchProvider("direct_lan")}
                    className="shrink-0 rounded-md bg-blue-600 px-2.5 py-1 text-[11px] font-medium text-white transition hover:bg-blue-700 disabled:opacity-50 dark:bg-blue-500 dark:hover:bg-blue-400"
                  >
                    切换模式
                  </button>
                </div>
              )}

              <form
                onSubmit={handleAddLanPeer}
                className="grid grid-cols-1 gap-2 sm:grid-cols-12"
              >
                <input
                  type="text"
                  value={lanHostname}
                  onChange={(e) => setLanHostname(e.target.value)}
                  placeholder="设备名"
                  className="h-9 rounded-lg border border-slate-900/[0.1] bg-white px-3 text-xs text-slate-900 placeholder-slate-400 outline-none focus:border-blue-500 sm:col-span-4 dark:border-white/[0.1] dark:bg-[#0D0F14] dark:text-slate-100"
                />
                <input
                  type="text"
                  value={lanIp}
                  onChange={(e) => setLanIp(e.target.value)}
                  placeholder="局域网 IP（192.168.1.50）"
                  className="h-9 rounded-lg border border-slate-900/[0.1] bg-white px-3 font-mono text-xs text-slate-900 placeholder-slate-400 outline-none focus:border-blue-500 sm:col-span-4 dark:border-white/[0.1] dark:bg-[#0D0F14] dark:text-slate-100"
                />
                <input
                  type="text"
                  value={lanNotes}
                  onChange={(e) => setLanNotes(e.target.value)}
                  placeholder="备注"
                  className="h-9 rounded-lg border border-slate-900/[0.1] bg-white px-3 text-xs text-slate-900 placeholder-slate-400 outline-none focus:border-blue-500 sm:col-span-2 dark:border-white/[0.1] dark:bg-[#0D0F14] dark:text-slate-100"
                />
                <button
                  type="submit"
                  disabled={busy}
                  className="inline-flex h-9 items-center justify-center gap-1 rounded-lg bg-blue-600 px-3 text-xs font-medium text-white transition hover:bg-blue-700 disabled:opacity-50 sm:col-span-2 dark:bg-blue-500 dark:hover:bg-blue-400"
                >
                  <Plus className="h-3.5 w-3.5" />
                  <span>添加</span>
                </button>
              </form>

              {lanPeers.length > 0 ? (
                <div className="max-h-40 divide-y divide-slate-900/[0.06] overflow-y-auto border-t border-slate-900/[0.06] dark:divide-white/[0.06] dark:border-white/[0.06]">
                  {lanPeers.map((peer) => (
                    <div
                      key={peer.ip}
                      className="flex items-center justify-between gap-2 py-2.5 text-xs"
                    >
                      <div className="flex min-w-0 items-center gap-2.5">
                        <span className="truncate font-medium text-slate-900 dark:text-slate-100">
                          {peer.hostname}
                        </span>
                        <span className="tabular-metric shrink-0 font-mono text-[11.5px] text-slate-500 dark:text-slate-400">
                          {peer.ip}
                        </span>
                        {peer.notes && (
                          <span className="truncate text-[11px] text-slate-400 dark:text-slate-500">
                            {peer.notes}
                          </span>
                        )}
                      </div>
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => handleRemoveLanPeer(peer.ip)}
                        className="rounded-md p-1 text-slate-400 transition hover:bg-rose-500/10 hover:text-rose-600 dark:hover:text-rose-400"
                        title="移除设备"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  ))}
                </div>
              ) : (
                <p className="py-2 text-center text-xs text-slate-400 dark:text-slate-500">
                  暂无手动添加的局域网设备
                </p>
              )}
            </div>
          )}
        </div>

        {/* Footer */}
        <div className="flex items-center justify-between border-t border-slate-900/[0.07] px-5 py-3 dark:border-white/[0.07]">
          <button
            type="button"
            disabled={busy}
            onClick={() => onRefreshAll()}
            className="inline-flex items-center gap-1.5 text-xs font-medium text-slate-500 transition hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${busy ? "animate-spin" : ""}`} />
            <span>刷新状态</span>
          </button>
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
