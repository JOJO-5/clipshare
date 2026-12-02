use std::collections::{hash_map::DefaultHasher, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum ClipboardContent {
    Text(String),
    Image {
        width: usize,
        height: usize,
        bytes: Vec<u8>,
    },
    Files(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ClipboardFingerprint {
    kind: u8,
    digest: u64,
}

const REMOTE_SUPPRESSION_TTL: Duration = Duration::from_secs(3);

#[derive(Clone, Default)]
pub struct ClipboardSuppression {
    recent: Arc<Mutex<VecDeque<(ClipboardFingerprint, Instant)>>>,
}

impl ClipboardSuppression {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&self, content: &ClipboardContent) {
        let now = Instant::now();
        if let Ok(mut recent) = self.recent.lock() {
            recent.retain(|(_, recorded_at)| {
                now.duration_since(*recorded_at) < REMOTE_SUPPRESSION_TTL
            });
            recent.push_back((content.fingerprint(), now));
        }
    }

    pub fn forget(&self, content: &ClipboardContent) {
        let fingerprint = content.fingerprint();
        if let Ok(mut recent) = self.recent.lock() {
            recent.retain(|(recorded, _)| *recorded != fingerprint);
        }
    }

    pub(crate) fn consume_if_suppressed(&self, content: &ClipboardContent) -> bool {
        let fingerprint = content.fingerprint();
        let now = Instant::now();
        let Ok(mut recent) = self.recent.lock() else {
            return false;
        };
        recent.retain(|(_, recorded_at)| now.duration_since(*recorded_at) < REMOTE_SUPPRESSION_TTL);
        if let Some(index) = recent
            .iter()
            .position(|(recorded, _)| *recorded == fingerprint)
        {
            recent.remove(index);
            true
        } else {
            false
        }
    }
}

fn should_retry_observation(
    current: &str,
    delivered: &str,
    attempted: &str,
    retry_elapsed: bool,
) -> bool {
    current != delivered && (current != attempted || retry_elapsed)
}

fn should_emit_health_log(elapsed: Duration) -> bool {
    elapsed >= Duration::from_secs(30)
}

impl ClipboardContent {
    fn fingerprint(&self) -> ClipboardFingerprint {
        let mut hasher = DefaultHasher::new();
        match self {
            ClipboardContent::Text(text) => {
                text.hash(&mut hasher);
                ClipboardFingerprint {
                    kind: 1,
                    digest: hasher.finish(),
                }
            }
            ClipboardContent::Image {
                width,
                height,
                bytes,
            } => {
                width.hash(&mut hasher);
                height.hash(&mut hasher);
                bytes.hash(&mut hasher);
                ClipboardFingerprint {
                    kind: 2,
                    digest: hasher.finish(),
                }
            }
            ClipboardContent::Files(paths) => {
                paths.hash(&mut hasher);
                ClipboardFingerprint {
                    kind: 3,
                    digest: hasher.finish(),
                }
            }
        }
    }

    pub fn data_type(&self) -> &'static str {
        match self {
            ClipboardContent::Text(_) => "text",
            ClipboardContent::Image { .. } => "image",
            ClipboardContent::Files(_) => "file",
        }
    }

    pub fn summary(&self) -> String {
        match self {
            ClipboardContent::Text(t) => {
                if t.chars().count() > 20 {
                    format!("{}...", t.chars().take(20).collect::<String>())
                } else {
                    t.clone()
                }
            }
            ClipboardContent::Image { .. } => "图片".to_string(),
            ClipboardContent::Files(v) => v.join(", "),
        }
    }

    pub fn size(&self) -> u64 {
        match self {
            ClipboardContent::Text(t) => t.len() as u64,
            ClipboardContent::Image { bytes, .. } => bytes.len() as u64,
            ClipboardContent::Files(v) => v
                .iter()
                .map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
                .sum(),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            ClipboardContent::Text(t) => t.as_bytes().to_vec(),
            ClipboardContent::Image { bytes, .. } => bytes.clone(),
            ClipboardContent::Files(_) => todo!("Files handled separately"),
        }
    }
}

#[cfg(windows)]
pub(crate) type ClipboardStamp = u32;
#[cfg(not(windows))]
pub(crate) type ClipboardStamp = Option<ClipboardFingerprint>;

#[cfg(windows)]
pub(crate) fn clipboard_stamp() -> ClipboardStamp {
    use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
    unsafe { GetClipboardSequenceNumber() }
}

#[cfg(not(windows))]
pub(crate) fn clipboard_stamp() -> ClipboardStamp {
    read_clipboard_formats().ok().map(|content| content.fingerprint())
}

pub fn read_current_clipboard() -> Result<ClipboardContent, String> {
    #[cfg(windows)]
    {
        let sequence = clipboard_stamp();
        let result = read_clipboard_formats();
        if clipboard_stamp() != sequence {
            return Err("读取时剪贴板发生变化，请重新发送。".into());
        }
        result
    }
    #[cfg(not(windows))]
    read_clipboard_formats()
}

fn read_clipboard_formats() -> Result<ClipboardContent, String> {
    #[cfg(windows)]
    if let Ok(paths) = clipboard_win::get_clipboard::<Vec<String>, _>(clipboard_win::formats::FileList) {
        if !paths.is_empty() {
            return Ok(ClipboardContent::Files(paths));
        }
    }

    let mut clipboard = arboard::Clipboard::new().map_err(|_| "暂时无法打开剪贴板，请重试。")?;
    if let Ok(image) = clipboard.get_image() {
        if !image.bytes.is_empty() {
            return Ok(ClipboardContent::Image {
                width: image.width,
                height: image.height,
                bytes: image.bytes.into_owned(),
            });
        }
    }
    if let Ok(text) = clipboard.get_text() {
        if !text.is_empty() {
            return Ok(ClipboardContent::Text(text));
        }
    }
    Err("剪贴板中没有可发送的文本、图片或文件。".into())
}

pub fn set_text(text: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        clipboard_win::set_clipboard_string(text).map_err(|error| error.to_string())
    }

    #[cfg(not(windows))]
    {
        let _ = text;
        Err("Clipboard writes are not implemented on this platform".to_string())
    }
}

