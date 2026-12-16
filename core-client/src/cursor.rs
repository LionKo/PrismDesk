//! Client-side remote cursor shape decoder (`PDCU` v1) & Win32 hardware `HCURSOR` cache.
//!
//! Converts DXGI pointer shapes (Monochrome AND/XOR, 32-bit Color BGRA, and Masked Color)
//! directly into native Win32 `HCURSOR` handles so the local hardware cursor changes shape
//! instantaneously (table resize `↔`, text `I`, hand, custom app cursors) with zero drag lag.

use std::collections::{HashMap, VecDeque};

pub const CURSOR_WIRE_MAGIC: [u8; 4] = *b"PDCU";
pub const CURSOR_WIRE_VERSION: u16 = 1;
pub const CURSOR_WIRE_HEADER_LEN: usize = 52;
pub const MAX_CURSOR_SHAPE_BYTES: usize = 512 * 1024;

pub const CURSOR_FLAG_VISIBLE: u16 = 0x0001;
pub const CURSOR_FLAG_HAS_SHAPE: u16 = 0x0002;
pub const CURSOR_FLAG_SHAPE_REF: u16 = 0x0004;

pub const POINTER_SHAPE_MONOCHROME: u32 = 1;
pub const POINTER_SHAPE_COLOR: u32 = 2;
pub const POINTER_SHAPE_MASKED_COLOR: u32 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCursorShape {
    pub shape_type: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub hotspot_x: i32,
    pub hotspot_y: i32,
    pub hash_prefix: [u8; 8],
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCursorSnapshot {
    pub seq: u64,
    pub visible: bool,
    pub shape: Option<RemoteCursorShape>,
    /// Populated when the host sent a zero-pixel `CURSOR_FLAG_SHAPE_REF` referencing an already
    /// cached shape in `RemoteCursorCache`.
    pub shape_ref_hash: Option<[u8; 8]>,
}

impl RemoteCursorSnapshot {
    pub fn decode_wire(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < CURSOR_WIRE_HEADER_LEN {
            return Err("cursor payload too short".to_string());
        }
        if bytes[0..4] != CURSOR_WIRE_MAGIC {
            return Err("invalid cursor magic".to_string());
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if version != CURSOR_WIRE_VERSION {
            return Err(format!("unsupported cursor version {version}"));
        }
        let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
        let visible = (flags & CURSOR_FLAG_VISIBLE) != 0;
        let has_shape = (flags & CURSOR_FLAG_HAS_SHAPE) != 0;
        let has_shape_ref = (flags & CURSOR_FLAG_SHAPE_REF) != 0;
        let seq = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let shape_type = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
        let width = u32::from_le_bytes(bytes[20..24].try_into().unwrap());
        let height = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
        let pitch = u32::from_le_bytes(bytes[28..32].try_into().unwrap());
        let hotspot_x = i32::from_le_bytes(bytes[32..36].try_into().unwrap());
        let hotspot_y = i32::from_le_bytes(bytes[36..40].try_into().unwrap());
        let mut hash_prefix = [0u8; 8];
        hash_prefix.copy_from_slice(&bytes[40..48]);
        let data_len = u32::from_le_bytes(bytes[48..52].try_into().unwrap()) as usize;
        if data_len > MAX_CURSOR_SHAPE_BYTES || bytes.len() < CURSOR_WIRE_HEADER_LEN + data_len {
            return Err("cursor shape payload truncated or oversized".to_string());
        }
        let shape = if has_shape {
            Some(RemoteCursorShape {
                shape_type,
                width,
                height,
                pitch,
                hotspot_x,
                hotspot_y,
                hash_prefix,
                data: bytes[CURSOR_WIRE_HEADER_LEN..CURSOR_WIRE_HEADER_LEN + data_len].to_vec(),
            })
        } else {
            None
        };
        let shape_ref_hash = if has_shape_ref && !has_shape {
            Some(hash_prefix)
        } else {
            None
        };
        Ok(Self {
            seq,
            visible,
            shape,
            shape_ref_hash,
        })
    }
}

/// Converts a DXGI `MONOCHROME` pointer shape (stacked AND + XOR 1bpp masks) into
/// word-aligned Win32 `CreateCursor` `(actual_height, and_mask, xor_mask)`.
pub fn unpack_monochrome_masks(shape: &RemoteCursorShape) -> Option<(u32, Vec<u8>, Vec<u8>)> {
    if shape.width == 0 || shape.height < 2 || shape.height % 2 != 0 {
        return None;
    }
    let actual_h = shape.height / 2;
    let src_pitch = shape.pitch as usize;
    let row_bytes = ((shape.width as usize) + 7) / 8;
    // Win32 CreateCursor expects rows padded to 16-bit (2-byte) boundaries
    let dst_pitch = ((shape.width as usize) + 15) / 16 * 2;
    if src_pitch < row_bytes || shape.data.len() < src_pitch * (shape.height as usize) {
        return None;
    }

    let mut and_mask = vec![0xFFu8; dst_pitch * (actual_h as usize)];
    let mut xor_mask = vec![0x00u8; dst_pitch * (actual_h as usize)];

    for y in 0..(actual_h as usize) {
        let and_src = &shape.data[y * src_pitch..y * src_pitch + row_bytes];
        let xor_src = &shape.data
            [(y + actual_h as usize) * src_pitch..(y + actual_h as usize) * src_pitch + row_bytes];
        and_mask[y * dst_pitch..y * dst_pitch + row_bytes].copy_from_slice(and_src);
        xor_mask[y * dst_pitch..y * dst_pitch + row_bytes].copy_from_slice(xor_src);
    }

    Some((actual_h, and_mask, xor_mask))
}

#[cfg(windows)]
pub mod win32_cursor {
    use super::*;
    use std::ffi::c_void;
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS, HBITMAP,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateCursor, CreateIconIndirect, DestroyCursor, HCURSOR, ICONINFO,
    };

    const MAX_CACHED_CURSORS: usize = 64;

    /// Owns native Win32 `HCURSOR` handles created from remote DXGI pointer shapes,
    /// deduplicating by `hash_prefix` and destroying all handles cleanly on Drop.
    pub struct RemoteCursorCache {
        entries: HashMap<[u8; 8], HCURSOR>,
        order: VecDeque<[u8; 8]>,
        pub current: Option<HCURSOR>,
        pub visible: bool,
    }

    impl Default for RemoteCursorCache {
        fn default() -> Self {
            Self {
                entries: HashMap::new(),
                order: VecDeque::new(),
                current: None,
                visible: true,
            }
        }
    }

    impl RemoteCursorCache {
        pub fn new() -> Self {
            Self::default()
        }

        /// Applies a decoded `RemoteCursorSnapshot`, creating/fetching the cached Win32 `HCURSOR`.
        pub fn apply_snapshot(&mut self, snap: &RemoteCursorSnapshot) {
            self.visible = snap.visible;
            if let Some(ref_hash) = snap.shape_ref_hash {
                if let Some(&existing) = self.entries.get(&ref_hash) {
                    self.current = Some(existing);
                }
                return;
            }
            let Some(ref shape) = snap.shape else {
                return;
            };
            if let Some(&existing) = self.entries.get(&shape.hash_prefix) {
                self.current = Some(existing);
                return;
            }
            if let Some(created) = unsafe { create_win32_cursor_from_shape(shape) } {
                if self.entries.len() >= MAX_CACHED_CURSORS {
                    if let Some(oldest_key) = self.order.pop_front() {
                        if let Some(old_cur) = self.entries.remove(&oldest_key) {
                            if self.current == Some(old_cur) {
                                self.current = None;
                            }
                            unsafe {
                                let _ = DestroyCursor(old_cur);
                            }
                        }
                    }
                }
                self.entries.insert(shape.hash_prefix, created);
                self.order.push_back(shape.hash_prefix);
                self.current = Some(created);
            }
        }
    }

    impl Drop for RemoteCursorCache {
        fn drop(&mut self) {
            for (_, hcur) in self.entries.drain() {
                unsafe {
                    let _ = DestroyCursor(hcur);
                }
            }
            self.order.clear();
            self.current = None;
        }
    }

    unsafe fn create_win32_cursor_from_shape(shape: &RemoteCursorShape) -> Option<HCURSOR> {
        if shape.width == 0 || shape.height == 0 || shape.width > 256 || shape.height > 512 {
            return None;
        }
        match shape.shape_type {
            POINTER_SHAPE_MONOCHROME => create_monochrome_cursor(shape),
            POINTER_SHAPE_COLOR => create_color_cursor(shape, false),
            POINTER_SHAPE_MASKED_COLOR => create_color_cursor(shape, true),
            _ => None,
        }
    }

    unsafe fn create_monochrome_cursor(shape: &RemoteCursorShape) -> Option<HCURSOR> {
        let (actual_h, and_mask, xor_mask) = unpack_monochrome_masks(shape)?;
        let hinst = GetModuleHandleW(None).ok()?;
        let hx = shape.hotspot_x.clamp(0, shape.width.saturating_sub(1) as i32);
        let hy = shape.hotspot_y.clamp(0, actual_h.saturating_sub(1) as i32);
        CreateCursor(
            hinst,
            hx,
            hy,
            shape.width as i32,
            actual_h as i32,
            and_mask.as_ptr() as *const c_void,
            xor_mask.as_ptr() as *const c_void,
        )
        .ok()
    }

    unsafe fn create_color_cursor(shape: &RemoteCursorShape, masked: bool) -> Option<HCURSOR> {
        let w = shape.width as usize;
        let h = shape.height as usize;
        let src_pitch = shape.pitch as usize;
        if src_pitch < w * 4 || shape.data.len() < src_pitch * h {
            return None;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let hbm_color: HBITMAP =
            CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0).ok()?;
        if hbm_color.is_invalid() || bits_ptr.is_null() {
            if !hbm_color.is_invalid() {
                let _ = DeleteObject(hbm_color);
            }
            return None;
        }

        let dst_slice = std::slice::from_raw_parts_mut(bits_ptr as *mut u8, w * h * 4);
        let mask_stride = ((w + 15) / 16) * 2;
        let mut mask_bits = vec![0u8; mask_stride * h];

        if !masked {
            // Standard 32-bit ARGB/BGRA alpha cursor
            for y in 0..h {
                let src_row = &shape.data[y * src_pitch..y * src_pitch + w * 4];
                dst_slice[y * w * 4..(y + 1) * w * 4].copy_from_slice(src_row);
            }
        } else {
            // MaskedColor: alpha == 0xFF means XOR pixel with screen (AND mask bit = 1),
            // alpha == 0x00 means replace screen pixel with RGB (AND mask bit = 0).
            for y in 0..h {
                let src_row = &shape.data[y * src_pitch..y * src_pitch + w * 4];
                let dst_row = &mut dst_slice[y * w * 4..(y + 1) * w * 4];
                for x in 0..w {
                    let b = src_row[x * 4];
                    let g = src_row[x * 4 + 1];
                    let r = src_row[x * 4 + 2];
                    let a = src_row[x * 4 + 3];
                    dst_row[x * 4] = b;
                    dst_row[x * 4 + 1] = g;
                    dst_row[x * 4 + 2] = r;
                    dst_row[x * 4 + 3] = 0;
                    if a != 0 {
                        mask_bits[y * mask_stride + (x / 8)] |= 0x80u8 >> (x % 8);
                    }
                }
            }
        }

        let hbm_mask = CreateBitmap(
            w as i32,
            h as i32,
            1,
            1,
            Some(mask_bits.as_ptr() as *const c_void),
        );
        if hbm_mask.is_invalid() {
            let _ = DeleteObject(hbm_color);
            return None;
        }

        let icon_info = ICONINFO {
            fIcon: false.into(),
            xHotspot: shape.hotspot_x.clamp(0, shape.width.saturating_sub(1) as i32) as u32,
            yHotspot: shape.hotspot_y.clamp(0, shape.height.saturating_sub(1) as i32) as u32,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let created = CreateIconIndirect(&icon_info).ok();
        let _ = DeleteObject(hbm_mask);
        let _ = DeleteObject(hbm_color);
        created.map(|hicon| HCURSOR(hicon.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacks_monochrome_and_xor_masks_with_word_padding() {
        // 16x32 DXGI monochrome shape (16x16 AND + 16x16 XOR, pitch = 2)
        let mut data = vec![0u8; 32 * 2];
        data[0] = 0xAA;
        data[1] = 0x55;
        data[16 * 2] = 0x12;
        data[16 * 2 + 1] = 0x34;
        let shape = RemoteCursorShape {
            shape_type: POINTER_SHAPE_MONOCHROME,
            width: 16,
            height: 32,
            pitch: 2,
            hotspot_x: 7,
            hotspot_y: 8,
            hash_prefix: [1; 8],
            data,
        };
        let (h, and_m, xor_m) = unpack_monochrome_masks(&shape).expect("unpack mono");
        assert_eq!(h, 16);
        assert_eq!(and_m.len(), 32);
        assert_eq!(xor_m.len(), 32);
        assert_eq!(&and_m[..2], &[0xAA, 0x55]);
        assert_eq!(&xor_m[..2], &[0x12, 0x34]);
    }
}
