//! What opening an item in a File Explorer window does.
//!
//! The shell is asked, not the window: a row shows "setup" for `setup.exe`, and its type
//! in the system's language.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use ::windows::core::{w, Interface, HSTRING, PCWSTR, VARIANT};
use ::windows::Win32::Foundation::HWND;
use ::windows::Win32::System::Com::{CoCreateInstance, IServiceProvider, CLSCTX_ALL};
use ::windows::Win32::System::SystemServices::{
    SFGAO_FILESYSTEM, SFGAO_FOLDER, SFGAO_LINK, SFGAO_STREAM,
};
use ::windows::Win32::UI::Shell::{
    AssocIsDangerous, IFolderView2, IShellBrowser, IShellItem, IShellWindows, SID_STopLevelBrowser,
    ShellWindows, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, SVGIO_ALLVIEW,
};
use ::windows::Win32::UI::WindowsAndMessaging::FindWindowExW;

use super::{display_name, handle, on_shell_thread, top_of};
use crate::desktop_control::classify::runs_code;
use crate::desktop_control::{ControlError, Opens};

/// How long the shell may take; what is not found by then cannot be told.
const LOOK_TIME: Duration = Duration::from_secs(2);

/// What opening the item `named` in `window` does, with what is selected there; "" is
/// the selection alone. The most serious of them holds, also among items that show the
/// same name.
pub fn opens(window: HWND, named: &str) -> Opens {
    let (window, named) = (window.0 as isize, named.to_string());
    let (tx, rx) = mpsc::channel();
    // A File Explorer that hangs keeps this thread, never the task.
    std::thread::spawn(move || {
        let told = on_shell_thread(|| {
            // SAFETY: COM calls on a thread that has it.
            unsafe { look(handle(window), &named) }
                .map_err(|e| ControlError::Failed(format!("The folder could not be read: {e}.")))
        });
        let _ = tx.send(told);
    });
    match rx.recv_timeout(LOOK_TIME * 2) {
        Ok(Ok(Some(opens))) => opens,
        _ => Opens::Unknown,
    }
}

/// # Safety
/// As every function below: call on a thread with COM.
unsafe fn look(window: HWND, named: &str) -> ::windows::core::Result<Option<Opens>> {
    let Some(view) = view_of(window)? else {
        return Ok(None);
    };
    let mut all = Vec::new();
    if let Ok(selected) = view.GetSelection(false) {
        for at in 0..selected.GetCount()? {
            all.push(opens_item(&selected.GetItemAt(at)?));
        }
    }
    if named.is_empty() {
        return Ok(all.into_iter().max());
    }
    let mut found = false;
    let started = Instant::now();
    for at in 0..view.ItemCount(SVGIO_ALLVIEW)? {
        if started.elapsed() >= LOOK_TIME {
            return Ok(None);
        }
        let item: IShellItem = view.GetItem(at)?;
        if display_name(&item, SIGDN_NORMALDISPLAY).is_some_and(|name| name == named) {
            all.push(opens_item(&item));
            found = true;
        }
    }
    Ok(all.into_iter().max().filter(|_| found))
}

/// The list `window` shows: that of its tab in front, where it has tabs.
unsafe fn view_of(window: HWND) -> ::windows::core::Result<Option<IFolderView2>> {
    let tab = FindWindowExW(
        window,
        HWND::default(),
        w!("ShellTabWindowClass"),
        PCWSTR::null(),
    )
    .ok()
    .filter(|tab| !tab.0.is_null());
    let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
    for at in 0..windows.Count()? {
        // One that is closing has no browser any more.
        let browser = windows
            .Item(&VARIANT::from(at))
            .and_then(|open| open.cast::<IServiceProvider>())
            .and_then(|open| open.QueryService::<IShellBrowser>(&SID_STopLevelBrowser));
        let Ok(browser) = browser else { continue };
        let Ok(own) = browser.GetWindow() else {
            continue;
        };
        if top_of(own) == window && tab.is_none_or(|tab| tab == own) {
            return browser.QueryActiveShellView()?.cast().map(Some);
        }
    }
    Ok(None)
}

