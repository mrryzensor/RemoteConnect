pub mod audio;
pub mod backstage;
pub mod capture;
pub mod clipboard;
#[cfg(target_os = "windows")]
pub mod clipboard_bridge;
#[cfg(target_os = "windows")]
mod win_dxgi;
#[cfg(target_os = "windows")]
mod win_gdi;
pub mod files;
pub mod input;
pub mod p2p;
pub mod privacy;
pub mod viewer;
pub mod voice;

use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use remoteconnect_protocol::{
    E2eSession, EphemeralKeyPair, IceServerConfig, MouseBtn, SessionMessage, SessionPermissions,
    SignalMessage,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::{connect_async_with_config, tungstenite::Message as WsMessage};
use tracing::{error, info, warn};

use crate::audio::spawn_audio_capture;
use crate::capture::{
    get_display_bounds, list_displays, CaptureOutcome, DisplayBounds, H264ScreenCapturer,
};
use crate::clipboard::{
    get_clipboard_bitmap, get_clipboard_files, get_clipboard_seq_num, get_clipboard_text,
    set_clipboard_bitmap, set_clipboard_files, set_clipboard_text,
};
use crate::files::{
    clipboard_staging_dir, list_directory, sanitize_relative_path, stream_download_path_blocking,
    UploadManager,
};
use crate::input::InputController;
use crate::p2p::{P2pManager, TurnOverrides};
use crate::privacy::PrivacyScreenController;
use crate::voice::{
    encode_voice_packet, spawn_mic_capture, OpusSystemAudioEncoder, OpusVoiceDecoder,
    OpusVoiceEncoder, VoicePlayer, PACKET_VOICE_OPUS, PACKET_VOICE_PCM,
};

pub const PACKET_AUDIO_PCM16: u8 = 0x02;
pub const PACKET_VIDEO_H264: u8 = 0x04;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    pub server_url: String,
    pub device_id: String,
    pub device_name: String,
    pub pin: String,
    pub pin_enabled: bool,
    pub custom_password: Option<String>,
    pub custom_password_enabled: bool,
    pub default_permissions: SessionPermissions,
    pub auto_accept: bool,
    pub auth_token: Option<String>,
    #[serde(default)]
    pub custom_turn_urls: Option<String>,
    #[serde(default)]
    pub custom_turn_username: Option<String>,
    #[serde(default)]
    pub custom_turn_credential: Option<String>,
    #[serde(default)]
    pub force_turn_relay: bool,
}

impl AgentConfig {
    pub fn unattended_enabled(&self) -> bool {
        (self.pin_enabled && !self.pin.is_empty())
            || (self.custom_password_enabled
                && self
                    .custom_password
                    .as_deref()
                    .map(|p| !p.is_empty())
                    .unwrap_or(false))
    }

