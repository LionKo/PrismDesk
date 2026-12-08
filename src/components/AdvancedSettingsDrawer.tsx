import React, { useEffect } from "react";
import { Info, Play, RotateCcw, SlidersHorizontal, X } from "lucide-react";
import { isTailscaleIpAddress } from "../lib/tauri";
import type {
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
  onSelectPreset: (presetId: QualityPresetId) => void;
  onChange: (next: StreamLaunchOptions) => void;
  onResetToPreset: () => void;
  onClose: () => void;
  onConnect: () => void;
}

const WINDOW_MODES: { value: WindowMode; label: string; hint: string }[] = [
  { value: "windowed", label: "窗口化", hint: "方便切换本地应用" },
  { value: "borderless", label: "无边框", hint: "沉浸满屏且秒切窗" },
  { value: "fullscreen", label: "全屏", hint: "独占全屏极低延迟" },
];

export const AdvancedSettingsDrawer: React.FC<AdvancedSettingsDrawerProps> = ({
  open,
  peer,
  presets,
  options,
  preset,
  onSelectPreset,
  onChange,
  onResetToPreset,
  onClose,
  onConnect,
}) => {
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open || !peer || !options) return null;

  const bitrateMbps = (options.bitrate_kbps / 1000).toFixed(1);

  const update = <K extends keyof StreamLaunchOptions>(
    key: K,
    value: StreamLaunchOptions[K]
  ) => {
    onChange({ ...options, [key]: value });
  };

  const canZeroPinConnect =
    !peer.paired && peer.online && isTailscaleIpAddress(peer.tailscale_ip);
  const canConnect = peer.online && (peer.paired || canZeroPinConnect);

  return (
    <div
      className="fixed inset-0 z-50 flex justify-end bg-slate-900/40 backdrop-blur-[2px] dark:bg-black/65"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-labelledby="advanced-drawer-title"
    >
      <aside
        className="flex h-full w-full max-w-[460px] flex-col border-l border-[#E5E9F0] bg-[#F6F8FB] shadow-modal dark:border-white/[0.08] dark:bg-[#13161E]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-[#E5E9F0] bg-white px-5 py-4 dark:border-white/[0.07] dark:bg-[#171A21]">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-blue-50 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400">
              <SlidersHorizontal className="h-4 w-4" />
            </div>
            <div>
              <h2
                id="advanced-drawer-title"
                className="text-sm font-semibold text-slate-900 dark:text-slate-100"
              >
                高级画质设置 · {peer.hostname}
              </h2>
              <p className="tabular-metric mt-0.5 font-mono text-[11px] text-slate-500 dark:text-slate-400">
                {peer.tailscale_ip} · {options.width}×{options.height} @{" "}
                {options.fps}fps
              </p>
            </div>
          </div>

          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={onResetToPreset}
              title="恢复当前预设默认值"
              className="inline-flex items-center gap-1 rounded-lg border border-slate-200 bg-slate-50 px-2.5 py-1.5 text-[11px] font-medium text-slate-600 transition hover:bg-slate-100 dark:border-white/[0.08] dark:bg-[#202430] dark:text-slate-300 dark:hover:bg-white/[0.1]"
            >
              <RotateCcw className="h-3 w-3" />
              <span>重置</span>
            </button>
            <button
              type="button"
              onClick={onClose}
              aria-label="关闭画质设置"
              className="rounded-lg p-1.5 text-slate-400 transition hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-white/[0.06] dark:hover:text-slate-200"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>

        {/* Body */}
        <div className="flex-1 space-y-4 overflow-y-auto p-5">
          {/* Scene Presets */}
          <div className="pd-card space-y-3 p-4">
            <div className="flex items-center justify-between">
              <span className="text-xs font-semibold text-slate-900 dark:text-slate-100">
                画质预设
              </span>
              {preset && (
                <span className="text-[11px] text-slate-500 dark:text-slate-400">
                  {preset.tagline}
                </span>
              )}
            </div>

            <div className="grid grid-cols-3 gap-2">
              {presets.map((item) => {
                const active = options.preset === item.id;
                return (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => onSelectPreset(item.id)}
                    className={`flex flex-col items-start rounded-xl border px-3 py-2.5 text-left transition ${
                      active
                        ? "border-blue-600 bg-blue-50/75 text-blue-700 ring-1 ring-blue-600/15 dark:border-blue-500 dark:bg-blue-500/15 dark:text-blue-300"
                        : "border-slate-200/80 bg-slate-50/60 text-slate-600 hover:border-slate-300 dark:border-white/[0.07] dark:bg-[#111319] dark:text-slate-400 dark:hover:border-white/[0.15]"
                    }`}
                  >
                    <div className="flex w-full items-center justify-between gap-1">
                      <span className="truncate text-xs font-semibold">
                        {item.name.split(" ")[0]}
                      </span>
                      {item.is_default && (
                        <span className="rounded bg-blue-600/10 px-1 py-0.5 text-[9px] font-semibold text-blue-600 dark:bg-blue-400/20 dark:text-blue-300">
                          默认
                        </span>
                      )}
                    </div>
                    <span className="tabular-metric mt-1 text-[11px] opacity-80">
                      {item.height}p{item.fps}
                    </span>
                  </button>
                );
              })}
            </div>

            {preset?.capability_note && (
              <p className="text-[11px] leading-relaxed text-slate-500 dark:text-slate-400">
                {preset.capability_note}
              </p>
            )}
          </div>

          {/* Bitrate Slider */}
          <div className="pd-card p-4">
            <div className="flex items-center justify-between">
              <label
                htmlFor="bitrate-slider"
                className="text-xs font-semibold text-slate-900 dark:text-slate-100"
              >
                目标视频码率
              </label>
              <div className="tabular-metric flex items-baseline gap-1.5">
                <span className="text-sm font-bold text-blue-600 dark:text-blue-400">
                  {bitrateMbps} Mbps
                </span>
                <span className="text-[11px] text-slate-400">
                  ({options.bitrate_kbps} kbps)
                </span>
              </div>
            </div>

            <input
              id="bitrate-slider"
              type="range"
              min={6000}
              max={100000}
              step={1000}
              value={options.bitrate_kbps}
              onChange={(e) => update("bitrate_kbps", Number(e.target.value))}
              className="mt-3 h-1.5 w-full cursor-pointer appearance-none rounded-lg bg-slate-200 accent-blue-600 dark:bg-slate-700 dark:accent-blue-500"
            />
            <div className="tabular-metric mt-1.5 flex justify-between text-[10px] text-slate-400">
              <span>6 Mbps</span>
              <span>40 Mbps (2K60)</span>
              <span>65 Mbps (2K120)</span>
              <span>100 Mbps</span>
            </div>
          </div>

          {/* Video Codec */}
          <div className="pd-card space-y-3 p-4">
            <div className="flex items-center justify-between">
              <span className="text-xs font-semibold text-slate-900 dark:text-slate-100">
                视频编码器
              </span>
              <span className="tabular-metric rounded-md bg-slate-100 px-2 py-0.5 text-[10px] font-medium text-slate-600 dark:bg-white/[0.06] dark:text-slate-300">
                {options.codec === "hevc"
                  ? options.hdr
                    ? "HEVC Main10 (10-bit)"
                    : "HEVC 8-bit (SDR)"
                  : "H.264 8-bit"}
              </span>
            </div>

            <div className="grid grid-cols-2 gap-2">
              {(["hevc", "h264"] as VideoCodec[]).map((codec) => {
                const active = options.codec === codec;
                return (
                  <button
                    key={codec}
                    type="button"
                    onClick={() => update("codec", codec)}
                    className={`rounded-xl border px-3 py-2.5 text-left transition ${
                      active
                        ? "border-blue-600 bg-blue-50/75 text-blue-700 dark:border-blue-500 dark:bg-blue-500/15 dark:text-blue-300"
                        : "border-slate-200/80 bg-slate-50/60 text-slate-600 hover:border-slate-300 dark:border-white/[0.07] dark:bg-[#111319] dark:text-slate-400"
                    }`}
                  >
                    <div className="tabular-metric text-xs font-semibold uppercase">
                      {codec === "hevc" ? "HEVC (H.265)" : "H.264"}
                    </div>
                    <div className="mt-0.5 text-[10px] opacity-80">
                      {codec === "hevc"
                        ? "默认推荐 · 同码率更清晰"
                        : "最大兼容性 · 稳妥兜底"}
                    </div>
                  </button>
                );
              })}
            </div>
          </div>

          {/* Window Mode */}
          <div className="pd-card space-y-2.5 p-4">
            <span className="text-xs font-semibold text-slate-900 dark:text-slate-100">
              窗口显示模式
            </span>
            <div className="grid grid-cols-3 gap-2">
              {WINDOW_MODES.map((m) => {
                const active = options.window_mode === m.value;
                return (
                  <button
                    key={m.value}
                    type="button"
                    onClick={() => update("window_mode", m.value)}
                    className={`rounded-xl border px-2.5 py-2 text-center transition ${
                      active
                        ? "border-blue-600 bg-blue-50/75 text-blue-700 dark:border-blue-500 dark:bg-blue-500/15 dark:text-blue-300"
                        : "border-slate-200/80 bg-slate-50/60 text-slate-600 hover:border-slate-300 dark:border-white/[0.07] dark:bg-[#111319] dark:text-slate-400"
                    }`}
                  >
                    <div className="text-xs font-semibold">{m.label}</div>
                    <div className="mt-0.5 text-[10px] leading-tight opacity-75">
                      {m.hint}
                    </div>
                  </button>
                );
              })}
            </div>
          </div>

          {/* Fine-grained Toggles */}
          <div className="pd-card divide-y divide-slate-100 overflow-hidden dark:divide-white/[0.06]">
            <ToggleRow
              label="V-Sync 垂直同步"
              subtitle="默认关闭以降低延迟，画面撕裂时可开启"
              checked={options.vsync}
              onChange={(v) => update("vsync", v)}
            />
            <ToggleRow
              label="Frame Pacing 帧平滑"
              subtitle="高刷画面轻微抖动时可按需开启"
              checked={options.frame_pacing}
              onChange={(v) => update("frame_pacing", v)}
            />
            <ToggleRow
              label="1:1 绝对鼠标"
              subtitle="办公场景推荐开启，指针坐标与远端精准同步"
              checked={options.absolute_mouse}
              onChange={(v) => update("absolute_mouse", v)}
            />
            <ToggleRow
              label="捕获系统快捷键"
              subtitle="默认关闭，保留本机 Alt+Tab 与 Win 键切窗"
              checked={options.capture_sys_keys}
              onChange={(v) => update("capture_sys_keys", v)}
            />
            <ToggleRow
              label="HDR 高动态范围"
              subtitle="开启后协商 HEVC Main10 (10-bit)；关闭使用 SDR 8-bit"
              checked={options.hdr}
              onChange={(v) => update("hdr", v)}
            />
            <ToggleRow
              label="YUV 4:4:4 色度采样"
              subtitle="进一步提升小字锐度，需双端硬件支持，不支持时自动回退"
              checked={options.yuv444}
              onChange={(v) => update("yuv444", v)}
            />
          </div>

          <div className="flex items-center gap-2 rounded-xl border border-slate-200/80 bg-white px-3.5 py-2.5 text-[11px] text-slate-500 dark:border-white/[0.06] dark:bg-[#171A21] dark:text-slate-400">
            <Info className="h-3.5 w-3.5 shrink-0 text-blue-500" />
            <span>所有修改均按当前设备自动持久化保存，不影响其他设备。</span>
          </div>
        </div>

        {/* Footer */}
        <div className="flex items-center justify-between gap-3 border-t border-[#E5E9F0] bg-white px-5 py-3.5 dark:border-white/[0.07] dark:bg-[#171A21]">
          <button
            type="button"
            onClick={onClose}
            className="rounded-xl border border-slate-200 bg-white px-4 py-2 text-xs font-medium text-slate-700 transition hover:bg-slate-50 dark:border-white/[0.1] dark:bg-[#202430] dark:text-slate-200 dark:hover:bg-white/[0.08]"
          >
            保存并返回
          </button>

          <button
            type="button"
            disabled={!canConnect}
            onClick={() => {
              onClose();
              onConnect();
            }}
            className="inline-flex items-center gap-1.5 rounded-xl bg-blue-600 px-4 py-2 text-xs font-semibold text-white shadow-sm shadow-blue-600/20 transition hover:bg-blue-700 disabled:cursor-not-allowed disabled:bg-slate-200 disabled:text-slate-400 disabled:shadow-none dark:bg-blue-500 dark:hover:bg-blue-400 dark:disabled:bg-white/[0.08] dark:disabled:text-slate-500"
          >
            <Play className="h-3.5 w-3.5 fill-current" />
            <span>
              {canConnect
                ? "保存并立即连接"
                : !peer.online
                  ? "设备离线"
                  : "需先完成配对"}
            </span>
          </button>
        </div>
      </aside>
    </div>
  );
};

const ToggleRow: React.FC<{
  label: string;
  subtitle: string;
  checked: boolean;
  onChange: (next: boolean) => void;
}> = ({ label, subtitle, checked, onChange }) => (
  <div className="flex items-center justify-between gap-4 px-4 py-3.5">
    <div>
      <div className="text-xs font-semibold text-slate-900 dark:text-slate-100">
        {label}
      </div>
      <div className="mt-0.5 text-[11px] leading-relaxed text-slate-500 dark:text-slate-400">
        {subtitle}
      </div>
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
