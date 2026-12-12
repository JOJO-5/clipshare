use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    net::{IpAddr, Ipv4Addr, Shutdown, TcpListener, TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tauri::{command, ipc::Channel, AppHandle, Emitter, Manager, State};
use tauri_plugin_shell::ShellExt;

use crate::config::{AppConfig, QuickAutoSender, SendTarget};

mod auth;
mod batch;
pub(crate) mod preferences;
mod resume;
#[cfg(windows)]
pub(crate) mod windows_picker;
#[cfg(windows)]
mod windows_send;

pub(crate) const PORT: u16 = 9528;
const MAGIC: &[u8; 4] = b"CSQ1";
const MAX_OFFER: usize = 4096;
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(45);
const IO_TIMEOUT: Duration = Duration::from_secs(20);
const TRANSFER_BUFFER_SIZE: usize = 128 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(150);
const ACCEPTED: u8 = 1;
const COMPLETE: u8 = 2;
type ResumeStream = (TcpStream, Option<auth::Auth>);

#[derive(Clone, Deserialize, Serialize)]
struct Offer {
    name: String,
    bytes: u64,
}

enum Request {
    File(Offer),
    Batch(batch::Manifest),
    Resumable(resume::Offer),
}

#[derive(Clone, Serialize)]
struct TransferSummary {
    name: String,
    bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    batch: Option<batch::Summary>,
}

impl TransferSummary {
    fn single(offer: &Offer) -> Self {
        Self { name: offer.name.clone(), bytes: offer.bytes, batch: None }
    }

    fn batch(manifest: &batch::Manifest) -> io::Result<Self> {
        let (bytes, batch) = manifest.validate()?;
        let name = if batch.root_count == 1 {
            batch.roots[0].clone()
        } else {
            format!("{} 个项目", batch.root_count)
        };
        Ok(Self { name, bytes, batch: Some(batch) })
    }
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ReceivePhase {
    Waiting,
    Receiving,
    Complete,
    Declined,
    Failed,
    Interrupted,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuickTrayStatus {
    Pending,
    Receiving,
    Complete,
    NeedsAttention,
}

#[derive(Clone, Serialize)]
pub(crate) struct IncomingTransfer {
    id: u64,
    peer: String,
    file: TransferSummary,
    received: u64,
    phase: ReceivePhase,
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_progress: Option<resume::FileProgress>,
    completed_files: usize,
    failed_files: usize,
    can_reveal: bool,
    unread: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    verified_sender: Option<[u8; 16]>,
    auto_received: bool,
}

struct Incoming {
    view: IncomingTransfer,
    decision: Option<mpsc::SyncSender<bool>>,
    saved_path: Option<PathBuf>,
}

impl Incoming {
    fn finish(&mut self, phase: ReceivePhase) {
        self.view.phase = phase;
        self.view.unread = matches!(phase, ReceivePhase::Complete | ReceivePhase::Failed | ReceivePhase::Interrupted);
    }

    fn tray_status(&self) -> Option<QuickTrayStatus> {
        match self.view.phase {
            ReceivePhase::Waiting if self.decision.is_some() => Some(QuickTrayStatus::Pending),
            ReceivePhase::Receiving => Some(QuickTrayStatus::Receiving),
            ReceivePhase::Complete if self.view.unread => Some(QuickTrayStatus::Complete),
            ReceivePhase::Failed | ReceivePhase::Interrupted if self.view.unread => Some(QuickTrayStatus::NeedsAttention),
            _ => None,
        }
    }
}

#[derive(Default)]
struct ReceiverState {
    claimed: AtomicBool,
    next_id: AtomicU64,
    incoming: Mutex<Option<Incoming>>,
    resumable: Mutex<resume::Sessions>,
}

impl ReceiverState {
    fn tray_status(&self) -> Option<QuickTrayStatus> {
        self.incoming.lock().unwrap().as_ref().and_then(Incoming::tray_status)
    }

    fn mark_seen(&self, id: u64) -> bool {
        let mut incoming = self.incoming.lock().unwrap();
        if let Some(request) = incoming.as_mut().filter(|request| request.view.id == id && request.view.unread) {
            request.view.unread = false;
            return true;
        }
        false
    }
}

struct Listener {
    stop: Arc<AtomicBool>,
    thread: thread::JoinHandle<()>,
}

struct Outgoing {
    cancelled: Arc<AtomicBool>,
    stream: Option<TcpStream>,
}

#[derive(Default)]
pub(crate) struct QuickTransferState {
    listener: Mutex<Option<Listener>>,
    receiver: Arc<ReceiverState>,
    outgoing: Arc<Mutex<Option<Outgoing>>>,
    draft: Mutex<Option<QuickDraft>>,
    #[cfg(windows)]
    draft_sequence: AtomicU64,
    recent_target: Mutex<Option<SendTarget>>,
    retry_job: Arc<Mutex<Option<resume::Job>>>,
}

#[derive(Clone, Serialize)]
struct QuickDraft {
    id: u64,
    path: String,
    destination: Option<SendTarget>,
    error: Option<String>,
}

impl QuickTransferState {
    pub(crate) fn receiving(&self) -> bool {
        self.listener.lock().unwrap().is_some()
    }

    #[cfg(windows)]
    pub(crate) fn pending(&self) -> Option<u64> {
        self.receiver.incoming.lock().unwrap().as_ref()
            .filter(|request| request.decision.is_some())
            .map(|request| request.view.id)
    }

    pub(crate) fn tray_status(&self) -> Option<QuickTrayStatus> {
        self.receiver.tray_status()
    }

    #[cfg(all(windows, not(feature = "win7-compat")))]
    pub(crate) fn has_tray_alert(&self, id: u64) -> bool {
        self.receiver.incoming.lock().unwrap().as_ref()
            .is_some_and(|request| request.view.id == id && request.tray_status().is_some())
    }

    fn snapshot(&self) -> QuickSnapshot {
        QuickSnapshot {
            receiving: self.receiving(),
            incoming: self
                .receiver
                .incoming
                .lock()
                .unwrap()
                .as_ref()
                .map(|request| request.view.clone()),
            #[cfg(windows)]
            explorer: true,
            #[cfg(not(windows))]
            explorer: false,
            draft: self.draft.lock().unwrap().clone(),
            recent_target: self.recent_target.lock().unwrap().clone(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct QuickSnapshot {
    receiving: bool,
    incoming: Option<IncomingTransfer>,
    explorer: bool,
    draft: Option<QuickDraft>,
    recent_target: Option<SendTarget>,
}

#[derive(Clone, Serialize)]
pub(crate) struct QuickProgress {
    sent: u64,
    total: u64,
    waiting: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<resume::FileProgress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Vec<resume::FileProgress>>,
    reconnecting: bool,
}

#[derive(Serialize)]
pub(crate) struct QuickSendResult {
    complete: bool,
    retry_id: Option<resume::TransferId>,
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Vec<resume::FileProgress>>,
}

fn changed(app: &AppHandle) {
    let _ = app.emit("quick-transfer-changed", ());
}

fn download_folder() -> PathBuf {
    preferences::receive_directory(&AppConfig::load())
}

#[command]
pub(crate) fn get_quick_transfer(state: State<'_, QuickTransferState>) -> QuickSnapshot {
    state.snapshot()
}

#[command]
pub(crate) fn mark_quick_receipt_seen(id: u64, window: tauri::WebviewWindow, state: State<'_, QuickTransferState>) {
    if window.label() == "main"
        && window.is_visible().unwrap_or(false)
        && !window.is_minimized().unwrap_or(true)
        && window.is_focused().unwrap_or(false)
        && state.receiver.mark_seen(id)
    {
        crate::tray::refresh_quick_alert(window.app_handle());
        changed(window.app_handle());
    }
}

#[cfg(windows)]
pub(crate) fn open_explorer_draft(app: &AppHandle, launch: crate::explorer_send::QuickLaunch) {
    let Some(state) = app.try_state::<QuickTransferState>() else { return };
    let destination = launch.destination.as_ref().and_then(|address| {
        AppConfig::load().quick_favorites.into_iter()
            .find(|item| item.target.to_string() == *address)
            .map(|item| item.target)
    });
    let error = (launch.destination.is_some() && destination.is_none())
        .then(|| "这台设备已从常用列表移除，请重新选择目标。".into());
    {
        let id = state.draft_sequence.fetch_add(1, Ordering::Relaxed) + 1;
        *state.draft.lock().unwrap() = Some(QuickDraft { id, path: launch.path, destination, error });
    }
    changed(app);
    crate::tray::show_quick_transfer(app);
}

pub(crate) fn restore(app: &AppHandle) -> Result<(), String> {
    let config = AppConfig::load();
    let state = app.state::<QuickTransferState>();
    *state.recent_target.lock().unwrap() = config.last_quick_destination.or_else(|| {
        config.last_quick_target.map(|ip| SendTarget { ip: ip.to_string(), port: PORT })
    });
    if config.quick_receiving {
        change_receiving(&state, app, true, false)?;
    }
    changed(app);
    Ok(())
}

#[command]
pub(crate) async fn set_quick_receiving(
    enabled: bool,
    app: AppHandle,
) -> Result<QuickSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<QuickTransferState>();
        change_receiving(&state, &app, enabled, true)?;
        changed(&app);
        Ok(state.snapshot())
    }).await.map_err(|error| error.to_string())?
}

fn change_receiving(
    state: &QuickTransferState,
    app: &AppHandle,
    enabled: bool,
    persist: bool,
) -> Result<(), String> {
    let mut listener = state.listener.lock().unwrap();
    let socket = if enabled && listener.is_none() {
        let socket = TcpListener::bind(("0.0.0.0", PORT))
            .map_err(|cause| format!("快传端口 {PORT} 无法监听。{cause}"))?;
        socket
            .set_nonblocking(true)
            .map_err(|cause| cause.to_string())?;
        Some(socket)
    } else {
        None
    };
    // A failed bind or settings write must not publish a new receiving state.
    if persist {
        AppConfig::update(|config| {
            config.quick_receiving = enabled;
            Ok(())
        })?;
    }
    if let Some(socket) = socket {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let receiver = Arc::clone(&state.receiver);
        let events = app.clone();
        let thread = thread::spawn(move || listen(socket, stopped, receiver, events));
        *listener = Some(Listener { stop, thread });
    } else if !enabled {
        if let Some(old) = listener.take() {
            old.stop.store(true, Ordering::Release);
            let _ = old.thread.join();
            let pending = state
                .receiver
                .incoming
                .lock()
                .unwrap()
                .as_mut()
                .and_then(|request| request.decision.take());
            if let Some(decision) = pending {
                let _ = decision.send(false);
            }
        }
    }
    Ok(())
}

#[command]
pub(crate) fn decide_quick_transfer(
    id: u64,
    accept: bool,
    state: State<'_, QuickTransferState>,
) -> Result<(), String> {
    let decision = state
        .receiver
        .incoming
        .lock()
        .unwrap()
        .as_mut()
        .filter(|request| request.view.id == id)
        .and_then(|request| request.decision.take())
        .ok_or_else(|| "该快传请求已结束。".to_string())?;
    decision
        .send(accept)
        .map_err(|_| "该快传请求已超时。".to_string())
}

#[command]
pub(crate) fn open_quick_folder(app: AppHandle) -> Result<(), String> {
    let directory = download_folder();
    fs::create_dir_all(&directory).map_err(|cause| cause.to_string())?;
    #[allow(deprecated)]
    app.shell()
        .open(directory.to_string_lossy().as_ref(), None)
        .map_err(|cause| cause.to_string())
}

#[command]
pub(crate) async fn trust_quick_sender(
    receipt_id: u64,
    name: String,
    state: State<'_, QuickTransferState>,
) -> Result<preferences::QuickPreferences, String> {
    let key_id = state.receiver.incoming.lock().unwrap().as_ref()
        .filter(|request| request.view.id == receipt_id && request.view.phase == ReceivePhase::Complete)
        .and_then(|request| request.view.verified_sender)
        .ok_or("请先手动接收该已配对设备发送的一批文件。")?;
    let name = name.trim().to_owned();
    if name.is_empty() || name.chars().count() > 48 || name.chars().any(char::is_control) {
        return Err("请输入 1–48 个字符的设备名称。".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        AppConfig::update(|config| {
            if !config.pairing_keys.iter().any(|key| key.id == key_id) {
                return Err("该设备的配对已失效。".into());
            }
            config.quick_auto_senders.retain(|sender| sender.key_id != key_id);
            config.quick_auto_senders.push(QuickAutoSender { key_id, name });
            Ok(())
        }).map(Into::into)
    }).await.map_err(|error| error.to_string())?
}

#[command]
pub(crate) fn reveal_quick_file(id: u64, app: AppHandle, state: State<'_, QuickTransferState>) -> Result<(), String> {
    let path = saved_path(&state, id)?;
    if path.is_dir() {
        #[allow(deprecated)]
        return app.shell().open(path.to_string_lossy().as_ref(), None)
            .map_err(|error| error.to_string());
    }
    crate::commands::received::reveal_saved_path(&app, path)
}

fn saved_path(state: &QuickTransferState, id: u64) -> Result<PathBuf, String> {
    let path = state.receiver.incoming.lock().unwrap().as_ref()
        .filter(|request| request.view.id == id)
        .and_then(|request| request.saved_path.clone())
        .ok_or("找不到本次快传保存的文件。")?;
    if !path.is_dir() && !path.is_file() {
        return Err("此文件或目录已移动或删除。".into());
    }
    Ok(path)
}

fn can_open_document(path: &Path) -> bool {
    let extension = path.extension().and_then(|value| value.to_str()).unwrap_or_default();
    matches!(extension.to_ascii_lowercase().as_str(),
        "txt" | "md" | "pdf" | "csv" | "tsv" | "doc" | "docx" | "xls" | "xlsx" |
        "ppt" | "pptx" | "odt" | "ods" | "odp" | "png" | "jpg" | "jpeg" | "gif" |
        "webp" | "bmp" | "tif" | "tiff" | "mp3" | "wav" | "flac" | "mp4" | "mkv" |
        "mov" | "avi" | "zip" | "rar" | "7z" | "tar" | "gz")
}

#[command]
pub(crate) fn open_quick_file(id: u64, app: AppHandle, state: State<'_, QuickTransferState>) -> Result<(), String> {
    let path = saved_path(&state, id)?;
    if !path.is_dir() && !can_open_document(&path) {
        return Err("此类型请先在文件夹中定位，再选择合适的应用打开。".into());
    }
    #[allow(deprecated)]
    app.shell().open(path.to_string_lossy().as_ref(), None).map_err(|error| error.to_string())
}

#[command]
pub(crate) fn copy_quick_path(id: u64, app: AppHandle, state: State<'_, QuickTransferState>) -> Result<(), String> {
    let path = saved_path(&state, id)?;
    crate::commands::copy_local_text(path.to_string_lossy().into_owned(), app.state())
}

#[command]
pub(crate) fn cancel_quick_send(state: State<'_, QuickTransferState>) {
    if let Some(sender) = state.outgoing.lock().unwrap().as_ref() {
        sender.cancelled.store(true, Ordering::Release);
        if let Some(stream) = &sender.stream {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

#[command]
pub(crate) async fn send_quick_files(
    paths: Vec<PathBuf>,
    target: SendTarget,
    progress: Channel<QuickProgress>,
    app: AppHandle,
) -> Result<QuickSendResult, String> {
    let target = target.normalized()?;
    run_quick_send(app, progress, SendJob::New(paths, target)).await
}

#[cfg(windows)]
#[command]
pub(crate) async fn send_explorer_quick_file(
    id: u64,
    progress: Channel<QuickProgress>,
    app: AppHandle,
) -> Result<QuickSendResult, String> {
    let (path, target) = {
        let state = app.state::<QuickTransferState>();
        let mut pending = state.draft.lock().unwrap();
        let draft = pending.as_mut().filter(|draft| draft.id == id)
            .ok_or("此右键快传请求已被替换。")?;
        let target = draft.destination.take().ok_or("此右键快传请求已处理。")?;
        (PathBuf::from(&draft.path), target)
    };
    changed(&app);
    run_quick_send(app, progress, SendJob::New(vec![path], target)).await
}

#[command]
pub(crate) async fn retry_quick_send(
    id: resume::TransferId,
    file: Option<usize>,
    progress: Channel<QuickProgress>,
    app: AppHandle,
) -> Result<QuickSendResult, String> {
    run_quick_send(app, progress, SendJob::Retry(id, file)).await
}

enum SendJob {
    New(Vec<PathBuf>, SendTarget),
    Retry(resume::TransferId, Option<usize>),
}

async fn run_quick_send(
    app: AppHandle,
    progress: Channel<QuickProgress>,
    task: SendJob,
) -> Result<QuickSendResult, String> {
    let state = app.state::<QuickTransferState>();
    let outgoing = Arc::clone(&state.outgoing);
    let retry_job = Arc::clone(&state.retry_job);
    let cancelled = Arc::new(AtomicBool::new(false));
    {
        let mut active = outgoing.lock().unwrap();
        if active.is_some() {
            return Err("已有正在发送的快传。".into());
        }
        *active = Some(Outgoing {
            cancelled: Arc::clone(&cancelled),
            stream: None,
        });
    }
    tauri::async_runtime::spawn_blocking(move || {
        let report = |point| {
            let _ = progress.send(point);
        };
        let result = match task {
            SendJob::New(paths, target) => {
                retry_job.lock().unwrap().take();
                let prepared = resume::Job::new(&paths, target.clone(), &cancelled);
                match probe_paired_resume(&target, &outgoing, &cancelled) {
                    Ok(Some(stream)) => match prepared {
                        Ok(job) => finish_resumable_send(job, Some(stream), None, &outgoing, &retry_job, &cancelled, &app, &report),
                        Err(error) => Err(format!("无法准备快传。{error}")),
                    },
                    Ok(None) => {
                        // The previous receiver has time to close its unrecognized capability probe.
                        thread::sleep(Duration::from_millis(100));
                        let result = send_paths(&paths, &target, &outgoing, &cancelled, report);
                        log_send(&app, &target, &result);
                        result.map(|_| QuickSendResult { complete: true, retry_id: None, detail: None, files: None })
                    }
                    Err(error) => Err(error.to_string()),
                }
            }
            SendJob::Retry(id, file) => {
                let job = {
                    let mut saved = retry_job.lock().unwrap();
                    if saved.as_ref().is_some_and(|job| job.offer.id == id && job.can_retry(file)) {
                        saved.take()
                    } else {
                        None
                    }
                };
                match job {
                    Some(job) => finish_resumable_send(job, None, file, &outgoing, &retry_job, &cancelled, &app, &report),
                    None => Err("没有可继续传输的快传记录。".into()),
                }
            }
        };
        outgoing.lock().unwrap().take();
        if cancelled.load(Ordering::Acquire) && result.is_err() {
            Err("已取消发送。".into())
        } else {
            result
        }
    })
    .await
    .map_err(|cause| cause.to_string())?
}

fn log_send(app: &AppHandle, target: &SendTarget, result: &Result<TransferSummary, String>) {
    if result.is_ok() {
        remember_quick_destination(app, target);
    }
    let mut log = match result {
        Ok(offer) => crate::logger::LogEntry::send("file", &format!("快传 · {}", offer.name), offer.bytes),
        Err(error) => crate::logger::LogEntry::error(error),
    };
    log.destination = Some(target.to_string());
    record(app, log, "clipboard-changed");
}

fn finish_resumable_send(
    mut job: resume::Job,
    stream: Option<ResumeStream>,
    file: Option<usize>,
    outgoing: &Mutex<Option<Outgoing>>,
    retry_job: &Mutex<Option<resume::Job>>,
    cancelled: &AtomicBool,
    app: &AppHandle,
    progress: &impl Fn(QuickProgress),
) -> Result<QuickSendResult, String> {
    if !job.approved {
        progress(QuickProgress {
            sent: 0, total: job.summary.bytes, waiting: true, file: None,
            files: Some(job.file_states()), reconnecting: false,
        });
    }
    let result = send_resumable(&mut job, stream, file, outgoing, cancelled, progress);
    let detail = if cancelled.load(Ordering::Acquire) && result.is_err() {
        Some("已取消发送。".to_owned())
    } else {
        match &result {
            Ok(true) => None,
            Ok(false) => Some("部分文件未保存。可以重试失败文件。".to_owned()),
            Err(error) => Some(error.to_string()),
        }
    };
    let retry_id = (job.approved && !matches!(result, Ok(true))).then_some(job.offer.id);
    let files = Some(job.file_states());
    let logged = detail.clone().map_or_else(|| Ok(job.summary.clone()), Err);
    if !cancelled.load(Ordering::Acquire) {
        log_send(app, &job.target, &logged);
    }
    if retry_id.is_some() {
        *retry_job.lock().unwrap() = Some(job);
    }
    if let Some(error) = detail.as_ref().filter(|_| retry_id.is_none()) {
        return Err(error.clone());
    }
    Ok(QuickSendResult { complete: detail.is_none(), retry_id, detail, files })
}

fn send_resumable(
    job: &mut resume::Job,
    mut first_stream: Option<ResumeStream>,
    file: Option<usize>,
    outgoing: &Mutex<Option<Outgoing>>,
    cancelled: &AtomicBool,
    progress: &impl Fn(QuickProgress),
) -> io::Result<bool> {
    let total = job.summary.bytes;
    let report = |sent, waiting, reconnecting, file, files| {
        progress(QuickProgress { sent, total, waiting, reconnecting, file, files });
    };
    const RETRIES: [u64; 4] = [10, 30, 80, 120];
    for attempt in 0..=RETRIES.len() {
        if cancelled.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let result = (|| {
            let (mut stream, auth) = match first_stream.take() {
                Some(stream) => stream,
                None => probe_paired_resume(&job.target, outgoing, cancelled)?
                    .ok_or_else(|| io::Error::new(io::ErrorKind::ConnectionAborted, "等待对方重新开启快传。"))?,
            };
            let mut offer = job.offer.clone();
            offer.resume = job.approved;
            offer.only = file;
            let body = serde_json::to_vec(&offer)?;
            if body.len() > batch::MAX_MANIFEST {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "批次清单过大，请拆成几批发送。"));
            }
            write_body(&mut stream, &body)?;
            if let Some(auth) = &auth {
                stream.write_all(&auth.offer_tag(&body))?;
            }
            report(job.current_bytes(), !job.approved, false, None, None);
            stream.set_read_timeout(Some(if job.approved { IO_TIMEOUT } else { APPROVAL_TIMEOUT + Duration::from_secs(2) }))?;
            match resume::read_status(&mut stream)? {
                ACCEPTED => job.approved = true,
                resume::SESSION_EXPIRED => {
                    job.approved = false;
                    return Err(io::Error::new(io::ErrorKind::NotFound, "对方的续传记录已失效，请确认已收到的文件后重新选择文件发送。"));
                }
                _ => return Err(io::Error::new(io::ErrorKind::PermissionDenied, "对方未接受快传请求。")),
            }
            stream.set_read_timeout(Some(IO_TIMEOUT))?;
            let mut delivered = Instant::now();
            let mut updates = std::collections::BTreeMap::new();
            let mut latest = None;
            let result = job.send_verified(&mut stream, file, cancelled, auth.as_ref(), |sent, file| {
                updates.insert(file.index, file.clone());
                if file.phase == resume::FilePhase::Verifying || delivered.elapsed() >= PROGRESS_INTERVAL {
                    report(sent, false, false, Some(file.clone()), Some(std::mem::take(&mut updates).into_values().collect()));
                    delivered = Instant::now();
                    latest = None;
                } else {
                    latest = Some((sent, file.clone()));
                }
            });
            if let Some((sent, file)) = latest {
                report(sent, false, false, Some(file), Some(updates.into_values().collect()));
            }
            result
        })();
        match result {
            Err(error) if job.approved && attempt < RETRIES.len() && resume::reconnectable(&error) => {
                report(job.current_bytes(), false, true, None, None);
                for _ in 0..RETRIES[attempt] {
                    if cancelled.load(Ordering::Acquire) {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
            result => return result,
        }
    }
    unreachable!("the final connection attempt always returns")
}

fn probe_paired_resume(
    target: &SendTarget,
    outgoing: &Mutex<Option<Outgoing>>,
    cancelled: &AtomicBool,
) -> io::Result<Option<ResumeStream>> {
    let config = AppConfig::load();
    let mut matches = config.paired_receivers.iter().filter(|peer| peer.target.ip == target.ip);
    if let Some(peer) = matches.next().filter(|_| matches.next().is_none()) {
        if cancelled.load(Ordering::Acquire) { return Err(io::ErrorKind::Interrupted.into()); }
        let mut stream = connect(target).map_err(|error| io::Error::new(io::ErrorKind::NotConnected, error))?;
        configure(&stream)?;
        remember_stream(&stream, outgoing, cancelled)?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        if let Ok(auth) = auth::connect(&mut stream, peer) {
            stream.set_read_timeout(Some(IO_TIMEOUT))?;
            return Ok(Some((stream, Some(auth))));
        }
        let _ = stream.shutdown(Shutdown::Both);
        thread::sleep(Duration::from_millis(100));
    }
    Ok(probe_resume(target, outgoing, cancelled)?.map(|stream| (stream, None)))
}

fn probe_resume(
    target: &SendTarget,
    outgoing: &Mutex<Option<Outgoing>>,
    cancelled: &AtomicBool,
) -> io::Result<Option<TcpStream>> {
    if cancelled.load(Ordering::Acquire) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let mut stream = connect(target).map_err(|error| io::Error::new(io::ErrorKind::NotConnected, error))?;
    configure(&stream)?;
    remember_stream(&stream, outgoing, cancelled)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut reply = [0; resume::HELLO.len()];
    if stream.write_all(resume::MAGIC).and_then(|()| stream.read_exact(&mut reply)).is_ok()
        && &reply == resume::HELLO
    {
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        Ok(Some(stream))
    } else {
        let _ = stream.shutdown(Shutdown::Both);
        Ok(None)
    }
}

fn remember_quick_peer(
    peer: IpAddr,
    field: impl Fn(&mut AppConfig) -> &mut Option<Ipv4Addr>,
) {
    let IpAddr::V4(ip) = peer else { return };
    if ip.is_private() && *field(&mut AppConfig::load()) != Some(ip) {
        if let Err(error) = AppConfig::update(|config| {
            *field(config) = Some(ip);
            Ok(())
        }) {
            log::debug!("Could not remember the quick transfer peer: {error}");
        }
    }
}

fn remember_quick_destination(app: &AppHandle, target: &SendTarget) {
    let state = app.state::<QuickTransferState>();
    if state.recent_target.lock().unwrap().as_ref() != Some(target) {
        if let Err(error) = AppConfig::update(|config| {
            config.last_quick_destination = Some(target.clone());
            if let Ok(ip) = target.ip.parse::<Ipv4Addr>() {
                if ip.is_private() {
                    config.last_quick_target = Some(ip);
                }
            }
            Ok(())
        }) {
            log::debug!("Could not remember the quick transfer destination: {error}");
            return;
        }
        *state.recent_target.lock().unwrap() = Some(target.clone());
        changed(app);
    }
}

fn listen(
    socket: TcpListener,
    stop: Arc<AtomicBool>,
    receiver: Arc<ReceiverState>,
    app: AppHandle,
) {
    let mut pruned = Instant::now();
    while !stop.load(Ordering::Acquire) {
        if pruned.elapsed() >= Duration::from_secs(60) {
            receiver.resumable.lock().unwrap().prune();
            pruned = Instant::now();
        }
        match socket.accept() {
            Ok((mut stream, peer)) => {
                if receiver.claimed.swap(true, Ordering::AcqRel) {
                    continue;
                }
                let receiver = Arc::clone(&receiver);
                let app = app.clone();
                let stopped = Arc::clone(&stop);
                thread::spawn(move || {
                    let received = receive_file(&mut stream, peer.ip().to_string(), &receiver, &stopped, &app);
                    receiver.claimed.store(false, Ordering::Release);
                    if let Some(entry) = received {
                        remember_quick_peer(peer.ip(), |config| &mut config.last_quick_source);
                        record(&app, entry, "clipboard-received");
                    }
                });
            }
            Err(cause) if cause.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(75));
            }
            Err(cause) => {
                log::warn!("Quick transfer accept failed: {cause}");
                break;
            }
        }
    }
}

fn receive_file(
    stream: &mut TcpStream,
    peer: String,
    receiver: &ReceiverState,
    stopped: &AtomicBool,
    app: &AppHandle,
) -> Option<crate::logger::LogEntry> {
    configure(stream).ok()?;
    let (request, file, auth) = read_offer(stream).ok()?;
    let sender_key_id = auth.as_ref().map(|auth| auth.key_id);
    let trusted = sender_key_id.and_then(|key_id| {
        AppConfig::load().quick_auto_senders.into_iter().find(|sender| sender.key_id == key_id)
    });
    let mut resumed_session = None;
    if let Request::Resumable(offer) = &request {
        if offer.resume {
            resumed_session = receiver.resumable.lock().unwrap().take(&peer, offer, sender_key_id);
            if resumed_session.is_none() {
                let _ = stream.write_all(&[resume::SESSION_EXPIRED]);
                return None;
            }
        }
    }
    let resumed = resumed_session.is_some();
    let approved = resumed || trusted.is_some();
    let (received, completed_files, failed_files) = resumed_session.as_ref().map_or((0, 0, 0), resume::Session::counts);
    let saved_path = resumed_session.as_ref().and_then(resume::Session::saved).map(Path::to_owned);
    let id = receiver.next_id.fetch_add(1, Ordering::Relaxed) + 1;
    let (decide, decision) = mpsc::sync_channel(1);
    {
        let mut incoming = receiver.incoming.lock().unwrap();
        if stopped.load(Ordering::Acquire) {
            if let Some(session) = resumed_session {
                receiver.resumable.lock().unwrap().store(peer, session);
            }
            return None;
        }
        *incoming = Some(Incoming {
            view: IncomingTransfer {
                id,
                peer: trusted.as_ref().map_or_else(|| peer.clone(), |device| device.name.clone()),
                file: file.clone(),
                received,
                phase: if approved { ReceivePhase::Receiving } else { ReceivePhase::Waiting },
                detail: None,
                file_progress: None,
                completed_files,
                failed_files,
                can_reveal: saved_path.is_some(),
                unread: false,
                verified_sender: sender_key_id,
                auto_received: trusted.is_some(),
            },
            decision: (!approved).then_some(decide),
            saved_path,
        });
    }
    changed(app);
    crate::tray::refresh_quick_alert(app);
    #[cfg(windows)]
    if !approved {
        crate::tray::notify_quick_request(app, id);
    }

    let approval = if approved { Ok(true) } else { wait_for_decision(stream, &decision) };
    let outcome = match approval {
        Ok(true) => {
            if let Request::Resumable(offer) = &request {
                return receive_resumable(stream, offer, resumed_session, peer, file, receiver, app, auth.as_ref());
            }
            receive_approved(stream, &request, file.bytes, receiver, app).map(Some)
        }
        Ok(false) => {
            let _ = stream.write_all(&[0]);
            Ok(None)
        }
        Err(cause) => {
            let _ = stream.write_all(&[0]);
            Err(cause)
        }
    };
    if let Some(request) = receiver.incoming.lock().unwrap().as_mut() {
        request.decision = None;
        match &outcome {
            Ok(Some(saved)) => {
                request.finish(ReceivePhase::Complete);
                request.saved_path = Some(saved.clone());
                request.view.can_reveal = true;
                if let Some(name) = saved.file_name().and_then(|item| item.to_str()).filter(|_| file.batch.is_none()) {
                    request.view.file.name = name.to_owned();
                }
            }
            Ok(None) => request.finish(ReceivePhase::Declined),
            Err(detail) => {
                request.finish(ReceivePhase::Failed);
                request.view.detail = Some(detail.clone());
            }
        }
    }
    changed(app);
    crate::tray::refresh_quick_alert(app);
    let saved = outcome.ok().flatten()?;
    let _ = stream.write_all(&[COMPLETE]);
    Some(received_log(stream, &file, saved))
}

fn receive_resumable(
    stream: &mut TcpStream,
    offer: &resume::Offer,
    session: Option<resume::Session>,
    peer: String,
    file: TransferSummary,
    receiver: &ReceiverState,
    app: &AppHandle,
    auth: Option<&auth::Auth>,
) -> Option<crate::logger::LogEntry> {
    if let Some(request) = receiver.incoming.lock().unwrap().as_mut() {
        request.view.phase = ReceivePhase::Receiving;
    }
    changed(app);
    crate::tray::refresh_quick_alert(app);
    let session = session.map_or_else(|| {
        let mut session = resume::Session::new(offer.clone(), &download_folder())?;
        session.auth_id = auth.map(|auth| auth.key_id);
        Ok::<_, io::Error>(session)
    }, Ok);
    let mut session = match session {
        Ok(session) => session,
        Err(error) => {
            let _ = stream.write_all(&[0]);
            if let Some(request) = receiver.incoming.lock().unwrap().as_mut() {
                request.finish(ReceivePhase::Failed);
                request.view.detail = Some(format!("无法打开接收目录。{error}"));
            }
            changed(app);
            crate::tray::refresh_quick_alert(app);
            return None;
        }
    };
    let mut updated = Instant::now();
    let result = session.receive_verified(stream, offer, auth, |received, completed, failed, progress| {
        if let Some(request) = receiver.incoming.lock().unwrap().as_mut() {
            request.view.received = received;
            request.view.completed_files = completed;
            request.view.failed_files = failed;
            request.view.file_progress = Some(progress.clone());
        }
        if progress.phase == resume::FilePhase::Verifying || updated.elapsed() >= PROGRESS_INTERVAL {
            changed(app);
            updated = Instant::now();
        }
    });
    let complete = session.complete();
    let saved = session.saved().map(Path::to_owned);
    if let Some(request) = receiver.incoming.lock().unwrap().as_mut() {
        request.saved_path = saved.clone();
        request.view.can_reveal = saved.is_some();
        request.finish(if complete { ReceivePhase::Complete } else { ReceivePhase::Interrupted });
        request.view.detail = if complete { None } else {
            match result {
                Ok(()) => Some("有文件尚未保存，等待发送方继续或重试。".into()),
                Err(error) if resume::reconnectable(&error) => Some("连接中断，等待发送方续传。".into()),
                Err(error) => Some(format!("接收暂停，发送方可重试。{error}")),
            }
        };
        if complete {
            request.view.received = file.bytes;
            if let Some(name) = saved.as_ref().and_then(|path| path.file_name()).and_then(|name| name.to_str())
                .filter(|_| file.batch.is_none()) {
                request.view.file.name = name.to_owned();
            }
        }
    }
    let entry = if complete && !session.logged {
        session.logged = true;
        saved.map(|path| received_log(stream, &file, path))
    } else {
        None
    };
    receiver.resumable.lock().unwrap().store(peer, session);
    changed(app);
    crate::tray::refresh_quick_alert(app);
    entry
}

fn received_log(stream: &TcpStream, file: &TransferSummary, saved: PathBuf) -> crate::logger::LogEntry {
    let mut entry = crate::logger::LogEntry::recv(
        "file", &format!("快传 · {}", file.batch.as_ref().map_or_else(
            || saved.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            |_| file.name.clone(),
        )), file.bytes,
    );
    entry.source = stream.peer_addr().ok().map(|address| address.ip());
    entry.set_received_file(saved);
    entry
}

fn wait_for_decision(stream: &TcpStream, decision: &mpsc::Receiver<bool>) -> Result<bool, String> {
    stream
        .set_nonblocking(true)
        .map_err(|cause| cause.to_string())?;
    let deadline = Instant::now() + APPROVAL_TIMEOUT;
    let result = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break Err("接收请求已超时。".into());
        }
        match decision.recv_timeout(remaining.min(Duration::from_millis(100))) {
            Ok(accept) => break Ok(accept),
            Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(false),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        match stream.peek(&mut [0]) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Ok(0) | Err(_) => break Err("发送端已经断开或取消。".into()),
            Ok(_) => break Err("发送端在确认前发来了文件数据。".into()),
        }
    };
    stream
        .set_nonblocking(false)
        .map_err(|cause| cause.to_string())?;
    result
}

fn receive_approved(
    stream: &mut TcpStream,
    request: &Request,
    total: u64,
    receiver: &ReceiverState,
    app: &AppHandle,
) -> Result<PathBuf, String> {
    if let Some(request) = receiver.incoming.lock().unwrap().as_mut() {
        request.view.phase = ReceivePhase::Receiving;
    }
    changed(app);
    crate::tray::refresh_quick_alert(app);
    let progress = |received| {
        if let Some(request) = receiver.incoming.lock().unwrap().as_mut() {
            request.view.received = received;
        }
        changed(app);
        Ok(())
    };
    let directory = download_folder();
    match request {
        Request::File(offer) => receive_payload(stream, offer, &directory, progress),
        Request::Batch(manifest) => manifest.receive(stream, &directory, total, progress)
            .map_err(|error| format!("批次未保存。{error}")),
        Request::Resumable(_) => unreachable!("resumable offers are handled separately"),
    }
}

fn record(app: &AppHandle, entry: crate::logger::LogEntry, event: &str) {
    let state = app.state::<crate::commands::AppState>();
    entry.write_to_file().ok();
    state.logs.lock().unwrap().push(entry.clone());
    let _ = app.emit(event, &entry);
}

fn receive_payload(
    stream: &mut TcpStream,
    file: &Offer,
    directory: &Path,
    progress: impl FnMut(u64) -> io::Result<()>,
) -> Result<PathBuf, String> {
    fs::create_dir_all(directory).map_err(|cause| format!("无法打开接收目录。{cause}"))?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)
        .map_err(|cause| format!("无法创建接收文件。{cause}"))?;
    stream
        .write_all(&[ACCEPTED])
        .map_err(|cause| cause.to_string())?;
    copy_exact_bytes(stream, temporary.as_file_mut(), file.bytes, progress)
        .map_err(|cause| format!("接收中断。{cause}"))?;
    temporary
        .as_file_mut()
        .flush()
        .map_err(|cause| cause.to_string())?;
    persist_unique(temporary, directory, &file.name)
        .map_err(|cause| format!("无法保存接收文件。{cause}"))
}

fn send_paths(
    paths: &[PathBuf],
    target: &SendTarget,
    outgoing: &Mutex<Option<Outgoing>>,
    cancelled: &AtomicBool,
    progress: impl Fn(QuickProgress),
) -> Result<TransferSummary, String> {
    let selection = match paths {
        [] => return Err("请选择要发送的文件或文件夹。".into()),
        [path] if fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) => {
            let file = File::open(path).map_err(|cause| format!("无法打开文件。{cause}"))?;
            let offer = Offer {
                name: path.file_name().and_then(|name| name.to_str())
                    .filter(|name| valid_filename(name)).ok_or("请选择文件名有效的文件。")?.into(),
                bytes: file.metadata().map_err(|cause| cause.to_string())?.len(),
            };
            SendSelection::File(offer, file)
        }
        _ => SendSelection::Batch(batch::Source::collect(paths, cancelled)
            .map_err(|cause| format!("无法准备快传批次。{cause}"))?),
    };
    let (magic, body, summary) = match &selection {
        SendSelection::File(offer, _) => (MAGIC, serde_json::to_vec(offer), TransferSummary::single(offer)),
        SendSelection::Batch(source) => (
            batch::MAGIC, serde_json::to_vec(&source.manifest),
            TransferSummary::batch(&source.manifest).map_err(|cause| cause.to_string())?,
        ),
    };
    let body = body.map_err(|cause| cause.to_string())?;
    if summary.batch.is_some() && body.len() > batch::MAX_MANIFEST {
        return Err("批次清单过大，请拆成几批发送。".into());
    }
    if cancelled.load(Ordering::Acquire) {
        return Err("已取消发送。".into());
    }
    let mut stream = connect(target)?;
    configure(&stream).map_err(|cause| cause.to_string())?;
    remember_stream(&stream, outgoing, cancelled).map_err(|error| error.to_string())?;

    let approval_help = if summary.batch.is_some() {
        "没有收到整批接收确认。请确认对方的 ClipShare 支持多文件和文件夹快传，并已开启快传接收。"
    } else {
        "没有收到接收确认。请确认对方开启了快传接收并同意。"
    };
    write_request(&mut stream, magic, &body).map_err(|cause| {
        if summary.batch.is_some() && matches!(cause.kind(),
            io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe
        ) {
            approval_help.to_owned()
        } else {
            format!("无法发出快传请求。{cause}")
        }
    })?;
    let report = |sent, waiting| {
        progress(QuickProgress {
            sent,
            total: summary.bytes,
            waiting,
            file: None,
            files: None,
            reconnecting: false,
        })
    };
    report(0, true);
    stream
        .set_read_timeout(Some(APPROVAL_TIMEOUT + Duration::from_secs(2)))
        .map_err(|cause| cause.to_string())?;
    let mut reply = [0];
    stream
        .read_exact(&mut reply)
        .map_err(|_| approval_help)?;
    if reply[0] != ACCEPTED {
        return Err("对方未接受快传请求。".into());
    }

    report(0, false);
    let payload_progress = |sent| {
        report(sent, false);
        Ok(())
    };
    match selection {
        SendSelection::File(_, mut file) => send_payload(&mut file, &mut stream, summary.bytes, cancelled, payload_progress),
        SendSelection::Batch(source) => source.send(&mut stream, summary.bytes, cancelled, payload_progress),
    }.map_err(|cause| format!("发送中断。{cause}"))?;
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .map_err(|cause| cause.to_string())?;
    stream
        .read_exact(&mut reply)
        .map_err(|_| "对方未确认文件保存成功。")?;
    if reply[0] != COMPLETE {
        return Err("对方未确认文件保存成功。".into());
    }
    Ok(summary)
}

enum SendSelection {
    File(Offer, File),
    Batch(batch::Source),
}

fn send_payload(
    file: &mut File,
    stream: &mut TcpStream,
    total: u64,
    cancelled: &AtomicBool,
    report: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    send_payload_from(file, stream, 0, total, cancelled, report)
}

fn send_payload_from(
    file: &mut File,
    stream: &mut TcpStream,
    start: u64,
    total: u64,
    cancelled: &AtomicBool,
    mut report: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    if cancelled.load(Ordering::Acquire) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    #[cfg(windows)]
    if windows_send::try_send(file, stream, start, total, cancelled, &mut report)? {
        return Ok(());
    }
    file.seek(SeekFrom::Start(start))?;
    copy_exact_bytes(file, stream, total, report)
}

fn remember_stream(
    stream: &TcpStream,
    outgoing: &Mutex<Option<Outgoing>>,
    cancelled: &AtomicBool,
) -> io::Result<()> {
    let mut active = outgoing.lock().unwrap();
    if cancelled.load(Ordering::Acquire) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if let Some(sender) = active.as_mut() {
        sender.stream = Some(stream.try_clone()?);
    }
    Ok(())
}

fn connect(target: &SendTarget) -> Result<TcpStream, String> {
    let addresses = (target.ip.as_str(), target.port)
        .to_socket_addrs()
        .map_err(|cause| format!("无法识别目标地址。{cause}"))?;
    for address in addresses {
        if let Ok(stream) = TcpStream::connect_timeout(&address, Duration::from_secs(3)) {
            return Ok(stream);
        }
    }
    Err("无法连接对方的快传端口，请确认对方已开启快传接收。".into())
}

fn configure(stream: &TcpStream) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))
}

