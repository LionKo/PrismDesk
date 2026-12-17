use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

const MAX_RAW_WALLPAPER_BYTES: u64 = 25 * 1024 * 1024;
const MAX_FALLBACK_RAW_BYTES: usize = 2 * 1024 * 1024;
const TARGET_MAX_WIDTH: u32 = 960;
const TARGET_MAX_HEIGHT: u32 = 540;

#[derive(Debug, Clone)]
pub struct WallpaperSnapshot {
    pub etag: String,
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SourceFingerprint {
    path: PathBuf,
    modified_ms: u128,
    file_len: u64,
}

struct CachedWallpaper {
    source: SourceFingerprint,
    snapshot: WallpaperSnapshot,
}

static WALLPAPER_CACHE: OnceLock<Mutex<Option<CachedWallpaper>>> = OnceLock::new();

pub fn fit_within_bounds(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 {
        return (max_w.max(1), max_h.max(1));
    }
    if src_w <= max_w && src_h <= max_h {
        return (src_w, src_h);
    }
    let scale_w = max_w as f64 / src_w as f64;
    let scale_h = max_h as f64 / src_h as f64;
    let scale = scale_w.min(scale_h);
    let out_w = ((src_w as f64 * scale).round() as u32).clamp(1, max_w);
    let out_h = ((src_h as f64 * scale).round() as u32).clamp(1, max_h);
    (out_w, out_h)
}

pub fn detect_image_content_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("image/jpeg");
    }
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("image/png");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

fn short_sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let full = hex::encode(digest);
    full[..16].to_string()
}

fn fingerprint_file(path: &Path) -> Option<SourceFingerprint> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_RAW_WALLPAPER_BYTES {
        return None;
    }
    let modified_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    Some(SourceFingerprint {
        path: path.to_path_buf(),
        modified_ms,
        file_len: meta.len(),
    })
}

/// Returns the host's current desktop/lock-screen wallpaper resized to a compact JPEG
/// with in-memory fingerprint caching. Never captures live desktop windows.
pub fn get_host_wallpaper_cached() -> Option<WallpaperSnapshot> {
    let candidates = discover_wallpaper_candidates();
    let source = candidates.iter().find_map(|p| fingerprint_file(p))?;

    let cache = WALLPAPER_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some(entry) = guard.as_ref() {
            if entry.source == source {
                return Some(entry.snapshot.clone());
            }
        }
    }

    let snapshot = load_and_encode_wallpaper(&source.path)?;

    if let Ok(mut guard) = cache.lock() {
        *guard = Some(CachedWallpaper {
            source,
            snapshot: snapshot.clone(),
        });
    }

    Some(snapshot)
}

fn load_and_encode_wallpaper(path: &Path) -> Option<WallpaperSnapshot> {
    #[cfg(windows)]
    {
        if let Some(jpeg) = wic_resize_to_jpeg(path, TARGET_MAX_WIDTH, TARGET_MAX_HEIGHT) {
            if !jpeg.is_empty() {
                let etag = short_sha256_hex(&jpeg);
                return Some(WallpaperSnapshot {
                    etag,
                    content_type: "image/jpeg",
                    bytes: jpeg,
                });
            }
        }
    }

    let raw = std::fs::read(path).ok()?;
    if raw.len() > MAX_FALLBACK_RAW_BYTES {
        return None;
    }
    let content_type = detect_image_content_type(&raw)?;
    let etag = short_sha256_hex(&raw);
    Some(WallpaperSnapshot {
        etag,
        content_type,
        bytes: raw,
    })
}

#[cfg(not(windows))]
fn discover_wallpaper_candidates() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(windows)]
fn discover_wallpaper_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();

    // 1. Active console user's desktop TranscodedWallpaper (works even when running as LocalSystem service)
    if let Some(roaming) = active_console_user_roaming_appdata() {
        push_unique(
            &mut out,
            roaming
                .join("Microsoft")
                .join("Windows")
                .join("Themes")
                .join("TranscodedWallpaper"),
        );
    }

    // 2. Current process user's TranscodedWallpaper (standalone user-mode host)
    if let Some(roaming) = dirs::data_dir() {
        push_unique(
            &mut out,
            roaming
                .join("Microsoft")
                .join("Windows")
                .join("Themes")
                .join("TranscodedWallpaper"),
        );
    }

    // 3. SPI_GETDESKWALLPAPER (explicit wallpaper path)
    if let Some(spi_path) = query_spi_desktop_wallpaper() {
        push_unique(&mut out, spi_path);
    }

    // 4. Windows Lockscreen Spotlight (HKLM\...\LogonUI\Creative\...\landscapeImage)
    for spotlight in query_spotlight_lockscreen_images() {
        push_unique(&mut out, spotlight);
    }

    // 5. Built-in Windows 11/10 default wallpaper
    push_unique(
        &mut out,
        PathBuf::from(r"C:\Windows\Web\Wallpaper\Windows\img0.jpg"),
    );

    out
}

