use crate::config;
use crate::models::{LogComponent, LogLevel, UnifiedLogEntry, UnifiedLogExport};
use chrono::Utc;
use regex::Regex;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const MAX_RING_ENTRIES: usize = 1000;
const LOG_WRITER_QUEUE_CAPACITY: usize = 2048;

static LOG_SEQ: AtomicU64 = AtomicU64::new(1);
static DROPPED_FILE_LOG_LINES: AtomicU64 = AtomicU64::new(0);
static LOG_RING: OnceLock<Mutex<VecDeque<UnifiedLogEntry>>> = OnceLock::new();
static LOG_WRITER_TX: OnceLock<SyncSender<LogWriterMsg>> = OnceLock::new();
static REDACT_PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();

enum LogWriterMsg {
    Line { path: PathBuf, line: String },
    Flush(mpsc::Sender<()>),
}

pub fn log_file_path() -> PathBuf {
    config::prismdesk_data_dir()
        .join("logs")
        .join("prismdesk.log")
}

pub fn dropped_file_log_lines() -> u64 {
    DROPPED_FILE_LOG_LINES.load(Ordering::Relaxed)
}

fn ring() -> &'static Mutex<VecDeque<UnifiedLogEntry>> {
    LOG_RING.get_or_init(|| Mutex::new(VecDeque::with_capacity(MAX_RING_ENTRIES)))
}

fn writer_tx() -> &'static SyncSender<LogWriterMsg> {
    LOG_WRITER_TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<LogWriterMsg>(LOG_WRITER_QUEUE_CAPACITY);
        let _ = std::thread::Builder::new()
            .name("prismdesk-log-writer".to_string())
            .spawn(move || {
                let mut current_path: Option<PathBuf> = None;
                let mut writer: Option<BufWriter<File>> = None;

                let write_one = |path: PathBuf,
                                 line: String,
                                 current_path: &mut Option<PathBuf>,
                                 writer: &mut Option<BufWriter<File>>| {
                    if current_path.as_ref() != Some(&path) {
                        if let Some(ref mut w) = writer {
                            let _ = w.flush();
                        }
                        *writer = None;
                        if let Some(parent) = path.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        if let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) {
                            *writer = Some(BufWriter::with_capacity(16 * 1024, file));
                            *current_path = Some(path);
                        }
                    }
                    if let Some(ref mut w) = writer {
                        if writeln!(w, "{}", line).is_err() {
                            *writer = None;
                            *current_path = None;
                        }
                    }
                };

                while let Ok(msg) = rx.recv() {
                    match msg {
                        LogWriterMsg::Line { path, line } => {
                            write_one(path, line, &mut current_path, &mut writer);
                            // Drain any burst immediately before flushing once
                            let mut drained = 0usize;
                            while drained < 256 {
                                match rx.try_recv() {
                                    Ok(LogWriterMsg::Line { path, line }) => {
                                        write_one(path, line, &mut current_path, &mut writer);
                                        drained += 1;
                                    }
                                    Ok(LogWriterMsg::Flush(ack)) => {
                                        if let Some(ref mut w) = writer {
                                            let _ = w.flush();
                                        }
                                        let _ = ack.send(());
                                        break;
                                    }
                                    Err(_) => break,
                                }
                            }
                            if let Some(ref mut w) = writer {
                                let _ = w.flush();
                            }
                        }
                        LogWriterMsg::Flush(ack) => {
                            if let Some(ref mut w) = writer {
                                let _ = w.flush();
                            }
                            let _ = ack.send(());
                        }
                    }
                }
                if let Some(ref mut w) = writer {
                    let _ = w.flush();
                }
            });
        tx
    })
}

pub fn flush_log_writer(timeout: Duration) {
    #[cfg(test)]
    if std::env::var_os("PRISMDESK_DATA_DIR").is_none() {
        let _ = timeout;
        return;
    }

    let (ack_tx, ack_rx) = mpsc::channel();
    if writer_tx().try_send(LogWriterMsg::Flush(ack_tx)).is_ok() {
        let _ = ack_rx.recv_timeout(timeout);
    }
}

