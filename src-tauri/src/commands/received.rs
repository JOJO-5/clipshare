use std::collections::VecDeque;
use std::io::{ErrorKind, Write};
use std::net::IpAddr;

use serde::Serialize;

use super::*;

pub(crate) mod inbox;
use crate::config::InboxPin;

const HISTORY_ITEMS: usize = 20;
const HISTORY_BYTES: usize = 32 * 1024 * 1024;

struct ReceivedClip {
    id: u64,
    content: ClipboardContent,
    time: String,
    source: Option<IpAddr>,
}

pub(super) struct ReceiveHistory {
    items: VecDeque<ReceivedClip>,
    bytes: usize,
    latest_id: u64,
    auto_copy: bool,
    pins: Vec<InboxPin>,
    deleted_inbox_item: Option<inbox::DeletedInboxItem>,
    inbox_deletion_token: u64,
}

impl Default for ReceiveHistory {
    fn default() -> Self {
        Self {
            items: VecDeque::new(),
            bytes: 0,
            latest_id: 0,
            auto_copy: true,
            pins: Vec::new(),
            deleted_inbox_item: None,
            inbox_deletion_token: 0,
        }
    }
}

impl ReceiveHistory {
    pub(super) fn from_config(config: &AppConfig) -> Self {
        Self {
            auto_copy: config.inbox_auto_copy,
            pins: config.inbox_pins.clone(),
            ..Self::default()
        }
    }

    fn content_bytes(content: &ClipboardContent) -> usize {
        match content {
            ClipboardContent::Text(text) => text.len(),
            ClipboardContent::Image { bytes, .. } => bytes.len(),
            ClipboardContent::Files(paths) => paths.iter().map(String::len).sum(),
        }
    }

    fn insert(&mut self, content: ClipboardContent, time: String, source: Option<IpAddr>) -> Option<u64> {
        let bytes = Self::content_bytes(&content);
        if bytes > HISTORY_BYTES {
            return None;
        }
        while self.items.len() >= HISTORY_ITEMS || self.bytes + bytes > HISTORY_BYTES {
            let oldest = self.items.pop_front().expect("history exceeds its limit");
            self.bytes -= Self::content_bytes(&oldest.content);
        }
        self.latest_id += 1;
        self.bytes += bytes;
        self.items.push_back(ReceivedClip { id: self.latest_id, content, time, source });
        Some(self.latest_id)
    }

    pub(super) fn copy(&self, id: u64, suppression: &ClipboardSuppression) -> Result<(), String> {
        let clip = self
            .items
            .iter()
            .find(|clip| clip.id == id)
            .ok_or("这条内容已超出近期可复制范围。")?;
        copy_content(&clip.content, suppression)
    }

    pub(super) fn clear(&mut self) {
        self.items.clear();
        self.bytes = 0;
        self.deleted_inbox_item = None;
    }
}

fn copy_content(content: &ClipboardContent, suppression: &ClipboardSuppression) -> Result<(), String> {
    if let ClipboardContent::Files(paths) = content {
        if !paths.iter().all(|path| Path::new(path).is_file()) {
            return Err("接收的文件已被移动或清理。".into());
        }
    }
    apply_content(suppression, content)
}

#[derive(Clone, Serialize)]
struct IncomingWeChat<'a> {
    #[serde(flatten)]
    message: &'a WeChatMessage,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<IpAddr>,
}

pub(super) struct IncomingClipboard {
    app: tauri::AppHandle,
    logs: Arc<Mutex<RecentLogs>>,
    suppression: Arc<ClipboardSuppression>,
    history: Arc<Mutex<ReceiveHistory>>,
}

impl IncomingClipboard {
    pub(super) fn new(app: tauri::AppHandle, state: &AppState) -> Self {
        Self {
            app,
            logs: Arc::clone(&state.logs),
            suppression: Arc::clone(&state.clipboard_suppression),
            history: Arc::clone(&state.receive_history),
        }
    }

    pub(super) fn receive(
        &self,
        data: Vec<u8>,
        kind: u8,
        source: Option<IpAddr>,
    ) -> Result<(), String> {
        // Serialize local clipboard writes with history updates and manual re-copy.
        let mut history = self.history.lock().map_err(|_| "接收记录暂时不可用。")?;
        let size = data.len() as u64;
        if kind == TYPE_WECHAT {
            let message = decode_wechat(&data)?;
            self.publish("wechat", &message.preview, size, source, None, &mut history);
            let _ = self.app.emit(
                "wechat-received",
                IncomingWeChat {
                    message: &message,
                    source,
                },
            );
            return Ok(());
        }

        let content = match kind {
            TYPE_TEXT => ClipboardContent::Text(String::from_utf8_lossy(&data).into_owned()),
            TYPE_IMAGE => {
                let (width, height, bytes) = decode_image(&data)?;
                ClipboardContent::Image {
                    width,
                    height,
                    bytes,
                }
            }
            TYPE_FILE => {
                let directory = dirs::download_dir()
                    .unwrap_or_else(|| AppConfig::config_dir().join("downloads"))
                    .join("ClipShare");
                let (name, bytes) = decode_file_parts(&data)?;
                let path = save_file(&directory, name, bytes)?;
                cleanup_received_files(&directory, &path);
                ClipboardContent::Files(vec![path.to_string_lossy().into_owned()])
            }
            _ => return Err(format!("Unsupported message type: {kind}")),
        };
        if history.auto_copy {
            apply_content(&self.suppression, &content)?;
        } else if ReceiveHistory::content_bytes(&content) > HISTORY_BYTES {
            return Err("内容超出剪贴板收件箱容量，请通过快传发送文件。".into());
        }

        let description = match &content {
            ClipboardContent::Text(text) if source.is_none() => text.clone(),
            ClipboardContent::Files(paths) => format!("已保存: {}", paths[0]),
            _ => content.summary(),
        };
        let data_type = content.data_type();
        self.publish(
            data_type,
            &description,
            size,
            source,
            Some(content),
            &mut history,
        );
        Ok(())
    }

