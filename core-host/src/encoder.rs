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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderConfig {
    pub codec: HostVideoCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub hdr_10bit: bool,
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
    let av1_encode = is_av1_hw_gen && !is_rtx_30_series && !is_rx_6000_series;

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
    } else if av1_encode {
        "Hardware H.264 / HEVC / AV1 encoding supported via Windows Media Foundation MFT"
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

    evaluate_gpu_encoder_truth(&primary_adapter, mft_encoders)
}

/// Converts BGRA8 captured desktop frame to NV12 (BT.709 limited-range fast path) for MFT input.
pub fn bgra_to_nv12(bgra: &[u8], width: usize, height: usize) -> Vec<u8> {
    let y_plane_len = width * height;
    let uv_plane_len = (width / 2) * (height / 2) * 2;
    let mut nv12 = vec![0u8; y_plane_len + uv_plane_len];
    let uv_stride = (width / 2) * 2;

    for y in 0..height {
        let src_row_off = y * width * 4;
        let dst_y_off = y * width;
        let write_uv_row = (y & 1) == 0 && (y + 1) < height;
        let dst_uv_off = y_plane_len + (y / 2) * uv_stride;

        for x in 0..width {
            let idx = src_row_off + x * 4;
            if idx + 2 >= bgra.len() {
                continue;
            }
            let b = bgra[idx] as i32;
            let g = bgra[idx + 1] as i32;
            let r = bgra[idx + 2] as i32;
            let luma = ((47 * r + 157 * g + 16 * b + 128) >> 8) + 16;
            nv12[dst_y_off + x] = luma.clamp(16, 235) as u8;

            if write_uv_row && (x & 1) == 0 && (x + 1) < width {
                let u = ((-26 * r - 87 * g + 112 * b + 128) >> 8) + 128;
                let v = ((112 * r - 102 * g - 10 * b + 128) >> 8) + 128;
                let uv_idx = dst_uv_off + x;
                if uv_idx + 1 < nv12.len() {
                    nv12[uv_idx] = u.clamp(16, 240) as u8;
                    nv12[uv_idx + 1] = v.clamp(16, 240) as u8;
                }
            }
        }
    }
    nv12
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
    if dst_w == 0 || dst_h == 0 {
        return Vec::new();
    }
    if src_w == dst_w && src_h == dst_h {
        return bgra_to_nv12(bgra, dst_w, dst_h);
    }

    let y_plane_len = dst_w * dst_h;
    let uv_stride = (dst_w / 2) * 2;
    let uv_plane_len = uv_stride * (dst_h / 2);
    let mut nv12 = vec![0u8; y_plane_len + uv_plane_len];

    if src_w == 0 || src_h == 0 || bgra.len() < 4 {
        nv12[..y_plane_len].fill(16);
        nv12[y_plane_len..].fill(128);
        return nv12;
    }

    let x_map: Vec<usize> = (0..dst_w)
        .map(|dx| ((dx * src_w) / dst_w).min(src_w - 1) * 4)
        .collect();

    for dy in 0..dst_h {
        let sy = ((dy * src_h) / dst_h).min(src_h - 1);
        let src_row_off = sy * src_w * 4;
        let dst_y_off = dy * dst_w;
        let write_uv_row = (dy & 1) == 0 && (dy + 1) < dst_h;
        let dst_uv_off = y_plane_len + (dy / 2) * uv_stride;

        for (dx, &sx_off) in x_map.iter().enumerate() {
            let idx = src_row_off + sx_off;
            if idx + 2 >= bgra.len() {
                continue;
            }
            let b = bgra[idx] as i32;
            let g = bgra[idx + 1] as i32;
            let r = bgra[idx + 2] as i32;
            let luma = ((47 * r + 157 * g + 16 * b + 128) >> 8) + 16;
            nv12[dst_y_off + dx] = luma.clamp(16, 235) as u8;

            if write_uv_row && (dx & 1) == 0 && (dx + 1) < dst_w {
                let u = ((-26 * r - 87 * g + 112 * b + 128) >> 8) + 128;
                let v = ((112 * r - 102 * g - 10 * b + 128) >> 8) + 128;
                let uv_idx = dst_uv_off + dx;
                if uv_idx + 1 < nv12.len() {
                    nv12[uv_idx] = u.clamp(16, 240) as u8;
                    nv12[uv_idx + 1] = v.clamp(16, 240) as u8;
                }
            }
        }
    }

    nv12
}

