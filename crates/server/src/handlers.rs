use std::sync::{atomic::Ordering, Arc};

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, State,
    },
    response::IntoResponse,
    Json,
};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use remoteconnect_protocol::{normalize_device_id, IceServerConfig, SignalMessage};
use serde::Serialize;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::state::{ActiveSession, HostPeer, OutboundTx, ServerState};

/// Hard cap on any WebSocket frame (64 KB) — strictly registration & WebRTC SDP/ICE signaling only.
const MAX_WS_MESSAGE_BYTES: usize = 64 * 1024;
/// Hard cap on encrypted P2P signaling payload (16 KB) — impossible to relay video, audio, or files.
const MAX_SIGNALING_PAYLOAD_BYTES: usize = 16 * 1024;

#[derive(Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub mode: &'static str,
    pub binary_relay_enabled: bool,
    pub max_ws_message_bytes: usize,
    pub version: &'static str,
    pub uptime_secs: u64,
    pub online_hosts: usize,
    pub active_sessions: usize,
    pub auth_required: bool,
    pub turn_configured: bool,
    pub total_rx_bytes: u64,
    pub total_tx_bytes: u64,
    pub avg_rx_bytes_per_sec: f64,
    pub avg_tx_bytes_per_sec: f64,
    pub total_signaling_msgs: u64,
    pub rejected_binary_frames: u64,
    pub rejected_oversized_relays: u64,
    pub process_rss_kb: Option<u64>,
}

fn read_process_rss_kb() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                let kb = rest.split_whitespace().next()?.parse::<u64>().ok()?;
                return Some(kb);
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

pub async fn health(State(state): State<Arc<ServerState>>) -> Json<HealthResponse> {
    let uptime_secs = state.started_at.elapsed().as_secs();
    let denom = uptime_secs.max(1) as f64;
    let total_rx = state.metrics.total_rx_bytes.load(Ordering::Relaxed);
    let total_tx = state.metrics.total_tx_bytes.load(Ordering::Relaxed);

    Json(HealthResponse {
        status: "ok",
        mode: "registration-and-p2p-signaling-only",
        binary_relay_enabled: false,
        max_ws_message_bytes: MAX_WS_MESSAGE_BYTES,
        version: env!("CARGO_PKG_VERSION"),
        uptime_secs,
        online_hosts: state.hosts.len(),
        active_sessions: state.sessions.len(),
        auth_required: state.auth_token.is_some(),
        turn_configured: state.ice.is_turn_configured(),
        total_rx_bytes: total_rx,
        total_tx_bytes: total_tx,
        avg_rx_bytes_per_sec: ((total_rx as f64 / denom) * 100.0).round() / 100.0,
        avg_tx_bytes_per_sec: ((total_tx as f64 / denom) * 100.0).round() / 100.0,
        total_signaling_msgs: state.metrics.total_signaling_msgs.load(Ordering::Relaxed),
        rejected_binary_frames: state.metrics.rejected_binary_frames.load(Ordering::Relaxed),
        rejected_oversized_relays: state
            .metrics
            .rejected_oversized_relays
            .load(Ordering::Relaxed),
        process_rss_kb: read_process_rss_kb(),
    })
}

#[derive(Serialize)]
pub struct IceServersResponse {
    pub ice_servers: Vec<IceServerConfig>,
}

pub async fn ice_servers(State(state): State<Arc<ServerState>>) -> Json<IceServersResponse> {
    Json(IceServersResponse {
        ice_servers: state.resolve_ice_servers(),
    })
}

#[derive(Serialize)]
pub struct DeviceStatusResponse {
    pub device_id: String,
    pub online: bool,
    pub device_name: Option<String>,
    pub os: Option<String>,
    pub unattended_enabled: Option<bool>,
}

pub async fn device_status(
    State(state): State<Arc<ServerState>>,
    Path(id): Path<String>,
) -> Json<DeviceStatusResponse> {
    let normalized = normalize_device_id(&id);
    if let Some(host) = state.hosts.get(&normalized) {
        Json(DeviceStatusResponse {
            device_id: normalized,
            online: true,
            device_name: Some(host.device_name.clone()),
            os: Some(host.os.clone()),
            unattended_enabled: Some(host.unattended_enabled),
        })
    } else {
        Json(DeviceStatusResponse {
            device_id: normalized,
            online: false,
            device_name: None,
            os: None,
            unattended_enabled: None,
        })
    }
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<ServerState>>,
) -> impl IntoResponse {
    ws.max_message_size(MAX_WS_MESSAGE_BYTES)
        .on_upgrade(move |socket| handle_socket(socket, state))
}

#[derive(Debug, Clone)]
enum PeerRole {
    Unidentified,
    Host { device_id: String, conn_id: Uuid },
    Viewer { session_id: String },
}