fn redact_patterns() -> &'static [Regex] {
    REDACT_PATTERNS.get_or_init(|| {
        vec![
            Regex::new(r"(?i)(cookie|set-cookie|authorization|proxy-authorization)\s*:\s*[^\r\n]+")
                .expect("valid header redact regex"),
            Regex::new(r"(?i)(bearer|basic)\s+[A-Za-z0-9\-._~+/]+=*")
                .expect("valid bearer redact regex"),
            Regex::new(r"(?i)(password|passwd|secret|token|pin_secret|private_key)\s*[=:]\s*[^\s,;]+")
                .expect("valid kv redact regex"),
        ]
    })
}

pub fn redact_sensitive_text(input: &str) -> (String, usize) {
    let mut output = input.to_string();
    let mut count = 0usize;
    for re in redact_patterns() {
        let matches = re.find_iter(&output).count();
        if matches > 0 {
            count += matches;
            output = re
                .replace_all(&output, |caps: &regex::Captures<'_>| {
                    if let Some(key) = caps.get(1) {
                        format!("{}: [REDACTED]", key.as_str())
                    } else {
                        "[REDACTED]".to_string()
                    }
                })
                .into_owned();
        }
    }
    (output, count)
}

fn format_line(entry: &UnifiedLogEntry) -> String {
    let lvl = match entry.level {
        LogLevel::Trace => "TRACE",
        LogLevel::Debug => "DEBUG",
        LogLevel::Info => "INFO",
        LogLevel::Warn => "WARN",
        LogLevel::Error => "ERROR",
    };
    let comp = match entry.component {
        LogComponent::App => "app",
        LogComponent::Client => "client",
        LogComponent::Host => "host",
        LogComponent::Vda => "vda",
        LogComponent::Network => "network",
    };
    format!(
        "[{}] [{}] [{}] ({}) {}",
        entry.timestamp, lvl, comp, entry.source, entry.message
    )
}

