import React, { useEffect, useState } from "react";
import {
  AlertTriangle,
  ChevronDown,
  Play,
  RotateCcw,
  X,
} from "lucide-react";
import { isTailscaleIpAddress } from "../lib/tauri";
import type {
  ColorRangeMode,
  LocalDisplayProfile,
  QualityPreset,
  QualityPresetId,
  StreamLaunchOptions,
  TailscalePeer,
  VideoCodec,
  WindowMode,
} from "../types/prismdesk";

interface AdvancedSettingsDrawerProps {
  open: boolean;
  peer: TailscalePeer | null;
  presets: QualityPreset[];
  options: StreamLaunchOptions | null;
  preset: QualityPreset | null;
  localDisplay: LocalDisplayProfile | null;
  controllingThisHost?: boolean;
  onSelectPreset: (presetId: QualityPresetId) => void;
  onChange: (next: StreamLaunchOptions) => void;
  onResetToPreset: () => void;
  onClose: () => void;
  onConnect: () => void;
}

const WINDOW_MODES: { value: WindowMode; label: string }[] = [
  { value: "windowed", label: "窗口化" },
  { value: "borderless", label: "无边框" },
  { value: "fullscreen", label: "全屏" },
];

const RESOLUTION_OPTIONS: { width: number; height: number; label: string }[] = [
  { width: 1920, height: 1080, label: "1080p" },
  { width: 2560, height: 1440, label: "2K (1440p)" },
  { width: 2560, height: 1600, label: "2.5K (16:10)" },
  { width: 3840, height: 2160, label: "4K (2160p)" },
];

const FPS_OPTIONS: number[] = [60, 90, 120, 144];

const SHARPNESS_CHIPS: { value: number; label: string }[] = [
  { value: 0, label: "关闭" },
  { value: 20, label: "20%" },
  { value: 40, label: "40%" },
  { value: 65, label: "65%" },
];

function getPresetChipTitle(item: QualityPreset): string {
  switch (item.id) {
    case "native_ultra":
      return "原画 1:1";
    case "office_1440p60":
      return "办公 2K60";
    case "smooth_1440p120":
      return "高刷 2K120";
    case "esports_low_latency":
      return "电竞 144Hz";
    case "ultra_4k60":
      return "4K 超清";
    case "saver_1080p":
      return "省流 1080p";
    default:
      return item.name.split(" ")[0];
  }
}

