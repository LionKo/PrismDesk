import React, { useEffect, useRef, useState } from "react";
import {
  Check,
  CheckCircle2,
  Cloud,
  Copy,
  ExternalLink,
  Globe,
  HardDrive,
  KeyRound,
  Loader2,
  LogIn,
  LogOut,
  Plus,
  RefreshCw,
  Server,
  ShieldCheck,
  Trash2,
  Wifi,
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
  }, [open, tailscaleStatus?.active_provider, appConfig?.headscale_control_url, tailscaleStatus?.control_url]);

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
          ? "已启用 Wintun 整机虚拟网卡模式：可直接通过资源管理器 SMB (\\\\100.x.y.z)、浏览器与 SSH 访问 NAS！"
          : "已关闭整机虚拟网卡模式，已恢复应用隔离模式",
        "success"
      );
    } catch (err) {
      onNotify(
        `${nextEnabled ? "启用" : "关闭"}整机虚拟网卡模式失败：${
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
      onNotify("请先填写 Headscale 控制面地址（例如 https://hs.example.com）", "error");
      return;
    }
    setBusy(true);
    try {
      const res = await startNetworkLogin({
        provider,
        control_url: provider === "headscale" ? headscaleUrl.trim() : null,
        auth_key: provider === "headscale" && headscaleAuthKey.trim() ? headscaleAuthKey.trim() : null,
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
        auto: "智能自动模式",
        embedded_tsnet: "内置 Tailscale 引擎",
        system_tailscale: "系统级 Tailscale",
        headscale: "Headscale 自建控制面",
        direct_lan: "局域网直连模式",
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
        `唤起系统 Tailscale 失败：${err instanceof Error ? err.message : String(err)}`,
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
      onNotify("已复制登录授权链接", "success");
      window.setTimeout(() => setCopiedUrl(false), 1800);
    } catch {
      onNotify("剪贴板不可用", "error");
    }
  };

  const tabs: {
    id: ModalTab;
    title: string;
    subtitle: string;
    icon: React.ComponentType<{ className?: string }>;
    badge?: string;
  }[] = [
    {
      id: "embedded_tsnet",
      title: "Tailscale 登录",
      subtitle: "内置引擎 · 免装第二个软件",
      icon: Cloud,
      badge: "推荐",
    },
    {
      id: "system_tailscale",
      title: "系统 Tailscale",
      subtitle: "复用本机已装客户端",
      icon: HardDrive,
    },
    {
      id: "headscale",
      title: "Headscale 自建",
      subtitle: "自定义私有控制面",
      icon: Server,
    },
    {
      id: "direct_lan",
      title: "局域网直连",
      subtitle: "免登录 · 手动 IP",
      icon: Wifi,
    },
  ];

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/50 p-4 backdrop-blur-sm">
      <div className="w-full max-w-2xl overflow-hidden rounded-2xl border border-[#E5E9F0] bg-white shadow-2xl dark:border-white/[0.1] dark:bg-[#171A21]">
        {/* Header */}
        <div className="flex items-center justify-between border-b border-[#E5E9F0] px-6 py-4 dark:border-white/[0.08]">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400">
              <Globe className="h-5 w-5" />
            </div>
            <div>
              <h2 className="text-sm font-bold text-slate-900 dark:text-slate-100">
                账号登录与组网途径
              </h2>
              <p className="text-[11px] text-slate-500 dark:text-slate-400">
                选择一个登录或组网方式，PrismDesk 会自动发现设备并建立加密隧道
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="关闭弹窗"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-white/[0.08] dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Pathway Selector Cards */}
        <div className="grid grid-cols-2 gap-2.5 border-b border-[#E5E9F0] bg-slate-50/70 px-6 py-3.5 sm:grid-cols-4 dark:border-white/[0.07] dark:bg-[#12151D]">
          {tabs.map((t) => {
            const Icon = t.icon;
            const selected = selectedTab === t.id;
            const isActiveNow = activeProvider === t.id;
            return (
              <button
                key={t.id}
                type="button"
                onClick={() => setSelectedTab(t.id)}
                className={`relative flex flex-col items-start rounded-xl border p-3 text-left transition ${
                  selected
                    ? "border-blue-500 bg-white shadow-sm ring-2 ring-blue-500/15 dark:border-blue-500/70 dark:bg-[#1B202C]"
                    : "border-[#E5E9F0] bg-white/80 hover:border-slate-300 dark:border-white/[0.07] dark:bg-[#171A21] dark:hover:border-white/[0.15]"
                }`}
              >
                <div className="flex w-full items-center justify-between gap-1">
                  <Icon
                    className={`h-4 w-4 ${
                      selected
                        ? "text-blue-600 dark:text-blue-400"
                        : "text-slate-400 dark:text-slate-500"
                    }`}
                  />
                  {isActiveNow ? (
                    <span className="rounded-full bg-emerald-50 px-1.5 py-0.5 text-[9px] font-semibold text-emerald-700 dark:bg-emerald-500/15 dark:text-emerald-300">
                      当前
                    </span>
                  ) : t.badge ? (
                    <span className="rounded-full bg-blue-50 px-1.5 py-0.5 text-[9px] font-semibold text-blue-600 dark:bg-blue-500/15 dark:text-blue-300">
                      {t.badge}
                    </span>
                  ) : null}
                </div>
                <span className="mt-2 text-xs font-semibold text-slate-900 dark:text-slate-100">
                  {t.title}
                </span>
                <span className="mt-0.5 text-[10px] leading-tight text-slate-500 dark:text-slate-400">
                  {t.subtitle}
                </span>
              </button>
            );
          })}
        </div>

        {/* Selected Pathway Panel */}
        <div className="space-y-4 px-6 py-5">
          {selectedTab === "embedded_tsnet" && (
            <div className="space-y-4">
              <div className="rounded-xl border border-blue-200/80 bg-blue-50/60 p-4 dark:border-blue-500/25 dark:bg-blue-500/[0.08]">
                <div className="flex items-start gap-3">
                  <ShieldCheck className="mt-0.5 h-5 w-5 shrink-0 text-blue-600 dark:text-blue-400" />
                  <div className="space-y-1 text-xs">
                    <p className="font-semibold text-slate-900 dark:text-slate-100">
                      单软件一体化体验 · 无需额外安装或启动 Tailscale 客户端
                    </p>
                    <p className="leading-relaxed text-slate-600 dark:text-slate-300">
                      PrismDesk 内置官方开源 <code className="rounded bg-white/80 px-1 font-mono text-[11px] dark:bg-black/30">tsnet</code> 引擎，
                      点击登录将通过浏览器完成 Tailscale OAuth 授权（支持 Google / GitHub / Microsoft 等）。
                      独立状态隔离，不修改系统路由，不与已装软件或 Clash TUN 冲突。
                    </p>
                  </div>
                </div>
              </div>

              {!embeddedAvailable && (
                <div className="rounded-xl border border-amber-200 bg-amber-50/80 p-3.5 text-xs text-amber-800 dark:border-amber-500/30 dark:bg-amber-500/10 dark:text-amber-200">
                  未检测到内置引擎 <code className="font-mono">prismdesk-net.exe</code>。开发环境请先运行{" "}
                  <code className="font-mono">core-net/build.ps1</code>，或先切换至「系统 Tailscale / 局域网直连」。
                </div>
              )}

              {/* Wintun System-Wide Virtual Adapter Toggle (Full NAS / SMB / Browser / SSH Replacement) */}
              {embeddedAvailable && (
                <div
                  className={`rounded-xl border p-3.5 transition ${
                    tunActive
                      ? "border-emerald-200 bg-emerald-50/50 dark:border-emerald-500/30 dark:bg-emerald-500/[0.08]"
                      : "border-[#E5E9F0] bg-slate-50/70 dark:border-white/[0.08] dark:bg-[#12151D]"
                  }`}
                >
                  <div className="flex items-start justify-between gap-3">
                    <div className="space-y-1 text-xs">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-semibold text-slate-900 dark:text-slate-100">
                          整机虚拟网卡模式（直接访问 NAS / SMB / 全系统直连）
                        </span>
                        {tunActive && (
                          <span className="rounded-full bg-emerald-100 px-2 py-0.5 text-[10px] font-semibold text-emerald-700 dark:bg-emerald-500/20 dark:text-emerald-300">
                            Wintun 已激活 ({tailscaleStatus?.tun_adapter_name || "PrismDesk"})
                          </span>
                        )}
                      </div>
                      <p className="leading-relaxed text-slate-500 dark:text-slate-400">
                        开启后将创建 Wintun 系统虚拟网卡并接管 <code className="font-mono text-[11px]">100.64.0.0/10</code> 与 MagicDNS。
                        即使彻底卸载官方 Tailscale，资源管理器（<code className="font-mono text-[11px]">\\100.x.y.z</code>）、浏览器、SSH 均可原生直连 NAS，且电脑重启锁屏前即保持在线。
                      </p>
                      {!tunActive && (sysTsServiceRunning || tunBlockedReason) && (
                        <p className="mt-1 text-[11px] font-medium text-amber-700 dark:text-amber-300">
                          ⚠ {tunBlockedReason ?? "检测到官方 Tailscale 正在运行，请先退出/停止（或卸载）后再开启整机模式。"}
                        </p>
                      )}
                    </div>

                    <button
                      type="button"
                      role="switch"
                      aria-checked={tunActive}
                      disabled={busy || (!tunActive && !tunCapable)}
                      onClick={() => handleToggleTunMode(!tunActive)}
                      className={`relative mt-0.5 inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors disabled:cursor-not-allowed disabled:opacity-45 ${
                        tunActive
                          ? "bg-emerald-600 dark:bg-emerald-500"
                          : "bg-slate-300 dark:bg-slate-700"
                      }`}
                      title={
                        tunActive
                          ? "点击关闭整机虚拟网卡模式"
                          : tunCapable
                            ? "点击开启 Wintun 整机虚拟网卡模式"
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

              {activeProvider === "embedded_tsnet" && isEmbeddedLoggedIn ? (
                <div className="rounded-xl border border-emerald-200 bg-emerald-50/60 p-4 dark:border-emerald-500/25 dark:bg-emerald-500/[0.08]">
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <div className="space-y-1">
                      <div className="flex items-center gap-2 text-xs font-semibold text-emerald-800 dark:text-emerald-300">
                        <CheckCircle2 className="h-4 w-4" />
                        <span>已通过内置 Tailscale 登录并在线</span>
                      </div>
                      <div className="flex flex-wrap items-center gap-2 text-xs text-slate-600 dark:text-slate-300">
                        {tailscaleStatus?.account_email && (
                          <span className="font-medium">{tailscaleStatus.account_email}</span>
                        )}
                        {tailscaleStatus?.self_node?.tailscale_ip && (
                          <span className="tabular-metric rounded-md bg-white/80 px-2 py-0.5 font-mono text-[11px] dark:bg-black/30">
                            {tailscaleStatus.self_node.tailscale_ip}
                          </span>
                        )}
                        {tailscaleStatus?.tailnet_name && (
                          <span className="text-[11px] text-slate-500 dark:text-slate-400">
                            ({tailscaleStatus.tailnet_name})
                          </span>
                        )}
                      </div>
                    </div>

                    <button
                      type="button"
                      disabled={busy}
                      onClick={handleLogoutEmbedded}
                      className="inline-flex items-center gap-1.5 rounded-xl border border-rose-200 bg-white px-3.5 py-2 text-xs font-medium text-rose-600 transition hover:bg-rose-50 disabled:opacity-50 dark:border-rose-500/30 dark:bg-[#1B1F2A] dark:text-rose-300 dark:hover:bg-rose-500/15"
                    >
                      {busy ? (
                        <Loader2 className="h-3.5 w-3.5 animate-spin" />
                      ) : (
                        <LogOut className="h-3.5 w-3.5" />
                      )}
                      <span>退出登录</span>
                    </button>
                  </div>
                </div>
              ) : (
                <div className="space-y-3">
                  {activeAuthUrl && (
                    <div className="rounded-xl border border-blue-200 bg-slate-50 p-3.5 dark:border-blue-500/30 dark:bg-[#12151D]">
                      <div className="flex items-center justify-between gap-2 text-xs font-medium text-blue-700 dark:text-blue-300">
                        <span className="flex items-center gap-1.5">
                          <Loader2 className="h-3.5 w-3.5 animate-spin" />
                          <span>等待浏览器完成 OAuth 授权…</span>
                        </span>
                        <button
                          type="button"
                          onClick={() => handleCopyAuthUrl(activeAuthUrl)}
                          className="inline-flex items-center gap-1 rounded-lg bg-white px-2 py-1 text-[11px] font-medium text-slate-700 shadow-sm hover:bg-slate-100 dark:bg-[#1E222E] dark:text-slate-200"
                        >
                          {copiedUrl ? (
                            <Check className="h-3 w-3 text-emerald-500" />
                          ) : (
                            <Copy className="h-3 w-3" />
                          )}
                          <span>复制链接</span>
                        </button>
                      </div>
                      <p className="mt-2 truncate font-mono text-[11px] text-slate-600 dark:text-slate-400">
                        {activeAuthUrl}
                      </p>
                    </div>
                  )}

                  <div className="flex flex-wrap items-center gap-2.5">
                    <button
                      type="button"
                      disabled={busy || !embeddedAvailable}
                      onClick={() => handleEmbeddedLogin("embedded_tsnet")}
                      className="inline-flex items-center gap-2 rounded-xl bg-blue-600 px-4 py-2.5 text-xs font-semibold text-white shadow-sm shadow-blue-600/25 transition hover:bg-blue-700 disabled:opacity-50"
                    >
                      {busy ? (
                        <Loader2 className="h-4 w-4 animate-spin" />
                      ) : (
                        <LogIn className="h-4 w-4" />
                      )}
                      <span>
                        {activeAuthUrl ? "重新打开浏览器授权" : "使用 Tailscale 账号登录"}
                      </span>
                    </button>

                    {activeProvider !== "embedded_tsnet" && embeddedAvailable && (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => handleSwitchProvider("embedded_tsnet")}
                        className="inline-flex items-center gap-1.5 rounded-xl border border-slate-200 bg-white px-3.5 py-2.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
                      >
                        <span>仅切换至内置引擎</span>
                      </button>
                    )}
                  </div>
                </div>
              )}
            </div>
          )}

          {selectedTab === "system_tailscale" && (
            <div className="space-y-4">
              <div className="rounded-xl border border-slate-200 bg-slate-50/80 p-4 text-xs leading-relaxed text-slate-600 dark:border-white/[0.08] dark:bg-[#12151D] dark:text-slate-300">
                <p className="font-semibold text-slate-900 dark:text-slate-100">
                  零侵入复用系统级 Tailscale（Wintun 内核态直通）
                </p>
                <p className="mt-1">
                  如果您的电脑已经安装并常驻官方 Tailscale（例如同时用于访问公司内网或 NAS），
                  可选择此模式直接复用已有节点与路由，不创建额外设备节点。
                </p>
                <div className="mt-3 flex flex-wrap items-center gap-3 text-[11px]">
                  <span
                    className={`rounded-full px-2.5 py-0.5 font-medium ${
                      tailscaleStatus?.system_tailscale_installed
                        ? "bg-emerald-50 text-emerald-700 dark:bg-emerald-500/15 dark:text-emerald-300"
                        : "bg-slate-200/80 text-slate-600 dark:bg-white/[0.08] dark:text-slate-400"
                    }`}
                  >
                    {tailscaleStatus?.system_tailscale_installed
                      ? "已检测到系统 Tailscale"
                      : "未检测到系统 Tailscale"}
                  </span>
                </div>
              </div>

              <div className="flex flex-wrap items-center gap-2.5">
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => handleSwitchProvider("system_tailscale")}
                  className="inline-flex items-center gap-2 rounded-xl bg-blue-600 px-4 py-2.5 text-xs font-semibold text-white shadow-sm transition hover:bg-blue-700 disabled:opacity-50"
                >
                  {busy ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Check className="h-3.5 w-3.5" />
                  )}
                  <span>使用系统级 Tailscale</span>
                </button>
                <button
                  type="button"
                  disabled={busy}
                  onClick={handleOpenSystemLogin}
                  className="inline-flex items-center gap-1.5 rounded-xl border border-slate-200 bg-white px-3.5 py-2.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
                >
                  <ExternalLink className="h-3.5 w-3.5" />
                  <span>唤起官方客户端登录</span>
                </button>
              </div>
            </div>
          )}

          {selectedTab === "headscale" && (
            <div className="space-y-4">
              <div className="space-y-3">
                <div>
                  <label className="mb-1 block text-xs font-medium text-slate-700 dark:text-slate-300">
                    Headscale 控制面地址 (ControlURL)
                  </label>
                  <input
                    type="url"
                    value={headscaleUrl}
                    onChange={(e) => setHeadscaleUrl(e.target.value)}
                    placeholder="https://headscale.yourdomain.com"
                    className="h-9 w-full rounded-xl border border-[#E5E9F0] bg-white px-3 text-xs text-slate-900 placeholder-slate-400 outline-none focus:border-blue-500 focus:ring-2 focus:ring-blue-500/15 dark:border-white/[0.1] dark:bg-[#12151D] dark:text-slate-100"
                  />
                </div>
                <div>
                  <label className="mb-1 block text-xs font-medium text-slate-700 dark:text-slate-300">
                    预授权密钥 AuthKey（可选，留空则走浏览器交互登录）
                  </label>
                  <div className="relative">
                    <KeyRound className="pointer-events-none absolute top-1/2 left-3 h-3.5 w-3.5 -translate-y-1/2 text-slate-400" />
                    <input
                      type="password"
                      value={headscaleAuthKey}
                      onChange={(e) => setHeadscaleAuthKey(e.target.value)}
                      placeholder="可选：hskey-auth-..."
                      className="h-9 w-full rounded-xl border border-[#E5E9F0] bg-white pr-3 pl-9 text-xs text-slate-900 placeholder-slate-400 outline-none focus:border-blue-500 focus:ring-2 focus:ring-blue-500/15 dark:border-white/[0.1] dark:bg-[#12151D] dark:text-slate-100"
                    />
                  </div>
                </div>
              </div>

              {activeAuthUrl && (
                <div className="rounded-xl border border-blue-200 bg-slate-50 p-3 text-xs dark:border-blue-500/30 dark:bg-[#12151D]">
                  <div className="flex items-center justify-between gap-2 text-blue-700 dark:text-blue-300">
                    <span className="font-medium">Headscale 注册链接已生成：</span>
                    <button
                      type="button"
                      onClick={() => handleCopyAuthUrl(activeAuthUrl)}
                      className="inline-flex items-center gap-1 rounded-lg bg-white px-2 py-1 text-[11px] font-medium text-slate-700 shadow-sm dark:bg-[#1E222E] dark:text-slate-200"
                    >
                      <Copy className="h-3 w-3" />
                      <span>复制</span>
                    </button>
                  </div>
                  <p className="mt-1.5 truncate font-mono text-[11px] text-slate-600 dark:text-slate-400">
                    {activeAuthUrl}
                  </p>
                </div>
              )}

              <div className="flex flex-wrap items-center gap-2.5">
                <button
                  type="button"
                  disabled={busy || !embeddedAvailable}
                  onClick={() => handleEmbeddedLogin("headscale")}
                  className="inline-flex items-center gap-2 rounded-xl bg-blue-600 px-4 py-2.5 text-xs font-semibold text-white shadow-sm transition hover:bg-blue-700 disabled:opacity-50"
                >
                  {busy ? (
                    <Loader2 className="h-4 w-4 animate-spin" />
                  ) : (
                    <Server className="h-4 w-4" />
                  )}
                  <span>连接并登录 Headscale</span>
                </button>
                {activeProvider === "headscale" && isEmbeddedLoggedIn && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={handleLogoutEmbedded}
                    className="inline-flex items-center gap-1.5 rounded-xl border border-rose-200 bg-white px-3.5 py-2.5 text-xs font-medium text-rose-600 transition hover:bg-rose-50 dark:border-rose-500/30 dark:bg-[#1E222E] dark:text-rose-300"
                  >
                    <LogOut className="h-3.5 w-3.5" />
                    <span>断开当前节点</span>
                  </button>
                )}
              </div>
            </div>
          )}

          {selectedTab === "direct_lan" && (
            <div className="space-y-4">
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-slate-200 bg-slate-50/80 px-4 py-3 text-xs dark:border-white/[0.08] dark:bg-[#12151D]">
                <span className="text-slate-600 dark:text-slate-300">
                  无需任何云账号，直接通过局域网 IP 连接并走原生 PIN 配对。
                </span>
                {activeProvider !== "direct_lan" && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => handleSwitchProvider("direct_lan")}
                    className="rounded-lg bg-blue-600 px-3 py-1.5 text-[11px] font-semibold text-white hover:bg-blue-700"
                  >
                    切换到局域网模式
                  </button>
                )}
              </div>

              <form onSubmit={handleAddLanPeer} className="grid grid-cols-1 gap-2 sm:grid-cols-12">
                <input
                  type="text"
                  value={lanHostname}
                  onChange={(e) => setLanHostname(e.target.value)}
                  placeholder="设备名（如 卧室主机）"
                  className="h-9 rounded-xl border border-[#E5E9F0] bg-white px-3 text-xs text-slate-900 placeholder-slate-400 outline-none focus:border-blue-500 sm:col-span-4 dark:border-white/[0.1] dark:bg-[#12151D] dark:text-slate-100"
                />
                <input
                  type="text"
                  value={lanIp}
                  onChange={(e) => setLanIp(e.target.value)}
                  placeholder="局域网 IP（如 192.168.1.50）"
                  className="h-9 rounded-xl border border-[#E5E9F0] bg-white px-3 font-mono text-xs text-slate-900 placeholder-slate-400 outline-none focus:border-blue-500 sm:col-span-4 dark:border-white/[0.1] dark:bg-[#12151D] dark:text-slate-100"
                />
                <input
                  type="text"
                  value={lanNotes}
                  onChange={(e) => setLanNotes(e.target.value)}
                  placeholder="备注（可选）"
                  className="h-9 rounded-xl border border-[#E5E9F0] bg-white px-3 text-xs text-slate-900 placeholder-slate-400 outline-none focus:border-blue-500 sm:col-span-2 dark:border-white/[0.1] dark:bg-[#12151D] dark:text-slate-100"
                />
                <button
                  type="submit"
                  disabled={busy}
                  className="inline-flex h-9 items-center justify-center gap-1 rounded-xl bg-blue-600 px-3 text-xs font-semibold text-white transition hover:bg-blue-700 disabled:opacity-50 sm:col-span-2"
                >
                  <Plus className="h-3.5 w-3.5" />
                  <span>添加</span>
                </button>
              </form>

              {lanPeers.length > 0 ? (
                <div className="max-h-40 space-y-1.5 overflow-y-auto">
                  {lanPeers.map((peer) => (
                    <div
                      key={peer.ip}
                      className="flex items-center justify-between rounded-xl border border-[#E5E9F0] bg-white px-3.5 py-2 text-xs dark:border-white/[0.07] dark:bg-[#12151D]"
                    >
                      <div className="flex items-center gap-2.5">
                        <span className="font-semibold text-slate-900 dark:text-slate-100">
                          {peer.hostname}
                        </span>
                        <span className="tabular-metric rounded bg-slate-100 px-1.5 py-0.5 font-mono text-[11px] text-slate-600 dark:bg-white/[0.07] dark:text-slate-300">
                          {peer.ip}
                        </span>
                        {peer.notes && (
                          <span className="text-[11px] text-slate-400">{peer.notes}</span>
                        )}
                      </div>
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => handleRemoveLanPeer(peer.ip)}
                        className="rounded-lg p-1 text-slate-400 transition hover:bg-rose-50 hover:text-rose-600 dark:hover:bg-rose-500/15 dark:hover:text-rose-400"
                        title="移除设备"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  ))}
                </div>
              ) : (
                <p className="text-center text-xs text-slate-400 dark:text-slate-500">
                  暂无手动添加的局域网设备，填写上方 IP 后即可在「远程设备」列表直连。
                </p>
              )}
            </div>
          )}
        </div>

        {/* Footer */}
        <div className="flex items-center justify-between border-t border-[#E5E9F0] bg-slate-50/70 px-6 py-3 dark:border-white/[0.07] dark:bg-[#12151D]">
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
            className="rounded-xl border border-slate-200 bg-white px-4 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
          >
            完成
          </button>
        </div>
      </div>
    </div>
  );
};