fn append_line_to_file(path: &Path, line: &str) {
    // Avoid polluting the user's real %LOCALAPPDATA%\PrismDesk\logs\prismdesk.log during unit tests
    #[cfg(test)]
    if std::env::var_os("PRISMDESK_DATA_DIR").is_none() {
        let _ = (path, line);
        return;
    }

    let msg = LogWriterMsg::Line {
        path: path.to_path_buf(),
        line: line.to_string(),
    };
    if let Err(TrySendError::Full(_)) = writer_tx().try_send(msg) {
        DROPPED_FILE_LOG_LINES.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn log_entry(
    level: LogLevel,
    component: LogComponent,
    source: impl Into<String>,
    message: impl Into<String>,
) -> UnifiedLogEntry {
    let (sanitized, _) = redact_sensitive_text(&message.into());
    let entry = UnifiedLogEntry {
        id: LOG_SEQ.fetch_add(1, Ordering::Relaxed),
        timestamp: Utc::now().to_rfc3339(),
        level,
        component,
        source: source.into(),
        message: sanitized,
    };

    let line = format_line(&entry);
    append_line_to_file(&log_file_path(), &line);

    let mut guard = ring().lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= MAX_RING_ENTRIES {
        guard.pop_front();
    }
    guard.push_back(entry.clone());
    entry
}

pub fn ingest_external_entries(entries: Vec<UnifiedLogEntry>) {
    let mut guard = ring().lock().unwrap_or_else(|e| e.into_inner());
    for mut item in entries {
        let (sanitized, _) = redact_sensitive_text(&item.message);
        item.message = sanitized;
        if item.id == 0 {
            item.id = LOG_SEQ.fetch_add(1, Ordering::Relaxed);
        }
        let already_seen = guard
            .iter()
            .any(|e| e.timestamp == item.timestamp && e.source == item.source && e.message == item.message);
        if already_seen {
            continue;
        }
        let line = format_line(&item);
        append_line_to_file(&log_file_path(), &line);
        if guard.len() >= MAX_RING_ENTRIES {
            guard.pop_front();
        }
        guard.push_back(item);
    }
}

pub fn list_entries(component: Option<LogComponent>, limit: Option<usize>) -> Vec<UnifiedLogEntry> {
    let guard = ring().lock().unwrap_or_else(|e| e.into_inner());
    let cap = limit.unwrap_or(200).clamp(1, MAX_RING_ENTRIES);
    guard
        .iter()
        .rev()
        .filter(|e| component.map_or(true, |c| e.component == c))
        .take(cap)
        .cloned()
        .collect()
}

#[tauri::command]
pub fn get_unified_logs(
    component: Option<LogComponent>,
    limit: Option<usize>,
) -> Result<Vec<UnifiedLogEntry>, String> {
    // Opportunistically pull recent host logs from PrismDeskService over Named Pipe if reachable.
    if let Ok(host_logs) = crate::host_ipc::fetch_host_recent_logs_silent(50) {
        if !host_logs.is_empty() {
            ingest_external_entries(host_logs);
        }
    }
    Ok(list_entries(component, limit))
}

#[tauri::command]
pub fn export_unified_logs() -> Result<UnifiedLogExport, String> {
    if let Ok(host_logs) = crate::host_ipc::fetch_host_recent_logs_silent(100) {
        if !host_logs.is_empty() {
            ingest_external_entries(host_logs);
        }
    }
    flush_log_writer(Duration::from_millis(250));
    let path = log_file_path();
    let raw = if path.exists() {
        fs::read_to_string(&path)
            .map_err(|e| format!("failed to read unified log {}: {}", path.display(), e))?
    } else {
        let guard = ring().lock().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .map(format_line)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let (redacted, redacted_count) = redact_sensitive_text(&raw);
    let entry_count = redacted.lines().filter(|l| !l.trim().is_empty()).count();
    Ok(UnifiedLogExport {
        exported_at: Utc::now().to_rfc3339(),
        log_path: path.to_string_lossy().to_string(),
        entry_count,
        redacted_count,
        content: redacted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_cookies_tokens_and_passwords() {
        let sample = "Cookie: session=abc123\nAuthorization: Bearer eyJhbGciOi\npassword=topsecret";
        let (out, count) = redact_sensitive_text(sample);
        assert!(count >= 3);
        assert!(!out.contains("abc123"));
        assert!(!out.contains("eyJhbGciOi"));
        assert!(!out.contains("topsecret"));
        assert!(out.contains("[REDACTED]"));
    }

    #[test]
    fn logs_and_filters_by_component() {
        log_entry(
            LogLevel::Info,
            LogComponent::Client,
            "test::client",
            "connected native session",
        );
        log_entry(
            LogLevel::Warn,
            LogComponent::Vda,
            "test::vda",
            "virtual display check",
        );
        let client_only = list_entries(Some(LogComponent::Client), Some(20));
        assert!(client_only.iter().all(|e| e.component == LogComponent::Client));
        assert!(client_only
            .iter()
            .any(|e| e.message.contains("connected native session")));
    }

    #[test]
    fn non_blocking_logger_handles_high_volume_burst_without_stalling() {
        // Test bounded queue overflow behavior directly via a tiny sync_channel
        let (tx, _rx) = mpsc::sync_channel::<LogWriterMsg>(4);
        let mut dropped = 0u64;
        for i in 0..32 {
            let msg = LogWriterMsg::Line {
                path: PathBuf::from("test.log"),
                line: format!("line-{i}"),
            };
            if let Err(TrySendError::Full(_)) = tx.try_send(msg) {
                dropped += 1;
            }
        }
        assert_eq!(dropped, 28, "bounded channel must drop overflow without blocking");

        // Flood log_entry with 5,000 entries and verify caller returns promptly and ring stays bounded
        let start = std::time::Instant::now();
        for i in 0..5_000 {
            log_entry(
                LogLevel::Debug,
                LogComponent::Client,
                "test::burst",
                format!("limelight frame burst event #{i}"),
            );
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_secs(3),
            "5,000 log_entry calls should not block on synchronous disk I/O (took {:?})",
            elapsed
        );
        let entries = list_entries(None, Some(MAX_RING_ENTRIES));
        assert!(entries.len() <= MAX_RING_ENTRIES);
    }
}
