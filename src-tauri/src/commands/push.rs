use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::thread;

use serde::Serialize;

use crate::clipboard::{clipboard_stamp, read_current_clipboard, ClipboardStamp};
use crate::config::{clipboard_limit_error, PairedReceiver, SavedTarget, SendTarget};
use crate::network::push::{PushBatch, PushPeer, PushPeerSnapshot};

use super::manual::{prepare_clipboard, record_delivery, require_manual_sender, selected_targets};
use super::*;

type Peers = Arc<Mutex<HashMap<SendTarget, Arc<PushPeer>>>>;
type Recipients = Vec<(Arc<PushPeer>, u64)>;
static NEXT_PUSH_BATCH: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub(crate) struct PushState {
    run: Mutex<Option<PushRun>>,
}

struct PushRun {
    active: Arc<AtomicBool>,
    peers: Peers,
    error: Arc<Mutex<Option<String>>>,
    changed: Arc<dyn Fn() + Send + Sync>,
    temporary_pause: Arc<Mutex<TemporaryPause>>,
}

#[derive(Default)]
struct TemporaryPause {
    until: Option<std::time::Instant>,
    skip_stamp: Option<ClipboardStamp>,
}

impl Drop for PushRun {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        for (_, peer) in self.peers.lock().unwrap().drain() {
            peer.stop();
        }
    }
}

#[derive(Serialize)]
pub(crate) struct PushSnapshot {
    active: bool,
    peers: Vec<PushPeerSnapshot>,
    selected_targets: Vec<SendTarget>,
    error: Option<String>,
    paused: bool,
}

impl PushState {
    pub(super) fn active(&self) -> bool {
        self.run.lock().unwrap().is_some()
    }

    pub(super) fn pause(&self, app: &tauri::AppHandle) {
        if self.run.lock().unwrap().take().is_some() {
            let _ = app.emit("push-changed", ());
        }
    }

    pub(crate) fn temporarily_pause(&self, pause: bool, app: &tauri::AppHandle) -> Result<(), String> {
        let current = self.run.lock().unwrap();
        let run = current.as_ref().ok_or("请先开启自动推送。")?;
        let mut temporary = run.temporary_pause.lock().unwrap();
        if !pause && temporary.until.is_none() {
            return Ok(());
        }
        temporary.until = pause.then(|| std::time::Instant::now() + Duration::from_secs(600));
        temporary.skip_stamp = Some(clipboard_stamp());
        for peer in run.peers.lock().unwrap().values() {
            peer.clear_pending();
        }
        let _ = app.emit("push-changed", ());
        Ok(())
    }

    pub(super) fn start(
        &self,
        targets: Vec<SendTarget>,
        app: tauri::AppHandle,
        state: &AppState,
    ) -> Result<(), String> {
        let mut current = self.run.lock().unwrap();
        if current.is_some() {
            return Err("自动推送已开启。".into());
        }
        let baseline = clipboard_stamp();
        let event_app = app.clone();
        let run = PushRun {
            active: Arc::new(AtomicBool::new(true)),
            peers: Peers::default(),
            error: Arc::new(Mutex::new(None)),
            changed: Arc::new(move || {
                let _ = event_app.emit("push-changed", ());
            }),
            temporary_pause: Arc::default(),
        };
        run.select(targets, &AppConfig::load().paired_receivers);
        let suppression = Arc::clone(&state.clipboard_suppression);
        let logs = Arc::clone(&state.logs);
        let active = Arc::clone(&run.active);
        let peers = Arc::clone(&run.peers);
        let error = Arc::clone(&run.error);
        let temporary_pause = Arc::clone(&run.temporary_pause);
        let clipboard_limit = Arc::clone(&state.clipboard_limit);
        *current = Some(run);
        drop(current);
        thread::spawn(move || {
            observe_clipboard(baseline, active, peers, suppression, app, logs, error, temporary_pause, clipboard_limit)
        });
        Ok(())
    }

