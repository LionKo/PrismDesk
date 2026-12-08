import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { KeyRound, Keyboard, Power, Radio, ShieldCheck, X } from "lucide-react";
import type {
  ActiveSession,
  AppConfig,
  DevicePresetOverride,
  DiagnosticCategory,
  PairedHost,
  PendingPairRequest,
  PreflightReport,
  QualityPreset,
  QualityPresetId,
  ShortcutItem,
  StreamLaunchOptions,
  TailscalePeer,
  TailscaleStatus,
  UnifiedHostStatus,
} from "./types/prismdesk";
import {
  connectNativeSession,
  disconnectNativeSession,
  getActiveSessions,
  getAppConfig,
  getQualityPresets,
  getShortcutCheatsheet,
  getTailscaleStatus,
  getUnifiedHostStatus,
  hideToTray,
  isTauriRuntime,
  listPairedHosts,
  openTailscaleLogin,
  pingTailscalePeer,
  revokePairedHost,
  runPreflightDiagnostics,
  setHostAutoPairSameTailnet,
  setHostPrivacyMode,
  startHostService,
  stopHostService,
  updateAppConfig,
} from "./lib/tauri";
import { TopBar } from "./components/TopBar";
import { HealthStrip } from "./components/HealthStrip";
import { ThisPcBar } from "./components/ThisPcBar";
import { DiagnosticsDrawer } from "./components/DiagnosticsDrawer";
import { DeviceGallery } from "./components/DeviceGallery";
import { AdvancedSettingsDrawer } from "./components/AdvancedSettingsDrawer";
import { PairingModal } from "./components/PairingModal";
import { IncomingPairModal } from "./components/IncomingPairModal";
import { HostSettingsDrawer } from "./components/HostSettingsDrawer";
import { ShortcutModal } from "./components/ShortcutModal";
import { LogCenterDrawer } from "./components/LogCenterDrawer";

function buildOptionsFromPreset(
  peer: TailscalePeer,
  preset: QualityPreset,
  override?: DevicePresetOverride
): StreamLaunchOptions {
  return {
    host_ip: peer.tailscale_ip,
    host_name: peer.hostname,
    app_name: "Desktop",
    preset: override?.preset ?? preset.id,
    width: preset.width,
    height: preset.height,
    fps: preset.fps,
    bitrate_kbps: override?.bitrate_kbps ?? preset.bitrate_kbps,
    codec: override?.codec ?? preset.codec,
    hdr: override?.hdr ?? preset.hdr,
    yuv444: override?.yuv444 ?? preset.yuv444,
    vsync: override?.vsync ?? preset.vsync,
    frame_pacing: override?.frame_pacing ?? preset.frame_pacing,
    window_mode: override?.window_mode ?? preset.window_mode,
    absolute_mouse: override?.absolute_mouse ?? preset.absolute_mouse,
    capture_sys_keys: override?.capture_sys_keys ?? preset.capture_sys_keys,
  };
}

function isCustomizedAgainstPreset(
  options: StreamLaunchOptions,
  preset: QualityPreset | undefined
): boolean {
  if (!preset) return false;
  return (
    options.bitrate_kbps !== preset.bitrate_kbps ||
    options.codec !== preset.codec ||
    options.hdr !== preset.hdr ||
    options.yuv444 !== preset.yuv444 ||
    options.vsync !== preset.vsync ||
    options.frame_pacing !== preset.frame_pacing ||
    options.window_mode !== preset.window_mode ||
    options.absolute_mouse !== preset.absolute_mouse ||
    options.capture_sys_keys !== preset.capture_sys_keys
  );
}

