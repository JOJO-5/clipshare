use std::path::PathBuf;

use serde::Serialize;
use tauri::command;

use crate::config::{AppConfig, QuickAutoSender, SavedTarget, SendTarget, MAX_SEND_TARGETS};

#[derive(Serialize)]
pub(crate) struct QuickPreferences {
    directory: PathBuf,
    custom_directory: bool,
    favorites: Vec<SavedTarget>,
    auto_senders: Vec<QuickAutoSender>,
    menu_error: Option<String>,
}

impl From<AppConfig> for QuickPreferences {
    fn from(config: AppConfig) -> Self {
        Self {
            directory: receive_directory(&config),
            custom_directory: config.quick_receive_directory.is_some(),
            favorites: config.quick_favorites,
            auto_senders: config.quick_auto_senders,
            menu_error: None,
        }
    }
}

#[command]
pub(crate) async fn remove_quick_auto_sender(key_id: [u8; 16]) -> Result<QuickPreferences, String> {
    tauri::async_runtime::spawn_blocking(move || {
        AppConfig::update(|config| {
            config.quick_auto_senders.retain(|sender| sender.key_id != key_id);
            Ok(())
        }).map(Into::into)
    }).await.map_err(|error| error.to_string())?
}

pub(super) fn default_directory() -> PathBuf {
    dirs::download_dir()
        .unwrap_or_else(AppConfig::config_dir)
        .join("ClipShare")
        .join("快传")
}

pub(super) fn receive_directory(config: &AppConfig) -> PathBuf {
    config
        .quick_receive_directory
        .clone()
        .unwrap_or_else(default_directory)
}

#[command]
pub(crate) fn get_quick_preferences() -> QuickPreferences {
    AppConfig::load().into()
}

#[command]
pub(crate) async fn set_quick_receive_directory(
    path: Option<PathBuf>,
) -> Result<QuickPreferences, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(directory) = path.as_ref() {
            if !directory.is_absolute() || !directory.is_dir() {
                return Err("请选择一个已存在的绝对目录。".into());
            }
            tempfile::NamedTempFile::new_in(directory)
                .map_err(|error| format!("接收目录不可写。{error}"))?;
        }
        AppConfig::update(|config| {
            config.quick_receive_directory = path;
            Ok(())
        })
        .map(Into::into)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[command]
pub(crate) async fn set_quick_favorite(
    target: SendTarget,
    name: Option<String>,
) -> Result<QuickPreferences, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let target = target.normalized()?;
        let name = name.map(|name| name.trim().to_owned());
        let config = AppConfig::update(|config| {
            let favorites = &mut config.quick_favorites;
            if let Some(name) = name {
                if name.is_empty()
                    || name.chars().count() > 48
                    || name.chars().any(char::is_control)
                {
                    return Err("请输入 1–48 个字符的设备名称。".into());
                }
                if let Some(entry) = favorites.iter_mut().find(|entry| entry.target == target) {
                    entry.name = name;
                } else {
                    if favorites.len() >= MAX_SEND_TARGETS {
                        return Err(format!("最多保存 {MAX_SEND_TARGETS} 台常用设备。"));
                    }
                    favorites.push(SavedTarget {
                        target,
                        name,
                        paired: false,
                    });
                }
            } else {
                favorites.retain(|entry| entry.target != target);
            }
            Ok(())
        })?;
        let preferences = QuickPreferences::from(config);
        #[cfg(windows)]
        let preferences = QuickPreferences {
            menu_error: crate::explorer_send::refresh_favorites()
                .err()
                .map(|error| format!("常用设备已保存，右键菜单更新失败。{error}")),
            ..preferences
        };
        Ok(preferences)
    })
    .await
    .map_err(|error| error.to_string())?
}
