//! Native Windows WASAPI audio renderer + bundled low-latency `core-opus` (`libopus`) decoder.
//!
//! Decodes decrypted Opus audio frames from `moonlight-common-c` directly using the statically
//! linked Xiph `libopus` decoder (with PLC support on lost frames) and submits PCM audio directly
//! to the default Windows audio render endpoint via WASAPI shared mode with low-latency buffering.

use crate::ffi::OPUS_MULTISTREAM_CONFIGURATION;
use core_opus::OpusDecoder;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(windows)]
use windows::core::{GUID, PWSTR};
#[cfg(windows)]
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_SHAREMODE_SHARED, WAVEFORMATEX,
};
#[cfg(windows)]
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, MFMediaType_Audio, MFShutdown, MFStartup, MFTEnumEx, MFT_CATEGORY_AUDIO_DECODER,
    MFT_ENUM_FLAG_ALL, MFT_ENUM_FLAG_SORTANDFILTER, MFT_FRIENDLY_NAME_Attribute,
    MFT_REGISTER_TYPE_INFO, MF_VERSION, MFSTARTUP_NOSOCKET,
};
#[cfg(windows)]
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};

// MFAudioFormat_Opus = {0000704F-0000-0010-8000-00AA00389B71}
#[cfg(windows)]
const MF_AUDIO_FORMAT_OPUS: GUID = GUID::from_u128(0x0000704F_0000_0010_8000_00AA00389B71);

#[cfg(windows)]
const WAVE_FORMAT_PCM: u16 = 1;
#[cfg(windows)]
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

/// Standard Windows WASAPI HRESULT codes indicating the active render endpoint was removed,
/// switched, or invalidated (e.g. headphone plug/unplug or default playback device change).
pub const AUDCLNT_E_DEVICE_INVALIDATED_CODE: i32 = 0x8889_0004u32 as i32;
pub const AUDCLNT_E_ENDPOINT_CREATE_FAILED_CODE: i32 = 0x8889_000Fu32 as i32;
pub const AUDCLNT_E_SERVICE_NOT_RUNNING_CODE: i32 = 0x8889_0010u32 as i32;
pub const AUDCLNT_E_RESOURCES_INVALIDATED_CODE: i32 = 0x8889_0026u32 as i32;

/// Returns `true` when a WASAPI HRESULT indicates the current audio endpoint was invalidated
/// or removed and should be reopened on the new default Windows render device.
#[inline]
pub fn is_wasapi_device_invalidated_hr(hr_code: i32) -> bool {
    matches!(
        hr_code,
        AUDCLNT_E_DEVICE_INVALIDATED_CODE
            | AUDCLNT_E_ENDPOINT_CREATE_FAILED_CODE
            | AUDCLNT_E_SERVICE_NOT_RUNNING_CODE
            | AUDCLNT_E_RESOURCES_INVALIDATED_CODE
    )
}

/// Minimum interval between WASAPI endpoint reopen attempts to avoid COM thrashing when
/// no playback device is attached.
const WASAPI_REOPEN_COOLDOWN: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioStackProbe {
    pub wasapi_ready: bool,
    pub opus_mft_available: bool,
    pub opus_decoder_name: Option<String>,
    pub default_sample_rate: u32,
    pub default_channels: u16,
    pub notes: String,
}

/// Converts interleaved signed 16-bit PCM samples to normalized IEEE 32-bit float `[-1.0, 1.0]`
/// suitable for Windows WASAPI shared-mode render buffers.
pub fn pcm_i16_to_wasapi_f32(pcm: &[i16]) -> Vec<f32> {
    pcm.iter()
        .map(|&s| (s as f32 / 32768.0).clamp(-1.0, 1.0))
        .collect()
}

