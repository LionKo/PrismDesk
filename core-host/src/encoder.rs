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

    let is_rtx_30_series = lower.contains("rtx 30") || lower.contains("3060") || lower.contains("3070") || lower.contains("3080") || lower.contains("3090");
    let is_rx_6000_series = lower.contains("rx 6") || lower.contains("6700") || lower.contains("6800") || lower.contains("6900") || lower.contains("6600");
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

    for y in 0..height {
        for x in 0..width {
            let idx = (y * width + x) * 4;
            if idx + 2 >= bgra.len() {
                continue;
            }
            let b = bgra[idx] as i32;
            let g = bgra[idx + 1] as i32;
            let r = bgra[idx + 2] as i32;
            let luma = ((47 * r + 157 * g + 16 * b + 128) >> 8) + 16;
            nv12[y * width + x] = luma.clamp(16, 235) as u8;

            if (y % 2 == 0) && (x % 2 == 0) && (y / 2) * 2 + 1 < height && (x / 2) * 2 + 1 < width
            {
                let u = ((-26 * r - 87 * g + 112 * b + 128) >> 8) + 128;
                let v = ((112 * r - 102 * g - 10 * b + 128) >> 8) + 128;
                let uv_idx = y_plane_len + (y / 2) * width + x;
                if uv_idx + 1 < nv12.len() {
                    nv12[uv_idx] = u.clamp(16, 240) as u8;
                    nv12[uv_idx + 1] = v.clamp(16, 240) as u8;
                }
            }
        }
    }
    nv12
}

/// Live Windows Media Foundation Hardware Video Encoder session (`IMFTransform`).
pub struct MftHardwareEncoder {
    config: EncoderConfig,
    friendly_name: String,
    #[cfg(windows)]
    transform: windows::Win32::Media::MediaFoundation::IMFTransform,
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

    /// Requests an immediate on-demand IDR keyframe on the next encoded frame using
    /// `ICodecAPI::SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT(1))`.
    /// Gracefully returns `Ok(false)` if this MFT does not expose `ICodecAPI`.
    pub fn request_keyframe(&mut self) -> Result<bool, EncoderError> {
        #[cfg(windows)]
        {
            Ok(windows_impl::request_mft_keyframe(&self.transform))
        }
        #[cfg(not(windows))]
        {
            Ok(false)
        }
    }

    /// Feeds one NV12 frame into the hardware `IMFTransform` and returns encoded Annex-B NAL bytes if available.
    pub fn encode_nv12(
        &mut self,
        nv12: &[u8],
        sample_time_100ns: i64,
    ) -> Result<Option<Vec<u8>>, EncoderError> {
        #[cfg(windows)]
        {
            windows_impl::encode_nv12_sample(&self.transform, &self.config, nv12, sample_time_100ns)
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
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::sync::Once;
    use windows::core::Interface;
    use windows::Win32::Media::MediaFoundation::{
        CODECAPI_AVEncVideoForceKeyFrame, ICodecAPI, IMFActivate, IMFMediaType, IMFSample,
        IMFTransform, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video,
        MFStartup, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
        MF_E_TRANSFORM_NEED_MORE_INPUT, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
        MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MFT_CATEGORY_VIDEO_ENCODER,
        MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_FRIENDLY_NAME_Attribute,
        MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_REGISTER_TYPE_INFO,
        MFSTARTUP_LITE, MF_VERSION,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
    use windows::Win32::System::Variant::VARIANT;

    static MF_INIT: Once = Once::new();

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
        "Unknown Hardware Video Encoder MFT".to_string()
    }

    unsafe fn enum_codec_activates(
        codec: HostVideoCodec,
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
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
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

    pub fn enumerate_hardware_encoders_live() -> Result<Vec<HardwareMftInfo>, EncoderError> {
        unsafe {
            let mut out = Vec::new();
            for codec in [HostVideoCodec::Hevc, HostVideoCodec::H264] {
                if let Ok(activates) = enum_codec_activates(codec) {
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

    pub fn open_mft_encoder(config: EncoderConfig) -> Result<MftHardwareEncoder, EncoderError> {
        unsafe {
            let mut activates = enum_codec_activates(config.codec)?;
            let (friendly_name, activate) = activates
                .drain(..)
                .next()
                .ok_or(EncoderError::NoHardwareEncoder)?;
            let transform: IMFTransform = activate
                .ActivateObject()
                .map_err(|e| EncoderError::MediaFoundation(format!("ActivateObject: {e}")))?;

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
                .SetUINT32(&MF_MT_AVG_BITRATE, config.bitrate_kbps.saturating_mul(1000))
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

            transform
                .SetOutputType(0, &out_type, 0)
                .map_err(|e| EncoderError::MediaFoundation(format!("SetOutputType: {e}")))?;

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

            transform
                .SetInputType(0, &in_type, 0)
                .map_err(|e| EncoderError::MediaFoundation(format!("SetInputType: {e}")))?;

            let _ = transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

            Ok(MftHardwareEncoder {
                config,
                friendly_name,
                transform,
            })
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

    pub fn encode_nv12_sample(
        transform: &IMFTransform,
        config: &EncoderConfig,
        nv12: &[u8],
        sample_time_100ns: i64,
    ) -> Result<Option<Vec<u8>>, EncoderError> {
        unsafe {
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

            transform
                .ProcessInput(0, &sample, 0)
                .map_err(|e| EncoderError::MediaFoundation(format!("ProcessInput: {e}")))?;

            let out_info = transform
                .GetOutputStreamInfo(0)
                .map_err(|e| EncoderError::MediaFoundation(format!("GetOutputStreamInfo: {e}")))?;
            let out_sample = MFCreateSample()
                .map_err(|e| EncoderError::MediaFoundation(format!("MFCreateSample out: {e}")))?;
            let alloc_size = out_info.cbSize.max(512 * 1024);
            let out_buf = MFCreateMemoryBuffer(alloc_size)
                .map_err(|e| EncoderError::MediaFoundation(format!("MFCreateMemoryBuffer out: {e}")))?;
            out_sample
                .AddBuffer(&out_buf)
                .map_err(|e| EncoderError::MediaFoundation(format!("AddBuffer out: {e}")))?;

            let mut out_data = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(Some(out_sample)),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let result = transform.ProcessOutput(0, &mut out_data, &mut status);
            let taken_sample = std::mem::ManuallyDrop::into_inner(out_data[0].pSample.clone());
            let _ = std::mem::ManuallyDrop::into_inner(out_data[0].pEvents.clone());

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
                        let bytes = std::slice::from_raw_parts(out_ptr, cur_len as usize).to_vec();
                        let _ = contig.Unlock();
                        Ok(Some(bytes))
                    } else {
                        Ok(None)
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(None),
                Err(e) => Err(EncoderError::MediaFoundation(format!("ProcessOutput: {e}"))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
