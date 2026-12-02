//! Windows LocalSystem Service (`RemoteConnectSvc`) for Lock Screen (`Winlogon`),
//! PIN/Password login, and UAC secure desktop control (same architecture as RustDesk/AnyDesk).

use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{
    DuplicateTokenEx, SecurityIdentification, SetTokenInformation, TokenPrimary, TokenSessionId,
    TOKEN_ALL_ACCESS,
};
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::Win32::System::Services::{
    RegisterServiceCtrlHandlerW, SetServiceStatus, StartServiceCtrlDispatcherW,
    SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP,
    SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOPPED,
    SERVICE_STOP_PENDING, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
};
use windows::Win32::System::Threading::{
    CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, OpenProcessToken,
    TerminateProcess, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

pub const SERVICE_NAME: &str = "RemoteConnectSvc";
const STILL_ACTIVE: u32 = 259;

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static mut SERVICE_STATUS_HDL: SERVICE_STATUS_HANDLE = SERVICE_STATUS_HANDLE(std::ptr::null_mut());
static CONFIG_DIR_FOR_SVC: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Returns `true` if `RemoteConnectSvc` is currently running.
pub fn is_service_running() -> bool {
    let Ok(out) = std::process::Command::new("sc.exe")
        .args(["query", SERVICE_NAME])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
    else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    text.contains("RUNNING")
}

/// Returns `true` if `RemoteConnectSvc` is registered in Windows Service Control Manager.
pub fn is_service_installed() -> bool {
    let Ok(out) = std::process::Command::new("sc.exe")
        .args(["query", SERVICE_NAME])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
    else {
        return false;
    };
    out.status.success()
}

/// Elevate via UAC (`runas`) to run our own executable with `--install-service --config-dir <dir>`
/// (avoids PowerShell quoting pitfalls completely!).
pub fn install_service_elevated(config_dir: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {}", e))?;
    let args = format!("--install-service --config-dir \"{}\"", config_dir.display());
    run_self_elevated(&exe, &args)
}

/// Elevate via UAC (`runas`) to run our own executable with `--uninstall-service`.
pub fn uninstall_service_elevated() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {}", e))?;
    run_self_elevated(&exe, "--uninstall-service")
}

/// Elevate via UAC (`runas`) to run the downloaded update binary with `--apply-update`,
/// which stops `RemoteConnectSvc`, replaces the exe cleanly, restarts the service, and launches GUI.
pub fn apply_update_elevated(temp_exe: &Path, target_exe: &Path, background: bool) -> Result<(), String> {
    let mut args = format!(
        "--apply-update \"{}\" \"{}\"",
        temp_exe.display(),
        target_exe.display()
    );
    if background {
        args.push_str(" --background");
    }
    run_self_elevated(temp_exe, &args)
}

/// Executed inside the elevated `--apply-update <temp> <target>` process.
pub fn perform_apply_update(temp_exe: &str, target_exe: &str, background: bool) {
    let svc_was_installed = is_service_installed();
    if svc_was_installed {
        let _ = std::process::Command::new("sc.exe")
            .args(["stop", SERVICE_NAME])
            .creation_flags(CREATE_NO_WINDOW.0)
            .status();
        // Wait up to 6 seconds until RemoteConnectSvc actually reaches STOPPED
        for _ in 0..30 {
            if !is_service_running() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        std::thread::sleep(Duration::from_millis(300));
    }

    let temp_path = Path::new(temp_exe);
    let target_path = Path::new(target_exe);

    // Move old exe aside if still held briefly, then copy new binary into place
    for _ in 0..10 {
        if std::fs::copy(temp_path, target_path).is_ok() {
            break;
        }
        let backup = target_path.with_extension(format!("exe.old.{}", std::process::id()));
        let _ = std::fs::rename(target_path, &backup);
        if std::fs::copy(temp_path, target_path).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(400));
    }

    // Refresh Windows Firewall rule for the updated binary and ensure RemoteConnectSvc
    // points to `target_path` before restarting it.
    ensure_firewall_rule(target_path);
    if svc_was_installed {
        let cfg_dir = crate::config_dir_path();
        let bin_path = format!(
            "\"{}\" --service --config-dir \"{}\"",
            target_path.display(),
            cfg_dir.display()
        );
        let _ = std::process::Command::new("sc.exe")
            .args(["config", SERVICE_NAME, "binPath=", &bin_path])
            .creation_flags(CREATE_NO_WINDOW.0)
            .status();
        let _ = std::process::Command::new("sc.exe")
            .args(["start", SERVICE_NAME])
            .creation_flags(CREATE_NO_WINDOW.0)
            .status();
    }

    let mut cmd = std::process::Command::new(target_path);
    if background {
        cmd.arg("--background");
    }
    let _ = cmd.spawn();
}

