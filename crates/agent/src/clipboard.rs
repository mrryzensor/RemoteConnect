use std::fs;
use std::path::Path;

#[cfg(not(target_os = "windows"))]
use arboard::Clipboard;
use remoteconnect_protocol::ClipboardFileInfo;

// EmptyClipboard requires a non-null owner window for subsequent SetClipboardData.
// A hidden window belongs to this thread and is destroyed after the data is set.
#[cfg(target_os = "windows")]
fn with_clipboard_owner(write: impl FnOnce() -> bool) -> bool {
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WINDOW_STYLE};
    unsafe {
        let Ok(owner) = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WINDOW_STYLE(0),
            0, 0, 0, 0, None, None, None, None,
        ) else { return false };
        let result = if let Ok(clip) = clipboard_win::Clipboard::new_attempts_for(owner.0, 25) {
            let ok = write();
            drop(clip);
            ok
        } else { false };
        let _ = DestroyWindow(owner);
        result
    }
}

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
    if let Some(ok) = crate::clipboard_bridge::set_text(text) { return ok; }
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
    clipboard_files_from_paths(get_clipboard_file_paths())
}

#[cfg(target_os = "windows")]
pub fn clipboard_files_from_paths(paths: Vec<String>) -> Vec<ClipboardFileInfo> {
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
    if let Some(ok) = crate::clipboard_bridge::set_files(paths) { return ok; }
    set_local_desktop_clipboard_files(paths)
}

#[cfg(target_os = "windows")]
pub fn set_local_desktop_clipboard_files(paths: &[String]) -> bool {
    use clipboard_win::raw;
    if paths.is_empty() {
        return false;
    }
    with_clipboard_owner(|| raw::set_file_list_with(paths, clipboard_win::options::DoClear).is_ok())
}

#[cfg(not(target_os = "windows"))]
pub fn set_local_desktop_clipboard_files(_paths: &[String]) -> bool {
    false
}

#[cfg(not(target_os = "windows"))]
pub fn set_clipboard_files(_paths: &[String]) -> bool {
    false
}

/// Returns the OS clipboard sequence number (increments on every copy event).
/// Returns 0 on non-Windows platforms.
#[cfg(target_os = "windows")]
pub fn get_clipboard_seq_num() -> u32 {
    let _ = crate::win_gdi::sync_thread_to_input_desktop();
    clipboard_win::raw::seq_num().map(|n| n.get()).unwrap_or(0)
}

#[cfg(not(target_os = "windows"))]
pub fn get_clipboard_seq_num() -> u32 {
    0
}

/// Same as `get_clipboard_seq_num` for normal desktop GUI threads (skips `SetThreadDesktop`).
#[cfg(target_os = "windows")]
pub fn get_local_desktop_clipboard_seq() -> u32 {
    clipboard_win::raw::seq_num().map(|n| n.get()).unwrap_or(0)
}

#[cfg(not(target_os = "windows"))]
pub fn get_local_desktop_clipboard_seq() -> u32 {
    0
}

const MAX_CLIPBOARD_BMP_BYTES: usize = 18 * 1024 * 1024;

/// Read a native Windows bitmap image (`CF_BITMAP` / `.bmp` bytes) from the input desktop clipboard.
#[cfg(target_os = "windows")]
pub fn get_clipboard_bitmap() -> Option<Vec<u8>> {
    let _ = crate::win_gdi::sync_thread_to_input_desktop();
    use clipboard_win::{formats, get_clipboard};
    let bytes: Vec<u8> = get_clipboard(formats::Bitmap).ok()?;
    if bytes.is_empty() || bytes.len() > MAX_CLIPBOARD_BMP_BYTES {
        return None;
    }
    Some(bytes)
}

#[cfg(not(target_os = "windows"))]
pub fn get_clipboard_bitmap() -> Option<Vec<u8>> {
    None
}

/// Same as `get_clipboard_bitmap` for normal desktop GUI threads (skips `SetThreadDesktop`).
#[cfg(target_os = "windows")]
pub fn get_local_desktop_clipboard_bitmap() -> Option<Vec<u8>> {
    use clipboard_win::{formats, get_clipboard};
    let bytes: Vec<u8> = get_clipboard(formats::Bitmap).ok()?;
    if bytes.is_empty() || bytes.len() > MAX_CLIPBOARD_BMP_BYTES {
        return None;
    }
    Some(bytes)
}

#[cfg(not(target_os = "windows"))]
pub fn get_local_desktop_clipboard_bitmap() -> Option<Vec<u8>> {
    None
}

/// Place a native Windows bitmap image (`CF_BITMAP` / `.bmp` bytes) onto the input desktop clipboard
/// so Ctrl+V pastes directly into Paint, Word, WhatsApp, Discord, Chrome, Outlook, etc.!
#[cfg(target_os = "windows")]
pub fn set_clipboard_bitmap(bmp_bytes: &[u8]) -> bool {
    if bmp_bytes.is_empty() || bmp_bytes.len() > MAX_CLIPBOARD_BMP_BYTES {
        return false;
    }
    let _ = crate::win_gdi::sync_thread_to_input_desktop();
    if let Some(ok) = crate::clipboard_bridge::set_bitmap(bmp_bytes) { return ok; }
    use clipboard_win::raw;
    with_clipboard_owner(|| raw::set_bitmap_with(bmp_bytes, clipboard_win::options::DoClear).is_ok())
}

#[cfg(not(target_os = "windows"))]
pub fn set_clipboard_bitmap(_bmp_bytes: &[u8]) -> bool {
    false
}

/// Same as `set_clipboard_bitmap` for normal desktop GUI threads (skips `SetThreadDesktop`).
#[cfg(target_os = "windows")]
pub fn set_local_desktop_clipboard_bitmap(bmp_bytes: &[u8]) -> bool {
    if bmp_bytes.is_empty() || bmp_bytes.len() > MAX_CLIPBOARD_BMP_BYTES {
        return false;
    }
    use clipboard_win::raw;
    with_clipboard_owner(|| raw::set_bitmap_with(bmp_bytes, clipboard_win::options::DoClear).is_ok())
}

#[cfg(not(target_os = "windows"))]
pub fn set_local_desktop_clipboard_bitmap(_bmp_bytes: &[u8]) -> bool {
    false
}
