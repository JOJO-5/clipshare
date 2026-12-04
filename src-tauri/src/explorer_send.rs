use std::{io, path::Path};

use tauri::command;
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

const MENU: &str = r"Software\Classes\*\shell\ClipShare.QuickSend";
const DIRECTORY_MENU: &str = r"Software\Classes\Directory\shell\ClipShare.QuickSend";
const FLAG: &str = "--quick-send";

pub(crate) fn selected_file(args: &[String]) -> Option<String> {
    let [_, flag, path] = args else { return None };
    (flag == FLAG && Path::new(path).is_absolute()).then(|| path.clone())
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
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let root = RegKey::predef(HKEY_CURRENT_USER);
    for key in [MENU, DIRECTORY_MENU] {
        configure(&root, key, &exe, enabled).map_err(|error| error.to_string())?;
    }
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
            selected_file(&args(&["clipshare", FLAG, file])).as_deref(),
            Some(file)
        );
        assert_eq!(selected_file(&args(&["clipshare", "--minimized"])), None);
        assert_eq!(
            selected_file(&args(&["clipshare", FLAG, "relative.txt"])),
            None
        );
        assert_eq!(selected_file(&args(&["clipshare", FLAG, file, file])), None);
        assert_eq!(
            explorer_command(Path::new(r"C:\Program Files\ClipShare\clipshare.exe")),
            r#""C:\Program Files\ClipShare\clipshare.exe" --quick-send "%1""#
        );
    }
}