fn write_request(writer: &mut impl Write, magic: &[u8; 4], body: &[u8]) -> io::Result<()> {
    writer.write_all(magic)?;
    write_body(writer, body)
}

fn write_body(writer: &mut impl Write, body: &[u8]) -> io::Result<()> {
    writer.write_all(&(body.len() as u32).to_be_bytes())?;
    writer.write_all(body)
}

fn read_offer(stream: &mut TcpStream) -> io::Result<(Request, TransferSummary, Option<auth::Auth>)> {
    read_offer_with_config(stream, AppConfig::load)
}

fn read_offer_with_config(
    stream: &mut TcpStream,
    config: impl FnOnce() -> AppConfig,
) -> io::Result<(Request, TransferSummary, Option<auth::Auth>)> {
    let mut magic = [0; 4];
    stream.read_exact(&mut magic)?;
    if &magic == auth::MAGIC {
        let auth = auth::accept(stream, &config())?;
        let body = read_body(stream, batch::MAX_MANIFEST)?;
        let mut tag = [0; auth::TAG_SIZE];
        stream.read_exact(&mut tag)?;
        auth.verify_offer(&body, &tag)?;
        let (request, summary) = decode_request_body(&body, resume::MAGIC)?;
        return Ok((request, summary, Some(auth)));
    }
    if &magic == resume::MAGIC {
        stream.write_all(resume::HELLO)?;
    }
    let (request, summary) = read_request_body(stream, &magic)?;
    Ok((request, summary, None))
}