    pub fn credential_matches(&self, provided: &str) -> bool {
        let trimmed = provided.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self.pin_enabled && !self.pin.is_empty() {
            if trimmed == self.pin.trim() {
                return true;
            }
            // Also accept formatted PINs with spaces/hyphens (e.g. "482 910")
            let provided_digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
            let pin_digits: String = self.pin.chars().filter(|c| c.is_ascii_digit()).collect();
            if !pin_digits.is_empty() && provided_digits == pin_digits {
                return true;
            }
        }
        if self.custom_password_enabled {
            if let Some(pw) = &self.custom_password {
                let pw_t = pw.trim();
                if !pw_t.is_empty() && trimmed == pw_t {
                    return true;
                }
            }
        }
        false
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AgentEvent {
    Connecting { server_url: String },
    Registered { device_id: String, server_version: String },
    Disconnected { reason: String },
    IncomingRequest { session_id: String, viewer_name: String },
    SessionStarted { session_id: String, viewer_name: String },
    SessionEnded { session_id: String, reason: String },
    VoiceCallState { session_id: String, state: String, muted: bool },
    ChatMessage { session_id: String, sender: String, text: String, timestamp: u64 },
    Error { message: String },
}

enum AgentCommand {
    RespondApproval {
        session_id: String,
        accepted: bool,
        permissions: SessionPermissions,
    },
    DisconnectSession {
        session_id: String,
    },
    VoiceControl {
        session_id: String,
        action: String,
    },
    SendChat {
        session_id: String,
        sender: String,
        text: String,
    },
    UpdateAccess {
        pin: String,
        pin_enabled: bool,
        custom_password: Option<String>,
        custom_password_enabled: bool,
        default_permissions: SessionPermissions,
    },
    Stop,
}

#[derive(Clone)]
pub struct AgentHandle {
    cmd_tx: mpsc::UnboundedSender<AgentCommand>,
}

impl AgentHandle {
    pub fn respond_approval(
        &self,
        session_id: String,
        accepted: bool,
        permissions: SessionPermissions,
    ) {
        let _ = self.cmd_tx.send(AgentCommand::RespondApproval {
            session_id,
            accepted,
            permissions,
        });
    }

    pub fn disconnect_session(&self, session_id: String) {
        let _ = self
            .cmd_tx
            .send(AgentCommand::DisconnectSession { session_id });
    }

    pub fn voice_control(&self, session_id: String, action: String) {
        let _ = self
            .cmd_tx
            .send(AgentCommand::VoiceControl { session_id, action });
    }

    pub fn send_chat(&self, session_id: String, sender: String, text: String) {
        let _ = self
            .cmd_tx
            .send(AgentCommand::SendChat { session_id, sender, text });
    }

    pub fn update_access(
        &self,
        pin: String,
        pin_enabled: bool,
        custom_password: Option<String>,
        custom_password_enabled: bool,
        default_permissions: SessionPermissions,
    ) {
        let _ = self.cmd_tx.send(AgentCommand::UpdateAccess {
            pin,
            pin_enabled,
            custom_password,
            custom_password_enabled,
            default_permissions,
        });
    }

    pub fn stop(&self) {
        let _ = self.cmd_tx.send(AgentCommand::Stop);
    }
}

/// Non-blocking input actions dispatched to a dedicated OS thread.
enum InputAction {
    MouseMove {
        x: f64,
        y: f64,
        bounds: DisplayBounds,
        wake_settings: Option<Arc<StreamSettings>>,
    },
    MouseButton {
        button: MouseBtn,
        pressed: bool,
        x: f64,
        y: f64,
        bounds: DisplayBounds,
    },
    MouseScroll {
        delta_x: i32,
        delta_y: i32,
    },
    KeyEvent {
        code: String,
        key: String,
        pressed: bool,
    },
    TriggerPaste,
    ReleaseAllModifiers,
}

fn spawn_input_worker() -> std::sync::mpsc::Sender<InputAction> {
    let (tx, rx) = std::sync::mpsc::channel::<InputAction>();
    std::thread::spawn(move || {
        let Ok(mut ctrl) = InputController::new() else {
            warn!("Failed to initialize InputController on dedicated thread");
            return;
        };
        let mut pending_next: Option<InputAction> = None;
        loop {
            let action = match pending_next.take() {
                Some(a) => a,
                None => match rx.recv() {
                    Ok(a) => a,
                    Err(_) => break,
                },
            };
            match action {
                InputAction::MouseMove {
                    mut x,
                    mut y,
                    mut bounds,
                    mut wake_settings,
                } => {
                    // Coalesce any queued MouseMove events so the cursor NEVER builds up backlog
                    // or feels sticky — always jump straight to the latest (x, y) immediately!
                    while let Ok(next) = rx.try_recv() {
                        match next {
                            InputAction::MouseMove {
                                x: nx,
                                y: ny,
                                bounds: nb,
                                wake_settings: nw,
                            } => {
                                x = nx;
                                y = ny;
                                bounds = nb;
                                if nw.is_some() {
                                    wake_settings = nw;
                                }
                            }
                            other => {
                                pending_next = Some(other);
                                break;
                            }
                        }
                    }
                    ctrl.move_mouse(x, y, bounds);
                    // Wake capture thread AFTER SendInput completes so we capture the NEW cursor position!
                    if let Some(st) = wake_settings {
                        st.wake_capture();
                    }
                }
                InputAction::MouseButton {
                    button,
                    pressed,
                    x,
                    y,
                    bounds,
                } => ctrl.mouse_button(button, pressed, x, y, bounds),
                InputAction::MouseScroll { delta_x, delta_y } => {
                    ctrl.mouse_scroll(delta_x, delta_y)
                }
                InputAction::KeyEvent { code, key, pressed } => {
                    ctrl.key_event(&code, &key, pressed)
                }
                InputAction::TriggerPaste => ctrl.trigger_paste(),
                InputAction::ReleaseAllModifiers => ctrl.release_all_modifiers(),
            }
        }
    });
    tx
}

struct StreamSettings {
    fps: AtomicU8,
    bitrate_kbps: AtomicU32,
    display_index: AtomicUsize,
    scale_x100: AtomicU8,
    show_cursor: AtomicBool,
    force_keyframe: AtomicBool,
    warmup_frames: AtomicU8,
    active: Arc<AtomicBool>,
    voice_active: Arc<AtomicBool>,
    voice_muted: Arc<AtomicBool>,
    voice_player: Arc<Mutex<Option<VoicePlayer>>>,
    cached_bounds: Mutex<DisplayBounds>,
    capture_thread: Mutex<Option<std::thread::Thread>>,
}

impl StreamSettings {
    fn new() -> Self {
        let initial_bounds = get_display_bounds(0).unwrap_or_default();
        Self {
            fps: AtomicU8::new(30),
            bitrate_kbps: AtomicU32::new(2500),
            display_index: AtomicUsize::new(0),
            scale_x100: AtomicU8::new(100),
            show_cursor: AtomicBool::new(true),
            force_keyframe: AtomicBool::new(true),
            warmup_frames: AtomicU8::new(3),
            active: Arc::new(AtomicBool::new(true)),
            voice_active: Arc::new(AtomicBool::new(false)),
            voice_muted: Arc::new(AtomicBool::new(false)),
            voice_player: Arc::new(Mutex::new(None)),
            cached_bounds: Mutex::new(initial_bounds),
            capture_thread: Mutex::new(None),
        }
    }

    fn wake_capture(&self) {
        if let Ok(guard) = self.capture_thread.lock() {
            if let Some(t) = guard.as_ref() {
                t.unpark();
            }
        }
    }

    fn bounds(&self) -> DisplayBounds {
        *self.cached_bounds.lock().unwrap()
    }

    fn refresh_bounds(&self, display_index: usize) {
        if let Ok(b) = get_display_bounds(display_index) {
            *self.cached_bounds.lock().unwrap() = b;
        }
    }
}

struct RunningSession {
    e2e: Arc<E2eSession>,
    permissions: SessionPermissions,
    settings: Arc<StreamSettings>,
    p2p: Arc<P2pManager>,
    privacy: PrivacyScreenController,
    upload_mgr: Arc<Mutex<UploadManager>>,
    last_clipboard_text: Arc<Mutex<String>>,
    last_clipboard_files: Arc<Mutex<Vec<String>>>,
    last_clipboard_seq: Arc<AtomicU32>,
    stop_tx: Option<oneshot::Sender<()>>,
}

impl Drop for RunningSession {
    fn drop(&mut self) {
        self.privacy.disable_now();
    }
}

/// Start the RemoteConnect host agent in a background Tokio task.
pub fn start_agent(
    config: AgentConfig,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
) -> AgentHandle {
    #[cfg(target_os = "windows")]
    win_gdi::enable_per_monitor_dpi_awareness();
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    tokio::spawn(run_agent_loop(config, event_tx, cmd_rx));
    AgentHandle { cmd_tx }
}

async fn run_agent_loop(
    mut config: AgentConfig,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
    mut cmd_rx: mpsc::UnboundedReceiver<AgentCommand>,
) {
    loop {
        let _ = event_tx.send(AgentEvent::Connecting {
            server_url: config.server_url.clone(),
        });

        // disable_nagle = true (TCP_NODELAY) for minimum input & frame latency
        let connect_res = tokio::time::timeout(
            Duration::from_secs(12),
            connect_async_with_config(&config.server_url, None, true),
        )
        .await;

        match connect_res {
            Ok(Ok((ws_stream, _))) => {
                info!("Connected to server {}", config.server_url);
                let should_stop =
                    handle_connection(ws_stream, &mut config, &event_tx, &mut cmd_rx).await;
                if should_stop {
                    info!("Agent stopped by command");
                    return;
                }
                let _ = event_tx.send(AgentEvent::Disconnected {
                    reason: "Conexión perdida con el servidor, reconectando...".into(),
                });
            }
            Ok(Err(e)) => {
                let msg = format!("Connection to {} failed: {}", config.server_url, e);
                warn!("{}", msg);
                let _ = event_tx.send(AgentEvent::Disconnected { reason: msg });
            }
            Err(_) => {
                let msg = format!("Connection to {} timed out", config.server_url);
                warn!("{}", msg);
                let _ = event_tx.send(AgentEvent::Disconnected { reason: msg });
            }
        }

        let sleep = tokio::time::sleep(Duration::from_secs(2));
        tokio::pin!(sleep);
        tokio::select! {
            _ = &mut sleep => {}
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(AgentCommand::Stop) | None => return,
                    Some(AgentCommand::UpdateAccess {
                        pin,
                        pin_enabled,
                        custom_password,
                        custom_password_enabled,
                        default_permissions,
                    }) => {
                        config.pin = pin;
                        config.pin_enabled = pin_enabled;
                        config.custom_password = custom_password;
                        config.custom_password_enabled = custom_password_enabled;
                        config.default_permissions = default_permissions;
                    }
                    _ => {}
                }
            }
        }
    }
}

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct PendingApproval {
    viewer_name: String,
    viewer_public_key: String,
}

