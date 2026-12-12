import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  DEFAULT_PERMISSIONS,
  DEFAULT_PREFERENCES,
  type ActiveHostSession,
  type AgentEvent,
  type AppConfig,
  type SavedDevice,
  type SessionPermissions,
  type UserPreferences,
} from "../types";

export function isTauriEnv(): boolean {
  return (
    typeof window !== "undefined" &&
    ("__TAURI_INTERNALS__" in window || "__TAURI__" in window)
  );
}

const STORAGE_KEY = "remoteconnect_web_config_v2";

function defaultWebServerUrl(): string {
  if (typeof window !== "undefined" && window.location.hostname !== "localhost" && window.location.hostname !== "127.0.0.1") {
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    return `${proto}//${window.location.host}/ws`;
  }
  return "wss://remote.2mail.us/ws";
}

function loadWebConfig(): AppConfig {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (raw) return JSON.parse(raw) as AppConfig;
  } catch {
    // ignore
  }
  const fallback: AppConfig = {
    device_id: "000000000",
    device_name: "Web-Viewer",
    pin: "------",
    pin_enabled: false,
    custom_password: null,
    custom_password_enabled: false,
    default_permissions: { ...DEFAULT_PERMISSIONS },
    server_url: defaultWebServerUrl(),
    auth_token: null,
    saved_devices: [],
  };
  localStorage.setItem(STORAGE_KEY, JSON.stringify(fallback));
  return fallback;
}

function saveWebConfig(cfg: AppConfig) {
  localStorage.setItem(STORAGE_KEY, JSON.stringify(cfg));
}

export async function getConfig(): Promise<AppConfig> {
  if (isTauriEnv()) {
    return invoke<AppConfig>("get_config");
  }
  return loadWebConfig();
}

export async function getAgentStatus(): Promise<string> {
  if (isTauriEnv()) {
    return invoke<string>("get_agent_status");
  }
  return "web-only";
}

export async function updateServerSettings(
  serverUrl: string,
  authToken: string | null,
  deviceName: string
): Promise<AppConfig> {
  if (isTauriEnv()) {
    return invoke<AppConfig>("update_server_settings", {
      serverUrl,
      authToken,
      deviceName,
    });
  }
  const cfg = loadWebConfig();
  cfg.server_url = serverUrl;
  cfg.auth_token = authToken?.trim() ? authToken.trim() : null;
  cfg.device_name = deviceName;
  saveWebConfig(cfg);
  return cfg;
}

export async function updateAccessSettings(params: {
  pin: string;
  pinEnabled: boolean;
  customPassword: string | null;
  customPasswordEnabled: boolean;
  defaultPermissions: SessionPermissions;
}): Promise<AppConfig> {
  if (isTauriEnv()) {
    return invoke<AppConfig>("update_access_settings", {
      pin: params.pin,
      pinEnabled: params.pinEnabled,
      customPassword: params.customPassword,
      customPasswordEnabled: params.customPasswordEnabled,
      defaultPermissions: params.defaultPermissions,
    });
  }
  const cfg = loadWebConfig();
  cfg.pin = params.pin;
  cfg.pin_enabled = params.pinEnabled;
  cfg.custom_password = params.customPassword;
  cfg.custom_password_enabled = params.customPasswordEnabled;
  cfg.default_permissions = params.defaultPermissions;
  saveWebConfig(cfg);
  return cfg;
}

export async function regeneratePin(): Promise<AppConfig> {
  if (isTauriEnv()) {
    return invoke<AppConfig>("regenerate_pin");
  }
  return loadWebConfig();
}

export async function getPendingApproval(): Promise<{ session_id: string; viewer_name: string } | null> {
  if (!isTauriEnv()) return null;
  try {
    return await invoke<{ session_id: string; viewer_name: string } | null>("get_pending_approval");
  } catch {
    return null;
  }
}

export async function respondIncomingRequest(
  sessionId: string,
  accepted: boolean,
  permissions: SessionPermissions
): Promise<void> {
  if (isTauriEnv()) {
    await invoke("respond_incoming_request", { sessionId, accepted, permissions });
  }
}

export async function disconnectHostSession(sessionId: string): Promise<void> {
  if (isTauriEnv()) {
    await invoke("disconnect_host_session", { sessionId });
  }
}

export async function saveDevice(device: SavedDevice): Promise<SavedDevice[]> {
  if (isTauriEnv()) {
    return invoke<SavedDevice[]>("save_device", { device });
  }
  const cfg = loadWebConfig();
  const idx = cfg.saved_devices.findIndex((d) => d.id === device.id);
  if (idx >= 0) cfg.saved_devices[idx] = device;
  else cfg.saved_devices.push(device);
  saveWebConfig(cfg);
  return cfg.saved_devices;
}

