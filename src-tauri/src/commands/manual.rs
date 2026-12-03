use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::atomic::AtomicU64;
use std::thread;

use serde::Serialize;
use tauri::ipc::Channel;

use crate::clipboard::read_current_clipboard;
use crate::config::{DeviceGroup, PairedReceiver, SavedTarget, SendTarget, MAX_SEND_TARGETS};
use crate::network::{
    manual::{send_frames, Delivery, DeliveryState, SendFrame},
    MAX_MESSAGE_SIZE,
};

use super::*;

#[derive(Default)]
pub(super) struct ManualSendState {
    operation: tokio::sync::Mutex<()>,
    last: Mutex<Option<ManualBatch>>,
    next_id: AtomicU64,
}

impl ManualSendState {
    pub(super) fn try_operation(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
        self.operation
            .try_lock()
            .map_err(|_| "手动发送正在进行，请稍后再试。".into())
    }
}

pub(crate) fn lock_operation(state: &AppState) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
    state.manual_send.try_operation()
}

pub(crate) fn remember_pair(app: &tauri::AppHandle, pair: PairedReceiver, name: &str) -> Result<Vec<SavedTarget>, String> {
    let target = pair.target.clone();
    let config = AppConfig::update(|config| {
        if let Some(existing) = config.paired_receivers.iter().find(|peer| peer.device_id == pair.device_id) {
            let previous = existing.target.clone();
            if previous != target {
                if config.send_targets.iter().any(|saved| saved.target == target) {
                    return Err("新地址与已保存的另一台设备冲突。".into());
                }
                config.replace_paired_address(&previous, &target);
            }
        }
        if let Some(saved) = config.send_targets.iter_mut().find(|saved| saved.target == target) {
            saved.paired = true;
        } else {
            if config.send_targets.len() >= MAX_SEND_TARGETS {
                return Err(format!("最多保存 {MAX_SEND_TARGETS} 个接收地址。"));
            }
            config.send_targets.push(SavedTarget {
                target: target.clone(), name: name.trim().chars().take(32).collect(), paired: true,
            });
        }
        config.paired_receivers.retain(|peer| peer.target != target);
        config.paired_receivers.push(pair);
        Ok(())
    })?;
    update_paired_devices(app, &config, Some(&target));
    Ok(config.send_targets)
}

pub(crate) fn move_paired_receiver(
    app: &tauri::AppHandle,
    expected: &PairedReceiver,
    target: SendTarget,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let _operation = lock_operation(&state)?;
    let config = AppConfig::update(|config| {
        if !config.paired_receivers.iter().any(|peer|
            peer.target == expected.target && peer.device_id == expected.device_id && peer.key.id == expected.key.id
        ) || config.send_targets.iter().any(|saved| saved.target == target) {
            return Err("设备列表已变更。".into());
        }
        config.replace_paired_address(&expected.target, &target);
        Ok(())
    })?;
    update_paired_devices(app, &config, None);
    Ok(())
}

fn update_paired_devices(app: &tauri::AppHandle, config: &AppConfig, reset: Option<&SendTarget>) {
    let state = app.state::<AppState>();
    state.push.refresh_targets(config, reset);
    crate::tray::refresh(app);
    let _ = app.emit("saved-devices-changed", ());
    let _ = app.emit("push-changed", ());
}

struct ManualBatch {
    id: u64,
    payload: Arc<PreparedClipboard>,
    retry_from: HashMap<SendTarget, usize>,
}

#[derive(Serialize)]
pub(crate) struct RetryableBatch {
    batch_id: u64,
    targets: Vec<SendTarget>,
}

#[command]
pub(crate) fn get_retryable_batch(state: State<AppState>) -> Option<RetryableBatch> {
    let last = state.manual_send.last.lock().unwrap();
    let batch = last.as_ref()?;
    Some(RetryableBatch {
        batch_id: batch.id,
        targets: batch.retry_from.keys().cloned().collect(),
    })
}

pub(super) struct PreparedClipboard {
    pub(super) label: String,
    pub(super) frames: Vec<SendFrame>,
}

#[derive(Serialize)]
pub(crate) struct SendReport {
    batch_id: u64,
    label: String,
    deliveries: Vec<Delivery>,
}

