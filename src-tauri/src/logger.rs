use crate::config;
use crate::models::{LogComponent, LogLevel, UnifiedLogEntry, UnifiedLogExport};
use chrono::Utc;
use regex::Regex;
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

const MAX_RING_ENTRIES: usize = 1000;

static LOG_SEQ: AtomicU64 = AtomicU64::new(1);
static LOG_RING: OnceLock<Mutex<VecDeque<UnifiedLogEntry>>> = OnceLock::new();
static LOG_FILE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static REDACT_PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();

pub fn log_file_path() -> PathBuf {
    config::prismdesk_data_dir()
        .join("logs")
        .join("prismdesk.log")
}

fn ring() -> &'static Mutex<VecDeque<UnifiedLogEntry>> {
    LOG_RING.get_or_init(|| Mutex::new(VecDeque::with_capacity(MAX_RING_ENTRIES)))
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

    let _guard = LOG_FILE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{}", line);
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
}
