use crate::autostart::set_autostart;
use crate::clipboard::{ClipboardContent, ClipboardListener, ClipboardSuppression};
use crate::config::{AppConfig, StartupConnection};
use crate::logger::{LogEntry, RecentLogs};
use crate::network::{ConnectionSnapshot, ConnectionStatus};
use crate::network::NetworkManager;
use crate::protocol::*;
use crate::wechat_monitor::{MessageTracker, WeChatMonitor};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tauri::{command, Emitter, Manager, State};

pub(crate) mod received;
use received::{IncomingClipboard, ReceiveHistory};
pub(crate) mod manual;
pub(crate) mod push;

fn load_pending_wechat_messages() -> Vec<WeChatMessage> {
    let paths = [
        AppConfig::pending_wechat_path(),
        pending_wechat_backup_path(),
        pending_wechat_temp_path(),
    ];
    let mut candidates = Vec::new();
    let mut last_error = None;
    for (priority, path) in paths.into_iter().enumerate() {
        match std::fs::read_to_string(&path) {
            Ok(content) => match serde_json::from_str(&content) {
                Ok(messages) => {
                    let modified = std::fs::metadata(&path)
                        .and_then(|metadata| metadata.modified())
                        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                    candidates.push((modified, priority, messages));
                }
                Err(error) => {
                    last_error = Some(format!("{}: {error}", path.display()));
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                last_error = Some(format!("{}: {error}", path.display()));
            }
        }
    }
    if let Some((_, _, messages)) = candidates
        .into_iter()
        .max_by_key(|(modified, priority, _)| (*modified, *priority))
    {
        return messages;
    }
    if let Some(error) = last_error {
        log_pending_load_error(&error);
    }
    Vec::new()
}

fn save_pending_wechat_messages(messages: &[WeChatMessage]) -> Result<(), String> {
    std::fs::create_dir_all(AppConfig::config_dir()).map_err(|error| error.to_string())?;
    let content = serde_json::to_string_pretty(messages).map_err(|error| error.to_string())?;
    let target = AppConfig::pending_wechat_path();
    let temp = pending_wechat_temp_path();
    let backup = pending_wechat_backup_path();
    std::fs::write(&temp, content).map_err(|error| error.to_string())?;

    if target.exists() {
        if backup.exists() {
            let _ = std::fs::remove_file(&backup);
        }
        if let Err(error) = std::fs::rename(&target, &backup) {
            let _ = std::fs::remove_file(&temp);
            return Err(error.to_string());
        }
    }

    if let Err(error) = std::fs::rename(&temp, &target) {
        if backup.exists() {
            let _ = std::fs::rename(&backup, &target);
        }
        let _ = std::fs::remove_file(&temp);
        return Err(error.to_string());
    }
    if backup.exists() {
        let _ = std::fs::remove_file(backup);
    }
    Ok(())
}

fn pending_wechat_temp_path() -> PathBuf {
    AppConfig::pending_wechat_path().with_extension("json.tmp")
}

fn pending_wechat_backup_path() -> PathBuf {
    AppConfig::pending_wechat_path().with_extension("json.bak")
}

fn log_pending_load_error(error: &str) {
    let entry = LogEntry::error(&format!("wechat-pending-load failed error={error}"));
    entry.write_to_file().ok();
}

fn log_pending_save_error(error: &str) {
    let entry = LogEntry::error(&format!("wechat-pending-save failed error={error}"));
    entry.write_to_file().ok();
}

pub struct AppState {
    pub network: Arc<Mutex<NetworkManager>>,
    pub logs: Arc<Mutex<RecentLogs>>,
    pub clipboard_listener: Mutex<Option<ClipboardListener>>,
    pub clipboard_suppression: Arc<ClipboardSuppression>,
    receive_history: Arc<Mutex<ReceiveHistory>>,
    manual_send: manual::ManualSendState,
    pub(crate) push: push::PushState,
    pub minimize_to_tray: AtomicBool,
    pub wechat_monitor: Mutex<Option<WeChatMonitor>>,
    wechat_refresh: Mutex<()>,
    pub wechat_tracker: Arc<Mutex<MessageTracker>>,
}

impl Default for AppState {
    fn default() -> Self {
        let config = AppConfig::load();
        Self {
            network: Arc::new(Mutex::new(NetworkManager::new())),
            logs: Arc::new(Mutex::new(RecentLogs::default())),
            clipboard_listener: Mutex::new(None),
            clipboard_suppression: Arc::new(ClipboardSuppression::new()),
            receive_history: Arc::new(Mutex::new(ReceiveHistory::from_config(&config))),
            manual_send: manual::ManualSendState::default(),
            push: push::PushState::default(),
            minimize_to_tray: AtomicBool::new(config.minimize_to_tray),
            wechat_monitor: Mutex::new(None),
            wechat_refresh: Mutex::new(()),
            wechat_tracker: Arc::new(Mutex::new(MessageTracker::with_pending(
                load_pending_wechat_messages(),
            ))),
        }
    }
}

#[cfg(windows)]
impl AppState {
    pub(crate) fn suspend_connections_for_update(
        &self,
        app: &tauri::AppHandle,
    ) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
        let busy = "正在处理剪贴板传输，请稍后重试更新。";
        let operation = self
            .manual_send
            .try_operation()
            .map_err(|_| busy.to_string())?;
        let network = self.network.try_lock().map_err(|_| busy.to_string())?;
        // Leave the saved role and resume settings intact for the next process.
        self.push.pause(app);
        network.disconnect();
        Ok(operation)
    }
}

