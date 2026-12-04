use std::sync::{mpsc, Mutex};

use tauri::{AppHandle, Manager};
use tokio::sync::oneshot;
use windows::{
    core::HRESULT,
    Win32::{
        Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, HWND, LPARAM, WPARAM},
        System::Threading::GetCurrentThreadId,
        UI::{
            Input::KeyboardAndMouse::{
                RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL,
                MOD_NOREPEAT, MOD_SHIFT,
            },
            WindowsAndMessaging::{
                GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_APP, WM_HOTKEY,
            },
        },
    },
};

use super::{InboxWindow, ShortcutStatus};
use crate::config::AppConfig;

const DEFAULT_SHORTCUT: &str = "Ctrl+Alt+Shift+V";
const CHANGE_SHORTCUT: u32 = WM_APP + 1;

struct Shortcut {
    label: String,
    modifiers: HOT_KEY_MODIFIERS,
    key: u32,
}

impl Shortcut {
    fn parse(input: &str) -> Result<Self, String> {
        let mut parts = input.split('+').map(str::trim);
        let key_label = parts.next_back().unwrap_or_default();
        let key = match key_label.as_bytes() {
            [key] if key.is_ascii_alphanumeric() => u32::from(key.to_ascii_uppercase()),
            [b'F', b'1', b'0'] => 0x79,
            [b'F', b'1', b'1'] => 0x7A,
            [b'F', digit @ b'1'..=b'9'] => 0x70 + u32::from(digit - b'1'),
            _ => return Err("请使用 Ctrl 或 Alt 加字母、数字或 F1–F11。".into()),
        };
        let mut modifiers = HOT_KEY_MODIFIERS(0);
        for part in parts {
            let modifier = match part {
                "Ctrl" => MOD_CONTROL,
                "Alt" => MOD_ALT,
                "Shift" => MOD_SHIFT,
                _ => return Err("可用的修饰键为 Ctrl、Alt 和 Shift。".into()),
            };
            if modifiers.contains(modifier) {
                return Err("组合键中的修饰键不能重复。".into());
            }
            modifiers |= modifier;
        }
        if modifiers.0 & (MOD_CONTROL | MOD_ALT).0 == 0 {
            return Err("请至少按住 Ctrl 或 Alt。".into());
        }
        let mut label = String::new();
        for (modifier, name) in [
            (MOD_CONTROL, "Ctrl+"),
            (MOD_ALT, "Alt+"),
            (MOD_SHIFT, "Shift+"),
        ] {
            if modifiers.contains(modifier) {
                label.push_str(name);
            }
        }
        label.push_str(&key_label.to_ascii_uppercase());
        Ok(Self {
            label,
            modifiers,
            key,
        })
    }

    fn register(&self, id: i32) -> Result<(), String> {
        unsafe { RegisterHotKey(HWND::default(), id, self.modifiers | MOD_NOREPEAT, self.key) }
            .map_err(|error| {
                if error.code() == HRESULT::from_win32(ERROR_HOTKEY_ALREADY_REGISTERED.0) {
                    format!("{} 已被占用，请换一个组合键。", self.label)
                } else {
                    format!("无法启用快捷键 {}。{error}", self.label)
                }
            })
    }
}

struct Registered(i32);

impl Drop for Registered {
    fn drop(&mut self) {
        if let Err(error) = unsafe { UnregisterHotKey(HWND::default(), self.0) } {
            log::warn!("Failed to unregister inbox shortcut: {error}");
        }
    }
}

type ChangeResult = Result<ShortcutStatus, String>;

#[derive(Default)]
struct State {
    thread_id: Option<u32>,
    status: Option<ShortcutStatus>,
    pending: Option<(Shortcut, oneshot::Sender<ChangeResult>)>,
}

#[derive(Default)]
pub(super) struct Service(Mutex<State>);

impl Service {
    pub(super) fn status(&self) -> ShortcutStatus {
        self.0
            .lock()
            .unwrap()
            .status
            .clone()
            .unwrap_or(ShortcutStatus {
                shortcut: DEFAULT_SHORTCUT.into(),
                active: false,
                default_shortcut: DEFAULT_SHORTCUT,
            })
    }

