//! Bidirectional Win32 clipboard synchronization (UTF-8 text + zlib-compressed CF_DIB images)
//! plus `CF_HDROP` copied-file inspection for Host -> Client file downloads.
//!
//! Includes SHA-256 content-hash deduplication so remote writes never echo back in a loop.

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub const MAX_CLIPBOARD_TEXT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CLIPBOARD_DIB_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_CLIPBOARD_WIRE_BYTES: usize = 20 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardKind {
    Text,
    DibZlib,
    RichZlib,
}

impl ClipboardKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::DibZlib => "dib_zlib",
            Self::RichZlib => "rich_zlib",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "text" => Some(Self::Text),
            "dib_zlib" => Some(Self::DibZlib),
            "rich_zlib" => Some(Self::RichZlib),
            _ => None,
        }
    }
}

/// Multi-format rich clipboard bundle serialized as JSON + zlib when HTML / RTF / PNG
/// formats are present alongside or instead of plain text.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct RichClipboardBundle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtf: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub png: Option<Vec<u8>>,
}

impl RichClipboardBundle {
    pub fn has_rich_format(&self) -> bool {
        self.html.is_some() || self.rtf.is_some() || self.png.is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_none() && !self.has_rich_format()
    }

    pub fn encode_zlib(&self) -> Result<Vec<u8>, String> {
        let json = serde_json::to_vec(self).map_err(|e| format!("serialize rich clipboard: {e}"))?;
        if json.len() > MAX_CLIPBOARD_DIB_BYTES {
            return Err("rich clipboard bundle exceeds 32MB limit".to_string());
        }
        compress_dib(&json)
    }