#[command]
pub fn get_config() -> AppConfig {
    AppConfig::load().for_frontend()
}

#[command]
pub async fn save_config(config: AppConfig, window: tauri::Window) -> Result<(), String> {
    write_preferences(config, window, false).await.map(|_| ())
}

#[command]
pub async fn save_preferences(config: AppConfig, window: tauri::Window) -> Result<AppConfig, String> {
    write_preferences(config, window, true).await
}

async fn write_preferences(
    mut config: AppConfig,
    window: tauri::Window,
    preserve_connection: bool,
) -> Result<AppConfig, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut update_monitor = false;
        let config = AppConfig::update(|saved| {
            config.device_groups.clone_from(&saved.device_groups);
            config.remote_discovery.clone_from(&saved.remote_discovery);
            config.last_quick_target = saved.last_quick_target;
            config.last_quick_source = saved.last_quick_source;
            config.last_quick_destination.clone_from(&saved.last_quick_destination);
            config.quick_receiving = saved.quick_receiving;
            config.quick_receive_directory.clone_from(&saved.quick_receive_directory);
            config.quick_favorites.clone_from(&saved.quick_favorites);
            config.inbox_auto_copy = saved.inbox_auto_copy;
            config.inbox_shortcut.clone_from(&saved.inbox_shortcut);
            config.inbox_pins.clone_from(&saved.inbox_pins);
            config.discovery_id = saved.discovery_id;
            config.paired_receivers.clone_from(&saved.paired_receivers);
            config.pairing_keys.clone_from(&saved.pairing_keys);
            if preserve_connection {
                config.role = saved.role.clone();
                config.port = saved.port;
                config.target_ip = saved.target_ip.clone();
                config.target_port = saved.target_port;
                config.max_file_size = saved.max_file_size;
                config.send_targets.clone_from(&saved.send_targets);
                config.selected_send_targets.clone_from(&saved.selected_send_targets);
                config.resume_connection = saved.resume_connection;
                config.resume_push = saved.resume_push;
            }
            update_monitor = wechat_options_changed(saved, &config);
            if config.autostart != saved.autostart {
                set_autostart(config.autostart)?;
            }
            *saved = config;
            Ok(())
        })?;
        window
            .state::<AppState>()
            .minimize_to_tray
            .store(config.minimize_to_tray, Ordering::Relaxed);
        if update_monitor {
            refresh_wechat_in_background(window);
        }
        Ok(config.for_frontend())
    })
    .await
    .map_err(|error| error.to_string())?
}

