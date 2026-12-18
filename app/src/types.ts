export interface SessionPermissions {
  allow_input: boolean;
  allow_audio: boolean;
  allow_clipboard: boolean;
  allow_file_transfer: boolean;
}

export const DEFAULT_PERMISSIONS: SessionPermissions = {
  allow_input: true,
  allow_audio: true,
  allow_clipboard: true,
  allow_file_transfer: true,
};

export interface SavedDevice {
  id: string;
  name: string;
  pin?: string | null;
  notes?: string | null;
  mac_address?: string | null;
}

export interface BackstageDiskStat {
  name: string;
  free_gb: number;
  total_gb: number;
}

export interface BackstageProcessStat {
  pid: number;
  name: string;
  mem_mb: number;
}

export interface BackstageServiceStat {
  name: string;
  display_name: string;
  status: string;
}

export interface BackstageSysInfo {
  cpu_percent: number;
  ram_used_mb: number;
  ram_total_mb: number;
  temp_c: number | null;
  uptime_secs: number;
  mac_addresses: string[];
  disks: BackstageDiskStat[];
  processes: BackstageProcessStat[];
  services: BackstageServiceStat[];
}

export interface BackstageExecResult {
  request_id: string;
  stdout: string;
  stderr: string;
  exit_code: number;
}

export type ToastPosition =
  | "top_right"
  | "top_left"
  | "top_center"
  | "bottom_right"
  | "bottom_left"
  | "bottom_center";

export type ToastStyle = "glass" | "solid" | "bordered" | "minimal";

export interface IceServerConfig {
  urls: string[];
  username?: string | null;
  credential?: string | null;
}

export interface UserPreferences {
  recordings_dir: string;
  minimize_to_tray: boolean;
  show_host_widget: boolean;
  widget_border_radius: number;
  widget_opacity: number;
  widget_position: "bottom_right" | "bottom_left" | "top_right" | "top_left";
  widget_compact: boolean;
  widget_show_chat_button: boolean;
  default_fps: number;
  default_bitrate_kbps: number;
  default_scale: number;
  mute_audio_on_connect: boolean;
  prefer_p2p: boolean;
  ui_mode: "auto" | "webview" | "native";
  right_click_gesture: "long_press" | "two_finger_tap";
  theme_accent: string;
  toast_position: ToastPosition;
  toast_opacity: number;
  toast_style: ToastStyle;
  toast_bg_color: string;
  toast_accent_color: string;
  toast_text_color: string;
  toast_duration_ms: number;
  turn_urls: string;
  turn_username: string;
  turn_credential: string;
  force_turn_relay: boolean;
}

export const DEFAULT_PREFERENCES: UserPreferences = {
  recordings_dir: "",
  minimize_to_tray: true,
  show_host_widget: true,
  widget_border_radius: 12,
  widget_opacity: 92,
  widget_position: "bottom_right",
  widget_compact: false,
  widget_show_chat_button: true,
  default_fps: 30,
  default_bitrate_kbps: 2500,
  default_scale: 1.0,
  mute_audio_on_connect: false,
  prefer_p2p: true,
  ui_mode: "auto",
  right_click_gesture: "long_press",
  theme_accent: "#2D398F",
  toast_position: "top_right",
  toast_opacity: 92,
  toast_style: "glass",
  toast_bg_color: "",
  toast_accent_color: "",
  toast_text_color: "",
  toast_duration_ms: 3500,
  turn_urls: "",
  turn_username: "",
  turn_credential: "",
  force_turn_relay: false,
};

export interface AppConfig {
  device_id: string;
  device_name: string;
  pin: string;
  pin_enabled: boolean;
  custom_password?: string | null;
  custom_password_enabled: boolean;
  default_permissions: SessionPermissions;
  server_url: string;
  auth_token?: string | null;
  saved_devices: SavedDevice[];
  preferences?: UserPreferences;
}

export interface DisplayInfo {
  id: number;
  name: string;
  width: number;
  height: number;
  is_primary: boolean;
}

export type CursorShape =
  | "default"
  | "text"
  | "pointer"
  | "wait"
  | "progress"
  | "crosshair"
  | "move"
  | "ew-resize"
  | "ns-resize"
  | "nwse-resize"
  | "nesw-resize"
  | "not-allowed"
  | "help"
  | "hidden";

export interface FileEntry {
  name: string;
  path: string;
  is_dir: boolean;
  size: number;
  modified?: string | null;
}

export interface ClipboardFileInfo {
  name: string;
  path: string;
  size: number;
  is_dir?: boolean;
}

export interface LocalTransferEntry {
  abs_path: string;
  rel_path: string;
  size: number;
  is_dir: boolean;
}

export interface ExpandedLocalBatch {
  roots: string[];
  entries: LocalTransferEntry[];
  total_bytes: number;
}

export interface TransferProgress {
  direction: "upload" | "download";
  label: string;
  currentFile: string;
  fileIndex: number;
  totalFiles: number;
  transferredBytes: number;
  totalBytes: number;
  speedBps: number;
}

export type AgentEvent =
  | { event: "connecting"; server_url: string }
  | { event: "registered"; device_id: string; server_version: string }
  | { event: "disconnected"; reason: string }
  | { event: "incoming_request"; session_id: string; viewer_name: string }
  | { event: "session_started"; session_id: string; viewer_name: string }
  | { event: "session_ended"; session_id: string; reason: string }
  | { event: "voice_call_state"; session_id: string; state: "idle" | "ringing" | "active"; muted: boolean }
  | { event: "chat_message"; session_id: string; sender: string; text: string; timestamp: number }
  | { event: "error"; message: string };

export interface ChatMessageItem {
  id: string;
  sender: string;
  text: string;
  timestamp: number;
  isSelf: boolean;
}

export interface IncomingApproval {
  session_id: string;
  viewer_name: string;
}

export interface ActiveHostSession {
  session_id: string;
  viewer_name: string;
}

export function formatDeviceId(id: string): string {
  const digits = id.replace(/\D/g, "");
  if (digits.length === 9) {
    return `${digits.slice(0, 3)} ${digits.slice(3, 6)} ${digits.slice(6, 9)}`;
  }
  return id;
}

export function normalizeDeviceId(id: string): string {
  return id.replace(/[^a-zA-Z0-9]/g, "");
}

export function formatBytes(bytes: number): string {
  if (bytes === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.floor(Math.log(bytes) / Math.log(1024));
  return `${(bytes / Math.pow(1024, i)).toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}
