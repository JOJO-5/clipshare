use tauri::{
    menu::{Menu, MenuItem, Submenu},
    AppHandle, Emitter, Manager,
};

use crate::{
    commands::{manual, AppState},
    config::AppConfig,
    logger::LogEntry,
};

pub(crate) const ID: &str = "clipshare";
const GROUP_PREFIX: &str = "send-group:";

pub(crate) fn menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let config = AppConfig::load();
    let show = MenuItem::with_id(app, "show", "打开主界面", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let send = Submenu::new(app, "发送剪贴板到分组", !config.device_groups.is_empty())?;
    for group in config.device_groups {
        let item = MenuItem::with_id(
            app,
            format!("{GROUP_PREFIX}{}", group.name),
            group.name.replace('&', "&&"),
            true,
            None::<&str>,
        )?;
        send.append(&item)?;
    }
    let pause = MenuItem::with_id(app, "pause-10", "暂停自动推送 10 分钟", true, None::<&str>)?;
    let resume = MenuItem::with_id(app, "resume-now", "立即恢复自动推送", true, None::<&str>)?;
    Menu::with_items(app, &[&show, &send, &pause, &resume, &quit])
}

pub(crate) fn refresh(app: &AppHandle) {
    if let Some(tray) = app.tray_by_id(ID) {
        if let Err(error) = menu(app).and_then(|menu| tray.set_menu(Some(menu))) {
            log::warn!("Unable to refresh tray menu: {error}");
        }
    }
}

pub(crate) fn handle(app: &AppHandle, id: &str) {
    match id {
        "show" => show(app),
        "quit" => app.exit(0),
        "pause-10" | "resume-now" => {
            let state = app.state::<AppState>();
            if let Err(error) = state.push.temporarily_pause(id == "pause-10", app) {
                report_error(app, &error);
            }
        }
        id => {
            let Some(name) = id.strip_prefix(GROUP_PREFIX) else {
                return;
            };
            let name = name.to_owned();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let Some(group) = AppConfig::load()
                    .device_groups
                    .into_iter()
                    .find(|group| group.name == name)
                else {
                    report_error(&app, "该设备分组已移除。");
                    return;
                };
                if let Err(error) =
                    manual::send_once(group.targets, None, &app, &app.state::<AppState>()).await
                {
                    report_error(&app, &error);
                }
            });
        }
    }
}

fn report_error(app: &AppHandle, error: &str) {
    let entry = LogEntry::error(error);
    let state = app.state::<AppState>();
    entry.write_to_file().ok();
    state.logs.lock().unwrap().push(entry.clone());
    let _ = app.emit("clipboard-changed", &entry);
    let _ = app.emit("tray-action-error", error);
    show(app);
}

fn show(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.set_focus();
    }
}