fn wechat_options_changed(previous: &AppConfig, next: &AppConfig) -> bool {
    previous.wechat_enabled != next.wechat_enabled
        || (next.wechat_enabled
            && (previous.wechat_session_filter != next.wechat_session_filter
                || previous.wechat_preview_limit != next.wechat_preview_limit))
}

#[command]
pub async fn set_wechat_monitor_enabled(enabled: bool, window: tauri::Window) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        AppConfig::update(|config| {
            config.wechat_enabled = enabled;
            Ok(())
        })?;
        refresh_wechat_in_background(window);
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
}

fn refresh_wechat_in_background(window: tauri::Window) {
    tauri::async_runtime::spawn_blocking(move || {
        let state = window.state::<AppState>();
        let _refresh = state.wechat_refresh.lock().unwrap();
        if let Err(error) = restart_wechat_monitor(window.clone(), state.inner(), AppConfig::load()) {
            let entry = LogEntry::error(&format!("微信监听更新失败。{error}"));
            entry.write_to_file().ok();
            state.logs.lock().unwrap().push(entry.clone());
            let _ = window.app_handle().emit("wechat-monitor-log", &entry);
        }
    });
}

const MAX_RECEIVED_FILES: usize = 100;
const RECEIVED_FILE_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

#[command]
pub fn get_connection_status(state: State<AppState>) -> String {
    let status = state.network.lock().unwrap().get_status();
    match status {
        ConnectionStatus::Connected => "connected".to_string(),
        ConnectionStatus::Connecting => "connecting".to_string(),
        ConnectionStatus::Disconnected => "disconnected".to_string(),
    }
}

#[command]
pub fn get_connection_info(state: State<AppState>) -> ConnectionSnapshot {
    state.network.lock().unwrap().connection_snapshot()
}

#[command]
pub fn get_local_addresses() -> Result<Vec<std::net::Ipv4Addr>, String> {
    let mut addresses: Vec<_> = if_addrs::get_if_addrs()
        .map_err(|error| error.to_string())?
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
            _ => None,
        })
        .collect();
    addresses.sort_unstable_by_key(|ip| (ip.is_link_local(), !ip.is_private(), *ip));
    addresses.dedup();
    Ok(addresses)
}

#[command]
pub fn copy_local_text(text: String, state: State<AppState>) -> Result<(), String> {
    let content = ClipboardContent::Text(text.clone());
    apply_received_clipboard(&state.clipboard_suppression, &content, || {
        crate::clipboard::set_text(&text)
    })
}

#[command]
pub fn start_server(
    port: u16,
    window: tauri::Window,
    state: State<AppState>,
) -> Result<(), String> {
    let _operation = state.manual_send.try_operation()?;
    let config = AppConfig::update(|config| config.remember_server_connection(port))?;
    state.push.pause(window.app_handle());
    state.network.lock().unwrap().set_config(config);
    start_listening_with_state(port, false, window.app_handle().clone(), state.inner())
}

#[command]
pub fn start_receiver(port: u16, window: tauri::Window, state: State<AppState>) -> Result<(), String> {
    let _operation = state.manual_send.try_operation()?;
    let config = AppConfig::update(|config| config.remember_receiver_connection(port))?;
    state.push.pause(window.app_handle());
    state.network.lock().unwrap().set_config(config);
    start_listening_with_state(port, true, window.app_handle().clone(), state.inner())
}

#[command]
pub fn copy_received_clipboard(id: u64, state: State<AppState>) -> Result<(), String> {
    state.receive_history.lock().map_err(|_| "接收记录暂时不可用。")?
        .copy(id, &state.clipboard_suppression)
}

fn start_listening_with_state(
    port: u16,
    receiver: bool,
    app_handle: tauri::AppHandle,
    state: &AppState,
) -> Result<(), String> {
    let network = state.network.lock().unwrap();
    let incoming = IncomingClipboard::new(app_handle.clone(), state);
    install_network_status_logger(&network, Arc::clone(&state.logs), app_handle);
    if receiver {
        network.start_receiver(port, move |data, kind, source| incoming.receive(data, kind, Some(source)))
    } else {
        network.start_server(port, move |data, kind| incoming.receive(data, kind, None))
    }
}