fn send_signal(tx: &OutboundTx, state: &ServerState, msg: &SignalMessage) {
    if let Ok(json) = serde_json::to_string(msg) {
        state.metrics.add_tx(json.len());
        let _ = tx.send(Message::Text(json.into()));
    }
}

async fn handle_socket(socket: WebSocket, state: Arc<ServerState>) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    // Single lightweight signaling-only channel (zero media/binary relay)
    let (control_tx, mut control_rx) = mpsc::unbounded_channel::<Message>();

    let write_task = tokio::spawn(async move {
        while let Some(msg) = control_rx.recv().await {
            if ws_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    let conn_id = Uuid::new_v4();
    let mut role = PeerRole::Unidentified;

    loop {
        let next_msg = tokio::time::timeout(std::time::Duration::from_secs(75), ws_rx.next()).await;
        let Some(Ok(msg)) = (match next_msg {
            Ok(item) => item,
            Err(_) => {
                debug!(?role, "WebSocket idle timeout (75s), closing stale socket");
                break;
            }
        }) else {
            break;
        };
        match msg {
            Message::Text(text) => {
                state.metrics.add_rx(text.len());
                state
                    .metrics
                    .total_signaling_msgs
                    .fetch_add(1, Ordering::Relaxed);
                let parsed: SignalMessage = match serde_json::from_str(&text) {
                    Ok(m) => m,
                    Err(e) => {
                        warn!("Invalid JSON signal: {}", e);
                        send_signal(
                            &control_tx,
                            &state,
                            &SignalMessage::Error {
                                code: "invalid_message".into(),
                                message: format!("Malformed signal: {}", e),
                            },
                        );
                        continue;
                    }
                };

                handle_signal_message(parsed, conn_id, &mut role, &control_tx, &state);
            }
            Message::Binary(_) => {
                // Strictly registration & P2P signaling only: binary media relay is disabled.
                state
                    .metrics
                    .rejected_binary_frames
                    .fetch_add(1, Ordering::Relaxed);
                debug!(?role, "Rejected binary frame: server is signaling-only (zero media relay)");
            }
            Message::Ping(payload) => {
                let _ = control_tx.send(Message::Pong(payload));
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    // Cleanup on disconnect
    cleanup_peer(&role, &state);
    write_task.abort();
}

fn handle_signal_message(
    msg: SignalMessage,
    conn_id: Uuid,
    role: &mut PeerRole,
    tx: &OutboundTx,
    state: &Arc<ServerState>,
) {
    match msg {
        SignalMessage::RegisterHost {
            device_id,
            device_name,
            os,
            auth_token,
            unattended_enabled,
        } => {
            if !state.verify_token(&auth_token) {
                send_signal(
                    tx,
                    state,
                    &SignalMessage::Error {
                        code: "unauthorized".into(),
                        message: "Invalid server auth token".into(),
                    },
                );
                return;
            }
            let normalized = normalize_device_id(&device_id);
            let is_refresh =
                matches!(role, PeerRole::Host { device_id: d, .. } if d == &normalized);
            if !is_refresh {
                info!(
                    device_id = %normalized,
                    device_name = %device_name,
                    os = %os,
                    conn_id = %conn_id,
                    "Host registered"
                );
            }
            state.hosts.insert(
                normalized.clone(),
                HostPeer {
                    conn_id,
                    device_id: normalized.clone(),
                    device_name,
                    os,
                    unattended_enabled,
                    connected_at: Utc::now(),
                    tx: tx.clone(),
                },
            );
            *role = PeerRole::Host {
                device_id: normalized.clone(),
                conn_id,
            };
            send_signal(
                tx,
                state,
                &SignalMessage::Registered {
                    device_id: normalized,
                    server_version: env!("CARGO_PKG_VERSION").into(),
                    ice_servers: state.resolve_ice_servers(),
                },
            );
        }

        SignalMessage::ConnectRequest {
            target_device_id,
            viewer_name,
            pin,
            public_key,
            auth_token,
        } => {
            if !state.verify_token(&auth_token) {
                send_signal(
                    tx,
                    state,
                    &SignalMessage::Error {
                        code: "unauthorized".into(),
                        message: "Invalid server auth token".into(),
                    },
                );
                return;
            }

            let target = normalize_device_id(&target_device_id);
            let Some(host) = state.hosts.get(&target) else {
                send_signal(
                    tx,
                    state,
                    &SignalMessage::Error {
                        code: "host_offline".into(),
                        message: format!("Device {} is not online", target),
                    },
                );
                return;
            };

            let session_id = Uuid::new_v4().to_string();
            let host_tx = host.tx.clone();
            drop(host);

            state.sessions.insert(
                session_id.clone(),
                ActiveSession {
                    session_id: session_id.clone(),
                    host_device_id: target.clone(),
                    host_tx: host_tx.clone(),
                    viewer_tx: tx.clone(),
                    established: false,
                    created_at: Utc::now(),
                },
            );

            *role = PeerRole::Viewer {
                session_id: session_id.clone(),
            };

            info!(
                session_id = %session_id,
                target = %target,
                viewer = %viewer_name,
                "Forwarding connection request to host"
            );

            send_signal(
                &host_tx,
                state,
                &SignalMessage::IncomingConnection {
                    session_id,
                    viewer_name,
                    pin,
                    viewer_public_key: public_key,
                    ice_servers: state.resolve_ice_servers(),
                },
            );
        }

        SignalMessage::ConnectResponse {
            session_id,
            accepted,
            reason,
            host_public_key,
            displays,
            permissions,
        } => {
            let mut host_name = None;
            if let Some(mut sess) = state.sessions.get_mut(&session_id) {
                if let Some(host) = state.hosts.get(&sess.host_device_id) {
                    host_name = Some(host.device_name.clone());
                }
                sess.established = accepted;
                let viewer_tx = sess.viewer_tx.clone();
                drop(sess);

                if !accepted {
                    state.sessions.remove(&session_id);
                }

                info!(session_id = %session_id, accepted = accepted, "Host responded to session");
                send_signal(
                    &viewer_tx,
                    state,
                    &SignalMessage::SessionReady {
                        session_id,
                        accepted,
                        reason,
                        host_public_key,
                        host_name,
                        displays,
                        permissions,
                        ice_servers: if accepted {
                            state.resolve_ice_servers()
                        } else {
                            Vec::new()
                        },
                    },
                );
            }
        }

        SignalMessage::EncryptedRelay {
            session_id,
            payload,
        } => {
            // Strictly limited to small E2E-encrypted WebRTC SDP/ICE handshake messages (<= 16 KB).
            if payload.len() > MAX_SIGNALING_PAYLOAD_BYTES {
                state
                    .metrics
                    .rejected_oversized_relays
                    .fetch_add(1, Ordering::Relaxed);
                debug!(
                    session_id = %session_id,
                    bytes = payload.len(),
                    "Rejected oversized signaling payload"
                );
                return;
            }
            if let Some(sess) = state.sessions.get(&session_id) {
                if !sess.established {
                    return;
                }
                let forward = SignalMessage::EncryptedRelay {
                    session_id: session_id.clone(),
                    payload,
                };
                match role {
                    PeerRole::Host { .. } => send_signal(&sess.viewer_tx, state, &forward),
                    PeerRole::Viewer { .. } => send_signal(&sess.host_tx, state, &forward),
                    PeerRole::Unidentified => {}
                }
            }
        }

        SignalMessage::Disconnect { session_id, reason } => {
            if let Some((_, sess)) = state.sessions.remove(&session_id) {
                info!(session_id = %session_id, ?reason, "Session disconnected");
                let disc = SignalMessage::Disconnect { session_id, reason };
                match role {
                    PeerRole::Host { .. } => send_signal(&sess.viewer_tx, state, &disc),
                    PeerRole::Viewer { .. } => send_signal(&sess.host_tx, state, &disc),
                    PeerRole::Unidentified => {}
                }
            }
        }

        SignalMessage::Ping { timestamp } => {
            send_signal(tx, state, &SignalMessage::Pong { timestamp });
        }

        other => {
            debug!("Ignoring unexpected message from client: {:?}", other);
        }
    }
}

fn cleanup_peer(role: &PeerRole, state: &Arc<ServerState>) {
    match role {
        PeerRole::Host { device_id, conn_id } => {
            // CRITICAL: Only remove the host if this exact connection is still the active one!
            let removed = state
                .hosts
                .remove_if(device_id, |_, host| host.conn_id == *conn_id)
                .is_some();

            if !removed {
                debug!(
                    device_id = %device_id,
                    conn_id = %conn_id,
                    "Ignoring cleanup for superseded host socket"
                );
                return;
            }

            info!(device_id = %device_id, conn_id = %conn_id, "Host disconnected");

            // Notify any viewers connected to this host
            let affected: Vec<String> = state
                .sessions
                .iter()
                .filter(|s| s.host_device_id == *device_id)
                .map(|s| s.session_id.clone())
                .collect();

            for sid in affected {
                if let Some((_, sess)) = state.sessions.remove(&sid) {
                    send_signal(
                        &sess.viewer_tx,
                        state,
                        &SignalMessage::Disconnect {
                            session_id: sid,
                            reason: Some("Host went offline".into()),
                        },
                    );
                }
            }
        }
        PeerRole::Viewer { session_id } => {
            if let Some((_, sess)) = state.sessions.remove(session_id) {
                info!(session_id = %session_id, "Viewer disconnected");
                send_signal(
                    &sess.host_tx,
                    state,
                    &SignalMessage::Disconnect {
                        session_id: session_id.clone(),
                        reason: Some("Viewer disconnected".into()),
                    },
                );
            }
        }
        PeerRole::Unidentified => {}
    }
}