unsafe fn opens_item(item: &IShellItem) -> Opens {
    let asked = SFGAO_FOLDER | SFGAO_STREAM | SFGAO_LINK | SFGAO_FILESYSTEM;
    let Ok(is) = item.GetAttributes(asked) else {
        return Opens::Unknown;
    };
    if is.contains(SFGAO_LINK) {
        return Opens::Program;
    }
    // An archive is a folder and a file, and another app may open it.
    if is.contains(SFGAO_FOLDER) && !is.contains(SFGAO_STREAM) {
        return Opens::Folder;
    }
    match display_name(item, SIGDN_PARENTRELATIVEPARSING) {
        Some(file) if runs_code(&file) || dangerous(&file) => Opens::Program,
        Some(_) if is.contains(SFGAO_FILESYSTEM) => Opens::File,
        _ => Opens::Unknown,
    }
}

/// Whether Windows itself warns of files with this ending.
unsafe fn dangerous(file: &str) -> bool {
    file.rfind('.')
        .is_some_and(|dot| AssocIsDangerous(&HSTRING::from(&file[dot..])).as_bool())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_control::platform::windows::{class_name, visible_windows};
    use ::windows::Win32::Foundation::{LPARAM, WPARAM};
    use ::windows::Win32::System::Com::IBindCtx;
    use ::windows::Win32::UI::Shell::SHCreateItemFromParsingName;
    use ::windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};

    const ITEMS: [(&str, Opens); 6] = [
        ("notes.txt", Opens::File),
        ("setup.exe", Opens::Program),
        ("go.ps1", Opens::Program),
        ("macro.xlsm", Opens::Program),
        ("plain", Opens::File),
        ("Invoices.exe", Opens::Folder),
    ];

    fn a_folder() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("a folder");
        for (name, opens) in ITEMS {
            let at = dir.path().join(name);
            if opens == Opens::Folder {
                std::fs::create_dir(at).expect("a folder in it");
            } else {
                std::fs::write(at, b"x").expect("a file in it");
            }
        }
        dir
    }

    #[test]
    fn a_folder_a_file_and_a_program_are_told_by_the_shell() {
        let dir = a_folder();
        for (name, opens) in ITEMS {
            let path = HSTRING::from(dir.path().join(name).as_os_str());
            let told = on_shell_thread(|| unsafe {
                let item: IShellItem = SHCreateItemFromParsingName(&path, None::<&IBindCtx>)
                    .map_err(|e| ControlError::Failed(e.to_string()))?;
                Ok(opens_item(&item))
            });
            assert_eq!(told, Ok(opens), "{name}");
        }
    }

    /// Closes the window, whatever the test found.
    struct Closing(HWND);

    impl Drop for Closing {
        fn drop(&mut self) {
            let _ = unsafe { PostMessageW(self.0, WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }

    /// A real File Explorer window: its rows are told by the names it shows.
    #[test]
    fn items_of_a_file_explorer_window_are_told_by_name() {
        let _one = crate::screen_context::platform::windows::tests::ONE_WINDOW
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = a_folder();
        let explorers = || {
            visible_windows()
                .into_iter()
                .filter(|hwnd| class_name(*hwnd) == "CabinetWClass")
                .map(|hwnd| hwnd.0 as isize)
                .collect::<Vec<_>>()
        };
        let before = explorers();
        std::process::Command::new("explorer.exe")
            .arg(dir.path())
            .spawn()
            .expect("File Explorer")
            .wait()
            .expect("it opens the window and ends");
        let end = Instant::now() + Duration::from_secs(30);
        let window = loop {
            if let Some(new) = explorers().into_iter().find(|w| !before.contains(w)) {
                break handle(new);
            }
            assert!(Instant::now() < end, "no File Explorer window opened");
            std::thread::sleep(Duration::from_millis(100));
        };
        let _closing = Closing(window);
        // Whether endings are shown is a setting of the system.
        let shown = |name: &str, folder: bool| {
            let bare = name.split('.').next().unwrap_or(name);
            let told = opens(window, name);
            if told == Opens::Unknown && !folder {
                opens(window, bare)
            } else {
                told
            }
        };
        while opens(window, "plain") != Opens::File {
            assert!(Instant::now() < end, "its items were not told");
            std::thread::sleep(Duration::from_millis(100));
        }
        let told: Vec<Opens> = ITEMS
            .iter()
            .map(|(name, opens)| shown(name, *opens == Opens::Folder))
            .collect();
        let gone = opens(window, "not there");
        assert_eq!(told, ITEMS.map(|(_, opens)| opens));
        assert_eq!(gone, Opens::Unknown);
    }
}
