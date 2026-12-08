use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("WASAPI audio error: {0}")]
    Wasapi(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioFormatInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub is_float: bool,
}

#[derive(Debug, Clone)]
pub struct AudioPacket {
    pub sample_rate: u32,
    pub channels: u16,
    pub pcm_i16: Vec<i16>,
}

/// Probes the default Windows render endpoint mix format for WASAPI loopback capture (read-only).
pub fn probe_default_loopback_format() -> Result<AudioFormatInfo, AudioError> {
    #[cfg(windows)]
    {
        windows_impl::probe_default_loopback_format_live()
    }
    #[cfg(not(windows))]
    {
        Ok(AudioFormatInfo {
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: 16,
            is_float: false,
        })
    }
}

/// Probes the default Windows render endpoint ID (read-only) so the WASAPI loopback loop can
/// detect default endpoint changes (e.g. switching to/from a virtual audio sink) and reopen.
pub fn get_default_render_endpoint_id() -> Option<String> {
    #[cfg(windows)]
    {
        windows_impl::get_default_render_endpoint_id_live()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Live Windows WASAPI Loopback audio capturer (`AUDCLNT_STREAMFLAGS_LOOPBACK`).
pub struct WasapiLoopbackCapturer {
    pub format: AudioFormatInfo,
    pub endpoint_id: Option<String>,
    #[cfg(windows)]
    inner: windows_impl::WasapiLoopbackInner,
}

impl WasapiLoopbackCapturer {
    pub fn open() -> Result<Self, AudioError> {
        #[cfg(windows)]
        {
            let (format, endpoint_id, inner) = windows_impl::WasapiLoopbackInner::start()?;
            Ok(Self {
                format,
                endpoint_id,
                inner,
            })
        }
        #[cfg(not(windows))]
        {
            Err(AudioError::Wasapi("WASAPI unavailable on non-Windows".into()))
        }
    }

    pub fn read_pcm_i16(&self) -> Result<Option<AudioPacket>, AudioError> {
        #[cfg(windows)]
        {
            self.inner.read_packet(&self.format)
        }
        #[cfg(not(windows))]
        {
            Ok(None)
        }
    }
}

/// Converts IEEE float [-1.0, 1.0] PCM bytes to signed 16-bit interleaved PCM samples.
pub fn f32_bytes_to_i16(bytes: &[u8]) -> Vec<i16> {
    bytes
        .chunks_exact(4)
        .map(|c| {
            let f = f32::from_le_bytes([c[0], c[1], c[2], c[3]]).clamp(-1.0, 1.0);
            (f * i16::MAX as f32) as i16
        })
        .collect()
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
        WAVEFORMATEX,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
    const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
    const AUDCLNT_BUFFERFLAGS_SILENT: u32 = 0x2;

    fn parse_format(wfx: &WAVEFORMATEX) -> AudioFormatInfo {
        let is_float = wfx.wFormatTag == WAVE_FORMAT_IEEE_FLOAT
            || (wfx.wFormatTag == WAVE_FORMAT_EXTENSIBLE && wfx.wBitsPerSample == 32);
        AudioFormatInfo {
            sample_rate: wfx.nSamplesPerSec,
            channels: wfx.nChannels,
            bits_per_sample: wfx.wBitsPerSample,
            is_float,
        }
    }

    pub fn probe_default_loopback_format_live() -> Result<AudioFormatInfo, AudioError> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .map_err(|e| AudioError::Wasapi(format!("MMDeviceEnumerator: {e}")))?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| AudioError::Wasapi(format!("GetDefaultAudioEndpoint: {e}")))?;
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| AudioError::Wasapi(format!("Activate IAudioClient: {e}")))?;
            let mix_ptr = client
                .GetMixFormat()
                .map_err(|e| AudioError::Wasapi(format!("GetMixFormat: {e}")))?;
            let info = parse_format(&*mix_ptr);
            CoTaskMemFree(Some(mix_ptr as *const _));
            Ok(info)
        }
    }

    pub fn get_default_render_endpoint_id_live() -> Option<String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
            let id_pwstr = device.GetId().ok()?;
            if id_pwstr.is_null() {
                return None;
            }
            let id = id_pwstr.to_string().ok();
            CoTaskMemFree(Some(id_pwstr.0 as *const _));
            id.filter(|s| !s.is_empty())
        }
    }

    pub struct WasapiLoopbackInner {
        audio_client: IAudioClient,
        capture_client: IAudioCaptureClient,
        bytes_per_frame: usize,
    }

    impl WasapiLoopbackInner {
        pub fn start() -> Result<(AudioFormatInfo, Option<String>, Self), AudioError> {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let enumerator: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                        .map_err(|e| AudioError::Wasapi(format!("MMDeviceEnumerator: {e}")))?;
                let device = enumerator
                    .GetDefaultAudioEndpoint(eRender, eConsole)
                    .map_err(|e| AudioError::Wasapi(format!("GetDefaultAudioEndpoint: {e}")))?;
                let endpoint_id = device.GetId().ok().and_then(|pwstr| {
                    if pwstr.is_null() {
                        return None;
                    }
                    let id = pwstr.to_string().ok();
                    CoTaskMemFree(Some(pwstr.0 as *const _));
                    id.filter(|s| !s.is_empty())
                });
                let audio_client: IAudioClient = device
                    .Activate(CLSCTX_ALL, None)
                    .map_err(|e| AudioError::Wasapi(format!("Activate IAudioClient: {e}")))?;
                let mix_ptr = audio_client
                    .GetMixFormat()
                    .map_err(|e| AudioError::Wasapi(format!("GetMixFormat: {e}")))?;
                let info = parse_format(&*mix_ptr);
                let bytes_per_frame = (*mix_ptr).nBlockAlign as usize;

                // 20ms loopback buffer duration (200_000 * 100ns)
                audio_client
                    .Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_LOOPBACK,
                        200_000,
                        0,
                        mix_ptr,
                        None,
                    )
                    .map_err(|e| AudioError::Wasapi(format!("IAudioClient::Initialize: {e}")))?;
                CoTaskMemFree(Some(mix_ptr as *const _));

                let capture_client: IAudioCaptureClient = audio_client
                    .GetService()
                    .map_err(|e| AudioError::Wasapi(format!("GetService IAudioCaptureClient: {e}")))?;
                audio_client
                    .Start()
                    .map_err(|e| AudioError::Wasapi(format!("IAudioClient::Start: {e}")))?;

                Ok((
                    info,
                    endpoint_id,
                    Self {
                        audio_client,
                        capture_client,
                        bytes_per_frame: bytes_per_frame.max(4),
                    },
                ))
            }
        }

        pub fn read_packet(&self, format: &AudioFormatInfo) -> Result<Option<AudioPacket>, AudioError> {
            unsafe {
                let pkt_len = self
                    .capture_client
                    .GetNextPacketSize()
                    .map_err(|e| AudioError::Wasapi(format!("GetNextPacketSize: {e}")))?;
                if pkt_len == 0 {
                    return Ok(None);
                }

                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                let mut num_frames = 0u32;
                let mut flags = 0u32;
                self.capture_client
                    .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                    .map_err(|e| AudioError::Wasapi(format!("GetBuffer: {e}")))?;

                let is_silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0;
                let byte_len = (num_frames as usize) * self.bytes_per_frame;
                let raw = if is_silent || data_ptr.is_null() || byte_len == 0 {
                    Vec::new()
                } else {
                    std::slice::from_raw_parts(data_ptr, byte_len).to_vec()
                };
                let _ = self.capture_client.ReleaseBuffer(num_frames);

                let pcm_i16 = if is_silent {
                    vec![0i16; (num_frames as usize) * (format.channels.max(1) as usize)]
                } else if format.is_float {
                    f32_bytes_to_i16(&raw)
                } else {
                    raw.chunks_exact(2)
                        .map(|c| i16::from_le_bytes([c[0], c[1]]))
                        .collect()
                };

                Ok(Some(AudioPacket {
                    sample_rate: format.sample_rate,
                    channels: format.channels,
                    pcm_i16,
                }))
            }
        }
    }

    impl Drop for WasapiLoopbackInner {
        fn drop(&mut self) {
            unsafe {
                let _ = self.audio_client.Stop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_float_pcm_to_i16_cleanly() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0.5f32.to_le_bytes());
        bytes.extend_from_slice(&(-1.0f32).to_le_bytes());
        let out = f32_bytes_to_i16(&bytes);
        assert_eq!(out.len(), 2);
        assert!(out[0] > 16000);
        assert_eq!(out[1], -32767);
    }

    #[test]
    fn probes_windows_wasapi_endpoint_without_panic() {
        // Headless CI or PC without active audio device may return Err; live desktop returns Ok.
        if let Ok(fmt) = probe_default_loopback_format() {
            assert!(fmt.sample_rate >= 8000);
            assert!(fmt.channels >= 1);
        }
    }
}