#[command]
pub fn connect_to_server(
    ip: String,
    port: u16,
    window: tauri::Window,
    state: State<AppState>,
) -> Result<(), String> {
    let _operation = state.manual_send.try_operation()?;
    let config = AppConfig::update(|config| config.remember_client_connection(&ip, port))?;
    state.push.pause(window.app_handle());
    state.network.lock().unwrap().set_config(config);
    connect_to_server_with_state(&ip, port, window.app_handle().clone(), state.inner())
}

fn connect_to_server_with_state(
    ip: &str,
    port: u16,
    app_handle: tauri::AppHandle,
    state: &AppState,
) -> Result<(), String> {
    let network = state.network.lock().unwrap();
    let incoming = IncomingClipboard::new(app_handle.clone(), state);
    install_network_status_logger(&network, Arc::clone(&state.logs), app_handle);
    network.connect_to_server(ip, port, move |data, kind| incoming.receive(data, kind, None))
}

pub fn restore_saved_connection(
    app_handle: tauri::AppHandle,
    state: &AppState,
) -> Result<(), String> {
    let config = AppConfig::load();
    {
        let network = state
            .network
            .lock()
            .map_err(|_| "Network state is unavailable".to_string())?;
        network.set_config(config.clone());
        if network.get_status() != ConnectionStatus::Disconnected || network.manual_sender_ready() {
            return Ok(());
        }
    }

    match config.startup_connection()? {
        StartupConnection::Server { port } => start_listening_with_state(port, false, app_handle, state),
        StartupConnection::Receiver { port } => start_listening_with_state(port, true, app_handle, state),
        StartupConnection::Sender { auto_push } => {
            state.network.lock().unwrap().enter_manual_sender();
            if let Some(targets) = auto_push {
                state.push.start(targets, app_handle, state)?;
            }
            Ok(())
        }
        StartupConnection::Disconnected => Ok(()),
        StartupConnection::Client { ip, port } => {
            connect_to_server_with_state(&ip, port, app_handle, state)
        }
    }
}

fn install_network_status_logger(
    network: &NetworkManager,
    logs: Arc<Mutex<RecentLogs>>,
    app_handle: tauri::AppHandle,
) {
    network.set_status_handler(move |status, reason| {
        let state = match status {
            ConnectionStatus::Connected => "connected",
            ConnectionStatus::Connecting => "connecting",
            ConnectionStatus::Disconnected => "disconnected",
        };
        let entry = LogEntry::info(
            "network",
            &format!("network-status state={state} reason={reason}"),
        );
        entry.write_to_file().ok();
        if let Ok(mut logs) = logs.lock() {
            logs.push(entry.clone());
        }
        let _ = app_handle.emit("network-status-log", &entry);
    });
}

#[command]
pub fn disconnect(state: State<AppState>, app: tauri::AppHandle) -> Result<(), String> {
    let _operation = state.manual_send.try_operation()?;
    AppConfig::update(|config| {
        config.resume_connection = false;
        config.resume_push = false;
        Ok(())
    })?;
    state.push.pause(&app);
    state.network.lock().unwrap().disconnect();
    Ok(())
}

#[command]
pub fn send_text(text: String, state: State<AppState>) -> Result<(), String> {
    let network = state.network.lock().unwrap();
    network.send_text(&text)?;
    let entry = LogEntry::send("text", &text, text.len() as u64);
    entry.write_to_file().ok();
    state.logs.lock().unwrap().push(entry);
    Ok(())
}

#[command]
pub fn send_wechat(message: WeChatMessage, state: State<AppState>) -> Result<(), String> {
    let network = state.network.lock().unwrap();
    network.send_wechat(&message)?;
    let entry = LogEntry::send("wechat", &message.preview, message.content.len() as u64);
    entry.write_to_file().ok();
    state.logs.lock().unwrap().push(entry);
    Ok(())
}

#[command]
pub fn start_wechat_monitor(window: tauri::Window, state: State<AppState>) -> Result<(), String> {
    let config = AppConfig::load();
    start_wechat_monitor_with_config(window, state.inner(), config)
}

