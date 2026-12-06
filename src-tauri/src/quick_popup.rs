use tauri::{command, WebviewWindow};

pub(crate) const LABEL: &str = "quick-transfer-popup";
#[cfg(windows)]
const SIZE: (f64, f64) = (386.0, 218.0);

#[cfg(any(windows, test))]
fn corner(origin: (i32, i32), work: (u32, u32), window: (u32, u32), margin: u32) -> (i32, i32) {
    let x = work.0.saturating_sub(window.0).saturating_sub(margin);
    let y = work.1.saturating_sub(window.1).saturating_sub(margin);
    (
        origin.0.saturating_add(x as i32),
        origin.1.saturating_add(y as i32),
    )
}

#[cfg(windows)]
pub(crate) fn setup(app: &tauri::AppHandle) -> tauri::Result<()> {
    tauri::WebviewWindowBuilder::new(
        app,
        LABEL,
        tauri::WebviewUrl::App("index.html?view=quick-popup".into()),
    )
    .title("ClipShare 快传请求")
    .inner_size(SIZE.0, SIZE.1)
    .resizable(false)
    .decorations(false)
    .skip_taskbar(true)
    .always_on_top(true)
    .visible(false)
    .focused(false)
    .build()?;
    Ok(())
}

#[cfg(windows)]
pub(crate) fn show(app: &tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW},
    };

    let popup = app.get_webview_window(LABEL).ok_or("快传弹窗未就绪。")?;
    let cursor = app.cursor_position().ok();
    let monitor = cursor
        .and_then(|cursor| app.monitor_from_point(cursor.x, cursor.y).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten())
        .ok_or("找不到用于显示快传弹窗的屏幕。")?;
    let area = monitor.work_area();
    let scale = monitor.scale_factor();
    let size = (
        ((SIZE.0 * scale).round() as u32).min(area.size.width),
        ((SIZE.1 * scale).round() as u32).min(area.size.height),
    );
    let (x, y) = corner(
        (area.position.x, area.position.y),
        (area.size.width, area.size.height),
        size,
        (14.0 * scale).round() as u32,
    );
    let hwnd = popup.hwnd().map_err(|error| error.to_string())?;
    unsafe {
        SetWindowPos(
            HWND(hwnd.0.cast()),
            HWND_TOPMOST,
            x,
            y,
            size.0 as i32,
            size.1 as i32,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
    }
    .map_err(|error| error.to_string())
}

pub(crate) fn hide(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(popup) = app.get_webview_window(LABEL) {
        let _ = hide_window(&popup);
    }
}

fn hide_window(window: &WebviewWindow) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::Win32::{
            Foundation::HWND,
            UI::WindowsAndMessaging::{
                SetWindowPos, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
            },
        };
        let hwnd = window.hwnd().map_err(|error| error.to_string())?;
        // Visibility is controlled through Win32 for both transitions to avoid activating the window.
        unsafe {
            SetWindowPos(
                HWND(hwnd.0.cast()),
                HWND::default(),
                0,
                0,
                0,
                0,
                SWP_HIDEWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
            )
        }
        .map_err(|error| error.to_string())
    }
    #[cfg(not(windows))]
    window.hide().map_err(|error| error.to_string())
}

#[command]
pub(crate) fn dismiss_quick_popup(window: WebviewWindow) -> Result<(), String> {
    if window.label() != LABEL {
        return Err("找不到快传弹窗。".into());
    }
    hide_window(&window)
}

#[cfg(test)]
mod tests {
    use super::corner;

    #[test]
    fn quick_popup_uses_the_work_area_of_a_secondary_monitor() {
        assert_eq!(
            corner((-1920, 60), (1920, 1020), (386, 218), 14),
            (-400, 848)
        );
        assert_eq!(corner((40, 20), (320, 200), (386, 218), 14), (40, 20));
    }
}