    fn publish(
        &self,
        data_type: &str,
        description: &str,
        size: u64,
        source: Option<IpAddr>,
        content: Option<ClipboardContent>,
        history: &mut ReceiveHistory,
    ) {
        let mut entry = LogEntry::recv(data_type, description, size);
        entry.source = source;
        if let Some(ClipboardContent::Files(paths)) = &content {
            if let [path] = paths.as_slice() {
                entry.set_received_file(PathBuf::from(path));
            }
        }
        entry.write_to_file().ok();
        entry.copy_id = content.and_then(|content| history.insert(content, entry.time.clone(), source));
        entry.oldest_copy_id = history.items.front().map(|clip| clip.id);
        self.logs.lock().unwrap().push(entry.clone());
        let _ = self.app.emit("clipboard-received", &entry);
    }
}

#[command]
pub(crate) fn reveal_received_file(
    id: u64,
    app: tauri::AppHandle,
    state: State<AppState>,
) -> Result<(), String> {
    let path = state.logs.lock().unwrap().received_file(id)
        .ok_or("文件已被移动、清理或超出近期记录范围。")?;
    reveal_saved_path(&app, path)
}

pub(crate) fn reveal_saved_path(app: &tauri::AppHandle, path: PathBuf) -> Result<(), String> {
    if !path.is_file() && !path.is_dir() {
        return Err("文件已被移动、清理或超出近期记录范围。".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = app;
        std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn()
            .map_err(|error| error.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = app;
        std::process::Command::new("open").arg("-R").arg(&path)
            .spawn().map_err(|error| error.to_string())?;
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        use tauri_plugin_shell::ShellExt;
        let directory = if path.is_dir() {
            path.as_path()
        } else {
            path.parent().ok_or("找不到文件所在目录。")?
        };
        #[allow(deprecated)]
        app.shell().open(directory.to_string_lossy().as_ref(), None)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn apply_content(
    suppression: &ClipboardSuppression,
    content: &ClipboardContent,
) -> Result<(), String> {
    apply_received_clipboard(suppression, content, || match content {
        ClipboardContent::Text(text) => crate::clipboard::set_text(text),
        ClipboardContent::Image {
            width,
            height,
            bytes,
        } => crate::clipboard::set_image(*width, *height, bytes.clone()),
        ClipboardContent::Files(paths) => crate::clipboard::set_files(paths),
    })
}

fn save_file(directory: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    if name.is_empty()
        || name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        || name.ends_with(['.', ' '])
        || name.chars().any(char::is_control)
    {
        return Err("文件名无效。".into());
    }
    std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    let file_path = Path::new(name);
    let stem = file_path
        .file_stem()
        .and_then(|part| part.to_str())
        .ok_or("文件名无效。")?;
    let extension = file_path.extension().and_then(|part| part.to_str());
    for duplicate in 0..=MAX_RECEIVED_FILES {
        let path = if duplicate == 0 {
            directory.join(name)
        } else {
            let mut candidate = format!("{stem} ({duplicate})");
            if let Some(extension) = extension {
                candidate.push('.');
                candidate.push_str(extension);
            }
            directory.join(candidate)
        };
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        };
        if let Err(error) = file.write_all(bytes) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(error.to_string());
        }
        return Ok(path);
    }
    Err("同名文件过多，无法保存。".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insert(history: &mut ReceiveHistory, content: ClipboardContent) -> Option<u64> {
        history.insert(content, String::new(), None)
    }

    #[test]
    fn recent_items_make_room_and_keep_ids_after_clear() {
        let mut history = ReceiveHistory::default();
        for index in 0..=HISTORY_ITEMS {
            assert_eq!(
                insert(&mut history, ClipboardContent::Text(index.to_string())),
                Some(index as u64 + 1)
            );
        }
        assert_eq!(history.items.len(), HISTORY_ITEMS);
        assert_eq!(history.items.front().unwrap().id, 2);
        history.clear();
        assert_eq!(history.bytes, 0);
        assert_eq!(
            insert(&mut history, ClipboardContent::Text("new".into())),
            Some(HISTORY_ITEMS as u64 + 2)
        );
    }

    #[test]
    fn recent_images_share_a_memory_limit() {
        let mut history = ReceiveHistory::default();
        let image = || ClipboardContent::Image {
            width: 2048,
            height: 4096,
            bytes: vec![0; HISTORY_BYTES],
        };
        assert_eq!(
            insert(&mut history, ClipboardContent::Text("small".into())),
            Some(1)
        );
        assert_eq!(insert(&mut history, image()), Some(2));
        assert_eq!(history.items.len(), 1);
        assert_eq!(history.items.front().unwrap().id, 2);
    }

    #[test]
    fn incoming_files_keep_both_copies_and_reject_non_filenames() {
        let folder = std::env::temp_dir().join(format!(
            "clipshare-receive-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let first = save_file(&folder, "notes.txt", b"first").unwrap();
        let second = save_file(&folder, "notes.txt", b"second").unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"first");
        assert_eq!(std::fs::read(&second).unwrap(), b"second");
        assert!(save_file(&folder, "nested/name.txt", b"data").is_err());
        std::fs::remove_file(first).unwrap();
        std::fs::remove_file(second).unwrap();
        std::fs::remove_dir(folder).unwrap();
    }
}
