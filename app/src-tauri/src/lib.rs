#[cfg(not(target_os = "android"))]
mod native_ui;
#[cfg(target_os = "windows")]
mod win_service;
#[cfg(target_os = "android")]
mod android_host;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use directories::{ProjectDirs, UserDirs};
#[cfg(not(target_os = "android"))]
use remoteconnect_agent::{start_agent, AgentConfig, AgentEvent, AgentHandle};
#[cfg(target_os = "android")]
use android_host::{start_android_host, AgentConfig, AgentEvent, AgentHandle};
use remoteconnect_protocol::{generate_device_id, generate_pin, SessionPermissions};
use serde::{Deserialize, Serialize};
#[cfg(not(target_os = "android"))]
use tauri::menu::{Menu, MenuItem};
#[cfg(not(target_os = "android"))]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
#[cfg(not(target_os = "android"))]
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, State, WebviewUrl, WebviewWindowBuilder,
    WindowEvent,
};
#[cfg(target_os = "android")]
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedDevice {
    pub id: String,
    pub name: String,
    pub pin: Option<String>,
    pub notes: Option<String>,
    #[serde(default)]
    pub mac_address: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveHostSessionInfo {
    pub session_id: String,
    pub viewer_name: String,
}

fn default_true() -> bool {
    true
}

fn default_fps() -> u8 {
    30
}

fn default_bitrate() -> u32 {
    2500
}

fn default_scale() -> f32 {
    1.0
}

fn default_ui_mode() -> String {
    "auto".into()
}

fn default_right_click_gesture() -> String {
    "long_press".into()
}

pub fn default_recordings_dir() -> String {
    if let Some(ud) = UserDirs::new() {
        if let Some(vid) = ud.video_dir() {
            return vid.join("RemoteConnect").to_string_lossy().to_string();
        }
        return ud
            .home_dir()
            .join("RemoteConnect-Recordings")
            .to_string_lossy()
            .to_string();
    }
    "RemoteConnect-Recordings".into()
}

fn default_widget_border_radius() -> u16 {
    12
}
fn default_widget_opacity() -> u8 {
    92
}
fn default_widget_position() -> String {
    "bottom_right".into()
}
fn default_theme_accent() -> String {
    "#2D398F".into()
}
fn default_toast_position() -> String {
    "top_right".into()
}
fn default_toast_opacity() -> u8 {
    92
}
fn default_toast_style() -> String {
    "glass".into()
}
fn default_toast_duration_ms() -> u32 {
    3500
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserPreferences {
    #[serde(default = "default_recordings_dir")]
    pub recordings_dir: String,
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    #[serde(default = "default_true")]
    pub show_host_widget: bool,
    #[serde(default = "default_widget_border_radius")]
    pub widget_border_radius: u16,
    #[serde(default = "default_widget_opacity")]
    pub widget_opacity: u8,
    #[serde(default = "default_widget_position")]
    pub widget_position: String,
    #[serde(default)]
    pub widget_compact: bool,
    #[serde(default = "default_true")]
    pub widget_show_chat_button: bool,
    #[serde(default = "default_fps")]
    pub default_fps: u8,
    #[serde(default = "default_bitrate")]
    pub default_bitrate_kbps: u32,
    #[serde(default = "default_scale")]
    pub default_scale: f32,
    #[serde(default)]
    pub mute_audio_on_connect: bool,
    #[serde(default = "default_true")]
    pub prefer_p2p: bool,
    #[serde(default = "default_ui_mode")]
    pub ui_mode: String,
    #[serde(default = "default_right_click_gesture")]
    pub right_click_gesture: String,
    #[serde(default = "default_theme_accent")]
    pub theme_accent: String,
    #[serde(default = "default_toast_position")]
    pub toast_position: String,
    #[serde(default = "default_toast_opacity")]
    pub toast_opacity: u8,
    #[serde(default = "default_toast_style")]
    pub toast_style: String,
    #[serde(default)]
    pub toast_bg_color: String,
    #[serde(default)]
    pub toast_accent_color: String,
    #[serde(default)]
    pub toast_text_color: String,
    #[serde(default = "default_toast_duration_ms")]
    pub toast_duration_ms: u32,
    #[serde(default)]
    pub turn_urls: String,
    #[serde(default)]
    pub turn_username: String,
    #[serde(default)]
    pub turn_credential: String,
    #[serde(default)]
    pub force_turn_relay: bool,
}

impl Default for UserPreferences {
    fn default() -> Self {
        Self {
            recordings_dir: default_recordings_dir(),
            minimize_to_tray: true,
            show_host_widget: true,
            widget_border_radius: default_widget_border_radius(),
            widget_opacity: default_widget_opacity(),
            widget_position: default_widget_position(),
            widget_compact: false,
            widget_show_chat_button: true,
            default_fps: 30,
            default_bitrate_kbps: 2500,
            default_scale: 1.0,
            mute_audio_on_connect: false,
            prefer_p2p: true,
            ui_mode: default_ui_mode(),
            right_click_gesture: default_right_click_gesture(),
            theme_accent: default_theme_accent(),
            toast_position: default_toast_position(),
            toast_opacity: default_toast_opacity(),
            toast_style: default_toast_style(),
            toast_bg_color: String::new(),
            toast_accent_color: String::new(),
            toast_text_color: String::new(),
            toast_duration_ms: default_toast_duration_ms(),
            turn_urls: String::new(),
            turn_username: String::new(),
            turn_credential: String::new(),
            force_turn_relay: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub device_id: String,
    pub device_name: String,
    pub pin: String,
    #[serde(default = "default_true")]
    pub pin_enabled: bool,
    #[serde(default)]
    pub custom_password: Option<String>,
    #[serde(default)]
    pub custom_password_enabled: bool,
    #[serde(default)]
    pub default_permissions: SessionPermissions,
    pub server_url: String,
    pub auth_token: Option<String>,
    #[serde(default)]
    pub saved_devices: Vec<SavedDevice>,
    #[serde(default)]
    pub autostart_initialized: bool,
    #[serde(default)]
    pub service_initialized: bool,
    #[serde(default)]
    pub preferences: UserPreferences,
}

static CONFIG_DIR_OVERRIDE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub(crate) fn config_dir_path() -> PathBuf {
    AppConfig::config_path()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(target_os = "windows")]
fn deterministic_machine_device_id() -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_LOCAL_MACHINE, KEY_READ,
    };

    let subkey: Vec<u16> = "SOFTWARE\\Microsoft\\Cryptography"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let val_name: Vec<u16> = "MachineGuid"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let mut hkey = Default::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return None;
        }
        let mut buf = [0u16; 128];
        let mut byte_len = (buf.len() * std::mem::size_of::<u16>()) as u32;
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if !ok || byte_len < 4 {
            return None;
        }
        let u16_len = (byte_len as usize) / 2;
        let guid = String::from_utf16_lossy(&buf[..u16_len])
            .trim_matches('\0')
            .trim()
            .to_string();
        if guid.is_empty() {
            return None;
        }
        // FNV-1a 64-bit hash -> stable 9-digit device ID (100_000_000..=999_999_999)
        let mut h: u64 = 0xcbf29ce484222325;
        for b in format!("RemoteConnect-DeviceID-v1:{}", guid).as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        let nine_digits = 100_000_000 + (h % 900_000_000);
        Some(nine_digits.to_string())
    }
}

#[cfg(not(target_os = "windows"))]
fn deterministic_machine_device_id() -> Option<String> {
    None
}

#[cfg(target_os = "android")]
fn detect_device_name() -> String {
    for prop in [
        "persist.sys.device_name",
        "ro.product.marketname",
        "ro.product.model",
    ] {
        if let Ok(out) = std::process::Command::new("/system/bin/getprop")
            .arg(prop)
            .output()
        {
            if out.status.success() {
                let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !val.is_empty() && !val.eq_ignore_ascii_case("localhost") {
                    return val;
                }
            }
        }
    }
    "Android".into()
}

#[cfg(target_os = "windows")]
fn detect_os_username() -> Option<String> {
    use windows::Win32::System::RemoteDesktop::{
        WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSQuerySessionInformationW, WTSUserName,
        WTS_CURRENT_SERVER_HANDLE,
    };
    unsafe {
        let sid = WTSGetActiveConsoleSessionId();
        if sid != 0xFFFF_FFFF {
            let mut buf: windows::core::PWSTR = windows::core::PWSTR::null();
            let mut bytes: u32 = 0;
            if WTSQuerySessionInformationW(
                Some(WTS_CURRENT_SERVER_HANDLE),
                sid,
                WTSUserName,
                &mut buf,
                &mut bytes,
            )
            .is_ok()
                && !buf.is_null()
                && bytes >= 2
            {
                let len = (bytes as usize / 2).saturating_sub(1);
                let slice = std::slice::from_raw_parts(buf.0, len);
                let name = String::from_utf16_lossy(slice)
                    .trim_matches('\0')
                    .trim()
                    .to_string();
                WTSFreeMemory(buf.0 as *mut std::ffi::c_void);
                if !name.is_empty()
                    && !name.eq_ignore_ascii_case("SYSTEM")
                    && !name.ends_with('$')
                {
                    return Some(name);
                }
            }
        }
    }
    std::env::var("USERNAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| {
            !s.is_empty()
                && !s.eq_ignore_ascii_case("SYSTEM")
                && !s.eq_ignore_ascii_case("LOCAL SERVICE")
                && !s.eq_ignore_ascii_case("NETWORK SERVICE")
                && !s.ends_with('$')
        })
}

#[cfg(all(not(target_os = "android"), not(target_os = "windows")))]
fn detect_os_username() -> Option<String> {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(not(target_os = "android"))]
fn detect_raw_hostname() -> String {
    hostname::get()
        .ok()
        .and_then(|h| h.into_string().ok())
        .filter(|h| !h.trim().is_empty())
        .unwrap_or_else(|| "My-Desktop".into())
}

#[cfg(not(target_os = "android"))]
fn detect_device_name() -> String {
    let host = detect_raw_hostname();
    if let Some(user) = detect_os_username() {
        if !user.eq_ignore_ascii_case(&host) {
            return format!("{}@{}", user, host);
        }
    }
    host
}

impl AppConfig {
    fn config_path() -> PathBuf {
        if let Some(dir) = CONFIG_DIR_OVERRIDE.get() {
            let _ = fs::create_dir_all(dir);
            return dir.join("config.json");
        }
        if let Some(proj) = ProjectDirs::from("com", "RemoteConnect", "RemoteConnect") {
            let dir = proj.config_dir();
            let _ = fs::create_dir_all(dir);
            return dir.join("config.json");
        }
        PathBuf::from("remoteconnect-config.json")
    }

    pub fn load_or_create() -> Self {
        let path = Self::config_path();
        let bak_path = path.with_extension("json.bak");

        // 1. Try primary config.json, then automatic backup config.json.bak
        for candidate in [&path, &bak_path] {
            if let Ok(raw) = fs::read_to_string(candidate) {
                if let Ok(mut cfg) = serde_json::from_str::<Self>(&raw) {
                    let mut dirty = candidate == &bak_path;
                    // Ensure non-empty device_id
                    if cfg.device_id.trim().is_empty() {
                        cfg.device_id = deterministic_machine_device_id()
                            .unwrap_or_else(generate_device_id);
                        dirty = true;
                    }
                    // Upgrade generic Android "localhost" or legacy hostname-only desktop name to `usuario@EQUIPO`
                    let mut should_upgrade_name = cfg.device_name.trim().is_empty()
                        || cfg.device_name.trim().eq_ignore_ascii_case("localhost");
                    #[cfg(not(target_os = "android"))]
                    {
                        if !should_upgrade_name
                            && !cfg.device_name.contains('@')
                            && cfg.device_name.trim().eq_ignore_ascii_case(&detect_raw_hostname())
                        {
                            should_upgrade_name = true;
                        }
                    }
                    if should_upgrade_name {
                        cfg.device_name = detect_device_name();
                        dirty = true;
                    }
                    if dirty {
                        cfg.save();
                    }
                    return cfg;
                }
            }
        }

        // 2. Preserve any unreadable file before creating a fresh config
        if path.exists() {
            let _ = fs::copy(&path, path.with_extension("json.corrupt"));
        }

        let default_name = detect_device_name();
        let cfg = Self {
            device_id: deterministic_machine_device_id().unwrap_or_else(generate_device_id),
            device_name: default_name,
            pin: generate_pin(),
            pin_enabled: true,
            custom_password: None,
            custom_password_enabled: false,
            default_permissions: SessionPermissions::default(),
            server_url: "wss://remote.2mail.us/ws".into(),
            auth_token: None,
            saved_devices: vec![],
            autostart_initialized: false,
            service_initialized: false,
            preferences: UserPreferences::default(),
        };
        cfg.save();
        cfg
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Ok(json) = serde_json::to_string_pretty(self) {
            // Atomic write (tmp -> replace) + backup copy so updates/crashes never corrupt config.json
            let tmp_path = path.with_extension("json.tmp");
            let bak_path = path.with_extension("json.bak");
            if fs::write(&tmp_path, &json).is_ok() {
                if path.exists() {
                    let _ = fs::copy(&path, &bak_path);
                }
                if fs::rename(&tmp_path, &path).is_err() {
                    let _ = fs::write(&path, &json);
                    let _ = fs::remove_file(&tmp_path);
                }
            }
        }
    }
}

const HEADLESS_IPC_ADDR: &str = "127.0.0.1:47829";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum HeadlessIpcCmd {
    Disconnect { session_id: String },
    Voice { session_id: String, action: String },
    Chat { session_id: String, sender: String, text: String },
    RespondApproval {
        session_id: String,
        accepted: bool,
        permissions: SessionPermissions,
    },
    UpdateAccess {
        pin: String,
        pin_enabled: bool,
        custom_password: Option<String>,
        custom_password_enabled: bool,
        default_permissions: SessionPermissions,
    },
}

struct ActiveLocalDownload {
    path: PathBuf,
    file: std::fs::File,
    cursor: u64,
}

