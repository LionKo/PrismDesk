import React, { useEffect } from "react";
import { Info, Play, RotateCcw, SlidersHorizontal, X } from "lucide-react";
import type {
  QualityPreset,
  StreamLaunchOptions,
  TailscalePeer,
  VideoCodec,
  WindowMode,
} from "../types/prismdesk";

interface AdvancedSettingsDrawerProps {
  open: boolean;
  peer: TailscalePeer | null;
  options: StreamLaunchOptions | null;
  preset: QualityPreset | null;
  onChange: (next: StreamLaunchOptions) => void;
  onResetToPreset: () => void;
  onClose: () => void;
  onConnect: () => void;
}

const WINDOW_MODES: { value: WindowMode; label: string; hint: string }[] = [
  { value: "windowed", label: "窗口化", hint: "推荐 · 便于切换本地应用" },
  { value: "borderless", label: "无边框", hint: "沉浸满屏且快速切窗" },
  { value: "fullscreen", label: "全屏", hint: "独占全屏最低显示延迟" },
];

export const AdvancedSettingsDrawer: React.FC<AdvancedSettingsDrawerProps> = ({
  open,
  peer,
  options,
  preset,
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

  const canConnect = peer.online && peer.paired;

  return (
    <div
      className="fixed inset-0 z-50 flex justify-end bg-black/65 backdrop-blur-sm"
      onClick={onClose}
      role="dialog"
      aria-modal="true"
      aria-labelledby="advanced-drawer-title"
    >
      <aside
        className="flex h-full w-full max-w-lg flex-col border-l border-white/[0.09] bg-[#0E131D] shadow-[-24px_0_64px_-12px_rgba(0,0,0,0.85)]"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-white/[0.08] px-6 py-4">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl border border-cyan-400/25 bg-cyan-400/10 text-cyan-300">
              <SlidersHorizontal className="h-4 w-4" />
            </div>
            <div>
              <h2
                id="advanced-drawer-title"
                className="text-sm font-semibold text-slate-100"
              >
                高级串流参数 · {peer.hostname}
              </h2>
              <p className="tabular-metric text-[11px] text-slate-400">
                {peer.tailscale_ip} · 基线预设：{preset?.name ?? options.preset}
              </p>
            </div>
          </div>

          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={onResetToPreset}
              title="恢复当前预设默认值"
              className="inline-flex items-center gap-1 rounded-lg border border-white/[0.09] bg-[#161C2B] px-2.5 py-1.5 text-[11px] text-slate-300 transition hover:border-cyan-400/35 hover:text-cyan-200"
            >
              <RotateCcw className="h-3 w-3" />
              <span>恢复默认</span>
            </button>
            <button
              type="button"
              onClick={onClose}
              aria-label="关闭高级参数抽屉"
              className="rounded-lg p-1.5 text-slate-400 transition hover:bg-white/[0.06] hover:text-slate-100"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>

        {/* Body */}
        <div className="flex-1 space-y-5 overflow-y-auto px-6 py-5">
          {/* Bitrate Slider */}
          <div className="rounded-xl border border-white/[0.08] bg-[#111622]/85 p-4">
            <div className="flex items-center justify-between">
              <label
                htmlFor="bitrate-slider"
                className="text-xs font-medium text-slate-200"
              >
                目标视频码率
              </label>
              <div className="tabular-metric flex items-baseline gap-1.5">
                <span className="text-sm font-semibold text-cyan-300">
                  {bitrateMbps} Mbps
                </span>
                <span className="text-[11px] text-slate-500">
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
              className="mt-3 h-1.5 w-full cursor-pointer appearance-none rounded-lg bg-slate-800 accent-cyan-400"
            />
            <div className="tabular-metric mt-1.5 flex justify-between text-[10px] text-slate-500">
              <span>6 Mbps (弱网)</span>
              <span>35 Mbps (1440p60)</span>
              <span>60 Mbps (1440p120)</span>
              <span>100 Mbps</span>
            </div>
          </div>

          {/* Video Codec & Color */}
          <div className="space-y-3 rounded-xl border border-white/[0.08] bg-[#111622]/85 p-4">
            <div className="flex items-center justify-between">
              <span className="text-xs font-medium text-slate-200">
                视频编码器
              </span>
              <span className="tabular-metric rounded-md border border-white/[0.08] bg-black/30 px-2 py-0.5 text-[10px] text-cyan-200">
                {options.codec === "hevc"
                  ? options.hdr
                    ? "HEVC Main10 (10-bit)"
                    : "HEVC 8-bit (SDR)"
                  : "H.264 8-bit (兼容)"}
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
                    className={`rounded-lg border px-3 py-2 text-left transition ${
                      active
                        ? "border-cyan-400/45 bg-cyan-400/12 text-cyan-200"
                        : "border-white/[0.08] bg-[#0B0E14]/60 text-slate-400 hover:border-white/[0.16] hover:text-slate-200"
                    }`}
                  >
                    <div className="tabular-metric text-xs font-semibold uppercase">
                      {codec === "hevc" ? "HEVC (H.265)" : "H.264"}
                    </div>
                    <div className="mt-0.5 text-[10px] opacity-80">
                      {codec === "hevc"
                        ? "默认推荐 · 同码率画质更清晰"
                        : "最大兼容性 · 老旧设备兜底"}
                    </div>
                  </button>
                );
              })}
            </div>
            <p className="text-[11px] text-slate-500">
              注：对于不支持 AV1 硬编的显卡，默认不启用 AV1 硬件编码。
            </p>
          </div>

          {/* Window Mode */}
          <div className="space-y-2.5 rounded-xl border border-white/[0.08] bg-[#111622]/85 p-4">
            <span className="text-xs font-medium text-slate-200">窗口模式</span>
            <div className="grid grid-cols-3 gap-2">
              {WINDOW_MODES.map((m) => {
                const active = options.window_mode === m.value;
                return (
                  <button
                    key={m.value}
                    type="button"
                    onClick={() => update("window_mode", m.value)}
                    className={`rounded-lg border px-2.5 py-2 text-center transition ${
                      active
                        ? "border-cyan-400/45 bg-cyan-400/12 text-cyan-200"
                        : "border-white/[0.08] bg-[#0B0E14]/60 text-slate-400 hover:border-white/[0.16] hover:text-slate-200"
                    }`}
                  >
                    <div className="text-xs font-medium">{m.label}</div>
                    <div className="mt-0.5 text-[10px] leading-tight opacity-75">
                      {m.hint}
                    </div>
                  </button>
                );
              })}
            </div>
          </div>

          {/* Toggles: Latency, Input, Color */}
          <div className="divide-y divide-white/[0.06] rounded-xl border border-white/[0.08] bg-[#111622]/85">
            <ToggleRow
              label="V-Sync 垂直同步"
              subtitle="低延迟默认关 ↔ 防撕裂可选开（开启可能增加 1 帧显示延迟）"
              checked={options.vsync}
              onChange={(v) => update("vsync", v)}
            />
            <ToggleRow
              label="Frame Pacing 帧平滑"
              subtitle="低延迟默认关；如高刷画面轻微抖动可按需开启"
              checked={options.frame_pacing}
              onChange={(v) => update("frame_pacing", v)}
            />
            <ToggleRow
              label="1:1 绝对鼠标"
              subtitle="桌面办公推荐开启，指针坐标与远端桌面精准同步"
              checked={options.absolute_mouse}
              onChange={(v) => update("absolute_mouse", v)}
            />
            <ToggleRow
              label="捕获系统快捷键"
              subtitle="默认关闭，保留本机 Alt+Tab 与 Win 键自由切窗"
              checked={options.capture_sys_keys}
              onChange={(v) => update("capture_sys_keys", v)}
            />
            <ToggleRow
              label="HDR 高动态范围"
              subtitle="开启后启用 HEVC Main10 (10-bit)；关闭时 SDR 模式诚实使用 HEVC 8-bit"
              checked={options.hdr}
              onChange={(v) => update("hdr", v)}
            />
            <ToggleRow
              label="YUV 4:4:4 色度采样"
              subtitle="提升文字锐度，需双端硬件支持；仅支持 4:2:0 硬解的显卡将自动回退至 4:2:0"
              checked={options.yuv444}
              onChange={(v) => update("yuv444", v)}
            />
          </div>

          <div className="flex items-start gap-2 rounded-xl border border-white/[0.07] bg-[#0B0E14]/75 px-3.5 py-2.5 text-[11px] text-slate-400">
            <Info className="mt-0.5 h-3.5 w-3.5 shrink-0 text-cyan-400" />
            <span>
              所有参数实时持久化于统一配置{" "}
              <code className="tabular-metric text-slate-200">
                prismdesk.json
              </code>
              ，直接由 PrismDesk 内置 D3D11 + Media Foundation 原生串流引擎执行。
            </span>
          </div>
        </div>

        {/* Footer */}
        <div className="flex items-center justify-between gap-3 border-t border-white/[0.08] bg-[#0B0E14]/90 px-6 py-4">
          <button
            type="button"
            onClick={onClose}
            className="rounded-xl border border-white/[0.1] bg-[#161C2B] px-4 py-2 text-xs font-medium text-slate-200 transition hover:border-white/[0.2]"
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
            className="inline-flex items-center gap-2 rounded-xl bg-cyan-400 px-4 py-2 text-xs font-semibold text-slate-950 shadow-[0_0_24px_-6px_rgba(34,211,238,0.65)] transition hover:bg-cyan-300 disabled:cursor-not-allowed disabled:bg-slate-700 disabled:text-slate-400 disabled:shadow-none"
          >
            <Play className="h-3.5 w-3.5 fill-current" />
            <span>{canConnect ? "保存并连接桌面" : "需在线且已配对后连接"}</span>
          </button>
        </div>
      </aside>
    </div>
  );
};

interface ToggleRowProps {
  label: string;
  subtitle: string;
  checked: boolean;
  onChange: (next: boolean) => void;
}

const ToggleRow: React.FC<ToggleRowProps> = ({
  label,
  subtitle,
  checked,
  onChange,
}) => (
  <div className="flex items-center justify-between gap-4 px-4 py-3.5">
    <div className="space-y-0.5">
      <div className="text-xs font-medium text-slate-200">{label}</div>
      <div className="text-[11px] leading-relaxed text-slate-400">
        {subtitle}
      </div>
    </div>
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      onClick={() => onChange(!checked)}
      className={`relative inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full border transition-colors ${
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