fn normalize_targets(targets: Vec<SendTarget>) -> Result<Vec<SendTarget>, String> {
    if targets.len() > MAX_SEND_TARGETS {
        return Err(format!("最多保存 {MAX_SEND_TARGETS} 个接收地址。"));
    }
    let targets: Vec<_> = targets
        .into_iter()
        .map(SendTarget::normalized)
        .collect::<Result<_, _>>()?;
    if targets.iter().collect::<HashSet<_>>().len() != targets.len() {
        return Err("接收地址重复。".into());
    }
    Ok(targets)
}

#[command]
pub(crate) fn save_send_targets(
    targets: Vec<SavedTarget>,
    state: State<AppState>,
    app: tauri::AppHandle,
) -> Result<Vec<SavedTarget>, String> {
    let _operation = state.manual_send.try_operation()?;
    let addresses = normalize_targets(targets.iter().map(|saved| saved.target.clone()).collect())?;
    let config = AppConfig::update(|config| {
        config.send_targets = addresses
            .into_iter()
            .zip(targets)
            .map(|(target, saved)| SavedTarget {
                paired: config.paired_receivers.iter().any(|paired| paired.target == target),
                target,
                name: saved.name.trim().chars().take(32).collect(),
            })
            .collect();
        config.paired_receivers.retain(|paired| config.send_targets.iter().any(|saved| saved.target == paired.target));
        config.selected_send_targets = config.remembered_send_targets();
        for group in &mut config.device_groups {
            group.targets.retain(|target| config.send_targets.iter().any(|saved| saved.target == *target));
        }
        config.device_groups.retain(|group| !group.targets.is_empty());
        Ok(())
    })?;
    crate::tray::refresh(&app);
    let _ = app.emit("saved-devices-changed", ());
    state.push.retain_saved(&config.send_targets, &app);
    let mut last = state.manual_send.last.lock().unwrap();
    if let Some(batch) = last.as_mut() {
        batch.retry_from.retain(|target, _| {
            config
                .send_targets
                .iter()
                .any(|saved| &saved.target == target)
        });
        if batch.retry_from.is_empty() {
            *last = None;
        }
    }
    Ok(config.send_targets)
}

#[command]
pub(crate) fn change_device_group(
    name: String,
    targets: Option<Vec<SendTarget>>,
    state: State<AppState>,
    app: tauri::AppHandle,
) -> Result<Vec<DeviceGroup>, String> {
    let name: String = name.trim().chars().take(32).collect();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err("请输入分组名称。".into());
    }
    let _operation = state.manual_send.try_operation()?;
    let config = AppConfig::update(|config| {
        let index = config.device_groups.iter().position(|group| group.name == name);
        if let Some(targets) = targets {
            let targets = selected_targets(targets, &config.send_targets)?;
            if targets.is_empty() {
                return Err("请先勾选分组里的设备。".into());
            }
            let group = DeviceGroup { name, targets };
            if let Some(index) = index {
                config.device_groups[index] = group;
            } else {
                if config.device_groups.len() >= MAX_SEND_TARGETS {
                    return Err(format!("最多保存 {MAX_SEND_TARGETS} 个分组。"));
                }
                config.device_groups.push(group);
            }
        } else if let Some(index) = index {
            config.device_groups.remove(index);
        }
        Ok(())
    })?;
    crate::tray::refresh(&app);
    let _ = app.emit("saved-devices-changed", ());
    Ok(config.device_groups)
}

#[command]
pub(crate) fn enter_manual_sender(state: State<AppState>) -> Result<(), String> {
    let _operation = state.manual_send.try_operation()?;
    let resume_push = state.push.active();
    AppConfig::update(|config| {
        config.role = "sender".into();
        config.resume_connection = true;
        config.resume_push = resume_push;
        Ok(())
    })?;
    let network = state.network.lock().unwrap();
    if !network.manual_sender_ready() {
        network.enter_manual_sender();
    }
    Ok(())
}

pub(super) fn require_manual_sender(state: &AppState) -> Result<(), String> {
    if !state.network.lock().unwrap().manual_sender_ready() {
        return Err("请先切换到多设备发送。".into());
    }
    Ok(())
}

pub(super) fn selected_targets(
    targets: Vec<SendTarget>,
    saved: &[SavedTarget],
) -> Result<Vec<SendTarget>, String> {
    let targets = normalize_targets(targets)?;
    if targets
        .iter()
        .any(|target| !saved.iter().any(|entry| &entry.target == target))
    {
        return Err("请勾选已保存的接收设备。".into());
    }
    Ok(targets)
}

