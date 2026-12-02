use std::path::Path;

use tauri::utils::{
    config::{Config, WebviewInstallMode},
    platform::current_exe,
};
use windows::core::{w, HSTRING};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};

const RUNTIME_FOLDER: &str = "webview2-runtime";
const RUNTIME_VERSION: &str = "109.0.1518.78";
const REQUIRED_FILES: &[&str] = &[
    "msedgewebview2.exe",
    "msedge.dll",
    "msedge_elf.dll",
    "icudtl.dat",
    "resources.pak",
    "v8_context_snapshot.bin",
    "EBWebView/x64/EmbeddedBrowserWebView.dll",
];

fn has_runtime_files(runtime: &Path) -> bool {
    REQUIRED_FILES.iter().all(|name| {
        runtime
            .join(name)
            .metadata()
            .is_ok_and(|file| file.is_file() && file.len() > 0)
    })
}

pub fn can_reuse_fixed_runtime() -> bool {
    let Ok(executable) = current_exe() else {
        return false;
    };
    let runtime = executable.with_file_name(RUNTIME_FOLDER);
    has_runtime_files(&runtime)
        && tauri::webview_version()
            .is_ok_and(|version| version.split_whitespace().next() == Some(RUNTIME_VERSION))
}

pub fn check_fixed_runtime(config: &Config) -> Result<(), String> {
    let WebviewInstallMode::FixedRuntime { path } = &config.bundle.windows.webview_install_mode
    else {
        return Ok(());
    };

    let exe = current_exe().map_err(|error| format!("无法定位 ClipShare.exe。\n{error}"))?;
    let runtime = exe.with_file_name(path);
    let loader = runtime.join(r"EBWebView\x64\EmbeddedBrowserWebView.dll");
    if !loader.is_file() {
        return Err(format!(
            "找不到 WebView2 运行时 DLL。\n{}",
            loader.display()
        ));
    }

    std::env::set_var("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER", &runtime);
    tauri::webview_version().map_err(|error| {
        format!(
            "无法读取 WebView2 运行时版本。\n{}\n{error:?}",
            runtime.display()
        )
    })?;
    Ok(())
}

pub fn show_error(error: &str) {
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(error),
            w!("ClipShare Win7"),
            MB_ICONERROR,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::SystemTime};

    #[test]
    fn every_required_runtime_file_must_exist_and_be_nonempty() {
        let suffix = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!("clipshare-win7-probe-{suffix}"));
        fs::create_dir_all(directory.join("EBWebView/x64")).unwrap();
        assert!(!has_runtime_files(&directory));
        for file in REQUIRED_FILES {
            fs::write(directory.join(file), b"fixture").unwrap();
        }
        assert!(has_runtime_files(&directory));
        for file in REQUIRED_FILES {
            let path = directory.join(file);
            fs::write(&path, b"").unwrap();
            assert!(!has_runtime_files(&directory), "{file} was empty");
            fs::remove_file(&path).unwrap();
            assert!(!has_runtime_files(&directory), "{file} was missing");
            fs::write(&path, b"fixture").unwrap();
        }
        fs::remove_dir_all(directory).unwrap();
    }
}
