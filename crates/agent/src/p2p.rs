//!
//! Direct WebRTC P2P DataChannel transport for ultra-low-latency remote desktop.
//! Uses `remote.2mail.us` only for E2E-encrypted SDP/ICE signaling. Once connected
//! over LAN (< 5 ms) or direct Internet UDP (15-35 ms via Cloudflare/Google STUN),
//! video, audio, and input travel 100% peer-to-peer (zero server relay).

use std::sync::{
    atomic::{AtomicBool, AtomicU16, Ordering},
    Arc,
};
use std::time::Duration;

use bytes::Bytes;
use remoteconnect_protocol::{E2eSession, IceServerConfig, SessionMessage};
use tokio::sync::{mpsc, Mutex};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tracing::{info, warn};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::APIBuilder;
use webrtc::data_channel::data_channel_message::DataChannelMessage;
use webrtc::data_channel::data_channel_state::RTCDataChannelState;
use webrtc::data_channel::RTCDataChannel;
use webrtc::ice::mdns::MulticastDnsMode;
use webrtc::ice::network_type::NetworkType;
use webrtc::ice_transport::ice_candidate::RTCIceCandidateInit;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::policy::ice_transport_policy::RTCIceTransportPolicy;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;

use crate::send_encrypted_session_msg;

#[derive(Debug, Clone, Default)]
pub struct TurnOverrides {
    pub custom_urls: Option<String>,
    pub custom_username: Option<String>,
    pub custom_credential: Option<String>,
    pub force_relay: bool,
}

pub fn build_vpn_setting_engine() -> SettingEngine {
    let mut se = SettingEngine::default();
    // Force IPv4 UDP (`Udp4`) so dual-stack IPv6 routers/Windows `::` sockets never hijack
    // or stall same-Wi-Fi LAN ICE candidate pairing (especially on ISP IPv6 fiber routers).
    se.set_network_types(vec![NetworkType::Udp4]);
    // QueryOnly resolves `.local` LAN mDNS candidates sent by Chrome/WebView2 while keeping real
    // host & VPN interface IPs (Tailscale/WireGuard/OpenVPN) unmasked so VPN/Android P2P works!
    se.set_ice_multicast_dns_mode(MulticastDnsMode::QueryOnly);
    // Tolerate VPN RTT jitter without prematurely dropping live P2P tunnels
    se.set_ice_timeouts(
        Some(Duration::from_secs(10)),
        Some(Duration::from_secs(30)),
        Some(Duration::from_secs(2)),
    );
    se
}

