import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  FileText,
  KeyRound,
  Loader2,
  Power,
  RefreshCw,
  RotateCcw,
  Undo2,
  X,
} from "lucide-react";
import type {
  ActiveSession,
  AppConfig,
  AppVersionInfo,
  DevicePresetOverride,
  DownloadedUpdateInfo,
  HostPrivacyPolicyPatch,
  LocalDisplayProfile,
  PairedHost,
  PendingPairRequest,
  PreflightReport,
  QualityPreset,
  QualityPresetId,
  ShortcutItem,
  StreamLaunchOptions,
  StreamTelemetrySnapshot,
  TailscalePeer,
  TailscaleStatus,
  UnifiedHostStatus,
  UpdateCheckResult,
  UpdateDownloadProgress,
} from "./types/prismdesk";
import {
  cancelUpdateDownload,
  checkForUpdates,
  connectNativeSession,
  disconnectNativeSession,
  downloadUpdate,
  getActiveSessions,
  getAppConfig,
  getAppVersionInfo,
  getLocalDisplayProfile,
  getPeerWallpaper,
  getQualityPresets,
  getSessionTelemetry,
  getShortcutCheatsheet,
  getTailscaleStatus,
  getUnifiedHostStatus,
  hideToTray,
  installDownloadedUpdate,
  isPeerControllingThisHost,
  isTauriRuntime,
  listPairedHosts,
  openReleasePage,
  pingTailscalePeer,
  remotePowerAction,
  revokePairedHost,
  runPreflightDiagnostics,
  setHostAutoPairSameTailnet,
  startHostService,
  stopHostService,
  subscribeDisplayProfileChanged,
  subscribeTrayQuickConnect,
  subscribeUpdateDownloadProgress,
  syncWindowTheme,
  updateAppConfig,
  updateHostPrivacyPolicy,
} from "./lib/tauri";
import { Sidebar, type NavTab, type ThemeMode } from "./components/Sidebar";
import { TitleBar } from "./components/TitleBar";
import { DevicesView } from "./components/DevicesView";
import { isRemoteControlSupported } from "./components/DeviceCard";
import { HostView } from "./components/HostView";
import { DiagnosticsView } from "./components/DiagnosticsView";
import {
  SettingsView,
  type SettingsSubTab,
} from "./components/SettingsView";
import { AdvancedSettingsDrawer } from "./components/AdvancedSettingsDrawer";
import { PairingModal } from "./components/PairingModal";
import { IncomingPairModal } from "./components/IncomingPairModal";
import { ShortcutModal } from "./components/ShortcutModal";
import { UpdateModal } from "./components/UpdateModal";
import { NetworkAuthModal } from "./components/NetworkAuthModal";
import {
  RemotePowerModal,
  type RemotePowerTarget,
  type SelectablePowerAction,
} from "./components/RemotePowerModal";

type ToastKind = "info" | "success" | "error";

interface ToastState {
  message: string;
  kind: ToastKind;
}

interface ConnectionErrorState {
  hostIp: string;
  hostName: string;
  message: string;
}

interface PendingPowerUndoState {
  hostIp: string;
  hostName: string;
  action: "shutdown" | "reboot";
  remainingSecs: number;
  cancelling: boolean;
}

interface CachedPeerWallpaper {
  etag: string;
  dataUrl: string;
}

const WALLPAPER_STORAGE_KEY = "prismdesk-peer-wallpapers-v1";

function loadCachedWallpapers(): Record<string, CachedPeerWallpaper> {
  try {
    const raw = localStorage.getItem(WALLPAPER_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as Record<string, CachedPeerWallpaper>;
    return parsed && typeof parsed === "object" ? parsed : {};
  } catch {
    return {};
  }
}

function saveCachedWallpapers(map: Record<string, CachedPeerWallpaper>): void {
  try {
    const entries = Object.entries(map).slice(-8);
    localStorage.setItem(
      WALLPAPER_STORAGE_KEY,
      JSON.stringify(Object.fromEntries(entries))
    );
  } catch {
    // ignore storage quota errors
  }
}

function getInitialTheme(): ThemeMode {
  try {
    return localStorage.getItem("prismdesk-theme") === "dark" ? "dark" : "light";
  } catch {
    return "light";
  }
}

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
    width: override?.width ?? preset.width,
    height: override?.height ?? preset.height,
    fps: override?.fps ?? preset.fps,
    bitrate_kbps: override?.bitrate_kbps ?? preset.bitrate_kbps,
    codec: override?.codec ?? preset.codec,
    hdr: override?.hdr ?? preset.hdr,
    yuv444: override?.yuv444 ?? preset.yuv444,
    vsync: override?.vsync ?? preset.vsync,
    frame_pacing: override?.frame_pacing ?? preset.frame_pacing,
    window_mode: override?.window_mode ?? preset.window_mode,
    absolute_mouse: override?.absolute_mouse ?? preset.absolute_mouse,
    capture_sys_keys: override?.capture_sys_keys ?? preset.capture_sys_keys,
    color_range: override?.color_range ?? preset.color_range ?? "full",
    sharpness: override?.sharpness ?? preset.sharpness ?? 20,
    low_latency_mode: override?.low_latency_mode ?? preset.low_latency_mode ?? true,
    match_local_display:
      override?.match_local_display ?? preset.match_local_display ?? false,
    show_perf_hud: override?.show_perf_hud ?? preset.show_perf_hud ?? false,
  };
}

function isCustomizedAgainstPreset(
  options: StreamLaunchOptions,
  preset: QualityPreset | undefined
): boolean {
  if (!preset) return false;
  return (
    options.width !== preset.width ||
    options.height !== preset.height ||
    options.fps !== preset.fps ||
    options.bitrate_kbps !== preset.bitrate_kbps ||
    options.codec !== preset.codec ||
    options.hdr !== preset.hdr ||
    options.yuv444 !== preset.yuv444 ||
    options.vsync !== preset.vsync ||
    options.frame_pacing !== preset.frame_pacing ||
    options.window_mode !== preset.window_mode ||
    options.absolute_mouse !== preset.absolute_mouse ||
    options.capture_sys_keys !== preset.capture_sys_keys ||
    options.color_range !== (preset.color_range ?? "full") ||
    options.sharpness !== (preset.sharpness ?? 20) ||
    options.low_latency_mode !== (preset.low_latency_mode ?? true) ||
    options.match_local_display !== (preset.match_local_display ?? false) ||
    options.show_perf_hud !== (preset.show_perf_hud ?? false)
  );
}

function buildOverrideDiff(
  options: StreamLaunchOptions,
  preset: QualityPreset | undefined
): DevicePresetOverride {
  if (!preset) {
    return {
      preset: options.preset,
      width: options.width,
      height: options.height,
      fps: options.fps,
      bitrate_kbps: options.bitrate_kbps,
      codec: options.codec,
      hdr: options.hdr,
      yuv444: options.yuv444,
      vsync: options.vsync,
      frame_pacing: options.frame_pacing,
      window_mode: options.window_mode,
      absolute_mouse: options.absolute_mouse,
      capture_sys_keys: options.capture_sys_keys,
      color_range: options.color_range,
      sharpness: options.sharpness,
      low_latency_mode: options.low_latency_mode,
      match_local_display: options.match_local_display,
      show_perf_hud: options.show_perf_hud,
    };
  }
  return {
    preset: options.preset,
    width: options.width !== preset.width ? options.width : null,
    height: options.height !== preset.height ? options.height : null,
    fps: options.fps !== preset.fps ? options.fps : null,
    bitrate_kbps:
      options.bitrate_kbps !== preset.bitrate_kbps ? options.bitrate_kbps : null,
    codec: options.codec !== preset.codec ? options.codec : null,
    hdr: options.hdr !== preset.hdr ? options.hdr : null,
    yuv444: options.yuv444 !== preset.yuv444 ? options.yuv444 : null,
    vsync: options.vsync !== preset.vsync ? options.vsync : null,
    frame_pacing:
      options.frame_pacing !== preset.frame_pacing ? options.frame_pacing : null,
    window_mode:
      options.window_mode !== preset.window_mode ? options.window_mode : null,
    absolute_mouse:
      options.absolute_mouse !== preset.absolute_mouse
        ? options.absolute_mouse
        : null,
    capture_sys_keys:
      options.capture_sys_keys !== preset.capture_sys_keys
        ? options.capture_sys_keys
        : null,
    color_range:
      options.color_range !== (preset.color_range ?? "full")
        ? options.color_range
        : null,
    sharpness:
      options.sharpness !== (preset.sharpness ?? 20) ? options.sharpness : null,
    low_latency_mode:
      options.low_latency_mode !== (preset.low_latency_mode ?? true)
        ? options.low_latency_mode
        : null,
    match_local_display:
      options.match_local_display !== (preset.match_local_display ?? false)
        ? options.match_local_display
        : null,
    show_perf_hud:
      options.show_perf_hud !== (preset.show_perf_hud ?? false)
        ? options.show_perf_hud
        : null,
  };
}

