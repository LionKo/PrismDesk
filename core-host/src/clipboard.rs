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
}

impl ClipboardKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::DibZlib => "dib_zlib",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "text" => Some(Self::Text),
            "dib_zlib" => Some(Self::DibZlib),
            _ => None,
        }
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
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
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
            // Prefer Unicode text first when present
            if IsClipboardFormatAvailable(CF_UNICODETEXT).is_ok() {
                if let Ok(handle) = GetClipboardData(CF_UNICODETEXT) {
                    let hmem = HGLOBAL(handle.0);
                    let size = GlobalSize(hmem);
                    if size >= 2 && size <= MAX_CLIPBOARD_TEXT_BYTES * 2 {
                        let ptr = GlobalLock(hmem) as *const u16;
                        if !ptr.is_null() {
                            let max_units = size / 2;
                            let slice = std::slice::from_raw_parts(ptr, max_units);
                            let nul = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                            let text = String::from_utf16_lossy(&slice[..nul]);
                            let _ = GlobalUnlock(hmem);
                            if !text.is_empty() && text.len() <= MAX_CLIPBOARD_TEXT_BYTES {
                                let bytes = text.into_bytes();
                                let hash = compute_clipboard_hash(ClipboardKind::Text, &bytes);
                                return Some(ClipboardPayload {
                                    kind: ClipboardKind::Text,
                                    hash,
                                    data: bytes,
                                });
                            }
                        }
                    }
                }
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
            let hmem = GlobalAlloc(GMEM_MOVEABLE, dib.len())
                .map_err(|e| format!("GlobalAlloc failed: {e}"))?;
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err("GlobalLock returned null".to_string());
            }
            std::ptr::copy_nonoverlapping(dib.as_ptr(), ptr, dib.len());
            let _ = GlobalUnlock(hmem);
            if let Err(e) = SetClipboardData(CF_DIB, Some(HANDLE(hmem.0))) {
                let _ = GlobalFree(Some(hmem));
                return Err(format!("SetClipboardData(CF_DIB) failed: {e}"));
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
                    if p.is_file() {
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
}
