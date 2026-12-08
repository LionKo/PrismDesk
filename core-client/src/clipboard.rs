//! Bidirectional client-side Win32 clipboard synchronization (UTF-8 text + compressed CF_DIB).
//!
//! Uses SHA-256 content-hash deduplication shared between outbound watcher and inbound poller
//! so remote clipboard updates never loop back to the host.

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

pub const MAX_CLIPBOARD_TEXT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CLIPBOARD_DIB_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_CLIPBOARD_WIRE_BYTES: usize = 20 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalClipboardItem {
    pub kind: &'static str, // "text" or "dib_zlib"
    pub hash: String,
    pub wire_data: Vec<u8>,
}

pub fn compute_clipboard_hash(kind: &str, raw_bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(kind.as_bytes());
    hasher.update([0u8]);
    hasher.update(raw_bytes);
    hex::encode(hasher.finalize())
}

pub fn compress_dib(raw_dib: &[u8]) -> Result<Vec<u8>, String> {
    if raw_dib.is_empty() || raw_dib.len() > MAX_CLIPBOARD_DIB_BYTES {
        return Err("DIB size out of bounds".to_string());
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(raw_dib)
        .map_err(|e| format!("compress DIB failed: {e}"))?;
    let out = enc
        .finish()
        .map_err(|e| format!("finish DIB compress failed: {e}"))?;
    if out.len() > MAX_CLIPBOARD_WIRE_BYTES {
        return Err("compressed DIB exceeds wire limit".to_string());
    }
    Ok(out)
}

pub fn decompress_dib(compressed: &[u8]) -> Result<Vec<u8>, String> {
    if compressed.is_empty() || compressed.len() > MAX_CLIPBOARD_WIRE_BYTES {
        return Err("compressed DIB invalid size".to_string());
    }
    let decoder = ZlibDecoder::new(compressed);
    let mut limited = decoder.take((MAX_CLIPBOARD_DIB_BYTES as u64) + 1);
    let mut out = Vec::new();
    limited
        .read_to_end(&mut out)
        .map_err(|e| format!("decompress DIB failed: {e}"))?;
    if out.is_empty() || out.len() > MAX_CLIPBOARD_DIB_BYTES {
        return Err("decompressed DIB out of bounds".to_string());
    }
    Ok(out)
}

pub fn local_clipboard_sequence_number() -> u32 {
    #[cfg(windows)]
    {
        windows_impl::get_clipboard_seq()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

pub fn read_local_clipboard() -> Option<LocalClipboardItem> {
    #[cfg(windows)]
    {
        windows_impl::read_clipboard()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub fn write_local_clipboard(kind: &str, wire_data: &[u8]) -> Result<String, String> {
    match kind {
        "text" => {
            if wire_data.len() > MAX_CLIPBOARD_TEXT_BYTES {
                return Err("remote clipboard text exceeds 4MB limit".to_string());
            }
            let text = std::str::from_utf8(wire_data)
                .map_err(|_| "remote clipboard text is not valid UTF-8".to_string())?;
            let hash = compute_clipboard_hash("text", text.as_bytes());
            #[cfg(windows)]
            windows_impl::write_clipboard_text(text)?;
            Ok(hash)
        }
        "dib_zlib" => {
            let raw_dib = decompress_dib(wire_data)?;
            let hash = compute_clipboard_hash("dib_zlib", &raw_dib);
            #[cfg(windows)]
            windows_impl::write_clipboard_dib(&raw_dib)?;
            Ok(hash)
        }
        other => Err(format!("unsupported remote clipboard kind '{other}'")),
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use std::time::Duration;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
    };

    const CF_DIB: u32 = 8;
    const CF_UNICODETEXT: u32 = 13;

    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open() -> Result<Self, String> {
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

    pub fn read_clipboard() -> Option<LocalClipboardItem> {
        let _guard = ClipboardGuard::open().ok()?;
        unsafe {
            if IsClipboardFormatAvailable(CF_UNICODETEXT).is_ok() {
                if let Ok(handle) = GetClipboardData(CF_UNICODETEXT) {
                    let hmem = HGLOBAL(handle.0);
                    let size = GlobalSize(hmem);
                    if size >= 2 && size <= MAX_CLIPBOARD_TEXT_BYTES * 2 {
                        let ptr = GlobalLock(hmem) as *const u16;
                        if !ptr.is_null() {
                            let units = size / 2;
                            let slice = std::slice::from_raw_parts(ptr, units);
                            let nul = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                            let text = String::from_utf16_lossy(&slice[..nul]);
                            let _ = GlobalUnlock(hmem);
                            if !text.is_empty() && text.len() <= MAX_CLIPBOARD_TEXT_BYTES {
                                let bytes = text.into_bytes();
                                let hash = compute_clipboard_hash("text", &bytes);
                                return Some(LocalClipboardItem {
                                    kind: "text",
                                    hash,
                                    wire_data: bytes,
                                });
                            }
                        }
                    }
                }
            }

            if IsClipboardFormatAvailable(CF_DIB).is_ok() {
                if let Ok(handle) = GetClipboardData(CF_DIB) {
                    let hmem = HGLOBAL(handle.0);
                    let size = GlobalSize(hmem);
                    if size >= 40 && size <= MAX_CLIPBOARD_DIB_BYTES {
                        let ptr = GlobalLock(hmem) as *const u8;
                        if !ptr.is_null() {
                            let raw_dib = std::slice::from_raw_parts(ptr, size).to_vec();
                            let _ = GlobalUnlock(hmem);
                            let hash = compute_clipboard_hash("dib_zlib", &raw_dib);
                            if let Ok(compressed) = compress_dib(&raw_dib) {
                                return Some(LocalClipboardItem {
                                    kind: "dib_zlib",
                                    hash,
                                    wire_data: compressed,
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
            EmptyClipboard().map_err(|e| format!("EmptyClipboard: {e}"))?;
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len)
                .map_err(|e| format!("GlobalAlloc: {e}"))?;
            let ptr = GlobalLock(hmem) as *mut u16;
            if ptr.is_null() {
                let _ = GlobalFree(hmem);
                return Err("GlobalLock returned null".to_string());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(hmem);
            if let Err(e) = SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0)) {
                let _ = GlobalFree(hmem);
                return Err(format!("SetClipboardData(CF_UNICODETEXT): {e}"));
            }
        }
        Ok(())
    }

    pub fn write_clipboard_dib(dib: &[u8]) -> Result<(), String> {
        let _guard = ClipboardGuard::open()?;
        unsafe {
            EmptyClipboard().map_err(|e| format!("EmptyClipboard: {e}"))?;
            let hmem = GlobalAlloc(GMEM_MOVEABLE, dib.len())
                .map_err(|e| format!("GlobalAlloc: {e}"))?;
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                let _ = GlobalFree(hmem);
                return Err("GlobalLock returned null".to_string());
            }
            std::ptr::copy_nonoverlapping(dib.as_ptr(), ptr, dib.len());
            let _ = GlobalUnlock(hmem);
            if let Err(e) = SetClipboardData(CF_DIB, HANDLE(hmem.0)) {
                let _ = GlobalFree(hmem);
                return Err(format!("SetClipboardData(CF_DIB): {e}"));
            }
        }
        Ok(())
    }
}