    pub(super) fn request(
        &self,
        input: Option<String>,
    ) -> Result<oneshot::Receiver<ChangeResult>, String> {
        let shortcut = Shortcut::parse(input.as_deref().unwrap_or(DEFAULT_SHORTCUT))?;
        let mut state = self.0.lock().unwrap();
        let thread_id = state.thread_id.ok_or("快捷键服务暂时不可用。")?;
        if state.pending.is_some() {
            return Err("正在修改快捷键，请稍后再试。".into());
        }
        let (reply, receiver) = oneshot::channel();
        unsafe { PostThreadMessageW(thread_id, CHANGE_SHORTCUT, WPARAM(0), LPARAM(0)) }
            .map_err(|error| format!("无法修改快捷键。{error}"))?;
        state.pending = Some((shortcut, reply));
        Ok(receiver)
    }

    fn change(&self, shortcut: Shortcut, registration: &mut Option<Registered>) -> ChangeResult {
        let before = self.status();
        if before.active && before.shortcut == shortcut.label {
            return Ok(before);
        }
        let id = if registration.as_ref().is_some_and(|active| active.0 == 1) {
            2
        } else {
            1
        };
        shortcut.register(id)?;
        let new_registration = Registered(id);
        AppConfig::update(|config| {
            config.inbox_shortcut =
                (shortcut.label != DEFAULT_SHORTCUT).then(|| shortcut.label.clone());
            Ok(())
        })
        .map_err(|error| format!("无法保存快捷键。{error}"))?;
        *registration = Some(new_registration);
        let status = ShortcutStatus {
            shortcut: shortcut.label,
            active: true,
            ..before
        };
        self.0.lock().unwrap().status = Some(status.clone());
        Ok(status)
    }
}

pub(super) fn start(app: AppHandle) {
    let (ready, started) = mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("clipshare-inbox-hotkey".into())
        .spawn(move || {
            let inbox = app.state::<InboxWindow>();
            let service = &inbox.hotkey;
            let mut message = MSG::default();
            // Create the native queue before any IPC request can post to it.
            let _ = unsafe { PeekMessageW(&mut message, HWND::default(), 0, 0, PM_NOREMOVE) };
            let saved = AppConfig::load().inbox_shortcut;
            let shortcut = saved
                .as_deref()
                .and_then(|value| Shortcut::parse(value).ok())
                .unwrap_or_else(|| {
                    Shortcut::parse(DEFAULT_SHORTCUT).expect("valid default shortcut")
                });
            let mut registration = match shortcut.register(1) {
                Ok(()) => Some(Registered(1)),
                Err(error) => {
                    log::warn!("Clipboard inbox shortcut unavailable: {error}");
                    None
                }
            };
            {
                let mut state = service.0.lock().unwrap();
                state.thread_id = Some(unsafe { GetCurrentThreadId() });
                state.status = Some(ShortcutStatus {
                    shortcut: shortcut.label,
                    active: registration.is_some(),
                    default_shortcut: DEFAULT_SHORTCUT,
                });
            }
            let _ = ready.send(());
            while unsafe { GetMessageW(&mut message, HWND::default(), 0, 0) }.0 > 0 {
                match message.message {
                    WM_HOTKEY
                        if registration
                            .as_ref()
                            .is_some_and(|active| message.wParam.0 == active.0 as usize) =>
                    {
                        super::show(&app);
                    }
                    CHANGE_SHORTCUT => {
                        let request = service.0.lock().unwrap().pending.take();
                        if let Some((shortcut, reply)) = request {
                            let result = service.change(shortcut, &mut registration);
                            let _ = reply.send(result);
                        }
                    }
                    _ => {}
                }
            }
            let mut state = service.0.lock().unwrap();
            state.thread_id = None;
            state.pending = None;
            if let Some(status) = &mut state.status {
                status.active = false;
            }
        });
    if let Err(error) = worker {
        log::warn!("Failed to start inbox shortcut service: {error}");
        return;
    }
    let _ = started.recv();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_hotkeys_accept_letter_number_and_function_keys() {
        let default = Shortcut::parse(DEFAULT_SHORTCUT).unwrap();
        assert_eq!(default.key, u32::from(b'V'));
        assert_eq!(
            Shortcut::parse("Shift + Ctrl + 7").unwrap().label,
            "Ctrl+Shift+7"
        );
        assert_eq!(Shortcut::parse("Alt+F11").unwrap().key, 0x7A);
        for shortcut in [
            "Shift+V",
            "Ctrl+Ctrl+V",
            "Ctrl+F12",
            "Win+C",
            "Alt+Space",
            "V",
        ] {
            assert!(Shortcut::parse(shortcut).is_err(), "{shortcut}");
        }
    }
}
