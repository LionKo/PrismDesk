//! Shared low-latency Opus audio codec wrapper backed by vendored Xiph `libopus` 1.5.2.
//!
//! Compiled once as a single static library (`prismdesk_opus`) and shared by both
//! `prismdesk-host` and `prismdesk-client` with zero duplicate symbols.

use std::ffi::{c_char, c_int, CStr};
use std::ptr::NonNull;

/// Moonlight / GameStream standard audio sample rate (48 kHz).
pub const OPUS_SAMPLE_RATE_48KHZ: u32 = 48_000;
/// Moonlight / GameStream standard stereo channel count.
pub const OPUS_STEREO_CHANNELS: u8 = 2;
/// Moonlight / GameStream 5ms Opus frame duration (240 samples per channel at 48 kHz).
pub const OPUS_FRAME_SAMPLES_5MS: usize = 240;
/// Moonlight / GameStream 5ms stereo interleaved i16 PCM sample count (240 * 2 = 480).
pub const OPUS_STEREO_5MS_PCM_LEN: usize = OPUS_FRAME_SAMPLES_5MS * (OPUS_STEREO_CHANNELS as usize);

const OPUS_OK: c_int = 0;
const OPUS_APPLICATION_RESTRICTED_LOWDELAY: c_int = 2051;
const MAX_OPUS_PACKET_BYTES: usize = 4000;

#[repr(C)]
struct RawOpusEncoder {
    _private: [u8; 0],
}

#[repr(C)]
struct RawOpusDecoder {
    _private: [u8; 0],
}

extern "C" {
    fn opus_encoder_create(
        fs: i32,
        channels: c_int,
        application: c_int,
        error: *mut c_int,
    ) -> *mut RawOpusEncoder;
    fn opus_encoder_destroy(st: *mut RawOpusEncoder);
    fn opus_encode(
        st: *mut RawOpusEncoder,
        pcm: *const i16,
        frame_size: c_int,
        data: *mut u8,
        max_data_bytes: i32,
    ) -> i32;
    fn prismdesk_opus_encoder_set_bitrate(st: *mut RawOpusEncoder, bitrate_bps: i32) -> c_int;
    fn prismdesk_opus_encoder_set_complexity(st: *mut RawOpusEncoder, complexity: i32) -> c_int;

    fn opus_decoder_create(fs: i32, channels: c_int, error: *mut c_int) -> *mut RawOpusDecoder;
    fn opus_decoder_destroy(st: *mut RawOpusDecoder);
    fn opus_decode(
        st: *mut RawOpusDecoder,
        data: *const u8,
        len: i32,
        pcm: *mut i16,
        frame_size: c_int,
        decode_fec: c_int,
    ) -> c_int;

    fn opus_strerror(error: c_int) -> *const c_char;
    fn opus_get_version_string() -> *const c_char;
}

fn opus_err_string(code: c_int) -> String {
    unsafe {
        let ptr = opus_strerror(code);
        if ptr.is_null() {
            format!("opus error {code}")
        } else {
            CStr::from_ptr(ptr)
                .to_str()
                .map(|s| format!("{s} ({code})"))
                .unwrap_or_else(|_| format!("opus error {code}"))
        }
    }
}

