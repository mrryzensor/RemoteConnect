use std::fs;
use std::path::Path;

#[cfg(not(target_os = "windows"))]
use arboard::Clipboard;
use remoteconnect_protocol::ClipboardFileInfo;

#[cfg(target_os = "windows")]
pub fn get_clipboard_text() -> Option<String> {
    let _ = crate::win_gdi::sync_thread_to_input_desktop();
    use clipboard_win::{formats, get_clipboard};
    get_clipboard(formats::Unicode).ok()
}

#[cfg(not(target_os = "windows"))]
pub fn get_clipboard_text() -> Option<String> {
    let mut cb = Clipboard::new().ok()?;
    cb.get_text().ok()
}

#[cfg(target_os = "windows")]
pub fn set_clipboard_text(text: &str) -> bool {
    let _ = crate::win_gdi::sync_thread_to_input_desktop();
    use clipboard_win::{formats, set_clipboard};
    set_clipboard(formats::Unicode, text).is_ok()
}

#[cfg(not(target_os = "windows"))]
pub fn set_clipboard_text(text: &str) -> bool {
    if let Ok(mut cb) = Clipboard::new() {
        cb.set_text(text.to_string()).is_ok()
    } else {
        false
    }
}

/// Read raw file/folder paths currently copied on the OS clipboard (Ctrl+C in Windows Explorer).
/// Uses `Clipboard::new_attempts(25)` so transient clipboard locks (e.g. from Explorer or WebView2)
/// never cause a false-empty read.
#[cfg(target_os = "windows")]
pub fn get_clipboard_file_paths() -> Vec<String> {
    let _ = crate::win_gdi::sync_thread_to_input_desktop();
    use clipboard_win::{raw, Clipboard};

    let Ok(_clip) = Clipboard::new_attempts(25) else {
        return vec![];
    };
    let mut paths = Vec::new();
    if raw::get_file_list(&mut paths).is_ok() {
        paths
    } else {
        vec![]
    }
}

/// Same as `get_clipboard_file_paths` but for normal desktop GUI threads (skips `SetThreadDesktop`).
#[cfg(target_os = "windows")]
pub fn get_local_desktop_clipboard_paths() -> Vec<String> {
    use clipboard_win::{raw, Clipboard};

    let Ok(_clip) = Clipboard::new_attempts(25) else {
        return vec![];
    };
    let mut paths = Vec::new();
    if raw::get_file_list(&mut paths).is_ok() {
        paths
    } else {
        vec![]
    }
}

#[cfg(not(target_os = "windows"))]
pub fn get_local_desktop_clipboard_paths() -> Vec<String> {
    vec![]
}

#[cfg(not(target_os = "windows"))]
pub fn get_clipboard_file_paths() -> Vec<String> {
    vec![]
}

/// Read file and folder entries currently copied on the OS clipboard (Ctrl+C in Windows Explorer).
#[cfg(target_os = "windows")]
pub fn get_clipboard_files() -> Vec<ClipboardFileInfo> {
    let paths = get_clipboard_file_paths();

    paths
        .into_iter()
        .filter_map(|p| {
            let path = Path::new(&p);
            let meta = fs::metadata(path).ok()?;
            let is_dir = meta.is_dir();
            let name = path.file_name()?.to_string_lossy().to_string();
            Some(ClipboardFileInfo {
                name,
                path: p,
                size: if is_dir { 0 } else { meta.len() },
                is_dir,
            })
        })
        .collect()
}

#[cfg(not(target_os = "windows"))]
pub fn get_clipboard_files() -> Vec<ClipboardFileInfo> {
    vec![]
}

/// Place one or more file paths onto the Windows clipboard (CF_HDROP) so Ctrl+V pastes them anywhere!
#[cfg(target_os = "windows")]
pub fn set_clipboard_files(paths: &[String]) -> bool {
    let _ = crate::win_gdi::sync_thread_to_input_desktop();
    use clipboard_win::{raw, Clipboard};
    if paths.is_empty() {
        return false;
    }
    let Ok(_clip) = Clipboard::new_attempts(10) else {
        return false;
    };
    raw::set_file_list(paths).is_ok()
}

#[cfg(not(target_os = "windows"))]
pub fn set_clipboard_files(_paths: &[String]) -> bool {
    false
}
