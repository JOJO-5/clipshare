#[cfg(windows)]
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Serialize;
use tauri::{
    command, AppHandle, Emitter, Manager, PhysicalPosition, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

#[cfg(windows)]
mod hotkey;

pub(crate) const LABEL: &str = "clipboard-inbox";

#[derive(Clone, Serialize)]
pub(crate) struct ShortcutStatus {
    shortcut: String,
    active: bool,
    default_shortcut: &'static str,
}

#[derive(Default)]
pub(crate) struct InboxWindow {
    #[cfg(windows)]
    hotkey: hotkey::Service,
    #[cfg(windows)]
    previous_window: AtomicUsize,
}

pub(crate) fn setup(app: &AppHandle) -> tauri::Result<()> {
    let acrylic = cfg!(all(windows, not(feature = "win7-compat")));
    let url = if acrylic {
        "index.html?view=inbox&acrylic=1"
    } else {
        "index.html?view=inbox"
    };
    let builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App(url.into()))
        .title("ClipShare 剪贴板收件箱")
        .inner_size(484.0, 520.0)
        .resizable(false)
        .decorations(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .visible(false)
        .focused(false);
    #[cfg(all(windows, not(feature = "win7-compat")))]
    let builder = builder.transparent(true).effects(
        tauri::window::EffectsBuilder::new()
            .effect(tauri::window::Effect::Acrylic)
            .build(),
    );
    builder.build()?;
    #[cfg(windows)]
    hotkey::start(app.clone());
    Ok(())
}

pub(crate) fn shortcut(app: &AppHandle) -> Option<String> {
    get_clipboard_inbox_shortcut(app.clone())
        .filter(|status| status.active)
        .map(|status| status.shortcut)
}

#[command]
pub(crate) fn get_clipboard_inbox_shortcut(app: AppHandle) -> Option<ShortcutStatus> {
    #[cfg(windows)]
    return Some(app.state::<InboxWindow>().hotkey.status());
    #[cfg(not(windows))]
    {
        let _ = app;
        None
    }
}

#[command]
pub(crate) async fn set_clipboard_inbox_shortcut(
    app: AppHandle,
    shortcut: Option<String>,
) -> Result<ShortcutStatus, String> {
    #[cfg(windows)]
    {
        let receiver = app.state::<InboxWindow>().hotkey.request(shortcut)?;
        receiver.await.map_err(|_| "快捷键服务已停止。")?
    }
    #[cfg(not(windows))]
    {
        let _ = (app, shortcut);
        Err("当前系统不支持全局快捷键。".into())
    }
}

#[command]
pub(crate) fn open_clipboard_inbox(app: AppHandle) -> Result<(), String> {
    if app.get_webview_window(LABEL).is_none() {
        return Err("收件箱窗口未就绪。".into());
    }
    show(&app);
    Ok(())
}

pub(crate) fn show(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(window) = handle.get_webview_window(LABEL) else {
            return;
        };
        if window.is_focused().unwrap_or(false) {
            return;
        }
        #[cfg(windows)]
        {
            use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
            let previous = unsafe { GetForegroundWindow() }.0 as usize;
            handle
                .state::<InboxWindow>()
                .previous_window
                .store(previous, Ordering::Release);
        }
        if let (Ok(cursor), Ok(size)) = (handle.cursor_position(), window.outer_size()) {
            if let Ok(Some(monitor)) = handle.monitor_from_point(cursor.x, cursor.y) {
                let area = monitor.work_area();
                let x = area.position.x + (area.size.width.saturating_sub(size.width) / 2) as i32;
                let y = area.position.y + (area.size.height.saturating_sub(size.height) / 2) as i32;
                let _ = window.set_position(PhysicalPosition::new(x, y));
            }
        }
        let _ = window.show();
        let _ = window.set_focus();
        let _ = window.emit("clipboard-inbox-opened", ());
    });
}

#[command]
pub(crate) fn close_clipboard_inbox(window: WebviewWindow) -> Result<(), String> {
    if window.label() != LABEL {
        return Err("找不到剪贴板收件箱窗口。".into());
    }
    let restore_focus = window.is_focused().unwrap_or(false);
    window.hide().map_err(|error| error.to_string())?;
    #[cfg(windows)]
    if restore_focus {
        use windows::Win32::{
            Foundation::HWND,
            UI::WindowsAndMessaging::{IsWindow, SetForegroundWindow},
        };
        let previous = window
            .app_handle()
            .state::<InboxWindow>()
            .previous_window
            .swap(0, Ordering::AcqRel);
        let previous = HWND(previous as _);
        if !previous.0.is_null() && unsafe { IsWindow(previous) }.as_bool() {
            let _ = unsafe { SetForegroundWindow(previous) };
        }
    }
    #[cfg(not(windows))]
    let _ = restore_focus;
    Ok(())
}