/// Build an `RTCConfiguration` combining default multi-provider STUN servers,
/// server-distributed ICE/TURN servers, and user-configured TURN overrides.
/// Filters out TCP/TLS TURN schemes unsupported by `webrtc-rs 0.12` (UDP `turn:` + `stun:` are kept).
pub fn build_rtc_config(
    server_ice: &[IceServerConfig],
    overrides: &TurnOverrides,
) -> RTCConfiguration {
    let mut servers: Vec<RTCIceServer> = vec![RTCIceServer {
        urls: vec![
            "stun:stun.cloudflare.com:3478".to_string(),
            "stun:stun.l.google.com:19302".to_string(),
        ],
        ..Default::default()
    }];

    let mut push_entry = |urls: &[String], user: Option<&str>, cred: Option<&str>| {
        let mut stun_urls = Vec::new();
        let mut turn_udp_urls = Vec::new();
        for raw in urls {
            let u = raw.trim();
            if u.is_empty() {
                continue;
            }
            let lower = u.to_ascii_lowercase();
            if lower.contains("//") {
                continue;
            }
            if lower.starts_with("stun:") {
                stun_urls.push(u.to_string());
            } else if lower.starts_with("turn:") {
                // webrtc-ice 0.12 only handles UDP TURN (`turn:host:port` or `?transport=udp`), not `?transport=tcp`
                if !lower.contains("transport=tcp") {
                    turn_udp_urls.push(u.to_string());
                }
            }
        }
        if !stun_urls.is_empty() {
            servers.push(RTCIceServer {
                urls: stun_urls,
                ..Default::default()
            });
        }
        let u_trim = user.map(str::trim).unwrap_or("");
        let c_trim = cred.map(str::trim).unwrap_or("");
        // Include TURN servers as automatic fallback under `RTCIceTransportPolicy::All`.
        // WebRTC always prefers direct LAN (`host`) and direct P2P (`srflx`) first;
        // TURN relay is used only when VPN / symmetric NAT blocks direct UDP.
        if !turn_udp_urls.is_empty() && !u_trim.is_empty() && !c_trim.is_empty() {
            servers.push(RTCIceServer {
                urls: turn_udp_urls,
                username: u_trim.to_string(),
                credential: c_trim.to_string(),
            });
        }
    };

    if let Some(raw_custom) = overrides.custom_urls.as_deref() {
        let custom_list: Vec<String> = raw_custom
            .split([',', ';', '\n'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if !custom_list.is_empty() {
            push_entry(
                &custom_list,
                overrides.custom_username.as_deref(),
                overrides.custom_credential.as_deref(),
            );
        }
    }

    for entry in server_ice {
        push_entry(
            &entry.urls,
            entry.username.as_deref(),
            entry.credential.as_deref(),
        );
    }

    RTCConfiguration {
        ice_servers: servers,
        ice_transport_policy: if overrides.force_relay {
            RTCIceTransportPolicy::Relay
        } else {
            RTCIceTransportPolicy::All
        },
        ..Default::default()
    }
}

#[cfg(test)]
mod ice_tests {
    use super::*;

    fn turn_server() -> IceServerConfig {
        IceServerConfig {
            urls: vec!["turn:127.0.0.1:3478".into()],
            username: Some("user".into()),
            credential: Some("password".into()),
        }
    }

    #[test]
    fn default_includes_turn_as_fallback_with_all_policy() {
        let direct = build_rtc_config(&[turn_server()], &TurnOverrides::default());
        assert_eq!(direct.ice_transport_policy, RTCIceTransportPolicy::All);
        assert!(direct.ice_servers.iter().flat_map(|s| &s.urls).any(|u| u.starts_with("turn:")));

        let relay = build_rtc_config(&[turn_server()], &TurnOverrides {
            force_relay: true,
            ..Default::default()
        });
        assert_eq!(relay.ice_transport_policy, RTCIceTransportPolicy::Relay);
        assert!(relay.ice_servers.iter().flat_map(|s| &s.urls).any(|u| u.starts_with("turn:")));
    }

    #[tokio::test]
    async fn direct_host_and_viewer_exchange_data_without_turn() {
        use remoteconnect_protocol::{EphemeralKeyPair, SignalMessage};
        let session_id = "lan-test";
        let host_key = EphemeralKeyPair::generate();
        let viewer_key = EphemeralKeyPair::generate();
        let host_public = host_key.public_key_b64();
        let viewer_public = viewer_key.public_key_b64();
        let host_e2e = Arc::new(host_key.derive_session(&viewer_public, session_id).unwrap());
        let viewer_e2e = viewer_key.derive_session(&host_public, session_id).unwrap();
        let (ws_tx, mut ws_rx) = mpsc::unbounded_channel();
        let (host_control_tx, mut host_control_rx) = mpsc::unbounded_channel();
        let host = P2pManager::spawn(
            session_id.into(), host_e2e, ws_tx, vec![], TurnOverrides::default(),
            move |msg| { let _ = host_control_tx.send(msg); }, || {}, |_| {}, |_, _| {},
        );
        let api = APIBuilder::new().with_setting_engine(build_vpn_setting_engine()).build();
        let pc = Arc::new(api.new_peer_connection(RTCConfiguration::default()).await.unwrap());
        let (candidate_tx, mut candidate_rx) = mpsc::unbounded_channel();
        pc.on_ice_candidate(Box::new(move |candidate| {
            let tx = candidate_tx.clone();
            Box::pin(async move {
                if let Some(candidate) = candidate {
                    if let Ok(init) = candidate.to_json() { let _ = tx.send(init); }
                }
            })
        }));
        let channel = pc.create_data_channel("control", None).await.unwrap();
        let (viewer_control_tx, mut viewer_control_rx) = mpsc::unbounded_channel();
        channel.on_message(Box::new(move |message| {
            let tx = viewer_control_tx.clone();
            Box::pin(async move { let _ = tx.send(message.data); })
        }));
        let (opened_tx, mut opened_rx) = mpsc::unbounded_channel();
        channel.on_open(Box::new(move || {
            let tx = opened_tx.clone();
            Box::pin(async move { let _ = tx.send(()); })
        }));
        let offer = pc.create_offer(None).await.unwrap();
        let sdp = offer.sdp.clone();
        pc.set_local_description(offer).await.unwrap();
        host.handle_offer(sdp);
        let mut pending = Vec::new();
        let mut answer_set = false;
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                tokio::select! {
                    Some(()) = opened_rx.recv() => break,
                    Some(candidate) = candidate_rx.recv() => {
                        host.handle_ice_candidate(candidate.candidate, candidate.sdp_mid, candidate.sdp_mline_index);
                    }
                    Some(WsMessage::Text(text)) = ws_rx.recv() => {
                        if let SignalMessage::EncryptedRelay { payload, .. } = serde_json::from_str(&text).unwrap() {
                            let plain = viewer_e2e.decrypt_b64(&payload).unwrap();
                            match serde_json::from_slice::<SessionMessage>(&plain).unwrap() {
                                SessionMessage::RtcAnswer { sdp } => {
                                    pc.set_remote_description(RTCSessionDescription::answer(sdp).unwrap()).await.unwrap();
                                    answer_set = true;
                                    for candidate in pending.drain(..) { pc.add_ice_candidate(candidate).await.unwrap(); }
                                }
                                SessionMessage::RtcIceCandidate { candidate, sdp_mid, sdp_mline_index } => {
                                    assert!(sdp_mid.as_deref().map_or(true, |mid| !mid.is_empty()), "ICE media ID should be omitted when unknown");
                                    let init = RTCIceCandidateInit { candidate, sdp_mid, sdp_mline_index, username_fragment: None };
                                    if answer_set { pc.add_ice_candidate(init).await.unwrap(); } else { pending.push(init); }
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }).await.expect("direct ICE connection timed out");
        assert_eq!(channel.ready_state(), RTCDataChannelState::Open);
        tokio::time::timeout(Duration::from_secs(5), async {
            while !host.control_ready.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.expect("host control channel did not open");
        let copied_files = SessionMessage::ClipboardFilesAvailable {
            files: vec![remoteconnect_protocol::ClipboardFileInfo {
                name: "sample.txt".into(), path: "C:\\sample.txt".into(), size: 5, is_dir: false,
            }],
        };
        assert!(host.send_control_ordered(&copied_files).await);
        let notice = tokio::time::timeout(Duration::from_secs(5), viewer_control_rx.recv()).await.unwrap().unwrap();
        assert!(matches!(serde_json::from_slice::<SessionMessage>(&notice).unwrap(), SessionMessage::ClipboardFilesAvailable { files } if files.len() == 1));
        let paste = SessionMessage::ClipboardFilePaste {
            transfer_id: "test".into(), file_name: "sample.txt".into(), offset: 0,
            total_size: 5, data: "aGVsbG8=".into(), is_last: true,
            paste_after_receive: true, is_dir: false, clipboard_root: None, clipboard_roots: vec![],
        };
        channel.send_text(serde_json::to_string(&paste).unwrap()).await.unwrap();
        let received = tokio::time::timeout(Duration::from_secs(5), host_control_rx.recv()).await.unwrap().unwrap();
        assert!(matches!(received, SessionMessage::ClipboardFilePaste { file_name, data, .. } if file_name == "sample.txt" && data == "aGVsbG8="));
        pc.close().await.unwrap();
        host.close();
    }
}

/// Safe chunk payload size for SCTP DataChannels over Internet UDP (lowers retransmit stalls).
const P2P_CHUNK_SIZE: usize = 16 * 1024;
/// Tight SCTP send buffer ceiling so queues never accumulate multi-frame latency!
const P2P_MAX_BUFFERED_BYTES: usize = 192 * 1024;
const P2P_RESUME_BUFFERED_BYTES: usize = 64 * 1024;

enum IceSignal {
    Offer(String),
    Candidate(RTCIceCandidateInit),
}

/// Binary packet tags on the unordered/unreliable `"input"` DataChannel.
pub const INPUT_PKT_MOUSE_MOVE: u8 = 0x10;
pub const INPUT_PKT_READY_ACK: u8 = 0x11;

pub struct P2pManager {
    session_id: String,
    e2e: Arc<E2eSession>,
    ws_out_tx: mpsc::UnboundedSender<WsMessage>,
    ice_servers: Vec<IceServerConfig>,
    turn_overrides: TurnOverrides,
    signal_tx: mpsc::UnboundedSender<IceSignal>,
    pc: Arc<Mutex<Option<Arc<RTCPeerConnection>>>>,
    pending_candidates: Arc<Mutex<Vec<RTCIceCandidateInit>>>,
    remote_desc_set: Arc<AtomicBool>,
    media_ready: Arc<AtomicBool>,
    media_congested: Arc<AtomicBool>,
    control_ready: Arc<AtomicBool>,
    media_tx: mpsc::Sender<Vec<u8>>,
    media_dc_slot: Arc<Mutex<Option<Arc<RTCDataChannel>>>>,
    control_dc_slot: Arc<Mutex<Option<Arc<RTCDataChannel>>>>,
    on_control_msg: Arc<dyn Fn(SessionMessage) + Send + Sync>,
    on_media_ready: Arc<dyn Fn() + Send + Sync>,
    on_media_msg: Arc<dyn Fn(Vec<u8>) + Send + Sync>,
    on_fast_mouse_move: Arc<dyn Fn(f64, f64) + Send + Sync>,
}

impl P2pManager {
    /// Create a P2P manager for a host session.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn<F, G, H, M>(
        session_id: String,
        e2e: Arc<E2eSession>,
        ws_out_tx: mpsc::UnboundedSender<WsMessage>,
        ice_servers: Vec<IceServerConfig>,
        turn_overrides: TurnOverrides,
        on_control_msg: F,
        on_media_ready: G,
        on_media_msg: H,
        on_fast_mouse_move: M,
    ) -> Arc<Self>
    where
        F: Fn(SessionMessage) + Send + Sync + 'static,
        G: Fn() + Send + Sync + 'static,
        H: Fn(Vec<u8>) + Send + Sync + 'static,
        M: Fn(f64, f64) + Send + Sync + 'static,
    {
        let (media_tx, mut media_rx) = mpsc::channel::<Vec<u8>>(2);
        let (signal_tx, mut signal_rx) = mpsc::unbounded_channel();
        let media_dc_slot: Arc<Mutex<Option<Arc<RTCDataChannel>>>> = Arc::new(Mutex::new(None));
        let control_dc_slot: Arc<Mutex<Option<Arc<RTCDataChannel>>>> = Arc::new(Mutex::new(None));
        let media_ready = Arc::new(AtomicBool::new(false));
        let media_congested = Arc::new(AtomicBool::new(false));
        let control_ready = Arc::new(AtomicBool::new(false));
        let pc_slot: Arc<Mutex<Option<Arc<RTCPeerConnection>>>> = Arc::new(Mutex::new(None));
        let pending_candidates: Arc<Mutex<Vec<RTCIceCandidateInit>>> =
            Arc::new(Mutex::new(Vec::new()));
        let remote_desc_set = Arc::new(AtomicBool::new(false));
        let next_msg_id = Arc::new(AtomicU16::new(1));

        // Pump media packets -> fragmented SCTP DataChannel messages with strict bufferbloat control
        {
            let media_dc_for_pump = media_dc_slot.clone();
            let media_ready_for_pump = media_ready.clone();
            let congested_for_pump = media_congested.clone();
            let msg_id_gen = next_msg_id.clone();
            tokio::spawn(async move {
                while let Some(raw_packet) = media_rx.recv().await {
                    if !media_ready_for_pump.load(Ordering::Relaxed) {
                        continue;
                    }
                    let dc_opt = media_dc_for_pump.lock().await.clone();
                    let Some(dc) = dc_opt else {
                        continue;
                    };

                    // Strict SCTP backpressure: never let SCTP queue build multi-frame latency!
                    let is_audio =
                        matches!(raw_packet.first().copied(), Some(0x02 | 0x05 | 0x06 | 0x07));
                    let mut buffered = dc.buffered_amount().await;
                    if is_audio && buffered > P2P_RESUME_BUFFERED_BYTES {
                        // Drop audio chunk under congestion so video & mouse stay ultra-responsive
                        continue;
                    }
                    if buffered > P2P_MAX_BUFFERED_BYTES {
                        congested_for_pump.store(true, Ordering::Release);
                        let wait_start = std::time::Instant::now();
                        while buffered > P2P_RESUME_BUFFERED_BYTES
                            && media_ready_for_pump.load(Ordering::Relaxed)
                            && wait_start.elapsed() < std::time::Duration::from_millis(80)
                        {
                            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                            buffered = dc.buffered_amount().await;
                        }
                        congested_for_pump.store(false, Ordering::Release);
                        if !media_ready_for_pump.load(Ordering::Relaxed) {
                            continue;
                        }
                    }

                    let msg_id = msg_id_gen.fetch_add(1, Ordering::Relaxed);
                    let total_chunks =
                        ((raw_packet.len() + P2P_CHUNK_SIZE - 1) / P2P_CHUNK_SIZE).max(1);
                    if total_chunks > u16::MAX as usize {
                        continue;
                    }
                    let total_u16 = total_chunks as u16;
                    let mut failed = false;
                    for (idx, chunk) in raw_packet.chunks(P2P_CHUNK_SIZE).enumerate() {
                        let mut framed = Vec::with_capacity(6 + chunk.len());
                        framed.extend_from_slice(&msg_id.to_be_bytes());
                        framed.extend_from_slice(&(idx as u16).to_be_bytes());
                        framed.extend_from_slice(&total_u16.to_be_bytes());
                        framed.extend_from_slice(chunk);
                        if let Err(e) = dc.send(&Bytes::from(framed)).await {
                            warn!("P2P media send failed: {}", e);
                            media_ready_for_pump.store(false, Ordering::Release);
                            congested_for_pump.store(false, Ordering::Release);
                            failed = true;
                            break;
                        }
                    }
                    if failed {
                        *media_dc_for_pump.lock().await = None;
                        congested_for_pump.store(false, Ordering::Release);
                    } else {
                        // Drain SCTP send buffer BEFORE returning to `media_rx.recv()`,
                        // and ALWAYS clear `media_congested` so capture thread can NEVER deadlock!
                        let mut post_buf = dc.buffered_amount().await;
                        if post_buf > P2P_MAX_BUFFERED_BYTES {
                            congested_for_pump.store(true, Ordering::Release);
                            let drain_start = std::time::Instant::now();
                            while post_buf > P2P_RESUME_BUFFERED_BYTES
                                && media_ready_for_pump.load(Ordering::Relaxed)
                                && drain_start.elapsed() < std::time::Duration::from_millis(90)
                            {
                                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                                post_buf = dc.buffered_amount().await;
                            }
                        }
                        congested_for_pump.store(false, Ordering::Release);
                    }
                }
            });
        }

        let manager = Arc::new(Self {
            session_id,
            e2e,
            ws_out_tx,
            ice_servers,
            turn_overrides,
            signal_tx,
            pc: pc_slot,
            pending_candidates,
            remote_desc_set,
            media_ready,
            media_congested,
            control_ready,
            media_tx,
            media_dc_slot,
            control_dc_slot,
            on_control_msg: Arc::new(on_control_msg),
            on_media_ready: Arc::new(on_media_ready),
            on_media_msg: Arc::new(on_media_msg),
            on_fast_mouse_move: Arc::new(on_fast_mouse_move),
        });
        // Process signaling in the order received. Spawning an independent task for
        // every offer and candidate can attach fast LAN candidates to an old peer.
        let weak_manager = Arc::downgrade(&manager);
        tokio::spawn(async move {
            while let Some(signal) = signal_rx.recv().await {
                let Some(mgr) = weak_manager.upgrade() else { break };
                match signal {
                    IceSignal::Offer(sdp) => {
                        if let Err(e) = mgr.handle_offer_inner(sdp).await {
                            warn!("WebRTC P2P offer handling failed: {}", e);
                        }
                    }
                    IceSignal::Candidate(init) => {
                        if !mgr.remote_desc_set.load(Ordering::Acquire) {
                            mgr.pending_candidates.lock().await.push(init);
                        } else if let Some(pc) = mgr.pc.lock().await.clone() {
                            tokio::spawn(async move {
                                if let Err(e) = pc.add_ice_candidate(init).await {
                                    warn!("Could not add remote ICE candidate: {}", e);
                                }
                            });
                        }
                    }
                }
            }
        });
        manager
    }
    #[inline]
    pub fn is_media_ready(&self) -> bool {
        self.media_ready.load(Ordering::Acquire)
    }

    #[inline]
    pub fn is_control_ready(&self) -> bool {
        self.control_ready.load(Ordering::Acquire)
    }

    #[inline]
    pub fn media_capacity(&self) -> usize {
        if self.media_congested.load(Ordering::Acquire) {
            return 0;
        }
        self.media_tx.capacity()
    }

    /// Blocking send from the dedicated capture OS thread. Returns `true` if sent via P2P.
    pub fn send_media_blocking(&self, raw_packet: Vec<u8>) -> bool {
        if !self.is_media_ready() {
            return false;
        }
        self.media_tx.blocking_send(raw_packet).is_ok()
    }

    /// Non-blocking try_send for audio chunks from async tasks. Returns `true` if queued on P2P.
    pub fn try_send_media(&self, raw_packet: Vec<u8>) -> bool {
        if !self.is_media_ready() {
            return false;
        }
        self.media_tx.try_send(raw_packet).is_ok()
    }

    /// Send a control `SessionMessage` directly over the P2P control DataChannel if open.
    pub fn send_control_if_ready(self: &Arc<Self>, msg: &SessionMessage) -> bool {
        if !self.control_ready.load(Ordering::Acquire) {
            return false;
        }
        let Ok(json) = serde_json::to_string(msg) else {
            return false;
        };
        let slot = self.control_dc_slot.clone();
        let ready = self.control_ready.clone();
        tokio::spawn(async move {
            let dc_opt = slot.lock().await.clone();
            if let Some(dc) = dc_opt {
                if dc.send_text(json).await.is_err() {
                    ready.store(false, Ordering::Release);
                }
            }
        });
        true
    }

    /// Send a control `SessionMessage` strictly in-order with SCTP backpressure (for multi-chunk file downloads).
    pub async fn send_control_ordered(self: &Arc<Self>, msg: &SessionMessage) -> bool {
        if !self.control_ready.load(Ordering::Acquire) {
            return false;
        }
        let Ok(json) = serde_json::to_string(msg) else {
            return false;
        };
        let dc_opt = self.control_dc_slot.lock().await.clone();
        let Some(dc) = dc_opt else {
            return false;
        };
        let wait_start = std::time::Instant::now();
        while dc.buffered_amount().await > 768 * 1024
            && self.control_ready.load(Ordering::Acquire)
            && wait_start.elapsed() < std::time::Duration::from_secs(30)
        {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        if dc.send_text(json).await.is_err() {
            self.control_ready.store(false, Ordering::Release);
            return false;
        }
        true
    }

    /// Process an incoming WebRTC SDP offer from the viewer and send back an SDP answer.
    pub fn handle_offer(self: &Arc<Self>, sdp: String) {
        let _ = self.signal_tx.send(IceSignal::Offer(sdp));
    }

    async fn handle_offer_inner(self: &Arc<Self>, sdp: String) -> anyhow::Result<()> {
        // Close any previous peer connection
        let had_previous_pc = self.pc.lock().await.take();
        if let Some(old_pc) = &had_previous_pc {
            let _ = old_pc.close().await;
        }
        self.media_ready.store(false, Ordering::Release);
        self.control_ready.store(false, Ordering::Release);
        self.remote_desc_set.store(false, Ordering::Release);
        // Only clear queued candidates when renegotiating after a previous PeerConnection.
        // On a fresh session, LAN host candidates can arrive over WebSocket milliseconds
        // before `rtc_offer` — clearing them would drop same-Wi-Fi direct candidates!
        if had_previous_pc.is_some() {
            self.pending_candidates.lock().await.clear();
        }

        let se = build_vpn_setting_engine();
        let api = APIBuilder::new().with_setting_engine(se).build();
        let config = build_rtc_config(&self.ice_servers, &self.turn_overrides);

        let pc = Arc::new(api.new_peer_connection(config).await?);

        // Send local ICE candidates back to viewer via E2E WebSocket signaling
        {
            let sid = self.session_id.clone();
            let e2e = self.e2e.clone();
            let ws_tx = self.ws_out_tx.clone();
            pc.on_ice_candidate(Box::new(move |cand_opt| {
                let sid = sid.clone();
                let e2e = e2e.clone();
                let ws_tx = ws_tx.clone();
                Box::pin(async move {
                    if let Some(cand) = cand_opt {
                        if let Ok(init) = cand.to_json() {
                            if !init.candidate.is_empty() {
                                send_encrypted_session_msg(
                                    &ws_tx,
                                    &sid,
                                    &e2e,
                                    &SessionMessage::RtcIceCandidate {
                                        candidate: init.candidate,
                                        // webrtc-rs 0.12 emits an empty sdpMid by default.
                                        // Omit the unknown MID and use the m-line index.
                                        sdp_mid: init.sdp_mid.filter(|mid| !mid.is_empty()),
                                        sdp_mline_index: init.sdp_mline_index,
                                    },
                                );
                            }
                        }
                    }
                })
            }));
        }

        // Monitor connection state to mark P2P channels unavailable on disconnect
        {
            let media_ready = self.media_ready.clone();
            let control_ready = self.control_ready.clone();
            let media_slot = self.media_dc_slot.clone();
            let control_slot = self.control_dc_slot.clone();
            let sid = self.session_id.clone();
            pc.on_peer_connection_state_change(Box::new(move |state: RTCPeerConnectionState| {
                let media_ready = media_ready.clone();
                let control_ready = control_ready.clone();
                let media_slot = media_slot.clone();
                let control_slot = control_slot.clone();
                let sid = sid.clone();
                Box::pin(async move {
                    info!(session_id = %sid, state = ?state, "WebRTC P2P state changed");
                    if matches!(
                        state,
                        RTCPeerConnectionState::Disconnected
                            | RTCPeerConnectionState::Failed
                            | RTCPeerConnectionState::Closed
                    ) {
                        media_ready.store(false, Ordering::Release);
                        control_ready.store(false, Ordering::Release);
                        *media_slot.lock().await = None;
                        *control_slot.lock().await = None;
                    }
                })
            }));
        }

        // Handle incoming DataChannels created by the viewer ("control" and "media")
        {
            let media_ready = self.media_ready.clone();
            let control_ready = self.control_ready.clone();
            let media_slot = self.media_dc_slot.clone();
            let control_slot = self.control_dc_slot.clone();
            let on_control = self.on_control_msg.clone();
            let on_media_ready = self.on_media_ready.clone();
            let on_media_msg = self.on_media_msg.clone();
            let on_fast_mouse = self.on_fast_mouse_move.clone();
            let sid = self.session_id.clone();

            pc.on_data_channel(Box::new(move |dc: Arc<RTCDataChannel>| {
                let label = dc.label().to_string();
                let media_ready = media_ready.clone();
                let control_ready = control_ready.clone();
                let media_slot = media_slot.clone();
                let control_slot = control_slot.clone();
                let on_control = on_control.clone();
                let on_media_ready = on_media_ready.clone();
                let on_media_msg = on_media_msg.clone();
                let on_fast_mouse = on_fast_mouse.clone();
                let sid = sid.clone();

                Box::pin(async move {
                    if label == "media" {
                        let dc_open = dc.clone();
                        let media_slot_open = media_slot.clone();
                        let media_ready_open = media_ready.clone();
                        let on_ready = on_media_ready.clone();
                        let sid_open = sid.clone();
                        let dc_check = dc.clone();
                        let media_slot_check = media_slot.clone();
                        let media_ready_check = media_ready.clone();
                        let on_ready_check = on_media_ready.clone();
                        let sid_check = sid.clone();
                        dc.on_open(Box::new(move || {
                            let dc_open = dc_open.clone();
                            let media_slot_open = media_slot_open.clone();
                            let media_ready_open = media_ready_open.clone();
                            let on_ready = on_ready.clone();
                            let sid_open = sid_open.clone();
                            Box::pin(async move {
                                info!(session_id = %sid_open, "P2P media DataChannel OPEN — starting direct P2P stream!");
                                *media_slot_open.lock().await = Some(dc_open);
                                // Force IDR keyframe BEFORE enabling media_ready so the very first frame is an IDR
                                on_ready();
                                media_ready_open.store(true, Ordering::Release);
                            })
                        }));
                        // Guard against race where DataChannel is already Open before on_open is registered
                        if dc_check.ready_state() == RTCDataChannelState::Open {
                            info!(session_id = %sid_check, "P2P media DataChannel already OPEN on arrival");
                            *media_slot_check.lock().await = Some(dc_check);
                            on_ready_check();
                            media_ready_check.store(true, Ordering::Release);
                        }

                        let media_slot_close = media_slot.clone();
                        let media_ready_close = media_ready.clone();
                        dc.on_close(Box::new(move || {
                            let media_slot_close = media_slot_close.clone();
                            let media_ready_close = media_ready_close.clone();
                            Box::pin(async move {
                                media_ready_close.store(false, Ordering::Release);
                                *media_slot_close.lock().await = None;
                            })
                        }));

                        // Full-duplex media DataChannel: receive incoming voice PCM from viewer
                        let on_media_rx = on_media_msg.clone();
                        dc.on_message(Box::new(move |msg: DataChannelMessage| {
                            if !msg.is_string && !msg.data.is_empty() {
                                on_media_rx(msg.data.to_vec());
                            }
                            Box::pin(async {})
                        }));
                    } else if label == "control" {
                        let dc_open = dc.clone();
                        let control_slot_open = control_slot.clone();
                        let control_ready_open = control_ready.clone();
                        let sid_open = sid.clone();
                        let dc_check = dc.clone();
                        let control_slot_check = control_slot.clone();
                        let control_ready_check = control_ready.clone();
                        let sid_check = sid.clone();
                        dc.on_open(Box::new(move || {
                            let dc_open = dc_open.clone();
                            let control_slot_open = control_slot_open.clone();
                            let control_ready_open = control_ready_open.clone();
                            let sid_open = sid_open.clone();
                            Box::pin(async move {
                                info!(session_id = %sid_open, "P2P control DataChannel OPEN");
                                *control_slot_open.lock().await = Some(dc_open);
                                control_ready_open.store(true, Ordering::Release);
                            })
                        }));
                        // Guard against race where control DataChannel is already Open on arrival
                        if dc_check.ready_state() == RTCDataChannelState::Open {
                            info!(session_id = %sid_check, "P2P control DataChannel already OPEN on arrival");
                            *control_slot_check.lock().await = Some(dc_check);
                            control_ready_check.store(true, Ordering::Release);
                        }

                        let control_slot_close = control_slot.clone();
                        let control_ready_close = control_ready.clone();
                        dc.on_close(Box::new(move || {
                            let control_slot_close = control_slot_close.clone();
                            let control_ready_close = control_ready_close.clone();
                            Box::pin(async move {
                                control_ready_close.store(false, Ordering::Release);
                                *control_slot_close.lock().await = None;
                            })
                        }));

                        let dc_reply = dc.clone();
                        dc.on_message(Box::new(move |msg: DataChannelMessage| {
                            let on_control = on_control.clone();
                            let dc_reply = dc_reply.clone();
                            Box::pin(async move {
                                if let Ok(smsg) =
                                    serde_json::from_slice::<SessionMessage>(&msg.data)
                                {
                                    if let SessionMessage::P2pPing { timestamp } = smsg {
                                        if let Ok(pong) = serde_json::to_string(
                                            &SessionMessage::P2pPong { timestamp },
                                        ) {
                                            let _ = dc_reply.send_text(pong).await;
                                        }
                                        return;
                                    }
                                    on_control(smsg);
                                }
                            })
                        }));
                    } else if label == "input" {
                        // Dedicated unordered/unreliable binary DataChannel for zero-friction,
                        // zero-head-of-line-blocking mouse movement (9-byte packet, zero JSON).
                        let dc_open = dc.clone();
                        let sid_open = sid.clone();
                        let dc_check = dc.clone();
                        let sid_check = sid.clone();
                        dc.on_open(Box::new(move || {
                            let dc_open = dc_open.clone();
                            let sid_open = sid_open.clone();
                            Box::pin(async move {
                                info!(session_id = %sid_open, "P2P fast binary input DataChannel OPEN");
                                let _ = dc_open.send(&Bytes::from_static(&[INPUT_PKT_READY_ACK])).await;
                            })
                        }));
                        if dc_check.ready_state() == RTCDataChannelState::Open {
                            info!(session_id = %sid_check, "P2P fast binary input DataChannel already OPEN on arrival");
                            let _ = dc_check.send(&Bytes::from_static(&[INPUT_PKT_READY_ACK])).await;
                        }

                        let on_fast = on_fast_mouse.clone();
                        dc.on_message(Box::new(move |msg: DataChannelMessage| {
                            if !msg.is_string && msg.data.len() >= 9 && msg.data[0] == INPUT_PKT_MOUSE_MOVE {
                                let x = f32::from_be_bytes([
                                    msg.data[1],
                                    msg.data[2],
                                    msg.data[3],
                                    msg.data[4],
                                ]) as f64;
                                let y = f32::from_be_bytes([
                                    msg.data[5],
                                    msg.data[6],
                                    msg.data[7],
                                    msg.data[8],
                                ]) as f64;
                                if x.is_finite() && y.is_finite() {
                                    on_fast(x, y);
                                }
                            }
                            Box::pin(async {})
                        }));
                    }
                })
            }));
        }

        let offer = RTCSessionDescription::offer(sdp)?;
        pc.set_remote_description(offer).await?;

        // Create & send the SDP answer IMMEDIATELY before processing queued ICE candidates
        // so a slow `.local` mDNS candidate can NEVER delay or starve `RtcAnswer`!
        let answer = pc.create_answer(None).await?;
        let answer_sdp = answer.sdp.clone();
        pc.set_local_description(answer).await?;

        send_encrypted_session_msg(
            &self.ws_out_tx,
            &self.session_id,
            &self.e2e,
            &SessionMessage::RtcAnswer { sdp: answer_sdp },
        );

        // Store `pc` BEFORE flipping `remote_desc_set = true` so incoming ICE candidates
        // are NEVER dropped, then drain any pre-answer candidates asynchronously in parallel.
        *self.pc.lock().await = Some(pc.clone());
        let queued: Vec<RTCIceCandidateInit> = {
            let mut q = self.pending_candidates.lock().await;
            self.remote_desc_set.store(true, Ordering::Release);
            std::mem::take(&mut *q)
        };
        for cand in queued {
            let pc_c = pc.clone();
            tokio::spawn(async move {
                let _ = pc_c.add_ice_candidate(cand).await;
            });
        }

        Ok(())
    }

    pub fn handle_ice_candidate(
        self: &Arc<Self>,
        candidate: String,
        sdp_mid: Option<String>,
        sdp_mline_index: Option<u16>,
    ) {
        let init = RTCIceCandidateInit {
                candidate,
                sdp_mid,
                sdp_mline_index,
                username_fragment: None,
        };
        let _ = self.signal_tx.send(IceSignal::Candidate(init));
    }

    pub fn close(self: &Arc<Self>) {
        self.media_ready.store(false, Ordering::Release);
        self.control_ready.store(false, Ordering::Release);
        let pc_slot = self.pc.clone();
        let media_slot = self.media_dc_slot.clone();
        let control_slot = self.control_dc_slot.clone();
        tokio::spawn(async move {
            *media_slot.lock().await = None;
            *control_slot.lock().await = None;
            if let Some(pc) = pc_slot.lock().await.take() {
                let _ = pc.close().await;
            }
        });
    }
}