fn restart_wechat_monitor(
    window: tauri::Window,
    state: &AppState,
    config: AppConfig,
) -> Result<(), String> {
    stop_wechat_monitor(&window, state);
    start_wechat_monitor_with_config(window, state, config)
}

fn stop_wechat_monitor(window: &tauri::Window, state: &AppState) {
    let monitor = state
        .wechat_monitor
        .lock()
        .ok()
        .and_then(|mut slot| slot.take());
    if monitor.is_some() {
        drop(monitor);
        let entry = LogEntry::info("wechat-monitor", "wechat-monitor stopped");
        entry.write_to_file().ok();
        state.logs.lock().unwrap().push(entry.clone());
        let _ = window.app_handle().emit("wechat-monitor-log", &entry);
    }
}

fn start_wechat_monitor_with_config(
    window: tauri::Window,
    state: &AppState,
    config: AppConfig,
) -> Result<(), String> {
    if !config.wechat_enabled {
        let entry = LogEntry::info("wechat-monitor", "wechat-monitor disabled by config");
        entry.write_to_file().ok();
        state.logs.lock().unwrap().push(entry.clone());
        let _ = window.app_handle().emit("wechat-monitor-log", &entry);
        return Ok(());
    }

    let mut monitor_slot = state.wechat_monitor.lock().unwrap();
    if monitor_slot.is_some() {
        return Ok(());
    }

    let logs = Arc::clone(&state.logs);
    let diagnostic_logs = Arc::clone(&state.logs);
    let network = Arc::clone(&state.network);
    let tracker = Arc::clone(&state.wechat_tracker);
    let window_clone = window.clone();
    let diagnostic_window = window.clone();
    let last_delivery_failure = Arc::new(Mutex::new(None));
    let preview_limit = config.wechat_preview_limit.max(1);
    let monitor = WeChatMonitor::start(
        config.wechat_session_filter.clone(),
        tracker,
        move |message| {
            let message = prepare_wechat_message(message, preview_limit);
            let delivery = network
                .lock()
                .map_err(|_| "Network state is unavailable".to_string())
                .and_then(|net| {
                    if net.suppress_automatic_sends() {
                        return Ok(false);
                    }
                    if net.get_status() != ConnectionStatus::Connected {
                        return Err("Not connected".to_string());
                    }
                    net.send_wechat(&message).map(|()| true)
                });

            match delivery {
                Ok(false) => false,
                Ok(true) => {
                    if let Ok(mut previous) = last_delivery_failure.lock() {
                        *previous = None;
                    }
                    let entry =
                        LogEntry::send("wechat", &message.preview, message.content.len() as u64);
                    entry.write_to_file().ok();
                    logs.lock().unwrap().push(entry);
                    let _ = window_clone.app_handle().emit("wechat-sent", &message);
                    true
                }
                Err(error) => {
                    let should_log = last_delivery_failure
                        .lock()
                        .map(|mut previous| {
                            should_log_wechat_delivery_failure(
                                &mut previous,
                                &error,
                                SystemTime::now(),
                            )
                        })
                        .unwrap_or(true);
                    if should_log {
                        let entry = LogEntry::info(
                            "wechat-monitor",
                            &format!("wechat-send status=failed error={error}"),
                        );
                        entry.write_to_file().ok();
                        logs.lock().unwrap().push(entry.clone());
                        let _ = window_clone.app_handle().emit("wechat-monitor-log", &entry);
                    }
                    false
                }
            }
        },
        move |diagnostic| {
            let entry = LogEntry::info("wechat-monitor", &diagnostic);
            entry.write_to_file().ok();
            diagnostic_logs.lock().unwrap().push(entry.clone());
            let _ = diagnostic_window
                .app_handle()
                .emit("wechat-monitor-log", &entry);
        },
        move |pending| {
            if let Err(error) = save_pending_wechat_messages(&pending) {
                log_pending_save_error(&error);
            }
        },
    )?;

    *monitor_slot = Some(monitor);
    Ok(())
}