struct ActiveLocalRead {
    file: std::fs::File,
    cursor: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LocalTransferEntry {
    abs_path: String,
    rel_path: String,
    size: u64,
    is_dir: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExpandedLocalBatch {
    roots: Vec<String>,
    entries: Vec<LocalTransferEntry>,
    total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingApprovalInfo {
    session_id: String,
    viewer_name: String,
}

struct DesktopState {
    config: Mutex<AppConfig>,
    agent: Mutex<Option<AgentHandle>>,
    ipc_cmd_tx: Mutex<Option<mpsc::UnboundedSender<String>>>,
    agent_status: Mutex<String>,
    active_sessions: Mutex<Vec<ActiveHostSessionInfo>>,
    pending_approval: Mutex<Option<PendingApprovalInfo>>,
    voice_active: AtomicBool,
    viewer_active: AtomicBool,
    viewer_mic_active: std::sync::Arc<AtomicBool>,
    viewer_mic_muted: std::sync::Arc<AtomicBool>,
    active_downloads: Mutex<std::collections::HashMap<String, ActiveLocalDownload>>,
    active_local_reads: Mutex<std::collections::HashMap<String, ActiveLocalRead>>,
}

impl DesktopState {
    fn send_ipc(&self, cmd: &HeadlessIpcCmd) {
        if let Some(tx) = self.ipc_cmd_tx.lock().unwrap().as_ref() {
            if let Ok(line) = serde_json::to_string(cmd) {
                let _ = tx.send(line);
            }
        }
    }
}

// ============================================================
// Windows Auto-Start (HKCU\Software\Microsoft\Windows\CurrentVersion\Run)
// ============================================================

#[cfg(target_os = "windows")]
pub(crate) mod autostart {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
        HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
    };

    const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const VALUE_NAME: &str = "RemoteConnect";

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn is_enabled() -> bool {
        unsafe {
            let subkey = to_wide(RUN_KEY);
            let mut hkey = Default::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                Some(0),
                KEY_READ,
                &mut hkey,
            )
            .is_err()
            {
                return false;
            }
            let name = to_wide(VALUE_NAME);
            let exists = RegQueryValueExW(
                hkey,
                PCWSTR(name.as_ptr()),
                None,
                None,
                None,
                None,
            )
            .is_ok();
            let _ = RegCloseKey(hkey);
            exists
        }
    }

    pub fn set_enabled(enabled: bool) -> Result<bool, String> {
        unsafe {
            let subkey = to_wide(RUN_KEY);
            let mut hkey = Default::default();
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                Some(0),
                KEY_WRITE,
                &mut hkey,
            )
            .ok()
            .map_err(|e| format!("RegOpenKeyExW failed: {:?}", e))?;

            let name = to_wide(VALUE_NAME);
            let result = if enabled {
                let exe = std::env::current_exe()
                    .map_err(|e| format!("current_exe failed: {}", e))?;
                let cmd = format!("\"{}\" --background", exe.display());
                let wide = to_wide(&cmd);
                let bytes = std::slice::from_raw_parts(
                    wide.as_ptr() as *const u8,
                    wide.len() * std::mem::size_of::<u16>(),
                );
                RegSetValueExW(hkey, PCWSTR(name.as_ptr()), Some(0), REG_SZ, Some(bytes))
                    .ok()
                    .map_err(|e| format!("RegSetValueExW failed: {:?}", e))
            } else {
                let _ = RegDeleteValueW(hkey, PCWSTR(name.as_ptr()));
                Ok(())
            };

            let _ = RegCloseKey(hkey);
            result.map(|_| enabled)
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod autostart {
    pub fn is_enabled() -> bool {
        false
    }
    pub fn set_enabled(_enabled: bool) -> Result<bool, String> {
        Ok(false)
    }
}

// ============================================================
// Windows WebView2 Runtime Check & Headless Fallback
// ============================================================

#[cfg(target_os = "windows")]
mod webview2_check {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
        HKEY_LOCAL_MACHINE, KEY_READ,
    };

    const WV2_KEYS: &[(HKEY, &str)] = &[
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        ),
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        ),
        (
            HKEY_CURRENT_USER,
            "Software\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        ),
    ];

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn is_installed() -> bool {
        unsafe {
            let pv_name = to_wide("pv");
            for (root, path) in WV2_KEYS {
                let subkey = to_wide(path);
                let mut hkey = Default::default();
                if RegOpenKeyExW(*root, PCWSTR(subkey.as_ptr()), Some(0), KEY_READ, &mut hkey)
                    .is_ok()
                {
                    let mut buf = [0u8; 64];
                    let mut len = buf.len() as u32;
                    let ok = RegQueryValueExW(
                        hkey,
                        PCWSTR(pv_name.as_ptr()),
                        None,
                        None,
                        Some(buf.as_mut_ptr()),
                        Some(&mut len),
                    )
                    .is_ok()
                        && len > 4;
                    let _ = RegCloseKey(hkey);
                    if ok {
                        return true;
                    }
                }
            }
            false
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod webview2_check {
    #[allow(dead_code)]
    pub fn is_installed() -> bool {
        true
    }
}

// ============================================================
// Minimalist Host Session Floating Widget Window
// ============================================================

#[cfg(not(target_os = "android"))]
fn position_host_widget(win: &tauri::WebviewWindow, width: f64, height: f64, position: &str) {
    if let Ok(Some(monitor)) = win.current_monitor() {
        let size = monitor.size();
        let scale = monitor.scale_factor();
        let w_px = (width * scale) as i32;
        let h_px = (height * scale) as i32;
        let margin_x = (16.0 * scale) as i32;
        let margin_top = (16.0 * scale) as i32;
        let margin_bottom = (58.0 * scale) as i32;
        let (x, y) = match position {
            "bottom_left" => (margin_x, (size.height as i32 - h_px - margin_bottom).max(0)),
            "top_left" => (margin_x, margin_top),
            "top_right" => ((size.width as i32 - w_px - margin_x).max(0), margin_top),
            _ => (
                (size.width as i32 - w_px - margin_x).max(0),
                (size.height as i32 - h_px - margin_bottom).max(0),
            ),
        };
        let _ = win.set_position(PhysicalPosition::new(x, y));
    }
}

#[cfg(not(target_os = "android"))]
fn show_or_create_host_widget(app: &AppHandle) {
    let pos = app
        .try_state::<DesktopState>()
        .map(|st| st.config.lock().unwrap().preferences.widget_position.clone())
        .unwrap_or_else(|| "bottom_right".into());

    if let Some(win) = app.get_webview_window("host-widget") {
        if !win.is_visible().unwrap_or(false) {
            let _ = win.unminimize();
            let _ = win.set_always_on_top(true);
            let _ = win.show();
        }
        return;
    }

    let width = 368.0;
    let height = 46.0;

    let builder = WebviewWindowBuilder::new(
        app,
        "host-widget",
        WebviewUrl::App("index.html?mode=widget".into()),
    )
    .title("RemoteConnect Sesión")
    .inner_size(width, height)
    .resizable(false)
    .decorations(false)
    .transparent(true)
    .shadow(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .focused(false)
    .visible(true);

    if let Ok(win) = builder.build() {
        position_host_widget(&win, width, height, &pos);
    }
}

#[cfg(not(target_os = "android"))]
fn hide_host_widget(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("host-widget") {
        let _ = win.hide();
    }
}

#[cfg(target_os = "android")]
fn hide_host_widget(_app: &AppHandle) {}

#[cfg(not(target_os = "android"))]
fn fit_main_window_to_screen(win: &tauri::WebviewWindow) {
    let Ok(Some(monitor)) = win.current_monitor() else {
        return;
    };
    let work = monitor.work_area();
    let scale = monitor.scale_factor().max(0.5);
    let max_w_px = (work.size.width as i32 - (20.0 * scale) as i32).max((640.0 * scale) as i32);
    let max_h_px = (work.size.height as i32 - (20.0 * scale) as i32).max((460.0 * scale) as i32);

    let cur_size = win.outer_size().unwrap_or(tauri::PhysicalSize::new(
        (1160.0 * scale) as u32,
        (720.0 * scale) as u32,
    ));
    let target_w_px = (cur_size.width as i32).min(max_w_px);
    let target_h_px = (cur_size.height as i32).min(max_h_px);

    if target_w_px != cur_size.width as i32 || target_h_px != cur_size.height as i32 {
        let _ = win.set_size(tauri::LogicalSize::new(
            (target_w_px as f64) / scale,
            (target_h_px as f64) / scale,
        ));
    }

    let cur_pos = win.outer_position().unwrap_or(work.position);
    let min_x = work.position.x + (8.0 * scale) as i32;
    let min_y = work.position.y + (8.0 * scale) as i32;
    let max_x = (work.position.x + work.size.width as i32 - target_w_px - (8.0 * scale) as i32).max(min_x);
    let max_y = (work.position.y + work.size.height as i32 - target_h_px - (8.0 * scale) as i32).max(min_y);

    let clamped_x = cur_pos.x.clamp(min_x, max_x);
    let clamped_y = cur_pos.y.clamp(min_y, max_y);
    if clamped_x != cur_pos.x || clamped_y != cur_pos.y {
        let _ = win.set_position(PhysicalPosition::new(clamped_x, clamped_y));
    }
}

#[cfg(not(target_os = "android"))]
fn reveal_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        fit_main_window_to_screen(&win);
        let _ = win.unminimize();
        let _ = win.show();
        // Pulse always-on-top so Windows reliably brings an already-open background window
        // to the foreground even when another app currently owns focus.
        let _ = win.set_always_on_top(true);
        let _ = win.set_focus();
        let _ = win.set_always_on_top(false);
    }
}

#[cfg(target_os = "android")]
fn reveal_main_window(_app: &AppHandle) {}

#[cfg(target_os = "android")]
fn spawn_embedded_agent(app: &AppHandle, state: &DesktopState) {
    let cfg = state.config.lock().unwrap().clone();
    if let Some(old) = state.agent.lock().unwrap().take() {
        old.stop();
    }

    let agent_cfg = AgentConfig {
        server_url: cfg.server_url.clone(),
        device_id: cfg.device_id.clone(),
        device_name: cfg.device_name.clone(),
        pin: cfg.pin.clone(),
        pin_enabled: cfg.pin_enabled,
        custom_password: cfg.custom_password.clone(),
        custom_password_enabled: cfg.custom_password_enabled,
        default_permissions: cfg.default_permissions,
        auth_token: cfg.auth_token.clone(),
        custom_turn_urls: Some(cfg.preferences.turn_urls.clone()).filter(|s| !s.trim().is_empty()),
        custom_turn_username: Some(cfg.preferences.turn_username.clone())
            .filter(|s| !s.trim().is_empty()),
        custom_turn_credential: Some(cfg.preferences.turn_credential.clone())
            .filter(|s| !s.trim().is_empty()),
        force_turn_relay: cfg.preferences.force_turn_relay,
    };

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AgentEvent>();
    let handle = tauri::async_runtime::block_on(async move { start_android_host(agent_cfg, ev_tx) });
    *state.agent.lock().unwrap() = Some(handle);
    *state.agent_status.lock().unwrap() = "connecting".into();

    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            if let Some(st) = app_handle.try_state::<DesktopState>() {
                match &ev {
                    AgentEvent::Connecting { .. } => {
                        *st.agent_status.lock().unwrap() = "connecting".into();
                    }
                    AgentEvent::Registered { .. } => {
                        *st.agent_status.lock().unwrap() = "online".into();
                    }
                    AgentEvent::Disconnected { .. } => {
                        *st.agent_status.lock().unwrap() = "offline".into();
                    }
                    AgentEvent::SessionStarted {
                        session_id,
                        viewer_name,
                    } => {
                        let mut list = st.active_sessions.lock().unwrap();
                        list.retain(|s| s.session_id != *session_id);
                        list.push(ActiveHostSessionInfo {
                            session_id: session_id.clone(),
                            viewer_name: viewer_name.clone(),
                        });
                    }
                    AgentEvent::SessionEnded { session_id, .. } => {
                        let mut list = st.active_sessions.lock().unwrap();
                        list.retain(|s| s.session_id != *session_id);
                    }
                    _ => {}
                }
            }
            let _ = app_handle.emit("agent-event", &ev);
        }
    });
}

#[cfg(not(target_os = "android"))]
fn process_desktop_agent_event(app_handle: &AppHandle, ev: AgentEvent) {
    if let Some(st) = app_handle.try_state::<DesktopState>() {
        match &ev {
            AgentEvent::Connecting { .. } => {
                *st.agent_status.lock().unwrap() = "connecting".into();
            }
            AgentEvent::Registered { .. } => {
                *st.agent_status.lock().unwrap() = "online".into();
            }
            AgentEvent::Disconnected { .. } => {
                *st.agent_status.lock().unwrap() = "offline".into();
            }
            AgentEvent::IncomingRequest {
                session_id,
                viewer_name,
            } => {
                *st.pending_approval.lock().unwrap() = Some(PendingApprovalInfo {
                    session_id: session_id.clone(),
                    viewer_name: viewer_name.clone(),
                });
                reveal_main_window(app_handle);
                if let Some(win) = app_handle.get_webview_window("main") {
                    let _ = win.set_always_on_top(true);
                    let _ = win.set_focus();
                    let _ = win.request_user_attention(Some(tauri::UserAttentionType::Critical));
                }
            }
            AgentEvent::SessionStarted {
                session_id,
                viewer_name,
            } => {
                {
                    let mut pa = st.pending_approval.lock().unwrap();
                    if pa.as_ref().map(|p| p.session_id == *session_id || p.viewer_name == *viewer_name).unwrap_or(false) {
                        *pa = None;
                    }
                }
                if let Some(win) = app_handle.get_webview_window("main") {
                    let _ = win.set_always_on_top(false);
                }
                {
                    let mut list = st.active_sessions.lock().unwrap();
                    list.retain(|s| s.session_id != *session_id);
                    list.push(ActiveHostSessionInfo {
                        session_id: session_id.clone(),
                        viewer_name: viewer_name.clone(),
                    });
                }
                // Security: auto-rotate temporary 6-digit PIN on every connection while
                // preserving the user's permanent custom password for direct connect!
                let updated_cfg = {
                    let mut cfg = st.config.lock().unwrap();
                    if st.agent.lock().unwrap().is_some() {
                        let new_pin = generate_pin();
                        cfg.pin = new_pin.clone();
                        cfg.save();
                        if let Some(h) = st.agent.lock().unwrap().as_ref() {
                            h.update_access(
                                new_pin,
                                cfg.pin_enabled,
                                cfg.custom_password.clone(),
                                cfg.custom_password_enabled,
                                cfg.default_permissions,
                            );
                        }
                    } else {
                        // Headless service already rotated & saved config.json — reload it
                        let latest = AppConfig::load_or_create();
                        cfg.pin = latest.pin;
                    }
                    cfg.clone()
                };
                let _ = app_handle.emit("config-updated", &updated_cfg);

                let show_widget = st.config.lock().unwrap().preferences.show_host_widget;
                if !st.viewer_active.load(Ordering::Relaxed) {
                    if let Some(main_win) = app_handle.get_webview_window("main") {
                        let _ = main_win.hide();
                    }
                }
                if show_widget {
                    show_or_create_host_widget(app_handle);
                }
            }
            AgentEvent::SessionEnded { session_id, .. } => {
                {
                    let mut pa = st.pending_approval.lock().unwrap();
                    if pa.as_ref().map(|p| p.session_id == *session_id).unwrap_or(false) {
                        *pa = None;
                        if let Some(win) = app_handle.get_webview_window("main") {
                            let _ = win.set_always_on_top(false);
                        }
                    }
                }
                let remaining = {
                    let mut list = st.active_sessions.lock().unwrap();
                    list.retain(|s| s.session_id != *session_id);
                    list.len()
                };
                if remaining == 0 {
                    st.voice_active.store(false, Ordering::Relaxed);
                    let app_for_hide = app_handle.clone();
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
                        if let Some(state_now) = app_for_hide.try_state::<DesktopState>() {
                            if state_now.active_sessions.lock().unwrap().is_empty() {
                                hide_host_widget(&app_for_hide);
                            }
                        }
                    });
                }
            }
            AgentEvent::VoiceCallState { state, .. } => {
                st.voice_active.store(state == "active", Ordering::Relaxed);
                let show_widget = st.config.lock().unwrap().preferences.show_host_widget;
                if show_widget {
                    show_or_create_host_widget(app_handle);
                }
            }
            AgentEvent::ChatMessage { .. } => {
                let show_widget = st.config.lock().unwrap().preferences.show_host_widget;
                if show_widget {
                    show_or_create_host_widget(app_handle);
                }
            }
            AgentEvent::Error { .. } => {}
        }
    }
    let _ = app_handle.emit("agent-event", &ev);
}

