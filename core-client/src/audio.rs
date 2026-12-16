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
/// Minimum interval between proactive default output endpoint ID checks (catches user
/// switching default speakers/Bluetooth headset in Windows tray without endpoint invalidation).
const WASAPI_DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// 5ms linear cross-fade smoother applied across discontinuity boundaries (endpoint hot-swap,
/// Opus PLC recovery, or WASAPI buffer overflow truncation) to eliminate audible pops/clicks.
#[derive(Debug, Clone)]
pub struct AudioDeclickSmoother {
    channels: usize,
    fade_frames: usize,
    last_tail: [i16; 2],
    has_tail: bool,
    pending_fade: bool,
}

impl AudioDeclickSmoother {
    pub fn new(sample_rate: u32, channels: u16) -> Self {
        let fade_frames = ((sample_rate as usize) / 200).clamp(16, 480); // 5ms
        Self {
            channels: channels.clamp(1, 2) as usize,
            fade_frames,
            last_tail: [0, 0],
            has_tail: false,
            pending_fade: false,
        }
    }

    pub fn mark_discontinuity(&mut self) {
        self.pending_fade = true;
    }

    /// Smooths the start of `pcm` in-place when a discontinuity was flagged, then records
    /// the tail sample for the next frame boundary.
    pub fn process_in_place(&mut self, pcm: &mut [i16]) {
        let ch = self.channels;
        let frames = pcm.len() / ch;
        if frames == 0 {
            return;
        }
        if self.pending_fade {
            self.pending_fade = false;
            let ramp = self.fade_frames.min(frames);
            let start = if self.has_tail { self.last_tail } else { [0, 0] };
            for f in 0..ramp {
                let alpha = (f + 1) as f32 / (ramp as f32);
                let inv = 1.0 - alpha;
                for c in 0..ch {
                    let idx = f * ch + c;
                    let mixed = (start[c] as f32) * inv + (pcm[idx] as f32) * alpha;
                    pcm[idx] = mixed.round().clamp(-32768.0, 32767.0) as i16;
                }
            }
        }
        let last_base = (frames - 1) * ch;
        for c in 0..ch {
            self.last_tail[c] = pcm[last_base + c];
        }
        self.has_tail = true;
    }
}

#[cfg(windows)]
unsafe fn get_default_render_endpoint_id() -> Option<String> {
    let enumerator =
        CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
    let id_pwstr = device.GetId().ok()?;
    if id_pwstr.is_null() {
        return None;
    }
    let mut len = 0usize;
    while *id_pwstr.0.add(len) != 0 {
        len += 1;
    }
    let slice = std::slice::from_raw_parts(id_pwstr.0, len);
    let id = String::from_utf16_lossy(slice);
    CoTaskMemFree(Some(id_pwstr.0 as *const std::ffi::c_void));
    Some(id)
}

#[cfg(windows)]
struct WasapiEndpointState {
    audio_client: IAudioClient,
    render_client: IAudioRenderClient,
    buffer_frame_count: u32,
    wasapi_is_float: bool,
    endpoint_id: Option<String>,
}