    pub(super) fn retain_saved(&self, saved: &[SavedTarget], app: &tauri::AppHandle) {
        if let Some(run) = self.run.lock().unwrap().as_ref() {
            run.peers.lock().unwrap().retain(|target, peer| {
                let keep = saved.iter().any(|entry| &entry.target == target);
                if !keep {
                    peer.stop();
                }
                keep
            });
        }
        let _ = app.emit("push-changed", ());
    }

    pub(super) fn refresh_targets(&self, config: &AppConfig, reset: Option<&SendTarget>) {
        if let Some(run) = self.run.lock().unwrap().as_ref() {
            if let Some(peer) = reset.and_then(|target| run.peers.lock().unwrap().remove(target)) {
                peer.stop();
            }
            run.select(config.remembered_send_targets(), &config.paired_receivers);
        }
    }

    fn snapshot(&self) -> PushSnapshot {
        let selected_targets = AppConfig::load().remembered_send_targets();
        let run = self.run.lock().unwrap();
        PushSnapshot {
            active: run.is_some(),
            selected_targets,
            peers: run.as_ref().map_or_else(Vec::new, |run| {
                run.peers
                    .lock()
                    .unwrap()
                    .values()
                    .map(|peer| peer.snapshot())
                    .collect()
            }),
            error: run
                .as_ref()
                .and_then(|run| run.error.lock().unwrap().clone()),
            paused: run.as_ref().is_some_and(|run| run.temporary_pause.lock().unwrap().until.is_some()),
        }
    }
}

impl PushRun {
    fn select(&self, targets: Vec<SendTarget>, paired: &[PairedReceiver]) {
        let mut peers = self.peers.lock().unwrap();
        peers.retain(|target, peer| {
            let keep = targets.contains(target);
            if !keep {
                peer.stop();
            }
            keep
        });
        for target in targets {
            peers
                .entry(target.clone())
                .or_insert_with(|| {
                    let pair = paired.iter().find(|pair| pair.target == target).cloned();
                    PushPeer::start_with_pair(target, Arc::clone(&self.changed), pair)
                });
        }
    }
}

#[command]
pub(crate) fn get_push_state(state: State<AppState>) -> PushSnapshot {
    state.push.snapshot()
}

#[command]
pub(crate) fn start_push(
    targets: Vec<SendTarget>,
    state: State<AppState>,
    app: tauri::AppHandle,
) -> Result<PushSnapshot, String> {
    let _operation = state.manual_send.try_operation()?;
    require_manual_sender(state.inner())?;
    if state.push.active() {
        return Err("自动推送已开启。".into());
    }
    let config = AppConfig::update(|config| {
        let targets = selected_targets(targets, &config.send_targets)?;
        if targets.is_empty() {
            return Err("请先勾选接收设备。".into());
        }
        config.selected_send_targets = targets;
        config.resume_push = true;
        Ok(())
    })?;
    state
        .push
        .start(config.selected_send_targets, app, state.inner())?;
    Ok(state.push.snapshot())
}

#[command]
pub(crate) fn set_push_targets(
    targets: Vec<SendTarget>,
    state: State<AppState>,
) -> Result<PushSnapshot, String> {
    let _operation = state.manual_send.try_operation()?;
    require_manual_sender(state.inner())?;
    let config = AppConfig::update(|config| {
        config.selected_send_targets = selected_targets(targets, &config.send_targets)?;
        Ok(())
    })?;
    if let Some(run) = state.push.run.lock().unwrap().as_ref() {
        run.select(config.selected_send_targets, &config.paired_receivers);
    }
    Ok(state.push.snapshot())
}

#[command]
pub(crate) fn pause_push(
    state: State<AppState>,
    app: tauri::AppHandle,
) -> Result<PushSnapshot, String> {
    let _operation = state.manual_send.try_operation()?;
    AppConfig::update(|config| {
        config.resume_push = false;
        Ok(())
    })?;
    state.push.pause(&app);
    Ok(state.push.snapshot())
}

#[command]
pub(crate) fn set_temporary_push_pause(
    pause: bool,
    state: State<AppState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    state.push.temporarily_pause(pause, &app)
}

