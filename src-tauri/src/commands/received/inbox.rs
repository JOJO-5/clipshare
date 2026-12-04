use super::*;

const MAX_PINS: usize = 32;
const MAX_PIN_BYTES: usize = 64 * 1024;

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
    ) -> Result<(), String> {
        let index = if pinned {
            let Some(pin) = self.pins.iter().find(|pin| pin.id == id) else {
                return Ok(());
            };
            let index = self.items.iter().rposition(|clip| {
                clip.time == pin.time
                    && clip.source == pin.source
                    && matches!(&clip.content, ClipboardContent::Text(text) if *text == pin.text)
            });
            let pins = self.pins_after_toggle(id, true)?;
            save_pins(&pins)?;
            self.pins = pins;
            index
        } else {
            self.items.iter().position(|clip| clip.id == id)
        };
        if let Some(clip) = index.and_then(|index| self.items.remove(index)) {
            self.bytes -= Self::content_bytes(&clip.content);
        }
        Ok(())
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

#[command]
pub(crate) async fn delete_clipboard_inbox_item(
    id: u64,
    pinned: bool,
    app: tauri::AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let mut history = state.receive_history.lock().map_err(|_| "收件箱暂时不可用。")?;
        history.delete_inbox_item(id, pinned, |pins| {
            AppConfig::update(|config| {
                config.inbox_pins = pins.to_vec();
                Ok(())
            })?;
            Ok(())
        })
    })
    .await
    .map_err(|error| error.to_string())?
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