async fn handle_connection(
    ws_stream: WsStream,
    config: &mut AgentConfig,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
    cmd_rx: &mut mpsc::UnboundedReceiver<AgentCommand>,
) -> bool {
    let (mut ws_tx, mut ws_rx) = ws_stream.split();
    // High-priority control/input/audio channel
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WsMessage>();
    // Bounded video channel (capacity 1) to eliminate bufferbloat & queuing latency
    let (video_tx, mut video_rx) = mpsc::channel::<WsMessage>(1);

    let writer = tokio::spawn(async move {
        loop {
            let msg = tokio::select! {
                biased;
                m = out_rx.recv() => match m {
                    Some(m) => m,
                    None => break,
                },
                v = video_rx.recv() => match v {
                    Some(m) => m,
                    None => break,
                },
            };
            if ws_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    let reg = SignalMessage::RegisterHost {
        device_id: config.device_id.clone(),
        device_name: config.device_name.clone(),
        os: std::env::consts::OS.to_string(),
        auth_token: config.auth_token.clone(),
        unattended_enabled: config.unattended_enabled(),
    };
    send_ws_signal(&out_tx, &reg);

    let mut sessions: HashMap<String, RunningSession> = HashMap::new();
    let mut pending: HashMap<String, PendingApproval> = HashMap::new();
    let mut server_ice_servers: Vec<IceServerConfig> = Vec::new();
    let turn_overrides = TurnOverrides {
        custom_urls: config.custom_turn_urls.clone(),
        custom_username: config.custom_turn_username.clone(),
        custom_credential: config.custom_turn_credential.clone(),
        force_relay: config.force_turn_relay,
    };
    let input_tx = spawn_input_worker();
    let (p2p_in_tx, mut p2p_in_rx) = mpsc::unbounded_channel::<(String, SessionMessage)>();

    let mut ping_interval = tokio::time::interval(Duration::from_secs(15));
    ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ping_ticks: u64 = 0;
    let mut last_server_activity = Instant::now();
    let mut stop_requested = false;

    loop {
        tokio::select! {
            Some((sid, smsg)) = p2p_in_rx.recv() => {
                if let Some(sess) = sessions.get(&sid) {
                    handle_session_message(&sid, smsg, sess, &input_tx, &out_tx, event_tx);
                }
            }

            _ = ping_interval.tick() => {
                if writer.is_finished() {
                    warn!("WebSocket writer closed unexpectedly; forcing reconnect");
                    break;
                }
                if last_server_activity.elapsed() > Duration::from_secs(40) {
                    warn!("No server heartbeat/Pong for >40s (stale socket); forcing reconnect");
                    break;
                }
                ping_ticks += 1;
                let ts = chrono::Utc::now().timestamp_millis() as u64;
                send_ws_signal(&out_tx, &SignalMessage::Ping { timestamp: ts });
                let _ = out_tx.send(WsMessage::Ping(Vec::new().into()));

                // RustDesk-style periodic registration heartbeat (every 45s):
                // Guarantees this host stays registered on the server even if an older
                // socket cleanup or transient server state glitch ever occurred.
                if ping_ticks % 3 == 0 {
                    let refresh = SignalMessage::RegisterHost {
                        device_id: config.device_id.clone(),
                        device_name: config.device_name.clone(),
                        os: std::env::consts::OS.to_string(),
                        auth_token: config.auth_token.clone(),
                        unattended_enabled: config.unattended_enabled(),
                    };
                    send_ws_signal(&out_tx, &refresh);
                }
            }

            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(AgentCommand::Stop) | None => {
                        stop_requested = true;
                        break;
                    }
                    Some(AgentCommand::UpdateAccess {
                        pin,
                        pin_enabled,
                        custom_password,
                        custom_password_enabled,
                        default_permissions,
                    }) => {
                        config.pin = pin;
                        config.pin_enabled = pin_enabled;
                        config.custom_password = custom_password;
                        config.custom_password_enabled = custom_password_enabled;
                        config.default_permissions = default_permissions;
                    }
                    Some(AgentCommand::DisconnectSession { session_id }) => {
                        if let Some(mut s) = sessions.remove(&session_id) {
                            let _ = input_tx.send(InputAction::ReleaseAllModifiers);
                            s.settings.active.store(false, Ordering::Relaxed);
                            s.settings.voice_active.store(false, Ordering::Relaxed);
                            if let Ok(mut vp) = s.settings.voice_player.lock() {
                                *vp = None;
                            }
                            s.p2p.close();
                            if let Some(tx) = s.stop_tx.take() { let _ = tx.send(()); }
                        }
                        send_ws_signal(&out_tx, &SignalMessage::Disconnect {
                            session_id: session_id.clone(),
                            reason: Some("Host ended session".into()),
                        });
                        let _ = event_tx.send(AgentEvent::SessionEnded {
                            session_id,
                            reason: "Ended by host".into(),
                        });
                    }
                    Some(AgentCommand::VoiceControl { session_id, action }) => {
                        if let Some(sess) = sessions.get(&session_id) {
                            match action.as_str() {
                                "start" | "accept" => {
                                    activate_host_voice(sess);
                                    let muted = sess.settings.voice_muted.load(Ordering::Relaxed);
                                    sess.p2p.send_control_if_ready(&SessionMessage::VoiceCallControl {
                                        action: "start".into(),
                                    });
                                    let _ = event_tx.send(AgentEvent::VoiceCallState {
                                        session_id,
                                        state: "active".into(),
                                        muted,
                                    });
                                }
                                "end" => {
                                    deactivate_host_voice(sess);
                                    sess.p2p.send_control_if_ready(&SessionMessage::VoiceCallControl {
                                        action: "end".into(),
                                    });
                                    let _ = event_tx.send(AgentEvent::VoiceCallState {
                                        session_id,
                                        state: "idle".into(),
                                        muted: false,
                                    });
                                }
                                "mute" => {
                                    sess.settings.voice_muted.store(true, Ordering::Relaxed);
                                    let state_str = if sess.settings.voice_active.load(Ordering::Relaxed) {
                                        "active"
                                    } else {
                                        "idle"
                                    };
                                    let _ = event_tx.send(AgentEvent::VoiceCallState {
                                        session_id,
                                        state: state_str.into(),
                                        muted: true,
                                    });
                                }
                                "unmute" => {
                                    sess.settings.voice_muted.store(false, Ordering::Relaxed);
                                    let state_str = if sess.settings.voice_active.load(Ordering::Relaxed) {
                                        "active"
                                    } else {
                                        "idle"
                                    };
                                    let _ = event_tx.send(AgentEvent::VoiceCallState {
                                        session_id,
                                        state: state_str.into(),
                                        muted: false,
                                    });
                                }
                                _ => {}
                            }
                        }
                    }
                    Some(AgentCommand::SendChat { session_id, sender, text }) => {
                        if let Some(sess) = sessions.get(&session_id) {
                            let clean = text.trim().to_string();
                            if !clean.is_empty() {
                                let timestamp = chrono::Utc::now().timestamp_millis() as u64;
                                sess.p2p.send_control_if_ready(&SessionMessage::ChatMessage {
                                    sender,
                                    text: clean,
                                    timestamp,
                                });
                            }
                        }
                    }
                    Some(AgentCommand::RespondApproval { session_id, accepted, permissions }) => {
                        if let Some(req) = pending.remove(&session_id) {
                            if accepted {
                                start_session(
                                    session_id,
                                    req.viewer_name,
                                    &req.viewer_public_key,
                                    permissions,
                                    &out_tx,
                                    &video_tx,
                                    &p2p_in_tx,
                                    &input_tx,
                                    event_tx,
                                    &server_ice_servers,
                                    &turn_overrides,
                                    &mut sessions,
                                );
                            } else {
                                send_ws_signal(&out_tx, &SignalMessage::ConnectResponse {
                                    session_id,
                                    accepted: false,
                                    reason: Some("Conexión rechazada por el anfitrión".into()),
                                    host_public_key: None,
                                    displays: vec![],
                                    permissions: SessionPermissions::default(),
                                });
                            }
                        }
                    }
                }
            }

            incoming = ws_rx.next() => {
                let Some(msg_res) = incoming else {
                    break;
                };
                let Ok(ws_msg) = msg_res else {
                    break;
                };

                last_server_activity = Instant::now();

                match ws_msg {
                    WsMessage::Ping(payload) => {
                        let _ = out_tx.send(WsMessage::Pong(payload));
                        continue;
                    }
                    WsMessage::Pong(_) => {
                        continue;
                    }
                    WsMessage::Close(_) => {
                        break;
                    }
                    WsMessage::Text(text) => {
                        let Ok(signal) = serde_json::from_str::<SignalMessage>(&text) else {
                            continue;
                        };

                        match signal {
                            SignalMessage::Registered {
                                device_id,
                                server_version,
                                ice_servers,
                            } => {
                                server_ice_servers = ice_servers;
                                info!("Registered as {} on server v{}", device_id, server_version);
                                let _ = event_tx.send(AgentEvent::Registered { device_id, server_version });
                            }

                        SignalMessage::IncomingConnection {
                            session_id,
                            viewer_name,
                            pin,
                            viewer_public_key,
                            ice_servers,
                        } => {
                            if !ice_servers.is_empty() {
                                server_ice_servers = ice_servers;
                            }
                            let cred_ok = pin
                                .as_deref()
                                .map(|c| config.credential_matches(c))
                                .unwrap_or(false);

                            if cred_ok || config.auto_accept {
                                info!(session_id = %session_id, viewer = %viewer_name, "Auto-accepting session (PIN/Password/auto-accept)");
                                // Cancel any superseded pending approval requests from the same viewer
                                // so a prior approval dialog never blocks or lingers after PIN/password connect.
                                let stale_ids: Vec<String> = pending
                                    .iter()
                                    .filter(|(_, p)| p.viewer_name == viewer_name)
                                    .map(|(k, _)| k.clone())
                                    .collect();
                                for old_sid in stale_ids {
                                    pending.remove(&old_sid);
                                    let _ = event_tx.send(AgentEvent::SessionEnded {
                                        session_id: old_sid,
                                        reason: "Superseded by authenticated PIN/password session".into(),
                                    });
                                }
                                start_session(
                                    session_id,
                                    viewer_name,
                                    &viewer_public_key,
                                    config.default_permissions,
                                    &out_tx,
                                    &video_tx,
                                    &p2p_in_tx,
                                    &input_tx,
                                    event_tx,
                                    &server_ice_servers,
                                    &turn_overrides,
                                    &mut sessions,
                                );
                            } else if pin.as_deref().map(|s| !s.is_empty()).unwrap_or(false)
                                && config.unattended_enabled()
                            {
                                send_ws_signal(&out_tx, &SignalMessage::ConnectResponse {
                                    session_id,
                                    accepted: false,
                                    reason: Some("Contraseña o PIN incorrecto".into()),
                                    host_public_key: None,
                                    displays: vec![],
                                    permissions: SessionPermissions::default(),
                                });
                            } else {
                                // Replace any stale pending approval request from the same viewer
                                // so retries always show one fresh, valid approval dialog.
                                let stale_ids: Vec<String> = pending
                                    .iter()
                                    .filter(|(_, p)| p.viewer_name == viewer_name)
                                    .map(|(k, _)| k.clone())
                                    .collect();
                                for old_sid in stale_ids {
                                    pending.remove(&old_sid);
                                    let _ = event_tx.send(AgentEvent::SessionEnded {
                                        session_id: old_sid,
                                        reason: "Replaced by a newer approval request".into(),
                                    });
                                }
                                pending.insert(session_id.clone(), PendingApproval {
                                    viewer_name: viewer_name.clone(),
                                    viewer_public_key,
                                });
                                let _ = event_tx.send(AgentEvent::IncomingRequest {
                                    session_id,
                                    viewer_name,
                                });
                            }
                        }

                        SignalMessage::EncryptedRelay { session_id, payload } => {
                            if let Some(sess) = sessions.get(&session_id) {
                                if let Ok(plain) = sess.e2e.decrypt_b64(&payload) {
                                    if let Ok(smsg) = serde_json::from_slice::<SessionMessage>(&plain) {
                                        // Accept WebRTC P2P signaling + E2E admin/voice control fallback over WebSocket
                                        if matches!(
                                            smsg,
                                            SessionMessage::RtcOffer { .. }
                                                | SessionMessage::RtcAnswer { .. }
                                                | SessionMessage::RtcIceCandidate { .. }
                                                | SessionMessage::VoiceCallControl { .. }
                                                | SessionMessage::SendSas
                                                | SessionMessage::RemoteReboot { .. }
                                                | SessionMessage::SetPrivacyScreen { .. }
                                                | SessionMessage::BackstageExec { .. }
                                                | SessionMessage::BackstageSysInfoRequest
                                                | SessionMessage::BackstageKillProcess { .. }
                                                | SessionMessage::BackstageServiceAction { .. }
                                        ) {
                                            handle_session_message(
                                                &session_id,
                                                smsg,
                                                sess,
                                                &input_tx,
                                                &out_tx,
                                                event_tx,
                                            );
                                        }
                                    }
                                }
                            }
                        }

                        SignalMessage::Disconnect { session_id, reason } => {
                            if let Some(mut s) = sessions.remove(&session_id) {
                                let _ = input_tx.send(InputAction::ReleaseAllModifiers);
                                s.settings.active.store(false, Ordering::Relaxed);
                                s.settings.voice_active.store(false, Ordering::Relaxed);
                                if let Ok(mut vp) = s.settings.voice_player.lock() {
                                    *vp = None;
                                }
                                s.p2p.close();
                                if let Some(tx) = s.stop_tx.take() { let _ = tx.send(()); }
                            }
                            pending.remove(&session_id);
                            let _ = event_tx.send(AgentEvent::SessionEnded {
                                session_id,
                                reason: reason.unwrap_or_else(|| "Disconnected".into()),
                            });
                        }

                        SignalMessage::Error { code, message } => {
                            error!("Server error [{}]: {}", code, message);
                            let _ = event_tx.send(AgentEvent::Error { message });
                        }

                        _ => {}
                    }
                    }
                    _ => {}
                }
            }
        }
    }

    for (sid, mut sess) in sessions.drain() {
        sess.settings.active.store(false, Ordering::Relaxed);
        sess.settings.voice_active.store(false, Ordering::Relaxed);
        if let Ok(mut vp) = sess.settings.voice_player.lock() {
            *vp = None;
        }
        sess.p2p.close();
        if let Some(tx) = sess.stop_tx.take() {
            let _ = tx.send(());
        }
        let _ = event_tx.send(AgentEvent::SessionEnded {
            session_id: sid,
            reason: "Server connection closed".into(),
        });
    }

    writer.abort();
    if !stop_requested {
        let _ = event_tx.send(AgentEvent::Disconnected {
            reason: "Connection lost, reconnecting...".into(),
        });
    }
    stop_requested
}

#[allow(clippy::too_many_arguments)]
fn start_session(
    session_id: String,
    viewer_name: String,
    viewer_public_key: &str,
    permissions: SessionPermissions,
    out_tx: &mpsc::UnboundedSender<WsMessage>,
    video_tx: &mpsc::Sender<WsMessage>,
    p2p_in_tx: &mpsc::UnboundedSender<(String, SessionMessage)>,
    input_tx: &std::sync::mpsc::Sender<InputAction>,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
    server_ice_servers: &[IceServerConfig],
    turn_overrides: &TurnOverrides,
    sessions: &mut HashMap<String, RunningSession>,
) {
    let kp = EphemeralKeyPair::generate();
    let host_pub = kp.public_key_b64();
    let e2e = match kp.derive_session(viewer_public_key, &session_id) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            error!("E2E key derivation failed: {}", e);
            send_ws_signal(
                out_tx,
                &SignalMessage::ConnectResponse {
                    session_id,
                    accepted: false,
                    reason: Some("E2E handshake failed".into()),
                    host_public_key: None,
                    displays: vec![],
                    permissions,
                },
            );
            return;
        }
    };

    let displays = list_displays();
    send_ws_signal(
        out_tx,
        &SignalMessage::ConnectResponse {
            session_id: session_id.clone(),
            accepted: true,
            reason: None,
            host_public_key: Some(host_pub),
            displays,
            permissions,
        },
    );

    let settings = Arc::new(StreamSettings::new());
    let p2p = {
        let sid_ctrl = session_id.clone();
        let p2p_tx = p2p_in_tx.clone();
        let settings_kf = settings.clone();
        let settings_voice = settings.clone();
        let settings_fast_mouse = settings.clone();
        let input_tx_fast = input_tx.clone();
        let allow_input = permissions.allow_input;
        let voice_opus_dec: Arc<Mutex<Option<OpusVoiceDecoder>>> = Arc::new(Mutex::new(None));
        P2pManager::spawn(
            session_id.clone(),
            e2e.clone(),
            out_tx.clone(),
            server_ice_servers.to_vec(),
            turn_overrides.clone(),
            move |smsg| {
                let _ = p2p_tx.send((sid_ctrl.clone(), smsg));
            },
            move || {
                settings_kf.force_keyframe.store(true, Ordering::Release);
                settings_kf.warmup_frames.store(3, Ordering::Release);
                settings_kf.wake_capture();
            },
            move |raw| {
                if raw.len() > 6 && (raw[0] == PACKET_VOICE_OPUS || raw[0] == PACKET_VOICE_PCM) {
                    // Auto-spawn VoicePlayer if viewer voice packets arrive before VoiceCallControl("start")
                    if let Ok(mut guard) = settings_voice.voice_player.lock() {
                        if guard.is_none() {
                            settings_voice.voice_active.store(true, Ordering::SeqCst);
                            let last_pb = Arc::new(std::sync::atomic::AtomicU64::new(0));
                            *guard = Some(VoicePlayer::spawn(
                                settings_voice.voice_active.clone(),
                                last_pb,
                            ));
                        }
                    }
                }
                if raw.len() > 6 && raw[0] == PACKET_VOICE_OPUS {
                    let ch = raw[5].clamp(1, 2);
                    // RFC 6716 Opus always decodes cleanly at 48 kHz regardless of encoder rate
                    if let Ok(mut dec_guard) = voice_opus_dec.lock() {
                        let need_new = dec_guard
                            .as_ref()
                            .map(|d| d.sample_rate() != 48_000 || d.channels() != ch)
                            .unwrap_or(true);
                        if need_new {
                            *dec_guard = OpusVoiceDecoder::new(48_000, ch);
                        }
                        if let Some(dec) = dec_guard.as_mut() {
                            if let Some(pcm) = dec.decode_to_pcm16_le(&raw[6..]) {
                                if let Ok(guard) = settings_voice.voice_player.lock() {
                                    if let Some(player) = guard.as_ref() {
                                        player.push_pcm(dec.sample_rate(), dec.channels(), &pcm);
                                    }
                                }
                            }
                        }
                    }
                } else if raw.len() > 6 && raw[0] == PACKET_VOICE_PCM {
                    let sr = u32::from_be_bytes([raw[1], raw[2], raw[3], raw[4]]);
                    let ch = raw[5];
                    if let Ok(guard) = settings_voice.voice_player.lock() {
                        if let Some(player) = guard.as_ref() {
                            player.push_pcm(sr, ch, &raw[6..]);
                        }
                    }
                }
            },
            move |x, y| {
                // Direct zero-hop dispatch from WebRTC UDP thread -> dedicated Win32 SendInput thread!
                if !allow_input {
                    return;
                }
                let wake_settings = if settings_fast_mouse.show_cursor.load(Ordering::Relaxed) {
                    Some(settings_fast_mouse.clone())
                } else {
                    None
                };
                let _ = input_tx_fast.send(InputAction::MouseMove {
                    x,
                    y,
                    bounds: settings_fast_mouse.bounds(),
                    wake_settings,
                });
            },
        )
    };
    let last_clipboard_text = Arc::new(Mutex::new(get_clipboard_text().unwrap_or_default()));
    let initial_files: Vec<String> = get_clipboard_files()
        .into_iter()
        .map(|f| f.path)
        .collect();
    let last_clipboard_files = Arc::new(Mutex::new(initial_files));
    let last_clipboard_seq = Arc::new(AtomicU32::new(get_clipboard_seq_num()));
    let (stop_tx, mut stop_rx) = oneshot::channel::<()>();

    // 1. Spawn remote audio capture & streaming task if permitted (strictly P2P — zero server relay)
    if permissions.allow_audio {
        let active = settings.active.clone();
        let voice_active_gate = settings.voice_active.clone();
        let p2p_audio = p2p.clone();
        let mut audio_rx = spawn_audio_capture(active.clone());

        tokio::spawn(async move {
            let mut opus_enc: Option<OpusSystemAudioEncoder> = None;
            let mut opus_cfg: (u32, u16) = (0, 0);
            while let Some(chunk) = audio_rx.recv().await {
                if !active.load(Ordering::Relaxed) {
                    break;
                }
                // Anti-echo guard: mute system loopback audio while a voice call is active
                // so the caller's voice from the host speakers never bounces back!
                if voice_active_gate.load(Ordering::Relaxed) {
                    continue;
                }
                if !p2p_audio.is_media_ready() {
                    continue;
                }
                // Silence gate: skip sending dead-silent audio (~1.5 Mbps saved when no audio plays)
                let has_sound = chunk
                    .pcm_i16_le
                    .chunks_exact(2)
                    .any(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs() >= 18);
                if !has_sound {
                    continue;
                }
                if opus_cfg != (chunk.sample_rate, chunk.channels) {
                    opus_cfg = (chunk.sample_rate, chunk.channels);
                    opus_enc = OpusSystemAudioEncoder::new(chunk.sample_rate, chunk.channels);
                }
                if let Some(enc) = opus_enc.as_mut() {
                    for pkt in enc.push_and_encode(&chunk.pcm_i16_le) {
                        let _ = p2p_audio.try_send_media(pkt);
                    }
                } else {
                    let mut plain = Vec::with_capacity(7 + chunk.pcm_i16_le.len());
                    plain.push(PACKET_AUDIO_PCM16);
                    plain.extend_from_slice(&chunk.sample_rate.to_be_bytes());
                    plain.extend_from_slice(&chunk.channels.to_be_bytes());
                    plain.extend_from_slice(&chunk.pcm_i16_le);
                    let _ = p2p_audio.try_send_media(plain);
                }
            }
        });
    }

    // 2. Spawn dedicated OS thread for H.264 capture + encoding (strictly P2P — server is signaling-only)
    {
        let _ = video_tx;
        let settings = settings.clone();
        let p2p_video = p2p.clone();

        std::thread::spawn(move || {
            if let Ok(mut guard) = settings.capture_thread.lock() {
                *guard = Some(std::thread::current());
            }
            let mut capturer = H264ScreenCapturer::new(0);
            let session_start = Instant::now();

            while settings.active.load(Ordering::Relaxed) {
                if !p2p_video.is_media_ready() {
                    std::thread::park_timeout(Duration::from_millis(25));
                    continue;
                }
                // Backpressure: if P2P channel hasn't drained previous frame, wait briefly before encoding
                if p2p_video.media_capacity() == 0 {
                    std::thread::park_timeout(Duration::from_millis(1));
                    continue;
                }

                let frame_start = Instant::now();
                let fps = settings.fps.load(Ordering::Relaxed).clamp(5, 60);
                let bitrate_kbps = settings.bitrate_kbps.load(Ordering::Relaxed);
                let display_idx = settings.display_index.load(Ordering::Relaxed);
                let scale = (settings.scale_x100.load(Ordering::Relaxed) as f32) / 100.0;
                let show_cursor = settings.show_cursor.load(Ordering::Relaxed);
                let force_kf = settings.force_keyframe.swap(false, Ordering::AcqRel);
                let warmup = settings.warmup_frames.load(Ordering::Acquire);
                let force_send = force_kf || warmup > 0;
                let ts_ms = session_start.elapsed().as_millis() as u32;

                match capturer.capture_and_encode(
                    display_idx,
                    scale,
                    bitrate_kbps,
                    fps,
                    force_kf,
                    force_send,
                    show_cursor,
                    ts_ms,
                ) {
                    Ok(CaptureOutcome::Encoded(encoded)) => {
                        if warmup > 0 {
                            settings.warmup_frames.store(warmup.saturating_sub(1), Ordering::Release);
                        }
                        // Plaintext: [0x04][1B is_keyframe][4B BE w][4B BE h][4B BE ts_ms][H.264 Annex-B]
                        let mut plain = Vec::with_capacity(14 + encoded.h264_annex_b.len());
                        plain.push(PACKET_VIDEO_H264);
                        plain.push(if encoded.is_keyframe { 1 } else { 0 });
                        plain.extend_from_slice(&encoded.width.to_be_bytes());
                        plain.extend_from_slice(&encoded.height.to_be_bytes());
                        plain.extend_from_slice(&ts_ms.to_be_bytes());
                        plain.extend_from_slice(&encoded.h264_annex_b);

                        if p2p_video.is_media_ready() {
                            // Direct P2P (DTLS-encrypted UDP/SCTP) — zero traffic through relay server!
                            let _ = p2p_video.send_media_blocking(plain);
                        }

                        let budget = Duration::from_millis(1000 / (fps as u64));
                        let elapsed = frame_start.elapsed();
                        if elapsed < budget {
                            std::thread::park_timeout(budget - elapsed);
                        }
                    }
                    Ok(CaptureOutcome::Unchanged { waited_event }) => {
                        // If DXGI already waited for DWM events, loop immediately with zero extra latency.
                        // On polling fallback (xcap), sleep briefly (8ms) so new UI changes are caught fast.
                        if !waited_event {
                            let idle_sleep = Duration::from_millis(4);
                            let elapsed = frame_start.elapsed();
                            if elapsed < idle_sleep {
                                std::thread::park_timeout(idle_sleep - elapsed);
                            }
                        }
                    }
                    Err(e) => {
                        warn!("Capture/encode error: {}", e);
                        std::thread::park_timeout(Duration::from_millis(40));
                    }
                }
            }
        });
    }

    // 3. Lightweight clipboard polling task (450ms interval, sends over direct P2P control with WS fallback)
    if permissions.allow_clipboard {
        let sid = session_id.clone();
        let e2e = e2e.clone();
        let settings = settings.clone();
        let out_tx = out_tx.clone();
        let p2p_cb = p2p.clone();
        let last_cb_text = last_clipboard_text.clone();
        let last_cb_files = last_clipboard_files.clone();
        let last_cb_seq = last_clipboard_seq.clone();

        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(450));
            let mut empty_seq = 0;
            let mut empty_attempts = 0u8;
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    _ = interval.tick() => {
                        if !settings.active.load(Ordering::Relaxed) {
                            break;
                        }
                        let allow_files = permissions.allow_file_transfer;
                        let prev_seq = last_cb_seq.load(Ordering::Acquire);
                        let poll_res = tokio::task::spawn_blocking(move || {
                            let cur_seq = get_clipboard_seq_num();
                            if cur_seq != 0 && cur_seq == prev_seq {
                                return (cur_seq, false, Vec::new(), None, None);
                            }
                            #[cfg(target_os = "windows")]
                            if let Some(snapshot) = crate::clipboard_bridge::snapshot(allow_files) {
                                use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
                                let files = crate::clipboard::clipboard_files_from_paths(snapshot.paths);
                                let bmp = snapshot.bitmap_b64.and_then(|data| B64.decode(data).ok());
                                return (cur_seq, true, files, snapshot.text, bmp);
                            }
                            let files = if allow_files {
                                get_clipboard_files()
                            } else {
                                Vec::new()
                            };
                            let bmp = if allow_files && files.is_empty() {
                                get_clipboard_bitmap()
                            } else {
                                None
                            };
                            let text = if files.is_empty() && bmp.is_none() {
                                get_clipboard_text()
                            } else {
                                None
                            };
                            (cur_seq, true, files, text, bmp)
                        })
                        .await;
                        let Ok((cur_seq, changed, files, text_opt, bmp_opt)) = poll_res else {
                            continue;
                        };
                        if !changed {
                            continue;
                        }
                        // A locked clipboard may temporarily return no formats. Retry
                        // on the next tick instead of marking that copy as processed.
                        if cur_seq != 0 {
                            if !files.is_empty() || text_opt.is_some() || bmp_opt.is_some() {
                                last_cb_seq.store(cur_seq, Ordering::Release);
                                empty_attempts = 0;
                            } else {
                                if empty_seq != cur_seq { empty_seq = cur_seq; empty_attempts = 0; }
                                empty_attempts = empty_attempts.saturating_add(1);
                                if empty_attempts >= 3 { last_cb_seq.store(cur_seq, Ordering::Release); }
                            }
                        }
                        if allow_files && !files.is_empty() {
                            let paths: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
                            let mut guard = last_cb_files.lock().unwrap();
                            if cur_seq != 0 || *guard != paths {
                                *guard = paths;
                                drop(guard);
                                let msg = SessionMessage::ClipboardFilesAvailable { files };
                                if !p2p_cb.send_control_if_ready(&msg) {
                                    send_encrypted_session_msg(&out_tx, &sid, &e2e, &msg);
                                }
                            }
                        } else if let Some(current) = text_opt {
                            if !current.is_empty() {
                                let mut guard = last_cb_text.lock().unwrap();
                                if cur_seq != 0 || *guard != current {
                                    *guard = current.clone();
                                    drop(guard);
                                    let msg = SessionMessage::ClipboardSync { text: current };
                                    if !p2p_cb.send_control_if_ready(&msg) {
                                        send_encrypted_session_msg(&out_tx, &sid, &e2e, &msg);
                                    }
                                }
                            }
                        } else if allow_files {
                            if let Some(bmp_bytes) = bmp_opt {
                                let staging = clipboard_staging_dir();
                                let _ = std::fs::create_dir_all(&staging);
                                let img_path = staging.join("remote-clipboard-image.bmp");
                                if std::fs::write(&img_path, &bmp_bytes).is_ok() {
                                    let file_info = remoteconnect_protocol::ClipboardFileInfo {
                                        name: "remote-clipboard-image.bmp".into(),
                                        path: img_path.to_string_lossy().to_string(),
                                        size: bmp_bytes.len() as u64,
                                        is_dir: false,
                                    };
                                    let msg = SessionMessage::ClipboardFilesAvailable {
                                        files: vec![file_info],
                                    };
                                    if !p2p_cb.send_control_if_ready(&msg) {
                                        send_encrypted_session_msg(&out_tx, &sid, &e2e, &msg);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });
    }

    // 4. Lightweight OS cursor-shape sync task (Windows -> Viewer, 33ms poll, sends only on change)
    #[cfg(target_os = "windows")]
    {
        let settings_poll = settings.clone();
        let p2p_poll = p2p.clone();
        let (cursor_tx, mut cursor_rx) = mpsc::unbounded_channel::<&'static str>();

        std::thread::spawn(move || {
            let mut last_shape: Option<&'static str> = None;
            let mut was_ready = false;
            while settings_poll.active.load(Ordering::Relaxed) {
                let is_ready = p2p_poll.is_control_ready();
                if !is_ready {
                    was_ready = false;
                    std::thread::sleep(Duration::from_millis(80));
                    continue;
                }
                if let Some(shape) = crate::win_gdi::get_current_cursor_shape() {
                    if !was_ready || last_shape != Some(shape) {
                        was_ready = true;
                        last_shape = Some(shape);
                        if cursor_tx.send(shape).is_err() {
                            break;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(33));
            }
        });

        let settings_send = settings.clone();
        let p2p_send = p2p.clone();
        tokio::spawn(async move {
            while let Some(shape) = cursor_rx.recv().await {
                if !settings_send.active.load(Ordering::Relaxed) {
                    break;
                }
                let msg = SessionMessage::CursorShape {
                    shape: shape.to_string(),
                };
                let _ = p2p_send.send_control_if_ready(&msg);
            }
        });
    }

    sessions.insert(
        session_id.clone(),
        RunningSession {
            e2e,
            permissions,
            settings,
            p2p,
            privacy: PrivacyScreenController::new(),
            upload_mgr: Arc::new(Mutex::new(UploadManager::default())),
            last_clipboard_text,
            last_clipboard_files,
            last_clipboard_seq,
            stop_tx: Some(stop_tx),
        },
    );

    let _ = event_tx.send(AgentEvent::SessionStarted {
        session_id,
        viewer_name,
    });
}

fn activate_host_voice(sess: &RunningSession) {
    if sess.settings.voice_active.swap(true, Ordering::SeqCst) {
        return; // already active
    }
    let voice_active = sess.settings.voice_active.clone();
    let voice_muted = sess.settings.voice_muted.clone();
    let last_playback_ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let player = VoicePlayer::spawn(voice_active.clone(), last_playback_ms.clone());
    if let Ok(mut guard) = sess.settings.voice_player.lock() {
        *guard = Some(player);
    }
    let p2p = sess.p2p.clone();
    let mut mic_rx = spawn_mic_capture(
        voice_active.clone(),
        voice_muted,
        Some(last_playback_ms),
    );
    tokio::spawn(async move {
        let mut opus_enc = OpusVoiceEncoder::new();
        while let Some(chunk) = mic_rx.recv().await {
            if !voice_active.load(Ordering::Relaxed) {
                break;
            }
            if !p2p.is_media_ready() {
                continue;
            }
            let pkt = opus_enc
                .as_mut()
                .and_then(|enc| enc.encode_packet(&chunk.pcm_i16_le))
                .unwrap_or_else(|| {
                    encode_voice_packet(chunk.sample_rate, chunk.channels, &chunk.pcm_i16_le)
                });
            let _ = p2p.try_send_media(pkt);
        }
    });
}

fn deactivate_host_voice(sess: &RunningSession) {
    sess.settings.voice_active.store(false, Ordering::SeqCst);
    sess.settings.voice_muted.store(false, Ordering::Relaxed);
    if let Ok(mut guard) = sess.settings.voice_player.lock() {
        *guard = None;
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_session_message(
    session_id: &str,
    msg: SessionMessage,
    sess: &RunningSession,
    input_tx: &std::sync::mpsc::Sender<InputAction>,
    out_tx: &mpsc::UnboundedSender<WsMessage>,
    event_tx: &mpsc::UnboundedSender<AgentEvent>,
) {
    match msg {
        SessionMessage::StreamConfig {
            fps,
            quality,
            display_index,
            scale,
            bitrate_kbps,
            show_cursor,
        } => {
            let prev_disp = sess.settings.display_index.swap(display_index, Ordering::Relaxed);
            if prev_disp != display_index {
                sess.settings.refresh_bounds(display_index);
                sess.settings.force_keyframe.store(true, Ordering::Release);
            }
            sess.settings.show_cursor.store(show_cursor, Ordering::Relaxed);
            sess.settings.wake_capture();
            sess.settings.fps.store(fps.clamp(5, 60), Ordering::Relaxed);
            let target_bitrate = if bitrate_kbps > 0 {
                bitrate_kbps
            } else {
                // Map legacy quality 25..95 -> 600..6000 kbps
                600 + ((quality.clamp(20, 95) as u32) * 55)
            };
            sess.settings
                .bitrate_kbps
                .store(target_bitrate.clamp(400, 25_000), Ordering::Relaxed);
            sess.settings.scale_x100.store(
                (scale.clamp(0.35, 1.0) * 100.0).round() as u8,
                Ordering::Relaxed,
            );
        }

        SessionMessage::RequestKeyframe => {
            sess.settings.force_keyframe.store(true, Ordering::Release);
            sess.settings.warmup_frames.store(3, Ordering::Release);
            sess.settings.wake_capture();
        }

        SessionMessage::RtcOffer { sdp } => {
            sess.p2p.handle_offer(sdp);
        }

        SessionMessage::RtcIceCandidate {
            candidate,
            sdp_mid,
            sdp_mline_index,
        } => {
            sess.p2p.handle_ice_candidate(candidate, sdp_mid, sdp_mline_index);
        }

        SessionMessage::MouseMove { x, y } => {
            if !sess.permissions.allow_input {
                return;
            }
            let wake_settings = if sess.settings.show_cursor.load(Ordering::Relaxed) {
                Some(sess.settings.clone())
            } else {
                None
            };
            let _ = input_tx.send(InputAction::MouseMove {
                x,
                y,
                bounds: sess.settings.bounds(),
                wake_settings,
            });
        }

        SessionMessage::MouseButton {
            button,
            pressed,
            x,
            y,
        } => {
            if !sess.permissions.allow_input {
                return;
            }
            let _ = input_tx.send(InputAction::MouseButton {
                button,
                pressed,
                x,
                y,
                bounds: sess.settings.bounds(),
            });
            sess.settings.wake_capture();
        }

        SessionMessage::MouseScroll { delta_x, delta_y } => {
            if !sess.permissions.allow_input {
                return;
            }
            let _ = input_tx.send(InputAction::MouseScroll { delta_x, delta_y });
            sess.settings.wake_capture();
        }

        SessionMessage::KeyEvent { code, key, pressed } => {
            if !sess.permissions.allow_input {
                return;
            }
            let _ = input_tx.send(InputAction::KeyEvent { code, key, pressed });
            sess.settings.wake_capture();
        }

        SessionMessage::ClipboardSync { text } => {
            if !sess.permissions.allow_clipboard {
                return;
            }
            if let Ok(mut guard) = sess.last_clipboard_text.lock() {
                *guard = text.clone();
            }
            set_clipboard_text(&text);
            let seq = get_clipboard_seq_num();
            if seq != 0 {
                sess.last_clipboard_seq.store(seq, Ordering::Release);
            }
        }

        SessionMessage::FileListRequest { path } => {
            if !sess.permissions.allow_file_transfer {
                let err_resp = SessionMessage::FileListResponse {
                    current_path: String::new(),
                    parent_path: None,
                    entries: vec![],
                    error: Some(
                        "Permiso de transferencia de archivos deshabilitado por el anfitrión"
                            .into(),
                    ),
                };
                if !sess.p2p.send_control_if_ready(&err_resp) {
                    send_encrypted_session_msg(out_tx, session_id, &sess.e2e, &err_resp);
                }
                return;
            }
            let resp = list_directory(path);
            if !sess.p2p.send_control_if_ready(&resp) {
                send_encrypted_session_msg(out_tx, session_id, &sess.e2e, &resp);
            }
        }

        SessionMessage::FileDownloadRequest { path } => {
            if !sess.permissions.allow_file_transfer {
                return;
            }
            let sid = session_id.to_string();
            let e2e = sess.e2e.clone();
            let out_tx = out_tx.clone();
            let p2p = sess.p2p.clone();
            tokio::spawn(async move {
                let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::channel::<SessionMessage>(24);
                let reader_handle = tokio::task::spawn_blocking(move || {
                    stream_download_path_blocking(&path, chunk_tx)
                });

                while let Some(chunk) = chunk_rx.recv().await {
                    if !p2p.send_control_ordered(&chunk).await {
                        send_encrypted_session_msg(&out_tx, &sid, &e2e, &chunk);
                    }
                }

                if let Ok(Err(err_msg)) = reader_handle.await {
                    let status = SessionMessage::FileTransferStatus {
                        transfer_id: uuid::Uuid::new_v4().to_string(),
                        ok: false,
                        message: err_msg,
                    };
                    if !p2p.send_control_ordered(&status).await {
                        send_encrypted_session_msg(&out_tx, &sid, &e2e, &status);
                    }
                }
            });
        }

        SessionMessage::FileChunk {
            transfer_id,
            file_name,
            target_dir,
            offset,
            data,
            is_last,
            is_dir,
            ..
        } => {
            if !sess.permissions.allow_file_transfer {
                return;
            }
            if let Ok(mut mgr) = sess.upload_mgr.lock() {
                let (status, _) = mgr.handle_chunk(
                    transfer_id,
                    file_name,
                    target_dir,
                    offset,
                    data,
                    is_last,
                    is_dir,
                );
                if let Some(status) = status {
                    if !sess.p2p.send_control_if_ready(&status) {
                        send_encrypted_session_msg(out_tx, session_id, &sess.e2e, &status);
                    }
                }
            }
        }

        SessionMessage::ClipboardFilePaste {
            transfer_id,
            file_name,
            offset,
            data,
            is_last,
            paste_after_receive,
            is_dir,
            clipboard_root,
            clipboard_roots,
            ..
        } => {
            if !sess.permissions.allow_file_transfer || !sess.permissions.allow_clipboard {
                return;
            }
            let (status, completed_path) = {
                let Ok(mut mgr) = sess.upload_mgr.lock() else {
                    return;
                };
                mgr.handle_chunk(
                    transfer_id,
                    file_name,
                    None,
                    offset,
                    data,
                    is_last,
                    is_dir,
                )
            };

            if let Some(path) = completed_path {
                // Collect root folder/file names if this is part of a folder or multi-item batch.
                let mut roots: Vec<String> = clipboard_roots
                    .into_iter()
                    .map(|r| r.trim().to_string())
                    .filter(|r| !r.is_empty())
                    .collect();
                if roots.is_empty() {
                    if let Some(r) = clipboard_root
                        .as_deref()
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                    {
                        roots.push(r.to_string());
                    }
                }
                let is_folder_batch = !roots.is_empty();
                if paste_after_receive || !is_folder_batch {
                    let clip_paths: Vec<String> = if !roots.is_empty() {
                        let base = clipboard_staging_dir();
                        roots
                            .into_iter()
                            .map(|r| base.join(sanitize_relative_path(&r)).to_string_lossy().to_string())
                            .collect()
                    } else {
                        vec![path.to_string_lossy().to_string()]
                    };
                    let is_bitmap_image = !is_folder_batch
                        && path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(|n| n.eq_ignore_ascii_case("remoteconnect-clip-img.bmp"))
                            .unwrap_or(false);
                    let placed = if is_bitmap_image {
                        if let Ok(bmp_bytes) = std::fs::read(&path) {
                            set_clipboard_bitmap(&bmp_bytes)
                        } else {
                            set_clipboard_files(&clip_paths)
                        }
                    } else {
                        if let Ok(mut guard) = sess.last_clipboard_files.lock() {
                            *guard = clip_paths.clone();
                        }
                        set_clipboard_files(&clip_paths)
                    };
                    let seq = get_clipboard_seq_num();
                    if seq != 0 {
                        sess.last_clipboard_seq.store(seq, Ordering::Release);
                    }
                    if placed && paste_after_receive && sess.permissions.allow_input {
                        let _ = input_tx.send(InputAction::TriggerPaste);
                    } else if !placed {
                        let failure = SessionMessage::FileTransferStatus {
                            transfer_id: uuid::Uuid::new_v4().to_string(),
                            ok: false,
                            message: "No se pudo escribir en el portapapeles del equipo remoto".into(),
                        };
                        if !sess.p2p.send_control_if_ready(&failure) {
                            send_encrypted_session_msg(out_tx, session_id, &sess.e2e, &failure);
                        }
                    }
                }
            }

            if let Some(status) = status {
                if !sess.p2p.send_control_if_ready(&status) {
                    send_encrypted_session_msg(out_tx, session_id, &sess.e2e, &status);
                }
            }
        }

        SessionMessage::VoiceCallControl { action } => {
            match action.as_str() {
                "start" | "accept" => {
                    activate_host_voice(sess);
                    let muted = sess.settings.voice_muted.load(Ordering::Relaxed);
                    let _ = event_tx.send(AgentEvent::VoiceCallState {
                        session_id: session_id.to_string(),
                        state: "active".into(),
                        muted,
                    });
                }
                "end" => {
                    deactivate_host_voice(sess);
                    let _ = event_tx.send(AgentEvent::VoiceCallState {
                        session_id: session_id.to_string(),
                        state: "idle".into(),
                        muted: false,
                    });
                }
                _ => {}
            }
        }

        SessionMessage::ChatMessage {
            sender,
            text,
            timestamp,
        } => {
            let _ = event_tx.send(AgentEvent::ChatMessage {
                session_id: session_id.to_string(),
                sender,
                text,
                timestamp,
            });
        }

        SessionMessage::SendSas => {
            if !sess.permissions.allow_input {
                return;
            }
            let sid = session_id.to_string();
            let e2e = sess.e2e.clone();
            let out_tx = out_tx.clone();
            let p2p = sess.p2p.clone();
            tokio::task::spawn_blocking(move || {
                let (ok, message) = crate::backstage::send_windows_sas();
                let resp = SessionMessage::BackstageActionResult { ok, message };
                if !p2p.send_control_if_ready(&resp) {
                    send_encrypted_session_msg(&out_tx, &sid, &e2e, &resp);
                }
            });
        }

        SessionMessage::RemoteReboot { safe_mode } => {
            if !sess.permissions.allow_input {
                return;
            }
            sess.privacy.disable_now();
            let sid = session_id.to_string();
            let e2e = sess.e2e.clone();
            let out_tx = out_tx.clone();
            let p2p = sess.p2p.clone();
            tokio::task::spawn_blocking(move || {
                let (ok, message) = crate::backstage::trigger_remote_reboot(safe_mode);
                let resp = SessionMessage::BackstageActionResult { ok, message };
                if !p2p.send_control_if_ready(&resp) {
                    send_encrypted_session_msg(&out_tx, &sid, &e2e, &resp);
                }
            });
        }

        SessionMessage::SetPrivacyScreen { enabled } => {
            if !sess.permissions.allow_input {
                return;
            }
            let actual = sess.privacy.set_enabled(enabled);
            let resp = SessionMessage::PrivacyScreenState { enabled: actual };
            if !sess.p2p.send_control_if_ready(&resp) {
                send_encrypted_session_msg(out_tx, session_id, &sess.e2e, &resp);
            }
        }

        SessionMessage::BackstageExec {
            request_id,
            shell,
            command,
        } => {
            if !sess.permissions.allow_input {
                return;
            }
            let sid = session_id.to_string();
            let e2e = sess.e2e.clone();
            let out_tx = out_tx.clone();
            let p2p = sess.p2p.clone();
            tokio::task::spawn_blocking(move || {
                let (stdout, stderr, exit_code) =
                    crate::backstage::exec_hidden_shell(&shell, &command);
                let resp = SessionMessage::BackstageExecResult {
                    request_id,
                    stdout,
                    stderr,
                    exit_code,
                };
                if !p2p.send_control_if_ready(&resp) {
                    send_encrypted_session_msg(&out_tx, &sid, &e2e, &resp);
                }
            });
        }

        SessionMessage::BackstageSysInfoRequest => {
            let sid = session_id.to_string();
            let e2e = sess.e2e.clone();
            let out_tx = out_tx.clone();
            let p2p = sess.p2p.clone();
            tokio::task::spawn_blocking(move || {
                let resp = crate::backstage::collect_sys_info();
                if !p2p.send_control_if_ready(&resp) {
                    send_encrypted_session_msg(&out_tx, &sid, &e2e, &resp);
                }
            });
        }

        SessionMessage::BackstageKillProcess { pid } => {
            if !sess.permissions.allow_input {
                return;
            }
            let sid = session_id.to_string();
            let e2e = sess.e2e.clone();
            let out_tx = out_tx.clone();
            let p2p = sess.p2p.clone();
            tokio::task::spawn_blocking(move || {
                let (ok, message) = crate::backstage::kill_process(pid);
                let resp = SessionMessage::BackstageActionResult { ok, message };
                if !p2p.send_control_if_ready(&resp) {
                    send_encrypted_session_msg(&out_tx, &sid, &e2e, &resp);
                }
            });
        }

        SessionMessage::BackstageServiceAction { name, action } => {
            if !sess.permissions.allow_input {
                return;
            }
            let sid = session_id.to_string();
            let e2e = sess.e2e.clone();
            let out_tx = out_tx.clone();
            let p2p = sess.p2p.clone();
            tokio::task::spawn_blocking(move || {
                let (ok, message) = crate::backstage::service_action(&name, &action);
                let resp = SessionMessage::BackstageActionResult { ok, message };
                if !p2p.send_control_if_ready(&resp) {
                    send_encrypted_session_msg(&out_tx, &sid, &e2e, &resp);
                }
            });
        }

        _ => {}
    }
}

fn send_ws_signal(out_tx: &mpsc::UnboundedSender<WsMessage>, msg: &SignalMessage) {
    if let Ok(json) = serde_json::to_string(msg) {
        let _ = out_tx.send(WsMessage::Text(json.into()));
    }
}

pub(crate) fn send_encrypted_session_msg(
    out_tx: &mpsc::UnboundedSender<WsMessage>,
    session_id: &str,
    e2e: &E2eSession,
    msg: &SessionMessage,
) {
    if let Ok(bytes) = serde_json::to_vec(msg) {
        if let Ok(payload) = e2e.encrypt_b64(&bytes) {
            send_ws_signal(
                out_tx,
                &SignalMessage::EncryptedRelay {
                    session_id: session_id.to_string(),
                    payload,
                },
            );
        }
    }
}