#[cfg(not(target_os = "android"))]
fn spawn_embedded_agent(app: &AppHandle, state: &DesktopState) {
    let cfg = state.config.lock().unwrap().clone();
    if let Some(old) = state.agent.lock().unwrap().take() {
        old.stop();
    }

    // If the LocalSystem Windows Service is running, connect to its local IPC bridge (127.0.0.1:47829)
    // so the Desktop UI, System Tray, and Floating Widget receive live sessions, voice, and chat events!
    #[cfg(target_os = "windows")]
    if win_service::is_service_running() {
        *state.agent_status.lock().unwrap() = "online".into();
        let _ = app.emit(
            "agent-event",
            &AgentEvent::Registered {
                device_id: cfg.device_id.clone(),
                server_version: "SYSTEM".into(),
            },
        );
        if state.ipc_cmd_tx.lock().unwrap().is_none() {
            let (ipc_tx, mut ipc_rx) = mpsc::unbounded_channel::<String>();
            *state.ipc_cmd_tx.lock().unwrap() = Some(ipc_tx);
            let app_ipc = app.clone();
            tauri::async_runtime::spawn(async move {
                use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
                let mut service_sync_attempted = false;
                loop {
                    match tokio::net::TcpStream::connect(HEADLESS_IPC_ADDR).await {
                        Ok(stream) => {
                            let (rd, mut wr) = stream.into_split();
                            let mut lines = BufReader::new(rd).lines();
                            let mut hello_received = false;
                            let hello_deadline = tokio::time::sleep(std::time::Duration::from_millis(1600));
                            tokio::pin!(hello_deadline);
                            loop {
                                tokio::select! {
                                    _ = &mut hello_deadline, if !hello_received && !service_sync_attempted => {
                                        // Older RemoteConnectSvc (< v0.1.81) does not emit service_hello -> upgrade it!
                                        service_sync_attempted = true;
                                        let cfg_dir = config_dir_path();
                                        let _ = std::thread::spawn(move || {
                                            let _ = win_service::install_service_elevated(&cfg_dir);
                                        });
                                    }
                                    line_res = lines.next_line() => {
                                        match line_res {
                                            Ok(Some(line)) => {
                                                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                                                    if v.get("event").and_then(|e| e.as_str()) == Some("service_hello") {
                                                        hello_received = true;
                                                        let svc_ver = v.get("version").and_then(|s| s.as_str()).unwrap_or("");
                                                        if !svc_ver.is_empty() && svc_ver != env!("CARGO_PKG_VERSION") && !service_sync_attempted {
                                                            service_sync_attempted = true;
                                                            let cfg_dir = config_dir_path();
                                                            let _ = std::thread::spawn(move || {
                                                                let _ = win_service::install_service_elevated(&cfg_dir);
                                                            });
                                                        }
                                                        continue;
                                                    }
                                                }
                                                if let Ok(ev) = serde_json::from_str::<AgentEvent>(&line) {
                                                    process_desktop_agent_event(&app_ipc, ev);
                                                }
                                            }
                                            _ => break,
                                        }
                                    }
                                    Some(cmd_line) = ipc_rx.recv() => {
                                        let mut out = cmd_line;
                                        out.push('\n');
                                        if wr.write_all(out.as_bytes()).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        Err(_) => {
                            // Drain queued commands while reconnecting
                            while ipc_rx.try_recv().is_ok() {}
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                }
            });
        }
        return;
    }

    let agent_cfg = AgentConfig {
        server_url: cfg.server_url.clone(),
        device_id: cfg.device_id.clone(),
        device_name: cfg.device_name.clone(),
        pin: cfg.pin.clone(),
        pin_enabled: cfg.pin_enabled,
        custom_password: cfg.custom_password.clone(),
        custom_password_enabled: cfg.custom_password_enabled,
        default_permissions: cfg.default_permissions,
        auto_accept: false,
        auth_token: cfg.auth_token.clone(),
        custom_turn_urls: Some(cfg.preferences.turn_urls.clone()).filter(|s| !s.trim().is_empty()),
        custom_turn_username: Some(cfg.preferences.turn_username.clone())
            .filter(|s| !s.trim().is_empty()),
        custom_turn_credential: Some(cfg.preferences.turn_credential.clone())
            .filter(|s| !s.trim().is_empty()),
        force_turn_relay: cfg.preferences.force_turn_relay,
    };

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AgentEvent>();
    let handle = tauri::async_runtime::block_on(async move { start_agent(agent_cfg, ev_tx) });
    *state.agent.lock().unwrap() = Some(handle);
    *state.agent_status.lock().unwrap() = "connecting".into();

    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            process_desktop_agent_event(&app_handle, ev);
        }
    });
}

#[cfg(target_os = "windows")]
pub(crate) mod single_instance {
    use std::sync::Mutex;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject,
        EVENT_MODIFY_STATE, INFINITE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    const MUTEX_NAME: &str = "Local\\RemoteConnect_SingleInstance_Mutex_v1";
    const EVENT_NAME: &str = "Local\\RemoteConnect_ShowWindow_Event_v1";

    static MUTEX_HANDLE: Mutex<Option<isize>> = Mutex::new(None);

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Acquire the single-instance mutex. Returns `true` if this is the primary instance.
    /// If another instance is already running, signals it to reveal its window (unless
    /// launched with `--background`) and returns `false`.
    pub fn acquire_or_notify(is_background: bool) -> bool {
        unsafe {
            let name = to_wide(MUTEX_NAME);
            let Ok(h) = CreateMutexW(None, false, PCWSTR(name.as_ptr())) else {
                return true;
            };
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(h);
                if !is_background {
                    let ev_name = to_wide(EVENT_NAME);
                    if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(ev_name.as_ptr()))
                    {
                        let _ = SetEvent(ev);
                        let _ = CloseHandle(ev);
                    }
                }
                return false;
            }
            *MUTEX_HANDLE.lock().unwrap() = Some(h.0 as isize);
            true
        }
    }

    /// Release the single-instance mutex right before spawning a replacement binary
    /// (auto-update or UI-mode relaunch).
    pub fn release() {
        if let Some(raw) = MUTEX_HANDLE.lock().unwrap().take() {
            unsafe {
                let _ = CloseHandle(HANDLE(raw as *mut std::ffi::c_void));
            }
        }
    }

    /// Listen in a background thread for secondary-instance launch signals and invoke `on_reveal`.
    pub fn spawn_reveal_listener<F: Fn() + Send + 'static>(on_reveal: F) {
        std::thread::spawn(move || unsafe {
            let ev_name = to_wide(EVENT_NAME);
            let Ok(ev) = CreateEventW(None, false, false, PCWSTR(ev_name.as_ptr())) else {
                return;
            };
            loop {
                let res = WaitForSingleObject(ev, INFINITE);
                if res.0 == 0 {
                    on_reveal();
                } else {
                    break;
                }
            }
            let _ = CloseHandle(ev);
        });
    }

    /// Bring a Win32/eframe window titled "RemoteConnect" to the foreground.
    pub fn reveal_native_window() {
        unsafe {
            let title = to_wide("RemoteConnect");
            if let Ok(hwnd) = FindWindowW(None, PCWSTR(title.as_ptr())) {
                if !hwnd.is_invalid() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(hwnd);
                }
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
#[allow(dead_code)]
pub(crate) mod single_instance {
    pub fn acquire_or_notify(_is_background: bool) -> bool {
        true
    }
    pub fn release() {}
    pub fn spawn_reveal_listener<F: Fn() + Send + 'static>(_on_reveal: F) {}
    pub fn reveal_native_window() {}
}

#[cfg(target_os = "windows")]
pub(crate) mod shortcut {
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use directories::UserDirs;

    const CREATE_NO_WINDOW: u32 = 0x08000000;

    #[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
    struct Installation {
        version: String,
        executable: PathBuf,
        created: Option<u128>,
        modified: Option<u128>,
    }

    impl Installation {
        fn current() -> Result<Self, String> {
            let executable = std::env::current_exe().map_err(|e| e.to_string())?;
            let metadata = std::fs::metadata(&executable).map_err(|e| e.to_string())?;
            let timestamp = |time: std::io::Result<std::time::SystemTime>| {
                time.ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
            };
            Ok(Self {
                version: env!("CARGO_PKG_VERSION").to_owned(),
                executable,
                created: timestamp(metadata.created()),
                modified: timestamp(metadata.modified()),
            })
        }
    }

    /// Refresh once per installation, update or executable relocation. Persist the
    /// marker only after success so an unavailable desktop is retried next launch.
    pub fn refresh_after_installation() -> Result<(), String> {
        let current = Installation::current()?;
        let marker = super::AppConfig::config_path().with_file_name("desktop-shortcut.json");
        let previous = std::fs::read(&marker).ok()
            .and_then(|bytes| serde_json::from_slice::<Installation>(&bytes).ok());
        if previous.as_ref() == Some(&current) {
            return Ok(());
        }
        create()?;
        let contents = serde_json::to_vec(&current).map_err(|e| e.to_string())?;
        std::fs::write(marker, contents).map_err(|e| e.to_string())?;
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::Installation;
        use std::path::PathBuf;

        #[test]
        fn installation_marker_detects_updates_and_relocation() {
            let original = Installation {
                version: "1.0.0".into(),
                executable: PathBuf::from(r"C:\Apps\RemoteConnect.exe"),
                created: Some(1),
                modified: Some(2),
            };
            let bytes = serde_json::to_vec(&original).unwrap();
            let mut restored: Installation = serde_json::from_slice(&bytes).unwrap();
            assert!(restored == original);
            restored.version = "1.0.1".into();
            assert!(restored != original);
            restored.version = original.version.clone();
            restored.executable = PathBuf::from(r"D:\RemoteConnect.exe");
            assert!(restored != original);
            restored.executable = original.executable.clone();
            restored.created = Some(3);
            assert!(restored != original);
        }
    }

    pub fn desktop_shortcut_path() -> Option<PathBuf> {
        UserDirs::new()
            .and_then(|u| u.desktop_dir().map(|d| d.join("RemoteConnect.lnk")))
    }

    pub fn exists() -> bool {
        desktop_shortcut_path().map(|p| p.exists()).unwrap_or(false)
    }

    pub fn create() -> Result<String, String> {
        const ICON_ICO: &[u8] = include_bytes!("../icons/icon.ico");
        let lnk = desktop_shortcut_path()
            .ok_or_else(|| "No se pudo encontrar la carpeta del Escritorio".to_string())?;
        let exe = std::env::current_exe()
            .map_err(|e| format!("No se encontró el ejecutable: {}", e))?;
        let work_dir = exe
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();

        // Extract the official multi-resolution icon.ico into the config folder so
        // Windows Explorer never shows a stale cached icon from an older .exe build.
        let icon_path = super::AppConfig::config_path()
            .parent()
            .map(|d| d.join("RemoteConnect-logo.ico"))
            .unwrap_or_else(|| exe.with_file_name("RemoteConnect-logo.ico"));
        if let Some(parent) = icon_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let icon_location = if std::fs::write(&icon_path, ICON_ICO).is_ok() {
            format!("{},0", icon_path.to_string_lossy().replace('\'', "''"))
        } else {
            format!("{},0", exe.to_string_lossy().replace('\'', "''"))
        };

        let lnk_str = lnk.to_string_lossy().replace('\'', "''");
        let exe_str = exe.to_string_lossy().replace('\'', "''");
        let dir_str = work_dir.replace('\'', "''");

        let ps = format!(
            "$ErrorActionPreference = 'Stop'; \
             $ws = New-Object -ComObject WScript.Shell; \
             $s = $ws.CreateShortcut('{lnk_str}'); \
             $s.TargetPath = '{exe_str}'; \
             $s.Arguments = ''; \
             $s.Hotkey = ''; \
             $s.WindowStyle = 1; \
             $s.WorkingDirectory = '{dir_str}'; \
             $s.IconLocation = '{icon_location}'; \
             $s.Description = 'RemoteConnect — Escritorio Remoto E2E'; \
             $s.Save()"
        );

        let status = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map_err(|e| format!("Error creando acceso directo: {}", e))?;

        if !status.success() {
            return Err("No se pudo crear el acceso directo en el Escritorio".into());
        }
        unsafe {
            use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
        }
        Ok(lnk.to_string_lossy().to_string())
    }
}

#[cfg(not(target_os = "windows"))]
pub(crate) mod shortcut {
    pub fn exists() -> bool {
        true
    }
    pub fn create() -> Result<String, String> {
        Err("Solo disponible en Windows".into())
    }
}

#[tauri::command]
fn has_desktop_shortcut() -> bool {
    shortcut::exists()
}

#[tauri::command]
fn create_desktop_shortcut() -> Result<String, String> {
    shortcut::create()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LatestReleaseInfo {
    pub current_version: String,
    pub latest_tag: String,
    pub has_update: bool,
    pub windows_url: String,
    pub android_url: String,
}

#[cfg(target_os = "windows")]
fn parse_semver_tuple(v: &str) -> (u32, u32, u32) {
    let clean = v.trim().trim_start_matches(['v', 'V']).split('-').next().unwrap_or("");
    let mut parts = clean.split('.').map(|s| s.parse::<u32>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

#[cfg(target_os = "windows")]
pub(crate) fn check_latest_release_sync() -> Result<LatestReleaseInfo, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    let current_version = env!("CARGO_PKG_VERSION").to_string();
    // Follow GitHub's /releases/latest redirect (no 60 req/hr API rate limit!)
    let out = std::process::Command::new("curl.exe")
        .args([
            "-fsSLI",
            "-o",
            "NUL",
            "-w",
            "%{url_effective}",
            "https://github.com/mrryzensor/RemoteConnect/releases/latest",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Error consultando actualizaciones: {}", e))?;

    if !out.status.success() {
        return Err("No se pudo conectar con GitHub Releases".into());
    }
    let effective = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let tag = effective
        .rsplit('/')
        .next()
        .filter(|s| s.starts_with('v') || s.starts_with('V'))
        .ok_or_else(|| format!("No se pudo detectar versión desde {}", effective))?
        .to_string();

    let has_update = parse_semver_tuple(&tag) > parse_semver_tuple(&current_version);
    let windows_url = format!(
        "https://github.com/mrryzensor/RemoteConnect/releases/download/{}/RemoteConnect-Portable-x64.exe",
        tag
    );
    let android_url = format!(
        "https://github.com/mrryzensor/RemoteConnect/releases/download/{}/RemoteConnect-Android-arm64.apk",
        tag
    );
    Ok(LatestReleaseInfo {
        current_version,
        latest_tag: tag,
        has_update,
        windows_url,
        android_url,
    })
}

#[tauri::command]
async fn check_latest_release() -> Result<LatestReleaseInfo, String> {
    #[cfg(target_os = "windows")]
    {
        tokio::task::spawn_blocking(check_latest_release_sync)
            .await
            .map_err(|e| format!("Error interno: {}", e))?
    }

    #[cfg(not(target_os = "windows"))]
    {
        Err("use_js_fallback".into())
    }
}

#[tauri::command]
fn get_system_service_status() -> (bool, bool) {
    #[cfg(target_os = "windows")]
    {
        (
            win_service::is_service_installed(),
            win_service::is_service_running(),
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        (false, false)
    }
}

#[tauri::command]
fn install_system_service(app: AppHandle, state: State<'_, DesktopState>) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let cfg_dir = AppConfig::config_path()
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        // Stop local user-mode agent so the SYSTEM service takes over cleanly
        if let Some(old) = state.agent.lock().unwrap().take() {
            old.stop();
        }
        win_service::install_service_elevated(&cfg_dir)?;
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            if let Some(st) = app_clone.try_state::<DesktopState>() {
                spawn_embedded_agent(&app_clone, &st);
            }
        });
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, state);
        Err("Solo disponible en Windows".into())
    }
}

#[tauri::command]
fn uninstall_system_service(app: AppHandle) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        win_service::uninstall_service_elevated()?;
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            if let Some(st) = app_clone.try_state::<DesktopState>() {
                spawn_embedded_agent(&app_clone, &st);
            }
        });
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
        Err("Solo disponible en Windows".into())
    }
}

