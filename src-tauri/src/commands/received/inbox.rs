use super::*;
use std::time::{Duration, Instant};

const MAX_PINS: usize = 32;
const MAX_PIN_BYTES: usize = 64 * 1024;
const UNDO_WINDOW: Duration = Duration::from_secs(10);
const PREVIEW_PAGE: usize = 16_384;
const PREVIEW_IMAGE_EDGE: usize = 320;

#[derive(Serialize)]
pub(crate) struct InboxSnapshot {
    auto_copy: bool,
    shortcut: Option<String>,
    items: Vec<InboxItem>,
}

#[derive(Serialize)]
struct InboxItem {
    id: u64,
    pinned: bool,
    kind: &'static str,
    preview: String,
    time: String,
    source: Option<IpAddr>,
    can_pin: bool,
}

#[derive(Serialize)]
pub(crate) struct InboxUndo {
    token: u64,
    ttl_ms: u64,
}

pub(super) struct DeletedInboxItem {
    token: u64,
    expires: Instant,
    pin: Option<InboxPin>,
    clip: Option<ReceivedClip>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum InboxPreview {
    Text { content: String, previous_offset: Option<usize>, next_offset: Option<usize> },
    Image { width: usize, height: usize, rgba: Vec<u8> },
    Files { paths: Vec<String> },
}

fn text_preview(text: &str, offset: usize) -> InboxPreview {
    let mut characters = text.chars().skip(offset);
    let content = characters.by_ref().take(PREVIEW_PAGE).collect();
    let next_offset = characters.next().map(|_| offset + PREVIEW_PAGE);
    InboxPreview::Text { content, previous_offset: offset.checked_sub(PREVIEW_PAGE), next_offset }
}

fn preview(text: &str) -> String {
    let mut characters = text.chars();
    let mut snippet: String = characters.by_ref().take(320).collect();
    if characters.next().is_some() {
        snippet.push('…');
    }
    snippet
}

fn text_kind(text: &str) -> &'static str {
    if text.starts_with("https://") || text.starts_with("http://") {
        "link"
    } else {
        "text"
    }
}

fn matching(query: &str, source: Option<IpAddr>, text: &str) -> bool {
    query.is_empty()
        || source.is_some_and(|ip| ip.to_string().contains(query))
        || text.to_lowercase().contains(query)
}

impl ReceiveHistory {
    fn delete_inbox_item(
        &mut self,
        id: u64,
        pinned: bool,
        save_pins: impl FnOnce(&[InboxPin]) -> Result<(), String>,
    ) -> Result<Option<InboxUndo>, String> {
        let (index, pin) = if pinned {
            let Some(pin) = self.pins.iter().find(|pin| pin.id == id) else {
                return Ok(None);
            };
            let index = self.items.iter().rposition(|clip| {
                clip.time == pin.time
                    && clip.source == pin.source
                    && matches!(&clip.content, ClipboardContent::Text(text) if *text == pin.text)
            });
            let pins = self.pins_after_toggle(id, true)?;
            save_pins(&pins)?;
            let pin = pin.clone();
            self.pins = pins;
            (index, Some(pin))
        } else {
            (self.items.iter().position(|clip| clip.id == id), None)
        };
        let clip = index.and_then(|index| self.items.remove(index));
        if pin.is_none() && clip.is_none() {
            return Ok(None);
        }
        if let Some(clip) = &clip {
            self.bytes -= Self::content_bytes(&clip.content);
        }
        self.inbox_deletion_token += 1;
        let token = self.inbox_deletion_token;
        self.deleted_inbox_item = Some(DeletedInboxItem { token, expires: Instant::now() + UNDO_WINDOW, pin, clip });
        Ok(Some(InboxUndo { token, ttl_ms: UNDO_WINDOW.as_millis() as u64 }))
    }

    fn restore_inbox_item(
        &mut self,
        token: u64,
        save_pins: impl FnOnce(&[InboxPin]) -> Result<(), String>,
    ) -> Result<(), String> {
        let deleted = self.deleted_inbox_item.as_ref().filter(|item| item.token == token && Instant::now() < item.expires)
            .ok_or("这次删除已无法撤销。")?;
        if let Some(pin) = &deleted.pin {
            let mut pins = self.pins.clone();
            pins.retain(|item| item.text != pin.text);
            if pins.len() >= MAX_PINS {
                return Err("置顶已满，请先取消一项置顶。".into());
            }
            let index = pins.iter().position(|item| item.id > pin.id).unwrap_or(pins.len());
            pins.insert(index, pin.clone());
            save_pins(&pins)?;
            self.pins = pins;
        }
        if let Some(clip) = self.deleted_inbox_item.take().and_then(|item| item.clip) {
            let bytes = Self::content_bytes(&clip.content);
            while self.items.len() >= HISTORY_ITEMS || self.bytes + bytes > HISTORY_BYTES {
                let oldest = self.items.pop_front().expect("history exceeds its limit");
                self.bytes -= Self::content_bytes(&oldest.content);
            }
            let index = self.items.iter().position(|item| item.id > clip.id).unwrap_or(self.items.len());
            self.items.insert(index, clip);
            self.bytes += bytes;
        }
        Ok(())
    }

