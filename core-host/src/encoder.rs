use crate::capture::enumerate_dxgi_adapters;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Moonlight / GameStream `ServerCodecModeSupport` bitmask flags.
pub const CODEC_MODE_H264: u32 = 0x0001;
pub const CODEC_MODE_HEVC: u32 = 0x0100;
pub const CODEC_MODE_HEVC_MAIN10: u32 = 0x0200;
pub const CODEC_MODE_AV1_MAIN8: u32 = 0x10000;

#[derive(Debug, Error)]
pub enum EncoderError {
    #[error("Media Foundation error: {0}")]
    MediaFoundation(String),
    #[error("No hardware encoder MFT available for requested codec")]
    NoHardwareEncoder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostVideoCodec {
    H264,
    Hevc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareMftInfo {
    pub codec: HostVideoCodec,
    pub friendly_name: String,
    pub vendor: String,
    pub is_hardware: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostEncoderCapabilities {
    pub adapter_name: String,
    pub vendor: String,
    pub h264_hw: bool,
    pub hevc_8bit: bool,
    pub hevc_10bit_hdr: bool,
    pub hevc_444: bool,
    pub av1_encode: bool,
    pub server_codec_mode_support: u32,
    pub mft_encoders: Vec<HardwareMftInfo>,
    pub notes: String,
}

fn default_max_ref_frames() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderConfig {
    pub codec: HostVideoCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub hdr_10bit: bool,
    #[serde(default)]
    pub color_range_full: bool,
    #[serde(default = "default_max_ref_frames")]
    pub max_ref_frames: u32,
}

/// Enumerates live Windows Media Foundation hardware video encoders (NVENC / AMF / QSV)
/// for H.264 and HEVC using `MFTEnumEx`.
pub fn enumerate_hardware_encoders() -> Result<Vec<HardwareMftInfo>, EncoderError> {
    #[cfg(windows)]
    {
        windows_impl::enumerate_hardware_encoders_live()
    }
    #[cfg(not(windows))]
    {
        Ok(Vec::new())
    }
}

/// Evaluates honest GPU encoder capability truth for a given adapter name + live MFT probe.
/// Explicitly guarantees:
/// - NVIDIA RTX 30 series: HEVC 8-bit SDR + HEVC Main10 HDR; AV1 encode = false
/// - AMD RX 6000 series: HEVC 8-bit SDR + HEVC Main10 HDR; 4:4:4 = false (4:2:0 fallback); AV1 encode = false
pub fn evaluate_gpu_encoder_truth(
    adapter_name: &str,
    mft_encoders: Vec<HardwareMftInfo>,
) -> HostEncoderCapabilities {
    let lower = adapter_name.to_ascii_lowercase();
    let vendor = if lower.contains("nvidia") || lower.contains("geforce") || lower.contains("rtx") {
        "NVIDIA".to_string()
    } else if lower.contains("amd") || lower.contains("radeon") {
        "AMD".to_string()
    } else if lower.contains("intel") {
        "Intel".to_string()
    } else {
        "Unknown".to_string()
    };

    let mft_has_h264 = mft_encoders.iter().any(|m| m.codec == HostVideoCodec::H264);
    let mft_has_hevc = mft_encoders.iter().any(|m| m.codec == HostVideoCodec::Hevc);

    let is_rtx_30_series = lower.contains("rtx 30")
        || lower.contains("3060")
        || lower.contains("3070")
        || lower.contains("3080")
        || lower.contains("3090");
    let is_rx_6000_series = lower.contains("rx 6")
        || lower.contains("6700")
        || lower.contains("6800")
        || lower.contains("6900")
        || lower.contains("6600");
    let is_av1_hw_gen = lower.contains("rtx 40")
        || lower.contains("rtx 50")
        || lower.contains("rx 7")
        || lower.contains("rx 9")
        || lower.contains("arc");

    let h264_hw = mft_has_h264 || vendor != "Unknown";
    let hevc_8bit = mft_has_hevc || is_rtx_30_series || is_rx_6000_series || is_av1_hw_gen;
    let hevc_10bit_hdr = hevc_8bit;
    let hevc_444 = vendor == "NVIDIA" && !is_rx_6000_series;
    // AV1 encoding is not yet implemented in core-host MftHardwareEncoder; never advertise
    // CODEC_MODE_AV1_MAIN8 / AV1/90000 until a real AV1 MFT encoder pipeline exists.
    let av1_encode = false;

    let mut mask = 0u32;
    if h264_hw {
        mask |= CODEC_MODE_H264;
    }
    if hevc_8bit {
        mask |= CODEC_MODE_HEVC;
    }
    if hevc_10bit_hdr {
        mask |= CODEC_MODE_HEVC_MAIN10;
    }
    if av1_encode {
        mask |= CODEC_MODE_AV1_MAIN8;
    }

    let notes = if is_rx_6000_series {
        "AMD AMF (RDNA2): SDR HEVC 8-bit & HDR HEVC Main10 supported (4:2:0); AV1 HW encode unsupported"
            .to_string()
    } else if is_rtx_30_series {
        "NVIDIA NVENC (Ampere): SDR HEVC 8-bit & HDR HEVC Main10 supported; AV1 HW encode unsupported"
            .to_string()
    } else if is_av1_hw_gen {
        "Hardware H.264 / HEVC via Windows Media Foundation MFT (AV1 stream host encode disabled)"
            .to_string()
    } else {
        "Hardware H.264 / HEVC via Windows Media Foundation MFT".to_string()
    };

    HostEncoderCapabilities {
        adapter_name: adapter_name.to_string(),
        vendor,
        h264_hw,
        hevc_8bit,
        hevc_10bit_hdr,
        hevc_444,
        av1_encode,
        server_codec_mode_support: mask,
        mft_encoders,
        notes,
    }
}

/// Probes the local Windows host's primary hardware GPU and Media Foundation hardware MFTs.
pub fn probe_host_encoder_capabilities() -> HostEncoderCapabilities {
    let mft_encoders = enumerate_hardware_encoders().unwrap_or_default();
    let mft_has_hevc = mft_encoders.iter().any(|m| m.codec == HostVideoCodec::Hevc);
    let adapters = enumerate_dxgi_adapters().unwrap_or_default();
    // Pick the first real hardware GPU (NVIDIA / AMD / Intel), skipping virtual display & Basic Render Driver.
    let primary_adapter = adapters
        .iter()
        .find(|(name, vendor_id, _)| {
            let l = name.to_ascii_lowercase();
            (*vendor_id == 0x10DE || *vendor_id == 0x1002 || *vendor_id == 0x8086)
                && !l.contains("microsoft basic")
                && !l.contains("virtual")
        })
        .map(|(name, _, _)| name.clone())
        .or_else(|| adapters.first().map(|(n, _, _)| n.clone()))
        .unwrap_or_else(|| "Generic DXGI Adapter".to_string());

    let mut caps = evaluate_gpu_encoder_truth(&primary_adapter, mft_encoders);
    // Truthful live MFT gate: never advertise HEVC to clients unless a real HEVC MFT is actually present.
    if !mft_has_hevc {
        caps.hevc_8bit = false;
        caps.hevc_10bit_hdr = false;
        caps.server_codec_mode_support &= !(CODEC_MODE_HEVC | CODEC_MODE_HEVC_MAIN10);
    }
    caps
}

/// Reusable scratch state for zero-allocation BGRA -> NV12 conversion & high-quality bilinear scaling.
#[derive(Debug, Default)]
pub struct Nv12ScalerScratch {
    cached_src_w: usize,
    cached_dst_w: usize,
    x0_map: Vec<usize>,
    x1_map: Vec<usize>,
    wx_map: Vec<u32>,
}

impl Nv12ScalerScratch {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    fn sample_bilinear_rgb(
        row0: &[u8],
        row1: &[u8],
        x0: usize,
        x1: usize,
        wx: u32,
        wy: u32,
    ) -> (i32, i32, i32) {
        let iwx = 256 - wx;
        let iwy = 256 - wy;
        let w00 = iwx * iwy;
        let w10 = wx * iwy;
        let w01 = iwx * wy;
        let w11 = wx * wy;
        let b = (row0[x0] as u32 * w00
            + row0[x1] as u32 * w10
            + row1[x0] as u32 * w01
            + row1[x1] as u32 * w11
            + 32768)
            >> 16;
        let g = (row0[x0 + 1] as u32 * w00
            + row0[x1 + 1] as u32 * w10
            + row1[x0 + 1] as u32 * w01
            + row1[x1 + 1] as u32 * w11
            + 32768)
            >> 16;
        let r = (row0[x0 + 2] as u32 * w00
            + row0[x1 + 2] as u32 * w10
            + row1[x0 + 2] as u32 * w01
            + row1[x1 + 2] as u32 * w11
            + 32768)
            >> 16;
        (r as i32, g as i32, b as i32)
    }

    #[inline]
    fn rgb_to_y_bt709(r: i32, g: i32, b: i32, full_range: bool) -> u8 {
        if full_range {
            // BT.709 Full Range (0..255): Y = 0.2126*R + 0.7152*G + 0.0722*B
            ((218 * r + 732 * g + 74 * b + 512) >> 10).clamp(0, 255) as u8
        } else {
            // BT.709 Limited Range (16..235): Y = 0.1826*R + 0.6142*G + 0.0620*B + 16
            (((47 * r + 157 * g + 16 * b + 128) >> 8) + 16).clamp(16, 235) as u8
        }
    }

    #[inline]
    fn rgb_to_uv_bt709(r: i32, g: i32, b: i32, full_range: bool) -> (u8, u8) {
        if full_range {
            // BT.709 Full Range (0..255):
            // Cb = -0.1146*R - 0.3854*G + 0.5000*B + 128
            // Cr =  0.5000*R - 0.4542*G - 0.0458*B + 128
            let u = (((-117 * r - 395 * g + 512 * b + 512) >> 10) + 128).clamp(0, 255) as u8;
            let v = (((512 * r - 465 * g - 47 * b + 512) >> 10) + 128).clamp(0, 255) as u8;
            (u, v)
        } else {
            // BT.709 Limited Range (16..240):
            let u = (((-26 * r - 86 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
            let v = (((112 * r - 102 * g - 10 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
            (u, v)
        }
    }

    /// Converts BGRA8 `(src_w, src_h)` directly into reusable `out_nv12` buffer of `(dst_w, dst_h)`
    /// (BT.709 limited-range with 2x2 area-averaged chroma to keep ClearType text sharp)
    /// with zero per-frame heap allocations once warmed up.
    pub fn convert_into(
        &mut self,
        bgra: &[u8],
        src_w: usize,
        src_h: usize,
        dst_w: usize,
        dst_h: usize,
        out_nv12: &mut Vec<u8>,
    ) {
        self.convert_into_with_range(bgra, src_w, src_h, dst_w, dst_h, false, out_nv12);
    }

    /// Converts BGRA8 `(src_w, src_h)` directly into reusable `out_nv12` buffer of `(dst_w, dst_h)`
    /// using BT.709 Limited (`color_range_full == false`, 16..235) or BT.709 Full (`color_range_full == true`, 0..255)
    /// with 2x2 area-averaged chroma to keep ClearType coding text sharp.
    #[allow(clippy::too_many_arguments)]
    pub fn convert_into_with_range(
        &mut self,
        bgra: &[u8],
        src_w: usize,
        src_h: usize,
        dst_w: usize,
        dst_h: usize,
        color_range_full: bool,
        out_nv12: &mut Vec<u8>,
    ) {
        if dst_w == 0 || dst_h == 0 {
            out_nv12.clear();
            return;
        }

        let y_plane_len = dst_w * dst_h;
        let uv_stride = (dst_w / 2) * 2;
        let uv_plane_len = uv_stride * (dst_h / 2);
        let total_len = y_plane_len + uv_plane_len;
        if out_nv12.len() != total_len {
            out_nv12.resize(total_len, 0);
        }

        if src_w == 0 || src_h == 0 || bgra.len() < src_w.saturating_mul(src_h).saturating_mul(4) {
            out_nv12[..y_plane_len].fill(if color_range_full { 0 } else { 16 });
            out_nv12[y_plane_len..].fill(128);
            return;
        }

        let (y_plane, uv_plane) = out_nv12.split_at_mut(y_plane_len);
        let src_stride = src_w * 4;

        // Fast pixel-exact 1:1 path with center-sited 4x2 anti-aliased chroma ([1/6, 2/6, 2/6, 1/6]
        // horizontal = [1/2, 1/2] * [1/3, 1/3, 1/3], vertical [1/2, 1/2]) matching GpuNv12Converter.
        if src_w == dst_w && src_h == dst_h {
            let pair_rows = dst_h / 2;
            let pair_cols = dst_w / 2;
            let last_x = dst_w - 1;
            for py in 0..pair_rows {
                let y0 = py * 2;
                let y1 = y0 + 1;
                let src0 = &bgra[y0 * src_stride..(y0 + 1) * src_stride];
                let src1 = &bgra[y1 * src_stride..(y1 + 1) * src_stride];
                let (y_top, y_rest) = y_plane[y0 * dst_w..(y1 + 1) * dst_w].split_at_mut(dst_w);
                let y_bot = &mut y_rest[..dst_w];
                let uv_row = &mut uv_plane[py * uv_stride..py * uv_stride + uv_stride];

                for px in 0..pair_cols {
                    let x0 = px * 2;
                    let x1 = x0 + 1;
                    let xm = x0.saturating_sub(1);
                    let xp = (x1 + 1).min(last_x);
                    let om = xm * 4;
                    let o0 = x0 * 4;
                    let o1 = x1 * 4;
                    let op = xp * 4;

                    let b00 = src0[o0] as i32;
                    let g00 = src0[o0 + 1] as i32;
                    let r00 = src0[o0 + 2] as i32;
                    let b10 = src0[o1] as i32;
                    let g10 = src0[o1 + 1] as i32;
                    let r10 = src0[o1 + 2] as i32;

                    let b01 = src1[o0] as i32;
                    let g01 = src1[o0 + 1] as i32;
                    let r01 = src1[o0 + 2] as i32;
                    let b11 = src1[o1] as i32;
                    let g11 = src1[o1 + 1] as i32;
                    let r11 = src1[o1 + 2] as i32;

                    y_top[x0] = Self::rgb_to_y_bt709(r00, g00, b00, color_range_full);
                    y_top[x1] = Self::rgb_to_y_bt709(r10, g10, b10, color_range_full);
                    y_bot[x0] = Self::rgb_to_y_bt709(r01, g01, b01, color_range_full);
                    y_bot[x1] = Self::rgb_to_y_bt709(r11, g11, b11, color_range_full);

                    let r_m = src0[om + 2] as i32 + src1[om + 2] as i32;
                    let g_m = src0[om + 1] as i32 + src1[om + 1] as i32;
                    let b_m = src0[om] as i32 + src1[om] as i32;
                    let r_p = src0[op + 2] as i32 + src1[op + 2] as i32;
                    let g_p = src0[op + 1] as i32 + src1[op + 1] as i32;
                    let b_p = src0[op] as i32 + src1[op] as i32;

                    let r_avg = (r_m + 2 * (r00 + r10 + r01 + r11) + r_p + 6) / 12;
                    let g_avg = (g_m + 2 * (g00 + g10 + g01 + g11) + g_p + 6) / 12;
                    let b_avg = (b_m + 2 * (b00 + b10 + b01 + b11) + b_p + 6) / 12;
                    let (u, v) = Self::rgb_to_uv_bt709(r_avg, g_avg, b_avg, color_range_full);
                    uv_row[x0] = u;
                    uv_row[x1] = v;
                }
                if (dst_w & 1) != 0 {
                    let x = dst_w - 1;
                    let o = x * 4;
                    let (b0, g0, r0) = (src0[o] as i32, src0[o + 1] as i32, src0[o + 2] as i32);
                    let (b1, g1, r1) = (src1[o] as i32, src1[o + 1] as i32, src1[o + 2] as i32);
                    y_top[x] = Self::rgb_to_y_bt709(r0, g0, b0, color_range_full);
                    y_bot[x] = Self::rgb_to_y_bt709(r1, g1, b1, color_range_full);
                }
            }
            if (dst_h & 1) != 0 {
                let y = dst_h - 1;
                let src_row = &bgra[y * src_stride..(y + 1) * src_stride];
                let y_row = &mut y_plane[y * dst_w..(y + 1) * dst_w];
                for x in 0..dst_w {
                    let px = x * 4;
                    let (b, g, r) = (
                        src_row[px] as i32,
                        src_row[px + 1] as i32,
                        src_row[px + 2] as i32,
                    );
                    y_row[x] = Self::rgb_to_y_bt709(r, g, b, color_range_full);
                }
            }
            return;
        }

        // High-quality bilinear scaling path (fixed-point 8-bit weights + 2x2 chroma averaging)
        if self.cached_src_w != src_w || self.cached_dst_w != dst_w {
            self.x0_map.clear();
            self.x1_map.clear();
            self.wx_map.clear();
            self.x0_map.reserve(dst_w);
            self.x1_map.reserve(dst_w);
            self.wx_map.reserve(dst_w);
            for dx in 0..dst_w {
                // Center-aligned pixel mapping: (dx + 0.5) * src_w / dst_w - 0.5
                let num = (dx as i64 * 2 + 1) * (src_w as i64) * 128 - (dst_w as i64) * 128;
                let pos_fp = (num / (dst_w as i64)).clamp(0, ((src_w - 1) as i64) * 256) as usize;
                let x0 = (pos_fp >> 8).min(src_w - 1);
                let x1 = (x0 + 1).min(src_w - 1);
                let wx = (pos_fp & 0xFF) as u32;
                self.x0_map.push(x0 * 4);
                self.x1_map.push(x1 * 4);
                self.wx_map.push(wx);
            }
            self.cached_src_w = src_w;
            self.cached_dst_w = dst_w;
        }

        let compute_y_coord = |dy: usize| -> (usize, usize, u32) {
            let num = (dy as i64 * 2 + 1) * (src_h as i64) * 128 - (dst_h as i64) * 128;
            let pos_fp = (num / (dst_h as i64)).clamp(0, ((src_h - 1) as i64) * 256) as usize;
            let y0 = (pos_fp >> 8).min(src_h - 1);
            let y1 = (y0 + 1).min(src_h - 1);
            (y0, y1, (pos_fp & 0xFF) as u32)
        };

        let pair_rows = dst_h / 2;
        let pair_cols = dst_w / 2;
        for py in 0..pair_rows {
            let dy0 = py * 2;
            let dy1 = dy0 + 1;
            let (sy0a, sy0b, wy0) = compute_y_coord(dy0);
            let (sy1a, sy1b, wy1) = compute_y_coord(dy1);
            let row0a = &bgra[sy0a * src_stride..(sy0a + 1) * src_stride];
            let row0b = &bgra[sy0b * src_stride..(sy0b + 1) * src_stride];
            let row1a = &bgra[sy1a * src_stride..(sy1a + 1) * src_stride];
            let row1b = &bgra[sy1b * src_stride..(sy1b + 1) * src_stride];

            let (y_top, y_rest) = y_plane[dy0 * dst_w..(dy1 + 1) * dst_w].split_at_mut(dst_w);
            let y_bot = &mut y_rest[..dst_w];
            let uv_row = &mut uv_plane[py * uv_stride..py * uv_stride + uv_stride];

            for px in 0..pair_cols {
                let dx0 = px * 2;
                let dx1 = dx0 + 1;
                let (r00, g00, b00) = Self::sample_bilinear_rgb(
                    row0a,
                    row0b,
                    self.x0_map[dx0],
                    self.x1_map[dx0],
                    self.wx_map[dx0],
                    wy0,
                );
                let (r10, g10, b10) = Self::sample_bilinear_rgb(
                    row0a,
                    row0b,
                    self.x0_map[dx1],
                    self.x1_map[dx1],
                    self.wx_map[dx1],
                    wy0,
                );
                let (r01, g01, b01) = Self::sample_bilinear_rgb(
                    row1a,
                    row1b,
                    self.x0_map[dx0],
                    self.x1_map[dx0],
                    self.wx_map[dx0],
                    wy1,
                );
                let (r11, g11, b11) = Self::sample_bilinear_rgb(
                    row1a,
                    row1b,
                    self.x0_map[dx1],
                    self.x1_map[dx1],
                    self.wx_map[dx1],
                    wy1,
                );

                y_top[dx0] = Self::rgb_to_y_bt709(r00, g00, b00, color_range_full);
                y_top[dx1] = Self::rgb_to_y_bt709(r10, g10, b10, color_range_full);
                y_bot[dx0] = Self::rgb_to_y_bt709(r01, g01, b01, color_range_full);
                y_bot[dx1] = Self::rgb_to_y_bt709(r11, g11, b11, color_range_full);

                let r_avg = (r00 + r10 + r01 + r11 + 2) >> 2;
                let g_avg = (g00 + g10 + g01 + g11 + 2) >> 2;
                let b_avg = (b00 + b10 + b01 + b11 + 2) >> 2;
                let (u, v) = Self::rgb_to_uv_bt709(r_avg, g_avg, b_avg, color_range_full);
                uv_row[dx0] = u;
                uv_row[dx1] = v;
            }
            if (dst_w & 1) != 0 {
                let dx = dst_w - 1;
                let (r0, g0, b0) = Self::sample_bilinear_rgb(
                    row0a,
                    row0b,
                    self.x0_map[dx],
                    self.x1_map[dx],
                    self.wx_map[dx],
                    wy0,
                );
                let (r1, g1, b1) = Self::sample_bilinear_rgb(
                    row1a,
                    row1b,
                    self.x0_map[dx],
                    self.x1_map[dx],
                    self.wx_map[dx],
                    wy1,
                );
                y_top[dx] = Self::rgb_to_y_bt709(r0, g0, b0, color_range_full);
                y_bot[dx] = Self::rgb_to_y_bt709(r1, g1, b1, color_range_full);
            }
        }
        if (dst_h & 1) != 0 {
            let dy = dst_h - 1;
            let (sya, syb, wy) = compute_y_coord(dy);
            let rowa = &bgra[sya * src_stride..(sya + 1) * src_stride];
            let rowb = &bgra[syb * src_stride..(syb + 1) * src_stride];
            let y_row = &mut y_plane[dy * dst_w..(dy + 1) * dst_w];
            for dx in 0..dst_w {
                let (r, g, b) = Self::sample_bilinear_rgb(
                    rowa,
                    rowb,
                    self.x0_map[dx],
                    self.x1_map[dx],
                    self.wx_map[dx],
                    wy,
                );
                y_row[dx] = Self::rgb_to_y_bt709(r, g, b, color_range_full);
            }
        }
    }
}

/// Converts BGRA8 captured desktop frame to NV12 (BT.709 limited-range fast path) for MFT input.
pub fn bgra_to_nv12(bgra: &[u8], width: usize, height: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut scratch = Nv12ScalerScratch::new();
    scratch.convert_into(bgra, width, height, width, height, &mut out);
    out
}

/// Converts BGRA8 captured desktop frame of `(src_w, src_h)` to NV12 of `(dst_w, dst_h)`.
/// Uses the exact zero-resampling fast path when `src == dst` and fast nearest-pixel scaling
/// when client stream dimensions differ from the host capture desktop (e.g. 1440p -> 1080p).
pub fn bgra_to_nv12_scaled(
    bgra: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut scratch = Nv12ScalerScratch::new();
    scratch.convert_into(bgra, src_w, src_h, dst_w, dst_h, &mut out);
    out
}

/// Splits an Annex-B bitstream into individual NAL unit slices (each starting with its
/// `0x00 0x00 0x01` or `0x00 0x00 0x00 0x01` start code).
pub fn split_annex_b_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut positions = Vec::new();
    let len = data.len();
    let mut i = 0usize;
    while i + 2 < len {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                positions.push(i);
                i += 3;
                continue;
            } else if i + 3 < len && data[i + 2] == 0 && data[i + 3] == 1 {
                positions.push(i);
                i += 4;
                continue;
            }
        }
        i += 1;
    }

    let mut out = Vec::with_capacity(positions.len());
    for idx in 0..positions.len() {
        let start = positions[idx];
        let end = positions.get(idx + 1).copied().unwrap_or(len);
        if end > start {
            out.push(&data[start..end]);
        }
    }
    out
}

fn annex_b_nal_type(nal: &[u8], codec: HostVideoCodec) -> Option<u8> {
    let hdr_pos = if nal.starts_with(&[0, 0, 0, 1]) {
        4
    } else if nal.starts_with(&[0, 0, 1]) {
        3
    } else {
        return None;
    };
    let &hdr = nal.get(hdr_pos)?;
    Some(match codec {
        HostVideoCodec::Hevc => (hdr & 0x7E) >> 1,
        HostVideoCodec::H264 => hdr & 0x1F,
    })
}

/// Extracts canonical codec parameter sets (`VPS+SPS+PPS` for HEVC, `SPS+PPS` for H.264)
/// from an Annex-B bitstream, returning `Some(bytes)` if all required headers are present.
pub fn extract_parameter_sets(codec: HostVideoCodec, annex_b: &[u8]) -> Option<Vec<u8>> {
    let nals = split_annex_b_nals(annex_b);
    match codec {
        HostVideoCodec::Hevc => {
            let mut vps = None;
            let mut sps = None;
            let mut pps = None;
            for nal in nals {
                match annex_b_nal_type(nal, codec) {
                    Some(32) => vps = Some(nal),
                    Some(33) => sps = Some(nal),
                    Some(34) => pps = Some(nal),
                    _ => {}
                }
            }
            let (Some(v), Some(s), Some(p)) = (vps, sps, pps) else {
                return None;
            };
            let mut out = Vec::with_capacity(v.len() + s.len() + p.len());
            out.extend_from_slice(v);
            out.extend_from_slice(s);
            out.extend_from_slice(p);
            Some(out)
        }
        HostVideoCodec::H264 => {
            let mut sps = None;
            let mut pps = None;
            for nal in nals {
                match annex_b_nal_type(nal, codec) {
                    Some(7) => sps = Some(nal),
                    Some(8) => pps = Some(nal),
                    _ => {}
                }
            }
            let (Some(s), Some(p)) = (sps, pps) else {
                return None;
            };
            let mut out = Vec::with_capacity(s.len() + p.len());
            out.extend_from_slice(s);
            out.extend_from_slice(p);
            Some(out)
        }
    }
}

/// Ensures every emitted IDR/CRA keyframe begins with canonical parameter sets (`VPS+SPS+PPS`
/// for HEVC, `SPS+PPS` for H.264) immediately before picture data, matching `moonlight-common-c`
/// `VideoDepacketizer.c::isIdrFrameStart()` & `validateDecodeUnitForPlayback()`.
///
/// - Caches parameter sets whenever they appear in the stream.
/// - Buffers standalone header-only samples into `pending_prefix` to merge with the next IDR.
/// - Prepends cached parameter sets when a hardware MFT emits a forced IDR without VPS/SPS/PPS.
pub fn normalize_encoded_frame_with_headers(
    codec: HostVideoCodec,
    cached_headers: &mut Option<Vec<u8>>,
    pending_prefix: &mut Vec<u8>,
    raw_frame: Vec<u8>,
) -> Option<Vec<u8>> {
    if raw_frame.is_empty() {
        return None;
    }

    if let Some(ps) = extract_parameter_sets(codec, &raw_frame) {
        *cached_headers = Some(ps);
    }

    let nals = split_annex_b_nals(&raw_frame);
    if nals.is_empty() {
        return Some(raw_frame);
    }

    let mut has_vcl = false;
    let mut is_idr_slice = false;
    let mut has_vps = false;
    let mut has_sps = false;
    let mut has_pps = false;
    let mut has_filler = false;

    for &nal in &nals {
        if let Some(t) = annex_b_nal_type(nal, codec) {
            match codec {
                HostVideoCodec::Hevc => match t {
                    32 => has_vps = true,
                    33 => has_sps = true,
                    34 => has_pps = true,
                    38 => has_filler = true, // FD_NUT (CBR padding)
                    35 | 39 | 40 => {}       // AUD / SEI
                    16..=21 => {
                        has_vcl = true;
                        is_idr_slice = true;
                    }
                    0..=31 => {
                        has_vcl = true;
                    }
                    _ => {}
                },
                HostVideoCodec::H264 => match t {
                    7 => has_sps = true,
                    8 => has_pps = true,
                    12 => has_filler = true, // Filler Data (CBR padding)
                    6 | 9 => {}              // SEI / AUD
                    5 => {
                        has_vcl = true;
                        is_idr_slice = true;
                    }
                    1..=4 => {
                        has_vcl = true;
                    }
                    _ => {}
                },
            }
        }
    }

    // Header-only output sample (e.g. standalone VPS/SPS/PPS): stash and wait for slice sample.
    if !has_vcl {
        if let Some(ps) = extract_parameter_sets(codec, &raw_frame) {
            *cached_headers = Some(ps.clone());
            *pending_prefix = ps;
        } else {
            pending_prefix.extend_from_slice(&raw_frame);
        }
        return None;
    }

    let has_complete_headers = match codec {
        HostVideoCodec::Hevc => has_vps && has_sps && has_pps,
        HostVideoCodec::H264 => has_sps && has_pps,
    };

    if is_idr_slice {
        let header_bytes: Option<&[u8]> = if !has_complete_headers {
            cached_headers
                .as_deref()
                .or_else(|| (!pending_prefix.is_empty()).then_some(pending_prefix.as_slice()))
        } else {
            None
        };

        if let Some(hdrs) = header_bytes {
            // Reassemble cleanly as [VPS/SPS/PPS] + [VCL IDR slices], dropping duplicate partial headers/AUD/SEI/Filler.
            let mut out = Vec::with_capacity(hdrs.len() + raw_frame.len());
            out.extend_from_slice(hdrs);
            for &nal in &nals {
                let keep = match (codec, annex_b_nal_type(nal, codec)) {
                    (HostVideoCodec::Hevc, Some(32 | 33 | 34 | 35 | 38 | 39 | 40)) => false,
                    (HostVideoCodec::H264, Some(6 | 7 | 8 | 9 | 12)) => false,
                    _ => true,
                };
                if keep {
                    out.extend_from_slice(nal);
                }
            }
            pending_prefix.clear();
            return Some(out);
        }

        // Frame already carries complete headers; ensure no oversized SEI/AUD precedes VPS/SPS
        // so packet 0 always triggers VideoDepacketizer.c::isIdrFrameStart(), and strip CBR Filler NALUs.
        let first_type = annex_b_nal_type(nals[0], codec);
        let starts_clean = match codec {
            HostVideoCodec::Hevc => first_type == Some(32),
            HostVideoCodec::H264 => first_type == Some(7),
        };
        pending_prefix.clear();
        if !starts_clean {
            if let Some(hdrs) = extract_parameter_sets(codec, &raw_frame) {
                let mut out = Vec::with_capacity(raw_frame.len());
                out.extend_from_slice(&hdrs);
                for &nal in &nals {
                    let keep = match (codec, annex_b_nal_type(nal, codec)) {
                        (HostVideoCodec::Hevc, Some(32 | 33 | 34 | 35 | 38 | 39 | 40)) => false,
                        (HostVideoCodec::H264, Some(6 | 7 | 8 | 9 | 12)) => false,
                        _ => true,
                    };
                    if keep {
                        out.extend_from_slice(nal);
                    }
                }
                return Some(out);
            }
        }
        if has_filler {
            let mut out = Vec::with_capacity(raw_frame.len());
            for &nal in &nals {
                let is_filler = match (codec, annex_b_nal_type(nal, codec)) {
                    (HostVideoCodec::Hevc, Some(38)) | (HostVideoCodec::H264, Some(12)) => true,
                    _ => false,
                };
                if !is_filler {
                    out.extend_from_slice(nal);
                }
            }
            return Some(out);
        }
        return Some(raw_frame);
    }

    pending_prefix.clear();
    if has_filler {
        let mut out = Vec::with_capacity(raw_frame.len());
        for &nal in &nals {
            let is_filler = match (codec, annex_b_nal_type(nal, codec)) {
                (HostVideoCodec::Hevc, Some(38)) | (HostVideoCodec::H264, Some(12)) => true,
                _ => false,
            };
            if !is_filler {
                out.extend_from_slice(nal);
            }
        }
        return Some(out);
    }
    Some(raw_frame)
}

/// Live Windows Media Foundation Video Encoder session (`IMFTransform`, supporting both Async
/// hardware MFTs such as AMD AMF / NVIDIA NVENC / Intel QSV with optional D3D11 zero-copy
/// `IMFDXGIDeviceManager` and synchronous fallback MFTs).
pub struct MftHardwareEncoder {
    config: EncoderConfig,
    friendly_name: String,
    is_hardware: bool,
    #[cfg(windows)]
    inner: windows_impl::MftEncoderInner,
}

impl MftHardwareEncoder {
    pub fn open(config: EncoderConfig) -> Result<Self, EncoderError> {
        #[cfg(windows)]
        {
            let empty = std::collections::HashSet::new();
            windows_impl::open_mft_encoder(config, None, &empty)
        }
        #[cfg(not(windows))]
        {
            let _ = config;
            Err(EncoderError::NoHardwareEncoder)
        }
    }

    /// Opens an MFT encoder optionally bound to a shared D3D11 device via `IMFDXGIDeviceManager`
    /// (`MFT_MESSAGE_SET_D3D_MANAGER`) for true zero-copy GPU NV12 texture encoding.
    #[cfg(windows)]
    pub fn open_with_d3d11(
        config: EncoderConfig,
        d3d11_device: Option<&windows::Win32::Graphics::Direct3D11::ID3D11Device>,
    ) -> Result<Self, EncoderError> {
        let empty = std::collections::HashSet::new();
        windows_impl::open_mft_encoder(config, d3d11_device, &empty)
    }

    /// Opens an MFT encoder while skipping any MFT friendly names blacklisted earlier in this
    /// session due to repeated runtime encoding failures.
    #[cfg(windows)]
    pub fn open_with_d3d11_excluding(
        config: EncoderConfig,
        d3d11_device: Option<&windows::Win32::Graphics::Direct3D11::ID3D11Device>,
        excluded_mfts: &std::collections::HashSet<String>,
    ) -> Result<Self, EncoderError> {
        windows_impl::open_mft_encoder(config, d3d11_device, excluded_mfts)
    }

    pub fn friendly_name(&self) -> &str {
        &self.friendly_name
    }

    pub fn is_hardware(&self) -> bool {
        self.is_hardware
    }

    pub fn is_d3d11_zero_copy(&self) -> bool {
        #[cfg(windows)]
        {
            self.inner.d3d_manager.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub fn config(&self) -> &EncoderConfig {
        &self.config
    }

    pub fn is_async(&self) -> bool {
        #[cfg(windows)]
        {
            self.inner.event_gen.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Re-binds the `IMFDXGIDeviceManager` to a recreated D3D11 device after `DXGI_ERROR_ACCESS_LOST`.
    #[cfg(windows)]
    pub fn rebind_d3d11_device(
        &mut self,
        d3d11_device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    ) -> bool {
        windows_impl::rebind_d3d11_manager(&mut self.inner, d3d11_device)
    }

    /// Requests an immediate on-demand IDR keyframe on the next encoded frame using
    /// `ICodecAPI::SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT(1))`.
    /// Gracefully returns `Ok(false)` if this MFT does not expose `ICodecAPI`.
    pub fn request_keyframe(&mut self) -> Result<bool, EncoderError> {
        #[cfg(windows)]
        {
            Ok(windows_impl::request_mft_keyframe(&self.inner.transform))
        }
        #[cfg(not(windows))]
        {
            Ok(false)
        }
    }

    /// Dynamically updates encoder target bitrate (and tight VBV size) on the live MFT without
    /// tearing down the session (used for loss/congestion adaptation).
    pub fn update_bitrate_kbps(&mut self, bitrate_kbps: u32) -> bool {
        let clamped = bitrate_kbps.clamp(500, 150_000);
        if self.config.bitrate_kbps == clamped {
            return true;
        }
        #[cfg(windows)]
        {
            let mut next = self.config.clone();
            next.bitrate_kbps = clamped;
            if !windows_impl::update_mft_bitrate(&self.inner.transform, &next) {
                return false;
            }
            self.config = next;
            true
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Feeds one NV12 frame into the `IMFTransform` and returns encoded Annex-B NAL bytes if available.
    pub fn encode_nv12(
        &mut self,
        nv12: &[u8],
        sample_time_100ns: i64,
    ) -> Result<Option<Vec<u8>>, EncoderError> {
        #[cfg(windows)]
        {
            windows_impl::encode_nv12_sample(
                &mut self.inner,
                &self.config,
                nv12,
                sample_time_100ns,
            )
        }
        #[cfg(not(windows))]
        {
            let _ = (nv12, sample_time_100ns);
            Err(EncoderError::NoHardwareEncoder)
        }
    }

    /// Feeds one CPU NV12 frame into the `IMFTransform` and drains ALL ready Annex-B frames
    /// (with VPS/SPS/PPS guaranteed on every IDR) so async MFT output queues never lag behind.
    pub fn encode_nv12_all(
        &mut self,
        nv12: &[u8],
        sample_time_100ns: i64,
    ) -> Result<Vec<Vec<u8>>, EncoderError> {
        #[cfg(windows)]
        {
            windows_impl::encode_nv12_all_samples(
                &mut self.inner,
                &self.config,
                nv12,
                sample_time_100ns,
            )
        }
        #[cfg(not(windows))]
        {
            let _ = (nv12, sample_time_100ns);
            Err(EncoderError::NoHardwareEncoder)
        }
    }

    /// Zero-copy GPU path: feeds a D3D11 NV12 `ID3D11Texture2D` directly into the `IMFTransform`
    /// via `MFCreateDXGISurfaceBuffer` and drains all ready Annex-B frames.
    #[cfg(windows)]
    pub fn encode_d3d11_nv12_all(
        &mut self,
        nv12_tex: &windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
        sample_time_100ns: i64,
    ) -> Result<Vec<Vec<u8>>, EncoderError> {
        windows_impl::encode_d3d11_nv12_all_samples(
            &mut self.inner,
            &self.config,
            nv12_tex,
            sample_time_100ns,
        )
    }

    /// Drains any in-flight encoded frames already queued inside the async MFT (up to `max_wait`)
    /// without feeding new input — prevents the last frame after minimizing an app from sitting
    /// stuck in the MFT pipeline when the desktop turns static.
    pub fn drain_ready_outputs(
        &mut self,
        max_wait: std::time::Duration,
    ) -> Result<Vec<Vec<u8>>, EncoderError> {
        #[cfg(windows)]
        {
            windows_impl::drain_ready_mft_outputs(&mut self.inner, &self.config, max_wait)
        }
        #[cfg(not(windows))]
        {
            let _ = max_wait;
            Ok(Vec::new())
        }
    }

    pub fn in_flight_frames(&self) -> usize {
        #[cfg(windows)]
        {
            self.inner.in_flight
        }
        #[cfg(not(windows))]
        {
            0
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::collections::{HashSet, VecDeque};
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::sync::Once;
    use std::time::{Duration, Instant};
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
    use windows::Win32::Media::MediaFoundation::{
        CODECAPI_AVEncCommonBufferSize, CODECAPI_AVEncCommonMaxBitRate,
        CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQualityVsSpeed,
        CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount,
        CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame,
        CODECAPI_AVEncVideoMaxNumRefFrame, CODECAPI_AVEncVideoMaxQP, CODECAPI_AVEncVideoMinQP,
        CODECAPI_AVLowLatencyMode, ICodecAPI, IMF2DBuffer, IMFActivate, IMFDXGIDeviceManager,
        IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFTransform, METransformHaveOutput,
        METransformNeedInput, MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer,
        MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFStartup,
        MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
        MF_EVENT_FLAG_NO_WAIT, MF_E_NOTACCEPTING, MF_E_NO_EVENTS_AVAILABLE,
        MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY,
        MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
        MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_MPEG_SEQUENCE_HEADER,
        MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION,
        MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX, MF_TRANSFORM_ASYNC,
        MF_TRANSFORM_ASYNC_UNLOCK, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG,
        MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
        MFT_ENUM_FLAG_SYNCMFT, MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
        MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
        MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
        MFT_REGISTER_TYPE_INFO, MFSTARTUP_LITE, MF_VERSION,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
    use windows::Win32::System::Variant::VARIANT;

    const ME_TRANSFORM_NEED_INPUT: u32 = METransformNeedInput.0 as u32;
    const ME_TRANSFORM_HAVE_OUTPUT: u32 = METransformHaveOutput.0 as u32;
    const MFT_OUTPUT_STREAM_PROVIDES_SAMPLES_FLAG: u32 = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32;
    const MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES_FLAG: u32 =
        MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32;
    /// Maximum frames allowed in flight inside an async hardware MFT before waiting to drain,
    /// preventing multi-frame internal buffering on AMF/NVENC/QSV.
    const MAX_ASYNC_MFT_IN_FLIGHT: usize = 2;

    static MF_INIT: Once = Once::new();

    pub struct MftEncoderInner {
        pub transform: IMFTransform,
        pub event_gen: Option<IMFMediaEventGenerator>,
        pub d3d_manager: Option<IMFDXGIDeviceManager>,
        pub d3d_reset_token: u32,
        pub need_input_count: usize,
        pub in_flight: usize,
        pub pending_outputs: VecDeque<Vec<u8>>,
        pub cached_param_sets: Option<Vec<u8>>,
        pub pending_header_prefix: Vec<u8>,
        pub wait_timer: crate::stream::HighResWaitableTimer,
    }

    impl Drop for MftEncoderInner {
        fn drop(&mut self) {
            unsafe {
                let _ = self
                    .transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                let _ = self
                    .transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            }
        }
    }

    fn ensure_mf_started() -> Result<(), EncoderError> {
        let mut init_err: Option<String> = None;
        MF_INIT.call_once(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                init_err = Some(format!("MFStartup failed: {e}"));
            }
        });
        if let Some(e) = init_err {
            return Err(EncoderError::MediaFoundation(e));
        }
        Ok(())
    }

    fn classify_vendor(name: &str) -> String {
        let l = name.to_ascii_lowercase();
        if l.contains("nvidia") || l.contains("nvenc") {
            "NVIDIA".to_string()
        } else if l.contains("amd") || l.contains("amf") || l.contains("radeon") {
            "AMD".to_string()
        } else if l.contains("intel") || l.contains("qsv") {
            "Intel".to_string()
        } else {
            "Hardware MFT".to_string()
        }
    }

    unsafe fn get_friendly_name(act: &IMFActivate) -> String {
        let mut len = 0u32;
        if act
            .GetStringLength(&MFT_FRIENDLY_NAME_Attribute)
            .map(|l| len = l)
            .is_ok()
            && len > 0
        {
            let mut buf = vec![0u16; (len + 1) as usize];
            if act
                .GetString(&MFT_FRIENDLY_NAME_Attribute, &mut buf, None)
                .is_ok()
            {
                let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                return OsString::from_wide(&buf[..nul])
                    .to_string_lossy()
                    .into_owned();
            }
        }
        "Unknown Video Encoder MFT".to_string()
    }

    unsafe fn enum_codec_activates_with_flags(
        codec: HostVideoCodec,
        flags: MFT_ENUM_FLAG,
    ) -> Result<Vec<(String, IMFActivate)>, EncoderError> {
        ensure_mf_started()?;
        let subtype = match codec {
            HostVideoCodec::H264 => MFVideoFormat_H264,
            HostVideoCodec::Hevc => MFVideoFormat_HEVC,
        };
        let out_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };

        let mut raw_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            None,
            Some(&out_info),
            &mut raw_ptr,
            &mut count,
        )
        .map_err(|e| EncoderError::MediaFoundation(format!("MFTEnumEx({codec:?}): {e}")))?;

        let mut list = Vec::new();
        if !raw_ptr.is_null() && count > 0 {
            let slice = std::slice::from_raw_parts_mut(raw_ptr, count as usize);
            for slot in slice.iter_mut() {
                if let Some(act) = slot.take() {
                    let name = get_friendly_name(&act);
                    list.push((name, act));
                }
            }
            CoTaskMemFree(Some(raw_ptr as *const _));
        }
        Ok(list)
    }

    /// Enumerates video encoder MFTs preferring hardware MFTs first, followed by async/sync software fallbacks.
    unsafe fn enum_codec_activates(
        codec: HostVideoCodec,
    ) -> Result<Vec<(String, IMFActivate, bool)>, EncoderError> {
        let mut combined = Vec::new();
        let mut seen = HashSet::new();

        // 1. Hardware MFTs first (AMF / NVENC / QSV)
        if let Ok(hw) = enum_codec_activates_with_flags(
            codec,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
        ) {
            for (name, act) in hw {
                seen.insert(name.clone());
                combined.push((name, act, true));
            }
        }

        // 2. Async + Sync fallback MFTs (e.g. Microsoft H264 Encoder MFT / HEVC software MFT)
        if let Ok(all) = enum_codec_activates_with_flags(
            codec,
            MFT_ENUM_FLAG_HARDWARE
                | MFT_ENUM_FLAG_ASYNCMFT
                | MFT_ENUM_FLAG_SYNCMFT
                | MFT_ENUM_FLAG_SORTANDFILTER,
        ) {
            for (name, act) in all {
                if seen.insert(name.clone()) {
                    combined.push((name, act, false));
                }
            }
        }

        Ok(combined)
    }

    pub fn enumerate_hardware_encoders_live() -> Result<Vec<HardwareMftInfo>, EncoderError> {
        unsafe {
            let mut out = Vec::new();
            for codec in [HostVideoCodec::Hevc, HostVideoCodec::H264] {
                if let Ok(activates) = enum_codec_activates_with_flags(
                    codec,
                    MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
                ) {
                    for (name, _act) in activates {
                        let vendor = classify_vendor(&name);
                        out.push(HardwareMftInfo {
                            codec,
                            friendly_name: name,
                            vendor,
                            is_hardware: true,
                        });
                    }
                }
            }
            Ok(out)
        }
    }

    fn pack_u64(hi: u32, lo: u32) -> u64 {
        ((hi as u64) << 32) | (lo as u64)
    }

    unsafe fn build_output_media_type(
        config: &EncoderConfig,
        with_profile: bool,
    ) -> Result<IMFMediaType, EncoderError> {
        let subtype = match config.codec {
            HostVideoCodec::H264 => MFVideoFormat_H264,
            HostVideoCodec::Hevc => MFVideoFormat_HEVC,
        };
        let out_type: IMFMediaType = MFCreateMediaType()
            .map_err(|e| EncoderError::MediaFoundation(format!("MFCreateMediaType out: {e}")))?;
        out_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| EncoderError::MediaFoundation(e.to_string()))?;
        out_type
            .SetGUID(&MF_MT_SUBTYPE, &subtype)
            .map_err(|e| EncoderError::MediaFoundation(e.to_string()))?;
        out_type
            .SetUINT32(
                &MF_MT_AVG_BITRATE,
                config.bitrate_kbps.saturating_mul(1000).max(500_000),
            )
            .map_err(|e| EncoderError::MediaFoundation(e.to_string()))?;
        out_type
            .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(config.width, config.height))
            .map_err(|e| EncoderError::MediaFoundation(e.to_string()))?;
        out_type
            .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(config.fps.max(1), 1))
            .map_err(|e| EncoderError::MediaFoundation(e.to_string()))?;
        out_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, 2) // MFVideoInterlace_Progressive
            .map_err(|e| EncoderError::MediaFoundation(e.to_string()))?;
        let _ = out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1));
        // Tag explicit BT.709 colorimetry (Full 0..255 or Limited 16..235) so VUI headers match
        // our GPU VideoProcessor / CPU NV12 conversion 1:1.
        let nominal_range: u32 = if config.color_range_full { 1 } else { 2 }; // 1=0_255, 2=16_235
        let _ = out_type.SetUINT32(&MF_MT_YUV_MATRIX, 1); // MFVideoTransferMatrix_BT709
        let _ = out_type.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, nominal_range);
        let _ = out_type.SetUINT32(&MF_MT_VIDEO_PRIMARIES, 2); // MFVideoPrimaries_BT709
        let _ = out_type.SetUINT32(&MF_MT_TRANSFER_FUNCTION, 5); // MFVideoTransFunc_709
        if with_profile {
            // Our input surface is 8-bit NV12; use Main (8-bit) profile even if hdr_10bit was
            // requested so 8-bit NV12 SetInputType never fails on Main10-only hardware MFTs.
            let profile = match config.codec {
                HostVideoCodec::H264 => 77u32, // eAVEncH264VProfile_Main
                HostVideoCodec::Hevc => 1u32,  // eAVEncH265VProfile_Main_420_8
            };
            let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, profile);
        }
        Ok(out_type)
    }

    unsafe fn configure_input_nv12_type(
        transform: &IMFTransform,
        config: &EncoderConfig,
    ) -> Result<(), EncoderError> {
        let nominal_range: u32 = if config.color_range_full { 1 } else { 2 };
        // First try iterating MFT-advertised input types to find NV12 template.
        for idx in 0..32u32 {
            let Ok(avail) = transform.GetInputAvailableType(0, idx) else {
                break;
            };
            if avail.GetGUID(&MF_MT_SUBTYPE).ok() == Some(MFVideoFormat_NV12) {
                let _ = avail.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
                let _ = avail.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(config.width, config.height));
                let _ = avail.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(config.fps.max(1), 1));
                let _ = avail.SetUINT32(&MF_MT_INTERLACE_MODE, 2);
                let _ = avail.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1));
                let _ = avail.SetUINT32(&MF_MT_YUV_MATRIX, 1); // BT.709
                let _ = avail.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, nominal_range);
                let _ = avail.SetUINT32(&MF_MT_VIDEO_PRIMARIES, 2); // BT.709
                let _ = avail.SetUINT32(&MF_MT_TRANSFER_FUNCTION, 5); // 709
                if transform.SetInputType(0, &avail, 0).is_ok() {
                    return Ok(());
                }
            }
        }

        // Fallback: construct clean NV12 media type explicitly.
        let in_type: IMFMediaType = MFCreateMediaType()
            .map_err(|e| EncoderError::MediaFoundation(format!("MFCreateMediaType in: {e}")))?;
        in_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| EncoderError::MediaFoundation(e.to_string()))?;
        in_type
            .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
            .map_err(|e| EncoderError::MediaFoundation(e.to_string()))?;
        in_type
            .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(config.width, config.height))
            .map_err(|e| EncoderError::MediaFoundation(e.to_string()))?;
        in_type
            .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(config.fps.max(1), 1))
            .map_err(|e| EncoderError::MediaFoundation(e.to_string()))?;
        in_type
            .SetUINT32(&MF_MT_INTERLACE_MODE, 2)
            .map_err(|e| EncoderError::MediaFoundation(e.to_string()))?;
        let _ = in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1));
        let _ = in_type.SetUINT32(&MF_MT_YUV_MATRIX, 1); // BT.709
        let _ = in_type.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, nominal_range);
        let _ = in_type.SetUINT32(&MF_MT_VIDEO_PRIMARIES, 2); // BT.709
        let _ = in_type.SetUINT32(&MF_MT_TRANSFER_FUNCTION, 5); // 709

        transform
            .SetInputType(0, &in_type, 0)
            .map_err(|e| EncoderError::MediaFoundation(format!("SetInputType(NV12): {e}")))?;
        Ok(())
    }

    fn compute_tight_vbv_bytes(config: &EncoderConfig) -> u32 {
        let mean_bps = config.bitrate_kbps.saturating_mul(1000).max(500_000);
        let bytes_per_frame = mean_bps / 8 / config.fps.max(1);
        // Tight 2-frame VBV (clamped 96 KB..512 KB) keeps scene-change IDRs sharp without
        // emitting multi-megabyte UDP bursts that cause packet drops / bufferbloat.
        bytes_per_frame.saturating_mul(2).clamp(96 * 1024, 512 * 1024)
    }

    unsafe fn apply_codec_api_tuning(transform: &IMFTransform, config: &EncoderConfig) {
        if let Ok(codec_api) = transform.cast::<ICodecAPI>() {
            let low_lat = VARIANT::from(true);
            let _ = codec_api.SetValue(&CODECAPI_AVLowLatencyMode, &low_lat);
            let rc_cbr = VARIANT::from(0u32); // eAVEncCommonRateControlMode_CBR
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &rc_cbr);
            let mean_bps = config.bitrate_kbps.saturating_mul(1000).max(500_000);
            let bitrate = VARIANT::from(mean_bps);
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &bitrate);
            let max_bps = VARIANT::from(mean_bps.saturating_add(mean_bps / 5));
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &max_bps);
            let vbv_bytes = VARIANT::from(compute_tight_vbv_bytes(config));
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonBufferSize, &vbv_bytes);
            // Speed-biased low-latency preset (25/100) avoids NVENC/AMF/QSV lookahead and
            // multi-frame reordering while keeping 2K/4K coding text razor-sharp at high bitrate.
            let qvs = VARIANT::from(25u32);
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonQualityVsSpeed, &qvs);
            // Long GOP (300s): eliminate unsolicited 2-second IDR latency spikes and rely on
            // explicit on-demand debounced ForceKeyFrame on connect / loss recovery.
            let gop = VARIANT::from(config.fps.max(1).saturating_mul(300));
            let _ = codec_api.SetValue(&CODECAPI_AVEncMPVGOPSize, &gop);
            let b_frames = VARIANT::from(0u32);
            let _ = codec_api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &b_frames);
            let max_refs = VARIANT::from(config.max_ref_frames.clamp(1, 4));
            let _ = codec_api.SetValue(&CODECAPI_AVEncVideoMaxNumRefFrame, &max_refs);
            let min_qp = VARIANT::from(16u32);
            let _ = codec_api.SetValue(&CODECAPI_AVEncVideoMinQP, &min_qp);
            let max_qp = VARIANT::from(42u32);
            let _ = codec_api.SetValue(&CODECAPI_AVEncVideoMaxQP, &max_qp);
        }
    }

    pub fn update_mft_bitrate(transform: &IMFTransform, config: &EncoderConfig) -> bool {
        unsafe {
            let Ok(codec_api) = transform.cast::<ICodecAPI>() else {
                return false;
            };
            let mean_bps = config.bitrate_kbps.saturating_mul(1000).max(500_000);
            let max_bps = mean_bps.saturating_add(mean_bps / 5);
            let vbv_bytes = compute_tight_vbv_bytes(config);
            if codec_api
                .SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(mean_bps))
                .is_err()
            {
                return false;
            }
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &VARIANT::from(max_bps));
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonBufferSize, &VARIANT::from(vbv_bytes));
            true
        }
    }

    pub fn rebind_d3d11_manager(inner: &mut MftEncoderInner, dev: &ID3D11Device) -> bool {
        unsafe {
            let Some(ref mgr) = inner.d3d_manager else {
                return false;
            };
            mgr.ResetDevice(dev, inner.d3d_reset_token).is_ok()
        }
    }

    unsafe fn extract_output_type_seq_header(
        transform: &IMFTransform,
        codec: HostVideoCodec,
    ) -> Option<Vec<u8>> {
        let out_type = transform.GetOutputCurrentType(0).ok()?;
        let blob_len = out_type.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).ok()? as usize;
        if blob_len == 0 || blob_len > 64 * 1024 {
            return None;
        }
        let mut buf = vec![0u8; blob_len];
        out_type
            .GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut buf, None)
            .ok()?;
        extract_parameter_sets(codec, &buf)
    }

    unsafe fn try_activate_and_configure(
        activate: &IMFActivate,
        config: &EncoderConfig,
        d3d11_device: Option<&ID3D11Device>,
    ) -> Result<MftEncoderInner, EncoderError> {
        let transform: IMFTransform = activate
            .ActivateObject()
            .map_err(|e| EncoderError::MediaFoundation(format!("ActivateObject: {e}")))?;

        let mut is_async = false;
        if let Ok(attrs) = transform.GetAttributes() {
            if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
                is_async = true;
                attrs
                    .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                    .map_err(|e| {
                        EncoderError::MediaFoundation(format!(
                            "SetUINT32(MF_TRANSFORM_ASYNC_UNLOCK): {e}"
                        ))
                    })?;
            }
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
        }

        let event_gen = if is_async {
            Some(transform.cast::<IMFMediaEventGenerator>().map_err(|e| {
                EncoderError::MediaFoundation(format!("QI IMFMediaEventGenerator: {e}"))
            })?)
        } else {
            None
        };

        // Optional D3D11 zero-copy binding via IMFDXGIDeviceManager (must be set before media types).
        let mut d3d_manager: Option<IMFDXGIDeviceManager> = None;
        let mut d3d_reset_token: u32 = 0;
        if let Some(dev) = d3d11_device {
            let mut mgr_opt: Option<IMFDXGIDeviceManager> = None;
            let mut token = 0u32;
            if MFCreateDXGIDeviceManager(&mut token, &mut mgr_opt).is_ok() {
                if let Some(mgr) = mgr_opt {
                    if mgr.ResetDevice(dev, token).is_ok()
                        && transform
                            .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)
                            .is_ok()
                    {
                        d3d_manager = Some(mgr);
                        d3d_reset_token = token;
                    }
                }
            }
        }

        // Best-effort low-latency codec tuning BEFORE media type negotiation (required by some MFTs).
        apply_codec_api_tuning(&transform, config);

        // Output type MUST be set BEFORE input type on video encoder MFTs.
        let out_type_with_profile = build_output_media_type(config, true)?;
        if let Err(_e) = transform.SetOutputType(0, &out_type_with_profile, 0) {
            let out_type_plain = build_output_media_type(config, false)?;
            transform
                .SetOutputType(0, &out_type_plain, 0)
                .map_err(|e| EncoderError::MediaFoundation(format!("SetOutputType: {e}")))?;
        }

        configure_input_nv12_type(&transform, config)?;

        // Re-apply ICodecAPI tuning AFTER media type negotiation (AMD AMF & Intel QSV reset
        // properties set before SetInputType/SetOutputType).
        apply_codec_api_tuning(&transform, config);

        let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
        let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

        let cached_param_sets = extract_output_type_seq_header(&transform, config.codec);

        Ok(MftEncoderInner {
            transform,
            event_gen,
            d3d_manager,
            d3d_reset_token,
            need_input_count: 0,
            in_flight: 0,
            pending_outputs: VecDeque::new(),
            cached_param_sets,
            pending_header_prefix: Vec::new(),
            wait_timer: crate::stream::HighResWaitableTimer::new(),
        })
    }

    pub fn open_mft_encoder(
        config: EncoderConfig,
        d3d11_device: Option<&ID3D11Device>,
        excluded_mfts: &HashSet<String>,
    ) -> Result<MftHardwareEncoder, EncoderError> {
        unsafe {
            let activates = enum_codec_activates(config.codec)?;
            if activates.is_empty() {
                return Err(EncoderError::NoHardwareEncoder);
            }

            let mut last_err: Option<EncoderError> = None;
            for (friendly_name, activate, is_hw) in activates {
                if excluded_mfts.contains(&friendly_name) {
                    continue;
                }
                // On hardware MFTs with a capture D3D11 device, try zero-copy D3D11 first,
                // then cleanly retry system-memory NV12 if the driver rejects D3D manager.
                let dev_for_try = if is_hw { d3d11_device } else { None };
                match try_activate_and_configure(&activate, &config, dev_for_try) {
                    Ok(inner) => {
                        return Ok(MftHardwareEncoder {
                            config,
                            friendly_name,
                            is_hardware: is_hw,
                            inner,
                        });
                    }
                    Err(e) if dev_for_try.is_some() => {
                        if let Ok(inner) = try_activate_and_configure(&activate, &config, None) {
                            return Ok(MftHardwareEncoder {
                                config,
                                friendly_name,
                                is_hardware: is_hw,
                                inner,
                            });
                        }
                        last_err = Some(EncoderError::MediaFoundation(format!(
                            "{friendly_name}: {e}"
                        )));
                    }
                    Err(e) => {
                        last_err = Some(EncoderError::MediaFoundation(format!(
                            "{friendly_name}: {e}"
                        )));
                    }
                }
            }

            Err(last_err.unwrap_or(EncoderError::NoHardwareEncoder))
        }
    }

    pub fn request_mft_keyframe(transform: &IMFTransform) -> bool {
        unsafe {
            let Ok(codec_api) = transform.cast::<ICodecAPI>() else {
                return false;
            };
            let force_idr = VARIANT::from(1u32);
            codec_api
                .SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &force_idr)
                .is_ok()
        }
    }

    unsafe fn build_d3d11_input_sample(
        config: &EncoderConfig,
        nv12_tex: &ID3D11Texture2D,
        sample_time_100ns: i64,
    ) -> Result<IMFSample, EncoderError> {
        let sample: IMFSample = MFCreateSample()
            .map_err(|e| EncoderError::MediaFoundation(format!("MFCreateSample(D3D11): {e}")))?;
        let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, nv12_tex, 0, false)
            .map_err(|e| EncoderError::MediaFoundation(format!("MFCreateDXGISurfaceBuffer: {e}")))?;
        // Set CurrentLength via IMF2DBuffer::GetContiguousLength so AMD AMF / Intel QSV accept it.
        if let Ok(buf2d) = buffer.cast::<IMF2DBuffer>() {
            if let Ok(contig_len) = buf2d.GetContiguousLength() {
                let _ = buffer.SetCurrentLength(contig_len);
            }
        }
        sample
            .AddBuffer(&buffer)
            .map_err(|e| EncoderError::MediaFoundation(format!("AddBuffer(D3D11): {e}")))?;
        sample
            .SetSampleTime(sample_time_100ns)
            .map_err(|e| EncoderError::MediaFoundation(format!("SetSampleTime(D3D11): {e}")))?;
        let duration = 10_000_000i64 / (config.fps.max(1) as i64);
        let _ = sample.SetSampleDuration(duration);
        Ok(sample)
    }

    unsafe fn build_input_sample(
        config: &EncoderConfig,
        nv12: &[u8],
        sample_time_100ns: i64,
    ) -> Result<IMFSample, EncoderError> {
        let sample: IMFSample = MFCreateSample()
            .map_err(|e| EncoderError::MediaFoundation(format!("MFCreateSample: {e}")))?;
        let buffer = MFCreateMemoryBuffer(nv12.len() as u32)
            .map_err(|e| EncoderError::MediaFoundation(format!("MFCreateMemoryBuffer: {e}")))?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        buffer
            .Lock(&mut ptr, None, None)
            .map_err(|e| EncoderError::MediaFoundation(format!("Lock buffer: {e}")))?;
        std::ptr::copy_nonoverlapping(nv12.as_ptr(), ptr, nv12.len());
        buffer
            .Unlock()
            .map_err(|e| EncoderError::MediaFoundation(format!("Unlock buffer: {e}")))?;
        buffer
            .SetCurrentLength(nv12.len() as u32)
            .map_err(|e| EncoderError::MediaFoundation(format!("SetCurrentLength: {e}")))?;
        sample
            .AddBuffer(&buffer)
            .map_err(|e| EncoderError::MediaFoundation(format!("AddBuffer: {e}")))?;
        sample
            .SetSampleTime(sample_time_100ns)
            .map_err(|e| EncoderError::MediaFoundation(format!("SetSampleTime: {e}")))?;
        let duration = 10_000_000i64 / (config.fps.max(1) as i64);
        let _ = sample.SetSampleDuration(duration);
        Ok(sample)
    }

    unsafe fn pull_output_sample(transform: &IMFTransform) -> Result<Option<Vec<u8>>, EncoderError> {
        for attempt in 0..2u8 {
            let out_info = transform
                .GetOutputStreamInfo(0)
                .map_err(|e| EncoderError::MediaFoundation(format!("GetOutputStreamInfo: {e}")))?;
            let mft_provides_samples = (out_info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES_FLAG
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES_FLAG))
                != 0;

            let prealloc_sample = if mft_provides_samples {
                None
            } else {
                let out_sample = MFCreateSample().map_err(|e| {
                    EncoderError::MediaFoundation(format!("MFCreateSample out: {e}"))
                })?;
                let alloc_size = out_info.cbSize.max(512 * 1024);
                let out_buf = MFCreateMemoryBuffer(alloc_size).map_err(|e| {
                    EncoderError::MediaFoundation(format!("MFCreateMemoryBuffer out: {e}"))
                })?;
                out_sample
                    .AddBuffer(&out_buf)
                    .map_err(|e| EncoderError::MediaFoundation(format!("AddBuffer out: {e}")))?;
                Some(out_sample)
            };

            let mut out_data = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(prealloc_sample),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let result = transform.ProcessOutput(0, &mut out_data, &mut status);
            let [out_entry] = out_data;
            let taken_sample = std::mem::ManuallyDrop::into_inner(out_entry.pSample);
            let _taken_events = std::mem::ManuallyDrop::into_inner(out_entry.pEvents);

            match result {
                Ok(()) => {
                    if let Some(s) = taken_sample {
                        let contig = s.ConvertToContiguousBuffer().map_err(|e| {
                            EncoderError::MediaFoundation(format!("ConvertToContiguousBuffer: {e}"))
                        })?;
                        let mut out_ptr: *mut u8 = std::ptr::null_mut();
                        let mut cur_len = 0u32;
                        contig
                            .Lock(&mut out_ptr, None, Some(&mut cur_len))
                            .map_err(|e| EncoderError::MediaFoundation(format!("Lock out: {e}")))?;
                        let bytes = if !out_ptr.is_null() && cur_len > 0 {
                            std::slice::from_raw_parts(out_ptr, cur_len as usize).to_vec()
                        } else {
                            Vec::new()
                        };
                        let _ = contig.Unlock();
                        if bytes.is_empty() {
                            return Ok(None);
                        }
                        return Ok(Some(bytes));
                    } else {
                        return Ok(None);
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE && attempt == 0 => {
                    if let Ok(new_type) = transform.GetOutputAvailableType(0, 0) {
                        let _ = transform.SetOutputType(0, &new_type, 0);
                    }
                    continue;
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) => {
                    return Err(EncoderError::MediaFoundation(format!(
                        "ProcessOutput(dwFlags={:#x}, cbSize={}, provides={}, status={:#x}): {e}",
                        out_info.dwFlags, out_info.cbSize, mft_provides_samples, status
                    )));
                }
            }
        }
        Ok(None)
    }

    unsafe fn drain_async_events(
        inner: &mut MftEncoderInner,
        max_wait: Duration,
        stop_on_need_input: bool,
        stop_on_output: bool,
    ) -> Result<(), EncoderError> {
        let Some(ref event_gen) = inner.event_gen else {
            return Ok(());
        };
        let deadline = Instant::now() + max_wait;

        loop {
            match event_gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                Ok(ev) => {
                    let ev_type = ev.GetType().unwrap_or(0);
                    match ev_type {
                        ME_TRANSFORM_NEED_INPUT => {
                            inner.need_input_count += 1;
                        }
                        ME_TRANSFORM_HAVE_OUTPUT => {
                            if let Some(bytes) = pull_output_sample(&inner.transform)? {
                                inner.in_flight = inner.in_flight.saturating_sub(1);
                                inner.pending_outputs.push_back(bytes);
                            }
                        }
                        _ => {}
                    }
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if (stop_on_need_input && inner.need_input_count > 0)
                        || (stop_on_output && !inner.pending_outputs.is_empty())
                        || Instant::now() >= deadline
                    {
                        break;
                    }
                    inner.wait_timer.sleep(Duration::from_micros(500));
                }
                Err(e) => {
                    return Err(EncoderError::MediaFoundation(format!("GetEvent: {e}")));
                }
            }
        }
        Ok(())
    }

    fn normalize_queued_output(
        inner: &mut MftEncoderInner,
        codec: HostVideoCodec,
        raw: Vec<u8>,
    ) -> Option<Vec<u8>> {
        normalize_encoded_frame_with_headers(
            codec,
            &mut inner.cached_param_sets,
            &mut inner.pending_header_prefix,
            raw,
        )
    }

    unsafe fn submit_and_drain_sample(
        inner: &mut MftEncoderInner,
        config: &EncoderConfig,
        sample: &IMFSample,
    ) -> Result<Vec<Vec<u8>>, EncoderError> {
        if inner.event_gen.is_some() {
            // Async MFT path with bounded in-flight depth (<= MAX_ASYNC_MFT_IN_FLIGHT = 2):
            // 1. Drain any already-ready events first without waiting.
            drain_async_events(inner, Duration::ZERO, false, false)?;

            // 2. If pipeline is full or MFT hasn't requested input yet, wait briefly (<= 12ms)
            //    for output/need-input rather than stalling 50ms or piling up 4..6 frames inside MFT.
            if inner.in_flight >= MAX_ASYNC_MFT_IN_FLIGHT {
                drain_async_events(inner, Duration::from_millis(12), false, true)?;
            }
            if inner.need_input_count == 0 {
                drain_async_events(inner, Duration::from_millis(12), true, false)?;
            }

            // 3. Feed input sample only if MFT requested input and pipeline has headroom.
            if inner.need_input_count > 0 && inner.in_flight < MAX_ASYNC_MFT_IN_FLIGHT {
                inner.need_input_count -= 1;
                inner
                    .transform
                    .ProcessInput(0, sample, 0)
                    .map_err(|e| EncoderError::MediaFoundation(format!("ProcessInput: {e}")))?;
                inner.in_flight += 1;
            }

            // 4. Drain ALL ready outputs (waiting briefly <= 12ms if none ready yet).
            if inner.pending_outputs.is_empty() && inner.in_flight > 0 {
                drain_async_events(inner, Duration::from_millis(12), false, true)?;
            } else {
                drain_async_events(inner, Duration::ZERO, false, false)?;
            }
        } else {
            // Sync MFT path:
            if let Err(e) = inner.transform.ProcessInput(0, sample, 0) {
                if e.code() == MF_E_NOTACCEPTING {
                    if let Some(bytes) = pull_output_sample(&inner.transform)? {
                        inner.in_flight = inner.in_flight.saturating_sub(1);
                        inner.pending_outputs.push_back(bytes);
                    }
                    inner.transform.ProcessInput(0, sample, 0).map_err(|e2| {
                        EncoderError::MediaFoundation(format!("ProcessInput(retry): {e2}"))
                    })?;
                    inner.in_flight += 1;
                } else {
                    return Err(EncoderError::MediaFoundation(format!("ProcessInput: {e}")));
                }
            } else {
                inner.in_flight += 1;
            }
            while let Some(bytes) = pull_output_sample(&inner.transform)? {
                inner.in_flight = inner.in_flight.saturating_sub(1);
                inner.pending_outputs.push_back(bytes);
            }
        }

        let mut results = Vec::new();
        while let Some(raw) = inner.pending_outputs.pop_front() {
            if let Some(norm) = normalize_queued_output(inner, config.codec, raw) {
                results.push(norm);
            }
        }
        Ok(results)
    }

    pub fn encode_nv12_all_samples(
        inner: &mut MftEncoderInner,
        config: &EncoderConfig,
        nv12: &[u8],
        sample_time_100ns: i64,
    ) -> Result<Vec<Vec<u8>>, EncoderError> {
        unsafe {
            let sample = build_input_sample(config, nv12, sample_time_100ns)?;
            submit_and_drain_sample(inner, config, &sample)
        }
    }

    pub fn encode_d3d11_nv12_all_samples(
        inner: &mut MftEncoderInner,
        config: &EncoderConfig,
        nv12_tex: &ID3D11Texture2D,
        sample_time_100ns: i64,
    ) -> Result<Vec<Vec<u8>>, EncoderError> {
        unsafe {
            let sample = build_d3d11_input_sample(config, nv12_tex, sample_time_100ns)?;
            submit_and_drain_sample(inner, config, &sample)
        }
    }

    pub fn drain_ready_mft_outputs(
        inner: &mut MftEncoderInner,
        config: &EncoderConfig,
        max_wait: Duration,
    ) -> Result<Vec<Vec<u8>>, EncoderError> {
        unsafe {
            if inner.event_gen.is_some() {
                drain_async_events(inner, max_wait, false, true)?;
            } else {
                while let Some(bytes) = pull_output_sample(&inner.transform)? {
                    inner.in_flight = inner.in_flight.saturating_sub(1);
                    inner.pending_outputs.push_back(bytes);
                }
            }
            let mut results = Vec::new();
            while let Some(raw) = inner.pending_outputs.pop_front() {
                if let Some(norm) = normalize_queued_output(inner, config.codec, raw) {
                    results.push(norm);
                }
            }
            Ok(results)
        }
    }

    pub fn encode_nv12_sample(
        inner: &mut MftEncoderInner,
        config: &EncoderConfig,
        nv12: &[u8],
        sample_time_100ns: i64,
    ) -> Result<Option<Vec<u8>>, EncoderError> {
        let mut all = encode_nv12_all_samples(inner, config, nv12, sample_time_100ns)?;
        if all.is_empty() {
            Ok(None)
        } else {
            // Return the first normalized frame; stash any extras back at the front.
            let first = all.remove(0);
            for extra in all.into_iter().rev() {
                inner.pending_outputs.push_front(extra);
            }
            Ok(Some(first))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list_annex_b_nal_types(data: &[u8], codec: HostVideoCodec) -> Vec<u8> {
        let mut out = Vec::new();
        let len = data.len();
        let mut i = 0usize;
        while i + 3 < len {
            let sc_len = if data[i] == 0 && data[i + 1] == 0 {
                if data[i + 2] == 1 {
                    3
                } else if i + 4 < len && data[i + 2] == 0 && data[i + 3] == 1 {
                    4
                } else {
                    0
                }
            } else {
                0
            };
            if sc_len > 0 {
                let nal_pos = i + sc_len;
                if let Some(&hdr) = data.get(nal_pos) {
                    let t = match codec {
                        HostVideoCodec::Hevc => (hdr & 0x7E) >> 1,
                        HostVideoCodec::H264 => hdr & 0x1F,
                    };
                    out.push(t);
                }
                i = nal_pos + 1;
            } else {
                i += 1;
            }
        }
        out
    }

    #[test]
    fn gpu_truth_disables_av1_on_non_av1_generations() {
        let rx = evaluate_gpu_encoder_truth("AMD Radeon RX 6800", vec![]);
        assert!(rx.hevc_8bit);
        assert!(rx.hevc_10bit_hdr);
        assert!(!rx.hevc_444);
        assert!(!rx.av1_encode);
        assert_eq!(rx.server_codec_mode_support & CODEC_MODE_AV1_MAIN8, 0);
        assert_ne!(rx.server_codec_mode_support & CODEC_MODE_HEVC, 0);

        let rtx = evaluate_gpu_encoder_truth("NVIDIA GeForce RTX 3070", vec![]);
        assert!(rtx.hevc_8bit);
        assert!(rtx.hevc_10bit_hdr);
        assert!(!rtx.av1_encode);
        assert_eq!(rtx.server_codec_mode_support & CODEC_MODE_AV1_MAIN8, 0);

        // Even on RTX 4090, AV1 encode must remain disabled until an AV1 MFT encoder exists.
        let rtx40 = evaluate_gpu_encoder_truth("NVIDIA GeForce RTX 4090", vec![]);
        assert!(!rtx40.av1_encode);
        assert_eq!(rtx40.server_codec_mode_support & CODEC_MODE_AV1_MAIN8, 0);
    }

    #[test]
    fn prepends_cached_vps_sps_pps_to_bare_forced_idr_frames() {
        let vps = [0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0C, 0x01];
        let sps = [0x00, 0x00, 0x00, 0x01, 0x42, 0x01, 0x01, 0x60];
        let pps = [0x00, 0x00, 0x00, 0x01, 0x44, 0x01, 0xC1, 0x72];
        let idr = [0x00, 0x00, 0x00, 0x01, 0x26, 0x01, 0xAA, 0xBB];
        let p_frame = [0x00, 0x00, 0x00, 0x01, 0x02, 0x01, 0xCC, 0xDD];

        let mut cached = None;
        let mut pending = Vec::new();

        // 1. First IDR with AUD + VPS + SPS + PPS + IDR -> caches headers and starts with VPS
        let mut frame0 = vec![0x00, 0x00, 0x00, 0x01, 0x46, 0x01, 0x10]; // AUD
        frame0.extend_from_slice(&vps);
        frame0.extend_from_slice(&sps);
        frame0.extend_from_slice(&pps);
        frame0.extend_from_slice(&idr);
        let norm0 = normalize_encoded_frame_with_headers(
            HostVideoCodec::Hevc,
            &mut cached,
            &mut pending,
            frame0,
        )
        .unwrap();
        assert!(cached.is_some());
        assert_eq!(list_annex_b_nal_types(&norm0, HostVideoCodec::Hevc), vec![32, 33, 34, 19]);

        // 2. Normal P-frame passes through untouched
        let norm_p = normalize_encoded_frame_with_headers(
            HostVideoCodec::Hevc,
            &mut cached,
            &mut pending,
            p_frame.to_vec(),
        )
        .unwrap();
        assert_eq!(list_annex_b_nal_types(&norm_p, HostVideoCodec::Hevc), vec![1]);

        // 3. Forced IDR emitted WITHOUT VPS/SPS/PPS (common on AMF/NVENC) -> gets VPS+SPS+PPS prepended!
        let norm_idr = normalize_encoded_frame_with_headers(
            HostVideoCodec::Hevc,
            &mut cached,
            &mut pending,
            idr.to_vec(),
        )
        .unwrap();
        assert_eq!(
            list_annex_b_nal_types(&norm_idr, HostVideoCodec::Hevc),
            vec![32, 33, 34, 19]
        );

        // 4. H.264 header-only sample followed by bare IDR slice merges cleanly into SPS+PPS+IDR
        let mut h264_cached = None;
        let mut h264_pending = Vec::new();
        let mut sps_pps = vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1E];
        sps_pps.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x68, 0xCE, 0x38, 0x80]);
        assert!(normalize_encoded_frame_with_headers(
            HostVideoCodec::H264,
            &mut h264_cached,
            &mut h264_pending,
            sps_pps,
        )
        .is_none());
        let h264_idr = vec![0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84];
        let merged = normalize_encoded_frame_with_headers(
            HostVideoCodec::H264,
            &mut h264_cached,
            &mut h264_pending,
            h264_idr,
        )
        .unwrap();
        assert_eq!(list_annex_b_nal_types(&merged, HostVideoCodec::H264), vec![7, 8, 5]);
    }

    #[test]
    fn strips_cbr_filler_data_nalus_from_hevc_and_h264_frames() {
        let mut cached = None;
        let mut pending = Vec::new();

        // HEVC P-frame with 4 KB of CBR Filler Data (NAL type 38 -> 0x4C, 0x01)
        let mut hevc_p = vec![0x00, 0x00, 0x00, 0x01, 0x02, 0x01, 0xAA, 0xBB];
        hevc_p.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x4C, 0x01]);
        hevc_p.extend(std::iter::repeat_n(0xFFu8, 4096));
        let cleaned_hevc = normalize_encoded_frame_with_headers(
            HostVideoCodec::Hevc,
            &mut cached,
            &mut pending,
            hevc_p,
        )
        .unwrap();
        assert_eq!(
            list_annex_b_nal_types(&cleaned_hevc, HostVideoCodec::Hevc),
            vec![1]
        );
        assert_eq!(cleaned_hevc.len(), 8);

        // H.264 IDR with SPS+PPS+IDR + 4 KB Filler Data (NAL type 12 -> 0x0C)
        let mut h264_idr = vec![
            0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1E, 0x00, 0x00, 0x00, 0x01, 0x68, 0xCE,
            0x38, 0x80, 0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84,
        ];
        h264_idr.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x0C]);
        h264_idr.extend(std::iter::repeat_n(0xFFu8, 4096));
        let cleaned_h264 = normalize_encoded_frame_with_headers(
            HostVideoCodec::H264,
            &mut cached,
            &mut pending,
            h264_idr,
        )
        .unwrap();
        assert_eq!(
            list_annex_b_nal_types(&cleaned_h264, HostVideoCodec::H264),
            vec![7, 8, 5]
        );
        assert_eq!(cleaned_h264.len(), 23);
    }

    #[test]
    fn bgra_to_nv12_scaled_handles_exact_downscale_and_upscale() {
        let src_w = 16usize;
        let src_h = 16usize;
        let mut bgra = vec![0u8; src_w * src_h * 4];
        for px in bgra.chunks_exact_mut(4) {
            px[0] = 200; // B
            px[1] = 120; // G
            px[2] = 60; // R
            px[3] = 255; // A
        }

        let exact = bgra_to_nv12_scaled(&bgra, 16, 16, 16, 16);
        assert_eq!(exact.len(), 16 * 16 * 3 / 2);
        assert!(exact[0] >= 16 && exact[0] <= 235);

        let down = bgra_to_nv12_scaled(&bgra, 16, 16, 8, 8);
        assert_eq!(down.len(), 8 * 8 * 3 / 2);
        assert_eq!(down[0], exact[0]);

        let up = bgra_to_nv12_scaled(&bgra, 16, 16, 32, 24);
        assert_eq!(up.len(), 32 * 24 * 3 / 2);
        assert_eq!(up[0], exact[0]);
    }

    #[test]
    fn bt709_limited_and_full_range_color_matrix_invariants_hold() {
        let mut scratch = Nv12ScalerScratch::new();
        let mut nv12_lim = Vec::new();
        let mut nv12_full = Vec::new();

        // Helper: 4x4 uniform BGRA patch -> returns (Y, U, V)
        let eval = |r: u8, g: u8, b: u8, full: bool, sc: &mut Nv12ScalerScratch, out: &mut Vec<u8>| -> (u8, u8, u8) {
            let mut bgra = vec![0u8; 4 * 4 * 4];
            for px in bgra.chunks_exact_mut(4) {
                px[0] = b;
                px[1] = g;
                px[2] = r;
                px[3] = 255;
            }
            sc.convert_into_with_range(&bgra, 4, 4, 4, 4, full, out);
            (out[0], out[16], out[17])
        };

        // Pure black (0, 0, 0)
        assert_eq!(eval(0, 0, 0, false, &mut scratch, &mut nv12_lim), (16, 128, 128));
        assert_eq!(eval(0, 0, 0, true, &mut scratch, &mut nv12_full), (0, 128, 128));

        // Pure white (255, 255, 255)
        assert_eq!(eval(255, 255, 255, false, &mut scratch, &mut nv12_lim), (235, 128, 128));
        assert_eq!(eval(255, 255, 255, true, &mut scratch, &mut nv12_full), (255, 128, 128));

        // Primary Red (255, 0, 0): BT.709 Limited Y≈63, U≈102, V≈240; Full Y≈54, U≈99, V≈255
        let (yr_l, ur_l, vr_l) = eval(255, 0, 0, false, &mut scratch, &mut nv12_lim);
        assert!((yr_l as i32 - 63).abs() <= 1, "Limited red Y={yr_l}");
        assert!((ur_l as i32 - 102).abs() <= 1, "Limited red U={ur_l}");
        assert!((vr_l as i32 - 240).abs() <= 1, "Limited red V={vr_l}");

        let (yr_f, ur_f, vr_f) = eval(255, 0, 0, true, &mut scratch, &mut nv12_full);
        assert!((yr_f as i32 - 54).abs() <= 1, "Full red Y={yr_f}");
        assert!((ur_f as i32 - 99).abs() <= 1, "Full red U={ur_f}");
        assert!((vr_f as i32 - 255).abs() <= 1, "Full red V={vr_f}");

        // Primary Green (0, 255, 0): BT.709 Limited Y≈173, U≈42, V≈26; Full Y≈182, U≈30, V≈12
        let (yg_l, ug_l, vg_l) = eval(0, 255, 0, false, &mut scratch, &mut nv12_lim);
        assert!((yg_l as i32 - 173).abs() <= 1, "Limited green Y={yg_l}");
        assert!((ug_l as i32 - 42).abs() <= 1, "Limited green U={ug_l}");
        assert!((vg_l as i32 - 26).abs() <= 1, "Limited green V={vg_l}");

        let (yg_f, ug_f, vg_f) = eval(0, 255, 0, true, &mut scratch, &mut nv12_full);
        assert!((yg_f as i32 - 182).abs() <= 1, "Full green Y={yg_f}");
        assert!((ug_f as i32 - 30).abs() <= 1, "Full green U={ug_f}");
        assert!((vg_f as i32 - 12).abs() <= 1, "Full green V={vg_f}");

        // Primary Blue (0, 0, 255): BT.709 Limited Y≈32, U≈240, V≈118; Full Y≈18, U≈255, V≈116
        let (yb_l, ub_l, vb_l) = eval(0, 0, 255, false, &mut scratch, &mut nv12_lim);
        assert!((yb_l as i32 - 32).abs() <= 1, "Limited blue Y={yb_l}");
        assert!((ub_l as i32 - 240).abs() <= 1, "Limited blue U={ub_l}");
        assert!((vb_l as i32 - 118).abs() <= 1, "Limited blue V={vb_l}");

        let (yb_f, ub_f, vb_f) = eval(0, 0, 255, true, &mut scratch, &mut nv12_full);
        assert!((yb_f as i32 - 18).abs() <= 1, "Full blue Y={yb_f}");
        assert!((ub_f as i32 - 255).abs() <= 1, "Full blue U={ub_f}");
        assert!((vb_f as i32 - 116).abs() <= 1, "Full blue V={vb_f}");

        // Alternating 2px ClearType orange/blue grating must cancel to neutral (128, 128).
        let (gw, gh) = (16usize, 4usize);
        let mut grating = vec![0u8; gw * gh * 4];
        for y in 0..gh {
            for x in 0..gw {
                let o = (y * gw + x) * 4;
                if (x & 1) == 0 {
                    grating[o] = 0;
                    grating[o + 1] = 128;
                    grating[o + 2] = 255;
                } else {
                    grating[o] = 255;
                    grating[o + 1] = 128;
                    grating[o + 2] = 0;
                }
                grating[o + 3] = 255;
            }
        }
        for full in [false, true] {
            let mut out = Vec::new();
            scratch.convert_into_with_range(&grating, gw, gh, gw, gh, full, &mut out);
            let uv = &out[gw * gh..];
            for cx in 1..(gw / 2 - 1) {
                assert!(
                    uv[cx * 2].abs_diff(128) <= 1 && uv[cx * 2 + 1].abs_diff(128) <= 1,
                    "CPU 4x2 ClearType grating (full={full}, cx={cx}) expected neutral (128,128), got ({},{})",
                    uv[cx * 2],
                    uv[cx * 2 + 1]
                );
            }
        }
    }

    #[test]
    fn live_windows_mft_hardware_encoder_enumeration_succeeds() {
        let mfts = enumerate_hardware_encoders().unwrap();
        let caps = probe_host_encoder_capabilities();
        assert!(!caps.adapter_name.is_empty());
        assert!(!caps.notes.is_empty());
        // Verify on RX 6000 series hosts that AV1 encode is truthfully off
        if caps.adapter_name.to_ascii_lowercase().contains("rx 6") {
            assert!(!caps.av1_encode);
            assert!(caps.hevc_8bit);
        }
        // On a hardware GPU with Windows 11 drivers, MFT hardware encoder list should be non-empty
        assert!(
            !mfts.is_empty(),
            "expected at least one Windows Media Foundation hardware video encoder (AMF/NVENC/QSV)"
        );
    }

    #[test]
    fn live_windows_mft_encodes_real_nv12_frame_to_annex_b() {
        let mfts = enumerate_hardware_encoders().unwrap_or_default();
        if mfts.is_empty() {
            eprintln!("Skipping live MFT encode test on GPU-less runner (no hardware MFTs)");
            return;
        }

        let width = 1280usize;
        let height = 720usize;
        let y_len = width * height;
        let uv_len = (width / 2) * (height / 2) * 2;

        for codec in [HostVideoCodec::Hevc, HostVideoCodec::H264] {
            let has_codec_hw = mfts.iter().any(|m| m.codec == codec);
            if !has_codec_hw {
                eprintln!("Skipping {codec:?}: not listed in hardware MFTs");
                continue;
            }

            let cfg = EncoderConfig {
                codec,
                width: width as u32,
                height: height as u32,
                fps: 60,
                bitrate_kbps: 8_000,
                hdr_10bit: false,
                color_range_full: false,
                max_ref_frames: 1,
            };
            let mut enc = MftHardwareEncoder::open(cfg)
                .unwrap_or_else(|e| panic!("MftHardwareEncoder::open({codec:?}) failed: {e}"));
            eprintln!(
                "[LIVE MFT {codec:?}] opened '{}' (async={})",
                enc.friendly_name(),
                enc.is_async()
            );
            let _ = enc.request_keyframe();

            let mut encoded_frames: Vec<Vec<u8>> = Vec::new();
            for frame_idx in 0..15u32 {
                let mut nv12 = vec![0u8; y_len + uv_len];
                // Synthetic moving gradient pattern so encoder produces real non-trivial compressed bits
                for y in 0..height {
                    let row = y * width;
                    let base = ((y + frame_idx as usize * 7) % 200 + 20) as u8;
                    for x in 0..width {
                        nv12[row + x] = base.wrapping_add(((x / 8) % 32) as u8).clamp(16, 235);
                    }
                }
                nv12[y_len..].fill(128);

                let pts = (frame_idx as i64) * (10_000_000 / 60);
                if let Some(bytes) = enc
                    .encode_nv12(&nv12, pts)
                    .unwrap_or_else(|e| panic!("encode_nv12({codec:?}, frame={frame_idx}) failed: {e}"))
                {
                    if !bytes.is_empty() {
                        encoded_frames.push(bytes);
                    }
                }
            }

            assert!(
                !encoded_frames.is_empty(),
                "expected {codec:?} MFT '{}' (async={}) to emit at least one encoded frame",
                enc.friendly_name(),
                enc.is_async()
            );

            let first = &encoded_frames[0];
            let first_nals = list_annex_b_nal_types(first, codec);
            assert!(
                !first_nals.is_empty(),
                "{codec:?} MFT '{}' output ({} bytes) missing Annex-B start code",
                enc.friendly_name(),
                first.len()
            );
            assert!(
                crate::stream::annex_b_is_idr_for_codec(first, codec),
                "expected first frame from '{}' to be an IDR keyframe; NALs={first_nals:?}",
                enc.friendly_name()
            );
            let second_nals = encoded_frames
                .get(1)
                .map(|f| list_annex_b_nal_types(f, codec))
                .unwrap_or_default();
            if let Some(second) = encoded_frames.get(1) {
                assert!(
                    !crate::stream::annex_b_is_idr_for_codec(second, codec),
                    "expected second frame from '{}' to be a P-frame; NALs={second_nals:?}",
                    enc.friendly_name()
                );
            }
            eprintln!(
                "[LIVE MFT {codec:?}] '{}' (async={}): emitted {} frames, frame0={} bytes (NALs={first_nals:?}), frame1={} bytes (NALs={second_nals:?})",
                enc.friendly_name(),
                enc.is_async(),
                encoded_frames.len(),
                first.len(),
                encoded_frames.get(1).map(|f| f.len()).unwrap_or(0),
            );
        }
    }
}