#[tauri::command]
fn get_app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[cfg(target_os = "windows")]
pub(crate) fn install_windows_update_sync(download_url: String) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    let current_exe =
        std::env::current_exe().map_err(|e| format!("No se encontró el ejecutable: {}", e))?;
    let temp_exe = std::env::temp_dir().join("RemoteConnect-update.exe");
    let temp_str = temp_exe.to_string_lossy().to_string();

    let status = std::process::Command::new("curl.exe")
        .args(["-fsSL", "--retry", "2", "-o", &temp_str, &download_url])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("Error ejecutando descarga: {}", e))?;
    if !status.success() {
        return Err(format!("Descarga fallida (código {:?})", status.code()));
    }
    let meta =
        fs::metadata(&temp_exe).map_err(|e| format!("Archivo descargado inválido: {}", e))?;
    if meta.len() < 1_000_000 {
        let _ = fs::remove_file(&temp_exe);
        return Err("El archivo descargado es demasiado pequeño o está incompleto".into());
    }

    let is_bg = std::env::args().any(|a| a == "--background");
    single_instance::release();

    if win_service::is_service_installed() {
        win_service::apply_update_elevated(&temp_exe, &current_exe, is_bg)?;
        return Ok(());
    }

    let old_exe = current_exe.with_extension(format!("exe.old.{}", std::process::id()));
    fs::rename(&current_exe, &old_exe)
        .map_err(|e| format!("No se pudo reemplazar el ejecutable actual: {}", e))?;
    if let Err(copy_err) = fs::copy(&temp_exe, &current_exe) {
        let _ = fs::rename(&old_exe, &current_exe);
        return Err(format!("No se pudo copiar la nueva versión: {}", copy_err));
    }
    let _ = fs::remove_file(&temp_exe);

    let mut cmd = std::process::Command::new(&current_exe);
    if is_bg {
        cmd.arg("--background");
    }
    let _ = cmd.spawn();
    Ok(())
}

#[tauri::command]
async fn install_windows_update(
    app: AppHandle,
    download_url: String,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        let url = download_url.clone();
        let current_exe =
            std::env::current_exe().map_err(|e| format!("No se encontró el ejecutable: {}", e))?;
        let temp_exe = std::env::temp_dir().join("RemoteConnect-update.exe");
        let temp_str = temp_exe.to_string_lossy().to_string();

        // Download latest release binary silently using built-in Windows curl.exe
        let dl_result = tokio::task::spawn_blocking(move || {
            let status = std::process::Command::new("curl.exe")
                .args(["-fsSL", "--retry", "2", "-o", &temp_str, &url])
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .map_err(|e| format!("Error ejecutando descarga: {}", e))?;
            if !status.success() {
                return Err(format!("Descarga fallida (código {:?})", status.code()));
            }
            let meta = fs::metadata(&temp_exe)
                .map_err(|e| format!("Archivo descargado inválido: {}", e))?;
            if meta.len() < 1_000_000 {
                let _ = fs::remove_file(&temp_exe);
                return Err("El archivo descargado es demasiado pequeño o está incompleto".into());
            }
            Ok((temp_exe, current_exe))
        })
        .await
        .map_err(|e| format!("Error interno de actualización: {}", e))??;

        let (temp_exe, current_exe) = dl_result;
        let is_bg = std::env::args().any(|a| a == "--background");

        // Stop embedded agent & release single-instance lock before updating
        if let Some(st) = app.try_state::<DesktopState>() {
            if let Some(agent) = st.agent.lock().unwrap().take() {
                agent.stop();
            }
        }
        single_instance::release();

        // If RemoteConnectSvc (LocalSystem) is installed, use the elevated --apply-update helper
        // to stop the service, replace the locked binary, restart the service, and launch the GUI!
        if win_service::is_service_installed() {
            win_service::apply_update_elevated(&temp_exe, &current_exe, is_bg)?;
            app.exit(0);
            return Ok(());
        }

        // Standard user-mode hot-swap (unique backup name so a locked .exe.old never blocks updates)
        let old_exe = current_exe.with_extension(format!("exe.old.{}", std::process::id()));
        fs::rename(&current_exe, &old_exe)
            .map_err(|e| format!("No se pudo reemplazar el ejecutable actual: {}", e))?;
        if let Err(copy_err) = fs::copy(&temp_exe, &current_exe) {
            let _ = fs::rename(&old_exe, &current_exe);
            return Err(format!("No se pudo copiar la nueva versión: {}", copy_err));
        }
        let _ = fs::remove_file(&temp_exe);

        let mut cmd = std::process::Command::new(&current_exe);
        if is_bg {
            cmd.arg("--background");
        }
        let _ = cmd.spawn();
        app.exit(0);
        Ok(())
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, download_url);
        Err("Actualización automática directa solo disponible en Windows".into())
    }
}

#[tauri::command]
fn get_config(state: State<'_, DesktopState>) -> AppConfig {
    state.config.lock().unwrap().clone()
}

#[tauri::command]
fn get_agent_status(state: State<'_, DesktopState>) -> String {
    state.agent_status.lock().unwrap().clone()
}

#[tauri::command]
fn get_active_host_sessions(state: State<'_, DesktopState>) -> Vec<ActiveHostSessionInfo> {
    state.active_sessions.lock().unwrap().clone()
}

#[tauri::command]
fn get_autostart() -> bool {
    autostart::is_enabled()
}

#[tauri::command]
fn set_autostart(enabled: bool) -> Result<bool, String> {
    autostart::set_enabled(enabled)
}

#[tauri::command]
fn set_viewer_mode(state: State<'_, DesktopState>, active: bool) {
    state.viewer_active.store(active, Ordering::Relaxed);
}

#[tauri::command]
fn show_main_window(app: AppHandle) {
    reveal_main_window(&app);
}

#[tauri::command]
fn set_phone_window_mode(app: AppHandle, active: bool, aspect: f64) {
    #[cfg(not(target_os = "android"))]
    if let Some(win) = app.get_webview_window("main") {
        let scale = win
            .current_monitor()
            .ok()
            .flatten()
            .map(|m| m.scale_factor().max(0.5))
            .unwrap_or(1.0);
        let work_opt = win.current_monitor().ok().flatten().map(|m| *m.work_area());

        if active {
            let _ = win.unmaximize();
            let _ = win.set_min_size(Some(tauri::LogicalSize::new(280.0, 480.0)));
            let max_h = work_opt
                .map(|w| (w.size.height as f64) / scale - 44.0)
                .unwrap_or(840.0)
                .clamp(540.0, 920.0);
            let clean_aspect = aspect.clamp(0.36, 0.72);
            // Toolbar & tab bar auto-hide in Phone Window mode, so wrap tightly around the phone!
            let target_w = (max_h * clean_aspect + 6.0).clamp(300.0, 540.0);
            let _ = win.set_size(tauri::LogicalSize::new(target_w, max_h));
            let _ = win.center();
        } else {
            let _ = win.set_min_size(Some(tauri::LogicalSize::new(760.0, 500.0)));
            let max_w = work_opt
                .map(|w| ((w.size.width as f64) / scale - 24.0).min(1160.0))
                .unwrap_or(1160.0)
                .max(760.0);
            let max_h = work_opt
                .map(|w| ((w.size.height as f64) / scale - 36.0).min(720.0))
                .unwrap_or(720.0)
                .max(500.0);
            let _ = win.set_size(tauri::LogicalSize::new(max_w, max_h));
            let _ = win.center();
        }
    }
    #[cfg(target_os = "android")]
    {
        let _ = (app, active, aspect);
    }
}

#[tauri::command]
fn hide_widget_window(app: AppHandle) {
    hide_host_widget(&app);
}

#[tauri::command]
fn resize_widget_window(app: AppHandle, width: f64, height: f64) -> String {
    #[cfg(not(target_os = "android"))]
    if let Some(win) = app.get_webview_window("host-widget") {
        let new_w = width.clamp(220.0, 520.0);
        let new_h = height.clamp(38.0, 520.0);
        let scale = win
            .current_monitor()
            .ok()
            .flatten()
            .map(|m| m.scale_factor().max(0.5))
            .unwrap_or(1.0);
        let old_pos = win.outer_position().ok();
        let old_size = win.outer_size().ok();
        let work_opt = win.current_monitor().ok().flatten().map(|m| *m.work_area());

        let mut dir = "up".to_string();
        if let (Some(pos), Some(sz), Some(work)) = (old_pos, old_size, work_opt) {
            let new_w_px = (new_w * scale).round() as i32;
            let new_h_px = (new_h * scale).round() as i32;
            let old_h_px = sz.height as i32;
            let center_y = pos.y + old_h_px / 2;
            let mon_mid_y = work.position.y + (work.size.height as i32) / 2;

            let min_x = work.position.x + (8.0 * scale) as i32;
            let min_y = work.position.y + (8.0 * scale) as i32;
            let max_x = (work.position.x + work.size.width as i32 - new_w_px - (8.0 * scale) as i32).max(min_x);
            let max_y = (work.position.y + work.size.height as i32 - new_h_px - (8.0 * scale) as i32).max(min_y);

            let next_y = if center_y > mon_mid_y {
                // Widget is in the bottom half -> anchor bottom edge, expand UPWARD!
                dir = "up".into();
                (pos.y + old_h_px - new_h_px).clamp(min_y, max_y)
            } else {
                // Widget is in the top half -> anchor top edge, expand DOWNWARD!
                dir = "down".into();
                pos.y.clamp(min_y, max_y)
            };
            let next_x = pos.x.clamp(min_x, max_x);

            let _ = win.set_size(tauri::LogicalSize::new(new_w, new_h));
            let _ = win.set_position(PhysicalPosition::new(next_x, next_y));
        } else {
            let _ = win.set_size(tauri::LogicalSize::new(new_w, new_h));
        }
        return dir;
    }
    #[cfg(target_os = "android")]
    {
        let _ = (app, width, height);
    }
    "up".into()
}

#[tauri::command]
fn voice_call_control(state: State<'_, DesktopState>, session_id: String, action: String) {
    if let Some(handle) = state.agent.lock().unwrap().as_ref() {
        handle.voice_control(session_id, action);
    } else {
        state.send_ipc(&HeadlessIpcCmd::Voice { session_id, action });
    }
}

#[tauri::command]
fn send_host_chat(state: State<'_, DesktopState>, session_id: String, text: String) {
    let sender = state.config.lock().unwrap().device_name.clone();
    if let Some(handle) = state.agent.lock().unwrap().as_ref() {
        handle.send_chat(session_id, sender, text);
    } else {
        state.send_ipc(&HeadlessIpcCmd::Chat {
            session_id,
            sender,
            text,
        });
    }
}