    fn preview_inbox_item(&self, id: u64, pinned: bool, offset: usize) -> Result<InboxPreview, String> {
        if pinned {
            let pin = self.pins.iter().find(|pin| pin.id == id).ok_or("这条置顶已移除。")?;
            return Ok(text_preview(&pin.text, offset));
        }
        let clip = self.items.iter().find(|clip| clip.id == id).ok_or("这条内容已过期。")?;
        Ok(match &clip.content {
            ClipboardContent::Text(text) => text_preview(text, offset),
            ClipboardContent::Files(paths) => InboxPreview::Files { paths: paths.clone() },
            ClipboardContent::Image { width, height, bytes } => {
                let largest = (*width).max(*height).max(PREVIEW_IMAGE_EDGE);
                let thumbnail_width = (width * PREVIEW_IMAGE_EDGE / largest).max(1);
                let thumbnail_height = (height * PREVIEW_IMAGE_EDGE / largest).max(1);
                let mut rgba = Vec::with_capacity(thumbnail_width * thumbnail_height * 4);
                for y in 0..thumbnail_height {
                    for x in 0..thumbnail_width {
                        let index = 4 * ((y * height / thumbnail_height) * width + x * width / thumbnail_width);
                        rgba.extend_from_slice(&bytes[index..index + 4]);
                    }
                }
                InboxPreview::Image { width: thumbnail_width, height: thumbnail_height, rgba }
            }
        })
    }

    fn inbox_items(&self, query: &str) -> Vec<InboxItem> {
        let query = query.trim().to_lowercase();
        let mut entries = Vec::new();
        for pin in self.pins.iter().rev() {
            if matching(&query, pin.source, &pin.text) {
                entries.push(InboxItem {
                    id: pin.id,
                    pinned: true,
                    kind: text_kind(&pin.text),
                    preview: preview(&pin.text),
                    time: pin.time.clone(),
                    source: pin.source,
                    can_pin: true,
                });
            }
        }
        for clip in self.items.iter().rev() {
            let (kind, description, can_pin) = match &clip.content {
                ClipboardContent::Text(text) => {
                    if self.pins.iter().any(|pin| pin.text == *text) {
                        continue;
                    }
                    if !matching(&query, clip.source, text) {
                        continue;
                    }
                    (text_kind(text), preview(text), text.len() <= MAX_PIN_BYTES)
                }
                ClipboardContent::Image { width, height, .. } => {
                    let dimensions = format!("图片 · {width} × {height}");
                    if !matching(&query, clip.source, &dimensions) {
                        continue;
                    }
                    ("image", dimensions, false)
                }
                ClipboardContent::Files(paths) => {
                    let names = paths
                        .iter()
                        .map(|path| {
                            Path::new(path)
                                .file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("文件")
                        })
                        .collect::<Vec<_>>()
                        .join("、");
                    if !matching(&query, clip.source, &names) {
                        continue;
                    }
                    ("file", preview(&names), false)
                }
            };
            entries.push(InboxItem {
                id: clip.id,
                pinned: false,
                kind,
                preview: description,
                time: clip.time.clone(),
                source: clip.source,
                can_pin,
            });
        }
        entries
    }

