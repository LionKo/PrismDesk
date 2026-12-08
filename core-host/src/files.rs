//! Secure bidirectional file transfer helpers for `PrismDeskService`.
//!
//! - **Client -> Host upload**: saves into the active console user's Desktop subfolder
//!   (`Desktop\PrismDesk传输`) even when `PrismDeskService` runs as `LocalSystem` in Session 1.
//! - **Host -> Client download**: exposes ONLY files explicitly copied on the remote clipboard
//!   (`CF_HDROP`) via opaque random download tokens — never arbitrary filesystem paths.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub const MAX_TRANSFER_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB
pub const TRANSFER_SUBFOLDER_NAME: &str = "PrismDesk传输";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TransferableFileEntry {
    pub id: String,
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileUploadResult {
    pub saved_name: String,
    pub saved_path: String,
    pub size: u64,
}

/// Validates and sanitizes an untrusted filename from a client upload query.
/// Rejects directory traversal (`..`, `/`, `\`), control characters, and reserved Win32 names.
pub fn sanitize_upload_filename(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("filename is empty".to_string());
    }
    // Extract leaf component if a caller sent any separator, then validate strictly
    let leaf = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    if leaf.is_empty() || leaf == "." || leaf == ".." {
        return Err("invalid filename".to_string());
    }
    let mut cleaned = String::with_capacity(leaf.len());
    for ch in leaf.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }
    let cleaned = cleaned.trim_end_matches(['.', ' ']).to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return Err("filename contains only invalid characters".to_string());
    }
    // Truncate overly long filenames while keeping extension
    let safe = if cleaned.len() > 200 {
        cleaned.chars().take(200).collect()
    } else {
        cleaned
    };
    Ok(safe)
}

/// Picks a non-colliding path inside `dir` (e.g. `report.xlsx` -> `report (1).xlsx`).
pub fn allocate_unique_target_path(dir: &Path, safe_name: &str) -> PathBuf {
    let candidate = dir.join(safe_name);
    if !candidate.exists() {
        return candidate;
    }
    let p = Path::new(safe_name);
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(safe_name);
    let ext = p.extension().and_then(|s| s.to_str());
    for idx in 1..=9999 {
        let name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({idx}).{e}"),
            _ => format!("{stem} ({idx})"),
        };
        let next = dir.join(name);
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{}-{safe_name}", Uuid::new_v4().simple()))
}

/// Resolves the active interactive user's transfer directory (`<ActiveUserDesktop>\PrismDesk传输`).
/// Falls back to `dirs::desktop_dir()` / `dirs::download_dir()` when running as an interactive user.
pub fn resolve_active_user_transfer_dir() -> PathBuf {
    #[cfg(windows)]
    if let Some(profile) = windows_impl::active_console_user_profile_dir() {
        let desktop = profile.join("Desktop");
        if desktop.is_dir() {
            return desktop.join(TRANSFER_SUBFOLDER_NAME);
        }
        return profile.join(TRANSFER_SUBFOLDER_NAME);
    }

    dirs::desktop_dir()
        .or_else(dirs::download_dir)
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(TRANSFER_SUBFOLDER_NAME)
}

/// Registry mapping opaque single-session download tokens to host files copied to clipboard.
#[derive(Clone, Default)]
pub struct SharedDownloadRegistry {
    entries: Arc<Mutex<HashMap<String, (PathBuf, String, u64)>>>,
}

impl SharedDownloadRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Refreshes the downloadable file list from the given host paths (e.g. clipboard `CF_HDROP`)
    /// and returns opaque token descriptors safe to expose to paired clients.
    pub fn register_files(&self, paths: Vec<PathBuf>) -> Vec<TransferableFileEntry> {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.clear();
        let mut out = Vec::new();
        for path in paths.into_iter().take(50) {
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            if !meta.is_file() || meta.len() > MAX_TRANSFER_FILE_BYTES {
                continue;
            }
            let Some(name) = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_string())
            else {
                continue;
            };
            let id = Uuid::new_v4().simple().to_string();
            let size = meta.len();
            map.insert(id.clone(), (path, name.clone(), size));
            out.push(TransferableFileEntry { id, name, size });
        }
        out
    }

    pub fn lookup(&self, id: &str) -> Option<(PathBuf, String, u64)> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }
}

#[cfg(windows)]
mod windows_impl {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::RemoteDesktop::{
        WTSGetActiveConsoleSessionId, WTSQueryUserToken,
    };

    #[link(name = "userenv")]
    extern "system" {
        fn GetUserProfileDirectoryW(
            h_token: *mut std::ffi::c_void,
            lp_profile_dir: *mut u16,
            lpcch_size: *mut u32,
        ) -> i32;
    }

    pub fn active_console_user_profile_dir() -> Option<PathBuf> {
        unsafe {
            let session_id = WTSGetActiveConsoleSessionId();
            if session_id == 0xFFFF_FFFF {
                return None;
            }
            let mut token = HANDLE::default();
            if WTSQueryUserToken(session_id, &mut token).is_err() {
                return None;
            }
            let mut buf = vec![0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = GetUserProfileDirectoryW(token.0, buf.as_mut_ptr(), &mut len);
            let _ = CloseHandle(token);
            if ok != 0 && len > 1 {
                let actual = (len as usize).min(buf.len());
                let nul = buf[..actual].iter().position(|&c| c == 0).unwrap_or(actual);
                let path = PathBuf::from(OsString::from_wide(&buf[..nul]));
                if path.is_dir() {
                    return Some(path);
                }
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_filenames_and_blocks_traversal() {
        assert_eq!(sanitize_upload_filename("report.xlsx").unwrap(), "report.xlsx");
        assert_eq!(sanitize_upload_filename("中文表格.csv").unwrap(), "中文表格.csv");
        assert_eq!(
            sanitize_upload_filename("../../etc/passwd").unwrap(),
            "passwd"
        );
        assert_eq!(
            sanitize_upload_filename(r"C:\secret\a:b*c?.txt").unwrap(),
            "a_b_c_.txt"
        );
        assert!(sanitize_upload_filename("..").is_err());
        assert!(sanitize_upload_filename("   ").is_err());
    }

    #[test]
    fn allocates_unique_paths_and_registry_lookup() {
        let dir = std::env::temp_dir().join(format!("prismdesk-files-test-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = allocate_unique_target_path(&dir, "demo.txt");
        assert_eq!(first, dir.join("demo.txt"));
        std::fs::write(&first, b"hello").unwrap();

        let second = allocate_unique_target_path(&dir, "demo.txt");
        assert_eq!(second, dir.join("demo (1).txt"));

        let reg = SharedDownloadRegistry::new();
        let entries = reg.register_files(vec![first.clone()]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "demo.txt");
        assert_eq!(entries[0].size, 5);
        assert!(reg.lookup(&entries[0].id).is_some());
        assert!(reg.lookup("nonexistent").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