export async function removeDevice(deviceId: string): Promise<SavedDevice[]> {
  if (isTauriEnv()) {
    return invoke<SavedDevice[]>("remove_device", { deviceId });
  }
  const cfg = loadWebConfig();
  cfg.saved_devices = cfg.saved_devices.filter((d) => d.id !== deviceId);
  saveWebConfig(cfg);
  return cfg.saved_devices;
}

export async function sendWakeOnLan(mac: string): Promise<void> {
  if (!isTauriEnv()) {
    throw new Error("Wake-on-LAN requiere la app de escritorio o Android");
  }
  await invoke("send_wake_on_lan", { mac });
}

export async function onAgentEvent(
  cb: (ev: AgentEvent) => void
): Promise<UnlistenFn> {
  if (isTauriEnv()) {
    return listen<AgentEvent>("agent-event", (event) => cb(event.payload));
  }
  return () => {};
}

export async function getAutostart(): Promise<boolean> {
  if (isTauriEnv()) {
    return invoke<boolean>("get_autostart");
  }
  return false;
}

export async function setAutostart(enabled: boolean): Promise<boolean> {
  if (isTauriEnv()) {
    return invoke<boolean>("set_autostart", { enabled });
  }
  return false;
}

export async function getActiveHostSessions(): Promise<ActiveHostSession[]> {
  if (isTauriEnv()) {
    return invoke<ActiveHostSession[]>("get_active_host_sessions");
  }
  return [];
}

export async function setViewerMode(active: boolean): Promise<void> {
  if (isTauriEnv()) {
    await invoke("set_viewer_mode", { active }).catch(() => {});
  }
}

export async function showMainWindow(): Promise<void> {
  if (isTauriEnv()) {
    await invoke("show_main_window").catch(() => {});
  }
}

export async function setPhoneWindowMode(
  active: boolean,
  aspect: number
): Promise<void> {
  if (isTauriEnv()) {
    await invoke("set_phone_window_mode", { active, aspect }).catch(() => {});
  }
}

export async function hideWidgetWindow(): Promise<void> {
  if (isTauriEnv()) {
    await invoke("hide_widget_window").catch(() => {});
  }
}

export async function resizeWidgetWindow(
  width: number,
  height: number
): Promise<"up" | "down"> {
  if (isTauriEnv()) {
    const dir = await invoke<string>("resize_widget_window", { width, height }).catch(() => "up");
    return dir === "down" ? "down" : "up";
  }
  return "up";
}

export async function voiceCallControl(
  sessionId: string,
  action: "start" | "accept" | "end" | "mute" | "unmute"
): Promise<void> {
  if (isTauriEnv()) {
    await invoke("voice_call_control", { sessionId, action }).catch(() => {});
  }
}

export async function sendHostChat(sessionId: string, text: string): Promise<void> {
  if (isTauriEnv()) {
    await invoke("send_host_chat", { sessionId, text }).catch(() => {});
  }
}

export async function startViewerMic(): Promise<boolean> {
  if (isTauriEnv()) {
    return invoke<boolean>("start_viewer_mic").catch(() => false);
  }
  return false;
}

export async function stopViewerMic(): Promise<void> {
  if (isTauriEnv()) {
    await invoke("stop_viewer_mic").catch(() => {});
  }
}

export async function setViewerMicMuted(muted: boolean): Promise<void> {
  if (isTauriEnv()) {
    await invoke("set_viewer_mic_muted", { muted }).catch(() => {});
  }
}

export async function onViewerMicPcm(
  cb: (chunk: { sample_rate: number; channels: number; pcm_b64: string }) => void
): Promise<() => void> {
  if (isTauriEnv()) {
    return listen<{ sample_rate: number; channels: number; pcm_b64: string }>(
      "viewer-mic-pcm",
      (event) => cb(event.payload)
    );
  }
  return () => {};
}

export async function onPreferencesUpdated(
  cb: (prefs: UserPreferences) => void
): Promise<() => void> {
  if (isTauriEnv()) {
    return listen<UserPreferences>("preferences-updated", (event) => cb(event.payload));
  }
  return () => {};
}

export async function onConfigUpdated(
  cb: (cfg: AppConfig) => void
): Promise<() => void> {
  if (isTauriEnv()) {
    return listen<AppConfig>("config-updated", (event) => cb(event.payload));
  }
  return () => {};
}