#[cfg(test)]
fn read_request(reader: &mut impl Read) -> io::Result<(Request, TransferSummary)> {
    let mut magic = [0; 4];
    reader.read_exact(&mut magic)?;
    read_request_body(reader, &magic)
}

fn read_request_body(reader: &mut impl Read, magic: &[u8; 4]) -> io::Result<(Request, TransferSummary)> {
    let limit = match magic {
        MAGIC => MAX_OFFER,
        batch::MAGIC | resume::MAGIC => batch::MAX_MANIFEST,
        _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid quick transfer version")),
    };
    decode_request_body(&read_body(reader, limit)?, magic)
}

fn read_body(reader: &mut impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut size = [0; 4];
    reader.read_exact(&mut size)?;
    let size = u32::from_be_bytes(size) as usize;
    if size == 0 || size > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid quick transfer offer",
        ));
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body)?;
    Ok(body)
}

fn decode_request_body(body: &[u8], magic: &[u8; 4]) -> io::Result<(Request, TransferSummary)> {
    if magic == resume::MAGIC {
        let offer: resume::Offer = serde_json::from_slice(body).map_err(io::Error::other)?;
        let summary = offer.summary()?;
        return Ok((Request::Resumable(offer), summary));
    }
    if magic == batch::MAGIC {
        let manifest = serde_json::from_slice(body).map_err(io::Error::other)?;
        let summary = TransferSummary::batch(&manifest)?;
        return Ok((Request::Batch(manifest), summary));
    }
    let offer: Offer = serde_json::from_slice(body).map_err(io::Error::other)?;
    if !valid_filename(&offer.name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid filename",
        ));
    }
    let summary = TransferSummary::single(&offer);
    Ok((Request::File(offer), summary))
}

