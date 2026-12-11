//! Clipboard operations in the signed-in user's session when the agent runs as SYSTEM.
//! An inherited pair of anonymous pipes carries the request and response; no listener
//! or clipboard data is exposed on the network or written to a shared temporary file.
#![cfg(target_os = "windows")]

use std::io::{Read, Write};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde::{Deserialize, Serialize};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, WAIT_OBJECT_0,
};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::RemoteDesktop::{WTSGetActiveConsoleSessionId, WTSQueryUserToken};
use windows::Win32::System::Threading::{
    CreateProcessAsUserW, TerminateProcess, WaitForSingleObject, CREATE_NO_WINDOW,
    PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW,
};

const MAX_MESSAGE: u64 = 26 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub struct ClipboardSnapshot {
    pub paths: Vec<String>,
    pub text: Option<String>,
    pub bitmap_b64: Option<String>,
}

#[derive(Serialize, Deserialize)]
enum Request {
    Snapshot { allow_files: bool },
    SetFiles(Vec<String>),
    SetText(String),
    SetBitmap(String),
}

#[derive(Serialize, Deserialize)]
enum Response {
    Snapshot(ClipboardSnapshot),
    Written(bool),
}

fn pipe() -> Option<(OwnedHandle, OwnedHandle)> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: true.into(),
    };
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    unsafe {
        CreatePipe(&mut read, &mut write, Some(&attributes), 0).ok()?;
        Some((
            OwnedHandle::from_raw_handle(read.0),
            OwnedHandle::from_raw_handle(write.0),
        ))
    }
}

fn exchange(request: Request) -> Option<Response> {
    use std::os::windows::io::AsRawHandle;
    let session = unsafe { WTSGetActiveConsoleSessionId() };
    if session == u32::MAX {
        return None;
    }
    let mut token = HANDLE::default();
    if unsafe { WTSQueryUserToken(session, &mut token) }.is_err() {
        return None;
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token.0) };
    let (child_in, parent_in) = pipe()?;
    let (parent_out, child_out) = pipe()?;
    unsafe {
        SetHandleInformation(
            HANDLE(parent_in.as_raw_handle()),
            HANDLE_FLAG_INHERIT.0,
            Default::default(),
        )
        .ok()?;
        SetHandleInformation(
            HANDLE(parent_out.as_raw_handle()),
            HANDLE_FLAG_INHERIT.0,
            Default::default(),
        )
        .ok()?;
    }
    let exe = std::env::current_exe().ok()?;
    let mut command: Vec<u16> = format!("\"{}\" --clipboard-helper", exe.display())
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut desktop: Vec<u16> = "winsta0\\default".encode_utf16().chain(Some(0)).collect();
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR(desktop.as_mut_ptr()),
        dwFlags: STARTF_USESTDHANDLES,
        hStdInput: HANDLE(child_in.as_raw_handle()),
        hStdOutput: HANDLE(child_out.as_raw_handle()),
        hStdError: HANDLE::default(),
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    let started = unsafe {
        CreateProcessAsUserW(
            Some(HANDLE(token.as_raw_handle())),
            PCWSTR::null(),
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            true,
            CREATE_NO_WINDOW,
            None,
            PCWSTR::null(),
            &startup,
            &mut process,
        )
    };
    if started.is_err() {
        return None;
    }
    unsafe {
        let _ = CloseHandle(process.hThread);
    }
    drop(child_in);
    drop(child_out);
    let reader = std::thread::spawn(move || {
        let mut output = Vec::new();
        let mut file = std::fs::File::from(parent_out);
        Read::by_ref(&mut file)
            .take(MAX_MESSAGE)
            .read_to_end(&mut output)
            .ok()?;
        serde_json::from_slice::<Response>(&output).ok()
    });
    let mut input = std::fs::File::from(parent_in);
    let sent = serde_json::to_writer(&mut input, &request).is_ok();
    drop(input);
    let done = unsafe {
        WaitForSingleObject(process.hProcess, Duration::from_secs(15).as_millis() as u32)
    } == WAIT_OBJECT_0;
    if !done {
        unsafe {
            let _ = TerminateProcess(process.hProcess, 1);
        }
    }
    unsafe {
        let _ = CloseHandle(process.hProcess);
    }
    let response = reader.join().ok().flatten();
    if sent && done {
        response
    } else {
        None
    }
}

pub fn snapshot(allow_files: bool) -> Option<ClipboardSnapshot> {
    match exchange(Request::Snapshot { allow_files })? {
        Response::Snapshot(snapshot) => Some(snapshot),
        _ => None,
    }
}

pub fn set_files(paths: &[String]) -> Option<bool> {
    match exchange(Request::SetFiles(paths.to_vec()))? {
        Response::Written(ok) => Some(ok),
        _ => None,
    }
}
pub fn set_text(text: &str) -> Option<bool> {
    match exchange(Request::SetText(text.to_owned()))? {
        Response::Written(ok) => Some(ok),
        _ => None,
    }
}
pub fn set_bitmap(bytes: &[u8]) -> Option<bool> {
    match exchange(Request::SetBitmap(B64.encode(bytes)))? {
        Response::Written(ok) => Some(ok),
        _ => None,
    }
}

/// Called before GUI/service initialization by the unprivileged helper process.
pub fn run_helper() {
    let mut input = Vec::new();
    if std::io::stdin()
        .take(MAX_MESSAGE)
        .read_to_end(&mut input)
        .is_err()
    {
        return;
    }
    let Ok(request) = serde_json::from_slice::<Request>(&input) else {
        return;
    };
    let response = match request {
        Request::Snapshot { allow_files } => {
            let paths = if allow_files {
                crate::clipboard::get_local_desktop_clipboard_paths()
            } else {
                Vec::new()
            };
            let bitmap = if allow_files && paths.is_empty() {
                crate::clipboard::get_local_desktop_clipboard_bitmap()
            } else {
                None
            };
            let text = if paths.is_empty() && bitmap.is_none() {
                clipboard_win::get_clipboard::<String, _>(clipboard_win::formats::Unicode).ok()
            } else {
                None
            };
            Response::Snapshot(ClipboardSnapshot {
                paths,
                text,
                bitmap_b64: bitmap.map(|b| B64.encode(b)),
            })
        }
        Request::SetFiles(paths) => {
            Response::Written(crate::clipboard::set_local_desktop_clipboard_files(&paths))
        }
        Request::SetText(text) => {
            Response::Written(clipboard_win::set_clipboard_string(&text).is_ok())
        }
        Request::SetBitmap(data) => Response::Written(
            B64.decode(data)
                .ok()
                .map(|b| crate::clipboard::set_local_desktop_clipboard_bitmap(&b))
                .unwrap_or(false),
        ),
    };
    let _ = serde_json::to_writer(std::io::stdout(), &response);
    let _ = std::io::stdout().flush();
}