#[tauri::command]
fn start_viewer_mic(app: AppHandle, state: State<'_, DesktopState>) -> bool {
    #[cfg(not(target_os = "android"))]
    {
        use base64::Engine as _;
        if state.viewer_mic_active.swap(true, Ordering::SeqCst) {
            return true;
        }
        state.viewer_mic_muted.store(false, Ordering::Relaxed);
        let active = state.viewer_mic_active.clone();
        let muted = state.viewer_mic_muted.clone();
        let mut rx = remoteconnect_agent::voice::spawn_mic_capture(active.clone(), muted, None);
        tauri::async_runtime::spawn(async move {
            while let Some(chunk) = rx.recv().await {
                if !active.load(Ordering::Relaxed) {
                    break;
                }
                let b64 = base64::engine::general_purpose::STANDARD.encode(&chunk.pcm_i16_le);
                let _ = app.emit(
                    "viewer-mic-pcm",
                    serde_json::json!({
                        "sample_rate": chunk.sample_rate,
                        "channels": chunk.channels,
                        "pcm_b64": b64,
                    }),
                );
            }
        });
        true
    }
    #[cfg(target_os = "android")]
    {
        let _ = (app, state);
        false
    }
}

#[tauri::command]
fn stop_viewer_mic(state: State<'_, DesktopState>) {
    state.viewer_mic_active.store(false, Ordering::SeqCst);
    state.viewer_mic_muted.store(false, Ordering::Relaxed);
}

#[tauri::command]
fn set_viewer_mic_muted(state: State<'_, DesktopState>, muted: bool) {
    state.viewer_mic_muted.store(muted, Ordering::Relaxed);
}

#[tauri::command]
fn update_preferences(
    app: AppHandle,
    state: State<'_, DesktopState>,
    mut preferences: UserPreferences,
) -> AppConfig {
    if preferences.recordings_dir.trim().is_empty() {
        preferences.recordings_dir = default_recordings_dir();
    }
    preferences.default_fps = preferences.default_fps.clamp(10, 60);
    preferences.default_bitrate_kbps = preferences.default_bitrate_kbps.clamp(500, 20_000);
    preferences.default_scale = preferences.default_scale.clamp(0.5, 1.0);
    preferences.widget_border_radius = preferences.widget_border_radius.clamp(0, 24);
    preferences.widget_opacity = preferences.widget_opacity.clamp(35, 100);
    preferences.toast_opacity = preferences.toast_opacity.clamp(25, 100);
    preferences.toast_duration_ms = preferences.toast_duration_ms.clamp(1500, 15_000);
    if !matches!(
        preferences.toast_position.as_str(),
        "top_right" | "top_left" | "top_center" | "bottom_right" | "bottom_left" | "bottom_center"
    ) {
        preferences.toast_position = default_toast_position();
    }
    if !matches!(
        preferences.toast_style.as_str(),
        "glass" | "solid" | "bordered" | "minimal"
    ) {
        preferences.toast_style = default_toast_style();
    }

    let pos = preferences.widget_position.clone();
    let network_changed = {
        let mut cfg = state.config.lock().unwrap();
        let changed = cfg.preferences.turn_urls != preferences.turn_urls
            || cfg.preferences.turn_username != preferences.turn_username
            || cfg.preferences.turn_credential != preferences.turn_credential
            || cfg.preferences.force_turn_relay != preferences.force_turn_relay;
        cfg.preferences = preferences.clone();
        cfg.save();
        changed
    };
    let out = state.config.lock().unwrap().clone();

    if network_changed {
        spawn_embedded_agent(&app, &state);
    }

    let _ = app.emit("preferences-updated", &preferences);
    #[cfg(not(target_os = "android"))]
    if let Some(win) = app.get_webview_window("host-widget") {
        let w = if preferences.widget_compact { 290.0 } else { 368.0 };
        let h = if preferences.widget_compact { 40.0 } else { 46.0 };
        let _ = win.set_size(tauri::LogicalSize::new(w, h));
        position_host_widget(&win, w, h, &pos);
    }
    out
}

#[tauri::command]
fn save_recording_file(
    state: State<'_, DesktopState>,
    file_name: String,
    data_b64: String,
) -> Result<String, String> {
    let dir_str = {
        let cfg = state.config.lock().unwrap();
        if cfg.preferences.recordings_dir.trim().is_empty() {
            default_recordings_dir()
        } else {
            cfg.preferences.recordings_dir.clone()
        }
    };
    let dir = PathBuf::from(&dir_str);
    fs::create_dir_all(&dir).map_err(|e| format!("No se pudo crear la carpeta: {}", e))?;

    let safe_name: String = file_name
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    let full_path = dir.join(if safe_name.is_empty() {
        "RemoteConnect-recording.webm".to_string()
    } else {
        safe_name
    });

    let bytes = B64
        .decode(data_b64.as_bytes())
        .map_err(|e| format!("Error decodificando grabación: {}", e))?;
    fs::write(&full_path, bytes).map_err(|e| format!("Error guardando video: {}", e))?;
    Ok(full_path.to_string_lossy().to_string())
}

#[tauri::command]
fn open_folder(path: String) -> Result<(), String> {
    let dir = PathBuf::from(if path.trim().is_empty() {
        default_recordings_dir()
    } else {
        path
    });
    let _ = fs::create_dir_all(&dir);

    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("No se pudo abrir la carpeta: {}", e))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("No se pudo abrir la carpeta: {}", e))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("No se pudo abrir la carpeta: {}", e))?;
    }
    Ok(())
}

#[tauri::command]
fn relaunch_with_ui_mode(app: AppHandle, state: State<'_, DesktopState>, ui_mode: String) {
    let normalized = match ui_mode.as_str() {
        "native" | "webview" | "auto" => ui_mode,
        _ => "auto".into(),
    };
    {
        let mut cfg = state.config.lock().unwrap();
        cfg.preferences.ui_mode = normalized.clone();
        cfg.save();
    }
    #[cfg(not(target_os = "android"))]
    {
        if let Some(agent) = state.agent.lock().unwrap().take() {
            agent.stop();
        }
        single_instance::release();
        if let Ok(exe) = std::env::current_exe() {
            let mut cmd = std::process::Command::new(exe);
            if normalized == "native" {
                cmd.arg("--native");
            } else if normalized == "webview" {
                cmd.arg("--webview");
            }
            let _ = cmd.spawn();
        }
        app.exit(0);
    }
    #[cfg(target_os = "android")]
    let _ = app;
}

#[tauri::command]
fn update_server_settings(
    app: AppHandle,
    state: State<'_, DesktopState>,
    device_name: String,
) -> AppConfig {
    let clean_name = device_name.trim().to_string();
    {
        let mut cfg = state.config.lock().unwrap();
        if !clean_name.is_empty() {
            cfg.device_name = clean_name;
        }
        cfg.save();
    }
    spawn_embedded_agent(&app, &state);
    state.config.lock().unwrap().clone()
}

#[cfg(target_os = "windows")]
mod viewer_kbd_hook {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Mutex, OnceLock,
    };
    use tauri::{AppHandle, Emitter};
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW,
        GetWindowThreadProcessId, SetWindowsHookExW, TranslateMessage, KBDLLHOOKSTRUCT, MSG,
        WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    static GRAB_ACTIVE: AtomicBool = AtomicBool::new(false);
    static KEY_EVENTS: OnceLock<mpsc::Sender<SystemKeyPayload>> = OnceLock::new();
    static STARTED: AtomicBool = AtomicBool::new(false);
    static START_LOCK: Mutex<()> = Mutex::new(());
    // Remember suppressed key-downs so their releases are also suppressed even
    // when the user releases Alt or Ctrl first.
    static SUPPRESSED: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];

    #[derive(Clone, serde::Serialize)]
    struct SystemKeyPayload {
        code: &'static str,
        key: &'static str,
        pressed: bool,
        alt: bool,
        ctrl: bool,
        shift: bool,
    }

    pub fn set_grab(active: bool) {
        GRAB_ACTIVE.store(active, Ordering::Release);
        if !active {
            for key in &SUPPRESSED {
                key.store(false, Ordering::Release);
            }
        }
    }

    fn captured_key(
        vk: u32, alt: bool, ctrl: bool, meta: bool,
    ) -> Option<(&'static str, &'static str)> {
        const LETTERS: [&str; 26] = [
            "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI",
            "KeyJ", "KeyK", "KeyL", "KeyM", "KeyN", "KeyO", "KeyP", "KeyQ", "KeyR",
            "KeyS", "KeyT", "KeyU", "KeyV", "KeyW", "KeyX", "KeyY", "KeyZ",
        ];
        const DIGITS: [&str; 10] = [
            "Digit0", "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9",
        ];
        const FUNCTION_KEYS: [&str; 24] = ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24"];
        if meta && (0x41..=0x5A).contains(&vk) {
            return Some((LETTERS[(vk - 0x41) as usize], ""));
        }
        if meta && (0x30..=0x39).contains(&vk) {
            return Some((DIGITS[(vk - 0x30) as usize], ""));
        }
        if meta && (0x70..=0x87).contains(&vk) {
            let key = FUNCTION_KEYS[(vk - 0x70) as usize];
            return Some((key, key));
        }
        match vk {
            0x5B => Some(("MetaLeft", "Meta")),
            0x5C => Some(("MetaRight", "Meta")),
            0xA0 if meta => Some(("ShiftLeft", "Shift")),
            0xA1 if meta => Some(("ShiftRight", "Shift")),
            0xA2 if meta => Some(("ControlLeft", "Control")),
            0xA3 if meta => Some(("ControlRight", "Control")),
            0xA4 if meta => Some(("AltLeft", "Alt")),
            0xA5 if meta => Some(("AltRight", "AltGraph")),
            0x60..=0x69 if meta => Some((["Numpad0", "Numpad1", "Numpad2", "Numpad3", "Numpad4", "Numpad5", "Numpad6", "Numpad7", "Numpad8", "Numpad9"][(vk - 0x60) as usize], "")),
            0x6A if meta => Some(("NumpadMultiply", "")),
            0x6B if meta => Some(("NumpadAdd", "")),
            0x6D if meta => Some(("NumpadSubtract", "")),
            0x6E if meta => Some(("NumpadDecimal", "")),
            0x6F if meta => Some(("NumpadDivide", "")),
            0x2C => Some(("PrintScreen", "PrintScreen")),
            0x09 if alt || meta => Some(("Tab", "Tab")),
            0x1B if alt || ctrl || meta => Some(("Escape", "Escape")),
            0x20 if alt || meta => Some(("Space", " ")),
            0x73 if alt || meta => Some(("F4", "F4")),
            0x25 if meta => Some(("ArrowLeft", "ArrowLeft")),
            0x26 if meta => Some(("ArrowUp", "ArrowUp")),
            0x27 if meta => Some(("ArrowRight", "ArrowRight")),
            0x28 if meta => Some(("ArrowDown", "ArrowDown")),
            0x21 if meta => Some(("PageUp", "PageUp")),
            0x22 if meta => Some(("PageDown", "PageDown")),
            0x23 if meta => Some(("End", "End")),
            0x24 if meta => Some(("Home", "Home")),
            0x2D if meta => Some(("Insert", "Insert")),
            0x2E if meta => Some(("Delete", "Delete")),
            0xBE if meta => Some(("Period", "")),
            0xBC if meta => Some(("Comma", "")),
            0xBA if meta => Some(("Semicolon", "")),
            0xBB if meta => Some(("Equal", "")),
            0xBD if meta => Some(("Minus", "")),
            0xBF if meta => Some(("Slash", "")),
            0xC0 if meta => Some(("Backquote", "")),
            0xDB if meta => Some(("BracketLeft", "")),
            0xDC if meta => Some(("Backslash", "")),
            0xDD if meta => Some(("BracketRight", "")),
            0xDE if meta => Some(("Quote", "")),
            0xE2 if meta => Some(("IntlBackslash", "")),
            0x0D if meta => Some(("Enter", "Enter")),
            0x08 if meta => Some(("Backspace", "Backspace")),
            _ => None,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{captured_key, ll_kbd_proc};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL};

        #[test]
        fn captures_system_shortcuts_without_stealing_ordinary_keys() {
            assert_eq!(captured_key(0x2C, false, false, false).unwrap().0, "PrintScreen");
            assert_eq!(captured_key(0x5B, false, false, false).unwrap().0, "MetaLeft");
            assert_eq!(captured_key(0x09, true, false, false).unwrap().0, "Tab");
            assert_eq!(captured_key(0x1B, false, true, false).unwrap().0, "Escape");
            assert_eq!(captured_key(0x73, true, false, false).unwrap().0, "F4");
            assert_eq!(captured_key(0x52, false, false, true).unwrap().0, "KeyR");
            assert_eq!(captured_key(0x53, false, false, true).unwrap().0, "KeyS");
            assert_eq!(captured_key(0xBF, false, false, true).unwrap().0, "Slash");
            assert_eq!(captured_key(0x87, false, false, true).unwrap().0, "F24");
            assert_eq!(captured_key(0xA0, false, false, true).unwrap().0, "ShiftLeft");
            assert_eq!(captured_key(0xA3, false, false, true).unwrap().0, "ControlRight");
            assert_eq!(captured_key(0x61, false, false, true).unwrap().0, "Numpad1");
            assert!(captured_key(0xA0, false, false, false).is_none());
            assert!(captured_key(0x09, false, false, false).is_none());
            assert!(captured_key(0x43, false, true, false).is_none());
        }

        #[test]
        fn windows_accepts_keyboard_hook_installation() {
            unsafe {
                let module = GetModuleHandleW(None).ok().map(Into::into);
                let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_kbd_proc), module, 0)
                    .expect("Windows rejected the keyboard hook");
                UnhookWindowsHookEx(hook).expect("could not remove test hook");
            }
        }
    }

    pub fn ensure_started(app: AppHandle) -> Result<(), String> {
        let _start_guard = START_LOCK.lock().map_err(|_| "No se pudo iniciar el teclado remoto".to_string())?;
        KEY_EVENTS.get_or_init(|| {
            let (sender, receiver) = mpsc::channel::<SystemKeyPayload>();
            std::thread::spawn(move || {
                while let Ok(payload) = receiver.recv() {
                    let _ = app.emit("viewer-system-key", payload);
                }
            });
            sender
        });
        if STARTED.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let (started_tx, started_rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || unsafe {
            let hmod = GetModuleHandleW(None).ok().map(Into::into);
            let _hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_kbd_proc), hmod, 0) {
                Ok(hook) => hook,
                Err(error) => {
                    STARTED.store(false, Ordering::SeqCst);
                    let _ = started_tx.send(Err(error.to_string()));
                    return;
                }
            };
            let _ = started_tx.send(Ok(()));
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            GRAB_ACTIVE.store(false, Ordering::Release);
            STARTED.store(false, Ordering::Release);
        });
        started_rx.recv_timeout(std::time::Duration::from_secs(3))
            .map_err(|_| "No se pudo iniciar la captura de teclado de Windows".to_string())?
    }

    unsafe extern "system" fn ll_kbd_proc(
        n_code: i32,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        if n_code >= 0 && GRAB_ACTIVE.load(Ordering::Acquire) {
            let kb = &*(l_param.0 as *const KBDLLHOOKSTRUCT);
            // Never intercept injected keys (LLKHF_INJECTED = 0x10)
            if (kb.flags.0 & 0x10) == 0 {
                let fg = GetForegroundWindow();
                let mut fg_pid: u32 = 0;
                if !fg.is_invalid() {
                    GetWindowThreadProcessId(fg, Some(&mut fg_pid));
                }
                if fg_pid == std::process::id() {
                    let wp = w_param.0 as u32;
                    let is_down = wp == WM_KEYDOWN || wp == WM_SYSKEYDOWN;
                    let is_up = wp == WM_KEYUP || wp == WM_SYSKEYUP;
                    if is_down || is_up {
                        // Suppressed modifiers never update Windows' asynchronous key state.
                        // Include our own state when forwarding Win+Shift/Ctrl/Alt shortcuts.
                        let alt = (kb.flags.0 & 0x20) != 0 || GetAsyncKeyState(0x12) < 0
                            || SUPPRESSED[0xA4].load(Ordering::Acquire)
                            || SUPPRESSED[0xA5].load(Ordering::Acquire);
                        let ctrl = GetAsyncKeyState(0x11) < 0
                            || SUPPRESSED[0xA2].load(Ordering::Acquire)
                            || SUPPRESSED[0xA3].load(Ordering::Acquire);
                        let shift = GetAsyncKeyState(0x10) < 0
                            || SUPPRESSED[0xA0].load(Ordering::Acquire)
                            || SUPPRESSED[0xA1].load(Ordering::Acquire);
                        // On key-up the modifier may already be released, so match
                        // the original key-down's recorded suppression as well.
                        let Some(held) = SUPPRESSED.get(kb.vkCode as usize) else {
                            return CallNextHookEx(None, n_code, w_param, l_param);
                        };
                        let meta = SUPPRESSED[0x5B].load(Ordering::Acquire)
                            || SUPPRESSED[0x5C].load(Ordering::Acquire);
                        let Some((code, key)) = captured_key(kb.vkCode, true, true, true) else {
                            return CallNextHookEx(None, n_code, w_param, l_param);
                        };
                        let should_capture = if is_down {
                            captured_key(kb.vkCode, alt, ctrl, meta).is_some()
                        } else {
                            held.load(Ordering::Acquire)
                        };
                        if !should_capture {
                            return CallNextHookEx(None, n_code, w_param, l_param);
                        }
                        held.store(is_down, Ordering::Release);
                        if let Some(events) = KEY_EVENTS.get() {
                            let _ = events.send(SystemKeyPayload {
                                code,
                                key,
                                pressed: is_down,
                                alt,
                                ctrl,
                                shift,
                            });
                        }
                        return LRESULT(1);
                    }
                }
            }
        }
        CallNextHookEx(None, n_code, w_param, l_param)
    }
}