    pub fn decode_zlib(wire_data: &[u8]) -> Result<Self, String> {
        let json = decompress_dib(wire_data)?;
        serde_json::from_slice(&json).map_err(|e| format!("parse rich clipboard: {e}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardPayload {
    pub kind: ClipboardKind,
    pub hash: String,
    pub data: Vec<u8>,
}

/// Computes a deterministic SHA-256 hex digest over `(kind, data)` for loop prevention.
pub fn compute_clipboard_hash(kind: ClipboardKind, data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(kind.as_str().as_bytes());
    hasher.update([0u8]);
    hasher.update(data);
    hex::encode(hasher.finalize())
}

pub fn compress_dib(raw_dib: &[u8]) -> Result<Vec<u8>, String> {
    if raw_dib.is_empty() || raw_dib.len() > MAX_CLIPBOARD_DIB_BYTES {
        return Err("clipboard DIB empty or exceeds 32MB limit".to_string());
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(raw_dib)
        .map_err(|e| format!("zlib compress DIB failed: {e}"))?;
    let out = enc
        .finish()
        .map_err(|e| format!("zlib finish DIB failed: {e}"))?;
    if out.len() > MAX_CLIPBOARD_WIRE_BYTES {
        return Err("compressed clipboard DIB exceeds 20MB wire limit".to_string());
    }
    Ok(out)
}

pub fn decompress_dib(compressed: &[u8]) -> Result<Vec<u8>, String> {
    if compressed.is_empty() || compressed.len() > MAX_CLIPBOARD_WIRE_BYTES {
        return Err("compressed DIB payload invalid size".to_string());
    }
    let decoder = ZlibDecoder::new(compressed);
    let mut limited = decoder.take((MAX_CLIPBOARD_DIB_BYTES as u64) + 1);
    let mut out = Vec::new();
    limited
        .read_to_end(&mut out)
        .map_err(|e| format!("zlib decompress DIB failed: {e}"))?;
    if out.is_empty() || out.len() > MAX_CLIPBOARD_DIB_BYTES {
        return Err("decompressed DIB empty or exceeds 32MB limit".to_string());
    }
    Ok(out)
}

#[derive(Default)]
struct ClipboardSyncState {
    last_applied_hash: Option<String>,
    last_read_seq: u32,
    cached_payload: Option<ClipboardPayload>,
}

/// Host clipboard coordinator supporting bidirectional sync without feedback loops.
#[derive(Clone, Default)]
pub struct HostClipboardManager {
    state: Arc<Mutex<ClipboardSyncState>>,
}

impl HostClipboardManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads the current host OS clipboard if it differs from `since_hash` and wasn't
    /// just written by the remote client.
    pub fn read_if_different(&self, since_hash: Option<&str>) -> Option<ClipboardPayload> {
        let current_seq = os_clipboard_sequence_number();
        {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if current_seq != 0 && guard.last_read_seq == current_seq {
                if let Some(ref cached) = guard.cached_payload {
                    if since_hash.is_some_and(|h| h == cached.hash)
                        || guard.last_applied_hash.as_deref() == Some(cached.hash.as_str())
                    {
                        return None;
                    }
                    return Some(cached.clone());
                }
                return None;
            }
        }

        let payload = read_os_clipboard();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.last_read_seq = current_seq;
        guard.cached_payload = payload.clone();

        let p = payload?;
        if guard.last_applied_hash.as_deref() == Some(p.hash.as_str()) {
            return None;
        }
        if since_hash.is_some_and(|h| h == p.hash) {
            return None;
        }
        Some(p)
    }

    /// Applies clipboard content received from the remote client onto the host OS clipboard,
    /// recording its hash first so polling never echoes it back.
    pub fn apply_from_client(
        &self,
        kind: ClipboardKind,
        wire_data: &[u8],
    ) -> Result<String, String> {
        match kind {
            ClipboardKind::Text => {
                if wire_data.len() > MAX_CLIPBOARD_TEXT_BYTES {
                    return Err("clipboard text exceeds 4MB limit".to_string());
                }
                let text = std::str::from_utf8(wire_data)
                    .map_err(|_| "clipboard text is not valid UTF-8".to_string())?;
                let hash = compute_clipboard_hash(ClipboardKind::Text, text.as_bytes());
                {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.last_applied_hash = Some(hash.clone());
                }
                write_os_clipboard_text(text)?;
                let seq = os_clipboard_sequence_number();
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.last_read_seq = seq;
                guard.cached_payload = Some(ClipboardPayload {
                    kind: ClipboardKind::Text,
                    hash: hash.clone(),
                    data: text.as_bytes().to_vec(),
                });
                Ok(hash)
            }
            ClipboardKind::DibZlib => {
                let raw_dib = decompress_dib(wire_data)?;
                let hash = compute_clipboard_hash(ClipboardKind::DibZlib, &raw_dib);
                {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.last_applied_hash = Some(hash.clone());
                }
                write_os_clipboard_dib(&raw_dib)?;
                let seq = os_clipboard_sequence_number();
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.last_read_seq = seq;
                guard.cached_payload = Some(ClipboardPayload {
                    kind: ClipboardKind::DibZlib,
                    hash: hash.clone(),
                    data: wire_data.to_vec(),
                });
                Ok(hash)
            }
            ClipboardKind::RichZlib => {
                let bundle = RichClipboardBundle::decode_zlib(wire_data)?;
                if bundle.is_empty() {
                    return Err("rich clipboard bundle is empty".to_string());
                }
                let canonical = serde_json::to_vec(&bundle)
                    .map_err(|e| format!("canonicalize rich clipboard: {e}"))?;
                let hash = compute_clipboard_hash(ClipboardKind::RichZlib, &canonical);
                {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.last_applied_hash = Some(hash.clone());
                }
                write_os_clipboard_rich(&bundle)?;
                let seq = os_clipboard_sequence_number();
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.last_read_seq = seq;
                guard.cached_payload = Some(ClipboardPayload {
                    kind: ClipboardKind::RichZlib,
                    hash: hash.clone(),
                    data: wire_data.to_vec(),
                });
                Ok(hash)
            }
        }
    }

    /// Reads any file paths currently copied to the host clipboard (`CF_HDROP`).
    pub fn read_copied_files(&self) -> Vec<PathBuf> {
        read_os_clipboard_files()
    }
}

fn os_clipboard_sequence_number() -> u32 {
    #[cfg(windows)]
    {
        windows_impl::get_clipboard_seq()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

fn read_os_clipboard() -> Option<ClipboardPayload> {
    #[cfg(windows)]
    {
        windows_impl::read_clipboard()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn write_os_clipboard_text(text: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_impl::write_clipboard_text(text)
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        Ok(())
    }
}

fn write_os_clipboard_dib(dib: &[u8]) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_impl::write_clipboard_dib(dib)
    }
    #[cfg(not(windows))]
    {
        let _ = dib;
        Ok(())
    }
}

fn write_os_clipboard_rich(bundle: &RichClipboardBundle) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows_impl::write_clipboard_rich(bundle)
    }
    #[cfg(not(windows))]
    {
        let _ = bundle;
        Ok(())
    }
}

fn read_os_clipboard_files() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        windows_impl::read_clipboard_files()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::time::Duration;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, OpenInputDesktop, SetThreadDesktop, DESKTOP_ACCESS_FLAGS,
    };
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