fn ensure_firewall_rule(exe: &Path) {
    let exe_str = exe.to_string_lossy().to_string();
    let _ = std::process::Command::new("netsh")
        .args([
            "advfirewall",
            "firewall",
            "delete",
            "rule",
            "name=RemoteConnect P2P",
        ])
        .creation_flags(CREATE_NO_WINDOW.0)
        .status();
    let _ = std::process::Command::new("netsh")
        .args([
            "advfirewall",
            "firewall",
            "add",
            "rule",
            "name=RemoteConnect P2P",
            "dir=in",
            "action=allow",
            &format!("program={}", exe_str),
            "enable=yes",
            "profile=any",
        ])
        .creation_flags(CREATE_NO_WINDOW.0)
        .status();
}

/// Executed directly inside the elevated `--install-service` child process (zero shell escaping!).
pub fn perform_install_service(config_dir: &str) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    ensure_firewall_rule(&exe);
    let _ = std::process::Command::new("sc.exe")
        .args(["stop", SERVICE_NAME])
        .creation_flags(CREATE_NO_WINDOW.0)
        .status();
    std::thread::sleep(Duration::from_millis(500));
    let _ = std::process::Command::new("sc.exe")
        .args(["delete", SERVICE_NAME])
        .creation_flags(CREATE_NO_WINDOW.0)
        .status();
    std::thread::sleep(Duration::from_millis(400));

    let bin_path = format!("\"{}\" --service --config-dir \"{}\"", exe.display(), config_dir);
    let _ = std::process::Command::new("sc.exe")
        .args([
            "create",
            SERVICE_NAME,
            "binPath=",
            &bin_path,
            "start=",
            "auto",
            "obj=",
            "LocalSystem",
            "DisplayName=",
            "RemoteConnect System Service",
        ])
        .creation_flags(CREATE_NO_WINDOW.0)
        .status();

    let _ = std::process::Command::new("sc.exe")
        .args([
            "failure",
            SERVICE_NAME,
            "reset=",
            "86400",
            "actions=",
            "restart/5000/restart/5000/restart/5000",
        ])
        .creation_flags(CREATE_NO_WINDOW.0)
        .status();

    let _ = std::process::Command::new("sc.exe")
        .args(["start", SERVICE_NAME])
        .creation_flags(CREATE_NO_WINDOW.0)
        .status();
}

/// Executed directly inside the elevated `--uninstall-service` child process.
pub fn perform_uninstall_service() {
    let _ = std::process::Command::new("sc.exe")
        .args(["stop", SERVICE_NAME])
        .creation_flags(CREATE_NO_WINDOW.0)
        .status();
    std::thread::sleep(Duration::from_millis(500));
    let _ = std::process::Command::new("sc.exe")
        .args(["delete", SERVICE_NAME])
        .creation_flags(CREATE_NO_WINDOW.0)
        .status();
}

fn run_self_elevated(exe: &Path, args: &str) -> Result<(), String> {
    let verb = to_wide("runas");
    let file = to_wide(&exe.to_string_lossy());
    let params = to_wide(args);
    unsafe {
        let res = ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR(params.as_ptr()),
            None,
            SW_HIDE,
        );
        if (res.0 as isize) <= 32 {
            return Err("Permiso de Administrador cancelado o denegado".into());
        }
    }
    Ok(())
}

/// Entry point when launched by Windows SCM with `--service --config-dir <dir>`.
pub fn run_service_dispatcher(config_dir: String) {
    let _ = CONFIG_DIR_FOR_SVC.set(config_dir);
    let mut name = to_wide(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(name.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR::null(),
            lpServiceProc: None,
        },
    ];
    unsafe {
        let _ = StartServiceCtrlDispatcherW(table.as_ptr());
    }
}