#[tauri::command]
fn set_viewer_keyboard_grab(app: AppHandle, active: bool) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        if active {
            viewer_kbd_hook::ensure_started(app)?;
        }
        viewer_kbd_hook::set_grab(active);
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, active);
        Ok(())
    }
}

#[tauri::command]
fn write_local_clipboard_text(text: String) -> bool {
    #[cfg(not(target_os = "android"))]
    {
        return remoteconnect_agent::clipboard::set_clipboard_text(&text);
    }
    #[cfg(target_os = "android")]
    {
        let _ = text;
        false
    }
}

#[tauri::command]
fn write_local_clipboard_paths(paths: Vec<String>) -> bool {
    #[cfg(not(target_os = "android"))]
    { remoteconnect_agent::clipboard::set_local_desktop_clipboard_files(&paths) }
    #[cfg(target_os = "android")]
    { let _ = paths; false }
}

#[tauri::command]
fn save_clipboard_file_to_local(
    file_name: String,
    data_b64: String,
    copy_to_clipboard: bool,
) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    let safe_name: String = file_name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect();
    let final_name = if safe_name.trim().is_empty() {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("remote-file-{}", ts)
    } else {
        safe_name
    };
    let bytes = B64
        .decode(data_b64.as_bytes())
        .map_err(|e| format!("Invalid file payload: {}", e))?;

    #[cfg(not(target_os = "android"))]
    let base_dir = remoteconnect_agent::files::default_download_dir().join("RemoteConnect");
    #[cfg(target_os = "android")]
    let base_dir = std::env::temp_dir().join("RemoteConnect");

    fs::create_dir_all(&base_dir)
        .map_err(|e| format!("No se pudo crear carpeta de descargas: {}", e))?;

    let mut target = base_dir.join(&final_name);
    if target.exists() {
        let stem = target
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_string();
        let ext = target
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| format!(".{}", e))
            .unwrap_or_default();
        for idx in 1..=999 {
            let candidate = base_dir.join(format!("{} ({}){}", stem, idx, ext));
            if !candidate.exists() {
                target = candidate;
                break;
            }
        }
    }

    fs::write(&target, &bytes).map_err(|e| format!("Error guardando archivo: {}", e))?;
    let path_str = target.to_string_lossy().to_string();

    #[cfg(not(target_os = "android"))]
    if copy_to_clipboard {
        if !remoteconnect_agent::clipboard::set_local_desktop_clipboard_files(&[path_str.clone()]) {
            return Err("No se pudo colocar el archivo en el portapapeles local".into());
        }
    }

    Ok(path_str)
}

fn sanitize_local_rel_path(raw: &str) -> PathBuf {
    use std::path::{Component, Path};
    let normalized = raw.replace('\\', "/");
    let mut out = PathBuf::new();
    for segment in normalized.split('/') {
        let trimmed = segment.trim();
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            continue;
        }
        let clean: String = trimmed
            .chars()
            .map(|c| match c {
                ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
                c if c.is_control() => '_',
                _ => c,
            })
            .collect();
        let clean = clean.trim_end_matches(|c| c == '.' || c == ' ').to_string();
        if clean.is_empty() || clean == "." || clean == ".." {
            continue;
        }
        for comp in Path::new(&clean).components() {
            if let Component::Normal(os) = comp {
                out.push(os);
            }
        }
    }
    if out.as_os_str().is_empty() {
        out.push("remote-file");
    }
    out
}

fn local_download_base_dir() -> PathBuf {
    #[cfg(not(target_os = "android"))]
    {
        remoteconnect_agent::files::default_download_dir().join("RemoteConnect")
    }
    #[cfg(target_os = "android")]
    {
        std::env::temp_dir().join("RemoteConnect")
    }
}

#[tauri::command]
fn write_download_chunk(
    state: State<'_, DesktopState>,
    transfer_id: String,
    rel_path: String,
    offset: u64,
    data_b64: String,
    is_last: bool,
    is_dir: bool,
    copy_to_clipboard: bool,
    clipboard_root: Option<String>,
) -> Result<Option<String>, String> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    use std::io::{Seek, SeekFrom, Write};

    let base_dir = local_download_base_dir();
    fs::create_dir_all(&base_dir)
        .map_err(|e| format!("No se pudo crear carpeta de descargas: {}", e))?;

    let safe_rel = sanitize_local_rel_path(&rel_path);
    let dest_path = base_dir.join(&safe_rel);

    if is_dir {
        fs::create_dir_all(&dest_path)
            .map_err(|e| format!("Error creando subcarpeta: {}", e))?;
        let clip_target = if let Some(root) = clipboard_root
            .as_deref()
            .filter(|r| !r.trim().is_empty())
        {
            base_dir.join(sanitize_local_rel_path(root))
        } else {
            dest_path.clone()
        };
        let path_str = clip_target.to_string_lossy().to_string();
        #[cfg(not(target_os = "android"))]
        if copy_to_clipboard {
            if !remoteconnect_agent::clipboard::set_local_desktop_clipboard_files(&[path_str.clone()]) {
                return Err("No se pudo colocar la carpeta en el portapapeles local".into());
            }
        }
        return Ok(Some(path_str));
    }

    let bytes = if data_b64.is_empty() {
        Vec::new()
    } else {
        B64.decode(data_b64.as_bytes())
            .map_err(|e| format!("Invalid chunk payload: {}", e))?
    };

    let mut map = state.active_downloads.lock().unwrap();
    if !map.contains_key(&transfer_id) {
        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Error creando carpeta destino: {}", e))?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(offset == 0)
            .open(&dest_path)
            .map_err(|e| format!("Error abriendo archivo destino: {}", e))?;
        map.insert(
            transfer_id.clone(),
            ActiveLocalDownload {
                path: dest_path,
                file,
                cursor: 0,
            },
        );
    }

    let write_res = if let Some(active) = map.get_mut(&transfer_id) {
        (|| -> std::io::Result<()> {
            if active.cursor != offset {
                active.file.seek(SeekFrom::Start(offset))?;
                active.cursor = offset;
            }
            if !bytes.is_empty() {
                active.file.write_all(&bytes)?;
                active.cursor += bytes.len() as u64;
            }
            if is_last {
                active.file.flush()?;
            }
            Ok(())
        })()
    } else {
        Ok(())
    };

    if let Err(e) = write_res {
        map.remove(&transfer_id);
        return Err(format!("Error escribiendo archivo: {}", e));
    }

    if is_last {
        if let Some(finished) = map.remove(&transfer_id) {
            let clip_target = if let Some(root) = clipboard_root
                .as_deref()
                .filter(|r| !r.trim().is_empty())
            {
                base_dir.join(sanitize_local_rel_path(root))
            } else {
                finished.path.clone()
            };
            let path_str = clip_target.to_string_lossy().to_string();
            #[cfg(not(target_os = "android"))]
            if copy_to_clipboard {
                if safe_rel == std::path::Path::new("remote-clipboard-image.bmp") {
                    if let Ok(bmp_bytes) = fs::read(&clip_target) {
                        if !remoteconnect_agent::clipboard::set_local_desktop_clipboard_bitmap(
                            &bmp_bytes,
                        ) { return Err("No se pudo colocar la imagen en el portapapeles local".into()); }
                    } else {
                        return Err("No se pudo leer la imagen recibida".into());
                    }
                } else {
                    if !remoteconnect_agent::clipboard::set_local_desktop_clipboard_files(&[path_str.clone()]) {
                        return Err("No se pudo colocar el archivo en el portapapeles local".into());
                    }
                }
            }
            return Ok(Some(path_str));
        }
    }

    Ok(None)
}

#[tauri::command]
fn get_local_clipboard_seq() -> u32 {
    #[cfg(not(target_os = "android"))]
    {
        remoteconnect_agent::clipboard::get_local_desktop_clipboard_seq()
    }
    #[cfg(target_os = "android")]
    {
        0
    }
}

#[tauri::command]
fn read_local_clipboard_bitmap() -> Option<String> {
    #[cfg(not(target_os = "android"))]
    {
        let bytes = remoteconnect_agent::clipboard::get_local_desktop_clipboard_bitmap()?;
        Some(B64.encode(bytes))
    }
    #[cfg(target_os = "android")]
    {
        None
    }
}

#[tauri::command]
fn get_local_clipboard_paths() -> Vec<String> {
    #[cfg(not(target_os = "android"))]
    {
        remoteconnect_agent::clipboard::get_local_desktop_clipboard_paths()
    }
    #[cfg(target_os = "android")]
    {
        vec![]
    }
}

#[tauri::command]
fn read_local_clipboard_text() -> Option<String> {
    #[cfg(not(target_os = "android"))]
    {
        remoteconnect_agent::clipboard::get_clipboard_text()
    }
    #[cfg(target_os = "android")]
    {
        None
    }
}

fn walk_local_dir_recursive(
    root_abs: &std::path::Path,
    rel_prefix: &str,
    entries: &mut Vec<LocalTransferEntry>,
    total_bytes: &mut u64,
) -> Result<(), String> {
    let rd = fs::read_dir(root_abs)
        .map_err(|e| format!("No se pudo leer la carpeta '{}': {}", root_abs.display(), e))?;
    let mut children: Vec<_> = rd.flatten().collect();
    children.sort_by_key(|e| e.file_name());

    if children.is_empty() {
        entries.push(LocalTransferEntry {
            abs_path: root_abs.to_string_lossy().to_string(),
            rel_path: rel_prefix.to_string(),
            size: 0,
            is_dir: true,
        });
        return Ok(());
    }

    for child in children {
        let child_path = child.path();
        let meta = match fs::symlink_metadata(&child_path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = child.file_name().to_string_lossy().to_string();
        let child_rel = if rel_prefix.is_empty() {
            name
        } else {
            format!("{}/{}", rel_prefix, name)
        };
        if meta.is_dir() {
            walk_local_dir_recursive(&child_path, &child_rel, entries, total_bytes)?;
        } else if meta.is_file() {
            let sz = meta.len();
            *total_bytes = total_bytes.saturating_add(sz);
            entries.push(LocalTransferEntry {
                abs_path: child_path.to_string_lossy().to_string(),
                rel_path: child_rel,
                size: sz,
                is_dir: false,
            });
        }
    }
    Ok(())
}

#[tauri::command]
fn expand_local_paths(paths: Vec<String>) -> Result<ExpandedLocalBatch, String> {
    let mut roots = Vec::new();
    let mut entries = Vec::new();
    let mut total_bytes = 0u64;

    for raw in paths {
        let p = std::path::Path::new(&raw);
        let Ok(meta) = fs::metadata(p) else {
            continue;
        };
        let base_name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "item".into());
        roots.push(base_name.clone());
        if meta.is_dir() {
            walk_local_dir_recursive(p, &base_name, &mut entries, &mut total_bytes)?;
        } else if meta.is_file() {
            let sz = meta.len();
            total_bytes = total_bytes.saturating_add(sz);
            entries.push(LocalTransferEntry {
                abs_path: raw,
                rel_path: base_name,
                size: sz,
                is_dir: false,
            });
        }
    }

    Ok(ExpandedLocalBatch {
        roots,
        entries,
        total_bytes,
    })
}

