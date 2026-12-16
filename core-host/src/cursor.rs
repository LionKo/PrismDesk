//! Live remote cursor shape capture & synchronization state (`PDCU` v1 binary protocol).
//!
//! DXGI Desktop Duplication delivers hardware pointer shape updates (`GetFramePointerShape`)
//! separately from desktop pixels. `CursorSyncHub` deduplicates shapes by SHA-256 hash and
//! wakes long-polling `/prismdesk/cursor` clients instantaneously via `tokio::sync::watch`.

use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

pub const CURSOR_WIRE_MAGIC: [u8; 4] = *b"PDCU";
pub const CURSOR_WIRE_VERSION: u16 = 1;
pub const CURSOR_WIRE_HEADER_LEN: usize = 52;
pub const MAX_CURSOR_SHAPE_BYTES: usize = 512 * 1024;

pub const CURSOR_FLAG_VISIBLE: u16 = 0x0001;
pub const CURSOR_FLAG_HAS_SHAPE: u16 = 0x0002;
/// Indicates the client already holds the full bitmap for `hash_prefix`; payload is 0 bytes.
pub const CURSOR_FLAG_SHAPE_REF: u16 = 0x0004;

/// DXGI_OUTDUPL_POINTER_SHAPE_TYPE values.
pub const POINTER_SHAPE_MONOCHROME: u32 = 1;
pub const POINTER_SHAPE_COLOR: u32 = 2;
pub const POINTER_SHAPE_MASKED_COLOR: u32 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorShapeData {
    pub shape_type: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub hotspot_x: i32,
    pub hotspot_y: i32,
    pub hash_prefix: [u8; 8],
    pub data: Vec<u8>,
}