    fn pins_after_toggle(&self, id: u64, pinned: bool) -> Result<Vec<InboxPin>, String> {
        let mut pins = self.pins.clone();
        if pinned {
            pins.retain(|pin| pin.id != id);
            return Ok(pins);
        }
        let clip = self
            .items
            .iter()
            .find(|clip| clip.id == id)
            .ok_or("这条内容已过期。")?;
        let ClipboardContent::Text(text) = &clip.content else {
            return Err("置顶支持文本和链接。".into());
        };
        if text.len() > MAX_PIN_BYTES {
            return Err("这段文字太长，无法置顶。".into());
        }
        if pins.iter().any(|pin| pin.text == *text) {
            return Ok(pins);
        }
        if pins.len() >= MAX_PINS {
            return Err("置顶已满，请先取消一项置顶。".into());
        }
        let next_id = pins
            .iter()
            .chain(self.deleted_inbox_item.as_ref().and_then(|deleted| deleted.pin.as_ref()))
            .map(|pin| pin.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        pins.push(InboxPin {
            id: next_id,
            text: text.clone(),
            time: clip.time.clone(),
            source: clip.source,
        });
        Ok(pins)
    }
}

fn persist_inbox_pins(pins: &[InboxPin]) -> Result<(), String> {
    AppConfig::update(|config| {
        config.inbox_pins = pins.to_vec();
        Ok(())
    }).map(|_| ())
}

#[command]
pub(crate) async fn delete_clipboard_inbox_item(
    id: u64,
    pinned: bool,
    app: tauri::AppHandle,
) -> Result<Option<InboxUndo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let history = Arc::clone(&state.receive_history);
        let undo = history.lock().map_err(|_| "收件箱暂时不可用。")?
            .delete_inbox_item(id, pinned, persist_inbox_pins)?;
        if let Some(token) = undo.as_ref().map(|undo| undo.token) {
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(UNDO_WINDOW).await;
                if let Ok(mut history) = history.lock() {
                    if history.deleted_inbox_item.as_ref().is_some_and(|item| item.token == token) {
                        history.deleted_inbox_item = None;
                    }
                }
            });
        }
        Ok(undo)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[command]
pub(crate) async fn restore_clipboard_inbox_item(token: u64, app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut history = state.receive_history.lock().map_err(|_| "收件箱暂时不可用。")?;
        history.restore_inbox_item(token, persist_inbox_pins)
    }).await.map_err(|error| error.to_string())?
}

#[command]
pub(crate) async fn preview_clipboard_inbox_item(
    id: u64,
    pinned: bool,
    offset: usize,
    app: tauri::AppHandle,
) -> Result<InboxPreview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let history = state.receive_history.lock().map_err(|_| "收件箱暂时不可用。")?;
        history.preview_inbox_item(id, pinned, offset)
    }).await.map_err(|error| error.to_string())?
}

