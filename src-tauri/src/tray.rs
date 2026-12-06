use tauri::{
    image::Image,
    menu::{Menu, MenuItem, Submenu},
    AppHandle, Emitter, Manager,
};

use crate::{
    commands::{manual, AppState},
    config::AppConfig,
    logger::LogEntry,
    quick_transfer::{QuickTransferState, QuickTrayStatus},
};

pub(crate) const ID: &str = "clipshare";
const GROUP_PREFIX: &str = "send-group:";

pub(crate) struct QuickMenuItem(MenuItem<tauri::Wry>);

impl QuickMenuItem {
    pub(crate) fn new(app: &AppHandle) -> tauri::Result<Self> {
        MenuItem::with_id(app, "quick-pending", "快传接收", true, None::<&str>).map(Self)
    }
}

pub(crate) fn icon(status: Option<QuickTrayStatus>) -> tauri::Result<Image<'static>> {
    let icon = Image::from_bytes(include_bytes!("../icons/32x32.png"))?;
    let color = match status {
        Some(QuickTrayStatus::Pending | QuickTrayStatus::NeedsAttention) => [255, 192, 49, 255],
        Some(QuickTrayStatus::Receiving) => [78, 193, 255, 255],
        Some(QuickTrayStatus::Complete) => [113, 232, 142, 255],
        None => return Ok(icon),
    };
    let width = icon.width();
    let height = icon.height();
    let mut pixels = icon.rgba().to_vec();
    for y in 0..height {
        for x in 0..width {
            let dx = i64::from(x) - (i64::from(width) - 9);
            let dy = i64::from(y) - 9;
            let radius = dx * dx + dy * dy;
            if radius <= 64 {
                let color = if radius <= 36 { color } else { [27, 21, 49, 255] };
                let offset = ((y * width + x) * 4) as usize;
                pixels[offset..offset + 4].copy_from_slice(&color);
            }
        }
    }
    Ok(Image::new_owned(pixels, width, height))
}

pub(crate) fn menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let config = AppConfig::load();
    let show = MenuItem::with_id(app, "show", "打开主界面", true, None::<&str>)?;
    let inbox = MenuItem::with_id(app, "inbox", "剪贴板收件箱", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let quick = app.state::<QuickMenuItem>();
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
    Menu::with_items(app, &[&show, &inbox, &quick.0, &send, &pause, &resume, &quit])
}

pub(crate) fn refresh_quick_alert(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let status = handle.state::<QuickTransferState>().tray_status();
        if status != Some(QuickTrayStatus::Pending) {
            crate::quick_popup::hide(&handle);
        }
        if let Some(tray) = handle.tray_by_id(ID) {
            let label = match status {
                Some(QuickTrayStatus::Pending) => "有快传请求 · 点击确认",
                Some(QuickTrayStatus::Receiving) => "快传接收中",
                Some(QuickTrayStatus::Complete) => "快传已接收 · 查看结果",
                Some(QuickTrayStatus::NeedsAttention) => "快传未完成 · 查看原因",
                None => "快传接收",
            };
            let _ = tray.set_tooltip(Some(format!("ClipShare · {label}")));
            if let Ok(image) = icon(status) {
                let _ = tray.set_icon(Some(image));
            }
            let _ = handle.state::<QuickMenuItem>().0.set_text(label);
        }
    });
}

#[cfg(windows)]
pub(crate) fn notify_quick_request(app: &AppHandle, id: u64) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if handle.get_webview_window("main")
            .is_some_and(|window| window.is_focused().unwrap_or(false))
            || handle.state::<QuickTransferState>().pending() != Some(id)
        {
            return;
        }
        if let Err(error) = crate::quick_popup::show(&handle) {
            log::debug!("Could not show quick transfer popup: {error}");
            show_desktop_alert(&handle, id);
        }
    });
}

#[cfg(all(windows, not(feature = "win7-compat")))]
fn show_desktop_alert(app: &AppHandle, id: u64) {
    let app_handle = app.clone();
    let toast = tauri_winrt_notification::Toast::new(&app.config().identifier)
        .title("ClipShare 收到快传请求")
        .text1("点击查看并选择是否接收。")
        .on_activated(move |_| {
            let app = app_handle.clone();
            let _ = app_handle.run_on_main_thread(move || {
                if app.state::<QuickTransferState>().has_tray_alert(id) {
                    show_quick_transfer(&app);
                }
            });
            Ok(())
        });
    if let Err(error) = toast.show() {
        log::debug!("Could not show a quick transfer desktop notification: {error}");
    }
}

#[cfg(all(windows, feature = "win7-compat"))]
fn show_desktop_alert(app: &AppHandle, id: u64) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if handle.state::<QuickTransferState>().pending() != Some(id) {
            return;
        }
        let mut notification = win7_notifications::Notification::new();
        notification.summary("ClipShare 收到快传请求").body("点击 ClipShare 托盘图标查看。");
        if let Ok(image) = icon(Some(QuickTrayStatus::Pending)) {
            notification.icon(image.rgba().to_vec(), image.width(), image.height());
        }
        let _ = notification.show();
    });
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
        "inbox" => crate::inbox_window::show(app),
        "quick-pending" => show_quick_transfer(app),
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

pub(crate) fn show_quick_transfer(app: &AppHandle) {
    let _ = app.emit("quick-transfer-focus", ());
    show(app);
}

pub(crate) fn show(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}