fn valid_filename(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 1024
        || name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        || name.ends_with(['.', ' '])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        base.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

fn persist_unique(
    mut temporary: tempfile::NamedTempFile,
    directory: &Path,
    name: &str,
) -> io::Result<PathBuf> {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|part| part.to_str())
        .unwrap_or(name);
    let extension = path.extension().and_then(|part| part.to_str());
    for duplicate in 0..1000 {
        let candidate = if duplicate == 0 {
            directory.join(name)
        } else if let Some(extension) = extension {
            directory.join(format!("{stem} ({duplicate}).{extension}"))
        } else {
            directory.join(format!("{stem} ({duplicate})"))
        };
        match temporary.persist_noclobber(&candidate) {
            Ok(_) => return Ok(candidate),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                temporary = error.file;
            }
            Err(error) => return Err(error.error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many duplicate file names",
    ))
}

fn copy_exact_bytes(
    reader: &mut impl Read,
    writer: &mut impl Write,
    total: u64,
    mut report: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    let mut buffer = vec![0; total.min(TRANSFER_BUFFER_SIZE as u64) as usize];
    let mut copied = 0;
    let mut updated = Instant::now();
    while copied < total {
        let wanted = (total - copied).min(buffer.len() as u64) as usize;
        reader.read_exact(&mut buffer[..wanted])?;
        writer.write_all(&buffer[..wanted])?;
        copied += wanted as u64;
        if copied < total && updated.elapsed() >= PROGRESS_INTERVAL {
            report(copied)?;
            updated = Instant::now();
        }
    }
    report(copied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::RefCell,
        io::{Seek, SeekFrom},
    };

    #[test]
    fn tray_keeps_the_latest_receipt_until_that_result_is_seen() {
        let receiver = ReceiverState::default();
        let (decide, _decision) = mpsc::sync_channel(1);
        let mut incoming = Incoming {
            view: IncomingTransfer {
                id: 7, peer: "127.0.0.1".into(),
                file: TransferSummary::single(&Offer { name: "report.txt".into(), bytes: 5 }),
                received: 0, phase: ReceivePhase::Waiting, detail: None, file_progress: None,
                completed_files: 0, failed_files: 0, can_reveal: false, unread: false,
                verified_sender: None, auto_received: false,
            },
            decision: Some(decide),
            saved_path: None,
        };
        assert!(incoming.tray_status() == Some(QuickTrayStatus::Pending));
        incoming.decision = None;
        incoming.view.phase = ReceivePhase::Receiving;
        assert!(incoming.tray_status() == Some(QuickTrayStatus::Receiving));
        incoming.finish(ReceivePhase::Failed);
        assert!(incoming.tray_status() == Some(QuickTrayStatus::NeedsAttention));
        *receiver.incoming.lock().unwrap() = Some(incoming);
        assert!(!receiver.mark_seen(6));
        assert!(receiver.tray_status() == Some(QuickTrayStatus::NeedsAttention));
        assert!(receiver.mark_seen(7));
        assert!(receiver.tray_status().is_none());
        let mut incoming = receiver.incoming.lock().unwrap();
        incoming.as_mut().unwrap().finish(ReceivePhase::Complete);
        assert!(incoming.as_ref().unwrap().tray_status() == Some(QuickTrayStatus::Complete));
    }

    #[test]
    fn receive_folder_uses_saved_path_and_legacy_default() {
        let custom = tempfile::tempdir().unwrap();
        let mut config: AppConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(preferences::receive_directory(&config), preferences::default_directory());
        config.quick_receive_directory = Some(custom.path().to_owned());
        let saved: AppConfig = serde_json::from_value(serde_json::to_value(config).unwrap()).unwrap();
        assert_eq!(preferences::receive_directory(&saved), custom.path());
    }

    #[test]
    fn quick_open_accepts_documents_and_leaves_launchers_to_explorer() {
        assert!(can_open_document(Path::new("报告.XLSX")));
        for name in ["报告.pdf.exe", "report.pdf.lnk", "folder.url", "run.cmd", "run.ps1"] {
            assert!(!can_open_document(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn the_capability_probe_falls_back_to_an_unmodified_legacy_connection() {
        let source = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let path = source.path().join("report.txt");
        fs::write(&path, b"legacy transfer").unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let target = SendTarget { ip: addr.ip().to_string(), port: addr.port() };
        let cancelled = AtomicBool::new(false);
        let outgoing = Mutex::new(None);
        let receive = thread::spawn(move || {
            let (mut probe, _) = listener.accept().unwrap();
            let mut magic = [0; 4];
            probe.read_exact(&mut magic).unwrap();
            assert_eq!(&magic, resume::MAGIC);
            drop(probe);
            let (mut stream, _) = listener.accept().unwrap();
            configure(&stream).unwrap();
            let (Request::File(file), _) = read_request(&mut stream).unwrap() else { panic!("expected CSQ1") };
            let saved = receive_payload(&mut stream, &file, output.path(), |_| Ok(())).unwrap();
            stream.write_all(&[COMPLETE]).unwrap();
            assert_eq!(fs::read(saved).unwrap(), b"legacy transfer");
        });
        assert!(probe_resume(&target, &outgoing, &cancelled).unwrap().is_none());
        send_paths(&[path], &target, &outgoing, &cancelled, |_| {}).unwrap();
        receive.join().unwrap();
    }

    #[test]
    fn sender_automatically_reconnects_after_the_receiver_cuts_the_stream() {
        let source = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let path = source.path().join("resume.bin");
        let bytes = vec![77; TRANSFER_BUFFER_SIZE + 51];
        fs::write(&path, &bytes).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let target = SendTarget { ip: addr.ip().to_string(), port: addr.port() };
        let cancelled = AtomicBool::new(false);
        let outgoing = Mutex::new(None);
        let receive = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            configure(&stream).unwrap();
            let (Request::Resumable(offer), _, None) = read_offer(&mut stream).unwrap() else { panic!("expected CSQ3") };
            assert!(!offer.resume);
            let disconnect = stream.try_clone().unwrap();
            let mut session = resume::Session::new(offer.clone(), output.path()).unwrap();
            assert!(session.receive(&mut stream, &offer, |_, _, _, file| {
                if file.done == file.total {
                    let _ = disconnect.shutdown(Shutdown::Both);
                }
            }).is_err());
            let (mut stream, _) = listener.accept().unwrap();
            configure(&stream).unwrap();
            let (Request::Resumable(offer_for_retry), _, None) = read_offer(&mut stream).unwrap() else { panic!("expected CSQ3") };
            assert!(offer_for_retry.resume);
            assert_eq!(offer_for_retry.id, offer.id);
            session.receive(&mut stream, &offer_for_retry, |_, _, _, _| {}).unwrap();
            fs::read(session.saved().unwrap()).unwrap()
        });
        let mut job = resume::Job::new(&[path], target.clone(), &cancelled).unwrap();
        let first = probe_resume(&target, &outgoing, &cancelled).unwrap().unwrap();
        let reconnecting = AtomicBool::new(false);
        assert!(send_resumable(&mut job, Some((first, None)), None, &outgoing, &cancelled, &|progress| {
            if progress.reconnecting {
                reconnecting.store(true, Ordering::Relaxed);
            }
        }).unwrap());
        assert!(reconnecting.load(Ordering::Relaxed));
        assert_eq!(receive.join().unwrap(), bytes);
    }

    #[test]
    fn streams_more_than_the_clipboard_limit_with_a_fixed_buffer() {
        let size = crate::config::DEFAULT_CLIPBOARD_LIMIT as u64 + 31;
        let mut received = 0;
        copy_exact_bytes(&mut io::repeat(42), &mut io::sink(), size, |bytes| {
            received = bytes;
            Ok(())
        })
        .unwrap();
        assert_eq!(received, size);
    }

    #[test]
    fn paired_quick_send_verifies_the_offer_and_saves_the_authenticated_file() {
        use crate::config::{PairedReceiver, PairingKey};

        let source = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let path = source.path().join("paired.txt");
        fs::write(&path, b"paired transfer").unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let target = SendTarget { ip: address.ip().to_string(), port: address.port() };
        let key = PairingKey { id: [1; 16], secret: [2; 32] };
        let peer = PairedReceiver { target: target.clone(), device_id: [3; 16], key: key.clone() };
        let config = AppConfig { discovery_id: Some(peer.device_id), pairing_keys: vec![key], ..AppConfig::default() };
        let receiver = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            configure(&stream).unwrap();
            let (Request::Resumable(offer), _, Some(auth)) = read_offer_with_config(&mut stream, || config).unwrap() else {
                panic!("expected a verified offer")
            };
            assert_eq!(auth.key_id, [1; 16]);
            let mut session = resume::Session::new(offer.clone(), output.path()).unwrap();
            session.receive_verified(&mut stream, &offer, Some(&auth), |_, _, _, _| {}).unwrap();
            fs::read(session.saved().unwrap()).unwrap()
        });
        let cancelled = AtomicBool::new(false);
        let mut job = resume::Job::new(&[path], target, &cancelled).unwrap();
        let mut stream = TcpStream::connect(address).unwrap();
        configure(&stream).unwrap();
        let auth = auth::connect(&mut stream, &peer).unwrap();
        let offer = serde_json::to_vec(&job.offer).unwrap();
        write_body(&mut stream, &offer).unwrap();
        stream.write_all(&auth.offer_tag(&offer)).unwrap();
        assert_eq!(resume::read_status(&mut stream).unwrap(), ACCEPTED);
        assert!(job.send_verified(&mut stream, None, &cancelled, Some(&auth), |_, _| {}).unwrap());
        assert_eq!(receiver.join().unwrap(), b"paired transfer");
    }

    #[test]
    fn fast_transfer_saves_a_file_larger_than_the_clipboard_limit_over_tcp() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let path = source.path().join("large.bin");
        let size = crate::config::DEFAULT_CLIPBOARD_LIMIT as u64 + 31;
        let markers = [
            (0, b"start".as_slice()),
            (1024 * 1024 - 2, b"boundary".as_slice()),
            (size - 5, b"end!!".as_slice()),
        ];
        let mut file = File::create(&path).unwrap();
        file.set_len(size).unwrap();
        for (offset, marker) in markers {
            file.seek(SeekFrom::Start(offset)).unwrap();
            file.write_all(marker).unwrap();
        }
        drop(file);

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let save_to = destination.path().to_path_buf();
        let receiver = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            configure(&stream).unwrap();
            let (Request::File(offer), summary) = read_request(&mut stream).unwrap() else {
                panic!("regular files must keep the legacy quick transfer protocol");
            };
            assert!(summary.batch.is_none());
            assert_eq!(offer.bytes, size);
            let saved = receive_payload(&mut stream, &offer, &save_to, |_| Ok(())).unwrap();
            stream.write_all(&[COMPLETE]).unwrap();
            saved
        });
        let cancelled = Arc::new(AtomicBool::new(false));
        let outgoing = Mutex::new(Some(Outgoing {
            cancelled: Arc::clone(&cancelled),
            stream: None,
        }));
        let target = SendTarget {
            ip: address.ip().to_string(),
            port: address.port(),
        };
        let transferred = RefCell::new(Vec::new());
        send_paths(&[path], &target, &outgoing, &cancelled, |point| {
            if !point.waiting {
                transferred.borrow_mut().push(point.sent);
            }
        })
        .unwrap();
        let transferred = transferred.into_inner();
        assert_eq!(transferred.first(), Some(&0));
        assert_eq!(transferred.last(), Some(&size));
        assert!(transferred.windows(2).all(|pair| pair[0] < pair[1]));

        let mut saved = File::open(receiver.join().unwrap()).unwrap();
        assert_eq!(saved.metadata().unwrap().len(), size);
        for (offset, marker) in markers {
            let mut actual = vec![0; marker.len()];
            saved.seek(SeekFrom::Start(offset)).unwrap();
            saved.read_exact(&mut actual).unwrap();
            assert_eq!(actual, marker);
        }
    }

    #[test]
    fn batch_sends_multiple_files_and_nested_and_empty_directories_with_one_acceptance() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let report = source.path().join("报告");
        fs::create_dir_all(report.join("空文件夹")).unwrap();
        fs::create_dir_all(report.join("附件")).unwrap();
        fs::write(report.join("附件").join("明细.txt"), b"details").unwrap();
        fs::write(report.join("空白.txt"), b"").unwrap();
        let first = source.path().join("同名.txt");
        let second = report.join("同名.txt");
        fs::write(&first, b"first").unwrap();
        fs::write(&second, b"second").unwrap();

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let receive_directory = destination.path().to_owned();
        let receiver = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            configure(&stream).unwrap();
            let (Request::Batch(manifest), summary) = read_request(&mut stream).unwrap() else {
                panic!("multiple roots must use a batch");
            };
            let list = summary.batch.unwrap();
            assert_eq!((list.files, list.directories, list.root_count), (5, 3, 3));
            let path = manifest.receive(&mut stream, &receive_directory, summary.bytes, |_| Ok(())).unwrap();
            stream.write_all(&[COMPLETE]).unwrap();
            path
        });
        let target = SendTarget { ip: address.ip().to_string(), port: address.port() };
        let progress = RefCell::new(Vec::new());
        let delivered = send_paths(&[first, second, report], &target, &Mutex::new(None), &AtomicBool::new(false), |point| {
            if !point.waiting {
                progress.borrow_mut().push(point.sent);
            }
        }).unwrap();
        assert_eq!(delivered.bytes, 24);
        assert_eq!(progress.into_inner().last(), Some(&delivered.bytes));
        let saved = receiver.join().unwrap();
        assert_eq!(fs::read(saved.join("同名.txt")).unwrap(), b"first");
        assert_eq!(fs::read(saved.join("同名 (1).txt")).unwrap(), b"second");
        assert!(saved.join("报告").join("空文件夹").is_dir());
        assert_eq!(fs::read(saved.join("报告").join("附件").join("明细.txt")).unwrap(), b"details");
        assert_eq!(fs::read(saved.join("报告").join("空白.txt")).unwrap(), b"");
        assert_eq!(fs::read_dir(destination.path()).unwrap().count(), 1);
    }

    #[test]
    fn folder_sent_to_a_legacy_receiver_reports_the_required_support() {
        let source = tempfile::tempdir().unwrap();
        let folder = source.path().join("empty");
        fs::create_dir(&folder).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let receiver = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut header = [0; 8];
            stream.read_exact(&mut header).unwrap();
            assert_ne!(&header[..4], MAGIC);
            // The previous version disconnects when the legacy magic does not match.
        });
        let target = SendTarget { ip: address.ip().to_string(), port: address.port() };
        let result = send_paths(&[folder], &target, &Mutex::new(None), &AtomicBool::new(false), |_| {});
        assert!(result.err().unwrap().contains("支持多文件和文件夹快传"));
        receiver.join().unwrap();
    }

    #[test]
    fn invalid_or_interrupted_batch_leaves_no_saved_files() {
        for entries in [
            r#"[{"path":"../outside.txt","kind":"file","bytes":4}]"#,
            r#"[{"path":"Folder","kind":"directory"},{"path":"folder","kind":"file","bytes":1}]"#,
            r#"[{"path":"file.txt","kind":"file","bytes":0},{"path":"file.txt/child","kind":"file","bytes":0}]"#,
        ] {
            let mut offer = Vec::new();
            write_request(&mut offer, batch::MAGIC, format!(r#"{{"entries":{entries}}}"#).as_bytes()).unwrap();
            assert!(read_request(&mut offer.as_slice()).is_err());
        }

        let body = br#"{"entries":[{"path":"first.txt","kind":"file","bytes":4},{"path":"second.txt","kind":"file","bytes":4}]}"#;
        let manifest: batch::Manifest = serde_json::from_slice(body).unwrap();
        let (total, _) = manifest.validate().unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut sender = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut receiver, _) = listener.accept().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let sending = thread::spawn(move || {
            let mut approved = [0];
            sender.read_exact(&mut approved).unwrap();
            assert_eq!(approved, [ACCEPTED]);
            sender.write_all(b"one!tw").unwrap();
            sender.shutdown(Shutdown::Write).unwrap();
        });
        assert_eq!(
            manifest.receive(&mut receiver, directory.path(), total, |_| Ok(())).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof,
        );
        sending.join().unwrap();
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[test]
    fn rejects_paths_and_never_overwrites_a_received_file() {
        let mut invalid = Vec::new();
        write_request(
            &mut invalid,
            MAGIC,
            &serde_json::to_vec(&Offer {
                name: "../unsafe.txt".into(),
                bytes: 5,
            }).unwrap(),
        )
        .unwrap();
        assert!(read_request(&mut invalid.as_slice()).is_err());
        assert!(!valid_filename("NUL.txt"));
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("example.txt"), "original").unwrap();
        let mut temporary = tempfile::NamedTempFile::new_in(directory.path()).unwrap();
        temporary.write_all(b"received").unwrap();
        let saved = persist_unique(temporary, directory.path(), "example.txt").unwrap();
        assert_eq!(saved.file_name().unwrap(), "example (1).txt");
        assert_eq!(fs::read(saved).unwrap(), b"received");
        assert_eq!(
            fs::read(directory.path().join("example.txt")).unwrap(),
            b"original"
        );
    }

    #[test]
    fn notices_a_disconnected_transfer_before_saving() {
        let mut received = Vec::new();
        let error =
            copy_exact_bytes(&mut b"short".as_slice(), &mut received, 100, |_| Ok(())).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert!(received.is_empty());
    }

    #[test]
    fn cancelling_before_approval_releases_the_pending_request() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let sender = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        let (_decision, pending) = mpsc::sync_channel(1);
        sender.shutdown(Shutdown::Both).unwrap();
        let error = wait_for_decision(&stream, &pending).unwrap_err();
        assert!(error.contains("取消"));
    }
}