#[tauri::command]
fn read_local_file_chunk(
    state: State<'_, DesktopState>,
    abs_path: String,
    offset: u64,
    length: usize,
) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    use std::io::{Read, Seek, SeekFrom};

    let mut map = state.active_local_reads.lock().unwrap();
    if !map.contains_key(&abs_path) {
        let file = std::fs::File::open(&abs_path)
            .map_err(|e| format!("No se pudo abrir '{}': {}", abs_path, e))?;
        map.insert(abs_path.clone(), ActiveLocalRead { file, cursor: 0 });
    }

    let read_res = if let Some(active) = map.get_mut(&abs_path) {
        (|| -> std::io::Result<Vec<u8>> {
            if active.cursor != offset {
                active.file.seek(SeekFrom::Start(offset))?;
                active.cursor = offset;
            }
            let cap = length.min(256 * 1024);
            let mut buf = vec![0u8; cap];
            let n = active.file.read(&mut buf)?;
            buf.truncate(n);
            active.cursor += n as u64;
            Ok(buf)
        })()
    } else {
        Ok(Vec::new())
    };

    match read_res {
        Ok(bytes) => {
            if bytes.is_empty() {
                map.remove(&abs_path);
            }
            Ok(B64.encode(&bytes))
        }
        Err(e) => {
            map.remove(&abs_path);
            Err(format!("Error leyendo archivo: {}", e))
        }
    }
}

#[tauri::command]
fn close_local_file_reader(state: State<'_, DesktopState>, abs_path: String) {
    let mut map = state.active_local_reads.lock().unwrap();
    map.remove(&abs_path);
}

#[tauri::command]
fn update_access_settings(
    state: State<'_, DesktopState>,
    pin: String,
    pin_enabled: bool,
    custom_password: Option<String>,
    custom_password_enabled: bool,
    default_permissions: SessionPermissions,
) -> AppConfig {
    let clean_pw = custom_password.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
    let clean_pin = pin.trim().to_string();
    let mut cfg = state.config.lock().unwrap();
    cfg.pin = clean_pin.clone();
    cfg.pin_enabled = pin_enabled;
    cfg.custom_password = clean_pw.clone();
    cfg.custom_password_enabled = custom_password_enabled;
    cfg.default_permissions = default_permissions;
    cfg.save();

    if let Some(handle) = state.agent.lock().unwrap().as_ref() {
        handle.update_access(
            clean_pin,
            pin_enabled,
            clean_pw,
            custom_password_enabled,
            default_permissions,
        );
    } else {
        state.send_ipc(&HeadlessIpcCmd::UpdateAccess {
            pin: clean_pin,
            pin_enabled,
            custom_password: clean_pw,
            custom_password_enabled,
            default_permissions,
        });
    }
    cfg.clone()
}

#[tauri::command]
fn regenerate_pin(state: State<'_, DesktopState>) -> AppConfig {
    let new_pin = generate_pin();
    let mut cfg = state.config.lock().unwrap();
    cfg.pin = new_pin.clone();
    {
        let pin_enabled = cfg.pin_enabled;
        let custom_pw = cfg.custom_password.clone();
        let custom_pw_enabled = cfg.custom_password_enabled;
        let perms = cfg.default_permissions;
        if let Some(handle) = state.agent.lock().unwrap().as_ref() {
            handle.update_access(new_pin, pin_enabled, custom_pw, custom_pw_enabled, perms);
        } else {
            state.send_ipc(&HeadlessIpcCmd::UpdateAccess {
                pin: new_pin,
                pin_enabled,
                custom_password: custom_pw,
                custom_password_enabled: custom_pw_enabled,
                default_permissions: perms,
            });
        }
    }
    cfg.save();
    cfg.clone()
}

#[tauri::command]
fn get_pending_approval(state: State<'_, DesktopState>) -> Option<PendingApprovalInfo> {
    state.pending_approval.lock().unwrap().clone()
}

#[tauri::command]
fn respond_incoming_request(
    app: AppHandle,
    state: State<'_, DesktopState>,
    session_id: String,
    accepted: bool,
    permissions: SessionPermissions,
) {
    {
        let mut pa = state.pending_approval.lock().unwrap();
        if pa.as_ref().map(|p| p.session_id == session_id).unwrap_or(false) {
            *pa = None;
        }
    }
    #[cfg(not(target_os = "android"))]
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.set_always_on_top(false);
    }
    let _ = &app;
    if let Some(handle) = state.agent.lock().unwrap().as_ref() {
        handle.respond_approval(session_id, accepted, permissions);
    } else {
        state.send_ipc(&HeadlessIpcCmd::RespondApproval {
            session_id,
            accepted,
            permissions,
        });
    }
}

#[tauri::command]
fn disconnect_host_session(state: State<'_, DesktopState>, session_id: String) {
    if let Some(handle) = state.agent.lock().unwrap().as_ref() {
        handle.disconnect_session(session_id);
    } else {
        state.send_ipc(&HeadlessIpcCmd::Disconnect { session_id });
    }
}

#[tauri::command]
fn save_device(state: State<'_, DesktopState>, device: SavedDevice) -> Vec<SavedDevice> {
    let mut cfg = state.config.lock().unwrap();
    if let Some(existing) = cfg.saved_devices.iter_mut().find(|d| d.id == device.id) {
        *existing = device;
    } else {
        cfg.saved_devices.push(device);
    }
    cfg.save();
    cfg.saved_devices.clone()
}

#[tauri::command]
fn remove_device(state: State<'_, DesktopState>, device_id: String) -> Vec<SavedDevice> {
    let mut cfg = state.config.lock().unwrap();
    cfg.saved_devices.retain(|d| d.id != device_id);
    cfg.save();
    cfg.saved_devices.clone()
}

/// Broadcast a Wake-on-LAN (WoL) UDP Magic Packet (`FF*6 + MAC*16`) on the local LAN
/// Returns active local private/LAN IPv4 addresses via OS routing table probes
/// (zero network packets sent). Used by the WebView viewer to synthesize companion
/// real-IP LAN host candidates alongside browser `.local` mDNS candidates so same-Wi-Fi
/// P2P connects instantly even when mDNS or router NAT hairpinning is blocked.
#[tauri::command]
fn get_local_ipv4s() -> Vec<String> {
    let mut ips: Vec<String> = Vec::new();
    let probes = [
        "1.1.1.1:80",
        "8.8.8.8:80",
        "192.168.1.1:80",
        "192.168.0.1:80",
        "10.0.0.1:80",
        "172.16.0.1:80",
    ];
    for target in probes {
        if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(std::net::SocketAddr::V4(addr)) = sock.local_addr() {
                    let ip = *addr.ip();
                    if !ip.is_loopback() && !ip.is_unspecified() && !ip.is_link_local() {
                        let s = ip.to_string();
                        if !ips.contains(&s) {
                            ips.push(s);
                        }
                    }
                }
            }
        }
    }
    ips
}