fn should_log_wechat_delivery_failure(
    previous: &mut Option<(String, SystemTime)>,
    error: &str,
    now: SystemTime,
) -> bool {
    let should_log = previous
        .as_ref()
        .map(|(previous_error, previous_time)| {
            previous_error != error
                || now
                    .duration_since(*previous_time)
                    .map(|elapsed| elapsed >= Duration::from_secs(5))
                    .unwrap_or(true)
        })
        .unwrap_or(true);
    if should_log {
        *previous = Some((error.to_string(), now));
    }
    should_log
}

#[command]
pub fn send_image(
    width: usize,
    height: usize,
    data: Vec<u8>,
    state: State<AppState>,
) -> Result<(), String> {
    let network = state.network.lock().unwrap();
    network.send_image(width, height, &data)?;
    let entry = LogEntry::send("image", "截图", data.len() as u64);
    entry.write_to_file().ok();
    state.logs.lock().unwrap().push(entry);
    Ok(())
}

#[command]
pub fn get_logs(state: State<AppState>) -> Vec<LogEntry> {
    state.logs.lock().unwrap().snapshot()
}

#[command]
pub fn clear_logs(state: State<AppState>) {
    let mut history = state.receive_history.lock().unwrap();
    history.clear();
    state.logs.lock().unwrap().clear();
}

#[command]
pub fn start_clipboard_monitor(
    window: tauri::Window,
    state: State<AppState>,
) -> Result<(), String> {
    let mut listener_slot = state.clipboard_listener.lock().unwrap();
    if listener_slot.is_some() {
        return Ok(());
    }

    let listener = ClipboardListener::new();
    let logs = Arc::clone(&state.logs);
    let diagnostic_logs = Arc::clone(&state.logs);
    let network: Arc<Mutex<NetworkManager>> = Arc::clone(&state.network);
    let clipboard_suppression = Arc::clone(&state.clipboard_suppression);
    let observation_network = Arc::clone(&state.network);
    let window_clone = window.clone();
    let diagnostic_window = window.clone();

    listener.start(
        (*clipboard_suppression).clone(),
        move || !observation_network.lock().unwrap().manual_sender_ready(),
        move |content| {
            let data_type = content.data_type();
            let summary = content.summary();
            let size = content.size();

            let result = network
                .lock()
                .map_err(|_| "Network state is unavailable".to_string())
                .and_then(|net| {
                    if net.suppress_automatic_sends() {
                        return Ok(false);
                    }
                    send_clipboard_content(&net, content).map(|()| true)
                });

            if matches!(result, Ok(true)) {
                let entry = LogEntry::send(data_type, &summary, size);
                entry.write_to_file().ok();
                logs.lock().unwrap().push(entry.clone());
                let _ = window_clone.app_handle().emit("clipboard-changed", &entry);
            }
            result
        },
        move |diagnostic| {
            let entry = LogEntry::info("clipboard-monitor", &diagnostic);
            entry.write_to_file().ok();
            diagnostic_logs.lock().unwrap().push(entry.clone());
            let _ = diagnostic_window
                .app_handle()
                .emit("clipboard-monitor-log", &entry);
        },
    );

    *listener_slot = Some(listener);
    Ok(())
}

fn send_clipboard_content(
    network: &NetworkManager,
    content: crate::clipboard::ClipboardContent,
) -> Result<(), String> {
    if network.get_status() != ConnectionStatus::Connected {
        return Err("Not connected".to_string());
    }

    match content {
        crate::clipboard::ClipboardContent::Text(text) => network.send_text(&text),
        crate::clipboard::ClipboardContent::Image {
            width,
            height,
            bytes,
        } => network.send_image(width, height, &bytes),
        crate::clipboard::ClipboardContent::Files(paths) => {
            for path in paths {
                let file = std::path::Path::new(&path);
                let name = file
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| "Invalid file name".to_string())?;
                let contents = std::fs::read(file).map_err(|error| error.to_string())?;
                network.send_file_data(name, &contents)?;
            }
            Ok(())
        }
    }
}

fn apply_received_clipboard<F>(
    suppression: &ClipboardSuppression,
    content: &ClipboardContent,
    apply: F,
) -> Result<(), String>
where
    F: FnOnce() -> Result<(), String>,
{
    suppression.record(content);
    if let Err(error) = apply() {
        suppression.forget(content);
        return Err(error);
    }
    Ok(())
}