/// Probes Windows WASAPI default render endpoint and Opus decoder availability.
#[cfg(windows)]
pub fn probe_audio_stack() -> AudioStackProbe {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

        let mut wasapi_ready = false;
        let mut default_sample_rate = 48_000u32;
        let mut default_channels = 2u16;
        let mut notes = Vec::new();

        if let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        {
            if let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
                if let Ok(client) = device.Activate::<IAudioClient>(CLSCTX_ALL, None) {
                    if let Ok(mix_ptr) = client.GetMixFormat() {
                        if !mix_ptr.is_null() {
                            let mix = &*mix_ptr;
                            default_sample_rate = mix.nSamplesPerSec;
                            default_channels = mix.nChannels;
                            wasapi_ready = true;
                            CoTaskMemFree(Some(mix_ptr as *const _));
                        }
                    }
                }
            }
        } else {
            notes.push("WASAPI IMMDeviceEnumerator unavailable".to_string());
        }

        let mut opus_mft_available = false;
        let mut system_mft_name = None;

        if MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).is_ok() {
            let input_info = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Audio,
                guidSubtype: MF_AUDIO_FORMAT_OPUS,
            };
            let mut pp_act: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            if MFTEnumEx(
                MFT_CATEGORY_AUDIO_DECODER,
                MFT_ENUM_FLAG_ALL | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&input_info),
                None,
                &mut pp_act,
                &mut count,
            )
            .is_ok()
                && count > 0
                && !pp_act.is_null()
            {
                let slice = std::slice::from_raw_parts(pp_act, count as usize);
                if let Some(Some(act)) = slice.first() {
                    opus_mft_available = true;
                    let mut name_ptr = PWSTR::null();
                    let mut name_len = 0u32;
                    if act
                        .GetAllocatedString(
                            &MFT_FRIENDLY_NAME_Attribute,
                            &mut name_ptr,
                            &mut name_len,
                        )
                        .is_ok()
                        && !name_ptr.is_null()
                    {
                        system_mft_name = name_ptr.to_string().ok();
                        CoTaskMemFree(Some(name_ptr.0 as *const _));
                    }
                }
                for i in 0..count as usize {
                    std::ptr::drop_in_place(pp_act.add(i));
                }
                CoTaskMemFree(Some(pp_act as *const _));
            }
            let _ = MFShutdown();
        }

        let bundled_name = format!("Bundled {} (core-opus)", core_opus::libopus_version());
        let opus_decoder_name = Some(match system_mft_name {
            Some(sys) => format!("{bundled_name}; system MFT: {sys}"),
            None => bundled_name,
        });

        if notes.is_empty() {
            notes.push(format!(
                "WASAPI {}Hz/{}ch, primary decoder=core-opus ({}), system Opus MFT={}",
                default_sample_rate,
                default_channels,
                core_opus::libopus_version(),
                opus_mft_available
            ));
        }

        AudioStackProbe {
            wasapi_ready,
            opus_mft_available,
            opus_decoder_name,
            default_sample_rate,
            default_channels,
            notes: notes.join("; "),
        }
    }
}

#[cfg(not(windows))]
pub fn probe_audio_stack() -> AudioStackProbe {
    AudioStackProbe {
        wasapi_ready: false,
        opus_mft_available: false,
        opus_decoder_name: Some(format!("Bundled {} (core-opus)", core_opus::libopus_version())),
        default_sample_rate: 48_000,
        default_channels: 2,
        notes: "WASAPI only available on Windows".to_string(),
    }
}

/// Native WASAPI + bundled `core-opus` low-latency audio renderer for `moonlight-common-c`.
pub struct WasapiOpusAudioRenderer {
    sample_rate: u32,
    channels: u16,
    samples_per_frame: u32,
    log_fn: Arc<dyn Fn(&str) + Send + Sync>,
    packets_received: u64,
    opus_decoder: Option<OpusDecoder>,
    started: AtomicBool,
    last_reopen_attempt: Option<Instant>,

    #[cfg(windows)]
    audio_client: Option<IAudioClient>,
    #[cfg(windows)]
    render_client: Option<IAudioRenderClient>,
    #[cfg(windows)]
    buffer_frame_count: u32,
    #[cfg(windows)]
    wasapi_is_float: bool,
}

unsafe impl Send for WasapiOpusAudioRenderer {}
unsafe impl Sync for WasapiOpusAudioRenderer {}