unsafe fn report_status(state: u32) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: windows::Win32::System::Services::SERVICE_STATUS_CURRENT_STATE(state),
        dwControlsAccepted: if state == SERVICE_RUNNING.0 {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 3000,
    };
    let _ = SetServiceStatus(SERVICE_STATUS_HDL, &status);
}

unsafe extern "system" fn service_ctrl_handler(ctrl: u32) {
    if ctrl == SERVICE_CONTROL_STOP || ctrl == SERVICE_CONTROL_SHUTDOWN {
        STOP_REQUESTED.store(true, Ordering::SeqCst);
        report_status(SERVICE_STOP_PENDING.0);
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    let name = to_wide(SERVICE_NAME);
    if let Ok(hdl) = RegisterServiceCtrlHandlerW(PCWSTR(name.as_ptr()), Some(service_ctrl_handler))
    {
        SERVICE_STATUS_HDL = hdl;
    } else {
        return;
    }

    report_status(SERVICE_START_PENDING.0);
    report_status(SERVICE_RUNNING.0);

    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => {
            report_status(SERVICE_STOPPED.0);
            return;
        }
    };
    let cfg_dir = CONFIG_DIR_FOR_SVC
        .get()
        .cloned()
        .unwrap_or_else(|| ".".into());

    let mut active_child: Option<(HANDLE, u32)> = None;

    while !STOP_REQUESTED.load(Ordering::SeqCst) {
        let console_sid = WTSGetActiveConsoleSessionId();
        if console_sid != 0xFFFF_FFFF {
            let needs_spawn = match active_child {
                None => true,
                Some((h_proc, child_sid)) => {
                    let mut exit_code = 0u32;
                    let alive =
                        GetExitCodeProcess(h_proc, &mut exit_code).is_ok() && exit_code == STILL_ACTIVE;
                    if !alive || child_sid != console_sid {
                        if alive {
                            let _ = TerminateProcess(h_proc, 0);
                        }
                        let _ = CloseHandle(h_proc);
                        active_child = None;
                        true
                    } else {
                        false
                    }
                }
            };

            if needs_spawn {
                if let Some(h_proc) = spawn_system_agent_in_session(&exe, &cfg_dir, console_sid) {
                    active_child = Some((h_proc, console_sid));
                }
            }
        }
        // Check STOP_REQUESTED every 100ms so `sc.exe stop RemoteConnectSvc` finishes in <200ms!
        for _ in 0..20 {
            if STOP_REQUESTED.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    if let Some((h_proc, _)) = active_child {
        let _ = TerminateProcess(h_proc, 0);
        let _ = CloseHandle(h_proc);
    }
    report_status(SERVICE_STOPPED.0);
}

unsafe fn spawn_system_agent_in_session(
    exe: &Path,
    config_dir: &str,
    session_id: u32,
) -> Option<HANDLE> {
    let mut proc_token = HANDLE::default();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut proc_token).is_err() {
        return None;
    }

    let mut dup_token = HANDLE::default();
    let dup_ok = DuplicateTokenEx(
        proc_token,
        TOKEN_ALL_ACCESS,
        None,
        SecurityIdentification,
        TokenPrimary,
        &mut dup_token,
    )
    .is_ok();
    let _ = CloseHandle(proc_token);
    if !dup_ok {
        return None;
    }

    let sid_val = session_id;
    let set_ok = SetTokenInformation(
        dup_token,
        TokenSessionId,
        &sid_val as *const u32 as *const c_void,
        std::mem::size_of::<u32>() as u32,
    )
    .is_ok();
    if !set_ok {
        let _ = CloseHandle(dup_token);
        return None;
    }

    let mut desktop = to_wide("winsta0\\default");
    let mut cmd_line = to_wide(&format!(
        "\"{}\" --headless-agent --config-dir \"{}\"",
        exe.display(),
        config_dir
    ));

    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR(desktop.as_mut_ptr()),
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();

    let created = CreateProcessAsUserW(
        Some(dup_token),
        None,
        Some(PWSTR(cmd_line.as_mut_ptr())),
        None,
        None,
        false,
        CREATE_NO_WINDOW,
        None,
        None,
        &si,
        &mut pi,
    )
    .is_ok();
    let _ = CloseHandle(dup_token);

    if !created {
        return None;
    }
    let _ = CloseHandle(pi.hThread);
    Some(pi.hProcess)
}
