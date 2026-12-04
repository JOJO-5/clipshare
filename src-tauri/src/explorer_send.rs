use std::{io, path::Path, sync::Mutex};

use tauri::command;
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

use crate::config::{AppConfig, SavedTarget};

const MENU: &str = r"Software\Classes\*\shell\ClipShare.QuickSend";
const DIRECTORY_MENU: &str = r"Software\Classes\Directory\shell\ClipShare.QuickSend";
const FLAG: &str = "--quick-send";
const TO: &str = "--to";
const FAVORITES_SUFFIX: &str = ".Favorites";
static MENU_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct QuickLaunch {
    pub(crate) path: String,
    pub(crate) destination: Option<String>,
}

pub(crate) fn selected_file(args: &[String]) -> Option<QuickLaunch> {
    let (path, destination) = match args {
        [_, flag, path] if flag == FLAG => (path, None),
        [_, flag, path, to, destination] if flag == FLAG && to == TO => {
            (path, Some(destination.clone()))
        }
        _ => return None,
    };
    Path::new(path).is_absolute().then(|| QuickLaunch {
        path: path.clone(),
        destination,
    })
}

fn explorer_command(exe: &Path) -> String {
    format!("\"{}\" {FLAG} \"%1\"", exe.display())
}

fn registered(root: &RegKey, key: &str, command: &str) -> io::Result<bool> {
    let result = root
        .open_subkey(format!(r"{key}\command"))
        .and_then(|subkey| subkey.get_value::<String, _>(""));
    match result {
        Ok(current) => Ok(current == command),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn configure(root: &RegKey, key: &str, exe: &Path, enabled: bool) -> io::Result<()> {
    let command = explorer_command(exe);
    if enabled {
        let (verb, _) = root.create_subkey(key)?;
        verb.set_value("", &"使用 ClipShare 快传")?;
        verb.set_value("Icon", &exe.display().to_string())?;
        verb.set_value("MultiSelectModel", &"Single")?;
        let (subkey, _) = verb.create_subkey("command")?;
        subkey.set_value("", &command)?;
    } else if registered(root, key, &command)? {
        root.delete_subkey_all(key)?;
    }
    Ok(())
}

fn configure_favorites(
    root: &RegKey,
    key: &str,
    exe: &Path,
    favorites: &[SavedTarget],
) -> io::Result<()> {
    let owner = exe.display().to_string();
    if favorites.is_empty() {
        match root.open_subkey(key) {
            Ok(menu)
                if menu.get_value::<String, _>("ClipShareOwner").ok().as_ref() == Some(&owner) =>
            {
                root.delete_subkey_all(key)?;
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        return Ok(());
    }

    let (menu, _) = root.create_subkey(key)?;
    menu.set_value("ClipShareOwner", &owner)?;
    menu.set_value("MUIVerb", &"ClipShare 发送到常用设备")?;
    menu.set_value("Icon", &owner)?;
    menu.set_value("MultiSelectModel", &"Single")?;
    let (verbs, _) = menu.create_subkey(r"ExtendedSubCommandsKey\Shell")?;
    for (index, favorite) in favorites.iter().enumerate() {
        let (verb, _) = verbs.create_subkey(format!("device{index:02}"))?;
        verb.set_value("MUIVerb", &favorite.name.replace('&', "&&"))?;
        verb.set_value("MultiSelectModel", &"Single")?;
        let (command, _) = verb.create_subkey("command")?;
        let line = format!("{} {TO} \"{}\"", explorer_command(exe), favorite.target);
        command.set_value("", &line)?;
    }
    let stale = verbs.enum_keys().collect::<io::Result<Vec<_>>>()?;
    for key in stale {
        if key
            .strip_prefix("device")
            .and_then(|suffix| suffix.parse::<usize>().ok())
            .is_some_and(|index| index >= favorites.len())
        {
            verbs.delete_subkey_all(key)?;
        }
    }
    Ok(())
}

fn refresh_for(root: &RegKey, exe: &Path) -> io::Result<()> {
    let favorites = AppConfig::load().quick_favorites;
    let command = explorer_command(exe);
    for key in [MENU, DIRECTORY_MENU] {
        let items = if registered(root, key, &command)? {
            favorites.as_slice()
        } else {
            &[]
        };
        configure_favorites(root, &format!("{key}{FAVORITES_SUFFIX}"), exe, items)?;
    }
    Ok(())
}

pub(crate) fn refresh_favorites() -> Result<(), String> {
    let _guard = MENU_LOCK.lock().unwrap();
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    refresh_for(&RegKey::predef(HKEY_CURRENT_USER), &exe).map_err(|error| error.to_string())
}

#[command]
pub(crate) fn get_explorer_quick_send() -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let root = RegKey::predef(HKEY_CURRENT_USER);
    let command = explorer_command(&exe);
    [MENU, DIRECTORY_MENU]
        .iter()
        .try_fold(true, |enabled, key| {
            registered(&root, key, &command).map(|registered| enabled && registered)
        })
        .map_err(|error| error.to_string())
}

#[command]
pub(crate) fn set_explorer_quick_send(enabled: bool) -> Result<bool, String> {
    let _guard = MENU_LOCK.lock().unwrap();
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let root = RegKey::predef(HKEY_CURRENT_USER);
    for key in [MENU, DIRECTORY_MENU] {
        configure(&root, key, &exe, enabled).map_err(|error| error.to_string())?;
    }
    refresh_for(&root, &exe).map_err(|error| error.to_string())?;
    get_explorer_quick_send()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_registration_is_reversible_and_only_removes_its_own_command() {
        let root = RegKey::predef(HKEY_CURRENT_USER);
        let key = format!(r"Software\ClipShare.QuickSend.Test.{}", std::process::id());
        struct Cleanup<'a>(&'a RegKey, &'a str);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = self.0.delete_subkey_all(self.1);
            }
        }
        assert_eq!(
            root.open_subkey(&key).err().unwrap().kind(),
            io::ErrorKind::NotFound
        );
        let _cleanup = Cleanup(&root, &key);
        let app = Path::new(r"C:\Program Files\ClipShare\clipshare.exe");
        let other_app = Path::new(r"C:\Other ClipShare\clipshare.exe");
        configure(&root, &key, app, true).unwrap();
        assert!(registered(&root, &key, &explorer_command(app)).unwrap());
        let verb = root.open_subkey(&key).unwrap();
        assert_eq!(
            verb.get_value::<String, _>("MultiSelectModel").unwrap(),
            "Single"
        );

        configure(&root, &key, other_app, false).unwrap();
        assert!(registered(&root, &key, &explorer_command(app)).unwrap());
        configure(&root, &key, app, false).unwrap();
        assert!(!registered(&root, &key, &explorer_command(app)).unwrap());
    }

    #[test]
    fn shell_argument_keeps_a_single_unicode_path_and_ignores_other_launches() {
        let args = |args: &[&str]| args.iter().map(ToString::to_string).collect::<Vec<_>>();
        let file = r"D:\部门报告\年 度总结.xlsx";
        assert_eq!(
            selected_file(&args(&["clipshare", FLAG, file])),
            Some(QuickLaunch {
                path: file.into(),
                destination: None
            })
        );
        assert_eq!(selected_file(&args(&["clipshare", "--minimized"])), None);
        assert_eq!(
            selected_file(&args(&["clipshare", FLAG, "relative.txt"])),
            None
        );
        assert_eq!(selected_file(&args(&["clipshare", FLAG, file, file])), None);
        assert_eq!(
            selected_file(&args(&["clipshare", FLAG, file, TO, "192.168.1.9:9528"])),
            Some(QuickLaunch {
                path: file.into(),
                destination: Some("192.168.1.9:9528".into())
            })
        );
        assert_eq!(
            explorer_command(Path::new(r"C:\Program Files\ClipShare\clipshare.exe")),
            r#""C:\Program Files\ClipShare\clipshare.exe" --quick-send "%1""#
        );
    }

    #[test]
    fn favorite_verbs_pass_the_saved_endpoint_and_remove_stale_entries() {
        let root = RegKey::predef(HKEY_CURRENT_USER);
        let key = format!(
            r"Software\ClipShare.QuickTargets.Test.{}",
            std::process::id()
        );
        struct Cleanup<'a>(&'a RegKey, &'a str);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = self.0.delete_subkey_all(self.1);
            }
        }
        let _cleanup = Cleanup(&root, &key);
        let app = Path::new(r"C:\Program Files\ClipShare\clipshare.exe");
        let favorites = ["192.168.1.4", "192.168.1.7"].map(|ip| SavedTarget {
            target: crate::config::SendTarget {
                ip: ip.into(),
                port: 9528,
            },
            name: "Office & Lab".into(),
            paired: false,
        });
        configure_favorites(&root, &key, app, &favorites).unwrap();
        let menu = format!(r"{key}\ExtendedSubCommandsKey\Shell");
        let first = root.open_subkey(format!(r"{menu}\device00")).unwrap();
        assert_eq!(
            first.get_value::<String, _>("MUIVerb").unwrap(),
            "Office && Lab"
        );
        assert_eq!(
            first
                .open_subkey("command")
                .unwrap()
                .get_value::<String, _>("")
                .unwrap(),
            r#""C:\Program Files\ClipShare\clipshare.exe" --quick-send "%1" --to "192.168.1.4:9528""#
        );
        configure_favorites(&root, &key, app, &favorites[1..]).unwrap();
        assert!(root.open_subkey(format!(r"{menu}\device01")).is_err());
        configure_favorites(&root, &key, app, &[]).unwrap();
        assert_eq!(
            root.open_subkey(&key).err().unwrap().kind(),
            io::ErrorKind::NotFound
        );
    }
}