impl WasapiOpusAudioRenderer {
    pub fn init(
        opus_cfg: &OPUS_MULTISTREAM_CONFIGURATION,
        log_fn: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Result<Self, String> {
        let sample_rate = opus_cfg.sampleRate.max(8_000) as u32;
        let channels = opus_cfg.channelCount.clamp(1, 2) as u16;
        let samples_per_frame = opus_cfg.samplesPerFrame.max(120) as u32;

        let opus_decoder = match OpusDecoder::new(sample_rate, channels as u8) {
            Ok(dec) => {
                (log_fn)(&format!(
                    "内置 Opus 音频解码器已启用 ({}, {}Hz, {}ch, {} 样本/帧)",
                    core_opus::libopus_version(),
                    sample_rate,
                    channels,
                    samples_per_frame
                ));
                Some(dec)
            }
            Err(err) => {
                (log_fn)(&format!(
                    "内置 Opus 音频解码器初始化失败（音频将静音降级）: {err}"
                ));
                None
            }
        };

        let mut renderer = Self {
            sample_rate,
            channels,
            samples_per_frame,
            log_fn,
            packets_received: 0,
            opus_decoder,
            started: AtomicBool::new(false),
            last_reopen_attempt: None,
            #[cfg(windows)]
            audio_client: None,
            #[cfg(windows)]
            render_client: None,
            #[cfg(windows)]
            buffer_frame_count: 0,
            #[cfg(windows)]
            wasapi_is_float: true,
        };

        #[cfg(windows)]
        renderer.init_windows();

        Ok(renderer)
    }

    #[cfg(windows)]
    fn init_windows(&mut self) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

            // Open WASAPI default render device (40ms low-latency shared buffer).
            // Prefer native 32-bit IEEE float; fall back to 16-bit PCM if needed.
            if let Ok(enumerator) =
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
            {
                if let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
                    if let Ok(client) = device.Activate::<IAudioClient>(CLSCTX_ALL, None) {
                        // 40ms in 100ns units
                        let buffer_duration = 400_000i64;
                        let stream_flags = 0x8000_0000 | 0x0800_0000; // AUTOCONVERTPCM | SRC_DEFAULT_QUALITY

                        let float_block_align = self.channels * 4;
                        let wfx_float = WAVEFORMATEX {
                            wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
                            nChannels: self.channels,
                            nSamplesPerSec: self.sample_rate,
                            nAvgBytesPerSec: self.sample_rate * (float_block_align as u32),
                            nBlockAlign: float_block_align,
                            wBitsPerSample: 32,
                            cbSize: 0,
                        };

                        let mut is_float = true;
                        let mut init_res = client.Initialize(
                            AUDCLNT_SHAREMODE_SHARED,
                            stream_flags,
                            buffer_duration,
                            0,
                            &wfx_float,
                            None,
                        );

                        if init_res.is_err() {
                            is_float = false;
                            let pcm_block_align = self.channels * 2;
                            let wfx_pcm = WAVEFORMATEX {
                                wFormatTag: WAVE_FORMAT_PCM,
                                nChannels: self.channels,
                                nSamplesPerSec: self.sample_rate,
                                nAvgBytesPerSec: self.sample_rate * (pcm_block_align as u32),
                                nBlockAlign: pcm_block_align,
                                wBitsPerSample: 16,
                                cbSize: 0,
                            };
                            init_res = client.Initialize(
                                AUDCLNT_SHAREMODE_SHARED,
                                stream_flags,
                                buffer_duration,
                                0,
                                &wfx_pcm,
                                None,
                            );
                        }

                        if init_res.is_ok() {
                            if let (Ok(buf_frames), Ok(render)) = (
                                client.GetBufferSize(),
                                client.GetService::<IAudioRenderClient>(),
                            ) {
                                self.buffer_frame_count = buf_frames;
                                self.wasapi_is_float = is_float;
                                self.audio_client = Some(client);
                                self.render_client = Some(render);
                                (self.log_fn)(&format!(
                                    "WASAPI 音频渲染已就绪 ({}Hz, {}ch, {}, 缓冲 {} 帧)",
                                    self.sample_rate,
                                    self.channels,
                                    if is_float { "f32" } else { "i16" },
                                    buf_frames
                                ));
                            }
                        } else {
                            (self.log_fn)("WASAPI PCM 自动转换初始化失败，音频将静音降级");
                        }
                    }
                }
            }
        }
    }

    pub fn start(&self) {
        self.started.store(true, Ordering::Release);
        #[cfg(windows)]
        unsafe {
            if let Some(client) = &self.audio_client {
                let _ = client.Start();
            }
        }
    }

    pub fn stop(&self) {
        self.started.store(false, Ordering::Release);
        #[cfg(windows)]
        unsafe {
            if let Some(client) = &self.audio_client {
                let _ = client.Stop();
            }
        }
    }

    /// Reopens the default Windows WASAPI render endpoint after `AUDCLNT_E_DEVICE_INVALIDATED`
    /// (e.g. Bluetooth/USB headset plug/unplug or default output switch), rate-limited by
    /// `WASAPI_REOPEN_COOLDOWN` so missing hardware never causes COM activation storms.
    #[cfg(windows)]
    fn reopen_wasapi_endpoint(&mut self, force_immediate: bool) -> bool {
        if !force_immediate {
            if let Some(last) = self.last_reopen_attempt {
                if last.elapsed() < WASAPI_REOPEN_COOLDOWN {
                    return false;
                }
            }
        }
        self.last_reopen_attempt = Some(Instant::now());

        unsafe {
            if let Some(old_client) = self.audio_client.take() {
                let _ = old_client.Stop();
            }
            self.render_client = None;
            self.buffer_frame_count = 0;

            self.init_windows();

            if let Some(new_client) = &self.audio_client {
                if self.started.load(Ordering::Acquire) {
                    let _ = new_client.Start();
                }
                true
            } else {
                false
            }
        }
    }

    /// Writes decoded `pcm_i16` frames to the active WASAPI render buffer.
    /// Returns `Err(hr_code)` if a WASAPI call fails so the caller can trigger device recovery.
    #[cfg(windows)]
    unsafe fn write_pcm_to_wasapi(&self, pcm_i16: &[i16]) -> Result<(), i32> {
        let (Some(audio_client), Some(render_client)) = (&self.audio_client, &self.render_client)
        else {
            return Ok(());
        };

        let ch = self.channels.max(1) as u32;
        let frames = (pcm_i16.len() as u32) / ch;
        if frames == 0 {
            return Ok(());
        }
        let padding = audio_client.GetCurrentPadding().map_err(|e| e.code().0)?;
        let available = self.buffer_frame_count.saturating_sub(padding);
        let to_write = frames.min(available);
        if to_write == 0 {
            return Ok(());
        }

        let dst = render_client.GetBuffer(to_write).map_err(|e| e.code().0)?;
        let sample_count = (to_write * ch) as usize;
        if self.wasapi_is_float {
            let floats = pcm_i16_to_wasapi_f32(&pcm_i16[..sample_count]);
            std::ptr::copy_nonoverlapping(
                floats.as_ptr() as *const u8,
                dst,
                sample_count * std::mem::size_of::<f32>(),
            );
        } else {
            std::ptr::copy_nonoverlapping(
                pcm_i16.as_ptr() as *const u8,
                dst,
                sample_count * std::mem::size_of::<i16>(),
            );
        }
        render_client
            .ReleaseBuffer(to_write, 0)
            .map_err(|e| e.code().0)?;
        Ok(())
    }

    /// Decodes a single Opus audio packet (or runs PLC when `opus_bytes` is empty)
    /// and returns normalized IEEE float PCM samples ready for WASAPI playback.
    pub fn decode_packet_to_wasapi_f32(&mut self, opus_bytes: &[u8]) -> Option<Vec<f32>> {
        let pcm = self.decode_packet_to_i16(opus_bytes)?;
        Some(pcm_i16_to_wasapi_f32(&pcm))
    }

    fn decode_packet_to_i16(&mut self, opus_bytes: &[u8]) -> Option<Vec<i16>> {
        let decoder = self.opus_decoder.as_mut()?;
        let max_samples_per_ch = self.samples_per_frame.max(240) as usize;
        if opus_bytes.is_empty() {
            decoder.decode_plc_i16(max_samples_per_ch).ok()
        } else {
            // Allow up to 20ms (960 samples/ch at 48kHz) if host sends larger frames than expected.
            let cap_per_ch = max_samples_per_ch.max(960);
            decoder.decode_i16(opus_bytes, cap_per_ch).ok()
        }
    }

    /// Decodes a single Opus audio packet (or runs PLC on empty slice) and submits PCM frames to WASAPI.
    pub fn decode_and_play(&mut self, opus_bytes: &[u8]) {
        self.packets_received += 1;

        let Some(pcm_i16) = self.decode_packet_to_i16(opus_bytes) else {
            return;
        };
        if pcm_i16.is_empty() {
            return;
        }

        #[cfg(windows)]
        unsafe {
            if self.audio_client.is_none() || self.render_client.is_none() {
                if !self.reopen_wasapi_endpoint(false) {
                    return;
                }
            }

            if let Err(hr_code) = self.write_pcm_to_wasapi(&pcm_i16) {
                if is_wasapi_device_invalidated_hr(hr_code) {
                    (self.log_fn)(&format!(
                        "检测到系统默认音频输出设备变更 (HRESULT={:#010x})，正在自动重建 WASAPI 渲染通道...",
                        hr_code as u32
                    ));
                    if self.reopen_wasapi_endpoint(true) {
                        let _ = self.write_pcm_to_wasapi(&pcm_i16);
                    }
                }
            }
        }
    }
}