#[command]
pub(crate) async fn get_clipboard_inbox(
    query: String,
    app: tauri::AppHandle,
) -> Result<InboxSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let history = state
            .receive_history
            .lock()
            .map_err(|_| "收件箱暂时不可用。")?;
        Ok(InboxSnapshot {
            auto_copy: history.auto_copy,
            shortcut: crate::inbox_window::shortcut(&app),
            items: history.inbox_items(&query),
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[command]
pub(crate) async fn copy_clipboard_inbox_item(
    id: u64,
    pinned: bool,
    app: tauri::AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let history = state
            .receive_history
            .lock()
            .map_err(|_| "收件箱暂时不可用。")?;
        if pinned {
            let pin = history
                .pins
                .iter()
                .find(|pin| pin.id == id)
                .ok_or("这条置顶已移除。")?;
            return copy_content(
                &ClipboardContent::Text(pin.text.clone()),
                &state.clipboard_suppression,
            );
        }
        history.copy(id, &state.clipboard_suppression)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[command]
pub(crate) async fn toggle_clipboard_inbox_pin(
    id: u64,
    pinned: bool,
    app: tauri::AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut history = state
            .receive_history
            .lock()
            .map_err(|_| "收件箱暂时不可用。")?;
        let pins = history.pins_after_toggle(id, pinned)?;
        let config = AppConfig::update(|config| {
            config.inbox_pins = pins;
            Ok(())
        })?;
        history.pins = config.inbox_pins;
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[command]
pub(crate) async fn set_clipboard_inbox_auto_copy(
    enabled: bool,
    app: tauri::AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut history = state
            .receive_history
            .lock()
            .map_err(|_| "收件箱暂时不可用。")?;
        AppConfig::update(|config| {
            config.inbox_auto_copy = enabled;
            Ok(())
        })?;
        history.auto_copy = enabled;
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[command]
pub(crate) fn reveal_clipboard_inbox_file(
    id: u64,
    app: tauri::AppHandle,
    state: State<AppState>,
) -> Result<(), String> {
    let path = {
        let history = state
            .receive_history
            .lock()
            .map_err(|_| "收件箱暂时不可用。")?;
        history
            .items
            .iter()
            .find(|clip| clip.id == id)
            .and_then(|clip| match &clip.content {
                ClipboardContent::Files(paths) => paths.first().map(PathBuf::from),
                _ => None,
            })
            .ok_or("找不到这条接收记录中的文件。")?
    };
    reveal_saved_path(&app, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_a_deleted_pin_and_its_original_record_once() {
        let mut history = ReceiveHistory::default();
        let original = history.insert(ClipboardContent::Text("report".into()), "original".into(), None).unwrap();
        history.pins = history.pins_after_toggle(original, false).unwrap();
        let pin = history.pins[0].id;
        let deleted = history.delete_inbox_item(pin, true, |_| Ok(())).unwrap().unwrap();
        assert!(history.inbox_items("").is_empty());
        assert!(history.restore_inbox_item(deleted.token, |_| Err("disk full".into())).is_err());
        assert!(history.inbox_items("").is_empty());
        history.restore_inbox_item(deleted.token, |_| Ok(())).unwrap();
        assert_eq!(history.inbox_items("")[0].id, pin);
        assert_eq!(history.items[0].id, original);
        assert!(history.restore_inbox_item(deleted.token, |_| Ok(())).is_err());
    }

    #[test]
    fn previews_text_after_the_list_excerpt() {
        let mut history = ReceiveHistory::default();
        let text = format!("{}部署地址", "内容".repeat(330));
        let id = history.insert(ClipboardContent::Text(text.clone()), "now".into(), None).unwrap();
        assert!(matches!(history.preview_inbox_item(id, false, 0).unwrap(),
            InboxPreview::Text { content, next_offset: None, .. } if content == text));
    }

    #[test]
    fn only_the_latest_unexpired_deletion_can_be_restored() {
        let mut history = ReceiveHistory::default();
        let first = history.insert(ClipboardContent::Text("one".into()), "first".into(), None).unwrap();
        let second = history.insert(ClipboardContent::Text("two".into()), "second".into(), None).unwrap();
        let old = history.delete_inbox_item(first, false, |_| unreachable!()).unwrap().unwrap();
        let current = history.delete_inbox_item(second, false, |_| unreachable!()).unwrap().unwrap();
        assert!(history.restore_inbox_item(old.token, |_| unreachable!()).is_err());
        history.deleted_inbox_item.as_mut().unwrap().expires = Instant::now();
        assert!(history.restore_inbox_item(current.token, |_| unreachable!()).is_err());
        assert!(history.inbox_items("").is_empty());
    }

    #[test]
    fn inbox_deletion_preserves_other_records_and_reclaims_history_capacity() {
        let mut history = ReceiveHistory::default();
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("report.txt");
        std::fs::write(&file, "report").unwrap();
        let path = file.to_string_lossy().into_owned();
        let id = history.insert(ClipboardContent::Files(vec![path]), "file".into(), None).unwrap();
        history.insert(ClipboardContent::Text("other".into()), "text".into(), None);

        history.delete_inbox_item(id, false, |_| panic!("recent deletion must not write pins")).unwrap();
        assert_eq!(history.inbox_items("")[0].preview, "other");
        assert_eq!(history.bytes, "other".len());
        assert!(file.is_file());
    }

    #[test]
    fn deleting_a_pin_removes_its_original_record_only_after_persisting() {
        let mut history = ReceiveHistory::default();
        let text = ClipboardContent::Text("report".into());
        let original = history.insert(text.clone(), "original".into(), None).unwrap();
        let duplicate = history.insert(text, "later".into(), None).unwrap();
        history.pins = history.pins_after_toggle(original, false).unwrap();
        let pin = history.pins[0].id;
        assert!(history.delete_inbox_item(pin, true, |_| Err("disk full".into())).is_err());
        assert!(history.inbox_items("")[0].pinned);
        history.delete_inbox_item(pin, true, |pins| {
            assert!(pins.is_empty());
            Ok(())
        }).unwrap();
        let recent = history.inbox_items("");
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].id, duplicate);
        assert!(!recent[0].pinned);
    }

    #[test]
    fn inbox_preferences_restore_without_exposing_pinned_text_in_general_settings() {
        let config: AppConfig = serde_json::from_value(serde_json::json!({
            "inbox_auto_copy": false,
            "inbox_pins": [{"id": 1, "text": "例行答复", "time": "2026-12-04T12:00:00", "source": null}]
        })).unwrap();
        let inbox = ReceiveHistory::from_config(&config);
        assert!(!inbox.auto_copy);
        assert_eq!(inbox.inbox_items("答复")[0].preview, "例行答复");
        assert!(config.for_frontend().inbox_pins.is_empty());
    }

    #[test]
    fn inbox_searches_full_content_and_source_and_keeps_explicit_pins_after_clearing_recent() {
        let mut history = ReceiveHistory::default();
        let text = format!("{}部署地址", "内容".repeat(330));
        history.insert(
            ClipboardContent::Text(text),
            "2026-12-04T12:00:00".into(),
            Some("192.168.9.42".parse().unwrap()),
        );
        assert_eq!(history.inbox_items("部署地址").len(), 1);
        assert_eq!(history.inbox_items("192.168.9.42").len(), 1);
        assert!(history.inbox_items("其它").is_empty());
        history.pins = history.pins_after_toggle(1, false).unwrap();
        assert_eq!(history.inbox_items("").len(), 1);
        history.clear();
        assert!(history.inbox_items("部署地址")[0].pinned);
    }
}
