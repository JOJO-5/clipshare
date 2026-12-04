#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use tauri::{
    command, AppHandle, Emitter, Manager, PhysicalPosition, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

pub(crate) const LABEL: &str = "clipboard-inbox";

#[derive(Default)]
pub(crate) struct InboxWindow {
    #[cfg(windows)]
    hotkey_ready: AtomicBool,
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
    register_hotkey(app);
    Ok(())
}

pub(crate) fn shortcut(app: &AppHandle) -> Option<&'static str> {
    #[cfg(windows)]
    if app
        .state::<InboxWindow>()
        .hotkey_ready
        .load(Ordering::Acquire)
    {
        return Some("Ctrl+Alt+Shift+V");
    }
    #[cfg(not(windows))]
    let _ = app;
    None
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

#[cfg(windows)]
fn register_hotkey(app: &AppHandle) {
    use windows::Win32::{
        Foundation::HWND,
        UI::{
            Input::KeyboardAndMouse::{
                RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
            },
            WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY},
        },
    };

    let app = app.clone();
    let _ = std::thread::Builder::new()
        .name("clipshare-inbox-hotkey".into())
        .spawn(move || unsafe {
            const ID: i32 = 1;
            if let Err(error) = RegisterHotKey(
                HWND::default(),
                ID,
                MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
                b'V'.into(),
            ) {
                log::warn!("Clipboard inbox shortcut unavailable: {error}");
                return;
            }
            app.state::<InboxWindow>()
                .hotkey_ready
                .store(true, Ordering::Release);
            let mut message = MSG::default();
            while GetMessageW(&mut message, HWND::default(), 0, 0).0 > 0 {
                if message.message == WM_HOTKEY && message.wParam.0 == ID as usize {
                    show(&app);
                }
            }
            let _ = UnregisterHotKey(HWND::default(), ID);
        });
}