/// Live Windows Media Foundation Video Encoder session (`IMFTransform`, supporting both Async
/// hardware MFTs such as AMD AMF / NVIDIA NVENC / Intel QSV and synchronous fallback MFTs).
pub struct MftHardwareEncoder {
    config: EncoderConfig,
    friendly_name: String,
    #[cfg(windows)]
    inner: windows_impl::MftEncoderInner,
}

impl MftHardwareEncoder {
    pub fn open(config: EncoderConfig) -> Result<Self, EncoderError> {
        #[cfg(windows)]
        {
            windows_impl::open_mft_encoder(config)
        }
        #[cfg(not(windows))]
        {
            let _ = config;
            Err(EncoderError::NoHardwareEncoder)
        }
    }

    pub fn friendly_name(&self) -> &str {
        &self.friendly_name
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
    use windows::Win32::Media::MediaFoundation::{
        CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode,
        CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
        CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, ICodecAPI, IMFActivate,
        IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFTransform, METransformHaveOutput,
        METransformNeedInput, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
        MFMediaType_Video, MFStartup, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_HEVC,
        MFVideoFormat_NV12, MF_EVENT_FLAG_NO_WAIT, MF_E_NOTACCEPTING, MF_E_NO_EVENTS_AVAILABLE,
        MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY,
        MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
        MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
        MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MFT_CATEGORY_VIDEO_ENCODER,
        MFT_ENUM_FLAG, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE,
        MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_FRIENDLY_NAME_Attribute,
        MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
        MFT_MESSAGE_NOTIFY_END_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
        MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
        MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFSTARTUP_LITE, MF_VERSION,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
    use windows::Win32::System::Variant::VARIANT;

    const ME_TRANSFORM_NEED_INPUT: u32 = METransformNeedInput.0 as u32;
    const ME_TRANSFORM_HAVE_OUTPUT: u32 = METransformHaveOutput.0 as u32;
    const MFT_OUTPUT_STREAM_PROVIDES_SAMPLES_FLAG: u32 = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32;
    const MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES_FLAG: u32 =
        MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32;

    static MF_INIT: Once = Once::new();

    pub struct MftEncoderInner {
        pub transform: IMFTransform,
        pub event_gen: Option<IMFMediaEventGenerator>,
        pub need_input_count: usize,
        pub pending_outputs: VecDeque<Vec<u8>>,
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
        if with_profile {
            let profile = match config.codec {
                HostVideoCodec::H264 => 77u32, // eAVEncH264VProfile_Main
                HostVideoCodec::Hevc => {
                    if config.hdr_10bit {
                        2u32 // eAVEncH265VProfile_Main_420_10
                    } else {
                        1u32 // eAVEncH265VProfile_Main_420_8
                    }
                }
            };
            let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, profile);
        }
        Ok(out_type)
    }

    unsafe fn configure_input_nv12_type(
        transform: &IMFTransform,
        config: &EncoderConfig,
    ) -> Result<(), EncoderError> {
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

        transform
            .SetInputType(0, &in_type, 0)
            .map_err(|e| EncoderError::MediaFoundation(format!("SetInputType(NV12): {e}")))?;
        Ok(())
    }

    unsafe fn try_activate_and_configure(
        activate: &IMFActivate,
        config: &EncoderConfig,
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

        // Best-effort low-latency codec tuning via ICodecAPI (never fail if unsupported).
        if let Ok(codec_api) = transform.cast::<ICodecAPI>() {
            let low_lat = VARIANT::from(true);
            let _ = codec_api.SetValue(&CODECAPI_AVLowLatencyMode, &low_lat);
            let rc_cbr = VARIANT::from(0u32); // eAVEncCommonRateControlMode_CBR
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &rc_cbr);
            let bitrate = VARIANT::from(config.bitrate_kbps.saturating_mul(1000).max(500_000));
            let _ = codec_api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &bitrate);
            let gop = VARIANT::from(config.fps.max(1).saturating_mul(2));
            let _ = codec_api.SetValue(&CODECAPI_AVEncMPVGOPSize, &gop);
            let b_frames = VARIANT::from(0u32);
            let _ = codec_api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &b_frames);
        }

        // Output type MUST be set BEFORE input type on video encoder MFTs.
        let out_type_with_profile = build_output_media_type(config, true)?;
        if let Err(_e) = transform.SetOutputType(0, &out_type_with_profile, 0) {
            let out_type_plain = build_output_media_type(config, false)?;
            transform
                .SetOutputType(0, &out_type_plain, 0)
                .map_err(|e| EncoderError::MediaFoundation(format!("SetOutputType: {e}")))?;
        }

        configure_input_nv12_type(&transform, config)?;

        let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
        let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

        Ok(MftEncoderInner {
            transform,
            event_gen,
            need_input_count: 0,
            pending_outputs: VecDeque::new(),
        })
    }

    pub fn open_mft_encoder(config: EncoderConfig) -> Result<MftHardwareEncoder, EncoderError> {
        unsafe {
            let activates = enum_codec_activates(config.codec)?;
            if activates.is_empty() {
                return Err(EncoderError::NoHardwareEncoder);
            }

            let mut last_err: Option<EncoderError> = None;
            for (friendly_name, activate, _is_hw) in activates {
                match try_activate_and_configure(&activate, &config) {
                    Ok(inner) => {
                        return Ok(MftHardwareEncoder {
                            config,
                            friendly_name,
                            inner,
                        });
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
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => {
                    return Err(EncoderError::MediaFoundation(format!("GetEvent: {e}")));
                }
            }
        }
        Ok(())
    }

    pub fn encode_nv12_sample(
        inner: &mut MftEncoderInner,
        config: &EncoderConfig,
        nv12: &[u8],
        sample_time_100ns: i64,
    ) -> Result<Option<Vec<u8>>, EncoderError> {
        unsafe {
            let sample = build_input_sample(config, nv12, sample_time_100ns)?;

            if inner.event_gen.is_some() {
                // Async MFT path:
                // 1. Wait/poll for METransformNeedInput while draining any pending METransformHaveOutput.
                if inner.need_input_count == 0 {
                    drain_async_events(inner, Duration::from_millis(50), true, false)?;
                } else {
                    drain_async_events(inner, Duration::ZERO, false, false)?;
                }

                // 2. Feed input sample once the MFT requested input.
                if inner.need_input_count > 0 {
                    inner.need_input_count -= 1;
                    inner
                        .transform
                        .ProcessInput(0, &sample, 0)
                        .map_err(|e| EncoderError::MediaFoundation(format!("ProcessInput: {e}")))?;
                }

                // 3. Drain ready output events (briefly waiting if no output queued yet).
                if inner.pending_outputs.is_empty() {
                    drain_async_events(inner, Duration::from_millis(25), false, true)?;
                } else {
                    drain_async_events(inner, Duration::ZERO, false, false)?;
                }

                Ok(inner.pending_outputs.pop_front())
            } else {
                // Sync MFT path:
                if let Err(e) = inner.transform.ProcessInput(0, &sample, 0) {
                    if e.code() == MF_E_NOTACCEPTING {
                        if let Some(bytes) = pull_output_sample(&inner.transform)? {
                            inner.pending_outputs.push_back(bytes);
                        }
                        inner.transform.ProcessInput(0, &sample, 0).map_err(|e2| {
                            EncoderError::MediaFoundation(format!("ProcessInput(retry): {e2}"))
                        })?;
                    } else {
                        return Err(EncoderError::MediaFoundation(format!("ProcessInput: {e}")));
                    }
                }
                if let Some(bytes) = pull_output_sample(&inner.transform)? {
                    inner.pending_outputs.push_back(bytes);
                }
                Ok(inner.pending_outputs.pop_front())
            }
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