#[cfg(windows)]
fn push_unique(list: &mut Vec<PathBuf>, path: PathBuf) {
    if !path.as_os_str().is_empty() && !list.iter().any(|existing| existing == &path) {
        list.push(path);
    }
}

#[cfg(windows)]
fn active_console_user_roaming_appdata() -> Option<PathBuf> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::System::RemoteDesktop::{WTSGetActiveConsoleSessionId, WTSQueryUserToken};
    use windows::Win32::UI::Shell::{FOLDERID_RoamingAppData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

    unsafe {
        let session_id = WTSGetActiveConsoleSessionId();
        if session_id == u32::MAX {
            return None;
        }
        let mut token = HANDLE::default();
        if WTSQueryUserToken(session_id, &mut token).is_err() || token.is_invalid() {
            return None;
        }
        let result = SHGetKnownFolderPath(&FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, Some(token));
        let _ = CloseHandle(token);
        let pwstr = result.ok()?;
        let s = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.as_ptr() as *const _));
        s.filter(|p| !p.trim().is_empty()).map(PathBuf::from)
    }
}

#[cfg(windows)]
fn query_spi_desktop_wallpaper() -> Option<PathBuf> {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    let mut buf = [0u16; 1024];
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr() as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()?;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..len]).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(PathBuf::from(s))
    }
}

#[cfg(windows)]
fn query_spotlight_lockscreen_images() -> Vec<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE,
        KEY_READ, REG_SZ, REG_VALUE_TYPE,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn enum_subkeys(parent: HKEY) -> Vec<String> {
        let mut names = Vec::new();
        let mut idx = 0u32;
        loop {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            let status = unsafe {
                RegEnumKeyExW(
                    parent,
                    idx,
                    Some(windows::core::PWSTR(buf.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if status.is_err() {
                break;
            }
            names.push(String::from_utf16_lossy(&buf[..len as usize]));
            idx += 1;
            if idx > 64 {
                break;
            }
        }
        names
    }

    fn read_reg_sz(key: HKEY, name: &str) -> Option<String> {
        let wname = to_wide(name);
        let mut ty = REG_VALUE_TYPE(0);
        let mut byte_len = 0u32;
        unsafe {
            if RegQueryValueExW(
                key,
                PCWSTR(wname.as_ptr()),
                None,
                Some(&mut ty),
                None,
                Some(&mut byte_len),
            )
            .is_err()
                || ty != REG_SZ
                || byte_len < 2
                || byte_len > 8192
            {
                return None;
            }
            let mut buf = vec![0u16; (byte_len as usize + 1) / 2];
            if RegQueryValueExW(
                key,
                PCWSTR(wname.as_ptr()),
                None,
                Some(&mut ty),
                Some(buf.as_mut_ptr() as *mut u8),
                Some(&mut byte_len),
            )
            .is_err()
            {
                return None;
            }
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let val = String::from_utf16_lossy(&buf[..end]).trim().to_string();
            if val.is_empty() { None } else { Some(val) }
        }
    }

    let mut found: Vec<(String, PathBuf)> = Vec::new();
    let root_path = to_wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Authentication\LogonUI\Creative");
    let mut root_key = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(root_path.as_ptr()),
            Some(0),
            KEY_READ,
            &mut root_key,
        )
    }
    .is_err()
    {
        return Vec::new();
    }

    for sid in enum_subkeys(root_key) {
        let wsid = to_wide(&sid);
        let mut sid_key = HKEY::default();
        if unsafe {
            RegOpenKeyExW(root_key, PCWSTR(wsid.as_ptr()), Some(0), KEY_READ, &mut sid_key)
        }
        .is_err()
        {
            continue;
        }
        for ts in enum_subkeys(sid_key) {
            let wts = to_wide(&ts);
            let mut ts_key = HKEY::default();
            if unsafe {
                RegOpenKeyExW(sid_key, PCWSTR(wts.as_ptr()), Some(0), KEY_READ, &mut ts_key)
            }
            .is_err()
            {
                continue;
            }
            if let Some(img) = read_reg_sz(ts_key, "landscapeImage") {
                found.push((ts, PathBuf::from(img)));
            }
            unsafe {
                let _ = RegCloseKey(ts_key);
            }
        }
        unsafe {
            let _ = RegCloseKey(sid_key);
        }
    }

    unsafe {
        let _ = RegCloseKey(root_key);
    }

    // Newest Spotlight asset first
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, p)| p).collect()
}

