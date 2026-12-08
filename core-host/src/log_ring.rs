use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tokio::sync::broadcast;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostLogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostLogEntry {
    pub seq: u64,
    pub timestamp: String,
    pub level: HostLogLevel,
    pub category: String,
    pub message: String,
}

/// Redacts sensitive credential/cookie/PIN/key patterns before writing to logs.
pub fn redact_sensitive(input: &str) -> String {
    let mut out = input.to_string();
    // Header-style markers: redact through end-of-line so "Authorization: Bearer <token>" is fully scrubbed.
    for marker in ["Authorization:", "Cookie:", "Set-Cookie:", "PRIVATE KEY"] {
        while let Some(pos) = out.find(marker) {
            let value_start = pos + marker.len();
            let rest = &out[value_start..];
            if rest.starts_with(" [REDACTED]") || rest.starts_with("[REDACTED]") {
                break;
            }
            let end = rest
                .find(|c: char| c == '\r' || c == '\n')
                .unwrap_or(rest.len());
            out = format!("{} [REDACTED]{}", &out[..value_start], &rest[end..]);
        }
    }
    // Key-value / query-string markers: redact until delimiter.
    for marker in ["pin=", "rikey=", "clientcert=", "plaincert="] {
        let mut search_from = 0;
        while let Some(rel) = out[search_from..].find(marker) {
            let pos = search_from + rel;
            let value_start = pos + marker.len();
            let rest = &out[value_start..];
            if rest.starts_with("[REDACTED]") {
                search_from = value_start + "[REDACTED]".len();
                continue;
            }
            let end = rest
                .find(|c: char| c == '&' || c == ' ' || c == '\r' || c == '\n' || c == ';')
                .unwrap_or(rest.len());
            out = format!("{}[REDACTED]{}", &out[..value_start], &rest[end..]);
            search_from = value_start + "[REDACTED]".len();
        }
    }
    out
}

struct RingInner {
    next_seq: u64,
    max_entries: usize,
    entries: VecDeque<HostLogEntry>,
    log_file: Option<PathBuf>,
}

/// Thread-safe bounded ring buffer + optional unified log file writer for PrismDeskService.
#[derive(Clone)]
pub struct HostLogRing {
    inner: Arc<RwLock<RingInner>>,
    tx: broadcast::Sender<HostLogEntry>,
}

impl HostLogRing {
    pub fn new(max_entries: usize, log_file: Option<PathBuf>) -> Self {
        if let Some(ref path) = log_file {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let (tx, _) = broadcast::channel(256);
        Self {
            inner: Arc::new(RwLock::new(RingInner {
                next_seq: 1,
                max_entries: max_entries.max(32),
                entries: VecDeque::with_capacity(max_entries.max(32)),
                log_file,
            })),
            tx,
        }
    }

    pub fn log(&self, level: HostLogLevel, category: &str, message: impl AsRef<str>) {
        let sanitized = redact_sensitive(message.as_ref());
        let entry = {
            let mut guard = self.inner.write().expect("log ring poisoned");
            let seq = guard.next_seq;
            guard.next_seq += 1;
            let entry = HostLogEntry {
                seq,
                timestamp: Utc::now().to_rfc3339(),
                level,
                category: category.to_string(),
                message: sanitized,
            };
            if guard.entries.len() >= guard.max_entries {
                guard.entries.pop_front();
            }
            guard.entries.push_back(entry.clone());
            if let Some(ref path) = guard.log_file {
                let _ = append_log_line(path, &entry);
            }
            entry
        };
        let _ = self.tx.send(entry);
    }

    pub fn info(&self, category: &str, message: impl AsRef<str>) {
        self.log(HostLogLevel::Info, category, message);
    }

    pub fn warn(&self, category: &str, message: impl AsRef<str>) {
        self.log(HostLogLevel::Warn, category, message);
    }

    pub fn error(&self, category: &str, message: impl AsRef<str>) {
        self.log(HostLogLevel::Error, category, message);
    }

    pub fn debug(&self, category: &str, message: impl AsRef<str>) {
        self.log(HostLogLevel::Debug, category, message);
    }

    pub fn recent(&self, limit: usize) -> Vec<HostLogEntry> {
        let guard = self.inner.read().expect("log ring poisoned");
        let n = if limit == 0 {
            guard.entries.len()
        } else {
            limit.min(guard.entries.len())
        };
        guard
            .entries
            .iter()
            .rev()
            .take(n)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<HostLogEntry> {
        self.tx.subscribe()
    }
}

fn append_log_line(path: &Path, entry: &HostLogEntry) -> std::io::Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(
        file,
        "{} [{:?}] [host:{}] {}",
        entry.timestamp, entry.level, entry.category, entry.message
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_sensitive_fields_and_preserves_ring_order() {
        let ring = HostLogRing::new(32, None);
        ring.info("pair", "incoming request pin=4821&rikey=deadbeefcafebabe");
        ring.warn("ipc", "Authorization: Bearer supersecret");
        let recent = ring.recent(10);
        assert_eq!(recent.len(), 2);
        assert!(!recent[0].message.contains("4821"));
        assert!(!recent[0].message.contains("deadbeef"));
        assert!(recent[0].message.contains("[REDACTED]"));
        assert!(!recent[1].message.contains("supersecret"));
    }
}
