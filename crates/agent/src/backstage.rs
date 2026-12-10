//! Backstage hidden administration toolkit:
//! - Hidden PowerShell / CMD execution (`CREATE_NO_WINDOW`) without interrupting the remote user
//! - Live system telemetry (CPU, RAM, disks, temperature, uptime, MACs, top processes, services)
//! - Process termination & Windows service control
//! - Native Windows SAS (`Ctrl+Alt+Del`) via `sas.dll!SendSAS`
//! - Remote reboot (Normal or Safe Mode with Networking)

use remoteconnect_protocol::{DiskStat, ProcessStat, ServiceStat, SessionMessage};
use tracing::{info, warn};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const MAX_OUTPUT_BYTES: usize = 12 * 1024;

fn truncate_str(mut s: String) -> String {
    if s.len() > MAX_OUTPUT_BYTES {
        let mut end = MAX_OUTPUT_BYTES;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s.push_str("\n... [salida truncada a 12 KB]");
    }
    s
}

/// Execute a hidden shell command (`powershell` or `cmd`) without creating any visible window.
pub fn exec_hidden_shell(shell: &str, command: &str) -> (String, String, i32) {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return (String::new(), "Comando vacío".to_string(), 1);
    }

    #[cfg(windows)]
    let output = {
        let mut cmd = if shell.eq_ignore_ascii_case("cmd") {
            let mut c = std::process::Command::new("cmd.exe");
            c.args(["/C", &format!("chcp 65001 >nul & {}", trimmed)]);
            c
        } else {
            let mut c = std::process::Command::new("powershell.exe");
            let utf8_cmd = format!(
                "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $OutputEncoding = [System.Text.Encoding]::UTF8; {}",
                trimmed
            );
            c.args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                &utf8_cmd,
            ]);
            c
        };
        cmd.creation_flags(CREATE_NO_WINDOW).output()
    };

    #[cfg(not(windows))]
    let output = {
        let _ = shell;
        std::process::Command::new("sh")
            .args(["-c", trimmed])
            .output()
    };

    match output {
        Ok(out) => {
            let stdout = truncate_str(String::from_utf8_lossy(&out.stdout).to_string());
            let stderr = truncate_str(String::from_utf8_lossy(&out.stderr).to_string());
            let code = out.status.code().unwrap_or(-1);
            (stdout, stderr, code)
        }
        Err(e) => (String::new(), format!("Error ejecutando comando: {}", e), -1),
    }
}