#[cfg(windows)]
pub fn set_files(paths: &[String]) -> Result<(), String> {
    use clipboard_win::{formats::FileList, Clipboard, Setter};

    if paths.is_empty() {
        return Err("Cannot write an empty file list to the clipboard".to_string());
    }

    let _clipboard = Clipboard::new_attempts(10).map_err(|error| error.to_string())?;
    FileList
        .write_clipboard(paths)
        .map_err(|error| error.to_string())
}

#[cfg(not(windows))]
pub fn set_files(_paths: &[String]) -> Result<(), String> {
    Ok(())
}

pub fn set_image(width: usize, height: usize, bytes: Vec<u8>) -> Result<(), String> {
    use std::borrow::Cow;

    if width == 0 || height == 0 || bytes.len() != width.saturating_mul(height).saturating_mul(4) {
        return Err("Invalid RGBA image payload".to_string());
    }

    let mut clipboard = arboard::Clipboard::new().map_err(|error| error.to_string())?;
    clipboard
        .set_image(arboard::ImageData {
            width,
            height,
            bytes: Cow::Owned(bytes),
        })
        .map_err(|error| error.to_string())
}

#[cfg(windows)]
pub struct ClipboardListener;

#[cfg(windows)]
impl ClipboardListener {
    pub fn new() -> Self {
        Self
    }