#[cfg(windows)]
unsafe fn open_default_wasapi_endpoint(
    sample_rate: u32,
    channels: u16,
) -> Option<WasapiEndpointState> {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let enumerator =
        CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
    let endpoint_id = device.GetId().ok().and_then(|p| {
        if p.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *p.0.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len));
        CoTaskMemFree(Some(p.0 as *const std::ffi::c_void));
        Some(s)
    });
    let client = device.Activate::<IAudioClient>(CLSCTX_ALL, None).ok()?;
    // 40ms in 100ns units
    let buffer_duration = 400_000i64;
    let stream_flags = 0x8000_0000 | 0x0800_0000; // AUTOCONVERTPCM | SRC_DEFAULT_QUALITY

    let float_block_align = channels * 4;
    let wfx_float = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
        nChannels: channels,
        nSamplesPerSec: sample_rate,
        nAvgBytesPerSec: sample_rate * (float_block_align as u32),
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
        let pcm_block_align = channels * 2;
        let wfx_pcm = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: sample_rate * (pcm_block_align as u32),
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

    if init_res.is_err() {
        return None;
    }
    let buf_frames = client.GetBufferSize().ok()?;
    let render = client.GetService::<IAudioRenderClient>().ok()?;
    Some(WasapiEndpointState {
        audio_client: client,
        render_client: render,
        buffer_frame_count: buf_frames,
        wasapi_is_float: is_float,
        endpoint_id,
    })
}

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
    declick: AudioDeclickSmoother,
    started: AtomicBool,
    last_reopen_attempt: Option<Instant>,
    last_default_poll: Instant,

    #[cfg(windows)]
    audio_client: Option<IAudioClient>,
    #[cfg(windows)]
    render_client: Option<IAudioRenderClient>,
    #[cfg(windows)]
    buffer_frame_count: u32,
    #[cfg(windows)]
    wasapi_is_float: bool,
    #[cfg(windows)]
    active_endpoint_id: Option<String>,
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
            declick: AudioDeclickSmoother::new(sample_rate, channels),
            started: AtomicBool::new(false),
            last_reopen_attempt: None,
            last_default_poll: Instant::now(),
            #[cfg(windows)]
            audio_client: None,
            #[cfg(windows)]
            render_client: None,
            #[cfg(windows)]
            buffer_frame_count: 0,
            #[cfg(windows)]
            wasapi_is_float: true,
            #[cfg(windows)]
            active_endpoint_id: None,
        };

        #[cfg(windows)]
        renderer.init_windows();

        Ok(renderer)
    }

    #[cfg(windows)]
    fn init_windows(&mut self) {
        unsafe {
            if let Some(ep) = open_default_wasapi_endpoint(self.sample_rate, self.channels) {
                self.buffer_frame_count = ep.buffer_frame_count;
                self.wasapi_is_float = ep.wasapi_is_float;
                self.audio_client = Some(ep.audio_client);
                self.render_client = Some(ep.render_client);
                self.active_endpoint_id = ep.endpoint_id;
                (self.log_fn)(&format!(
                    "WASAPI 音频渲染已就绪 ({}Hz, {}ch, {}, 缓冲 {} 帧)",
                    self.sample_rate,
                    self.channels,
                    if self.wasapi_is_float { "f32" } else { "i16" },
                    self.buffer_frame_count
                ));
            } else {
                (self.log_fn)("WASAPI PCM 自动转换初始化失败，音频将静音降级");
            }
        }
    }

    /// Make-before-break hot-swap onto a newly selected Windows default output device.
    /// Keeps the existing playback stream alive if opening or starting the new endpoint fails.
    #[cfg(windows)]
    unsafe fn hot_swap_if_default_endpoint_changed(&mut self) {
        if self.last_default_poll.elapsed() < WASAPI_DEFAULT_POLL_INTERVAL {
            return;
        }
        self.last_default_poll = Instant::now();
        let Some(current_default_id) = get_default_render_endpoint_id() else {
            return;
        };
        if self.active_endpoint_id.as_deref() == Some(current_default_id.as_str()) {
            return;
        }
        let Some(next_ep) = open_default_wasapi_endpoint(self.sample_rate, self.channels) else {
            return;
        };
        if self.started.load(Ordering::Acquire) && next_ep.audio_client.Start().is_err() {
            return;
        }
        // Atomic swap: stop and release old endpoint only after replacement stream is running.
        if let Some(old_client) = self.audio_client.replace(next_ep.audio_client) {
            let _ = old_client.Stop();
        }
        self.render_client = Some(next_ep.render_client);
        self.buffer_frame_count = next_ep.buffer_frame_count;
        self.wasapi_is_float = next_ep.wasapi_is_float;
        self.active_endpoint_id = next_ep.endpoint_id.or(Some(current_default_id));
        self.declick.mark_discontinuity();
        (self.log_fn)(&format!(
            "检测到系统默认音频输出设备热切换，已无缝迁移 WASAPI 渲染通道 ({}Hz, {}ch, {}, 缓冲 {} 帧)",
            self.sample_rate,
            self.channels,
            if self.wasapi_is_float { "f32" } else { "i16" },
            self.buffer_frame_count
        ));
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
            self.active_endpoint_id = None;
            self.declick.mark_discontinuity();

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
    /// Returns `Ok(truncated)` where `truncated == true` when buffer overflow dropped tail frames,
    /// or `Err(hr_code)` if a WASAPI call fails so the caller can trigger device recovery.
    #[cfg(windows)]
    unsafe fn write_pcm_to_wasapi(&self, pcm_i16: &[i16]) -> Result<bool, i32> {
        let (Some(audio_client), Some(render_client)) = (&self.audio_client, &self.render_client)
        else {
            return Ok(false);
        };

        let ch = self.channels.max(1) as u32;
        let frames = (pcm_i16.len() as u32) / ch;
        if frames == 0 {
            return Ok(false);
        }
        let padding = audio_client.GetCurrentPadding().map_err(|e| e.code().0)?;
        let available = self.buffer_frame_count.saturating_sub(padding);
        let to_write = frames.min(available);
        if to_write == 0 {
            return Ok(true);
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
        Ok(to_write < frames)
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

        let is_plc = opus_bytes.is_empty();
        let Some(mut pcm_i16) = self.decode_packet_to_i16(opus_bytes) else {
            return;
        };
        if pcm_i16.is_empty() {
            return;
        }
        if is_plc {
            self.declick.mark_discontinuity();
        }

        #[cfg(windows)]
        unsafe {
            if self.audio_client.is_none() || self.render_client.is_none() {
                if !self.reopen_wasapi_endpoint(false) {
                    return;
                }
            } else {
                self.hot_swap_if_default_endpoint_changed();
            }

            self.declick.process_in_place(&mut pcm_i16);

            match self.write_pcm_to_wasapi(&pcm_i16) {
                Ok(true) => {
                    // Tail was truncated due to WASAPI buffer overflow; smooth next boundary.
                    self.declick.mark_discontinuity();
                }
                Ok(false) => {}
                Err(hr_code) => {
                    if is_wasapi_device_invalidated_hr(hr_code) {
                        (self.log_fn)(&format!(
                            "检测到系统默认音频输出设备变更 (HRESULT={:#010x})，正在自动重建 WASAPI 渲染通道...",
                            hr_code as u32
                        ));
                        if self.reopen_wasapi_endpoint(true) {
                            self.declick.process_in_place(&mut pcm_i16);
                            let _ = self.write_pcm_to_wasapi(&pcm_i16);
                        }
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            self.declick.process_in_place(&mut pcm_i16);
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

    #[test]
    fn declick_smoother_ramps_across_discontinuity_and_passes_continuous_frames_unchanged() {
        let mut smoother = AudioDeclickSmoother::new(48_000, 2);
        // First continuous frame: no discontinuity marked -> untouched
        let mut frame1 = vec![0i16; 480];
        frame1[478] = 0;
        frame1[479] = 0;
        smoother.process_in_place(&mut frame1);
        assert_eq!(frame1[0], 0);

        // Mark discontinuity before sudden step jump to 10_000 -> must smoothly ramp across 5ms
        smoother.mark_discontinuity();
        let mut frame2 = vec![10_000i16; 480];
        smoother.process_in_place(&mut frame2);
        assert!(frame2[0] < 500, "first sample after step should start near prior tail, got {}", frame2[0]);
        assert!(
            frame2[240] > frame2[0] && frame2[240] < frame2[478],
            "midpoint should interpolate smoothly: start={}, mid={}, end={}",
            frame2[0],
            frame2[240],
            frame2[478]
        );
        assert_eq!(frame2[478], 10_000);

        // Next continuous frame without discontinuity -> completely untouched
        let mut frame3 = vec![10_000i16; 480];
        smoother.process_in_place(&mut frame3);
        assert_eq!(frame3[0], 10_000);
    }
}