/// Collect live system telemetry, MAC addresses (for Wake-on-LAN), disks, top processes, and services.
pub fn collect_sys_info() -> SessionMessage {
    #[cfg(windows)]
    {
        let ps_script = r#"
$ErrorActionPreference = 'SilentlyContinue'
$cpu = (Get-CimInstance Win32_Processor -OperationTimeoutSec 3 | Measure-Object -Property LoadPercentage -Average).Average
if ($null -eq $cpu) { $cpu = 0 }
$os = Get-CimInstance Win32_OperatingSystem -OperationTimeoutSec 3
$totalMb = [math]::Round(($os.TotalVisibleMemorySize) / 1024)
$freeMb = [math]::Round(($os.FreePhysicalMemory) / 1024)
$usedMb = [math]::Max(0, $totalMb - $freeMb)
$uptime = 0
if ($os.LastBootUpTime) { $uptime = [math]::Floor(((Get-Date) - $os.LastBootUpTime).TotalSeconds) }
$temp = $null
try {
  $tz = Get-CimInstance -Namespace root/wmi -ClassName MSAcpi_ThermalZoneTemperature -OperationTimeoutSec 2 | Select-Object -First 1
  if ($tz -and $tz.CurrentTemperature -gt 2732) {
    $temp = [math]::Round(($tz.CurrentTemperature / 10.0) - 273.15, 1)
  }
} catch {}
$macs = @(Get-CimInstance Win32_NetworkAdapterConfiguration -Filter "IPEnabled=True" -OperationTimeoutSec 3 | Where-Object { $_.MACAddress } | Select-Object -ExpandProperty MACAddress -Unique)
$disks = @(Get-CimInstance Win32_LogicalDisk -Filter "DriveType=3" -OperationTimeoutSec 3 | ForEach-Object {
  @{ name = $_.DeviceID; free_gb = [math]::Round($_.FreeSpace / 1GB, 1); total_gb = [math]::Round($_.Size / 1GB, 1) }
})
$procs = @(Get-Process | Sort-Object WorkingSet64 -Descending | Select-Object -First 25 | ForEach-Object {
  @{ pid = [uint32]$_.Id; name = $_.ProcessName; mem_mb = [math]::Round($_.WorkingSet64 / 1MB, 1) }
})
$svcs = @(Get-Service | Sort-Object @{Expression={$_.Status -ne 'Running'}}, DisplayName | Select-Object -First 50 | ForEach-Object {
  @{ name = $_.Name; display_name = $_.DisplayName; status = $_.Status.ToString() }
})
@{
  cpu_percent = [double]$cpu
  ram_used_mb = [uint64]$usedMb
  ram_total_mb = [uint64]$totalMb
  temp_c = $temp
  uptime_secs = [uint64]$uptime
  mac_addresses = $macs
  disks = $disks
  processes = $procs
  services = $svcs
} | ConvertTo-Json -Depth 4 -Compress
"#;

        let (stdout, stderr, code) = exec_hidden_shell("powershell", ps_script);
        if code != 0 && stdout.trim().is_empty() {
            warn!("Backstage sysinfo failed (code {}): {}", code, stderr);
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(stdout.trim()) {
            let cpu_percent = v["cpu_percent"].as_f64().unwrap_or(0.0) as f32;
            let ram_used_mb = v["ram_used_mb"].as_u64().unwrap_or(0);
            let ram_total_mb = v["ram_total_mb"].as_u64().unwrap_or(0);
            let temp_c = v["temp_c"].as_f64().map(|t| t as f32);
            let uptime_secs = v["uptime_secs"].as_u64().unwrap_or(0);
            let mac_addresses = v["mac_addresses"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let disks = v["disks"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .map(|d| DiskStat {
                            name: d["name"].as_str().unwrap_or("?").to_string(),
                            free_gb: d["free_gb"].as_f64().unwrap_or(0.0) as f32,
                            total_gb: d["total_gb"].as_f64().unwrap_or(0.0) as f32,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let processes = v["processes"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .map(|p| ProcessStat {
                            pid: p["pid"].as_u64().unwrap_or(0) as u32,
                            name: p["name"].as_str().unwrap_or("?").to_string(),
                            mem_mb: p["mem_mb"].as_f64().unwrap_or(0.0) as f32,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let services = v["services"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .map(|s| ServiceStat {
                            name: s["name"].as_str().unwrap_or("?").to_string(),
                            display_name: s["display_name"].as_str().unwrap_or("?").to_string(),
                            status: s["status"].as_str().unwrap_or("Unknown").to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default();

            return SessionMessage::BackstageSysInfo {
                cpu_percent,
                ram_used_mb,
                ram_total_mb,
                temp_c,
                uptime_secs,
                mac_addresses,
                disks,
                processes,
                services,
            };
        }
    }

    SessionMessage::BackstageSysInfo {
        cpu_percent: 0.0,
        ram_used_mb: 0,
        ram_total_mb: 0,
        temp_c: None,
        uptime_secs: 0,
        mac_addresses: Vec::new(),
        disks: Vec::new(),
        processes: Vec::new(),
        services: Vec::new(),
    }
}

/// Force-terminate a process by PID.
pub fn kill_process(pid: u32) -> (bool, String) {
    if pid == 0 {
        return (false, "PID inválido".to_string());
    }
    #[cfg(windows)]
    {
        let out = std::process::Command::new("taskkill.exe")
            .args(["/F", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        match out {
            Ok(o) if o.status.success() => (true, format!("Proceso {} terminado.", pid)),
            Ok(o) => (
                false,
                format!(
                    "No se pudo terminar PID {}: {}",
                    pid,
                    String::from_utf8_lossy(&o.stderr).trim()
                ),
            ),
            Err(e) => (false, format!("Error al ejecutar taskkill: {}", e)),
        }
    }
    #[cfg(not(windows))]
    {
        let out = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .output();
        match out {
            Ok(o) if o.status.success() => (true, format!("Proceso {} terminado.", pid)),
            Ok(o) => (
                false,
                String::from_utf8_lossy(&o.stderr).trim().to_string(),
            ),
            Err(e) => (false, e.to_string()),
        }
    }
}

/// Start, stop, or restart a Windows service safely.
pub fn service_action(name: &str, action: &str) -> (bool, String) {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ' '))
    {
        return (false, "Nombre de servicio inválido".to_string());
    }
    #[cfg(windows)]
    {
        let verb = match action {
            "start" => "Start-Service",
            "stop" => "Stop-Service",
            "restart" => "Restart-Service",
            _ => return (false, format!("Acción de servicio desconocida: {}", action)),
        };
        let cmd = if action == "start" {
            format!("{} -Name '{}' -ErrorAction Stop", verb, name)
        } else {
            format!("{} -Name '{}' -Force -ErrorAction Stop", verb, name)
        };
        let (_out, err, code) = exec_hidden_shell("powershell", &cmd);
        if code == 0 {
            (true, format!("Servicio '{}' ({}) ejecutado.", name, action))
        } else {
            (
                false,
                format!("Error en servicio '{}': {}", name, err.trim()),
            )
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (name, action);
        (false, "Servicios Windows solo disponibles en Windows".to_string())
    }
}

/// Send Windows Secure Attention Sequence (`Ctrl+Alt+Del`) via `sas.dll!SendSAS`.
/// Works seamlessly when `RemoteConnectSvc` runs as LocalSystem.
pub fn send_windows_sas() -> (bool, String) {
    #[cfg(windows)]
    {
        use windows::core::{s, w};
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

        // Ensure SoftwareSASGeneration policy allows services & apps (value = 3)
        let _ = std::process::Command::new("reg.exe")
            .args([
                "add",
                r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System",
                "/v",
                "SoftwareSASGeneration",
                "/t",
                "REG_DWORD",
                "/d",
                "3",
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();

        unsafe {
            let Ok(hmod) = LoadLibraryW(w!("sas.dll")) else {
                return (false, "No se pudo cargar sas.dll".to_string());
            };
            let Some(proc_addr) = GetProcAddress(hmod, s!("SendSAS")) else {
                return (false, "No se encontró SendSAS en sas.dll".to_string());
            };
            let send_sas: extern "system" fn(i32) = std::mem::transmute(proc_addr);
            // Microsoft SendSAS(BOOL AsUser):
            // - FALSE (0) ONLY works from a Session 0 service (`--service`).
            // - TRUE  (1) is REQUIRED from interactive Session >= 1 processes (`--headless-agent`
            //   spawned by RemoteConnectSvc via CreateProcessAsUserW, or elevated GUI).
            let is_session0_service = std::env::args().any(|a| a == "--service");
            let as_user: i32 = if is_session0_service { 0 } else { 1 };
            send_sas(as_user);
            info!(
                as_user = as_user,
                "Sent Windows SAS (Ctrl+Alt+Del) via sas.dll!SendSAS"
            );
            (true, "Ctrl+Alt+Supr (SAS) enviado.".to_string())
        }
    }
    #[cfg(not(windows))]
    {
        (false, "Ctrl+Alt+Supr (SAS) solo está disponible en Windows".to_string())
    }
}

/// Reboot the remote Windows PC (Normal or Safe Mode with Networking).
pub fn trigger_remote_reboot(safe_mode: bool) -> (bool, String) {
    #[cfg(windows)]
    {
        if safe_mode {
            let out = std::process::Command::new("bcdedit.exe")
                .args(["/set", "{current}", "safeboot", "network"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            if let Ok(o) = out {
                if !o.status.success() {
                    let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                    warn!("bcdedit safeboot failed: {}", err);
                    return (
                        false,
                        format!("Error configurando Modo Seguro (requiere privilegios de servicio): {}", err),
                    );
                }
            }
        } else {
            // Clear any lingering safeboot flag when requesting a normal reboot
            let _ = std::process::Command::new("bcdedit.exe")
                .args(["/deletevalue", "{current}", "safeboot"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
        }

        let msg = if safe_mode {
            "Reinicio a Modo Seguro con red solicitado por RemoteConnect"
        } else {
            "Reinicio remoto solicitado por RemoteConnect"
        };
        let out = std::process::Command::new("shutdown.exe")
            .args(["/r", "/t", "2", "/f", "/c", msg])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        match out {
            Ok(o) if o.status.success() => {
                info!("Remote reboot triggered (safe_mode={})", safe_mode);
                (
                    true,
                    if safe_mode {
                        "Reiniciando en Modo Seguro con red...".to_string()
                    } else {
                        "Reiniciando equipo remoto...".to_string()
                    },
                )
            }
            Ok(o) => (
                false,
                format!(
                    "No se pudo reiniciar: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                ),
            ),
            Err(e) => (false, format!("Error ejecutando shutdown.exe: {}", e)),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = safe_mode;
        (false, "Reinicio remoto solo disponible en Windows".to_string())
    }
}