export async function updatePreferences(
  preferences: UserPreferences
): Promise<AppConfig> {
  if (isTauriEnv()) {
    return invoke<AppConfig>("update_preferences", { preferences });
  }
  const cfg = loadWebConfig();
  cfg.preferences = { ...DEFAULT_PREFERENCES, ...preferences };
  saveWebConfig(cfg);
  return cfg;
}

export async function saveRecordingFile(
  fileName: string,
  dataB64: string
): Promise<string> {
  if (isTauriEnv()) {
    return invoke<string>("save_recording_file", { fileName, dataB64 });
  }
  throw new Error("saveRecordingFile only available in desktop app");
}

export async function openFolder(path: string): Promise<void> {
  if (isTauriEnv()) {
    await invoke("open_folder", { path });
  }
}

export async function relaunchWithUiMode(
  uiMode: "auto" | "webview" | "native"
): Promise<void> {
  if (isTauriEnv()) {
    await invoke("relaunch_with_ui_mode", { uiMode });
  }
}

export interface LatestReleaseInfo {
  current_version: string;
  latest_tag: string;
  has_update: boolean;
  windows_url: string;
  android_url: string;
}

export async function checkLatestRelease(): Promise<LatestReleaseInfo | null> {
  if (isTauriEnv()) {
    try {
      return await invoke<LatestReleaseInfo>("check_latest_release");
    } catch {
      return null;
    }
  }
  return null;
}

export async function getAppVersion(): Promise<string> {
  if (isTauriEnv()) {
    return invoke<string>("get_app_version").catch(() => "0.1.20");
  }
  return "0.1.21";
}

export async function hasDesktopShortcut(): Promise<boolean> {
  if (isTauriEnv()) {
    return invoke<boolean>("has_desktop_shortcut").catch(() => true);
  }
  return true;
}

export async function createDesktopShortcut(): Promise<string> {
  if (isTauriEnv()) {
    return invoke<string>("create_desktop_shortcut");
  }
  throw new Error("Solo disponible en escritorio");
}

export async function installWindowsUpdate(downloadUrl: string): Promise<void> {
  if (isTauriEnv()) {
    await invoke("install_windows_update", { downloadUrl });
  }
}

export function serverWsToHttpBase(serverUrl: string): string | null {
  try {
    const u = new URL(serverUrl);
    u.protocol = u.protocol === "wss:" ? "https:" : "http:";
    u.pathname = u.pathname.replace(/\/ws\/?$/, "");
    u.search = "";
    u.hash = "";
    return u.toString().replace(/\/$/, "");
  } catch {
    return null;
  }
}

export interface DeviceOnlineInfo {
  online: boolean;
  device_name?: string | null;
  os?: string | null;
}

export async function fetchDeviceOnlineStatus(
  serverUrl: string,
  deviceId: string
): Promise<DeviceOnlineInfo | null> {
  const base = serverWsToHttpBase(serverUrl);
  if (!base) return null;
  try {
    const res = await fetch(`${base}/api/devices/${encodeURIComponent(deviceId)}/status`, {
      cache: "no-store",
    });
    if (!res.ok) return null;
    const data = (await res.json()) as DeviceOnlineInfo;
    return {
      online: Boolean(data.online),
      device_name: data.device_name ?? null,
      os: data.os ?? null,
    };
  } catch {
    return null;
  }
}

export async function getSystemServiceStatus(): Promise<[boolean, boolean]> {
  if (!isTauriEnv()) return [false, false];
  return invoke<[boolean, boolean]>("get_system_service_status");
}

export async function installSystemService(): Promise<void> {
  if (!isTauriEnv()) return;
  await invoke("install_system_service");
}

export async function uninstallSystemService(): Promise<void> {
  if (!isTauriEnv()) return;
  await invoke("uninstall_system_service");
}

export async function writeLocalClipboardText(text: string): Promise<boolean> {
  if (!isTauriEnv()) return false;
  try {
    return await invoke<boolean>("write_local_clipboard_text", { text });
  } catch {
    return false;
  }
}

export async function writeLocalClipboardPaths(paths: string[]): Promise<boolean> {
  if (!isTauriEnv()) return false;
  try {
    return await invoke<boolean>("write_local_clipboard_paths", { paths });
  } catch {
    return false;
  }
}

export async function readLocalClipboardText(): Promise<string | null> {
  if (!isTauriEnv()) return null;
  try {
    return await invoke<string | null>("read_local_clipboard_text");
  } catch {
    return null;
  }
}

export async function saveClipboardFileToLocal(
  fileName: string,
  dataB64: string,
  copyToClipboard = true
): Promise<string> {
  return invoke<string>("save_clipboard_file_to_local", {
    fileName,
    dataB64,
    copyToClipboard,
  });
}