fn select_received_files_for_cleanup(
    mut files: Vec<(PathBuf, SystemTime)>,
    current_file: &Path,
    now: SystemTime,
) -> Vec<PathBuf> {
    files.sort_by_key(|(_, modified)| *modified);
    let keep_current = files.iter().any(|(path, _)| path == current_file);
    let max_other_files = MAX_RECEIVED_FILES.saturating_sub(usize::from(keep_current));
    let cutoff = now
        .checked_sub(RECEIVED_FILE_RETENTION)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut removals = Vec::new();
    let mut fresh_files = Vec::new();

    for (path, modified) in files {
        if path == current_file {
            continue;
        }
        if modified < cutoff {
            removals.push(path);
        } else {
            fresh_files.push(path);
        }
    }

    if fresh_files.len() > max_other_files {
        let excess = fresh_files.len() - max_other_files;
        removals.extend(fresh_files.into_iter().take(excess));
    }

    removals
}

fn cleanup_received_files(directory: &Path, current_file: &Path) {
    let files = match std::fs::read_dir(directory) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let file_type = entry.file_type().ok()?;
                if !file_type.is_file() {
                    return None;
                }
                let modified = entry.metadata().ok()?.modified().ok()?;
                Some((entry.path(), modified))
            })
            .collect(),
        Err(_) => return,
    };

    for path in select_received_files_for_cleanup(files, current_file, SystemTime::now()) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn saving_tray_and_notification_preferences_does_not_restart_wechat_scan() {
        let saved = AppConfig::default();
        let mut edited = saved.clone();
        edited.minimize_to_tray = !saved.minimize_to_tray;
        edited.wechat_show_content = !saved.wechat_show_content;
        assert!(!wechat_options_changed(&saved, &edited));
        edited.wechat_session_filter = "办公".into();
        assert!(wechat_options_changed(&saved, &edited));
    }

    #[test]
    fn clipboard_content_is_not_marked_delivered_when_peer_is_disconnected() {
        let network = NetworkManager::new();

        assert!(send_clipboard_content(
            &network,
            crate::clipboard::ClipboardContent::Text("pending transfer".to_string()),
        )
        .is_err());
    }

    #[test]
    fn rate_limits_repeated_wechat_delivery_failures() {
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let mut previous = None;

        assert!(should_log_wechat_delivery_failure(
            &mut previous,
            "Not connected",
            start,
        ));
        assert!(!should_log_wechat_delivery_failure(
            &mut previous,
            "Not connected",
            start + Duration::from_secs(1),
        ));
        assert!(should_log_wechat_delivery_failure(
            &mut previous,
            "Not connected",
            start + Duration::from_secs(5),
        ));
        assert!(should_log_wechat_delivery_failure(
            &mut previous,
            "Connection reset",
            start + Duration::from_secs(6),
        ));
    }

    #[test]
    fn received_file_cleanup_removes_expired_files_but_keeps_current_file() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000);
        let current = std::path::PathBuf::from("current.txt");
        let expired = std::path::PathBuf::from("expired.txt");
        let fresh = std::path::PathBuf::from("fresh.txt");

        let removals = select_received_files_for_cleanup(
            vec![
                (current.clone(), now - Duration::from_secs(8 * 24 * 60 * 60)),
                (expired.clone(), now - Duration::from_secs(8 * 24 * 60 * 60)),
                (fresh, now - Duration::from_secs(60)),
            ],
            &current,
            now,
        );

        assert_eq!(removals, vec![expired]);
    }

    #[test]
    fn received_file_cleanup_caps_fresh_cache_at_one_hundred_files() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000);
        let current = std::path::PathBuf::from("file-100.txt");
        let files = (0..=100)
            .map(|index| {
                (
                    std::path::PathBuf::from(format!("file-{index}.txt")),
                    now - Duration::from_secs(1_000 - index as u64),
                )
            })
            .collect();

        let removals = select_received_files_for_cleanup(files, &current, now);

        assert_eq!(removals, vec![std::path::PathBuf::from("file-0.txt")]);
    }
}