#[command]
pub(crate) async fn send_clipboard_to_devices(
    targets: Vec<SendTarget>,
    progress: Channel<Delivery>,
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<SendReport, String> {
    send_once(targets, Some(progress), &app, &state).await
}

pub(crate) async fn send_once(
    targets: Vec<SendTarget>,
    progress: Option<Channel<Delivery>>,
    app: &tauri::AppHandle,
    state: &AppState,
) -> Result<SendReport, String> {
    let _operation = state.manual_send.try_operation()?;
    require_manual_sender(state)?;
    if progress.is_some() && state.push.active() {
        return Err("请先停止自动推送。".into());
    }
    let targets = selected_targets(targets, &AppConfig::load().send_targets)?;
    if targets.is_empty() {
        return Err("请勾选已保存的接收设备。".into());
    }

    let (payload, deliveries) = tauri::async_runtime::spawn_blocking(move || {
        let payload = prepare_clipboard(read_current_clipboard()?)?;
        let deliveries = thread::scope(|scope| {
            let workers: Vec<_> = targets
                .into_iter()
                .map(|target| {
                    let frames = &payload.frames;
                    let progress = &progress;
                    scope.spawn(move || deliver(target, frames, 0, progress.as_ref()))
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect::<Vec<_>>()
        });
        Ok::<_, String>((payload, deliveries))
    })
    .await
    .map_err(|_| "发送任务意外中断。")??;

    let batch_id = state.manual_send.next_id.fetch_add(1, Ordering::Relaxed) + 1;
    let log_batch = format!("manual-{batch_id}");
    let payload = Arc::new(payload);
    let retry_from: HashMap<_, _> = deliveries
        .iter()
        .filter(|delivery| delivery.state != DeliveryState::Sent)
        .map(|delivery| (delivery.target.clone(), delivery.acknowledged))
        .collect();
    *state.manual_send.last.lock().unwrap() = (!retry_from.is_empty()).then(|| ManualBatch {
        id: batch_id,
        payload: Arc::clone(&payload),
        retry_from,
    });
    for delivery in &deliveries {
        record_delivery(app, &state.logs, &payload.label, &payload.frames, delivery, &log_batch);
    }
    Ok(SendReport {
        batch_id,
        label: payload.label.clone(),
        deliveries,
    })
}

#[command]
pub(crate) async fn retry_send_to_device(
    batch_id: u64,
    target: SendTarget,
    progress: Channel<Delivery>,
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Delivery, String> {
    let _operation = state.manual_send.try_operation()?;
    require_manual_sender(state.inner())?;
    let target = target.normalized()?;
    if state.push.active() {
        return Err("请先停止自动推送。".into());
    }
    if !AppConfig::load()
        .send_targets
        .iter()
        .any(|saved| saved.target == target)
    {
        return Err("该接收地址已移除。".into());
    }
    let (payload, start) = {
        let last = state.manual_send.last.lock().unwrap();
        let batch = last
            .as_ref()
            .filter(|batch| batch.id == batch_id)
            .ok_or("这批内容已过期，请重新发送剪贴板。")?;
        let start = *batch
            .retry_from
            .get(&target)
            .ok_or("这台设备没有待重试的内容。")?;
        (Arc::clone(&batch.payload), start)
    };

    let (delivery, payload) = tauri::async_runtime::spawn_blocking(move || {
        (deliver(target, &payload.frames, start, Some(&progress)), payload)
    })
    .await
    .map_err(|_| "重试任务意外中断。")?;
    let mut last = state.manual_send.last.lock().unwrap();
    if let Some(batch) = last.as_mut() {
        if delivery.state == DeliveryState::Sent {
            batch.retry_from.remove(&delivery.target);
        } else {
            batch
                .retry_from
                .insert(delivery.target.clone(), delivery.acknowledged);
        }
        if batch.retry_from.is_empty() {
            *last = None;
        }
    }
    drop(last);
    record_delivery(
        &app,
        &state.logs,
        &payload.label,
        &payload.frames,
        &delivery,
        &format!("manual-{batch_id}"),
    );
    Ok(delivery)
}

fn deliver(
    target: SendTarget,
    frames: &[SendFrame],
    start: usize,
    progress: Option<&Channel<Delivery>>,
) -> Delivery {
    let delivery = send_frames(target, frames, start);
    if let Some(progress) = progress {
        let _ = progress.send(delivery.clone());
    }
    delivery
}

pub(super) fn record_delivery(
    app: &tauri::AppHandle,
    logs: &Mutex<RecentLogs>,
    label: &str,
    frames: &[SendFrame],
    delivery: &Delivery,
    batch: &str,
) {
    let mut entry = if delivery.state == DeliveryState::Sent {
        let data_type = match frames[0].kind {
            TYPE_TEXT => "text",
            TYPE_IMAGE => "image",
            _ => "file",
        };
        let size: u64 = frames.iter().map(|frame| frame.data.len() as u64).sum();
        LogEntry::send(data_type, label, size)
    } else {
        LogEntry::error(delivery.detail.as_deref().unwrap_or("发送失败。"))
    };
    entry.destination = Some(delivery.target.to_string());
    entry.batch = Some(batch.into());
    entry.write_to_file().ok();
    logs.lock().unwrap().push(entry.clone());
    let _ = app.emit("clipboard-changed", &entry);
}

const BATCH_LIMIT_ERROR: &str = "同一批剪贴板内容最多 100 MB，请分批发送。";

pub(super) fn prepare_clipboard(content: ClipboardContent) -> Result<PreparedClipboard, String> {
    let (label, frames) = match content {
        ClipboardContent::Text(text) => {
            if text.len() > MAX_MESSAGE_SIZE {
                return Err(BATCH_LIMIT_ERROR.into());
            }
            (
                "文本".into(),
                vec![SendFrame {
                    kind: TYPE_TEXT,
                    data: text.into_bytes(),
                }],
            )
        }
        ClipboardContent::Image {
            width,
            height,
            bytes,
        } => {
            if bytes.len() > MAX_MESSAGE_SIZE - 8 {
                return Err(BATCH_LIMIT_ERROR.into());
            }
            let data = encode_image(width, height, &bytes)?;
            (
                "图片".into(),
                vec![SendFrame {
                    kind: TYPE_IMAGE,
                    data,
                }],
            )
        }
        ClipboardContent::Files(paths) => {
            if paths.is_empty() {
                return Err("剪贴板文件列表为空。".into());
            }
            let mut remaining = MAX_MESSAGE_SIZE;
            let mut frames = Vec::new();
            for path in &paths {
                let data = read_file_frame(Path::new(path), remaining)?;
                remaining -= data.len();
                frames.push(SendFrame {
                    kind: TYPE_FILE,
                    data,
                });
            }
            (format!("{} 个文件", paths.len()), frames)
        }
    };
    Ok(PreparedClipboard { label, frames })
}

fn read_file_frame(path: &Path, remaining: usize) -> Result<Vec<u8>, String> {
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("文件名无效。")?;
    let file = std::fs::File::open(path).map_err(|_| format!("无法读取文件 {filename}。"))?;
    let stat = file
        .metadata()
        .map_err(|_| format!("无法读取文件 {filename}。"))?;
    if !stat.is_file() {
        return Err(format!("请复制文件后发送，{filename} 不是普通文件。"));
    }
    let mut data = FileMetadata {
        filename: filename.to_string(),
        file_size: stat.len(),
    }
    .to_bytes();
    let total = u64::try_from(data.len())
        .unwrap_or(u64::MAX)
        .saturating_add(stat.len());
    if total > remaining as u64 {
        return Err(BATCH_LIMIT_ERROR.into());
    }
    file.take(stat.len() + 1)
        .read_to_end(&mut data)
        .map_err(|_| format!("读取文件 {filename} 失败。"))?;
    if data.len() as u64 != total {
        return Err(format!("文件 {filename} 在读取时已发生变化，请重新发送。"));
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_book_rejects_equivalent_duplicates() {
        let a = SendTarget {
            ip: "[0:0:0:0:0:0:0:1]".into(),
            port: 9527,
        };
        let b = SendTarget {
            ip: "::1".into(),
            port: 9527,
        };
        assert!(normalize_targets(vec![a, b]).is_err());
    }

    #[test]
    fn retry_content_owns_the_original_file_bytes() {
        let suffix = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("clipshare-manual-{suffix}.txt"));
        std::fs::write(&path, b"snapshot").unwrap();
        let prepared =
            prepare_clipboard(ClipboardContent::Files(vec![path.to_string_lossy().into()]))
                .unwrap();
        std::fs::write(&path, b"changed").unwrap();
        assert_eq!(
            decode_file(&prepared.frames[0].data).unwrap().1,
            b"snapshot"
        );
        std::fs::remove_file(path).unwrap();
    }
}