    const CF_DIB: u32 = 8;
    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;

    fn register_format(name: &str) -> u32 {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) }
    }

    fn owner_marker_format() -> u32 {
        static FMT: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        *FMT.get_or_init(|| register_format("PrismDeskClipboardOwner"))
    }

    fn html_format() -> u32 {
        static FMT: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        *FMT.get_or_init(|| register_format("HTML Format"))
    }

    fn rtf_format() -> u32 {
        static FMT: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        *FMT.get_or_init(|| register_format("Rich Text Format"))
    }

    fn png_format() -> u32 {
        static FMT: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        *FMT.get_or_init(|| register_format("PNG"))
    }

    unsafe fn set_raw_clipboard_bytes(fmt: u32, bytes: &[u8]) -> Result<(), String> {
        if fmt == 0 || bytes.is_empty() {
            return Ok(());
        }
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes.len())
            .map_err(|e| format!("GlobalAlloc(fmt={fmt}): {e}"))?;
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(hmem));
            return Err("GlobalLock returned null".to_string());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        let _ = GlobalUnlock(hmem);
        if let Err(e) = SetClipboardData(fmt, Some(HANDLE(hmem.0))) {
            let _ = GlobalFree(Some(hmem));
            return Err(format!("SetClipboardData(fmt={fmt}): {e}"));
        }
        Ok(())
    }

    unsafe fn read_raw_clipboard_bytes(fmt: u32, max_bytes: usize) -> Option<Vec<u8>> {
        if fmt == 0 || IsClipboardFormatAvailable(fmt).is_err() {
            return None;
        }
        let handle = GetClipboardData(fmt).ok()?;
        let hmem = HGLOBAL(handle.0);
        let size = GlobalSize(hmem);
        if size == 0 || size > max_bytes {
            return None;
        }
        let ptr = GlobalLock(hmem) as *const u8;
        if ptr.is_null() {
            return None;
        }
        let data = std::slice::from_raw_parts(ptr, size).to_vec();
        let _ = GlobalUnlock(hmem);
        Some(data)
    }

    fn attach_input_desktop_best_effort() {
        unsafe {
            const ACCESS: u32 = 0x01FF;
            if let Ok(desk) = OpenInputDesktop(Default::default(), false, DESKTOP_ACCESS_FLAGS(ACCESS))
            {
                let _ = SetThreadDesktop(desk);
                let _ = CloseDesktop(desk);
            }
        }
    }

    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open() -> Result<Self, String> {
            attach_input_desktop_best_effort();
            for _ in 0..6 {
                if unsafe { OpenClipboard(None).is_ok() } {
                    return Ok(Self);
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err("OpenClipboard failed (clipboard busy)".to_string())
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    pub fn get_clipboard_seq() -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    pub fn read_clipboard() -> Option<ClipboardPayload> {
        let _guard = ClipboardGuard::open().ok()?;
        unsafe {
            // Skip clipboard writes stamped with our own private owner marker to prevent echo loops.
            let marker_fmt = owner_marker_format();
            if marker_fmt != 0 && IsClipboardFormatAvailable(marker_fmt).is_ok() {
                return None;
            }

            let text_opt = if IsClipboardFormatAvailable(CF_UNICODETEXT).is_ok() {
                GetClipboardData(CF_UNICODETEXT).ok().and_then(|handle| {
                    let hmem = HGLOBAL(handle.0);
                    let size = GlobalSize(hmem);
                    if !(2..=MAX_CLIPBOARD_TEXT_BYTES * 2).contains(&size) {
                        return None;
                    }
                    let ptr = GlobalLock(hmem) as *const u16;
                    if ptr.is_null() {
                        return None;
                    }
                    let slice = std::slice::from_raw_parts(ptr, size / 2);
                    let nul = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                    let text = String::from_utf16_lossy(&slice[..nul]);
                    let _ = GlobalUnlock(hmem);
                    if !text.is_empty() && text.len() <= MAX_CLIPBOARD_TEXT_BYTES {
                        Some(text)
                    } else {
                        None
                    }
                })
            } else {
                None
            };

            let html_opt = read_raw_clipboard_bytes(html_format(), MAX_CLIPBOARD_TEXT_BYTES);
            let rtf_opt = read_raw_clipboard_bytes(rtf_format(), MAX_CLIPBOARD_TEXT_BYTES);
            let png_opt = read_raw_clipboard_bytes(png_format(), MAX_CLIPBOARD_WIRE_BYTES);

            // When HTML / RTF / PNG rich formats exist, bundle them together for Office/browser fidelity.
            if html_opt.is_some() || rtf_opt.is_some() || png_opt.is_some() {
                let bundle = RichClipboardBundle {
                    text: text_opt.clone(),
                    html: html_opt,
                    rtf: rtf_opt,
                    png: png_opt,
                };
                if let (Ok(canonical), Ok(compressed)) =
                    (serde_json::to_vec(&bundle), bundle.encode_zlib())
                {
                    let hash = compute_clipboard_hash(ClipboardKind::RichZlib, &canonical);
                    return Some(ClipboardPayload {
                        kind: ClipboardKind::RichZlib,
                        hash,
                        data: compressed,
                    });
                }
            }

            if let Some(text) = text_opt {
                let bytes = text.into_bytes();
                let hash = compute_clipboard_hash(ClipboardKind::Text, &bytes);
                return Some(ClipboardPayload {
                    kind: ClipboardKind::Text,
                    hash,
                    data: bytes,
                });
            }

            // Fallback to CF_DIB bitmap image
            if IsClipboardFormatAvailable(CF_DIB).is_ok() {
                if let Ok(handle) = GetClipboardData(CF_DIB) {
                    let hmem = HGLOBAL(handle.0);
                    let size = GlobalSize(hmem);
                    if size >= 40 && size <= MAX_CLIPBOARD_DIB_BYTES {
                        let ptr = GlobalLock(hmem) as *const u8;
                        if !ptr.is_null() {
                            let raw_dib = std::slice::from_raw_parts(ptr, size).to_vec();
                            let _ = GlobalUnlock(hmem);
                            let hash = compute_clipboard_hash(ClipboardKind::DibZlib, &raw_dib);
                            if let Ok(compressed) = compress_dib(&raw_dib) {
                                return Some(ClipboardPayload {
                                    kind: ClipboardKind::DibZlib,
                                    hash,
                                    data: compressed,
                                });
                            }
                        }
                    }
                }
            }
        }
        None
    }

    pub fn write_clipboard_text(text: &str) -> Result<(), String> {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = wide.len() * std::mem::size_of::<u16>();
        let _guard = ClipboardGuard::open()?;
        unsafe {
            EmptyClipboard().map_err(|e| format!("EmptyClipboard failed: {e}"))?;
            // Place private owner marker FIRST so partial write failures never trigger feedback loops.
            let _ = set_raw_clipboard_bytes(owner_marker_format(), b"1");
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len)
                .map_err(|e| format!("GlobalAlloc failed: {e}"))?;
            let ptr = GlobalLock(hmem) as *mut u16;
            if ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err("GlobalLock returned null".to_string());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(hmem);
            if let Err(e) = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))) {
                let _ = GlobalFree(Some(hmem));
                return Err(format!("SetClipboardData(CF_UNICODETEXT) failed: {e}"));
            }
        }
        Ok(())
    }

    pub fn write_clipboard_dib(dib: &[u8]) -> Result<(), String> {
        let _guard = ClipboardGuard::open()?;
        unsafe {
            EmptyClipboard().map_err(|e| format!("EmptyClipboard failed: {e}"))?;
            let _ = set_raw_clipboard_bytes(owner_marker_format(), b"1");
            set_raw_clipboard_bytes(CF_DIB, dib)?;
        }
        Ok(())
    }

    pub fn write_clipboard_rich(bundle: &RichClipboardBundle) -> Result<(), String> {
        let _guard = ClipboardGuard::open()?;
        unsafe {
            EmptyClipboard().map_err(|e| format!("EmptyClipboard failed: {e}"))?;
            let _ = set_raw_clipboard_bytes(owner_marker_format(), b"1");
            if let Some(ref text) = bundle.text {
                let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                let bytes = std::slice::from_raw_parts(
                    wide.as_ptr() as *const u8,
                    wide.len() * std::mem::size_of::<u16>(),
                );
                set_raw_clipboard_bytes(CF_UNICODETEXT, bytes)?;
            }
            if let Some(ref html) = bundle.html {
                let _ = set_raw_clipboard_bytes(html_format(), html);
            }
            if let Some(ref rtf) = bundle.rtf {
                let _ = set_raw_clipboard_bytes(rtf_format(), rtf);
            }
            if let Some(ref png) = bundle.png {
                let _ = set_raw_clipboard_bytes(png_format(), png);
            }
        }
        Ok(())
    }

    pub fn read_clipboard_files() -> Vec<PathBuf> {
        let Ok(_guard) = ClipboardGuard::open() else {
            return Vec::new();
        };
        let mut results = Vec::new();
        unsafe {
            if IsClipboardFormatAvailable(CF_HDROP).is_err() {
                return results;
            }
            let Ok(handle) = GetClipboardData(CF_HDROP) else {
                return results;
            };
            let hdrop = HDROP(handle.0);
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
            for idx in 0..count.min(50) {
                let len = DragQueryFileW(hdrop, idx, None);
                if len == 0 || len > 4096 {
                    continue;
                }
                let mut buf = vec![0u16; (len as usize) + 1];
                let copied = DragQueryFileW(hdrop, idx, Some(&mut buf));
                if copied > 0 {
                    let s = OsString::from_wide(&buf[..copied as usize]);
                    let p = PathBuf::from(s);
                    if p.is_file() || p.is_dir() {
                        results.push(p);
                    }
                }
            }
        }
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_zlib_roundtrip_and_hash_consistency() {
        let mut fake_dib = vec![0u8; 40 + 64 * 64 * 4];
        fake_dib[0] = 40;
        for (i, b) in fake_dib[40..].iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        let compressed = compress_dib(&fake_dib).expect("compress dib");
        assert!(compressed.len() < fake_dib.len());
        let restored = decompress_dib(&compressed).expect("decompress dib");
        assert_eq!(restored, fake_dib);

        let h1 = compute_clipboard_hash(ClipboardKind::DibZlib, &fake_dib);
        let h2 = compute_clipboard_hash(ClipboardKind::DibZlib, &restored);
        assert_eq!(h1, h2);
        assert_ne!(h1, compute_clipboard_hash(ClipboardKind::Text, &fake_dib));
    }

    #[test]
    fn rich_clipboard_bundle_roundtrips_html_rtf_png_and_text() {
        let bundle = RichClipboardBundle {
            text: Some("Hello Office".into()),
            html: Some(b"<b>Hello Office</b>".to_vec()),
            rtf: Some(br"{\rtf1 Hello}".to_vec()),
            png: Some(vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
        };
        assert!(bundle.has_rich_format());
        let wire = bundle.encode_zlib().expect("encode rich");
        let decoded = RichClipboardBundle::decode_zlib(&wire).expect("decode rich");
        assert_eq!(decoded, bundle);
        assert_eq!(ClipboardKind::parse("rich_zlib"), Some(ClipboardKind::RichZlib));
    }
}