#[cfg(windows)]
fn wic_resize_to_jpeg(path: &Path, max_w: u32, max_h: u32) -> Option<Vec<u8>> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::Foundation::{GENERIC_READ, HGLOBAL};
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, IWICImagingFactory,
        WICBitmapInterpolationModeFant, WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        CreateStreamOnHGlobal, GetHGlobalFromStream, PROPBAG2,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    unsafe {
        let co_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let should_uninit = co_hr.is_ok();

        let result = (|| -> Option<Vec<u8>> {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;

            let wide_path: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();

            let decoder = factory
                .CreateDecoderFromFilename(
                    PCWSTR(wide_path.as_ptr()),
                    None,
                    GENERIC_READ,
                    WICDecodeMetadataCacheOnDemand,
                )
                .ok()?;

            let frame = decoder.GetFrame(0).ok()?;
            let mut src_w = 0u32;
            let mut src_h = 0u32;
            frame.GetSize(&mut src_w, &mut src_h).ok()?;
            let (dst_w, dst_h) = fit_within_bounds(src_w, src_h, max_w, max_h);

            let scaler = factory.CreateBitmapScaler().ok()?;
            scaler
                .Initialize(&frame, dst_w, dst_h, WICBitmapInterpolationModeFant)
                .ok()?;

            let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).ok()?;
            let encoder = factory
                .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
                .ok()?;
            encoder
                .Initialize(&stream, windows::Win32::Graphics::Imaging::WICBitmapEncoderNoCache)
                .ok()?;

            let mut frame_encode = None;
            let mut prop_bag = None;
            encoder
                .CreateNewFrame(&mut frame_encode, &mut prop_bag)
                .ok()?;
            let frame_encode = frame_encode?;

            if let Some(bag) = prop_bag.as_ref() {
                let mut name_wide: Vec<u16> = "ImageQuality"
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let mut pb2 = PROPBAG2::default();
                pb2.pstrName = windows::core::PWSTR(name_wide.as_mut_ptr());
                let val = VARIANT::from(0.82f32);
                let _ = bag.Write(1, &pb2, &val);
            }

            frame_encode.Initialize(prop_bag.as_ref()).ok()?;
            frame_encode.SetSize(dst_w, dst_h).ok()?;
            frame_encode.WriteSource(&scaler, std::ptr::null()).ok()?;
            frame_encode.Commit().ok()?;
            encoder.Commit().ok()?;

            let hglobal = GetHGlobalFromStream(&stream).ok()?;
            let size = GlobalSize(hglobal);
            if size == 0 || size > 4 * 1024 * 1024 {
                return None;
            }
            let ptr = GlobalLock(hglobal) as *const u8;
            if ptr.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(ptr, size).to_vec();
            let _ = GlobalUnlock(hglobal);
            Some(bytes)
        })();

        if should_uninit {
            CoUninitialize();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_within_bounds_preserves_aspect_and_never_upscales() {
        assert_eq!(fit_within_bounds(3840, 2160, 960, 540), (960, 540));
        assert_eq!(fit_within_bounds(2560, 1440, 960, 540), (960, 540));
        assert_eq!(fit_within_bounds(640, 360, 960, 540), (640, 360));
        assert_eq!(fit_within_bounds(1000, 2000, 960, 540), (270, 540));
    }

    #[test]
    fn detects_common_image_headers() {
        assert_eq!(detect_image_content_type(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(
            detect_image_content_type(b"\x89PNG\r\n\x1a\nxxxx"),
            Some("image/png")
        );
        assert_eq!(detect_image_content_type(b"RIFF1234WEBP"), Some("image/webp"));
        assert_eq!(detect_image_content_type(b"plain text"), None);
    }

    #[cfg(windows)]
    #[test]
    fn host_wallpaper_snapshot_encodes_compact_image_when_available() {
        if let Some(snap) = get_host_wallpaper_cached() {
            assert!(!snap.etag.is_empty());
            assert!(snap.bytes.len() > 256);
            assert!(snap.bytes.len() <= 2 * 1024 * 1024);
            assert!(detect_image_content_type(&snap.bytes).is_some());
        }
    }
}