fn observe_clipboard(
    mut baseline: ClipboardStamp,
    active: Arc<AtomicBool>,
    peers: Peers,
    suppression: Arc<ClipboardSuppression>,
    app: tauri::AppHandle,
    logs: Arc<Mutex<RecentLogs>>,
    error: Arc<Mutex<Option<String>>>,
    temporary_pause: Arc<Mutex<TemporaryPause>>,
    clipboard_limit: Arc<AtomicUsize>,
) {
    // Each link can take the latest copy as soon as it is ready.
    // This caps the total shared payload bytes held by links, even if several are slow.
    let mut in_flight: Vec<(std::sync::Weak<PushBatch>, usize)> = Vec::new();
    let mut queued = None;
    while active.load(Ordering::Acquire) {
        let stamp = clipboard_stamp();
        {
            let mut pause = temporary_pause.lock().unwrap();
            if let Some(until) = pause.until {
                baseline = stamp;
                queued = None;
                if std::time::Instant::now() < until {
                    drop(pause);
                    thread::sleep(Duration::from_millis(150));
                    continue;
                }
                pause.until = None;
                pause.skip_stamp = None;
                let _ = app.emit("push-changed", ());
            } else if let Some(skipped) = pause.skip_stamp.take() {
                queued = None;
                baseline = skipped;
            }
        }
        if stamp != baseline {
            baseline = stamp;
            queued = None;
            let recipients: Recipients = peers
                .lock()
                .unwrap()
                .values()
                .filter_map(|peer| {
                    peer.connected_generation(stamp)
                        .map(|generation| (Arc::clone(peer), generation))
                })
                .collect();
            if let Ok(content) = read_current_clipboard() {
                if clipboard_stamp() == stamp
                    && !suppression.consume_if_suppressed(&content)
                    && !recipients.is_empty()
                {
                    let limit = clipboard_limit.load(Ordering::Relaxed);
                    match prepare_clipboard(content, limit) {
                        Ok(payload) => {
                            let bytes = payload
                                .frames
                                .iter()
                                .map(|frame| frame.data.len())
                                .sum::<usize>();
                            queued = Some((payload, recipients, bytes));
                            if error.lock().unwrap().take().is_some() {
                                let _ = app.emit("push-changed", ());
                            }
                        }
                        Err(detail) => {
                            *error.lock().unwrap() = Some(detail);
                            let _ = app.emit("push-changed", ());
                        }
                    }
                }
            }
        }

        in_flight.retain(|(batch, _)| batch.strong_count() > 0);
        let in_flight_bytes: usize = in_flight.iter().map(|(_, bytes)| bytes).sum();
        let limit = clipboard_limit.load(Ordering::Relaxed);
        if queued.as_ref().is_some_and(|(_, _, bytes)| *bytes > limit) {
            queued = None;
            *error.lock().unwrap() = Some(clipboard_limit_error(limit));
            let _ = app.emit("push-changed", ());
        }
        let pause_guard = temporary_pause.lock().unwrap();
        if active.load(Ordering::Acquire) && pause_guard.until.is_none() && pause_guard.skip_stamp.is_none()
            && queued
                .as_ref()
                .is_some_and(|(_, _, bytes)| bytes.saturating_add(in_flight_bytes) <= limit)
        {
            if let Some((payload, recipients, bytes)) = queued.take() {
                let delivery_app = app.clone();
                let delivery_logs = Arc::clone(&logs);
                let log_batch = format!("push-{}", NEXT_PUSH_BATCH.fetch_add(1, Ordering::Relaxed));
                let batch = Arc::new(PushBatch::new(payload.frames, move |frames, delivery| {
                    record_delivery(
                        &delivery_app,
                        &delivery_logs,
                        &payload.label,
                        frames,
                        delivery,
                        &log_batch,
                    );
                }));
                in_flight.push((Arc::downgrade(&batch), bytes));
                for (peer, generation) in recipients {
                    peer.enqueue(generation, Arc::clone(&batch));
                }
            }
        }
        drop(pause_guard);
        thread::sleep(Duration::from_millis(150));
    }
}