export const AdvancedSettingsDrawer: React.FC<AdvancedSettingsDrawerProps> = ({
  open,
  peer,
  presets,
  options,
  localDisplay,
  controllingThisHost = false,
  onSelectPreset,
  onChange,
  onResetToPreset,
  onClose,
  onConnect,
}) => {
  const [moreExpanded, setMoreExpanded] = useState(false);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open || !peer || !options) return null;

  const bitrateMbps = (options.bitrate_kbps / 1000).toFixed(0);

  const update = <K extends keyof StreamLaunchOptions>(
    key: K,
    value: StreamLaunchOptions[K]
  ) => {
    onChange({ ...options, [key]: value });
  };

  const canZeroPinConnect =
    !peer.paired && peer.online && isTailscaleIpAddress(peer.tailscale_ip);
  const canConnect =
    !controllingThisHost && peer.online && (peer.paired || canZeroPinConnect);
  const isRelayedRoute =
    peer.connection_type === "derp" || peer.connection_type === "peer_relay";

  const handleMatchLocalDisplay = () => {
    if (!localDisplay) return;
    const clampedW = Math.min(3840, Math.max(1280, localDisplay.width));
    const clampedH = Math.min(2160, Math.max(720, localDisplay.height));
    const clampedFps =
      localDisplay.refresh_hz >= 140
        ? 144
        : localDisplay.refresh_hz >= 115
          ? 120
          : localDisplay.refresh_hz >= 85
            ? 90
            : 60;
    const nativePreset = presets.find((p) => p.id === "native_ultra");
    onChange({
      ...options,
      width: clampedW,
      height: clampedH,
      fps: clampedFps,
      bitrate_kbps:
        options.preset === "native_ultra" && nativePreset
          ? nativePreset.bitrate_kbps
          : options.bitrate_kbps,
      match_local_display: true,
    });
  };

  return (
    <div
      className="fixed inset-0 z-50 flex justify-end bg-slate-950/35 backdrop-blur-[2px] dark:bg-black/60"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-labelledby="advanced-drawer-title"
    >
      <aside
        className="flex h-full w-full max-w-[460px] flex-col border-l border-slate-900/[0.07] bg-white shadow-modal dark:border-white/[0.07] dark:bg-[#161922]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-slate-900/[0.07] px-5 py-4 dark:border-white/[0.07]">
          <div className="min-w-0">
            <h2
              id="advanced-drawer-title"
              className="truncate text-[14px] font-semibold tracking-[-0.01em] text-slate-900 dark:text-slate-100"
            >
              画质与低延迟 · {peer.hostname}
            </h2>
            <p className="tabular-metric mt-0.5 truncate font-mono text-[11px] text-slate-400 dark:text-slate-500">
              {peer.tailscale_ip} · {options.width}×{options.height} @{" "}
              {options.fps}fps · {bitrateMbps} Mbps
            </p>
          </div>

          <div className="ml-3 flex shrink-0 items-center gap-1">
            <button
              type="button"
              onClick={onResetToPreset}
              title="恢复当前预设默认值"
              className="inline-flex items-center gap-1 rounded-lg px-2 py-1.5 text-[11.5px] font-medium text-slate-500 transition hover:bg-slate-900/[0.04] hover:text-slate-800 dark:text-slate-400 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
            >
              <RotateCcw className="h-3.5 w-3.5" />
              <span>重置</span>
            </button>
            <button
              type="button"
              onClick={onClose}
              aria-label="关闭画质设置"
              className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-900/[0.04] hover:text-slate-700 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>

        {/* Body — single unified surface divided by hairlines */}
        <div className="flex-1 divide-y divide-slate-900/[0.06] overflow-y-auto dark:divide-white/[0.06]">
          {/* DERP / Relay Bitrate Guardrail Warning */}
          {isRelayedRoute && options.bitrate_kbps > 25000 && (
            <div className="px-5 py-3">
              <div className="flex items-center justify-between gap-3 rounded-lg border border-amber-500/20 bg-amber-500/[0.08] px-3 py-2 text-[11.5px] text-amber-800 dark:text-amber-200">
                <div className="flex items-center gap-2">
                  <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-500" />
                  <span>
                    中转链路（{peer.relay ? `DERP ${peer.relay}` : "Relay"}
                    ），{bitrateMbps} Mbps 易造成排队延迟
                  </span>
                </div>
                <button
                  type="button"
                  onClick={() => onSelectPreset("saver_1080p")}
                  className="shrink-0 rounded-md border border-amber-500/30 bg-white/80 px-2 py-0.5 text-[11px] font-medium text-amber-800 transition hover:bg-white dark:bg-amber-500/20 dark:text-amber-200"
                >
                  切省流
                </button>
              </div>
            </div>
          )}

          {/* Section 1: 画质预设 */}
          <section className="space-y-2.5 px-5 py-4">
            <div className="pd-section-label">画质预设</div>
            <div className="grid grid-cols-3 gap-2">
              {presets.map((item) => {
                const active = options.preset === item.id;
                return (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => onSelectPreset(item.id)}
                    className={`flex flex-col items-start rounded-lg border px-2.5 py-2 text-left transition ${
                      active
                        ? "border-blue-600 bg-blue-50/70 text-blue-700 dark:border-blue-500 dark:bg-blue-500/15 dark:text-blue-300"
                        : "border-slate-900/[0.07] bg-slate-900/[0.02] text-slate-700 hover:border-slate-900/[0.14] hover:bg-slate-900/[0.04] dark:border-white/[0.07] dark:bg-white/[0.025] dark:text-slate-300 dark:hover:border-white/[0.14]"
                    }`}
                  >
                    <div className="flex w-full items-center justify-between gap-1">
                      <span className="truncate text-[12px] font-medium">
                        {getPresetChipTitle(item)}
                      </span>
                      {item.is_default && (
                        <span className="text-[10px] font-medium text-blue-600 dark:text-blue-400">
                          推荐
                        </span>
                      )}
                    </div>
                    <span className="tabular-metric mt-0.5 font-mono text-[10.5px] opacity-70">
                      {item.height}p · {item.fps}Hz
                    </span>
                  </button>
                );
              })}
            </div>
          </section>

          {/* Section 2: 画面与码率 */}
          <section className="space-y-4 px-5 py-4">
            <div className="flex items-center justify-between gap-2">
              <span className="pd-section-label">画面与码率</span>
              {localDisplay && (
                <button
                  type="button"
                  onClick={handleMatchLocalDisplay}
                  title={`当前窗口所在显示器 ${localDisplay.width}×${localDisplay.height} @ ${localDisplay.refresh_hz}Hz (${localDisplay.device_name})`}
                  className="rounded-md px-2 py-0.5 text-[11px] font-medium text-blue-600 transition hover:bg-blue-500/10 dark:text-blue-400"
                >
                  匹配本机
                </button>
              )}
            </div>

            {/* Resolution */}
            <div className="grid grid-cols-4 gap-1.5">
              {RESOLUTION_OPTIONS.map((res) => {
                const active =
                  options.width === res.width && options.height === res.height;
                return (
                  <button
                    key={res.label}
                    type="button"
                    onClick={() =>
                      onChange({
                        ...options,
                        width: res.width,
                        height: res.height,
                        match_local_display: false,
                      })
                    }
                    className={`tabular-metric rounded-lg border px-1.5 py-1.5 text-center text-[11px] font-medium transition ${
                      active
                        ? "border-blue-600 bg-blue-50/70 text-blue-700 dark:border-blue-500 dark:bg-blue-500/15 dark:text-blue-300"
                        : "border-slate-900/[0.07] bg-slate-900/[0.02] text-slate-600 hover:border-slate-900/[0.14] dark:border-white/[0.07] dark:bg-white/[0.025] dark:text-slate-400 dark:hover:border-white/[0.14]"
                    }`}
                  >
                    {res.label}
                  </button>
                );
              })}
            </div>

            {/* FPS */}
            <div className="flex items-center justify-between gap-3">
              <span className="text-[13px] font-medium text-slate-800 dark:text-slate-200">
                目标帧率
              </span>
              <div className="pd-inset inline-flex items-center p-0.5">
                {FPS_OPTIONS.map((fpsVal) => {
                  const active = options.fps === fpsVal;
                  return (
                    <button
                      key={fpsVal}
                      type="button"
                      onClick={() => update("fps", fpsVal)}
                      className={`tabular-metric rounded-md px-2.5 py-1 font-mono text-[11px] font-medium transition ${
                        active
                          ? "bg-blue-600 text-white shadow-sm dark:bg-blue-500"
                          : "text-slate-600 hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-200"
                      }`}
                    >
                      {fpsVal}
                    </button>
                  );
                })}
              </div>
            </div>

            {/* Bitrate Slider */}
            <div className="space-y-1.5">
              <div className="flex items-center justify-between">
                <label
                  htmlFor="bitrate-slider"
                  className="text-[13px] font-medium text-slate-800 dark:text-slate-200"
                >
                  视频码率
                </label>
                <span className="tabular-metric font-mono text-[13px] font-semibold text-blue-600 dark:text-blue-400">
                  {bitrateMbps} Mbps
                </span>
              </div>
              <input
                id="bitrate-slider"
                type="range"
                min={6000}
                max={150000}
                step={1000}
                value={options.bitrate_kbps}
                onChange={(e) => update("bitrate_kbps", Number(e.target.value))}
                className="h-1.5 w-full cursor-pointer appearance-none rounded-lg bg-slate-200 accent-blue-600 dark:bg-white/[0.1] dark:accent-blue-500"
              />
              <div className="tabular-metric flex justify-between font-mono text-[10.5px] text-slate-400 dark:text-slate-500">
                <span>6M</span>
                <span>150M</span>
              </div>
            </div>
          </section>

          {/* Section 3: 清晰度与显示 */}
          <section className="space-y-4 px-5 py-4">
            <div className="pd-section-label">清晰度与显示</div>

            {/* Color Range */}
            <div className="flex items-center justify-between gap-3">
              <span className="text-[13px] font-medium text-slate-800 dark:text-slate-200">
                色彩范围
              </span>
              <div className="pd-inset inline-flex items-center p-0.5">
                {(
                  [
                    { value: "full" as ColorRangeMode, label: "Full" },
                    { value: "limited" as ColorRangeMode, label: "Limited" },
                  ] as const
                ).map((mode) => {
                  const active = options.color_range === mode.value;
                  return (
                    <button
                      key={mode.value}
                      type="button"
                      onClick={() => update("color_range", mode.value)}
                      className={`rounded-md px-3 py-1 text-[11.5px] font-medium transition ${
                        active
                          ? "bg-blue-600 text-white shadow-sm dark:bg-blue-500"
                          : "text-slate-600 hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-200"
                      }`}
                    >
                      {mode.label}
                    </button>
                  );
                })}
              </div>
            </div>

            {/* CAS Sharpening */}
            <div className="space-y-2">
              <div className="flex items-center justify-between">
                <label
                  htmlFor="sharpness-slider"
                  className="text-[13px] font-medium text-slate-800 dark:text-slate-200"
                >
                  CAS 文字锐化
                </label>
                <span className="tabular-metric font-mono text-[12px] font-semibold text-blue-600 dark:text-blue-400">
                  {options.sharpness}%
                </span>
              </div>
              <input
                id="sharpness-slider"
                type="range"
                min={0}
                max={100}
                step={5}
                value={options.sharpness}
                onChange={(e) => update("sharpness", Number(e.target.value))}
                className="h-1.5 w-full cursor-pointer appearance-none rounded-lg bg-slate-200 accent-blue-600 dark:bg-white/[0.1] dark:accent-blue-500"
              />
              <div className="flex flex-wrap gap-1.5">
                {SHARPNESS_CHIPS.map((chip) => {
                  const active = options.sharpness === chip.value;
                  return (
                    <button
                      key={chip.value}
                      type="button"
                      onClick={() => update("sharpness", chip.value)}
                      className={`tabular-metric rounded-md border px-2 py-0.5 text-[11px] font-medium transition ${
                        active
                          ? "border-blue-600 bg-blue-50/70 text-blue-700 dark:border-blue-500 dark:bg-blue-500/15 dark:text-blue-300"
                          : "border-slate-900/[0.07] bg-slate-900/[0.02] text-slate-500 hover:border-slate-900/[0.14] dark:border-white/[0.07] dark:bg-white/[0.025] dark:text-slate-400"
                      }`}
                    >
                      {chip.label}
                    </button>
                  );
                })}
              </div>
            </div>

            {/* Window Mode */}
            <div className="flex items-center justify-between gap-3">
              <span className="text-[13px] font-medium text-slate-800 dark:text-slate-200">
                窗口模式
              </span>
              <div className="pd-inset inline-flex items-center p-0.5">
                {WINDOW_MODES.map((m) => {
                  const active = options.window_mode === m.value;
                  return (
                    <button
                      key={m.value}
                      type="button"
                      onClick={() => update("window_mode", m.value)}
                      className={`rounded-md px-2.5 py-1 text-[11.5px] font-medium transition ${
                        active
                          ? "bg-blue-600 text-white shadow-sm dark:bg-blue-500"
                          : "text-slate-600 hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-200"
                      }`}
                    >
                      {m.label}
                    </button>
                  );
                })}
              </div>
            </div>
          </section>

          {/* Section 4: 低延迟与进阶 */}
          <section className="px-5 py-4">
            <div className="pd-section-label mb-1">低延迟与进阶</div>
            <div className="divide-y divide-slate-900/[0.05] dark:divide-white/[0.05]">
              <ToggleRow
                label="低延迟追帧"
                subtitle="跳过旧帧，杜绝延迟堆积"
                checked={options.low_latency_mode}
                onChange={(v) => update("low_latency_mode", v)}
              />
              <ToggleRow
                label="性能监控 HUD"
                subtitle="Ctrl+Alt+Shift+D 随时切换"
                checked={options.show_perf_hud}
                onChange={(v) => update("show_perf_hud", v)}
              />
            </div>

            {/* Progressive Disclosure: 更多选项 */}
            <div className="mt-2 border-t border-slate-900/[0.05] pt-2 dark:border-white/[0.05]">
              <button
                type="button"
                onClick={() => setMoreExpanded((prev) => !prev)}
                className="flex w-full items-center justify-between rounded-lg py-2 text-[12px] font-medium text-slate-500 transition hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
              >
                <span>更多选项</span>
                <ChevronDown
                  className={`h-3.5 w-3.5 transition-transform duration-150 ${
                    moreExpanded ? "rotate-180" : ""
                  }`}
                />
              </button>

              {moreExpanded && (
                <div className="mt-1 divide-y divide-slate-900/[0.05] dark:divide-white/[0.05]">
                  {/* Video Codec */}
                  <div className="flex items-center justify-between gap-3 py-3">
                    <div>
                      <div className="text-[13px] font-medium text-slate-800 dark:text-slate-200">
                        视频编码器
                      </div>
                    </div>
                    <div className="pd-inset inline-flex items-center p-0.5">
                      {(["hevc", "h264"] as VideoCodec[]).map((codec) => {
                        const active = options.codec === codec;
                        return (
                          <button
                            key={codec}
                            type="button"
                            onClick={() => update("codec", codec)}
                            className={`rounded-md px-3 py-1 font-mono text-[11px] font-medium uppercase transition ${
                              active
                                ? "bg-blue-600 text-white shadow-sm dark:bg-blue-500"
                                : "text-slate-600 hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-200"
                            }`}
                          >
                            {codec === "hevc" ? "HEVC" : "H.264"}
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  <ToggleRow
                    label="V-Sync 垂直同步"
                    subtitle="锁定刷新率，略增延迟"
                    checked={options.vsync}
                    onChange={(v) => update("vsync", v)}
                  />
                  <ToggleRow
                    label="帧平滑"
                    subtitle="按目标间隔平滑输出"
                    checked={options.frame_pacing}
                    onChange={(v) => update("frame_pacing", v)}
                  />
                  <ToggleRow
                    label="捕获系统键"
                    subtitle="转发 Alt+Tab 与 Win 键"
                    checked={options.capture_sys_keys}
                    onChange={(v) => update("capture_sys_keys", v)}
                  />
                  <ToggleRow
                    label="HDR 高动态范围"
                    subtitle="10-bit HEVC Main10"
                    checked={options.hdr}
                    onChange={(v) => update("hdr", v)}
                  />
                  <ToggleRow
                    label="YUV 4:4:4"
                    subtitle="仅第三方支持宿主生效"
                    checked={options.yuv444}
                    onChange={(v) => update("yuv444", v)}
                  />
                </div>
              )}
            </div>
          </section>
        </div>

        {/* Footer */}
        <div className="flex items-center justify-between gap-3 border-t border-slate-900/[0.07] px-5 py-3.5 dark:border-white/[0.07]">
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg border border-slate-900/[0.09] bg-white px-3.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-white/[0.04] dark:text-slate-200 dark:hover:bg-white/[0.08]"
          >
            完成
          </button>

          <button
            type="button"
            disabled={!canConnect}
            onClick={() => {
              onClose();
              onConnect();
            }}
            className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-4 py-1.5 text-xs font-medium text-white transition hover:bg-blue-700 disabled:cursor-not-allowed disabled:bg-slate-200 disabled:text-slate-400 dark:bg-blue-500 dark:hover:bg-blue-400 dark:disabled:bg-white/[0.08] dark:disabled:text-slate-500"
          >
            <Play className="h-3.5 w-3.5 fill-current" />
            <span>
              {controllingThisHost
                ? "正在远控本机"
                : canConnect
                  ? "保存并连接"
                  : !peer.online
                    ? "设备离线"
                    : "需先配对"}
            </span>
          </button>
        </div>
      </aside>
    </div>
  );
};

const ToggleRow: React.FC<{
  label: string;
  subtitle?: string;
  checked: boolean;
  onChange: (next: boolean) => void;
}> = ({ label, subtitle, checked, onChange }) => (
  <div className="flex items-center justify-between gap-4 py-3">
    <div className="min-w-0">
      <div className="text-[13px] font-medium text-slate-800 dark:text-slate-200">
        {label}
      </div>
      {subtitle && (
        <div className="mt-0.5 text-[11.5px] text-slate-500 dark:text-slate-400">
          {subtitle}
        </div>
      )}
    </div>
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      onClick={() => onChange(!checked)}
      className={`relative inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full transition-colors ${
        checked
          ? "bg-blue-600 dark:bg-blue-500"
          : "bg-slate-200 dark:bg-slate-700"
      }`}
    >
      <span
        className={`inline-block h-3.5 w-3.5 transform rounded-full bg-white shadow-sm transition-transform ${
          checked ? "translate-x-[18px]" : "translate-x-[3px]"
        }`}
      />
    </button>
  </div>
);
