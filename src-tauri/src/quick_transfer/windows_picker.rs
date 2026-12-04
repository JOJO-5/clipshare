use tauri::{command, WebviewWindow};
use windows::{
    core::{w, HRESULT},
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND},
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED,
        },
        UI::Shell::{
            FileOpenDialog, IFileOpenDialog, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST,
            FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
        },
    },
};

#[command]
pub(crate) async fn pick_quick_paths(
    folders: bool,
    window: WebviewWindow,
) -> Result<Vec<String>, String> {
    pick_paths(folders, false, window).await
}

#[command]
pub(crate) async fn pick_quick_receive_directory(
    window: WebviewWindow,
) -> Result<Option<String>, String> {
    Ok(pick_paths(true, true, window).await?.into_iter().next())
}

async fn pick_paths(
    folders: bool,
    destination: bool,
    window: WebviewWindow,
) -> Result<Vec<String>, String> {
    let owner = window.hwnd().map_err(|error| error.to_string())?.0 as usize;
    let (send, receive) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("clipshare-file-picker".into())
        .spawn(move || {
            let _ = send.send(pick(HWND(owner as _), folders, destination));
        })
        .map_err(|error| error.to_string())?;
    receive
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

fn pick(owner: HWND, folders: bool, destination: bool) -> windows::core::Result<Vec<String>> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    // The dialog and its results are owned by this dedicated STA thread.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let mut options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST;
        if !destination {
            options |= FOS_ALLOWMULTISELECT;
        }
        if folders {
            options |= FOS_PICKFOLDERS;
        }
        dialog.SetOptions(options)?;
        dialog.SetTitle(if destination {
            w!("选择快传接收目录")
        } else if folders {
            w!("选择要快传的文件夹")
        } else {
            w!("选择要快传的文件")
        })?;
        if let Err(error) = dialog.Show(owner) {
            if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                return Ok(Vec::new());
            }
            return Err(error);
        }
        let items = dialog.GetResults()?;
        let mut paths = Vec::new();
        for index in 0..items.GetCount()? {
            let path = items.GetItemAt(index)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let text = path.to_string();
            CoTaskMemFree(Some(path.0.cast()));
            paths.push(text?);
        }
        Ok(paths)
    }
}