impl CursorShapeData {
    pub fn new(
        shape_type: u32,
        width: u32,
        height: u32,
        pitch: u32,
        hotspot_x: i32,
        hotspot_y: i32,
        data: Vec<u8>,
    ) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(shape_type.to_le_bytes());
        hasher.update(width.to_le_bytes());
        hasher.update(height.to_le_bytes());
        hasher.update(pitch.to_le_bytes());
        hasher.update(hotspot_x.to_le_bytes());
        hasher.update(hotspot_y.to_le_bytes());
        hasher.update(&data);
        let digest = hasher.finalize();
        let mut hash_prefix = [0u8; 8];
        hash_prefix.copy_from_slice(&digest[..8]);
        Self {
            shape_type,
            width,
            height,
            pitch,
            hotspot_x,
            hotspot_y,
            hash_prefix,
            data,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorSnapshot {
    pub seq: u64,
    pub visible: bool,
    pub shape: Option<CursorShapeData>,
}

impl Default for CursorSnapshot {
    fn default() -> Self {
        Self {
            seq: 0,
            visible: true,
            shape: None,
        }
    }
}

impl CursorSnapshot {
    /// Encodes this snapshot into the compact 52-byte header + raw shape bytes `PDCU` wire format.
    pub fn encode_wire(&self) -> Vec<u8> {
        self.encode_wire_with_known(None)
    }

    /// Encodes this snapshot, emitting a 52-byte zero-pixel `CURSOR_FLAG_SHAPE_REF` reference
    /// when `known_hashes` already contains the current shape's `hash_prefix`.
    pub fn encode_wire_with_known(
        &self,
        known_hashes: Option<&std::collections::HashSet<[u8; 8]>>,
    ) -> Vec<u8> {
        let mut flags: u16 = 0;
        if self.visible {
            flags |= CURSOR_FLAG_VISIBLE;
        }
        let (shape_type, width, height, pitch, hx, hy, hash_prefix, data_slice): (
            u32,
            u32,
            u32,
            u32,
            i32,
            i32,
            [u8; 8],
            &[u8],
        ) = match &self.shape {
            Some(s) => {
                if known_hashes.is_some_and(|set| set.contains(&s.hash_prefix)) {
                    flags |= CURSOR_FLAG_SHAPE_REF;
                    (
                        s.shape_type,
                        s.width,
                        s.height,
                        s.pitch,
                        s.hotspot_x,
                        s.hotspot_y,
                        s.hash_prefix,
                        &[],
                    )
                } else {
                    flags |= CURSOR_FLAG_HAS_SHAPE;
                    (
                        s.shape_type,
                        s.width,
                        s.height,
                        s.pitch,
                        s.hotspot_x,
                        s.hotspot_y,
                        s.hash_prefix,
                        s.data.as_slice(),
                    )
                }
            }
            None => (0, 0, 0, 0, 0, 0, [0u8; 8], &[]),
        };

        let mut out = Vec::with_capacity(CURSOR_WIRE_HEADER_LEN + data_slice.len());
        out.extend_from_slice(&CURSOR_WIRE_MAGIC);
        out.extend_from_slice(&CURSOR_WIRE_VERSION.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&self.seq.to_le_bytes());
        out.extend_from_slice(&shape_type.to_le_bytes());
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.extend_from_slice(&pitch.to_le_bytes());
        out.extend_from_slice(&hx.to_le_bytes());
        out.extend_from_slice(&hy.to_le_bytes());
        out.extend_from_slice(&hash_prefix);
        out.extend_from_slice(&(data_slice.len() as u32).to_le_bytes());
        out.extend_from_slice(data_slice);
        out
    }

    pub fn decode_wire(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < CURSOR_WIRE_HEADER_LEN {
            return Err("cursor wire payload too short".to_string());
        }
        if bytes[0..4] != CURSOR_WIRE_MAGIC {
            return Err("invalid cursor wire magic".to_string());
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if version != CURSOR_WIRE_VERSION {
            return Err(format!("unsupported cursor wire version {version}"));
        }
        let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
        let visible = (flags & CURSOR_FLAG_VISIBLE) != 0;
        let has_shape = (flags & CURSOR_FLAG_HAS_SHAPE) != 0;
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
            return Err("cursor wire shape data truncated or oversized".to_string());
        }
        let shape = if has_shape {
            Some(CursorShapeData {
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
        Ok(Self {
            seq,
            visible,
            shape,
        })
    }
}

/// Thread-safe hub storing the latest captured DXGI pointer shape & waking long-poll waiters.
#[derive(Clone)]
pub struct CursorSyncHub {
    state: Arc<Mutex<CursorSnapshot>>,
    tx: Arc<watch::Sender<u64>>,
}

impl Default for CursorSyncHub {
    fn default() -> Self {
        Self::new()
    }
}

impl CursorSyncHub {
    pub fn new() -> Self {
        let (tx, _rx) = watch::channel(0u64);
        Self {
            state: Arc::new(Mutex::new(CursorSnapshot::default())),
            tx: Arc::new(tx),
        }
    }

    /// Publishes a newly captured DXGI pointer shape and optional visibility update.
    /// Deduplicates identical shapes so redundant frames never trigger network traffic.
    pub fn update_shape(
        &self,
        shape_type: u32,
        width: u32,
        height: u32,
        pitch: u32,
        hotspot_x: i32,
        hotspot_y: i32,
        data: Vec<u8>,
        visible: Option<bool>,
    ) {
        if width == 0 || height == 0 || data.is_empty() || data.len() > MAX_CURSOR_SHAPE_BYTES {
            return;
        }
        let candidate = CursorShapeData::new(
            shape_type,
            width,
            height,
            pitch,
            hotspot_x,
            hotspot_y,
            data,
        );
        let next_seq = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let new_visible = visible.unwrap_or(guard.visible);
            let same_shape = guard
                .shape
                .as_ref()
                .is_some_and(|s| s.hash_prefix == candidate.hash_prefix && s.shape_type == candidate.shape_type);
            if same_shape && guard.visible == new_visible {
                return;
            }
            guard.seq = guard.seq.wrapping_add(1).max(1);
            guard.visible = new_visible;
            guard.shape = Some(candidate);
            guard.seq
        };
        let _ = self.tx.send(next_seq);
    }

    /// Updates cursor visibility only (e.g. cursor hidden during typing or video playback).
    pub fn update_visibility(&self, visible: bool) {
        let next_seq = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.visible == visible {
                return;
            }
            guard.seq = guard.seq.wrapping_add(1).max(1);
            guard.visible = visible;
            guard.seq
        };
        let _ = self.tx.send(next_seq);
    }

    /// Returns the latest cursor snapshot immediately.
    pub fn snapshot(&self) -> CursorSnapshot {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Waits up to `timeout` until a cursor snapshot with `seq > since_seq` is available.
    /// Returns `None` if no change occurred within `timeout`.
    pub async fn wait_since(&self, since_seq: u64, timeout: Duration) -> Option<CursorSnapshot> {
        let mut rx = self.tx.subscribe();
        {
            let cur = self.snapshot();
            if cur.seq > since_seq {
                return Some(cur);
            }
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return None;
            }
            let remaining = deadline - now;
            match tokio::time::timeout(remaining, rx.changed()).await {
                Ok(Ok(())) => {
                    let cur = self.snapshot();
                    if cur.seq > since_seq {
                        return Some(cur);
                    }
                }
                _ => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_wire_roundtrip_and_dedup() {
        let hub = CursorSyncHub::new();
        assert_eq!(hub.snapshot().seq, 0);

        let pixels = vec![0xFFu8; 32 * 32 * 4];
        hub.update_shape(
            POINTER_SHAPE_COLOR,
            32,
            32,
            32 * 4,
            10,
            12,
            pixels.clone(),
            Some(true),
        );
        let snap1 = hub.snapshot();
        assert_eq!(snap1.seq, 1);
        assert!(snap1.visible);

        // Identical shape + visibility must be deduplicated
        hub.update_shape(
            POINTER_SHAPE_COLOR,
            32,
            32,
            32 * 4,
            10,
            12,
            pixels,
            Some(true),
        );
        assert_eq!(hub.snapshot().seq, 1);

        // Visibility flip increments seq
        hub.update_visibility(false);
        let snap2 = hub.snapshot();
        assert_eq!(snap2.seq, 2);
        assert!(!snap2.visible);

        let encoded = snap2.encode_wire();
        let decoded = CursorSnapshot::decode_wire(&encoded).expect("decode cursor wire");
        assert_eq!(decoded, snap2);

        // Zero-pixel SHAPE_REF encoding when client already cached this hash_prefix
        let mut known = std::collections::HashSet::new();
        known.insert(snap2.shape.as_ref().unwrap().hash_prefix);
        let ref_wire = snap2.encode_wire_with_known(Some(&known));
        assert_eq!(ref_wire.len(), CURSOR_WIRE_HEADER_LEN);
        let flags = u16::from_le_bytes([ref_wire[6], ref_wire[7]]);
        assert_ne!(flags & CURSOR_FLAG_SHAPE_REF, 0);
        assert_eq!(flags & CURSOR_FLAG_HAS_SHAPE, 0);
    }
}