/// Returns the vendored `libopus` version string (e.g. `"libopus 1.5.2"`).
pub fn libopus_version() -> String {
    unsafe {
        let ptr = opus_get_version_string();
        if ptr.is_null() {
            "libopus unknown".to_string()
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    }
}

/// Safe low-latency Opus encoder configured with `OPUS_APPLICATION_RESTRICTED_LOWDELAY`.
pub struct OpusEncoder {
    raw: NonNull<RawOpusEncoder>,
    sample_rate: u32,
    channels: u8,
}

// SAFETY: `OpusEncoder` owns its underlying C state exclusively; all mutating methods take `&mut self`.
unsafe impl Send for OpusEncoder {}

impl OpusEncoder {
    /// Creates a new `OPUS_APPLICATION_RESTRICTED_LOWDELAY` encoder for the given sample rate,
    /// channel count (1 or 2), and target bitrate in bits per second (e.g. `128_000`).
    pub fn new(sample_rate: u32, channels: u8, bitrate_bps: i32) -> Result<Self, String> {
        if channels != 1 && channels != 2 {
            return Err(format!("unsupported Opus channel count: {channels}"));
        }
        if bitrate_bps <= 0 {
            return Err(format!("invalid Opus bitrate_bps: {bitrate_bps}"));
        }

        let mut err: c_int = OPUS_OK;
        let ptr = unsafe {
            opus_encoder_create(
                sample_rate as i32,
                channels as c_int,
                OPUS_APPLICATION_RESTRICTED_LOWDELAY,
                &mut err,
            )
        };
        let Some(raw) = NonNull::new(ptr) else {
            return Err(format!(
                "opus_encoder_create({sample_rate}Hz, {channels}ch) failed: {}",
                opus_err_string(err)
            ));
        };
        if err != OPUS_OK {
            unsafe { opus_encoder_destroy(raw.as_ptr()) };
            return Err(format!(
                "opus_encoder_create({sample_rate}Hz, {channels}ch) returned error: {}",
                opus_err_string(err)
            ));
        }

        let br_err = unsafe { prismdesk_opus_encoder_set_bitrate(raw.as_ptr(), bitrate_bps) };
        if br_err != OPUS_OK {
            unsafe { opus_encoder_destroy(raw.as_ptr()) };
            return Err(format!(
                "OPUS_SET_BITRATE({bitrate_bps}) failed: {}",
                opus_err_string(br_err)
            ));
        }

        // Complexity 5 balances high fidelity with low CPU overhead for 5ms real-time frames.
        let _ = unsafe { prismdesk_opus_encoder_set_complexity(raw.as_ptr(), 5) };

        Ok(Self {
            raw,
            sample_rate,
            channels,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u8 {
        self.channels
    }

    /// Encodes one interleaved signed 16-bit PCM frame (e.g. 480 samples for 5ms stereo at 48 kHz)
    /// into a compressed Opus packet.
    pub fn encode_i16(&mut self, pcm: &[i16]) -> Result<Vec<u8>, String> {
        let ch = self.channels as usize;
        if pcm.is_empty() || pcm.len() % ch != 0 {
            return Err(format!(
                "invalid PCM length {} for {} channel(s)",
                pcm.len(),
                ch
            ));
        }
        let frame_size = (pcm.len() / ch) as c_int;
        let mut out = vec![0u8; MAX_OPUS_PACKET_BYTES];

        let encoded_len = unsafe {
            opus_encode(
                self.raw.as_ptr(),
                pcm.as_ptr(),
                frame_size,
                out.as_mut_ptr(),
                out.len() as i32,
            )
        };
        if encoded_len < 0 {
            return Err(format!(
                "opus_encode(frame_size={frame_size}) failed: {}",
                opus_err_string(encoded_len)
            ));
        }
        out.truncate(encoded_len as usize);
        Ok(out)
    }
}

impl Drop for OpusEncoder {
    fn drop(&mut self) {
        unsafe {
            opus_encoder_destroy(self.raw.as_ptr());
        }
    }
}

/// Safe low-latency Opus decoder with Packet Loss Concealment (PLC) support.
pub struct OpusDecoder {
    raw: NonNull<RawOpusDecoder>,
    sample_rate: u32,
    channels: u8,
}

// SAFETY: `OpusDecoder` owns its underlying C state exclusively; all mutating methods take `&mut self`.
unsafe impl Send for OpusDecoder {}

impl OpusDecoder {
    /// Creates a new Opus decoder for the given sample rate and channel count (1 or 2).
    pub fn new(sample_rate: u32, channels: u8) -> Result<Self, String> {
        if channels != 1 && channels != 2 {
            return Err(format!("unsupported Opus channel count: {channels}"));
        }

        let mut err: c_int = OPUS_OK;
        let ptr = unsafe { opus_decoder_create(sample_rate as i32, channels as c_int, &mut err) };
        let Some(raw) = NonNull::new(ptr) else {
            return Err(format!(
                "opus_decoder_create({sample_rate}Hz, {channels}ch) failed: {}",
                opus_err_string(err)
            ));
        };
        if err != OPUS_OK {
            unsafe { opus_decoder_destroy(raw.as_ptr()) };
            return Err(format!(
                "opus_decoder_create({sample_rate}Hz, {channels}ch) returned error: {}",
                opus_err_string(err)
            ));
        }

        Ok(Self {
            raw,
            sample_rate,
            channels,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u8 {
        self.channels
    }

    /// Decodes a compressed Opus packet into interleaved signed 16-bit PCM samples.
    ///
    /// `frame_samples_per_ch` is the maximum frame duration in samples per channel to allocate
    /// (e.g. `240` for 5ms at 48 kHz, or `960` for 20ms).
    pub fn decode_i16(
        &mut self,
        packet: &[u8],
        frame_samples_per_ch: usize,
    ) -> Result<Vec<i16>, String> {
        if packet.is_empty() {
            return self.decode_plc_i16(frame_samples_per_ch);
        }
        if frame_samples_per_ch == 0 {
            return Err("frame_samples_per_ch must be > 0".to_string());
        }

        let ch = self.channels as usize;
        let mut pcm = vec![0i16; frame_samples_per_ch * ch];
        let decoded_per_ch = unsafe {
            opus_decode(
                self.raw.as_ptr(),
                packet.as_ptr(),
                packet.len() as i32,
                pcm.as_mut_ptr(),
                frame_samples_per_ch as c_int,
                0,
            )
        };
        if decoded_per_ch < 0 {
            return Err(format!(
                "opus_decode({} bytes) failed: {}",
                packet.len(),
                opus_err_string(decoded_per_ch)
            ));
        }
        pcm.truncate((decoded_per_ch as usize) * ch);
        Ok(pcm)
    }

    /// Generates Packet Loss Concealment (PLC) interleaved signed 16-bit PCM samples for a lost frame.
    pub fn decode_plc_i16(&mut self, frame_samples_per_ch: usize) -> Result<Vec<i16>, String> {
        if frame_samples_per_ch == 0 {
            return Err("frame_samples_per_ch must be > 0".to_string());
        }

        let ch = self.channels as usize;
        let mut pcm = vec![0i16; frame_samples_per_ch * ch];
        let decoded_per_ch = unsafe {
            opus_decode(
                self.raw.as_ptr(),
                std::ptr::null(),
                0,
                pcm.as_mut_ptr(),
                frame_samples_per_ch as c_int,
                0,
            )
        };
        if decoded_per_ch < 0 {
            return Err(format!(
                "opus_decode PLC(frame_size={frame_samples_per_ch}) failed: {}",
                opus_err_string(decoded_per_ch)
            ));
        }
        pcm.truncate((decoded_per_ch as usize) * ch);
        Ok(pcm)
    }
}

impl Drop for OpusDecoder {
    fn drop(&mut self) {
        unsafe {
            opus_decoder_destroy(self.raw.as_ptr());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    #[test]
    fn opus_48khz_stereo_5ms_sine_wave_encode_decode_roundtrip() {
        assert!(libopus_version().contains("libopus"));

        let mut encoder = OpusEncoder::new(OPUS_SAMPLE_RATE_48KHZ, OPUS_STEREO_CHANNELS, 128_000)
            .expect("create 48kHz stereo OpusEncoder");
        let mut decoder = OpusDecoder::new(OPUS_SAMPLE_RATE_48KHZ, OPUS_STEREO_CHANNELS)
            .expect("create 48kHz stereo OpusDecoder");

        assert_eq!(encoder.sample_rate(), 48_000);
        assert_eq!(encoder.channels(), 2);
        assert_eq!(decoder.sample_rate(), 48_000);
        assert_eq!(decoder.channels(), 2);

        // Feed 10 consecutive 5ms (240 samples/ch = 480 i16) 440Hz/880Hz stereo sine frames
        // so the Opus encoder/decoder lookahead settles and produces full-energy output.
        let mut total_compressed_bytes = 0usize;
        let mut last_decoded = Vec::new();
        for frame_idx in 0..10usize {
            let mut pcm = Vec::with_capacity(OPUS_STEREO_5MS_PCM_LEN);
            for i in 0..OPUS_FRAME_SAMPLES_5MS {
                let sample_idx = frame_idx * OPUS_FRAME_SAMPLES_5MS + i;
                let t = (sample_idx as f32) / (OPUS_SAMPLE_RATE_48KHZ as f32);
                let left = (TAU * 440.0 * t).sin() * 16_000.0;
                let right = (TAU * 880.0 * t).sin() * 12_000.0;
                pcm.push(left as i16);
                pcm.push(right as i16);
            }
            assert_eq!(pcm.len(), OPUS_STEREO_5MS_PCM_LEN);

            let packet = encoder.encode_i16(&pcm).expect("encode 5ms stereo frame");
            assert!(!packet.is_empty(), "encoded Opus packet must be non-empty");
            // 5ms stereo raw PCM is 960 bytes; 128kbps Opus should compress well under 250 bytes/frame
            assert!(
                packet.len() < 300,
                "expected compressed Opus frame < 300B, got {}B",
                packet.len()
            );
            total_compressed_bytes += packet.len();

            let decoded = decoder
                .decode_i16(&packet, OPUS_FRAME_SAMPLES_5MS)
                .expect("decode 5ms stereo frame");
            assert_eq!(decoded.len(), OPUS_STEREO_5MS_PCM_LEN);
            last_decoded = decoded;
        }

        assert!(total_compressed_bytes > 100);
        let energy: f64 = last_decoded
            .iter()
            .map(|&s| (s as f64) * (s as f64))
            .sum::<f64>()
            / (last_decoded.len() as f64);
        let rms = energy.sqrt();
        assert!(
            rms > 4_000.0,
            "decoded 440Hz/880Hz sine wave must have strong measurable RMS energy, got {rms}"
        );

        // Verify PLC produces a valid 5ms stereo concealment frame
        let plc = decoder
            .decode_plc_i16(OPUS_FRAME_SAMPLES_5MS)
            .expect("decode PLC frame");
        assert_eq!(plc.len(), OPUS_STEREO_5MS_PCM_LEN);
    }

    #[test]
    fn rejects_invalid_channel_count_and_bitrate() {
        assert!(OpusEncoder::new(48_000, 0, 128_000).is_err());
        assert!(OpusEncoder::new(48_000, 3, 128_000).is_err());
        assert!(OpusEncoder::new(48_000, 2, 0).is_err());
        assert!(OpusDecoder::new(48_000, 0).is_err());
        assert!(OpusDecoder::new(48_000, 5).is_err());
    }
}
