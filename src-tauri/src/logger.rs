use chrono::{Local, NaiveDate};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Write};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_LOG_ENTRIES: usize = 500;
const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_PREVIEW_BYTES: usize = 4096;
static LOG_DATE: Mutex<Option<NaiveDate>> = Mutex::new(None);
static NEXT_FILE_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub struct RecentLogs(VecDeque<LogEntry>);

impl RecentLogs {
    pub(crate) fn push(&mut self, entry: LogEntry) {
        if self.0.len() == MAX_LOG_ENTRIES {
            self.0.pop_front();
        }
        self.0.push_back(entry);
    }

    pub(crate) fn snapshot(&self) -> Vec<LogEntry> {
        self.0.iter().cloned().collect()
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn received_file(&self, id: u64) -> Option<PathBuf> {
        self.0.iter().find(|entry| entry.file_id == Some(id))?.file_path.clone()
    }
}

fn log_preview(content: &str) -> String {
    if content.len() <= MAX_PREVIEW_BYTES {
        return content.to_owned();
    }
    let mut end = MAX_PREVIEW_BYTES;
    while !content.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &content[..end])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub time: String,
    #[serde(rename = "type")]
    pub log_type: String,
    #[serde(rename = "dataType")]
    pub data_type: String,
    pub content: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<IpAddr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest_copy_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<u64>,
    #[serde(skip)]
    file_path: Option<PathBuf>,
}

impl LogEntry {
    pub(crate) fn set_received_file(&mut self, path: PathBuf) {
        self.file_id = Some(NEXT_FILE_ID.fetch_add(1, Ordering::Relaxed));
        self.file_path = Some(path);
    }

    pub fn send(data_type: &str, content: &str, size: u64) -> Self {
        Self {
            time: Local::now().format("%Y-%m-%dT%H:%M:%S%.3f").to_string(),
            log_type: "send".to_string(),
            data_type: data_type.to_string(),
            content: log_preview(content),
            size,
            source: None,
            destination: None,
            copy_id: None,
            oldest_copy_id: None,
            batch: None,
            file_id: None,
            file_path: None,
        }
    }

    pub fn recv(data_type: &str, content: &str, size: u64) -> Self {
        Self {
            time: Local::now().format("%Y-%m-%dT%H:%M:%S%.3f").to_string(),
            log_type: "recv".to_string(),
            data_type: data_type.to_string(),
            content: log_preview(content),
            size,
            source: None,
            destination: None,
            copy_id: None,
            oldest_copy_id: None,
            batch: None,
            file_id: None,
            file_path: None,
        }
    }

    pub fn error(content: &str) -> Self {
        Self {
            time: Local::now().format("%Y-%m-%dT%H:%M:%S%.3f").to_string(),
            log_type: "error".to_string(),
            data_type: String::new(),
            content: log_preview(content),
            size: 0,
            source: None,
            destination: None,
            copy_id: None,
            oldest_copy_id: None,
            batch: None,
            file_id: None,
            file_path: None,
        }
    }

    pub fn info(data_type: &str, content: &str) -> Self {
        Self {
            time: Local::now().format("%Y-%m-%dT%H:%M:%S%.3f").to_string(),
            log_type: "info".to_string(),
            data_type: data_type.to_string(),
            content: log_preview(content),
            size: 0,
            source: None,
            destination: None,
            copy_id: None,
            oldest_copy_id: None,
            batch: None,
            file_id: None,
            file_path: None,
        }
    }

    pub fn log_file_path() -> PathBuf {
        let today = Local::now().format("%Y-%m-%d").to_string();
        crate::config::AppConfig::logs_dir().join(format!("{}.jsonl", today))
    }

    pub fn write_to_file(&self) -> Result<(), String> {
        let today = Local::now().date_naive();
        let dir = crate::config::AppConfig::logs_dir();
        let path = dir.join(format!("{today}.jsonl"));
        let mut last_date = LOG_DATE.lock().unwrap();
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        if *last_date != Some(today) {
            prune_logs(&dir, today);
            *last_date = Some(today);
        }

        let json = serde_json::to_string(self).map_err(|e| e.to_string())?;
        if fs::metadata(&path)
            .is_ok_and(|file| file.len() + json.len() as u64 + 1 > MAX_LOG_FILE_BYTES)
        {
            fs::rename(&path, path.with_extension("1.jsonl")).map_err(|e| e.to_string())?;
        }

        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| e.to_string())?;

        let mut writer = BufWriter::new(file);
        writeln!(writer, "{}", json).map_err(|e| e.to_string())?;
        writer.flush().map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn prune_logs(dir: &std::path::Path, today: NaiveDate) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(date) = name.to_str().and_then(|name| {
            name.strip_suffix(".1.jsonl")
                .or_else(|| name.strip_suffix(".jsonl"))
        }) else {
            continue;
        };
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        if NaiveDate::parse_from_str(date, "%Y-%m-%d")
            .is_ok_and(|date| today.signed_duration_since(date).num_days() >= 7)
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_logs_keep_a_fixed_number_of_entries_and_bounded_unicode_previews() {
        let mut logs = RecentLogs::default();
        for index in 0..=MAX_LOG_ENTRIES {
            logs.push(LogEntry::info("network", &index.to_string()));
        }
        let entries = logs.snapshot();
        assert_eq!(entries.len(), MAX_LOG_ENTRIES);
        assert_eq!(entries[0].content, "1");
        let preview = LogEntry::recv("text", &"汉".repeat(MAX_PREVIEW_BYTES), 0).content;
        assert!(preview.ends_with('…'));
        assert!(preview.len() <= MAX_PREVIEW_BYTES + '…'.len_utf8());
    }

    #[test]
    fn retention_removes_expired_logs_but_preserves_other_files() {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!("clipshare-log-test-{id}"));
        fs::create_dir(&directory).unwrap();
        let expired = directory.join("2026-01-01.1.jsonl");
        let fresh = directory.join("2026-01-10.jsonl");
        let unrelated = directory.join("notes.jsonl");
        for path in [&expired, &fresh, &unrelated] {
            fs::write(path, b"fixture").unwrap();
        }
        prune_logs(&directory, NaiveDate::from_ymd_opt(2026, 1, 10).unwrap());
        assert!(!expired.exists());
        assert!(fresh.exists());
        assert!(unrelated.exists());
        fs::remove_file(fresh).unwrap();
        fs::remove_file(unrelated).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn info_entries_are_visible_as_diagnostic_logs() {
        let entry = LogEntry::info("wechat-monitor", "UIA initialized");

        assert_eq!(entry.log_type, "info");
        assert_eq!(entry.data_type, "wechat-monitor");
        assert_eq!(entry.content, "UIA initialized");
        assert_eq!(entry.size, 0);
    }
}