    pub fn start<F, D>(
        &self,
        suppression: ClipboardSuppression,
        should_observe: impl Fn() -> bool + Send + 'static,
        on_change: F,
        on_diagnostic: D,
    )
    where
        F: Fn(ClipboardContent) -> Result<bool, String> + Send + 'static,
        D: Fn(String) + Send + 'static,
    {
        use clipboard_win::{
            formats::{FileList, Unicode},
            get_clipboard,
        };

        std::thread::spawn(move || {
            const RETRY_INTERVAL: Duration = Duration::from_secs(2);
            let mut last_text = String::new();
            let mut attempted_text = String::new();
            let mut last_text_attempt = Instant::now() - RETRY_INTERVAL;
            let mut last_files: Vec<String> = Vec::new();
            let mut attempted_files: Vec<String> = Vec::new();
            let mut last_files_attempt = Instant::now() - RETRY_INTERVAL;
            let mut last_image: Vec<u8> = Vec::new();
            let mut attempted_image: Vec<u8> = Vec::new();
            let mut last_image_attempt = Instant::now() - RETRY_INTERVAL;
            let mut last_health_log = Instant::now();

            on_diagnostic("clipboard-monitor started interval=300ms retry=2s".to_string());

            loop {
                std::thread::sleep(std::time::Duration::from_millis(300));
                if should_emit_health_log(last_health_log.elapsed()) {
                    on_diagnostic("clipboard-monitor alive".to_string());
                    last_health_log = Instant::now();
                }

                if !should_observe() {
                    continue;
                }

                if let Ok(text) = get_clipboard::<String, _>(Unicode) {
                    if !text.is_empty()
                        && should_retry_observation(
                            &text,
                            &last_text,
                            &attempted_text,
                            last_text_attempt.elapsed() >= RETRY_INTERVAL,
                        )
                    {
                        attempted_text = text.clone();
                        last_text_attempt = Instant::now();
                        let content = ClipboardContent::Text(text.clone());
                        if suppression.consume_if_suppressed(&content) {
                            last_text = text;
                            on_diagnostic(
                                "clipboard-read type=text origin=remote status=suppressed"
                                    .to_string(),
                            );
                        } else {
                            on_diagnostic(format!(
                                "clipboard-read type=text size={} summary={}",
                                content.size(),
                                content.summary()
                            ));
                            match on_change(content) {
                                Ok(sent) => {
                                    last_text = text;
                                    let status = if sent { "sent" } else { "skipped" };
                                    on_diagnostic(format!("clipboard-send type=text status={status}"));
                                }
                                Err(error) => on_diagnostic(format!(
                                    "clipboard-send type=text status=failed error={error}"
                                )),
                            }
                        }
                    }
                }

                if let Ok(files) = get_clipboard::<Vec<String>, _>(FileList) {
                    let retry_elapsed = last_files_attempt.elapsed() >= RETRY_INTERVAL;
                    if !files.is_empty()
                        && (files != last_files)
                        && (files != attempted_files || retry_elapsed)
                    {
                        attempted_files = files.clone();
                        last_files_attempt = Instant::now();
                        let content = ClipboardContent::Files(files.clone());
                        if suppression.consume_if_suppressed(&content) {
                            last_files = files;
                            on_diagnostic(
                                "clipboard-read type=file origin=remote status=suppressed"
                                    .to_string(),
                            );
                        } else {
                            on_diagnostic(format!(
                                "clipboard-read type=file size={} summary={}",
                                content.size(),
                                content.summary()
                            ));
                            match on_change(content) {
                                Ok(sent) => {
                                    last_files = files;
                                    let status = if sent { "sent" } else { "skipped" };
                                    on_diagnostic(format!("clipboard-send type=file status={status}"));
                                }
                                Err(error) => on_diagnostic(format!(
                                    "clipboard-send type=file status=failed error={error}"
                                )),
                            }
                        }
                    }
                }

                if let Ok(mut clipboard) = arboard::Clipboard::new() {
                    if let Ok(image) = clipboard.get_image() {
                        let width = image.width;
                        let height = image.height;
                        let bytes = image.bytes.into_owned();
                        if !bytes.is_empty()
                            && bytes != last_image
                            && (bytes != attempted_image
                                || last_image_attempt.elapsed() >= RETRY_INTERVAL)
                        {
                            attempted_image = bytes.clone();
                            last_image_attempt = Instant::now();
                            let content = ClipboardContent::Image {
                                width,
                                height,
                                bytes: bytes.clone(),
                            };
                            if suppression.consume_if_suppressed(&content) {
                                last_image = bytes;
                                on_diagnostic(
                                    "clipboard-read type=image origin=remote status=suppressed"
                                        .to_string(),
                                );
                            } else {
                                on_diagnostic(format!(
                                    "clipboard-read type=image width={} height={} size={}",
                                    width,
                                    height,
                                    content.size()
                                ));
                                match on_change(content) {
                                    Ok(sent) => {
                                        last_image = bytes;
                                        let status = if sent { "sent" } else { "skipped" };
                                        on_diagnostic(format!("clipboard-send type=image status={status}"));
                                    }
                                    Err(error) => on_diagnostic(format!(
                                        "clipboard-send type=image status=failed error={error}"
                                    )),
                                }
                            }
                        }
                    }
                }
            }
        });
    }
}

#[cfg(not(windows))]
pub struct ClipboardListener;

#[cfg(not(windows))]
impl ClipboardListener {
    pub fn new() -> Self {
        Self
    }
    pub fn start<F, D>(
        &self,
        _suppression: ClipboardSuppression,
        _should_observe: impl Fn() -> bool + Send + 'static,
        _on_change: F,
        _on_diagnostic: D,
    )
    where
        F: Fn(ClipboardContent) -> Result<bool, String> + Send + 'static,
        D: Fn(String) + Send + 'static,
    {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_a_failed_clipboard_value_after_the_retry_interval() {
        assert!(should_retry_observation("new", "old", "", false));
        assert!(!should_retry_observation("new", "old", "new", false));
        assert!(should_retry_observation("new", "old", "new", true));
        assert!(!should_retry_observation("new", "new", "new", true));
    }

    #[test]
    fn unicode_text_summary_never_slices_inside_a_character() {
        let text = "\u{4e2d}".repeat(21);
        let summary = ClipboardContent::Text(text).summary();

        assert_eq!(summary, format!("{}...", "\u{4e2d}".repeat(20)));
    }

    #[test]
    fn clipboard_health_log_is_rate_limited() {
        assert!(!should_emit_health_log(Duration::from_secs(29)));
        assert!(should_emit_health_log(Duration::from_secs(30)));
    }

    #[test]
    fn remote_clipboard_content_is_suppressed_once_without_looping_back() {
        let suppression = ClipboardSuppression::new();
        let content = ClipboardContent::Text("received remotely".to_string());

        suppression.record(&content);
        assert!(suppression.consume_if_suppressed(&content));
        assert!(!suppression.consume_if_suppressed(&content));
    }

    #[test]
    fn failed_remote_clipboard_write_can_remove_suppression() {
        let suppression = ClipboardSuppression::new();
        let content = ClipboardContent::Files(vec!["C:\\received.txt".to_string()]);

        suppression.record(&content);
        suppression.forget(&content);
        assert!(!suppression.consume_if_suppressed(&content));
    }
}