impl Drop for WasapiOpusAudioRenderer {
    fn drop(&mut self) {
        self.stop();
        #[cfg(windows)]
        {
            self.render_client = None;
            self.audio_client = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_opus::{
        OpusEncoder, OPUS_FRAME_SAMPLES_5MS, OPUS_SAMPLE_RATE_48KHZ, OPUS_STEREO_5MS_PCM_LEN,
        OPUS_STEREO_CHANNELS,
    };
    use std::f32::consts::TAU;

    #[test]
    fn decodes_opus_packet_and_converts_to_wasapi_f32_samples() {
        let mut encoder =
            OpusEncoder::new(OPUS_SAMPLE_RATE_48KHZ, OPUS_STEREO_CHANNELS, 128_000).unwrap();
        let mut decoder =
            OpusDecoder::new(OPUS_SAMPLE_RATE_48KHZ, OPUS_STEREO_CHANNELS).unwrap();

        let mut last_floats = Vec::new();
        for frame_idx in 0..8usize {
            let mut pcm = Vec::with_capacity(OPUS_STEREO_5MS_PCM_LEN);
            for i in 0..OPUS_FRAME_SAMPLES_5MS {
                let t = ((frame_idx * OPUS_FRAME_SAMPLES_5MS + i) as f32)
                    / (OPUS_SAMPLE_RATE_48KHZ as f32);
                pcm.push(((TAU * 440.0 * t).sin() * 20_000.0) as i16);
                pcm.push(((TAU * 660.0 * t).sin() * 15_000.0) as i16);
            }
            let packet = encoder.encode_i16(&pcm).expect("encode opus");
            let decoded_i16 = decoder
                .decode_i16(&packet, OPUS_FRAME_SAMPLES_5MS)
                .expect("decode opus");
            assert_eq!(decoded_i16.len(), OPUS_STEREO_5MS_PCM_LEN);

            let floats = pcm_i16_to_wasapi_f32(&decoded_i16);
            assert_eq!(floats.len(), OPUS_STEREO_5MS_PCM_LEN);
            assert!(floats.iter().all(|&f| (-1.0..=1.0).contains(&f)));
            last_floats = floats;
        }

        let rms = (last_floats.iter().map(|&f| (f as f64) * (f as f64)).sum::<f64>()
            / (last_floats.len() as f64))
            .sqrt();
        assert!(
            rms > 0.15,
            "decoded WASAPI f32 audio should have measurable RMS energy, got {rms}"
        );

        // Verify PLC -> WASAPI f32 conversion also succeeds with exact frame length
        let plc_i16 = decoder
            .decode_plc_i16(OPUS_FRAME_SAMPLES_5MS)
            .expect("decode PLC");
        let plc_f32 = pcm_i16_to_wasapi_f32(&plc_i16);
        assert_eq!(plc_f32.len(), OPUS_STEREO_5MS_PCM_LEN);
        assert!(plc_f32.iter().all(|&f| (-1.0..=1.0).contains(&f)));
    }

    #[test]
    fn recognizes_wasapi_device_invalidation_hresults_for_auto_recovery() {
        assert!(is_wasapi_device_invalidated_hr(
            AUDCLNT_E_DEVICE_INVALIDATED_CODE
        ));
        assert!(is_wasapi_device_invalidated_hr(
            AUDCLNT_E_ENDPOINT_CREATE_FAILED_CODE
        ));
        assert!(is_wasapi_device_invalidated_hr(
            AUDCLNT_E_SERVICE_NOT_RUNNING_CODE
        ));
        assert!(is_wasapi_device_invalidated_hr(
            AUDCLNT_E_RESOURCES_INVALIDATED_CODE
        ));

        // S_OK, E_OUTOFMEMORY, and AUDCLNT_E_BUFFER_TOO_LARGE are not device-removal errors
        assert!(!is_wasapi_device_invalidated_hr(0));
        assert!(!is_wasapi_device_invalidated_hr(0x8007_000Eu32 as i32));
        assert!(!is_wasapi_device_invalidated_hr(0x8889_0006u32 as i32));
    }
}
