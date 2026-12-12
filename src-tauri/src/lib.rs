pub mod clipboard;
pub mod commands;
pub mod config;
#[cfg(windows)]
mod explorer_send;
pub mod autostart;
pub mod logger;
mod inbox_window;
pub mod network;
mod nearby;
pub mod protocol;
mod quick_transfer;
mod quick_popup;
mod tray;
mod updates;
pub mod wechat;
pub mod wechat_monitor;

#[cfg(all(windows, feature = "win7-compat"))]
mod win7_webview;

use commands::*;
use std::sync::atomic::Ordering;
use tauri::{
    Manager,
    WindowEvent,
    tray::{TrayIconBuilder, MouseButton, MouseButtonState},
};

pub fn run() {
    let context = tauri::generate_context!();
    #[cfg(all(windows, feature = "win7-compat"))]
    if let Err(error) = win7_webview::check_fixed_runtime(context.config()) {
        win7_webview::show_error(&error);
        std::process::exit(1);
    }

    let args: Vec<_> = std::env::args().collect();
    let start_minimized = args.iter().any(|argument| argument == "--minimized");

    let builder = tauri::Builder::default();
    #[cfg(windows)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
        if let Some(path) = explorer_send::selected_file(&args) {
            quick_transfer::open_explorer_draft(app, path);
        } else if !args.iter().any(|arg| arg == "--minimized") {
            tray::show(app);
        }
    }));
    #[cfg(not(feature = "win7-compat"))]
    let builder = builder.plugin(tauri_plugin_notification::init());

    #[cfg(windows)]
    let builder = builder
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updates::UpdateInstallLock::default());

    builder
        .plugin(tauri_plugin_shell::init())
        .manage(AppState::default())
        .manage(inbox_window::InboxWindow::default())
        .manage(quick_transfer::QuickTransferState::default())
        .manage(nearby::pairing::PairingState::default())
        .invoke_handler(tauri::generate_handler![
            get_config,
            save_config,
            save_preferences,
            get_connection_status,
            get_connection_info,
            get_local_addresses,
            nearby::find_nearby_devices,
            nearby::pairing::create_pairing_code,
            nearby::pairing::pair_nearby_receiver,
            quick_transfer::get_quick_transfer,
            quick_popup::dismiss_quick_popup,
            quick_transfer::mark_quick_receipt_seen,
            quick_transfer::set_quick_receiving,
            quick_transfer::decide_quick_transfer,
            quick_transfer::trust_quick_sender,
            quick_transfer::send_quick_files,
            #[cfg(windows)]
            quick_transfer::send_explorer_quick_file,
            quick_transfer::retry_quick_send,
            #[cfg(windows)]
            quick_transfer::windows_picker::pick_quick_paths,
            #[cfg(windows)]
            quick_transfer::windows_picker::pick_quick_receive_directory,
            quick_transfer::preferences::get_quick_preferences,
            quick_transfer::preferences::set_quick_receive_directory,
            quick_transfer::preferences::set_quick_favorite,
            quick_transfer::preferences::remove_quick_auto_sender,
            quick_transfer::cancel_quick_send,
            quick_transfer::open_quick_folder,
            quick_transfer::reveal_quick_file,
            quick_transfer::open_quick_file,
            quick_transfer::copy_quick_path,
            #[cfg(windows)]
            explorer_send::get_explorer_quick_send,
            #[cfg(windows)]
            explorer_send::set_explorer_quick_send,
            copy_local_text,
            copy_received_clipboard,
            commands::received::inbox::get_clipboard_inbox,
            commands::received::inbox::copy_clipboard_inbox_item,
            commands::received::inbox::delete_clipboard_inbox_item,
            commands::received::inbox::restore_clipboard_inbox_item,
            commands::received::inbox::preview_clipboard_inbox_item,
            commands::received::inbox::toggle_clipboard_inbox_pin,
            commands::received::inbox::set_clipboard_inbox_auto_copy,
            commands::received::inbox::reveal_clipboard_inbox_file,
            inbox_window::get_clipboard_inbox_shortcut,
            inbox_window::set_clipboard_inbox_shortcut,
            inbox_window::open_clipboard_inbox,
            inbox_window::close_clipboard_inbox,
            commands::received::reveal_received_file,
            updates::get_update_info,
            updates::open_release_downloads,
            #[cfg(windows)]
            updates::check_for_update,
            #[cfg(windows)]
            updates::install_app_update,
            start_server,
            start_receiver,
            commands::manual::enter_manual_sender,
            commands::manual::save_send_targets,
            commands::manual::change_device_group,
            commands::manual::send_clipboard_to_devices,
            commands::manual::retry_send_to_device,
            commands::manual::get_retryable_batch,
            commands::push::get_push_state,
            commands::push::start_push,
            commands::push::set_push_targets,
            commands::push::pause_push,
            commands::push::set_temporary_push_pause,
            connect_to_server,
            disconnect,
            send_text,
            send_wechat,
            send_image,
            get_logs,
            clear_logs,
            start_clipboard_monitor,
            start_wechat_monitor,
            set_wechat_monitor_enabled,
        ])
        .setup(move |app| {
            #[cfg(windows)]
            if let Err(error) = explorer_send::refresh_favorites() {
                log::warn!("Could not refresh Explorer quick send: {error}");
            }
            app.manage(tray::QuickMenuItem::new(app.handle())?);
            let menu = tray::menu(app.handle())?;

            // Load icon
            let icon = tray::icon(None)?;

            // Create tray icon
            let _tray = TrayIconBuilder::with_id(tray::ID)
                .icon(icon)
                .menu(&menu)
                .show_menu_on_left_click(false)
                .tooltip("ClipShare 剪贴板共享")
                .on_menu_event(|app, event| {
                    tray::handle(app, event.id.as_ref());
                })
                .on_tray_icon_event(|tray, event| {
                    if let tauri::tray::TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        let app = tray.app_handle();
                        if app.state::<quick_transfer::QuickTransferState>().tray_status().is_some() {
                            tray::show_quick_transfer(app);
                        } else {
                            tray::show(app);
                        }
                    }
                })
                .build(app)?;

            // Set window title
            let window = app.get_webview_window("main").unwrap();
            window.set_title("ClipShare").ok();
            if start_minimized {
                let _ = window.hide();
            }
            if let Err(error) = inbox_window::setup(app.handle()) {
                log::warn!("Clipboard inbox window unavailable: {error}");
            }
            #[cfg(windows)]
            if let Err(error) = quick_popup::setup(app.handle()) {
                log::warn!("Quick transfer popup unavailable: {error}");
            }

            let state = app.state::<AppState>();
            if let Err(error) = restore_saved_connection(app.handle().clone(), state.inner()) {
                let entry =
                    crate::logger::LogEntry::error(&format!("network auto-start failed: {error}"));
                entry.write_to_file().ok();
                state.logs.lock().unwrap().push(entry);
            }
            if let Err(error) = quick_transfer::restore(app.handle()) {
                let entry = crate::logger::LogEntry::error(&format!("恢复快传接收失败。{error}"));
                entry.write_to_file().ok();
                state.logs.lock().unwrap().push(entry);
            }
            #[cfg(windows)]
            if let Some(path) = explorer_send::selected_file(&args) {
                quick_transfer::open_explorer_draft(app.handle(), path);
            }
            nearby::start(app.handle().clone());

            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == quick_popup::LABEL {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    quick_popup::hide(window.app_handle());
                }
                return;
            }
            if window.label() == "main" && matches!(event, WindowEvent::Focused(true)) {
                quick_popup::hide(window.app_handle());
            }
            if window.label() == inbox_window::LABEL {
                match event {
                    WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                    WindowEvent::Focused(false) => { let _ = window.hide(); }
                    _ => {}
                }
                return;
            }
            if !window.state::<AppState>().minimize_to_tray.load(Ordering::Relaxed) {
                return;
            }
            match event {
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    let _ = window.hide();
                }
                WindowEvent::Resized(_) if window.is_minimized().unwrap_or(false) => {
                    let _ = window.hide();
                }
                _ => {}
            }
        })
        .run(context)
        .expect("error while running tauri application");
}