export async function writeDownloadChunk(params: {
  transferId: string;
  relPath: string;
  offset: number;
  dataB64: string;
  isLast: boolean;
  isDir: boolean;
  copyToClipboard: boolean;
  clipboardRoot?: string | null;
}): Promise<string | null> {
  return invoke<string | null>("write_download_chunk", {
    transferId: params.transferId,
    relPath: params.relPath,
    offset: params.offset,
    dataB64: params.dataB64,
    isLast: params.isLast,
    isDir: params.isDir,
    copyToClipboard: params.copyToClipboard,
    clipboardRoot: params.clipboardRoot ?? null,
  });
}

export async function getLocalClipboardSeq(): Promise<number> {
  if (!isTauriEnv()) return 0;
  try {
    return await invoke<number>("get_local_clipboard_seq");
  } catch {
    return 0;
  }
}

export async function readLocalClipboardBitmap(): Promise<string | null> {
  if (!isTauriEnv()) return null;
  try {
    return await invoke<string | null>("read_local_clipboard_bitmap");
  } catch {
    return null;
  }
}

export async function getLocalClipboardPaths(): Promise<string[]> {
  if (!isTauriEnv()) return [];
  try {
    return await invoke<string[]>("get_local_clipboard_paths");
  } catch {
    return [];
  }
}

export async function expandLocalPaths(paths: string[]): Promise<{
  roots: string[];
  entries: { abs_path: string; rel_path: string; size: number; is_dir: boolean }[];
  total_bytes: number;
}> {
  return invoke("expand_local_paths", { paths });
}

export async function readLocalFileChunk(
  absPath: string,
  offset: number,
  length: number
): Promise<string> {
  return invoke<string>("read_local_file_chunk", { absPath, offset, length });
}

export async function closeLocalFileReader(absPath: string): Promise<void> {
  if (!isTauriEnv()) return;
  try {
    await invoke("close_local_file_reader", { absPath });
  } catch {
    // ignore
  }
}

// Serialize state transitions: an earlier activation must not finish after a
// later deactivation (or vice versa) when focus and tabs change quickly.
let viewerKeyboardGrabQueue: Promise<void> = Promise.resolve();

export function setViewerKeyboardGrab(active: boolean): Promise<boolean> {
  if (!isTauriEnv()) return Promise.resolve(false);
  const result = viewerKeyboardGrabQueue.then(async () => {
    try {
      await invoke("set_viewer_keyboard_grab", { active });
      return true;
    } catch (error) {
      console.warn("No se pudo cambiar la captura de teclado:", error);
      return false;
    }
  });
  viewerKeyboardGrabQueue = result.then(() => undefined);
  return result;
}

export async function onViewerSystemKey(
  cb: (ev: { code: string; key: string; pressed: boolean; alt: boolean; ctrl: boolean; shift: boolean }) => void
): Promise<UnlistenFn> {
  if (!isTauriEnv()) return () => {};
  return listen<{ code: string; key: string; pressed: boolean; alt: boolean; ctrl: boolean; shift: boolean }>(
    "viewer-system-key",
    (event) => cb(event.payload)
  );
}

/**
 * Discover active local LAN IPv4 addresses on Android (via Kotlin NetworkInterface bridge)
 * or Desktop/Android Tauri (via Rust UDP routing probe). Returns an empty array in plain web browsers.
 */
export async function getLocalIpv4s(): Promise<string[]> {
  const out = new Set<string>();
  const addIfValid = (raw: unknown) => {
    if (typeof raw !== "string") return;
    const ip = raw.trim();
    if (/^\d{1,3}(?:\.\d{1,3}){3}$/.test(ip) && !ip.startsWith("127.") && !ip.startsWith("169.254.") && ip !== "0.0.0.0") {
      out.add(ip);
    }
  };
  try {
    const androidNet = (window as unknown as { AndroidNetwork?: { getLocalIpv4s?: () => string } })
      .AndroidNetwork;
    if (androidNet?.getLocalIpv4s) {
      const parsed = JSON.parse(androidNet.getLocalIpv4s());
      if (Array.isArray(parsed)) {
        for (const ip of parsed) addIfValid(ip);
      }
    }
  } catch {
    // ignore
  }
  if (isTauriEnv()) {
    try {
      const rustIps = await invoke<string[]>("get_local_ipv4s");
      if (Array.isArray(rustIps)) {
        for (const ip of rustIps) addIfValid(ip);
      }
    } catch {
      // ignore
    }
  }
  return Array.from(out);
}