const FALLBACK_PRESET: QualityPreset = {
  id: "native_ultra",
  name: "原画 1:1 匹配本机",
  tagline: "自动匹配本机分辨率与高刷 · 全范围色彩 + 锐化 · 默认推荐",
  description:
    "自动同步本机物理分辨率与刷新率，内置原生硬解 HEVC 8-bit (BT.709 Full) + CAS 文字锐化，默认无边框全屏。",
  width: 2560,
  height: 1440,
  fps: 60,
  bitrate_kbps: 50000,
  codec: "hevc",
  hdr: false,
  yuv444: false,
  vsync: false,
  frame_pacing: false,
  window_mode: "borderless",
  absolute_mouse: true,
  capture_sys_keys: false,
  color_range: "full",
  sharpness: 20,
  low_latency_mode: true,
  match_local_display: true,
  show_perf_hud: false,
  badges: ["默认原画", "HEVC 8-bit Full", "无边框全屏"],
  capability_note:
    "自动匹配本机显示器点对点分辨率；SDR 默认 HEVC 8-bit 4:2:0，开启 HDR 后启用 HEVC Main10 (10-bit)。",
  is_default: true,
};

export function App() {
  // Navigation & Theme
  const [activeTab, setActiveTab] = useState<NavTab>("devices");
  const [selectedPeerIp, setSelectedPeerIp] = useState<string | null>(null);
  const [peerWallpapers, setPeerWallpapers] = useState<
    Record<string, CachedPeerWallpaper>
  >(loadCachedWallpapers);
  const wallpaperFetchInFlightRef = useRef<Set<string>>(new Set());
  const [settingsSubTab, setSettingsSubTab] =
    useState<SettingsSubTab>("general");
  const [theme, setTheme] = useState<ThemeMode>(getInitialTheme);

  // Sync theme with <html class="dark">, Win11 DWM chrome & localStorage
  useEffect(() => {
    const root = document.documentElement;
    const isDark = theme === "dark";
    if (isDark) {
      root.classList.add("dark");
    } else {
      root.classList.remove("dark");
    }
    void syncWindowTheme(isDark);
    try {
      localStorage.setItem("prismdesk-theme", theme);
    } catch {
      // ignore storage errors
    }
  }, [theme]);

  // Backend Data State
  const [appConfig, setAppConfig] = useState<AppConfig | null>(null);
  const [tailscaleStatus, setTailscaleStatus] =
    useState<TailscaleStatus | null>(null);
  const [pairedHosts, setPairedHosts] = useState<PairedHost[]>([]);
  const [preflightReport, setPreflightReport] =
    useState<PreflightReport | null>(null);
  const [presets, setPresets] = useState<QualityPreset[]>([FALLBACK_PRESET]);
  const [shortcuts, setShortcuts] = useState<ShortcutItem[]>([]);
  const [activeSessions, setActiveSessions] = useState<ActiveSession[]>([]);
  const [sessionTelemetry, setSessionTelemetry] =
    useState<StreamTelemetrySnapshot | null>(null);
  const [localDisplay, setLocalDisplay] = useState<LocalDisplayProfile | null>(
    null
  );
  const [hostStatus, setHostStatus] = useState<UnifiedHostStatus | null>(null);
  const [versionInfo, setVersionInfo] = useState<AppVersionInfo | null>(null);

  // Auto-Updater State
  const [updateCheck, setUpdateCheck] = useState<UpdateCheckResult | null>(null);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [updateError, setUpdateError] = useState<string | null>(null);
  const [downloadingUpdate, setDownloadingUpdate] = useState(false);
  const [downloadProgress, setDownloadProgress] =
    useState<UpdateDownloadProgress | null>(null);
  const [downloadedUpdate, setDownloadedUpdate] =
    useState<DownloadedUpdateInfo | null>(null);
  const [installChoice, setInstallChoice] = useState<boolean | null>(null);
  const [updateResume, setUpdateResume] = useState("");
  const [installingUpdate, setInstallingUpdate] = useState(false);
  const [updateModalOpen, setUpdateModalOpen] = useState(false);
  const lastUpdateCheckAtRef = useRef<number>(0);
  const checkingUpdateRef = useRef(false);

  // Action Loading States
  const [isRefreshing, setIsRefreshing] = useState(false);
  const [diagLoading, setDiagLoading] = useState(false);
  const [togglingService, setTogglingService] = useState(false);
  const [updatingPrivacyPolicy, setUpdatingPrivacyPolicy] = useState(false);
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

  // Persistent Dismissible Connection Error Banner
  const [connectionError, setConnectionError] =
    useState<ConnectionErrorState | null>(null);

  // Modals & Drawers
  const [advancedPeerIp, setAdvancedPeerIp] = useState<string | null>(null);
  const [pairingPeer, setPairingPeer] = useState<TailscalePeer | null>(null);
  const [reviewingPairRequest, setReviewingPairRequest] =
    useState<PendingPairRequest | null>(null);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [networkModalOpen, setNetworkModalOpen] = useState(false);

  // Remote Power Modal + 5s Undo Countdown Toast
  const [powerTarget, setPowerTarget] = useState<RemotePowerTarget | null>(null);
  const [powerSubmitting, setPowerSubmitting] = useState(false);
  const [powerUndoToast, setPowerUndoToast] =
    useState<PendingPowerUndoState | null>(null);

  // Subtle Toast
  const [toast, setToast] = useState<ToastState | null>(null);
  const toastTimerRef = useRef<number | null>(null);

  // Config write serialization & debouncing refs
  const appConfigRef = useRef<AppConfig | null>(null);
  appConfigRef.current = appConfig;
  const pendingPatchRef = useRef<Partial<AppConfig> | null>(null);
  const pendingSuccessMsgRef = useRef<string | null>(null);
  const configFlushTimerRef = useRef<number | null>(null);
  const configWriteChainRef = useRef<Promise<void>>(Promise.resolve());
  const configDirtyRef = useRef(false);

  // Refresh sequence guard against out-of-order async responses
  const refreshSeqRef = useRef(0);
  const fastPollInFlightRef = useRef(false);
  const slowPollInFlightRef = useRef(false);
  const hasActiveSessionRef = useRef(false);
  hasActiveSessionRef.current = activeSessions.length > 0;
  const activeTabRef = useRef<NavTab>(activeTab);
  activeTabRef.current = activeTab;
  const settingsSubTabRef = useRef<SettingsSubTab>(settingsSubTab);
  settingsSubTabRef.current = settingsSubTab;

  const notify = useCallback((message: string, kind: ToastKind = "info") => {
    setToast({ message, kind });
    if (toastTimerRef.current !== null) {
      window.clearTimeout(toastTimerRef.current);
    }
    toastTimerRef.current = window.setTimeout(
      () => {
        setToast(null);
        toastTimerRef.current = null;
      },
      kind === "error" ? 5000 : 3200
    );
  }, []);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    const subscriptions = [
      listen<string>("prismdesk://update-resume", ({ payload }) => setUpdateResume(payload)),
      listen<string>("prismdesk://update-resume-result", ({ payload }) => notify(payload)),
    ];
    return () => {
      for (const subscription of subscriptions) void subscription.then((off) => off());
    };
  }, [notify]);

  const flushPendingConfigPatch = useCallback(() => {
    const patch = pendingPatchRef.current;
    const successMsg = pendingSuccessMsgRef.current;
    pendingPatchRef.current = null;
    pendingSuccessMsgRef.current = null;

    if (!patch) return;

    configWriteChainRef.current = configWriteChainRef.current
      .then(async () => {
        const base = appConfigRef.current;
        if (!base) return;
        const merged: AppConfig = {
          ...base,
          ...patch,
          device_presets: patch.device_presets
            ? { ...base.device_presets, ...patch.device_presets }
            : base.device_presets,
        };
        const saved = await updateAppConfig(merged);
        if (!pendingPatchRef.current) {
          configDirtyRef.current = false;
          appConfigRef.current = saved;
          setAppConfig(saved);
        }
        if (successMsg) {
          notify(successMsg, "success");
        }
      })
      .catch((err) => {
        if (!pendingPatchRef.current) {
          configDirtyRef.current = false;
        }
        notify(
          `保存配置失败：${err instanceof Error ? err.message : String(err)}`,
          "error"
        );
      });
  }, [notify]);

  const persistConfigPatch = useCallback(
    (patch: Partial<AppConfig>, successMsg?: string, debounceMs = 0) => {
      const current = appConfigRef.current;
      if (!current) return;

      const optimistic: AppConfig = {
        ...current,
        ...patch,
        device_presets: patch.device_presets
          ? { ...current.device_presets, ...patch.device_presets }
          : current.device_presets,
      };
      appConfigRef.current = optimistic;
      setAppConfig(optimistic);
      configDirtyRef.current = true;

      const prevQueued = pendingPatchRef.current ?? {};
      pendingPatchRef.current = {
        ...prevQueued,
        ...patch,
        device_presets:
          prevQueued.device_presets || patch.device_presets
            ? {
                ...(prevQueued.device_presets ?? {}),
                ...(patch.device_presets ?? {}),
              }
            : undefined,
      };
      if (successMsg) {
        pendingSuccessMsgRef.current = successMsg;
      }

      if (configFlushTimerRef.current !== null) {
        window.clearTimeout(configFlushTimerRef.current);
        configFlushTimerRef.current = null;
      }

      if (debounceMs > 0) {
        configFlushTimerRef.current = window.setTimeout(() => {
          configFlushTimerRef.current = null;
          flushPendingConfigPatch();
        }, debounceMs);
      } else {
        flushPendingConfigPatch();
      }
    },
    [flushPendingConfigPatch]
  );

  const refreshDiagnostics = useCallback(
    async (targetIp?: string | null) => {
      setDiagLoading(true);
      try {
        const report = await runPreflightDiagnostics(targetIp ?? null);
        setPreflightReport(report);
      } catch (err) {
        notify(
          `网络体检失败：${err instanceof Error ? err.message : String(err)}`,
          "error"
        );
      } finally {
        setDiagLoading(false);
      }
    },
    [notify]
  );

  const presetsRef = useRef<QualityPreset[]>([FALLBACK_PRESET]);

  const applyLoadedPresets = useCallback((loadedPresets: QualityPreset[]) => {
    if (loadedPresets.length === 0) return;
    const prevNative = presetsRef.current.find((p) => p.id === "native_ultra");
    const nextNative = loadedPresets.find((p) => p.id === "native_ultra");
    presetsRef.current = loadedPresets;
    setPresets(loadedPresets);

    if (!nextNative) return;
    setPeerOptionsMap((prev) => {
      let changed = false;
      const nextMap: Record<string, StreamLaunchOptions> = {};
      for (const [ip, opts] of Object.entries(prev)) {
        if (
          opts.match_local_display &&
          (opts.width !== nextNative.width || opts.height !== nextNative.height)
        ) {
          const syncFps =
            opts.preset === "native_ultra" &&
            (!prevNative || opts.fps === prevNative.fps);
          const syncBitrate =
            opts.preset === "native_ultra" &&
            (!prevNative || opts.bitrate_kbps === prevNative.bitrate_kbps);
          nextMap[ip] = {
            ...opts,
            width: nextNative.width,
            height: nextNative.height,
            fps: syncFps ? nextNative.fps : opts.fps,
            bitrate_kbps: syncBitrate
              ? nextNative.bitrate_kbps
              : opts.bitrate_kbps,
          };
          changed = true;
        } else {
          nextMap[ip] = opts;
        }
      }
      return changed ? nextMap : prev;
    });
  }, []);

  const refreshDisplayAndPresets = useCallback(async () => {
    const [profile, loadedPresets] = await Promise.all([
      getLocalDisplayProfile().catch(() => null),
      getQualityPresets().catch(() => null),
    ]);
    if (profile) setLocalDisplay(profile);
    if (loadedPresets && loadedPresets.length > 0) {
      applyLoadedPresets(loadedPresets);
    }
  }, [applyLoadedPresets]);

  const refreshAll = useCallback(async () => {
    const seq = ++refreshSeqRef.current;
    setIsRefreshing(true);
    setDiagLoading(true);
    try {
      const [
        cfg,
        ts,
        paired,
        diag,
        loadedPresets,
        loadedDisplay,
        loadedShortcuts,
        sessions,
        host,
      ] = await Promise.all([
        getAppConfig().catch(() => null),
        getTailscaleStatus(),
        listPairedHosts().catch(() => null),
        runPreflightDiagnostics().catch(() => null),
        getQualityPresets().catch(() => [FALLBACK_PRESET]),
        getLocalDisplayProfile().catch(() => null),
        getShortcutCheatsheet().catch(() => [] as ShortcutItem[]),
        getActiveSessions().catch(() => null),
        getUnifiedHostStatus().catch(() => null),
      ]);

      if (seq !== refreshSeqRef.current) return;

      if (cfg && !configDirtyRef.current) {
        appConfigRef.current = cfg;
        setAppConfig(cfg);
      }
      setTailscaleStatus(ts);
      if (paired) setPairedHosts(paired);
      if (diag) setPreflightReport(diag);
      if (loadedDisplay) setLocalDisplay(loadedDisplay);
      if (loadedPresets.length > 0) applyLoadedPresets(loadedPresets);
      setShortcuts(loadedShortcuts);
      if (sessions) setActiveSessions(sessions);
      if (host) setHostStatus(host);
    } catch (err) {
      if (seq === refreshSeqRef.current) {
        notify(
          `状态刷新失败：${err instanceof Error ? err.message : String(err)}`,
          "error"
        );
      }
    } finally {
      if (seq === refreshSeqRef.current) {
        setIsRefreshing(false);
        setDiagLoading(false);
      }
    }
  }, [notify, applyLoadedPresets]);

  // Initial load + cleanup
  useEffect(() => {
    refreshAll();
    getAppVersionInfo()
      .then((info) => setVersionInfo(info))
      .catch(() => {});

    let unlistenProgress: (() => void) | null = null;
    let unlistenDisplay: (() => void) | null = null;
    let disposed = false;
    subscribeUpdateDownloadProgress((progress) => {
      if (!disposed) {
        setDownloadProgress(progress);
      }
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlistenProgress = fn;
        }
      })
      .catch(() => {});

    subscribeDisplayProfileChanged((profile) => {
      if (disposed) return;
      setLocalDisplay(profile);
      getQualityPresets()
        .then((loadedPresets) => {
          if (!disposed && loadedPresets.length > 0) {
            applyLoadedPresets(loadedPresets);
          }
        })
        .catch(() => {});
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlistenDisplay = fn;
        }
      })
      .catch(() => {});

    const onWindowFocus = () => {
      void refreshDisplayAndPresets();
    };
    const onVisibilityChange = () => {
      if (!document.hidden) {
        void refreshDisplayAndPresets();
      }
    };
    window.addEventListener("focus", onWindowFocus);
    document.addEventListener("visibilitychange", onVisibilityChange);

    return () => {
      disposed = true;
      window.removeEventListener("focus", onWindowFocus);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      if (unlistenProgress) {
        unlistenProgress();
      }
      if (unlistenDisplay) {
        unlistenDisplay();
      }
      if (toastTimerRef.current !== null) {
        window.clearTimeout(toastTimerRef.current);
      }
      if (configFlushTimerRef.current !== null) {
        window.clearTimeout(configFlushTimerRef.current);
      }
    };
  }, [refreshAll, applyLoadedPresets, refreshDisplayAndPresets]);

  // Re-probe active monitor whenever the user opens the quality drawer
  useEffect(() => {
    if (advancedPeerIp) {
      void refreshDisplayAndPresets();
    }
  }, [advancedPeerIp, refreshDisplayAndPresets]);

  // Visibility-aware & stream-aware live polling:
  // Throttles heavy host/tailscale subprocess polling while a native stream is active,
  // and pulls lightweight live telemetry only while streaming.
  useEffect(() => {
    let disposed = false;

    const pollFast = async () => {
      if (disposed || document.hidden || fastPollInFlightRef.current) return;
      fastPollInFlightRef.current = true;
      try {
        const streaming = hasActiveSessionRef.current;
        const needHostPoll =
          !streaming ||
          activeTabRef.current === "host" ||
          (activeTabRef.current === "settings" &&
            settingsSubTabRef.current === "diagnostics");
        const [sessions, host, telemetry] = await Promise.all([
          getActiveSessions().catch(() => null),
          needHostPoll ? getUnifiedHostStatus().catch(() => null) : Promise.resolve(null),
          streaming ? getSessionTelemetry().catch(() => null) : Promise.resolve(null),
        ]);
        if (disposed) return;
        if (sessions) {
          setActiveSessions(sessions);
          if (sessions.length === 0) {
            setSessionTelemetry(null);
          }
        }
        if (host) setHostStatus(host);
        if (streaming) setSessionTelemetry(telemetry);
      } finally {
        fastPollInFlightRef.current = false;
      }
    };

    const pollSlow = async () => {
      // Pause slow subprocess polling (tailscale status / reg / prefs) during active streaming
      if (
        disposed ||
        document.hidden ||
        hasActiveSessionRef.current ||
        slowPollInFlightRef.current
      ) {
        return;
      }
      slowPollInFlightRef.current = true;
      try {
        const [ts, paired, cfg] = await Promise.all([
          getTailscaleStatus().catch(() => null),
          listPairedHosts().catch(() => null),
          configDirtyRef.current
            ? Promise.resolve(null)
            : getAppConfig().catch(() => null),
        ]);
        if (disposed) return;
        if (ts) setTailscaleStatus(ts);
        if (paired) setPairedHosts(paired);
        if (cfg && !configDirtyRef.current) {
          appConfigRef.current = cfg;
          setAppConfig(cfg);
        }
      } finally {
        slowPollInFlightRef.current = false;
      }
    };

    const onVisibilityChange = () => {
      if (!document.hidden) {
        pollFast();
        pollSlow();
      }
    };

    const fastTimer = window.setInterval(pollFast, 3000);
    const slowTimer = window.setInterval(pollSlow, 15000);
    document.addEventListener("visibilitychange", onVisibilityChange);

    return () => {
      disposed = true;
      window.clearInterval(fastTimer);
      window.clearInterval(slowTimer);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  }, []);

  const prevNetDiagKeyRef = useRef<string | null>(null);
  const netDiagKey = tailscaleStatus
    ? `${tailscaleStatus.running}|${tailscaleStatus.logged_in}|${tailscaleStatus.tun_active}|${tailscaleStatus.active_provider}|${tailscaleStatus.backend_state ?? ""}`
    : null;

  // Automatically re-run read-only preflight diagnostics whenever network readiness transitions
  // (e.g. embedded Wintun finishes booting 2-4s after an auto-update), clearing stale startup badges.
  useEffect(() => {
    if (!netDiagKey) return;
    const prev = prevNetDiagKeyRef.current;
    prevNetDiagKeyRef.current = netDiagKey;
    if (prev !== null && prev !== netDiagKey) {
      refreshDiagnostics();
    }
  }, [netDiagKey, refreshDiagnostics]);

  const preflightOverallRef = useRef<PreflightReport["overall"] | null>(null);
  preflightOverallRef.current = preflightReport?.overall ?? null;

  // Also refresh diagnostics once when entering Settings -> Diagnostics if the cached report is still
  // showing a transient error or initializing state (never loop on preflightReport updates).
  useEffect(() => {
    if (
      activeTab === "settings" &&
      settingsSubTab === "diagnostics" &&
      (!preflightOverallRef.current ||
        preflightOverallRef.current === "error" ||
        preflightOverallRef.current === "info")
    ) {
      refreshDiagnostics();
    }
  }, [activeTab, settingsSubTab, refreshDiagnostics]);

  // Fast-poll Tailscale status every 1.5s while reconnecting on startup/upgrade
  // (BackendState Starting/NoState or service TUN booting) so devices appear immediately.
  const isNetworkReconnecting = Boolean(
    tailscaleStatus &&
      !tailscaleStatus.logged_in &&
      !tailscaleStatus.needs_login &&
      (tailscaleStatus.backend_state === "Starting" ||
        tailscaleStatus.backend_state === "NoState")
  );

  useEffect(() => {
    if (!isNetworkReconnecting) return;
    let disposed = false;
    let inFlight = false;
    const timer = window.setInterval(async () => {
      if (disposed || inFlight) return;
      inFlight = true;
      try {
        const next = await getTailscaleStatus();
        if (!disposed) {
          setTailscaleStatus(next);
        }
      } catch {
        // ignore transient boot polling errors
      } finally {
        inFlight = false;
      }
    }, 1500);
    return () => {
      disposed = true;
      window.clearInterval(timer);
    };
  }, [isNetworkReconnecting]);

  // Countdown tick for Remote Shutdown / Reboot Undo Toast
  useEffect(() => {
    if (!powerUndoToast || powerUndoToast.cancelling) return;
    if (powerUndoToast.remainingSecs <= 0) {
      setPowerUndoToast(null);
      refreshAll();
      return;
    }

    const timer = window.setTimeout(() => {
      setPowerUndoToast((prev) =>
        prev ? { ...prev, remainingSecs: prev.remainingSecs - 1 } : null
      );
    }, 1000);

    return () => window.clearTimeout(timer);
  }, [powerUndoToast, refreshAll]);

  // Merge paired hosts with Tailscale peers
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
    (
      hostIp: string,
      nextOptions: StreamLaunchOptions,
      debounceMs = 250
    ) => {
      const basePreset = presets.find((p) => p.id === nextOptions.preset);
      const override = buildOverrideDiff(nextOptions, basePreset);
      persistConfigPatch(
        {
          device_presets: {
            [hostIp]: override,
          },
        },
        undefined,
        debounceMs
      );
    },
    [presets, persistConfigPatch]
  );

  const handleSelectPreset = useCallback(
    (peer: TailscalePeer, presetId: QualityPresetId) => {
      const preset = presets.find((p) => p.id === presetId) ?? defaultPreset;
      const built = buildOptionsFromPreset(peer, preset);
      setPeerOptionsMap((prev) => ({
        ...prev,
        [peer.tailscale_ip]: built,
      }));
      persistPeerOverride(peer.tailscale_ip, built, 0);
      notify(`已切换「${peer.hostname}」为 ${preset.name.split(" ")[0]}`, "info");
    },
    [presets, defaultPreset, persistPeerOverride, notify]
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
          const routeLabel =
            res.connection_type === "direct" ? "直连" : "中转";
          notify(
            `${peer.hostname} 延迟 ${res.tailscale_rtt_ms.toFixed(1)} ms (${routeLabel})`,
            "success"
          );
        } else {
          notify(res.error ?? `无法 Ping 通 ${peer.hostname}`, "error");
        }
      } catch (err) {
        notify(
          `测速失败：${err instanceof Error ? err.message : String(err)}`,
          "error"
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
      if (isPeerControllingThisHost(peer, hostStatus)) {
        const msg = `禁止反向远控：${peer.hostname} (${ip}) 正在远控本机，反向连接会导致双方显示器黑屏死锁。请先断开现有远控会话。`;
        setConnectionError({ hostIp: ip, hostName: peer.hostname, message: msg });
        notify(msg, "error");
        return;
      }
      const wasPaired = peer.paired;
      const options = getOptionsForPeer(peer);
      setConnectionError((prev) => (prev?.hostIp === ip ? null : prev));
      setConnectingIps((prev) => ({ ...prev, [ip]: true }));
      try {
        const session = await connectNativeSession(options);
        setConnectionError(null);
        setActiveSessions((prev) => [
          ...prev.filter((s) => s.host_ip !== ip),
          session,
        ]);

        const [refreshedPaired, refreshedCfg, refreshedTs] = await Promise.all([
          listPairedHosts().catch(() => null),
          configDirtyRef.current
            ? Promise.resolve(null)
            : getAppConfig().catch(() => null),
          !wasPaired
            ? getTailscaleStatus().catch(() => null)
            : Promise.resolve(null),
        ]);
        if (refreshedPaired) setPairedHosts(refreshedPaired);
        if (refreshedCfg && !configDirtyRef.current) {
          appConfigRef.current = refreshedCfg;
          setAppConfig(refreshedCfg);
        }
        if (refreshedTs) setTailscaleStatus(refreshedTs);

        if (
          options.match_local_display &&
          (session.width !== options.width ||
            session.height !== options.height ||
            session.fps !== options.fps)
        ) {
          void refreshDisplayAndPresets();
        }

        notify(
          !wasPaired
            ? `已自动配对并连接 ${peer.hostname}`
            : `已连接 ${peer.hostname}（${session.height}p · ${session.fps}fps）`,
          "success"
        );
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        if (message.includes("已取消建立串流连接")) {
          setConnectionError(null);
          notify(`已取消连接 ${peer.hostname}`, "info");
        } else {
          setConnectionError({
            hostIp: ip,
            hostName: peer.hostname,
            message,
          });
        }
      } finally {
        setConnectingIps((prev) => ({ ...prev, [ip]: false }));
      }
    },
    [getOptionsForPeer, hostStatus, notify, refreshDisplayAndPresets]
  );

  const handleConnectPeerRef = useRef(handleConnectPeer);
  handleConnectPeerRef.current = handleConnectPeer;
  const mergedTailscaleStatusRef = useRef<TailscaleStatus | null>(null);
  mergedTailscaleStatusRef.current = mergedTailscaleStatus;
  const pairedHostsRef = useRef<PairedHost[]>([]);
  pairedHostsRef.current = pairedHosts;

  // Handle "快速连接最近设备" clicks from the Windows system tray menu
  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let disposed = false;
    subscribeTrayQuickConnect((hostIp) => {
      if (disposed) return;
      const existingPeer = mergedTailscaleStatusRef.current?.peers.find(
        (p) => p.tailscale_ip.toLowerCase() === hostIp.toLowerCase()
      );
      if (existingPeer) {
        void handleConnectPeerRef.current(existingPeer);
        return;
      }
      const pairedMatch = pairedHostsRef.current.find(
        (h) => h.host_ip.toLowerCase() === hostIp.toLowerCase()
      );
      const fallbackPeer: TailscalePeer = {
        id: `tray-${hostIp}`,
        hostname: pairedMatch?.host_name || hostIp,
        dns_name: "",
        tailscale_ip: hostIp,
        os: "windows",
        online: true,
        connection_type: "unknown",
        relay: null,
        tailscale_rtt_ms: null,
        is_self: false,
        taildrop_capable: false,
        paired: Boolean(pairedMatch),
        last_seen: null,
      };
      void handleConnectPeerRef.current(fallbackPeer);
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {});
    return () => {
      disposed = true;
      if (unlisten) {
        unlisten();
      }
    };
  }, []);

  const handleDisconnectPeer = useCallback(
    async (hostIp: string) => {
      setDisconnectingIps((prev) => ({ ...prev, [hostIp]: true }));
      try {
        await disconnectNativeSession(hostIp);
        setActiveSessions((prev) => prev.filter((s) => s.host_ip !== hostIp));
        notify("已断开本地串流会话（远端桌面保持运行）");
      } catch (err) {
        notify(
          `断开会话失败：${err instanceof Error ? err.message : String(err)}`,
          "error"
        );
      } finally {
        setDisconnectingIps((prev) => ({ ...prev, [hostIp]: false }));
      }
    },
    [notify]
  );

  const handleOpenTailscaleLogin = useCallback(() => {
    setNetworkModalOpen(true);
  }, []);

  const handleHideToTray = useCallback(async () => {
    try {
      await hideToTray();
      notify("PrismDesk 已最小化到系统托盘");
    } catch (err) {
      notify(
        `隐藏到托盘失败：${err instanceof Error ? err.message : String(err)}`,
        "error"
      );
    }
  }, [notify]);

  const handleSetAllowRemoteControl = useCallback(
    async (enabled: boolean) => {
      setTogglingService(true);
      const prevAllowed = appConfigRef.current?.allow_remote_control ?? !enabled;
      try {
        persistConfigPatch({ allow_remote_control: enabled });
        await configWriteChainRef.current;

        const updated = enabled
          ? await startHostService()
          : await stopHostService();
        setHostStatus(updated);
        if (enabled) {
          notify(
            updated.service_running
              ? "已开启远程控制本机"
              : updated.legacy_conflict
                ? "已开启开关，但检测到端口冲突，请在「本机被控」查看"
                : "已开启远控开关，被控服务正在就绪",
            updated.service_running ? "success" : "info"
          );
        } else {
          notify("已关闭远程控制本机");
        }
        refreshDiagnostics();
      } catch (err) {
        const actualStatus = await getUnifiedHostStatus().catch(() => null);
        if (actualStatus) {
          setHostStatus(actualStatus);
          const reconciled = actualStatus.service_running;
          if (reconciled !== enabled) {
            persistConfigPatch({ allow_remote_control: reconciled });
          }
        } else {
          persistConfigPatch({ allow_remote_control: prevAllowed });
        }
        notify(
          `切换远程控制本机状态失败：${
            err instanceof Error ? err.message : String(err)
          }`,
          "error"
        );
      } finally {
        setTogglingService(false);
      }
    },
    [notify, persistConfigPatch, refreshDiagnostics]
  );

  const handleUpdatePrivacyPolicy = useCallback(
    async (patch: HostPrivacyPolicyPatch, successMessage?: string) => {
      setUpdatingPrivacyPolicy(true);
      try {
        const updated = await updateHostPrivacyPolicy(patch);
        setHostStatus(updated);
        setAppConfig((prev) => {
          if (!prev) return prev;
          const next: AppConfig = {
            ...prev,
            host_privacy_blackout: updated.privacy_blackout_enabled,
            host_ensure_only_display: updated.ensure_only_display,
            host_headless_mode: updated.headless_mode,
            host_strict_privacy_mode: updated.strict_privacy_mode,
            host_mute_audio: updated.mute_host_audio,
            host_mute_prefer_virtual_sink: updated.mute_prefer_virtual_sink,
            host_lock_on_disconnect: updated.lock_on_disconnect,
            host_lock_on_disconnect_delay_secs:
              updated.lock_on_disconnect_delay_secs,
            host_block_local_input: updated.block_local_input,
          };
          appConfigRef.current = next;
          return next;
        });
        notify(
          successMessage ?? "已更新远程隐私策略并同步至宿主服务",
          "success"
        );
      } catch (err) {
        notify(
          `更新隐私策略失败：${err instanceof Error ? err.message : String(err)}`,
          "error"
        );
      } finally {
        setUpdatingPrivacyPolicy(false);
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
        setAppConfig((prev) => {
          const next = prev
            ? {
                ...prev,
                auto_pair_same_tailnet: updated.auto_pair_same_tailnet,
              }
            : prev;
          appConfigRef.current = next;
          return next;
        });
        notify(
          enabled
            ? "已开启同账号免密配对"
            : "已关闭免密配对（新设备需输入 PIN 审批）",
          "success"
        );
      } catch (err) {
        notify(
          `切换免密配对失败：${err instanceof Error ? err.message : String(err)}`,
          "error"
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
        notify(`已撤销 ${hostIp} 的配对授权`, "success");
        await refreshAll();
      } catch (err) {
        notify(
          `撤销授权失败：${err instanceof Error ? err.message : String(err)}`,
          "error"
        );
      }
    },
    [notify, refreshAll]
  );

  // Requirement 3: Remote Power Control handlers
  const handleConfirmRemotePower = useCallback(
    async (
      hostIp: string,
      hostName: string,
      action: SelectablePowerAction
    ) => {
      setPowerSubmitting(true);
      try {
        const result = await remotePowerAction(hostIp, action);
        if (!result.accepted) {
          notify(result.message || "远端设备拒绝了电源指令", "error");
          return;
        }

        setPowerTarget(null);

        if (action === "shutdown" || action === "reboot") {
          const delay = result.delay_secs > 0 ? result.delay_secs : 5;
          setPowerUndoToast({
            hostIp,
            hostName,
            action,
            remainingSecs: delay,
            cancelling: false,
          });
        } else {
          notify(result.message || `已立即锁定 ${hostName} 的屏幕`, "success");
        }
      } catch (err) {
        notify(
          `远端电源指令失败：${err instanceof Error ? err.message : String(err)}`,
          "error"
        );
      } finally {
        setPowerSubmitting(false);
      }
    },
    [notify]
  );

  const handleCancelScheduledPower = useCallback(async () => {
    if (!powerUndoToast || powerUndoToast.cancelling) return;
    const { hostIp, hostName, action } = powerUndoToast;
    setPowerUndoToast((prev) => (prev ? { ...prev, cancelling: true } : null));
    try {
      const res = await remotePowerAction(hostIp, "cancel_shutdown");
      setPowerUndoToast(null);
      if (res.accepted) {
        notify(
          res.message ||
            `已取消 ${hostName} 的${action === "shutdown" ? "关机" : "重启"}计划`,
          "success"
        );
      } else {
        notify(res.message || "未能取消计划关机，可能已开始执行", "error");
      }
    } catch (err) {
      setPowerUndoToast(null);
      notify(
        `取消关机失败：${err instanceof Error ? err.message : String(err)}`,
        "error"
      );
    }
  }, [powerUndoToast, notify]);

  const handleJumpToLogs = useCallback(() => {
    setSettingsSubTab("logs");
    setActiveTab("settings");
  }, []);

  const handleCheckForUpdates = useCallback(
    async (silent = false) => {
      if (checkingUpdateRef.current) return;
      checkingUpdateRef.current = true;
      setCheckingUpdate(true);
      if (!silent) {
        setUpdateError(null);
      }
      try {
        await configWriteChainRef.current;
        const res = await checkForUpdates(
          appConfigRef.current?.include_prerelease
        );
        lastUpdateCheckAtRef.current = Date.now();
        setUpdateCheck(res);
        setUpdateError(null);
        if (res.update_available) {
          if (!silent) {
            notify(`发现新版本 PrismDesk v${res.latest_version}`, "success");
          }
        } else if (!silent) {
          notify(`当前已是最新版本（v${res.current_version}）`, "success");
        }
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (!silent) {
          setUpdateError(msg);
          notify(`检查更新失败：${msg}`, "error");
        }
      } finally {
        checkingUpdateRef.current = false;
        setCheckingUpdate(false);
      }
    },
    [notify]
  );

  const configLoaded = appConfig !== null;
  const autoCheckEnabled = Boolean(appConfig?.auto_check_updates);

  // Background auto-update scheduler for tray-resident lifecycle:
  // 1) Startup check (3s delay, never cancelled by unrelated appConfig object refreshes)
  // 2) Periodic check every 30 minutes while running in the tray
  // 3) Throttled re-check (5 min min gap, immediate retry if prior check failed) on window wake/focus
  useEffect(() => {
    if (!isTauriRuntime() || !configLoaded || !autoCheckEnabled) return;

    const PERIODIC_CHECK_MS = 30 * 60 * 1000;
    const FOCUS_RECHECK_MIN_GAP_MS = 5 * 60 * 1000;

    const triggerIfStale = (minGapMs: number) => {
      const elapsed = Date.now() - lastUpdateCheckAtRef.current;
      if (lastUpdateCheckAtRef.current === 0 || elapsed >= minGapMs) {
        handleCheckForUpdates(true);
      }
    };

    const startupTimer =
      lastUpdateCheckAtRef.current === 0
        ? window.setTimeout(() => {
            triggerIfStale(FOCUS_RECHECK_MIN_GAP_MS);
          }, 3000)
        : null;

    const periodicTimer = window.setInterval(() => {
      triggerIfStale(PERIODIC_CHECK_MS - 1000);
    }, PERIODIC_CHECK_MS);

    const onWakeOrFocus = () => {
      if (document.visibilityState === "visible") {
        triggerIfStale(FOCUS_RECHECK_MIN_GAP_MS);
      }
    };

    document.addEventListener("visibilitychange", onWakeOrFocus);
    window.addEventListener("focus", onWakeOrFocus);

    return () => {
      if (startupTimer !== null) {
        window.clearTimeout(startupTimer);
      }
      window.clearInterval(periodicTimer);
      document.removeEventListener("visibilitychange", onWakeOrFocus);
      window.removeEventListener("focus", onWakeOrFocus);
    };
  }, [configLoaded, autoCheckEnabled, handleCheckForUpdates]);

  const handleStartDownloadUpdate = useCallback(async () => {
    if (!updateCheck?.download_url || !updateCheck.installer_name) {
      notify("当前版本未提供可直接下载的安装包，请前往 Release 页面查看", "error");
      return;
    }
    setDownloadingUpdate(true);
    setUpdateError(null);
    setDownloadProgress({
      version: updateCheck.latest_version,
      stage: "downloading",
      downloaded_bytes: 0,
      total_bytes: updateCheck.file_size,
      percent: 0,
      speed_bps: 0,
    });
    try {
      const info = await downloadUpdate({
        downloadUrl: updateCheck.download_url,
        assetApiUrl: updateCheck.asset_api_url,
        installerName: updateCheck.installer_name,
        expectedSha256: updateCheck.expected_sha256,
        version: updateCheck.latest_version,
      });
      setDownloadedUpdate(info);
      notify(
        info.sha256_verified
          ? `v${info.version} 下载并校验完成，可立即安装升级`
          : `v${info.version} 下载完成，可立即安装升级`,
        "success"
      );
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      if (msg.includes("取消")) {
        notify("已取消下载更新包", "info");
      } else {
        setUpdateError(msg);
        notify(`下载更新失败：${msg}`, "error");
      }
    } finally {
      setDownloadingUpdate(false);
    }
  }, [updateCheck, notify]);

  const handleCancelDownloadUpdate = useCallback(async () => {
    try {
      await cancelUpdateDownload();
    } catch {
      // ignore cancel errors
    }
  }, []);

  const handleInstallUpdate = useCallback(
    async (silent = true) => {
      if (!downloadedUpdate) return;
      setInstallingUpdate(true);
      setUpdateError(null);
      try {
        await installDownloadedUpdate({
          installerPath: downloadedUpdate.installer_path,
          expectedSha256: updateCheck?.expected_sha256 ?? null,
          silent,
        });
        notify(
          isTauriRuntime()
            ? "正在启动更新程序并退出当前实例，稍后将自动重启…"
            : "预览模式：已模拟启动安装包并重启 PrismDesk",
          "success"
        );
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        setUpdateError(msg);
        notify(msg, "error");
      } finally {
        setInstallingUpdate(false);
      }
    },
    [downloadedUpdate, updateCheck, notify]
  );

  const handleIgnoreUpdateVersion = useCallback(
    (version: string) => {
      persistConfigPatch(
        { ignored_update_version: version },
        `已忽略 v${version} 的更新提醒（仍可在系统设置中手动检查）`
      );
    },
    [persistConfigPatch]
  );

  const handleOpenReleasePage = useCallback(
    async (url?: string | null) => {
      try {
        await openReleasePage(url ?? versionInfo?.releases_url ?? null);
      } catch (err) {
        notify(
          `打开 Release 页面失败：${err instanceof Error ? err.message : String(err)}`,
          "error"
        );
      }
    },
    [versionInfo, notify]
  );

  const availableUpdateVersion =
    updateCheck?.update_available &&
    updateCheck.latest_version !== appConfig?.ignored_update_version
      ? updateCheck.latest_version
      : null;

  const handleOpenUpdateFromSidebar = useCallback(() => {
    if (updateCheck?.update_available) {
      setUpdateModalOpen(true);
      return;
    }
    setSettingsSubTab("general");
    setActiveTab("settings");
    if (!checkingUpdate) {
      handleCheckForUpdates(false);
    }
  }, [updateCheck, checkingUpdate, handleCheckForUpdates]);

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

  const errorPeer = useMemo(
    () =>
      connectionError
        ? mergedTailscaleStatus?.peers.find(
            (p) => p.tailscale_ip === connectionError.hostIp
          ) ?? null
        : null,
    [connectionError, mergedTailscaleStatus]
  );

  const pendingPairs = hostStatus?.pending_pair_requests ?? [];
  const isDemoMode = !isTauriRuntime();

  const selectedPeer = useMemo(() => {
    const peers = mergedTailscaleStatus?.peers ?? [];
    if (peers.length === 0) return null;

    if (selectedPeerIp) {
      const explicit = peers.find((p) => p.tailscale_ip === selectedPeerIp);
      if (explicit) return explicit;
    }

    const activeIpSet = new Set(activeSessions.map((s) => s.host_ip));
    const streamingPeer = peers.find((p) => activeIpSet.has(p.tailscale_ip));
    if (streamingPeer) return streamingPeer;

    const sorted = [...peers].sort((a, b) => {
      const aPrimary =
        a.online &&
        isRemoteControlSupported(a) &&
        !isPeerControllingThisHost(a, hostStatus)
          ? 1
          : 0;
      const bPrimary =
        b.online &&
        isRemoteControlSupported(b) &&
        !isPeerControllingThisHost(b, hostStatus)
          ? 1
          : 0;
      if (aPrimary !== bPrimary) return bPrimary - aPrimary;
      if (a.online !== b.online) return a.online ? -1 : 1;
      if (a.paired !== b.paired) return a.paired ? -1 : 1;
      return a.hostname.localeCompare(b.hostname);
    });
    return sorted[0] ?? null;
  }, [mergedTailscaleStatus, selectedPeerIp, activeSessions, hostStatus]);

  const effectiveSelectedPeerIp = selectedPeer?.tailscale_ip ?? null;
  const selectedPeerOnline = Boolean(selectedPeer?.online);
  const selectedPeerPaired = Boolean(selectedPeer?.paired);
  const selectedPeerSupported = selectedPeer
    ? isRemoteControlSupported(selectedPeer)
    : false;

  // Fetch remote desktop/lock-screen wallpaper quietly for the selected paired online peer
  useEffect(() => {
    if (
      !effectiveSelectedPeerIp ||
      !selectedPeerOnline ||
      !selectedPeerPaired ||
      !selectedPeerSupported ||
      activeSessions.length > 0
    ) {
      return;
    }
    if (wallpaperFetchInFlightRef.current.has(effectiveSelectedPeerIp)) {
      return;
    }

    let cancelled = false;
    const ip = effectiveSelectedPeerIp;
    const knownEtag = peerWallpapers[ip]?.etag ?? null;
    wallpaperFetchInFlightRef.current.add(ip);

    void getPeerWallpaper(ip, knownEtag)
      .then((res) => {
        if (cancelled || !res || res.not_modified || !res.data_url) return;
        setPeerWallpapers((prev) => {
          const next = {
            ...prev,
            [ip]: { etag: res.etag, dataUrl: res.data_url! },
          };
          saveCachedWallpapers(next);
          return next;
        });
      })
      .finally(() => {
        wallpaperFetchInFlightRef.current.delete(ip);
      });

    return () => {
      cancelled = true;
    };
  }, [
    effectiveSelectedPeerIp,
    selectedPeerOnline,
    selectedPeerPaired,
    selectedPeerSupported,
    activeSessions.length,
  ]);

  const selectedPeerWallpaper = effectiveSelectedPeerIp
    ? peerWallpapers[effectiveSelectedPeerIp]?.dataUrl ?? null
    : null;

  return (
    <div
      className="flex h-screen w-screen flex-col overflow-hidden text-slate-900 dark:text-slate-100"
      style={{
        background:
          theme === "dark"
            ? "radial-gradient(ellipse 55% 45% at 10% 0%, rgba(37, 99, 235, 0.14), transparent 70%), #10131A"
            : "radial-gradient(ellipse 55% 45% at 10% 0%, rgba(191, 219, 254, 0.35), transparent 70%), #EEF1F6",
      }}
    >
      {/* Full-Width Seamless Mica Top Header */}
      <TitleBar
        activeTab={activeTab}
        activeSessions={activeSessions}
        sessionTelemetry={sessionTelemetry}
        tailscaleStatus={mergedTailscaleStatus}
        theme={theme}
        isRefreshing={isRefreshing}
        appVersion={versionInfo?.version ?? null}
        isDemoMode={isDemoMode}
        onToggleTheme={() =>
          setTheme((prev) => (prev === "light" ? "dark" : "light"))
        }
        onRefresh={refreshAll}
        onOpenTailscaleLogin={handleOpenTailscaleLogin}
        onFocusSession={(hostIp) => {
          setSelectedPeerIp(hostIp);
          setActiveTab("devices");
        }}
      />

      {/* Split Workspace: Left Mica Tree + Right Crisp Rounded Sheet */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        <Sidebar
          activeTab={activeTab}
          onSelectTab={(tab) => {
            setActiveTab(tab);
            if (tab === "settings") {
              setSettingsSubTab("general");
            }
          }}
          selectedPeerIp={effectiveSelectedPeerIp}
          onSelectPeer={(peerIp) => {
            setSelectedPeerIp(peerIp);
            setActiveTab("devices");
          }}
          activeSessions={activeSessions}
          connectingIps={connectingIps}
          tailscaleStatus={mergedTailscaleStatus}
          hostStatus={hostStatus}
          preflightReport={preflightReport}
          availableUpdateVersion={availableUpdateVersion}
          onOpenUpdate={handleOpenUpdateFromSidebar}
        />

        {/* Right Elevated White Rounded Sheet */}
        <main className="flex min-w-0 flex-1 flex-col overflow-hidden rounded-tl-2xl border-t border-l border-slate-900/[0.06] bg-white dark:border-white/[0.065] dark:bg-[#161A23]">
          <div className="flex-1 overflow-y-auto px-8 py-6">
            <div className="mx-auto max-w-[780px] space-y-5">
              {/* Global Incoming Pair Request Banner (non-intrusive, visible from any tab) */}
              {pendingPairs.length > 0 && activeTab !== "host" && (
                <div className="flex shrink-0 flex-wrap items-center justify-between gap-3 rounded-xl border border-amber-500/20 bg-amber-500/[0.07] px-4 py-2.5 dark:border-amber-400/20 dark:bg-amber-500/10">
                  <div className="flex flex-wrap items-center gap-2 text-xs">
                    <KeyRound className="h-3.5 w-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
                    <span className="font-medium text-amber-900 dark:text-amber-200">
                      收到「{pendingPairs[0].client_name}」的配对请求
                    </span>
                    {pendingPairs.length > 1 && (
                      <span className="text-[11px] text-amber-700/80 dark:text-amber-300/80">
                        +{pendingPairs.length - 1}
                      </span>
                    )}
                  </div>

                  <button
                    type="button"
                    onClick={() => setReviewingPairRequest(pendingPairs[0])}
                    className="inline-flex items-center rounded-lg bg-amber-500 px-3 py-1 text-xs font-medium text-white transition hover:bg-amber-600 dark:bg-amber-400 dark:text-slate-950 dark:hover:bg-amber-300"
                  >
                    审批
                  </button>
                </div>
              )}

              {/* Dismissible Inline Connection Error Banner */}
              {connectionError && (
                <div
                  role="alert"
                  className="flex shrink-0 flex-wrap items-start justify-between gap-3 rounded-xl border border-rose-500/20 bg-rose-500/[0.06] px-4 py-3 dark:border-rose-500/25 dark:bg-rose-500/10"
                >
                  <div className="flex min-w-0 flex-1 items-start gap-2.5">
                    <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-rose-600 dark:text-rose-400" />
                    <div className="min-w-0 space-y-0.5">
                      <div className="text-xs font-semibold text-rose-900 dark:text-rose-200">
                        连接「{connectionError.hostName}」失败
                      </div>
                      <p className="break-words text-xs leading-relaxed text-rose-700/90 dark:text-rose-200/85">
                        {connectionError.message}
                      </p>
                    </div>
                  </div>

                  <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                    {errorPeer && errorPeer.online && (
                      <>
                        <button
                          type="button"
                          disabled={Boolean(connectingIps[errorPeer.tailscale_ip])}
                          onClick={() => handleConnectPeer(errorPeer)}
                          className="inline-flex items-center gap-1 rounded-lg border border-rose-300 bg-white px-2.5 py-1 text-xs font-medium text-rose-700 transition hover:bg-rose-50 disabled:opacity-50 dark:border-rose-500/35 dark:bg-rose-500/15 dark:text-rose-200"
                        >
                          <RefreshCw className="h-3 w-3" />
                          <span>重试</span>
                        </button>
                        <button
                          type="button"
                          onClick={() => setPairingPeer(errorPeer)}
                          className="inline-flex items-center gap-1 rounded-lg border border-slate-200 bg-white px-2.5 py-1 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
                        >
                          <KeyRound className="h-3 w-3 text-amber-500" />
                          <span>PIN 配对</span>
                        </button>
                      </>
                    )}
                    <button
                      type="button"
                      onClick={handleJumpToLogs}
                      className="inline-flex items-center gap-1 rounded-lg border border-slate-200 bg-white px-2.5 py-1 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#1E222E] dark:text-slate-200"
                    >
                      <FileText className="h-3 w-3 text-blue-500" />
                      <span>日志</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => setConnectionError(null)}
                      aria-label="关闭错误提示"
                      className="rounded-lg p-1 text-rose-500 transition hover:bg-rose-100 dark:text-rose-300 dark:hover:bg-rose-500/20"
                    >
                      <X className="h-3.5 w-3.5" />
                    </button>
                  </div>
                </div>
              )}

              {/* Active Workspace View */}
              {activeTab === "devices" && (
                <DevicesView
                  tailscaleStatus={mergedTailscaleStatus}
                  hostStatus={hostStatus}
                  selectedPeer={selectedPeer}
                  selectedPeerWallpaper={selectedPeerWallpaper}
                  presets={presets}
                  activeSessions={activeSessions}
                  sessionTelemetry={sessionTelemetry}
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
                  onOpenRemotePower={(hostIp, hostName, action) =>
                    setPowerTarget({ hostIp, hostName, initialAction: action })
                  }
                  onRevokePairing={handleRevokePairedClient}
                  onOpenShortcuts={() => setShortcutsOpen(true)}
                  onOpenTailscaleLogin={handleOpenTailscaleLogin}
                  onRefresh={refreshAll}
                />
              )}

            {activeTab === "host" && (
              <HostView
                hostStatus={hostStatus}
                tailscaleStatus={mergedTailscaleStatus}
                appConfig={appConfig}
                togglingService={togglingService}
                updatingPrivacyPolicy={updatingPrivacyPolicy}
                togglingAutoPair={togglingAutoPair}
                onToggleAllowRemote={handleSetAllowRemoteControl}
                onUpdatePrivacyPolicy={handleUpdatePrivacyPolicy}
                onToggleAutoPair={handleToggleAutoPair}
                onReviewPendingPair={(req) => setReviewingPairRequest(req)}
                onPairRejected={(req) => {
                  notify(`已拒绝「${req.client_name}」的配对请求`, "info");
                  refreshAll();
                }}
                onRevokePairedClient={handleRevokePairedClient}
                onNotify={(msg) => notify(msg, "success")}
              />
            )}

            {activeTab === "settings" && (
              <SettingsView
                subTab={settingsSubTab}
                onSelectSubTab={setSettingsSubTab}
                diagnosticsSeverity={preflightReport?.overall ?? null}
                diagnosticsSlot={
                  <DiagnosticsView
                    report={preflightReport}
                    sessionTelemetry={sessionTelemetry}
                    hostStreamTelemetry={hostStatus?.stream_telemetry ?? null}
                    loading={diagLoading}
                    onRefresh={() => refreshDiagnostics()}
                    onNotify={(msg) => notify(msg, "success")}
                  />
                }
                appConfig={appConfig}
                versionInfo={versionInfo}
                updateCheck={updateCheck}
                checkingUpdate={checkingUpdate}
                updateError={updateError}
                downloadingUpdate={downloadingUpdate}
                downloadProgress={downloadProgress}
                downloadedUpdate={downloadedUpdate}
                installingUpdate={installingUpdate}
                shortcuts={shortcuts}
                theme={theme}
                onSetTheme={setTheme}
                onToggleAutostartMinimized={(next) =>
                  persistConfigPatch(
                    { autostart_minimized: next },
                    next ? "已开启开机自启隐藏到托盘" : "已关闭开机自启隐藏到托盘"
                  )
                }
                onToggleMinimizeToTrayOnClose={(next) =>
                  persistConfigPatch(
                    { minimize_to_tray_on_close: next },
                    next ? "关闭窗口时将最小化到托盘" : "关闭窗口时将直接退出"
                  )
                }
                onToggleAutoCheckUpdates={(next) =>
                  persistConfigPatch(
                    { auto_check_updates: next },
                    next ? "已开启启动时自动检查更新" : "已关闭启动时自动检查更新"
                  )
                }
                onToggleIncludePrerelease={(next) =>
                  persistConfigPatch(
                    { include_prerelease: next },
                    next ? "已开启接收预发布版本更新" : "已切换为仅接收正式版更新"
                  )
                }
                onSaveUpdateSource={(channelUrl, githubToken) =>
                  persistConfigPatch(
                    {
                      update_channel_url: channelUrl,
                      update_github_token: githubToken,
                    },
                    channelUrl || githubToken
                      ? "已保存高级更新源配置"
                      : "已恢复默认官方更新源"
                  )
                }
                onCheckForUpdates={() => handleCheckForUpdates(false)}
                onStartDownloadUpdate={handleStartDownloadUpdate}
                onCancelDownloadUpdate={handleCancelDownloadUpdate}
                onInstallUpdate={setInstallChoice}
                onOpenUpdateModal={() => setUpdateModalOpen(true)}
                onOpenReleasePage={handleOpenReleasePage}
                onHideToTray={handleHideToTray}
                onNotify={(msg) => notify(msg, "info")}
              />
            )}
            </div>
          </div>
        </main>
      </div>

      {/* Modals & Drawers */}
      <AdvancedSettingsDrawer
        open={Boolean(advancedPeer && advancedOptions)}
        peer={advancedPeer}
        presets={presets}
        options={advancedOptions}
        preset={advancedPreset}
        localDisplay={localDisplay}
        controllingThisHost={
          advancedPeer ? isPeerControllingThisHost(advancedPeer, hostStatus) : false
        }
        onSelectPreset={(presetId) => {
          if (advancedPeer) {
            handleSelectPreset(advancedPeer, presetId);
          }
        }}
        onChange={(next) => {
          if (!advancedPeer) return;
          setPeerOptionsMap((prev) => ({
            ...prev,
            [advancedPeer.tailscale_ip]: next,
          }));
          persistPeerOverride(advancedPeer.tailscale_ip, next, 250);
        }}
        onResetToPreset={() => {
          if (!advancedPeer || !advancedPreset) return;
          const reset = buildOptionsFromPreset(advancedPeer, advancedPreset);
          setPeerOptionsMap((prev) => ({
            ...prev,
            [advancedPeer.tailscale_ip]: reset,
          }));
          persistPeerOverride(advancedPeer.tailscale_ip, reset, 0);
          notify("已恢复该预设默认参数", "success");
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
          notify("配对成功，已同步设备状态", "success");
        }}
      />

      <IncomingPairModal
        request={reviewingPairRequest}
        onClose={() => setReviewingPairRequest(null)}
        onResolved={(approved, req) => {
          notify(
            approved
              ? `已批准「${req.client_name}」(${req.client_ip}) 的配对`
              : `已拒绝「${req.client_name}」的配对请求`,
            approved ? "success" : "info"
          );
          refreshAll();
        }}
      />

      <RemotePowerModal
        target={powerTarget}
        submitting={powerSubmitting}
        onConfirm={handleConfirmRemotePower}
        onClose={() => setPowerTarget(null)}
      />

      <ShortcutModal
        open={shortcutsOpen}
        shortcuts={shortcuts}
        onClose={() => setShortcutsOpen(false)}
      />

      <UpdateModal
        open={updateModalOpen}
        updateCheck={updateCheck}
        downloading={downloadingUpdate}
        downloadProgress={downloadProgress}
        downloadedUpdate={downloadedUpdate}
        installing={installingUpdate}
        error={updateError}
        onStartDownload={handleStartDownloadUpdate}
        onCancelDownload={handleCancelDownloadUpdate}
        onInstallUpdate={setInstallChoice}
        onIgnoreVersion={handleIgnoreUpdateVersion}
        onOpenReleasePage={handleOpenReleasePage}
        onClose={() => setUpdateModalOpen(false)}
      />

      <NetworkAuthModal
        open={networkModalOpen}
        tailscaleStatus={mergedTailscaleStatus}
        appConfig={appConfig}
        onClose={() => setNetworkModalOpen(false)}
        onStatusUpdated={(next) => setTailscaleStatus(next)}
        onRefreshAll={refreshAll}
        onNotify={notify}
      />

      {/* Interactive 5-Second Remote Shutdown / Reboot Undo Toast */}
      {powerUndoToast && (
        <div
          role="alert"
          className="fixed right-5 bottom-5 z-50 flex items-center gap-3 rounded-2xl border border-rose-500/25 bg-white/95 px-4 py-3 shadow-popover backdrop-blur-xl animate-pd-toast-in dark:border-rose-500/30 dark:bg-[#141821]/95 dark:shadow-popover-dark"
        >
          <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-rose-500/10 text-rose-600 dark:bg-rose-500/15 dark:text-rose-400">
            {powerUndoToast.action === "shutdown" ? (
              <Power className="h-4 w-4" />
            ) : (
              <RotateCcw className="h-4 w-4" />
            )}
          </div>

          <div className="min-w-0">
            <div className="text-xs font-semibold text-slate-900 dark:text-slate-100">
              {powerUndoToast.hostName} 将在{" "}
              <span className="tabular-metric font-bold text-rose-600 dark:text-rose-400">
                {powerUndoToast.remainingSecs}s
              </span>{" "}
              后{powerUndoToast.action === "shutdown" ? "关机" : "重启"}
            </div>
            <div className="text-[11px] text-slate-500 dark:text-slate-400">
              倒计时结束前可随时撤销此操作
            </div>
          </div>

          <button
            type="button"
            disabled={powerUndoToast.cancelling}
            onClick={handleCancelScheduledPower}
            className="ml-1 inline-flex shrink-0 items-center gap-1.5 rounded-xl bg-rose-600 px-3 py-1.5 text-xs font-medium text-white transition hover:bg-rose-700 active:scale-[0.985] disabled:opacity-60"
          >
            {powerUndoToast.cancelling ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <Undo2 className="h-3.5 w-3.5" />
            )}
            <span>
              {powerUndoToast.action === "shutdown" ? "取消关机" : "取消重启"}
            </span>
          </button>
        </div>
      )}

      {/* Install Update Confirmation Dialog */}
      {installChoice !== null && (
        <div
          className="pd-modal-backdrop z-[200]"
          onClick={() => setInstallChoice(null)}
          onKeyDown={(e) => {
            if (e.key === "Escape") setInstallChoice(null);
          }}
        >
          <section
            role="alertdialog"
            aria-modal="true"
            aria-labelledby="install-title"
            onClick={(e) => e.stopPropagation()}
            className="pd-modal-shell w-full max-w-md p-6"
          >
            <h2
              id="install-title"
              className="text-[15px] font-semibold tracking-[-0.015em] text-slate-900 dark:text-slate-100"
            >
              安装更新会暂时断开远程连接
            </h2>
            <p className="mt-2.5 text-[13px] leading-6 text-slate-600 dark:text-slate-300">
              请先保存工作。安装时 PrismDesk 会关闭并重启远程服务。
              {installChoice && hostStatus?.run_mode === "windows_service_worker"
                ? "系统服务将验证官方签名。支持此功能的控制端会等待最多两分钟，确认新版本上线后尝试重连。"
                : "Windows 可能要求本机管理员确认。若无人能在这台电脑上确认，建议稍后安装。安装后请手动重连。"}
            </p>
            <div className="mt-5 flex justify-end gap-2.5 text-xs">
              <button
                type="button"
                autoFocus
                onClick={() => setInstallChoice(null)}
                className="pd-btn-secondary h-8 px-3.5"
              >
                稍后安装
              </button>
              <button
                type="button"
                className="pd-btn-primary h-8 px-3.5"
                onClick={() => {
                  setInstallChoice(null);
                  void handleInstallUpdate(installChoice);
                }}
              >
                确认安装
              </button>
            </div>
          </section>
        </div>
      )}
      {updateResume && (
        <div
          role="status"
          className="fixed inset-x-0 bottom-6 z-[120] mx-auto flex w-fit max-w-[90vw] items-center gap-4 rounded-2xl border border-white/10 bg-[#141821]/95 px-5 py-3 text-xs text-white shadow-modal backdrop-blur-xl animate-pd-toast-in"
        >
          <Loader2 className="h-4 w-4 animate-spin text-blue-400" />
          <span>{updateResume}</span>
          <button
            className="whitespace-nowrap font-semibold text-blue-400 transition hover:text-blue-300"
            onClick={() => {
              void invoke("cancel_update_reconnect");
              setUpdateResume("");
            }}
          >
            取消重连
          </button>
        </div>
      )}

      {toast && !powerUndoToast && (
        <div
          role="status"
          className={`fixed right-5 bottom-5 z-50 flex max-w-md items-center gap-2.5 rounded-2xl border bg-white/95 px-4 py-2.5 text-xs text-slate-800 shadow-popover backdrop-blur-xl animate-pd-toast-in dark:bg-[#141821]/95 dark:text-slate-100 dark:shadow-popover-dark ${
            toast.kind === "error"
              ? "border-rose-500/25 dark:border-rose-500/35"
              : toast.kind === "success"
                ? "border-emerald-500/25 dark:border-emerald-500/35"
                : "border-slate-900/[0.08] dark:border-white/[0.085]"
          }`}
        >
          <span
            className={`h-2 w-2 shrink-0 rounded-full ${
              toast.kind === "error"
                ? "bg-rose-500"
                : toast.kind === "success"
                  ? "bg-emerald-500"
                  : "bg-blue-500"
            }`}
          />
          <span className="leading-relaxed">{toast.message}</span>
          <button
            type="button"
            onClick={() => setToast(null)}
            aria-label="关闭提示"
            className="ml-1 rounded-md p-0.5 text-slate-400 transition hover:text-slate-700 dark:hover:text-slate-200"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}
    </div>
  );
}

export default App;