/// (ports 9 and 7) to wake up a sleeping or powered-off PC.
#[tauri::command]
fn send_wake_on_lan(mac: String) -> Result<(), String> {
    let hex_clean: String = mac
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect();
    if hex_clean.len() != 12 {
        return Err("Dirección MAC inválida (usa formato AA:BB:CC:DD:EE:FF)".into());
    }
    let mut mac_bytes = [0u8; 6];
    for i in 0..6 {
        mac_bytes[i] = u8::from_str_radix(&hex_clean[i * 2..i * 2 + 2], 16)
            .map_err(|_| "Dirección MAC inválida".to_string())?;
    }
    let mut packet = Vec::with_capacity(102);
    packet.extend_from_slice(&[0xFFu8; 6]);
    for _ in 0..16 {
        packet.extend_from_slice(&mac_bytes);
    }

    let socket = std::net::UdpSocket::bind("0.0.0.0:0")
        .map_err(|e| format!("Error abriendo socket UDP: {}", e))?;
    socket
        .set_broadcast(true)
        .map_err(|e| format!("Error habilitando broadcast UDP: {}", e))?;
    let mut sent = false;
    for addr in ["255.255.255.255:9", "255.255.255.255:7"] {
        if socket.send_to(&packet, addr).is_ok() {
            sent = true;
        }
    }
    if sent {
        Ok(())
    } else {
        Err("No se pudo enviar el paquete Wake-on-LAN en la red local".into())
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "windows")]
    if std::env::args().any(|arg| arg == "--clipboard-helper") {
        remoteconnect_agent::clipboard_bridge::run_helper();
        return;
    }
    let _ = tracing_subscriber::fmt::try_init();

    // Parse Windows Service / Headless SYSTEM Agent CLI modes before single-instance / GUI
    #[cfg(target_os = "windows")]
    {
        // Clean up any leftover `*.exe.old*` files from previous self-updates once the old process exits
        std::thread::spawn(|| {
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    for delay_ms in [1200u64, 3000u64] {
                        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                        if let Ok(entries) = std::fs::read_dir(dir) {
                            for entry in entries.flatten() {
                                let name = entry.file_name();
                                let s = name.to_string_lossy().to_ascii_lowercase();
                                if s.contains(".exe.old") {
                                    let _ = std::fs::remove_file(entry.path());
                                }
                            }
                        }
                    }
                }
            }
        });

        let args: Vec<String> = std::env::args().collect();
        let mut cfg_dir_arg: Option<String> = None;
        for i in 0..args.len() {
            if args[i] == "--config-dir" {
                if let Some(val) = args.get(i + 1) {
                    cfg_dir_arg = Some(val.clone());
                }
            }
        }
        if let Some(ref dir) = cfg_dir_arg {
            let _ = CONFIG_DIR_OVERRIDE.set(PathBuf::from(dir));
        }

        if let Some(idx) = args.iter().position(|a| a == "--apply-update") {
            if let (Some(temp), Some(target)) = (args.get(idx + 1), args.get(idx + 2)) {
                let bg = args.iter().any(|a| a == "--background");
                win_service::perform_apply_update(temp, target, bg);
            }
            return;
        }

        if args.iter().any(|a| a == "--install-service") {
            let dir = cfg_dir_arg.unwrap_or_else(|| ".".into());
            win_service::perform_install_service(&dir);
            return;
        }

        if args.iter().any(|a| a == "--uninstall-service") {
            win_service::perform_uninstall_service();
            return;
        }

        if args.iter().any(|a| a == "--service") {
            let dir = cfg_dir_arg.unwrap_or_else(|| ".".into());
            win_service::run_service_dispatcher(dir);
            return;
        }

        if args.iter().any(|a| a == "--headless-agent") {
            let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
            rt.block_on(async {
                let mut cfg = AppConfig::load_or_create();
                let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AgentEvent>();
                let handle = start_agent(
                    AgentConfig {
                        server_url: cfg.server_url.clone(),
                        device_id: cfg.device_id.clone(),
                        device_name: cfg.device_name.clone(),
                        pin: cfg.pin.clone(),
                        pin_enabled: cfg.pin_enabled,
                        custom_password: cfg.custom_password.clone(),
                        custom_password_enabled: cfg.custom_password_enabled,
                        default_permissions: cfg.default_permissions,
                        auto_accept: false,
                        auth_token: cfg.auth_token.clone(),
                        custom_turn_urls: Some(cfg.preferences.turn_urls.clone())
                            .filter(|s| !s.trim().is_empty()),
                        custom_turn_username: Some(cfg.preferences.turn_username.clone())
                            .filter(|s| !s.trim().is_empty()),
                        custom_turn_credential: Some(cfg.preferences.turn_credential.clone())
                            .filter(|s| !s.trim().is_empty()),
                        force_turn_relay: cfg.preferences.force_turn_relay,
                    },
                    ev_tx,
                );
                // Localhost-only IPC bridge (127.0.0.1:47829) so the interactive Desktop UI,
                // System Tray, and Floating Widget stay 100% synced with the LocalSystem service!
                let (bcast_tx, _) = tokio::sync::broadcast::channel::<String>(64);
                let active_list: std::sync::Arc<Mutex<Vec<(String, String)>>> =
                    std::sync::Arc::new(Mutex::new(Vec::new()));
                let pending_list: std::sync::Arc<Mutex<Vec<(String, String)>>> =
                    std::sync::Arc::new(Mutex::new(Vec::new()));
                {
                    let bcast_srv = bcast_tx.clone();
                    let active_srv = active_list.clone();
                    let pending_srv = pending_list.clone();
                    let handle_srv = handle.clone();
                    tokio::spawn(async move {
                        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
                        if let Ok(listener) = tokio::net::TcpListener::bind(HEADLESS_IPC_ADDR).await {
                            while let Ok((stream, _)) = listener.accept().await {
                                let mut rx = bcast_srv.subscribe();
                                let snapshot = active_srv.lock().unwrap().clone();
                                let pending_snapshot = pending_srv.lock().unwrap().clone();
                                let pending_cmd = pending_srv.clone();
                                let h = handle_srv.clone();
                                tokio::spawn(async move {
                                    let (rd, mut wr) = stream.into_split();
                                    // Announce exact service binary version so GUI detects stale services immediately
                                    let hello = format!(
                                        "{{\"event\":\"service_hello\",\"version\":\"{}\"}}\n",
                                        env!("CARGO_PKG_VERSION")
                                    );
                                    if wr.write_all(hello.as_bytes()).await.is_err() {
                                        return;
                                    }
                                    // Replay any currently active sessions immediately
                                    for (sid, vname) in snapshot {
                                        let ev = AgentEvent::SessionStarted {
                                            session_id: sid,
                                            viewer_name: vname,
                                        };
                                        if let Ok(mut line) = serde_json::to_string(&ev) {
                                            line.push('\n');
                                            if wr.write_all(line.as_bytes()).await.is_err() {
                                                return;
                                            }
                                        }
                                    }
                                    // Replay any pending approval requests immediately so the GUI never misses a modal
                                    for (sid, vname) in pending_snapshot {
                                        let ev = AgentEvent::IncomingRequest {
                                            session_id: sid,
                                            viewer_name: vname,
                                        };
                                        if let Ok(mut line) = serde_json::to_string(&ev) {
                                            line.push('\n');
                                            if wr.write_all(line.as_bytes()).await.is_err() {
                                                return;
                                            }
                                        }
                                    }
                                    let mut lines = BufReader::new(rd).lines();
                                    loop {
                                        tokio::select! {
                                            ev_res = rx.recv() => {
                                                match ev_res {
                                                    Ok(mut line) => {
                                                        line.push('\n');
                                                        if wr.write_all(line.as_bytes()).await.is_err() {
                                                            break;
                                                        }
                                                    }
                                                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                                                    Err(_) => break,
                                                }
                                            }
                                            cmd_res = lines.next_line() => {
                                                match cmd_res {
                                                    Ok(Some(line)) => {
                                                        if let Ok(cmd) = serde_json::from_str::<HeadlessIpcCmd>(&line) {
                                                            match cmd {
                                                                HeadlessIpcCmd::Disconnect { session_id } => {
                                                                    h.disconnect_session(session_id);
                                                                }
                                                                HeadlessIpcCmd::Voice { session_id, action } => {
                                                                    h.voice_control(session_id, action);
                                                                }
                                                                HeadlessIpcCmd::Chat { session_id, sender, text } => {
                                                                    h.send_chat(session_id, sender, text);
                                                                }
                                                                HeadlessIpcCmd::RespondApproval {
                                                                    session_id,
                                                                    accepted,
                                                                    permissions,
                                                                } => {
                                                                    pending_cmd
                                                                        .lock()
                                                                        .unwrap()
                                                                        .retain(|(s, _)| s != &session_id);
                                                                    h.respond_approval(
                                                                        session_id,
                                                                        accepted,
                                                                        permissions,
                                                                    );
                                                                }
                                                                HeadlessIpcCmd::UpdateAccess {
                                                                    pin,
                                                                    pin_enabled,
                                                                    custom_password,
                                                                    custom_password_enabled,
                                                                    default_permissions,
                                                                } => {
                                                                    h.update_access(
                                                                        pin,
                                                                        pin_enabled,
                                                                        custom_password,
                                                                        custom_password_enabled,
                                                                        default_permissions,
                                                                    );
                                                                }
                                                            }
                                                        }
                                                    }
                                                    _ => break,
                                                }
                                            }
                                        }
                                    }
                                });
                            }
                        }
                    });
                }

                // Forward all events to local UI clients and periodically sync PIN/password edits
                let mut reload_interval = tokio::time::interval(std::time::Duration::from_secs(1));
                loop {
                    tokio::select! {
                        Some(ev) = ev_rx.recv() => {
                            match &ev {
                                AgentEvent::IncomingRequest { session_id, viewer_name } => {
                                    let mut plist = pending_list.lock().unwrap();
                                    plist.retain(|(s, v)| s != session_id && v != viewer_name);
                                    plist.push((session_id.clone(), viewer_name.clone()));
                                }
                                AgentEvent::SessionStarted { session_id, viewer_name } => {
                                    pending_list
                                        .lock()
                                        .unwrap()
                                        .retain(|(s, v)| s != session_id && v != viewer_name);
                                    let mut list = active_list.lock().unwrap();
                                    list.retain(|(s, _)| s != session_id);
                                    list.push((session_id.clone(), viewer_name.clone()));
                                    drop(list);
                                    // Security: auto-rotate temporary 6-digit PIN on every connection
                                    // while keeping permanent custom_password intact for direct connect!
                                    let new_pin = generate_pin();
                                    cfg.pin = new_pin.clone();
                                    cfg.save();
                                    handle.update_access(
                                        new_pin,
                                        cfg.pin_enabled,
                                        cfg.custom_password.clone(),
                                        cfg.custom_password_enabled,
                                        cfg.default_permissions,
                                    );
                                }
                                AgentEvent::SessionEnded { session_id, .. } => {
                                    pending_list.lock().unwrap().retain(|(s, _)| s != session_id);
                                    active_list.lock().unwrap().retain(|(s, _)| s != session_id);
                                }
                                _ => {}
                            }
                            if let Ok(line) = serde_json::to_string(&ev) {
                                let _ = bcast_tx.send(line);
                            }
                        }
                        _ = reload_interval.tick() => {
                            let latest = AppConfig::load_or_create();
                            if latest.pin != cfg.pin
                                || latest.pin_enabled != cfg.pin_enabled
                                || latest.custom_password != cfg.custom_password
                                || latest.custom_password_enabled != cfg.custom_password_enabled
                            {
                                cfg = latest;
                                handle.update_access(
                                    cfg.pin.clone(),
                                    cfg.pin_enabled,
                                    cfg.custom_password.clone(),
                                    cfg.custom_password_enabled,
                                    cfg.default_permissions,
                                );
                            }
                        }
                    }
                }
            });
            return;
        }
    }

    // Clean up leftover .exe.old from a previous automatic update on Windows
    #[cfg(target_os = "windows")]
    if let Ok(exe) = std::env::current_exe() {
        let old_exe = exe.with_extension("exe.old");
        if old_exe.exists() {
            let _ = fs::remove_file(&old_exe);
        }
    }

    #[allow(unused_mut)]
    let mut initial_cfg = AppConfig::load_or_create();

    #[cfg(not(target_os = "android"))]
    let start_in_background = {
        let args: Vec<String> = std::env::args().collect();
        let bg = args.iter().any(|a| a == "--background");
        if !single_instance::acquire_or_notify(bg) {
            return;
        }
        #[cfg(target_os = "windows")]
        std::thread::spawn(|| {
            if let Err(error) = shortcut::refresh_after_installation() {
                tracing::warn!("No se pudo actualizar el acceso directo: {}", error);
            }
        });
        let force_native_flag = args.iter().any(|a| a == "--native");
        let force_webview_flag = args.iter().any(|a| a == "--webview");

        // Enable Windows auto-start automatically on first launch (can be toggled anytime in UI)
        if !initial_cfg.autostart_initialized {
            let _ = autostart::set_enabled(true);
            initial_cfg.autostart_initialized = true;
            initial_cfg.save();
        } else if autostart::is_enabled() {
            // Keep registry path updated in case the portable exe was moved/replaced
            let _ = autostart::set_enabled(true);
        }

        // Automatically install/start the Windows LocalSystem service on interactive launch
        // whenever it is not yet running, so Lock Screen / PIN / UAC control works out-of-the-box.
        #[cfg(target_os = "windows")]
        if !bg && !win_service::is_service_running() {
            if !initial_cfg.service_initialized {
                initial_cfg.service_initialized = true;
                initial_cfg.save();
            }
            if let Some(cfg_dir) = AppConfig::config_path().parent() {
                if win_service::install_service_elevated(cfg_dir).is_ok() {
                    for _ in 0..18 {
                        if win_service::is_service_running() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(200));
                    }
                }
            }
        }

        // Determine whether to launch the native GPU UI (either by user preference/flag
        // or automatically when Microsoft Edge WebView2 Runtime is not installed).
        let use_native_ui = if force_native_flag {
            true
        } else if force_webview_flag {
            !webview2_check::is_installed()
        } else {
            initial_cfg.preferences.ui_mode == "native" || !webview2_check::is_installed()
        };

        if use_native_ui {
            single_instance::spawn_reveal_listener(|| {
                single_instance::reveal_native_window();
            });
            native_ui::run_native_fallback(initial_cfg, bg);
            return;
        }
        bg
    };

    // Tao registers Raw Input by default on Windows. While a WebView is focused,
    // that registration can prevent WH_KEYBOARD_LL callbacks from reaching our
    // remote-viewer hook. Always removes Tao's raw-input registration on Windows;
    // normal window and WebView keyboard/mouse events continue to work.
    let builder = tauri::Builder::default()
        .device_event_filter(tauri::DeviceEventFilter::Always)
        .manage(DesktopState {
            config: Mutex::new(initial_cfg),
            agent: Mutex::new(None),
            ipc_cmd_tx: Mutex::new(None),
            agent_status: Mutex::new("offline".into()),
            active_sessions: Mutex::new(vec![]),
            pending_approval: Mutex::new(None),
            voice_active: AtomicBool::new(false),
            viewer_active: AtomicBool::new(false),
            viewer_mic_active: std::sync::Arc::new(AtomicBool::new(false)),
            viewer_mic_muted: std::sync::Arc::new(AtomicBool::new(false)),
            active_downloads: Mutex::new(std::collections::HashMap::new()),
            active_local_reads: Mutex::new(std::collections::HashMap::new()),
        })
        .setup(move |app| {
            // Only override config dir on Android (where ProjectDirs returns None).
            // On desktop, ProjectDirs is used consistently both before and inside Tauri setup.
            #[cfg(target_os = "android")]
            if let Ok(app_cfg_dir) = app.path().app_config_dir() {
                let _ = CONFIG_DIR_OVERRIDE.set(app_cfg_dir);
                let reloaded = AppConfig::load_or_create();
                let st = app.state::<DesktopState>();
                *st.config.lock().unwrap() = reloaded;
            }

            #[cfg(not(target_os = "android"))]
            {
                // 1. Setup System Tray icon + menu
                let open_item =
                    MenuItem::with_id(app, "open", "Abrir RemoteConnect", true, None::<&str>)?;
                let widget_item = MenuItem::with_id(
                    app,
                    "show_widget",
                    "Mostrar widget flotante",
                    true,
                    None::<&str>,
                )?;
                let voice_item = MenuItem::with_id(
                    app,
                    "toggle_voice",
                    "Llamada de voz (Iniciar / Colgar)",
                    true,
                    None::<&str>,
                )?;
                let chat_item =
                    MenuItem::with_id(app, "open_chat", "Abrir chat P2P", true, None::<&str>)?;
                let disc_item = MenuItem::with_id(
                    app,
                    "disconnect_all",
                    "Desconectar sesión activa",
                    true,
                    None::<&str>,
                )?;
                let quit_item =
                    MenuItem::with_id(app, "quit", "Salir completamente", true, None::<&str>)?;
                let menu = Menu::with_items(
                    app,
                    &[
                        &open_item,
                        &widget_item,
                        &voice_item,
                        &chat_item,
                        &disc_item,
                        &quit_item,
                    ],
                )?;

                let mut tray_builder = TrayIconBuilder::with_id("main-tray")
                    .tooltip("RemoteConnect — Disponible en segundo plano")
                    .menu(&menu)
                    .show_menu_on_left_click(false)
                    .on_menu_event(|app, event| match event.id.as_ref() {
                        "open" => reveal_main_window(app),
                        "show_widget" => show_or_create_host_widget(app),
                        "toggle_voice" => {
                            show_or_create_host_widget(app);
                            if let Some(st) = app.try_state::<DesktopState>() {
                                let first_sid = st
                                    .active_sessions
                                    .lock()
                                    .unwrap()
                                    .first()
                                    .map(|s| s.session_id.clone());
                                if let Some(sid) = first_sid {
                                    let action = if st.voice_active.load(Ordering::Relaxed) {
                                        "end"
                                    } else {
                                        "start"
                                    };
                                    if let Some(h) = st.agent.lock().unwrap().as_ref() {
                                        h.voice_control(sid, action.into());
                                    } else {
                                        st.send_ipc(&HeadlessIpcCmd::Voice {
                                            session_id: sid,
                                            action: action.into(),
                                        });
                                    }
                                }
                            }
                        }
                        "open_chat" => {
                            show_or_create_host_widget(app);
                            let _ = app.emit("widget-open-chat", ());
                        }
                        "disconnect_all" => {
                            if let Some(st) = app.try_state::<DesktopState>() {
                                let sids: Vec<String> = st
                                    .active_sessions
                                    .lock()
                                    .unwrap()
                                    .iter()
                                    .map(|s| s.session_id.clone())
                                    .collect();
                                for sid in sids {
                                    if let Some(h) = st.agent.lock().unwrap().as_ref() {
                                        h.disconnect_session(sid);
                                    } else {
                                        st.send_ipc(&HeadlessIpcCmd::Disconnect {
                                            session_id: sid,
                                        });
                                    }
                                }
                            }
                        }
                        "quit" => {
                            if let Some(st) = app.try_state::<DesktopState>() {
                                if let Some(agent) = st.agent.lock().unwrap().take() {
                                    agent.stop();
                                }
                            }
                            app.exit(0);
                        }
                        _ => {}
                    })
                    .on_tray_icon_event(|tray, event| {
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = event
                        {
                            reveal_main_window(tray.app_handle());
                        }
                    });

                if let Some(icon) = app.default_window_icon().cloned() {
                    tray_builder = tray_builder.icon(icon);
                }
                let _ = tray_builder.build(app)?;

                // Listen for secondary instance launch attempts -> reveal existing window
                let app_for_reveal = app.handle().clone();
                single_instance::spawn_reveal_listener(move || {
                    reveal_main_window(&app_for_reveal);
                });

                // 2. Show main window only when NOT launched with --background
                if !start_in_background {
                    reveal_main_window(app.handle());
                }
            }

            // 3. Start embedded host agent on desktop (no-op on Android viewer)
            let state = app.state::<DesktopState>();
            spawn_embedded_agent(app.handle(), &state);
            Ok(())
        });

    #[cfg(not(target_os = "android"))]
    let builder = builder.on_window_event(|window, event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            if window.label() == "host-widget" {
                api.prevent_close();
                let _ = window.hide();
            } else if window.label() == "main" {
                let minimize = window
                    .app_handle()
                    .try_state::<DesktopState>()
                    .map(|st| st.config.lock().unwrap().preferences.minimize_to_tray)
                    .unwrap_or(true);
                if minimize {
                    api.prevent_close();
                    let _ = window.hide();
                } else if let Some(st) = window.app_handle().try_state::<DesktopState>() {
                    if let Some(agent) = st.agent.lock().unwrap().take() {
                        agent.stop();
                    }
                    window.app_handle().exit(0);
                }
            }
        }
    });

    builder
        .invoke_handler(tauri::generate_handler![
            check_latest_release,
            get_app_version,
            get_system_service_status,
            install_system_service,
            uninstall_system_service,
            has_desktop_shortcut,
            create_desktop_shortcut,
            install_windows_update,
            get_config,
            get_agent_status,
            get_active_host_sessions,
            get_autostart,
            set_autostart,
            set_viewer_mode,
            show_main_window,
            set_phone_window_mode,
            hide_widget_window,
            resize_widget_window,
            voice_call_control,
            send_host_chat,
            start_viewer_mic,
            stop_viewer_mic,
            set_viewer_mic_muted,
            update_preferences,
            save_recording_file,
            open_folder,
            relaunch_with_ui_mode,
            update_server_settings,
            update_access_settings,
            regenerate_pin,
            set_viewer_keyboard_grab,
            write_local_clipboard_text,
            write_local_clipboard_paths,
            read_local_clipboard_text,
            save_clipboard_file_to_local,
            write_download_chunk,
            get_local_clipboard_seq,
            read_local_clipboard_bitmap,
            get_local_clipboard_paths,
            expand_local_paths,
            read_local_file_chunk,
            close_local_file_reader,
            get_pending_approval,
            respond_incoming_request,
            disconnect_host_session,
            save_device,
            remove_device,
            send_wake_on_lan,
            get_local_ipv4s,
        ])
        .run(tauri::generate_context!())
        .expect("error while running RemoteConnect application");
}