const FALLBACK_PRESET: QualityPreset = {
  id: "office_1440p60",
  name: "办公极清 1440p60",
  tagline: "默认推荐 · 低延迟日常办公",
  description:
    "2560×1440 @ 60fps，内置原生硬解 HEVC 8-bit (SDR)，1:1 绝对鼠标，默认窗口化。",
  width: 2560,
  height: 1440,
  fps: 60,
  bitrate_kbps: 35000,
  codec: "hevc",
  hdr: false,
  yuv444: false,
  vsync: false,
  frame_pacing: false,
  window_mode: "windowed",
  absolute_mouse: true,
  capture_sys_keys: false,
  badges: ["内置原生引擎", "HEVC 8-bit (SDR)", "1:1 绝对鼠标", "窗口化"],
  capability_note:
    "SDR 默认使用 HEVC 8-bit；开启 HDR 后启用 HEVC Main10 (10-bit)。",
  is_default: true,
};

export function App() {
  const [appConfig, setAppConfig] = useState<AppConfig | null>(null);
  const [tailscaleStatus, setTailscaleStatus] =
    useState<TailscaleStatus | null>(null);
  const [pairedHosts, setPairedHosts] = useState<PairedHost[]>([]);
  const [preflightReport, setPreflightReport] =
    useState<PreflightReport | null>(null);
  const [presets, setPresets] = useState<QualityPreset[]>([FALLBACK_PRESET]);
  const [shortcuts, setShortcuts] = useState<ShortcutItem[]>([]);
  const [activeSessions, setActiveSessions] = useState<ActiveSession[]>([]);
  const [hostStatus, setHostStatus] = useState<UnifiedHostStatus | null>(null);

  const [isRefreshing, setIsRefreshing] = useState(false);
  const [diagLoading, setDiagLoading] = useState(false);
  const [togglingService, setTogglingService] = useState(false);
  const [togglingPrivacy, setTogglingPrivacy] = useState(false);
  const [togglingAutoPair, setTogglingAutoPair] = useState(false);
  const [pingingIps, setPingingIps] = useState<Record<string, boolean>>({});
  const [connectingIps, setConnectingIps] = useState<Record<string, boolean>>(
    {}
  );
  const [disconnectingIps, setDisconnectingIps] = useState<
    Record<string, boolean>
  >({});

  const [peerOptionsMap, setPeerOptionsMap] = useState<
    Record<string, StreamLaunchOptions>
  >({});

  // Drawers & Modals
  const [hostDrawerOpen, setHostDrawerOpen] = useState(false);
  const [diagnosticsOpen, setDiagnosticsOpen] = useState(false);
  const [diagnosticsFocus, setDiagnosticsFocus] =
    useState<DiagnosticCategory | null>(null);
  const [logCenterOpen, setLogCenterOpen] = useState(false);
  const [advancedPeerIp, setAdvancedPeerIp] = useState<string | null>(null);
  const [pairingPeer, setPairingPeer] = useState<TailscalePeer | null>(null);
  const [reviewingPairRequest, setReviewingPairRequest] =
    useState<PendingPairRequest | null>(null);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);

  // Subtle Toast
  const [toast, setToast] = useState<string | null>(null);
  const toastTimerRef = useRef<number | null>(null);

  const notify = useCallback((message: string) => {
    setToast(message);
    if (toastTimerRef.current !== null) {
      window.clearTimeout(toastTimerRef.current);
    }
    toastTimerRef.current = window.setTimeout(() => {
      setToast(null);
      toastTimerRef.current = null;
    }, 3400);
  }, []);

  const persistConfigPatch = useCallback(
    async (patch: Partial<AppConfig>, successMsg?: string) => {
      if (!appConfig) return;
      const next: AppConfig = { ...appConfig, ...patch };
      setAppConfig(next);
      try {
        const saved = await updateAppConfig(next);
        setAppConfig(saved);
        if (successMsg) notify(successMsg);
      } catch (err) {
        notify(
          `保存配置失败：${err instanceof Error ? err.message : String(err)}`
        );
      }
    },
    [appConfig, notify]
  );

  const refreshDiagnostics = useCallback(
    async (targetIp?: string | null) => {
      setDiagLoading(true);
      try {
        const report = await runPreflightDiagnostics(targetIp ?? null);
        setPreflightReport(report);
      } catch (err) {
        notify(
          `只读体检失败：${err instanceof Error ? err.message : String(err)}`
        );
      } finally {
        setDiagLoading(false);
      }
    },
    [notify]
  );

  const refreshAll = useCallback(async () => {
    setIsRefreshing(true);
    setDiagLoading(true);
    try {
      const [
        cfg,
        ts,
        paired,
        diag,
        loadedPresets,
        loadedShortcuts,
        sessions,
        host,
      ] = await Promise.all([
        getAppConfig().catch(() => null),
        getTailscaleStatus(),
        listPairedHosts().catch(() => [] as PairedHost[]),
        runPreflightDiagnostics().catch(() => null),
        getQualityPresets().catch(() => [FALLBACK_PRESET]),
        getShortcutCheatsheet().catch(() => [] as ShortcutItem[]),
        getActiveSessions().catch(() => [] as ActiveSession[]),
        getUnifiedHostStatus().catch(() => null),
      ]);

      if (cfg) {
        setAppConfig(cfg);
      }
      setTailscaleStatus(ts);
      setPairedHosts(paired);
      if (diag) setPreflightReport(diag);
      if (loadedPresets.length > 0) setPresets(loadedPresets);
      setShortcuts(loadedShortcuts);
      setActiveSessions(sessions);
      if (host) setHostStatus(host);
    } catch (err) {
      notify(
        `状态刷新失败：${err instanceof Error ? err.message : String(err)}`
      );
    } finally {
      setIsRefreshing(false);
      setDiagLoading(false);
    }
  }, [notify]);

  useEffect(() => {
    refreshAll();
    return () => {
      if (toastTimerRef.current !== null) {
        window.clearTimeout(toastTimerRef.current);
      }
    };
  }, [refreshAll]);

  // Merge paired hosts from unified prismdesk.json with tailscale peers
  const mergedTailscaleStatus = useMemo<TailscaleStatus | null>(() => {
    if (!tailscaleStatus) return null;
    const pairedIpSet = new Set(pairedHosts.map((h) => h.host_ip));
    return {
      ...tailscaleStatus,
      peers: tailscaleStatus.peers.map((peer) => ({
        ...peer,
        paired: peer.paired || pairedIpSet.has(peer.tailscale_ip),
      })),
    };
  }, [tailscaleStatus, pairedHosts]);

  const defaultPreset = useMemo(
    () => presets.find((p) => p.is_default) ?? presets[0] ?? FALLBACK_PRESET,
    [presets]
  );

  const getOptionsForPeer = useCallback(
    (peer: TailscalePeer): StreamLaunchOptions => {
      const existing = peerOptionsMap[peer.tailscale_ip];
      if (existing) return existing;
      const savedOverride = appConfig?.device_presets?.[peer.tailscale_ip];
      const basePreset =
        presets.find((p) => p.id === savedOverride?.preset) ?? defaultPreset;
      return buildOptionsFromPreset(peer, basePreset, savedOverride);
    },
    [peerOptionsMap, appConfig, presets, defaultPreset]
  );

  const isPeerCustomized = useCallback(
    (peer: TailscalePeer): boolean => {
      const options = getOptionsForPeer(peer);
      const preset = presets.find((p) => p.id === options.preset);
      return isCustomizedAgainstPreset(options, preset);
    },
    [getOptionsForPeer, presets]
  );

  const persistPeerOverride = useCallback(
    (hostIp: string, nextOptions: StreamLaunchOptions) => {
      if (!appConfig) return;
      const override: DevicePresetOverride = {
        preset: nextOptions.preset,
        bitrate_kbps: nextOptions.bitrate_kbps,
        codec: nextOptions.codec,
        hdr: nextOptions.hdr,
        yuv444: nextOptions.yuv444,
        vsync: nextOptions.vsync,
        frame_pacing: nextOptions.frame_pacing,
        window_mode: nextOptions.window_mode,
        absolute_mouse: nextOptions.absolute_mouse,
        capture_sys_keys: nextOptions.capture_sys_keys,
      };
      persistConfigPatch({
        device_presets: {
          ...appConfig.device_presets,
          [hostIp]: override,
        },
      });
    },
    [appConfig, persistConfigPatch]
  );

  const handleSelectPreset = useCallback(
    (peer: TailscalePeer, presetId: QualityPresetId) => {
      const preset = presets.find((p) => p.id === presetId) ?? defaultPreset;
      const built = buildOptionsFromPreset(peer, preset);
      setPeerOptionsMap((prev) => ({
        ...prev,
        [peer.tailscale_ip]: built,
      }));
      persistPeerOverride(peer.tailscale_ip, built);
    },
    [presets, defaultPreset, persistPeerOverride]
  );

  const handlePingPeer = useCallback(
    async (peer: TailscalePeer) => {
      const ip = peer.tailscale_ip;
      setPingingIps((prev) => ({ ...prev, [ip]: true }));
      try {
        const res = await pingTailscalePeer(ip);
        setTailscaleStatus((prev) => {
          if (!prev) return prev;
          return {
            ...prev,
            peers: prev.peers.map((p) =>
              p.tailscale_ip === ip
                ? {
                    ...p,
                    tailscale_rtt_ms: res.tailscale_rtt_ms,
                    connection_type: res.reachable
                      ? res.connection_type
                      : p.connection_type,
                    relay: res.relay ?? p.relay,
                  }
                : p
            ),
          };
        });
        if (res.reachable && res.tailscale_rtt_ms !== null) {
          notify(
            `${peer.hostname} Tailscale RTT: ${res.tailscale_rtt_ms.toFixed(
              1
            )} ms (${res.connection_type})`
          );
        } else {
          notify(res.error ?? `无法 Ping 通 ${peer.hostname}`);
        }
      } catch (err) {
        notify(
          `Ping 失败：${err instanceof Error ? err.message : String(err)}`
        );
      } finally {
        setPingingIps((prev) => ({ ...prev, [ip]: false }));
      }
    },
    [notify]
  );

  const handleConnectPeer = useCallback(
    async (peer: TailscalePeer) => {
      const ip = peer.tailscale_ip;
      const wasPaired = peer.paired;
      const options = getOptionsForPeer(peer);
      setConnectingIps((prev) => ({ ...prev, [ip]: true }));
      try {
        const session = await connectNativeSession(options);
        setActiveSessions((prev) => [
          ...prev.filter((s) => s.host_ip !== ip),
          session,
        ]);
        if (!wasPaired) {
          const [refreshedPaired, refreshedTs] = await Promise.all([
            listPairedHosts().catch(() => null),
            getTailscaleStatus().catch(() => null),
          ]);
          if (refreshedPaired) setPairedHosts(refreshedPaired);
          if (refreshedTs) setTailscaleStatus(refreshedTs);
          notify(
            `已自动完成免 PIN 配对并连接 ${peer.hostname}（${options.width}×${options.height}@${options.fps}fps）`
          );
        } else {
          notify(
            `已建立 ${peer.hostname} 原生串流连接（${options.width}×${options.height}@${options.fps}fps）`
          );
        }
      } catch (err) {
        notify(
          `启动连接失败：${err instanceof Error ? err.message : String(err)}`
        );
      } finally {
        setConnectingIps((prev) => ({ ...prev, [ip]: false }));
      }
    },
    [getOptionsForPeer, notify]
  );

  const handleDisconnectPeer = useCallback(
    async (hostIp: string) => {
      setDisconnectingIps((prev) => ({ ...prev, [hostIp]: true }));
      try {
        await disconnectNativeSession(hostIp);
        setActiveSessions((prev) => prev.filter((s) => s.host_ip !== hostIp));
        notify("已断开本地原生串流会话（远端桌面与应用继续运行）");
      } catch (err) {
        notify(
          `断开会话失败：${err instanceof Error ? err.message : String(err)}`
        );
      } finally {
        setDisconnectingIps((prev) => ({ ...prev, [hostIp]: false }));
      }
    },
    [notify]
  );

  const handleOpenTailscaleLogin = useCallback(async () => {
    try {
      const msg = await openTailscaleLogin();
      notify(msg || "已唤起官方 Tailscale 登录界面");
    } catch (err) {
      notify(
        `唤起 Tailscale 失败：${err instanceof Error ? err.message : String(err)}`
      );
    }
  }, [notify]);

  const handleHideToTray = useCallback(async () => {
    try {
      await hideToTray();
      notify("PrismDesk 已最小化到系统托盘，单击托盘图标可随时恢复");
    } catch (err) {
      notify(
        `隐藏到托盘失败：${err instanceof Error ? err.message : String(err)}`
      );
    }
  }, [notify]);

  const handleSetAllowRemoteControl = useCallback(
    async (enabled: boolean) => {
      setTogglingService(true);
      try {
        if (appConfig) {
          const nextConfig: AppConfig = {
            ...appConfig,
            allow_remote_control: enabled,
          };
          setAppConfig(nextConfig);
          try {
            const saved = await updateAppConfig(nextConfig);
            setAppConfig(saved);
          } catch (cfgErr) {
            notify(
              `保存远控开关配置失败：${
                cfgErr instanceof Error ? cfgErr.message : String(cfgErr)
              }`
            );
          }
        }

        const updated = enabled
          ? await startHostService()
          : await stopHostService();
        setHostStatus(updated);
        if (enabled) {
          notify(
            updated.service_running
              ? "已允许远程控制本机并启动 PrismDeskService"
              : updated.legacy_conflict
                ? "已开启开关，但检测到旧版服务占用端口，请在本机被控详情查看"
                : "已开启远控开关，被控服务正在就绪"
          );
        } else {
          notify("已关闭远程控制本机（仅控制其他设备），并恢复物理显示器");
        }
        refreshDiagnostics();
      } catch (err) {
        notify(
          `切换远程控制本机状态失败：${
            err instanceof Error ? err.message : String(err)
          }`
        );
      } finally {
        setTogglingService(false);
      }
    },
    [appConfig, notify, refreshDiagnostics]
  );

  const handleToggleHostService = useCallback(async () => {
    const running = Boolean(hostStatus?.service_running);
    await handleSetAllowRemoteControl(!running);
  }, [hostStatus, handleSetAllowRemoteControl]);

  const handleTogglePrivacy = useCallback(
    async (enabled: boolean) => {
      setTogglingPrivacy(true);
      try {
        const updated = await setHostPrivacyMode(enabled);
        setHostStatus(updated);
        notify(
          enabled
            ? "已开启物理屏防窥黑屏模式"
            : "已关闭物理屏防窥黑屏模式"
        );
      } catch (err) {
        notify(
          `切换防窥模式失败：${err instanceof Error ? err.message : String(err)}`
        );
      } finally {
        setTogglingPrivacy(false);
      }
    },
    [notify]
  );

  const handleToggleAutoPair = useCallback(
    async (enabled: boolean) => {
      setTogglingAutoPair(true);
      try {
        const updated = await setHostAutoPairSameTailnet(enabled);
        setHostStatus(updated);
        setAppConfig((prev) =>
          prev
            ? {
                ...prev,
                auto_pair_same_tailnet: updated.auto_pair_same_tailnet,
              }
            : prev
        );
        notify(
          enabled
            ? "已开启 Tailscale 同账号免 PIN 自动配对"
            : "已关闭同账号免 PIN（新控制端需通过 PIN 审批）"
        );
      } catch (err) {
        notify(
          `切换同账号免 PIN 失败：${
            err instanceof Error ? err.message : String(err)
          }`
        );
      } finally {
        setTogglingAutoPair(false);
      }
    },
    [notify]
  );

  const handleRevokePairedClient = useCallback(
    async (hostIp: string) => {
      try {
        await revokePairedHost(hostIp);
        notify(`已撤销 ${hostIp} 的配对授权`);
        await refreshAll();
      } catch (err) {
        notify(
          `撤销授权失败：${err instanceof Error ? err.message : String(err)}`
        );
      }
    },
    [notify, refreshAll]
  );

  const advancedPeer = useMemo(
    () =>
      mergedTailscaleStatus?.peers.find(
        (p) => p.tailscale_ip === advancedPeerIp
      ) ?? null,
    [mergedTailscaleStatus, advancedPeerIp]
  );

  const advancedOptions = advancedPeer ? getOptionsForPeer(advancedPeer) : null;
  const advancedPreset = advancedOptions
    ? presets.find((p) => p.id === advancedOptions.preset) ?? defaultPreset
    : null;

  const pendingPairs = hostStatus?.pending_pair_requests ?? [];
  const isDemoMode = !isTauriRuntime();

  return (
    <div className="flex min-h-screen flex-col bg-[#0B0E14] text-slate-100">
      <TopBar
        tailscaleStatus={mergedTailscaleStatus}
        isRefreshing={isRefreshing}
        onRefresh={refreshAll}
        onOpenTailscaleLogin={handleOpenTailscaleLogin}
        onOpenShortcuts={() => setShortcutsOpen(true)}
        onOpenLogCenter={() => setLogCenterOpen(true)}
        onHideToTray={handleHideToTray}
        isDemoMode={isDemoMode}
      />

      <main className="mx-auto flex w-full max-w-[1400px] flex-1 flex-col gap-5 px-4 py-5 sm:px-6">
        {/* Compact Read-Only Health Strip */}
        <HealthStrip
          report={preflightReport}
          loading={diagLoading}
          onOpenDiagnostics={(category) => {
            setDiagnosticsFocus(category ?? null);
            setDiagnosticsOpen(true);
          }}
        />

        {/* In-App Incoming Pair Request Banner */}
        {pendingPairs.length > 0 && (
          <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-amber-400/35 bg-gradient-to-r from-amber-500/[0.11] via-[#111622]/90 to-[#111622]/90 px-4 py-3">
            <div className="flex flex-wrap items-center gap-2.5 text-xs">
              <KeyRound className="h-4 w-4 shrink-0 text-amber-400" />
              <span className="font-semibold text-amber-200">
                收到来自「{pendingPairs[0].client_name}」的应用内配对请求
              </span>
              <span className="tabular-metric rounded bg-black/35 px-1.5 py-0.5 text-[11px] text-cyan-200">
                {pendingPairs[0].client_ip}
              </span>
              {pendingPairs.length > 1 && (
                <span className="text-[11px] text-amber-300/80">
                  （另有 {pendingPairs.length - 1} 条待审批）
                </span>
              )}
            </div>

            <button
              type="button"
              onClick={() => setReviewingPairRequest(pendingPairs[0])}
              className="inline-flex items-center gap-1.5 rounded-xl bg-amber-400 px-3.5 py-1.5 text-xs font-semibold text-slate-950 transition hover:bg-amber-300"
            >
              <ShieldCheck className="h-3.5 w-3.5" />
              <span>立即核对并审批</span>
            </button>
          </div>
        )}

        {/* Active Native Sessions Banner */}
        {activeSessions.length > 0 && (
          <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-cyan-400/30 bg-gradient-to-r from-cyan-400/[0.1] via-[#111622]/90 to-[#111622]/90 px-4 py-3 shadow-[0_0_28px_-12px_rgba(34,211,238,0.45)]">
            <div className="flex flex-wrap items-center gap-3">
              <div className="flex items-center gap-2 text-xs font-semibold text-cyan-200">
                <Radio className="h-4 w-4 animate-pulse text-cyan-400" />
                <span>活跃原生串流会话</span>
              </div>
              {activeSessions.map((session) => (
                <div
                  key={session.session_id}
                  className="flex flex-wrap items-center gap-2 rounded-xl border border-white/[0.08] bg-[#0B0E14]/75 px-3 py-1.5 text-xs"
                >
                  <span className="font-semibold text-slate-100">
                    {session.host_name}
                  </span>
                  <span className="tabular-metric text-[11px] text-slate-400">
                    {session.host_ip} · {session.width}×{session.height}@
                    {session.fps}
                  </span>
                  <button
                    type="button"
                    onClick={() => handleDisconnectPeer(session.host_ip)}
                    disabled={Boolean(disconnectingIps[session.host_ip])}
                    className="ml-1 inline-flex items-center gap-1 rounded-md border border-rose-500/35 bg-rose-500/15 px-2 py-0.5 text-[11px] font-medium text-rose-200 transition hover:bg-rose-500/25 disabled:opacity-50"
                  >
                    <Power className="h-3 w-3" />
                    <span>本地断开会话</span>
                  </button>
                </div>
              ))}
            </div>

            <div className="flex items-center gap-3">
              <span className="hidden text-[11px] text-slate-400 xl:inline">
                本地断开仅关闭原生串流窗口，不终止远端应用
              </span>
              <button
                type="button"
                onClick={() => setShortcutsOpen(true)}
                className="inline-flex items-center gap-1.5 rounded-lg border border-cyan-400/30 bg-cyan-400/10 px-2.5 py-1.5 text-xs font-medium text-cyan-200 transition hover:bg-cyan-400/20"
              >
                <Keyboard className="h-3.5 w-3.5" />
                <span>快捷键速查</span>
              </button>
            </div>
          </div>
        )}

        {/* Unified This-PC Remote-Control Status Bar (UU远程 style) */}
        <ThisPcBar
          tailscaleStatus={mergedTailscaleStatus}
          hostStatus={hostStatus}
          appConfig={appConfig}
          togglingAllowRemote={togglingService}
          togglingPrivacy={togglingPrivacy}
          togglingAutoPair={togglingAutoPair}
          onToggleAllowRemote={handleSetAllowRemoteControl}
          onTogglePrivacy={handleTogglePrivacy}
          onToggleAutoPair={handleToggleAutoPair}
          onToggleAutostartMinimized={(next) =>
            persistConfigPatch(
              { autostart_minimized: next },
              next
                ? "已开启开机自启并隐藏到托盘"
                : "已关闭开机自启并隐藏到托盘"
            )
          }
          onOpenHostDrawer={() => setHostDrawerOpen(true)}
        />

        {/* Primary Unified Device Gallery ("我的设备") */}
        <DeviceGallery
          tailscaleStatus={mergedTailscaleStatus}
          presets={presets}
          activeSessions={activeSessions}
          getOptionsForPeer={getOptionsForPeer}
          isPeerCustomized={isPeerCustomized}
          pingingIps={pingingIps}
          connectingIps={connectingIps}
          disconnectingIps={disconnectingIps}
          onSelectPreset={handleSelectPreset}
          onPingPeer={handlePingPeer}
          onConnectPeer={handleConnectPeer}
          onDisconnectPeer={handleDisconnectPeer}
          onStartPairing={(peer) => setPairingPeer(peer)}
          onOpenAdvanced={(peer) => setAdvancedPeerIp(peer.tailscale_ip)}
          onOpenShortcuts={() => setShortcutsOpen(true)}
          onOpenTailscaleLogin={handleOpenTailscaleLogin}
          onRefresh={refreshAll}
        />
      </main>

      {/* Minimal Footer */}
      <footer className="border-t border-white/[0.06] bg-[#0B0E14]/80">
        <div className="mx-auto flex max-w-[1400px] flex-wrap items-center justify-between gap-2 px-4 py-3 text-[11px] text-slate-500 sm:px-6">
          <span>
            PrismDesk · GPL-3.0 开源一体化远程桌面 · 零广告 · 统一配置
            prismdesk.json
          </span>
          <span className="tabular-metric">
            内置原生串流引擎 · PrismDeskService (Named Pipe IPC) · 虚拟屏 VDA
          </span>
        </div>
      </footer>

      {/* Drawers & Modals */}
      <HostSettingsDrawer
        open={hostDrawerOpen}
        hostStatus={hostStatus}
        tailscaleStatus={mergedTailscaleStatus}
        appConfig={appConfig}
        togglingService={togglingService}
        togglingPrivacy={togglingPrivacy}
        togglingAutoPair={togglingAutoPair}
        onToggleService={handleToggleHostService}
        onTogglePrivacy={handleTogglePrivacy}
        onToggleAutoPair={handleToggleAutoPair}
        onUpdateVirtualDisplayConfig={(key, value) =>
          persistConfigPatch(
            { [key]: value },
            "已更新虚拟显示器配置并写入 prismdesk.json"
          )
        }
        onReviewPendingPair={(req) => setReviewingPairRequest(req)}
        onRevokePairedClient={handleRevokePairedClient}
        onOpenLogCenter={() => setLogCenterOpen(true)}
        onClose={() => setHostDrawerOpen(false)}
      />
      <DiagnosticsDrawer
        open={diagnosticsOpen}
        report={preflightReport}
        focusCategory={diagnosticsFocus}
        loading={diagLoading}
        onRefresh={() => refreshDiagnostics()}
        onClose={() => setDiagnosticsOpen(false)}
        onNotify={notify}
      />

      <LogCenterDrawer
        open={logCenterOpen}
        onClose={() => setLogCenterOpen(false)}
        onNotify={notify}
      />

      <AdvancedSettingsDrawer
        open={Boolean(advancedPeer && advancedOptions)}
        peer={advancedPeer}
        options={advancedOptions}
        preset={advancedPreset}
        onChange={(next) => {
          if (!advancedPeer) return;
          setPeerOptionsMap((prev) => ({
            ...prev,
            [advancedPeer.tailscale_ip]: next,
          }));
          persistPeerOverride(advancedPeer.tailscale_ip, next);
        }}
        onResetToPreset={() => {
          if (!advancedPeer || !advancedPreset) return;
          const reset = buildOptionsFromPreset(advancedPeer, advancedPreset);
          setPeerOptionsMap((prev) => ({
            ...prev,
            [advancedPeer.tailscale_ip]: reset,
          }));
          persistPeerOverride(advancedPeer.tailscale_ip, reset);
          notify("已恢复该预设默认参数");
        }}
        onClose={() => setAdvancedPeerIp(null)}
        onConnect={() => {
          if (advancedPeer) {
            handleConnectPeer(advancedPeer);
          }
        }}
      />

      <PairingModal
        peer={pairingPeer}
        onClose={() => setPairingPeer(null)}
        onPairingConfirmed={() => {
          refreshAll();
          notify("已刷新已配对设备状态");
        }}
      />

      <IncomingPairModal
        request={reviewingPairRequest}
        onClose={() => setReviewingPairRequest(null)}
        onResolved={(approved, req) => {
          notify(
            approved
              ? `已批准「${req.client_name}」(${req.client_ip}) 的配对并绑定证书`
              : `已拒绝「${req.client_name}」的配对请求`
          );
          refreshAll();
        }}
      />

      <ShortcutModal
        open={shortcutsOpen}
        shortcuts={shortcuts}
        onClose={() => setShortcutsOpen(false)}
      />

      {/* Subtle Glass Toast */}
      {toast && (
        <div
          role="status"
          className="fixed bottom-5 right-5 z-50 flex max-w-md items-center gap-2.5 rounded-xl border border-cyan-400/30 bg-[#111622]/95 px-4 py-2.5 text-xs text-slate-100 shadow-[0_16px_40px_-10px_rgba(0,0,0,0.85)] backdrop-blur-md"
        >
          <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-cyan-400" />
          <span className="leading-relaxed">{toast}</span>
          <button
            type="button"
            onClick={() => setToast(null)}
            aria-label="关闭提示"
            className="ml-1 rounded p-0.5 text-slate-400 transition hover:text-slate-100"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}
    </div>
  );
}

export default App;
