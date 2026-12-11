//! Native Rust WebRTC P2P + OpenH264 remote desktop viewer client.
//! Used directly by the GPU `egui` native UI (`native_ui.rs`) so connecting from
//! Native Mode never opens an external browser!

use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;
use remoteconnect_protocol::{
    DisplayInfo, E2eSession, EphemeralKeyPair, MouseBtn, SessionMessage, SessionPermissions,
    SignalMessage,
};
use tokio::sync::{mpsc, Mutex as AsyncMutex};
use tokio_tungstenite::{connect_async_with_config, tungstenite::Message as WsMessage};
use tracing::{info, warn};
use webrtc::api::APIBuilder;
use webrtc::data_channel::data_channel_init::RTCDataChannelInit;
use webrtc::data_channel::data_channel_message::DataChannelMessage;
use webrtc::data_channel::RTCDataChannel;
use webrtc::ice_transport::ice_candidate::RTCIceCandidateInit;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;

use crate::p2p::{
    build_rtc_config, build_vpn_setting_engine, TurnOverrides, INPUT_PKT_MOUSE_MOVE,
    INPUT_PKT_READY_ACK,
};
use crate::voice::{
    encode_voice_packet, spawn_mic_capture, OpusVoiceDecoder, OpusVoiceEncoder, VoicePlayer,
    PACKET_AUDIO_OPUS, PACKET_VOICE_OPUS, PACKET_VOICE_PCM,
};
use crate::{PACKET_AUDIO_PCM16, PACKET_VIDEO_H264};

pub struct DecodedRgbaFrame {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    pub seq: u64,
}

pub struct ViewerSharedState {
    pub status: String,
    pub status_detail: String,
    pub host_name: String,
    pub displays: Vec<DisplayInfo>,
    pub permissions: SessionPermissions,
    pub p2p_connected: bool,
    pub live_fps: u32,
    pub live_kbps: u32,
    pub rtt_ms: Option<u32>,
    pub voice_active: bool,
    pub voice_muted: bool,
    pub chat_messages: Vec<(String, String, bool)>,
    pub latest_frame: Option<DecodedRgbaFrame>,
}

impl Default for ViewerSharedState {
    fn default() -> Self {
        Self {
            status: "connecting".into(),
            status_detail: "Conectando al servidor Rust...".into(),
            host_name: "Equipo Remoto".into(),
            displays: vec![],
            permissions: SessionPermissions::default(),
            p2p_connected: false,
            live_fps: 0,
            live_kbps: 0,
            rtt_ms: None,
            voice_active: false,
            voice_muted: false,
            chat_messages: vec![],
            latest_frame: None,
        }
    }
}

pub struct NativeViewerConfig {
    pub server_url: String,
    pub target_device_id: String,
    pub viewer_name: String,
    pub pin: Option<String>,
    pub auth_token: Option<String>,
    pub initial_fps: u8,
    pub initial_bitrate_kbps: u32,
    pub initial_scale: f32,
    pub mute_audio_on_connect: bool,
    pub custom_turn_urls: Option<String>,
    pub custom_turn_username: Option<String>,
    pub custom_turn_credential: Option<String>,
    pub force_turn_relay: bool,
}

enum ViewerCmd {
    MouseMove(f64, f64),
    SendControl(SessionMessage),
    SetAudioMuted(bool),
    StartVoice,
    EndVoice,
    SetVoiceMuted(bool),
    Disconnect,
}

#[derive(Clone)]
pub struct NativeViewerHandle {
    cmd_tx: mpsc::UnboundedSender<ViewerCmd>,
    pub state: Arc<Mutex<ViewerSharedState>>,
}

impl NativeViewerHandle {
    pub fn send_mouse_move(&self, x: f64, y: f64) {
        let _ = self.cmd_tx.send(ViewerCmd::MouseMove(x, y));
    }

    pub fn send_mouse_button(&self, button: MouseBtn, pressed: bool, x: f64, y: f64) {
        let _ = self
            .cmd_tx
            .send(ViewerCmd::SendControl(SessionMessage::MouseButton {
                button,
                pressed,
                x,
                y,
            }));
    }

    pub fn send_mouse_scroll(&self, delta_x: i32, delta_y: i32) {
        let _ = self
            .cmd_tx
            .send(ViewerCmd::SendControl(SessionMessage::MouseScroll {
                delta_x,
                delta_y,
            }));
    }

    pub fn send_key_event(&self, code: String, key: String, pressed: bool) {
        let _ = self
            .cmd_tx
            .send(ViewerCmd::SendControl(SessionMessage::KeyEvent {
                code,
                key,
                pressed,
            }));
    }

    pub fn send_stream_config(
        &self,
        fps: u8,
        bitrate_kbps: u32,
        display_index: usize,
        scale: f32,
        show_cursor: bool,
    ) {
        let _ = self
            .cmd_tx
            .send(ViewerCmd::SendControl(SessionMessage::StreamConfig {
                fps,
                quality: 85,
                display_index,
                scale,
                bitrate_kbps,
                show_cursor,
            }));
    }

    pub fn request_keyframe(&self) {
        let _ = self
            .cmd_tx
            .send(ViewerCmd::SendControl(SessionMessage::RequestKeyframe));
    }

    pub fn set_audio_muted(&self, muted: bool) {
        let _ = self.cmd_tx.send(ViewerCmd::SetAudioMuted(muted));
    }

    pub fn start_voice_call(&self) {
        let _ = self.cmd_tx.send(ViewerCmd::StartVoice);
    }

    pub fn end_voice_call(&self) {
        let _ = self.cmd_tx.send(ViewerCmd::EndVoice);
    }

    pub fn set_voice_muted(&self, muted: bool) {
        let _ = self.cmd_tx.send(ViewerCmd::SetVoiceMuted(muted));
    }

    pub fn send_chat(&self, sender: String, text: String) {
        let clean = text.trim().to_string();
        if clean.is_empty() {
            return;
        }
        let timestamp = chrono::Utc::now().timestamp_millis() as u64;
        if let Ok(mut st) = self.state.lock() {
            st.chat_messages.push((sender.clone(), clean.clone(), true));
            if st.chat_messages.len() > 80 {
                let n = st.chat_messages.len() - 80;
                st.chat_messages.drain(..n);
            }
        }
        let _ = self
            .cmd_tx
            .send(ViewerCmd::SendControl(SessionMessage::ChatMessage {
                sender,
                text: clean,
                timestamp,
            }));
    }

    pub fn disconnect(&self) {
        let _ = self.cmd_tx.send(ViewerCmd::Disconnect);
    }
}

struct ChunkAssembly {
    total: usize,
    received: usize,
    parts: Vec<Option<Vec<u8>>>,
}

/// Start a native Rust WebRTC P2P viewer session on the provided Tokio runtime.
pub fn start_native_viewer<F>(
    rt: &tokio::runtime::Runtime,
    cfg: NativeViewerConfig,
    on_repaint: F,
) -> NativeViewerHandle
where
    F: Fn() + Send + Sync + 'static,
{
    let state = Arc::new(Mutex::new(ViewerSharedState {
        host_name: cfg.target_device_id.clone(),
        ..Default::default()
    }));
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let state_task = state.clone();
    let repaint_cb: Arc<dyn Fn() + Send + Sync> = Arc::new(on_repaint);

    rt.spawn(async move {
        run_viewer_session(cfg, state_task, cmd_rx, repaint_cb).await;
    });

    NativeViewerHandle { cmd_tx, state }
}

async fn run_viewer_session(
    cfg: NativeViewerConfig,
    state: Arc<Mutex<ViewerSharedState>>,
    mut cmd_rx: mpsc::UnboundedReceiver<ViewerCmd>,
    repaint: Arc<dyn Fn() + Send + Sync>,
) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut key_pair = Some(EphemeralKeyPair::generate());
    let pub_key = key_pair.as_ref().unwrap().public_key_b64();

    let ws_stream = match connect_async_with_config(&cfg.server_url, None, true).await {
        Ok((s, _)) => s,
        Err(e) => {
            if let Ok(mut st) = state.lock() {
                st.status = "disconnected".into();
                st.status_detail = format!("No se pudo conectar al servidor: {}", e);
            }
            repaint();
            return;
        }
    };

    let (mut ws_tx, mut ws_rx) = ws_stream.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WsMessage>();
    let ws_writer = tokio::spawn(async move {
        while let Some(m) = out_rx.recv().await {
            if ws_tx.send(m).await.is_err() {
                break;
            }
        }
    });

    let send_sig = |msg: &SignalMessage| {
        if let Ok(json) = serde_json::to_string(msg) {
            let _ = out_tx.send(WsMessage::Text(json.into()));
        }
    };

    let has_pin = cfg.pin.as_deref().map(|p| !p.trim().is_empty()).unwrap_or(false);
    if let Ok(mut st) = state.lock() {
        if has_pin {
            st.status = "connecting".into();
            st.status_detail = "Verificando PIN/contraseña...".into();
        } else {
            st.status = "waiting_approval".into();
            st.status_detail = "Esperando respuesta del equipo remoto...".into();
        }
    }
    repaint();

    send_sig(&SignalMessage::ConnectRequest {
        target_device_id: cfg.target_device_id.clone(),
        viewer_name: cfg.viewer_name.clone(),
        pin: cfg.pin.clone().filter(|p| !p.trim().is_empty()),
        public_key: pub_key,
        auth_token: cfg.auth_token.clone(),
    });

    // Dedicated OS thread for OpenH264 H.264 -> RGBA8 decoding (never blocks Tokio/UI!)
    let session_alive = Arc::new(AtomicBool::new(true));
    let (h264_tx, mut h264_rx) = mpsc::channel::<Vec<u8>>(32);
    let (kf_req_tx, mut kf_req_rx) = mpsc::unbounded_channel::<()>();
    let need_kf_reset = Arc::new(AtomicBool::new(false));
    let frames_counter = Arc::new(AtomicU32::new(0));
    let bytes_counter = Arc::new(AtomicU64::new(0));
    {
        let state_dec = state.clone();
        let repaint_dec = repaint.clone();
        let frames_c = frames_counter.clone();
        let alive_dec = session_alive.clone();
        let need_kf_dec = need_kf_reset.clone();
        let kf_tx_dec = kf_req_tx.clone();
        std::thread::spawn(move || {
            let Ok(mut decoder) = Decoder::new() else {
                warn!("Failed to initialize OpenH264 native decoder");
                return;
            };
            let mut seq: u64 = 0;
            let mut awaiting_kf = true;
            let mut consecutive_none: u32 = 0;
            while alive_dec.load(Ordering::Relaxed) {
                let Some(pkt) = h264_rx.blocking_recv() else {
                    break;
                };
                if pkt.len() <= 14 {
                    continue;
                }
                let is_kf = pkt[1] == 1;
                if need_kf_dec.swap(false, Ordering::AcqRel) && !is_kf {
                    awaiting_kf = true;
                    let _ = kf_tx_dec.send(());
                }
                if awaiting_kf && !is_kf {
                    continue;
                }
                if is_kf {
                    awaiting_kf = false;
                    consecutive_none = 0;
                }
                let annex_b = &pkt[14..];
                match decoder.decode(annex_b) {
                    Ok(Some(yuv)) => {
                        consecutive_none = 0;
                        let (w, h) = yuv.dimensions();
                        if w > 0 && h > 0 {
                            let mut rgba = vec![255u8; w * h * 4];
                            yuv.write_rgba8(&mut rgba);
                            seq += 1;
                            frames_c.fetch_add(1, Ordering::Relaxed);
                            if let Ok(mut st) = state_dec.lock() {
                                st.latest_frame = Some(DecodedRgbaFrame {
                                    width: w,
                                    height: h,
                                    rgba,
                                    seq,
                                });
                            }
                            repaint_dec();
                        }
                    }
                    Ok(None) => {
                        consecutive_none += 1;
                        if consecutive_none >= 15 {
                            consecutive_none = 0;
                            awaiting_kf = true;
                            if let Ok(fresh) = Decoder::new() {
                                decoder = fresh;
                            }
                            let _ = kf_tx_dec.send(());
                        }
                    }
                    Err(e) => {
                        warn!("OpenH264 native decode error (requesting keyframe): {}", e);
                        consecutive_none = 0;
                        awaiting_kf = true;
                        if let Ok(fresh) = Decoder::new() {
                            decoder = fresh;
                        }
                        let _ = kf_tx_dec.send(());
                    }
                }
            }
        });
    }

    // Native system audio & voice playback via cpal
    let audio_muted = Arc::new(AtomicBool::new(cfg.mute_audio_on_connect));
    let voice_active = Arc::new(AtomicBool::new(false));
    let voice_muted = Arc::new(AtomicBool::new(false));
    let voice_last_playback_ms = Arc::new(AtomicU64::new(0));
    let sys_dummy_ts = Arc::new(AtomicU64::new(0));
    let sys_audio_player = VoicePlayer::spawn(session_alive.clone(), sys_dummy_ts);
    let voice_player = VoicePlayer::spawn(session_alive.clone(), voice_last_playback_ms.clone());

    let mut e2e_opt: Option<Arc<E2eSession>> = None;
    let mut session_id_opt: Option<String> = None;
    let pc_slot: Arc<AsyncMutex<Option<Arc<RTCPeerConnection>>>> = Arc::new(AsyncMutex::new(None));
    let control_dc_slot: Arc<AsyncMutex<Option<Arc<RTCDataChannel>>>> =
        Arc::new(AsyncMutex::new(None));
    let media_dc_slot: Arc<AsyncMutex<Option<Arc<RTCDataChannel>>>> =
        Arc::new(AsyncMutex::new(None));
    let input_dc_slot: Arc<AsyncMutex<Option<Arc<RTCDataChannel>>>> =
        Arc::new(AsyncMutex::new(None));
    let input_dc_ready = Arc::new(AtomicBool::new(false));
    let remote_desc_set = Arc::new(AtomicBool::new(false));
    let pending_ice: Arc<AsyncMutex<Vec<RTCIceCandidateInit>>> =
        Arc::new(AsyncMutex::new(Vec::new()));

    let mut stats_interval = tokio::time::interval(Duration::from_secs(1));
    let mut ping_interval = tokio::time::interval(Duration::from_millis(2500));
    let mut ws_keepalive = tokio::time::interval(Duration::from_secs(15));
    let mut last_stats_time = Instant::now();
    let mut last_kf_req = Instant::now() - Duration::from_secs(5);
    let mut zero_fps_with_traffic_secs: u32 = 0;

    loop {
        tokio::select! {
            Some(()) = kf_req_rx.recv() => {
                if last_kf_req.elapsed() >= Duration::from_millis(600) {
                    last_kf_req = Instant::now();
                    if let Some(dc) = control_dc_slot.lock().await.as_ref() {
                        if let Ok(json) = serde_json::to_string(&SessionMessage::RequestKeyframe) {
                            let _ = dc.send_text(json).await;
                        }
                    }
                }
            }

            _ = stats_interval.tick() => {
                let elapsed = last_stats_time.elapsed().as_secs_f64().max(0.5);
                last_stats_time = Instant::now();
                let f = frames_counter.swap(0, Ordering::Relaxed);
                let b = bytes_counter.swap(0, Ordering::Relaxed);
                let p2p_up = if let Ok(mut st) = state.lock() {
                    st.live_fps = ((f as f64) / elapsed).round() as u32;
                    st.live_kbps = (((b as f64) * 8.0) / 1000.0 / elapsed).round() as u32;
                    st.p2p_connected
                } else {
                    false
                };
                if p2p_up && b > 512 && f == 0 {
                    zero_fps_with_traffic_secs += 1;
                    if zero_fps_with_traffic_secs >= 2 {
                        zero_fps_with_traffic_secs = 0;
                        need_kf_reset.store(true, Ordering::Release);
                        let _ = kf_req_tx.send(());
                    }
                } else {
                    zero_fps_with_traffic_secs = 0;
                }
                repaint();
            }

            _ = ping_interval.tick() => {
                if let Some(dc) = control_dc_slot.lock().await.as_ref() {
                    let ts = chrono::Utc::now().timestamp_millis() as u64;
                    if let Ok(json) = serde_json::to_string(&SessionMessage::P2pPing { timestamp: ts }) {
                        let _ = dc.send_text(json).await;
                    }
                }
            }

            _ = ws_keepalive.tick() => {
                let ts = chrono::Utc::now().timestamp_millis() as u64;
                send_sig(&SignalMessage::Ping { timestamp: ts });
            }

            cmd_opt = cmd_rx.recv() => {
                match cmd_opt {
                    Some(ViewerCmd::Disconnect) | None => {
                        if let Some(sid) = &session_id_opt {
                            send_sig(&SignalMessage::Disconnect {
                                session_id: sid.clone(),
                                reason: Some("Viewer disconnected".into()),
                            });
                        }
                        break;
                    }
                    Some(ViewerCmd::SetAudioMuted(m)) => {
                        audio_muted.store(m, Ordering::Relaxed);
                    }
                    Some(ViewerCmd::StartVoice) => {
                        if !voice_active.swap(true, Ordering::SeqCst) {
                            voice_muted.store(false, Ordering::Relaxed);
                            sys_audio_player.clear();
                            if let Ok(mut st) = state.lock() {
                                st.voice_active = true;
                                st.voice_muted = false;
                            }
                            if let Some(dc) = control_dc_slot.lock().await.as_ref() {
                                if let Ok(json) = serde_json::to_string(&SessionMessage::VoiceCallControl { action: "start".into() }) {
                                    let _ = dc.send_text(json).await;
                                }
                            }
                            let va = voice_active.clone();
                            let vm = voice_muted.clone();
                            let duck = voice_last_playback_ms.clone();
                            let mdc_slot = media_dc_slot.clone();
                            let mut mic_rx = spawn_mic_capture(va.clone(), vm, Some(duck));
                            tokio::spawn(async move {
                                let mut opus_enc = OpusVoiceEncoder::new();
                                while let Some(chunk) = mic_rx.recv().await {
                                    if !va.load(Ordering::Relaxed) {
                                        break;
                                    }
                                    if let Some(dc) = mdc_slot.lock().await.as_ref() {
                                        let pkt = opus_enc
                                            .as_mut()
                                            .and_then(|enc| enc.encode_packet(&chunk.pcm_i16_le))
                                            .unwrap_or_else(|| {
                                                encode_voice_packet(
                                                    chunk.sample_rate,
                                                    chunk.channels,
                                                    &chunk.pcm_i16_le,
                                                )
                                            });
                                        let _ = dc.send(&Bytes::from(pkt)).await;
                                    }
                                }
                            });
                            repaint();
                        }
                    }
                    Some(ViewerCmd::EndVoice) => {
                        voice_active.store(false, Ordering::SeqCst);
                        voice_muted.store(false, Ordering::Relaxed);
                        if let Ok(mut st) = state.lock() {
                            st.voice_active = false;
                            st.voice_muted = false;
                        }
                        if let Some(dc) = control_dc_slot.lock().await.as_ref() {
                            if let Ok(json) = serde_json::to_string(&SessionMessage::VoiceCallControl { action: "end".into() }) {
                                let _ = dc.send_text(json).await;
                            }
                        }
                        repaint();
                    }
                    Some(ViewerCmd::SetVoiceMuted(m)) => {
                        voice_muted.store(m, Ordering::Relaxed);
                        if let Ok(mut st) = state.lock() {
                            st.voice_muted = m;
                        }
                        repaint();
                    }
                    Some(ViewerCmd::MouseMove(x, y)) => {
                        if input_dc_ready.load(Ordering::Acquire) {
                            if let Some(dc) = input_dc_slot.lock().await.as_ref() {
                                let mut buf = [0u8; 9];
                                buf[0] = INPUT_PKT_MOUSE_MOVE;
                                buf[1..5].copy_from_slice(&(x as f32).to_be_bytes());
                                buf[5..9].copy_from_slice(&(y as f32).to_be_bytes());
                                if dc.send(&Bytes::copy_from_slice(&buf)).await.is_ok() {
                                    continue;
                                }
                                input_dc_ready.store(false, Ordering::Release);
                            }
                        }
                        if let Some(dc) = control_dc_slot.lock().await.as_ref() {
                            if let Ok(json) =
                                serde_json::to_string(&SessionMessage::MouseMove { x, y })
                            {
                                let _ = dc.send_text(json).await;
                            }
                        }
                    }
                    Some(ViewerCmd::SendControl(smsg)) => {
                        if let Some(dc) = control_dc_slot.lock().await.as_ref() {
                            if let Ok(json) = serde_json::to_string(&smsg) {
                                let _ = dc.send_text(json).await;
                            }
                        }
                    }
                }
            }

            incoming = ws_rx.next() => {
                let Some(Ok(ws_msg)) = incoming else {
                    if let Ok(mut st) = state.lock() {
                        if st.status != "disconnected" {
                            st.status = "disconnected".into();
                            st.status_detail = "Conexión con el servidor cerrada".into();
                        }
                    }
                    repaint();
                    break;
                };
                match ws_msg {
                    WsMessage::Ping(p) => {
                        let _ = out_tx.send(WsMessage::Pong(p));
                    }
                    WsMessage::Close(_) => break,
                    WsMessage::Text(text) => {
                        let Ok(sig) = serde_json::from_str::<SignalMessage>(&text) else {
                            continue;
                        };
                        match sig {
                            SignalMessage::SessionReady {
                                session_id,
                                accepted,
                                reason,
                                host_public_key,
                                host_name,
                                displays,
                                permissions,
                                ice_servers,
                            } => {
                                if !accepted {
                                    if let Ok(mut st) = state.lock() {
                                        st.status = "disconnected".into();
                                        st.status_detail = reason.unwrap_or_else(|| "Conexión rechazada".into());
                                    }
                                    repaint();
                                    break;
                                }
                                let Some(host_pub) = host_public_key else {
                                    break;
                                };
                                let Some(kp) = key_pair.take() else {
                                    break;
                                };
                                let Ok(e2e) = kp.derive_session(&host_pub, &session_id) else {
                                    break;
                                };
                                let e2e = Arc::new(e2e);
                                e2e_opt = Some(e2e.clone());
                                session_id_opt = Some(session_id.clone());

                                if let Ok(mut st) = state.lock() {
                                    st.status = "connecting".into();
                                    st.status_detail = "Estableciendo túnel P2P directo...".into();
                                    if let Some(hn) = host_name {
                                        st.host_name = hn;
                                    }
                                    st.displays = displays;
                                    st.permissions = permissions;
                                }
                                repaint();

                                // Establish direct WebRTC P2P DataChannels ("control" + "media")
                                let se = build_vpn_setting_engine();
                                let api = APIBuilder::new().with_setting_engine(se).build();
                                let turn_overrides = TurnOverrides {
                                    custom_urls: cfg.custom_turn_urls.clone(),
                                    custom_username: cfg.custom_turn_username.clone(),
                                    custom_credential: cfg.custom_turn_credential.clone(),
                                    force_relay: cfg.force_turn_relay,
                                };
                                let rtc_cfg = build_rtc_config(&ice_servers, &turn_overrides);
                                let Ok(pc) = api.new_peer_connection(rtc_cfg).await else {
                                    break;
                                };
                                let pc = Arc::new(pc);
                                *pc_slot.lock().await = Some(pc.clone());

                                // Buffer local ICE candidates until `RtcOffer` is sent so the host
                                // always receives the SDP offer strictly before any ICE candidate.
                                let offer_sent = Arc::new(AtomicBool::new(false));
                                let buffered_local_ice: Arc<AsyncMutex<Vec<SessionMessage>>> =
                                    Arc::new(AsyncMutex::new(Vec::new()));

                                // Send ICE candidates E2E over signaling WS
                                {
                                    let out_c = out_tx.clone();
                                    let sid_c = session_id.clone();
                                    let e2e_c = e2e.clone();
                                    let offer_sent_c = offer_sent.clone();
                                    let buf_ice_c = buffered_local_ice.clone();
                                    pc.on_ice_candidate(Box::new(move |cand| {
                                        let out_c = out_c.clone();
                                        let sid_c = sid_c.clone();
                                        let e2e_c = e2e_c.clone();
                                        let offer_sent_c = offer_sent_c.clone();
                                        let buf_ice_c = buf_ice_c.clone();
                                        Box::pin(async move {
                                            if let Some(c) = cand {
                                                if let Ok(init) = c.to_json() {
                                                    if !init.candidate.is_empty() {
                                                        let msg = SessionMessage::RtcIceCandidate {
                                                            candidate: init.candidate,
                                                            sdp_mid: init.sdp_mid,
                                                            sdp_mline_index: init.sdp_mline_index,
                                                        };
                                                        let mut buffered = buf_ice_c.lock().await;
                                                        if offer_sent_c.load(Ordering::Acquire) {
                                                            crate::send_encrypted_session_msg(
                                                                &out_c,
                                                                &sid_c,
                                                                &e2e_c,
                                                                &msg,
                                                            );
                                                        } else {
                                                            buffered.push(msg);
                                                        }
                                                    }
                                                }
                                            }
                                        })
                                    }));
                                }

                                // Create "control" DataChannel
                                let dc_init = Some(RTCDataChannelInit {
                                    ordered: Some(true),
                                    ..Default::default()
                                });
                                if let Ok(control_dc) = pc.create_data_channel("control", dc_init.clone()).await {
                                    let cslot = control_dc_slot.clone();
                                    let dc_open = control_dc.clone();
                                    let init_fps = cfg.initial_fps;
                                    let init_br = cfg.initial_bitrate_kbps;
                                    let init_scale = cfg.initial_scale;
                                    control_dc.on_open(Box::new(move || {
                                        let cslot = cslot.clone();
                                        let dc_open = dc_open.clone();
                                        Box::pin(async move {
                                            info!("Native viewer P2P control DataChannel OPEN");
                                            *cslot.lock().await = Some(dc_open.clone());
                                            if let Ok(j) = serde_json::to_string(&SessionMessage::StreamConfig {
                                                fps: init_fps,
                                                quality: 85,
                                                display_index: 0,
                                                scale: init_scale,
                                                bitrate_kbps: init_br,
                                                show_cursor: false,
                                            }) {
                                                let _ = dc_open.send_text(j).await;
                                            }
                                            if let Ok(j) = serde_json::to_string(&SessionMessage::RequestKeyframe) {
                                                let _ = dc_open.send_text(j).await;
                                            }
                                        })
                                    }));

                                    let st_msg = state.clone();
                                    let rp_msg = repaint.clone();
                                    let va_msg = voice_active.clone();
                                    let vm_msg = voice_muted.clone();
                                    let duck_msg = voice_last_playback_ms.clone();
                                    let sys_player_msg = sys_audio_player.clone();
                                    let mdc_msg = media_dc_slot.clone();
                                    let ctrl_dc_for_dl = control_dc.clone();
                                    let file_downloads: Arc<Mutex<HashMap<String, (String, Vec<u8>)>>> =
                                        Arc::new(Mutex::new(HashMap::new()));
                                    control_dc.on_message(Box::new(move |msg: DataChannelMessage| {
                                        if msg.is_string {
                                            if let Ok(txt) = std::str::from_utf8(&msg.data) {
                                                if let Ok(smsg) = serde_json::from_str::<SessionMessage>(txt) {
                                                    match smsg {
                                                        SessionMessage::P2pPong { timestamp } => {
                                                            let now = chrono::Utc::now().timestamp_millis() as u64;
                                                            let rtt = now.saturating_sub(timestamp).max(1) as u32;
                                                            if let Ok(mut st) = st_msg.lock() {
                                                                st.rtt_ms = Some(rtt);
                                                            }
                                                        }
                                                        SessionMessage::ClipboardSync { text } => {
                                                            if !text.is_empty() {
                                                                std::thread::spawn(move || {
                                                                    let _ = crate::clipboard::set_clipboard_text(&text);
                                                                });
                                                            }
                                                        }
                                                        SessionMessage::ClipboardFilesAvailable { files } => {
                                                            let has_dir = files.iter().any(|f| f.is_dir);
                                                            let total_bytes: u64 = files.iter().map(|f| f.size).sum();
                                                            if !files.is_empty() && !has_dir && total_bytes <= 25 * 1024 * 1024 {
                                                                let dc_req = ctrl_dc_for_dl.clone();
                                                                tokio::spawn(async move {
                                                                    for f in files {
                                                                        if let Ok(j) = serde_json::to_string(
                                                                            &SessionMessage::FileDownloadRequest {
                                                                                path: f.path,
                                                                            },
                                                                        ) {
                                                                            let _ = dc_req.send_text(j).await;
                                                                        }
                                                                    }
                                                                });
                                                            }
                                                        }
                                                        SessionMessage::FileChunk {
                                                            transfer_id,
                                                            file_name,
                                                            data,
                                                            is_last,
                                                            ..
                                                        } => {
                                                            use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
                                                            if let Ok(chunk_bytes) = B64.decode(data.as_bytes()) {
                                                                let finished = if let Ok(mut map) = file_downloads.lock() {
                                                                    let entry = map
                                                                        .entry(transfer_id.clone())
                                                                        .or_insert_with(|| (file_name.clone(), Vec::new()));
                                                                    entry.1.extend_from_slice(&chunk_bytes);
                                                                    if is_last {
                                                                        map.remove(&transfer_id)
                                                                    } else {
                                                                        None
                                                                    }
                                                                } else {
                                                                    None
                                                                };
                                                                if let Some((fname, full_bytes)) = finished {
                                                                    std::thread::spawn(move || {
                                                                        let dir = crate::files::default_download_dir().join("RemoteConnect");
                                                                        if std::fs::create_dir_all(&dir).is_ok() {
                                                                            let safe: String = fname
                                                                                .chars()
                                                                                .map(|c| match c {
                                                                                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
                                                                                    _ => c,
                                                                                })
                                                                                .collect();
                                                                            let path = dir.join(if safe.is_empty() { "remote-file.bin".into() } else { safe });
                                                                            if std::fs::write(&path, &full_bytes).is_ok() {
                                                                                let _ = crate::clipboard::set_clipboard_files(&[path.to_string_lossy().to_string()]);
                                                                            }
                                                                        }
                                                                    });
                                                                }
                                                            }
                                                        }
                                                        SessionMessage::ChatMessage { sender, text, .. } => {
                                                            if let Ok(mut st) = st_msg.lock() {
                                                                st.chat_messages.push((sender, text, false));
                                                                if st.chat_messages.len() > 80 {
                                                                    let n = st.chat_messages.len() - 80;
                                                                    st.chat_messages.drain(..n);
                                                                }
                                                            }
                                                            rp_msg();
                                                        }
                                                        SessionMessage::VoiceCallControl { action } => {
                                                            if action == "start" || action == "accept" {
                                                                if !va_msg.swap(true, Ordering::SeqCst) {
                                                                    vm_msg.store(false, Ordering::Relaxed);
                                                                    sys_player_msg.clear();
                                                                    if let Ok(mut st) = st_msg.lock() {
                                                                        st.voice_active = true;
                                                                        st.voice_muted = false;
                                                                    }
                                                                    let va = va_msg.clone();
                                                                    let vm = vm_msg.clone();
                                                                    let duck = duck_msg.clone();
                                                                    let mslot = mdc_msg.clone();
                                                                    let mut mic_rx = spawn_mic_capture(va.clone(), vm, Some(duck));
                                                                    tokio::spawn(async move {
                                                                        while let Some(chunk) = mic_rx.recv().await {
                                                                            if !va.load(Ordering::Relaxed) {
                                                                                break;
                                                                            }
                                                                            if let Some(dc) = mslot.lock().await.as_ref() {
                                                                                let pkt = encode_voice_packet(chunk.sample_rate, chunk.channels, &chunk.pcm_i16_le);
                                                                                let _ = dc.send(&Bytes::from(pkt)).await;
                                                                            }
                                                                        }
                                                                    });
                                                                }
                                                            } else if action == "end" {
                                                                va_msg.store(false, Ordering::SeqCst);
                                                                vm_msg.store(false, Ordering::Relaxed);
                                                                if let Ok(mut st) = st_msg.lock() {
                                                                    st.voice_active = false;
                                                                    st.voice_muted = false;
                                                                }
                                                            }
                                                            rp_msg();
                                                        }
                                                        _ => {}
                                                    }
                                                }
                                            }
                                        }
                                        Box::pin(async {})
                                    }));
                                }

                                // Create unordered/unreliable "input" DataChannel for zero-friction mouse moves
                                let input_init = Some(RTCDataChannelInit {
                                    ordered: Some(false),
                                    max_retransmits: Some(0),
                                    ..Default::default()
                                });
                                if let Ok(input_dc) = pc.create_data_channel("input", input_init).await {
                                    *input_dc_slot.lock().await = Some(input_dc.clone());
                                    let ready_open = input_dc_ready.clone();
                                    input_dc.on_open(Box::new(move || {
                                        ready_open.store(true, Ordering::Release);
                                        Box::pin(async {})
                                    }));
                                    let ready_flag = input_dc_ready.clone();
                                    input_dc.on_message(Box::new(move |msg: DataChannelMessage| {
                                        if !msg.is_string
                                            && !msg.data.is_empty()
                                            && msg.data[0] == INPUT_PKT_READY_ACK
                                        {
                                            ready_flag.store(true, Ordering::Release);
                                        }
                                        Box::pin(async {})
                                    }));
                                    let ready_close = input_dc_ready.clone();
                                    let islot_close = input_dc_slot.clone();
                                    input_dc.on_close(Box::new(move || {
                                        let ready_close = ready_close.clone();
                                        let islot_close = islot_close.clone();
                                        Box::pin(async move {
                                            ready_close.store(false, Ordering::Release);
                                            *islot_close.lock().await = None;
                                        })
                                    }));
                                }

                                // Create "media" DataChannel
                                if let Ok(media_dc) = pc.create_data_channel("media", dc_init).await {
                                    let mslot = media_dc_slot.clone();
                                    let dc_open = media_dc.clone();
                                    let st_open = state.clone();
                                    let rp_open = repaint.clone();
                                    media_dc.on_open(Box::new(move || {
                                        let mslot = mslot.clone();
                                        let dc_open = dc_open.clone();
                                        let st_open = st_open.clone();
                                        let rp_open = rp_open.clone();
                                        Box::pin(async move {
                                            info!("Native viewer P2P media DataChannel OPEN");
                                            *mslot.lock().await = Some(dc_open);
                                            if let Ok(mut st) = st_open.lock() {
                                                st.status = "connected".into();
                                                st.status_detail = "P2P Directo activo".into();
                                                st.p2p_connected = true;
                                            }
                                            rp_open();
                                        })
                                    }));

                                    let chunks: Arc<Mutex<HashMap<u16, ChunkAssembly>>> =
                                        Arc::new(Mutex::new(HashMap::new()));
                                    let h264_tx_c = h264_tx.clone();
                                    let need_kf_c = need_kf_reset.clone();
                                    let kf_tx_c = kf_req_tx.clone();
                                    let bytes_c = bytes_counter.clone();
                                    let sys_player = sys_audio_player.clone();
                                    let v_player = voice_player.clone();
                                    let amuted = audio_muted.clone();
                                    let vactive = voice_active.clone();
                                    let sys_opus_dec: Arc<Mutex<Option<OpusVoiceDecoder>>> =
                                        Arc::new(Mutex::new(None));
                                    let voice_opus_dec: Arc<Mutex<Option<OpusVoiceDecoder>>> =
                                        Arc::new(Mutex::new(None));

                                    media_dc.on_message(Box::new(move |msg: DataChannelMessage| {
                                        if !msg.is_string && msg.data.len() > 6 {
                                            bytes_c.fetch_add(msg.data.len() as u64, Ordering::Relaxed);
                                            let data = &msg.data;
                                            let msg_id = u16::from_be_bytes([data[0], data[1]]);
                                            let idx = u16::from_be_bytes([data[2], data[3]]) as usize;
                                            let total = u16::from_be_bytes([data[4], data[5]]) as usize;
                                            if total == 0 || idx >= total {
                                                return Box::pin(async {});
                                            }
                                            let payload = &data[6..];
                                            let complete_pkt: Option<Vec<u8>> = if total == 1 {
                                                Some(payload.to_vec())
                                            } else {
                                                let mut map = chunks.lock().unwrap();
                                                if map.len() > 32 {
                                                    map.clear();
                                                }
                                                let entry = map.entry(msg_id).or_insert_with(|| ChunkAssembly {
                                                    total,
                                                    received: 0,
                                                    parts: vec![None; total],
                                                });
                                                if entry.total == total && entry.parts[idx].is_none() {
                                                    entry.parts[idx] = Some(payload.to_vec());
                                                    entry.received += 1;
                                                }
                                                if entry.received == entry.total {
                                                    let finished = map.remove(&msg_id).unwrap();
                                                    let total_len: usize = finished
                                                        .parts
                                                        .iter()
                                                        .map(|p| p.as_ref().map(|v| v.len()).unwrap_or(0))
                                                        .sum();
                                                    let mut full = Vec::with_capacity(total_len);
                                                    for p in finished.parts.into_iter().flatten() {
                                                        full.extend_from_slice(&p);
                                                    }
                                                    Some(full)
                                                } else {
                                                    None
                                                }
                                            };

                                            if let Some(pkt) = complete_pkt {
                                                match pkt.first().copied() {
                                                    Some(PACKET_VIDEO_H264) => {
                                                        if h264_tx_c.try_send(pkt).is_err() {
                                                            need_kf_c.store(true, Ordering::Release);
                                                            let _ = kf_tx_c.send(());
                                                        }
                                                    }
                                                    Some(PACKET_AUDIO_OPUS) if pkt.len() > 7 => {
                                                        if !amuted.load(Ordering::Relaxed) && !vactive.load(Ordering::Relaxed) {
                                                            let ch = (u16::from_be_bytes([pkt[5], pkt[6]]) as u8).clamp(1, 2);
                                                            if let Ok(mut g) = sys_opus_dec.lock() {
                                                                let need_new = g
                                                                    .as_ref()
                                                                    .map(|d| d.sample_rate() != 48_000 || d.channels() != ch)
                                                                    .unwrap_or(true);
                                                                if need_new {
                                                                    *g = OpusVoiceDecoder::new(48_000, ch);
                                                                }
                                                                if let Some(dec) = g.as_mut() {
                                                                    if let Some(pcm) = dec.decode_to_pcm16_le(&pkt[7..]) {
                                                                        sys_player.push_pcm(dec.sample_rate(), dec.channels(), &pcm);
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                    Some(PACKET_AUDIO_PCM16) if pkt.len() > 7 => {
                                                        if !amuted.load(Ordering::Relaxed) && !vactive.load(Ordering::Relaxed) {
                                                            let sr = u32::from_be_bytes([pkt[1], pkt[2], pkt[3], pkt[4]]);
                                                            let ch = u16::from_be_bytes([pkt[5], pkt[6]]) as u8;
                                                            sys_player.push_pcm(sr, ch, &pkt[7..]);
                                                        }
                                                    }
                                                    Some(PACKET_VOICE_OPUS) if pkt.len() > 6 => {
                                                        let ch = pkt[5].clamp(1, 2);
                                                        if let Ok(mut g) = voice_opus_dec.lock() {
                                                            let need_new = g
                                                                .as_ref()
                                                                .map(|d| d.sample_rate() != 48_000 || d.channels() != ch)
                                                                .unwrap_or(true);
                                                            if need_new {
                                                                *g = OpusVoiceDecoder::new(48_000, ch);
                                                            }
                                                            if let Some(dec) = g.as_mut() {
                                                                if let Some(pcm) = dec.decode_to_pcm16_le(&pkt[6..]) {
                                                                    v_player.push_pcm(dec.sample_rate(), dec.channels(), &pcm);
                                                                }
                                                            }
                                                        }
                                                    }
                                                    Some(PACKET_VOICE_PCM) if pkt.len() > 6 => {
                                                        let sr = u32::from_be_bytes([pkt[1], pkt[2], pkt[3], pkt[4]]);
                                                        let ch = pkt[5];
                                                        v_player.push_pcm(sr, ch, &pkt[6..]);
                                                    }
                                                    _ => {}
                                                }
                                            }
                                        }
                                        Box::pin(async {})
                                    }));
                                }

                                if let Ok(offer) = pc.create_offer(None).await {
                                    let sdp = offer.sdp.clone();
                                    if pc.set_local_description(offer).await.is_ok() {
                                        crate::send_encrypted_session_msg(
                                            &out_tx,
                                            &session_id,
                                            &e2e,
                                            &SessionMessage::RtcOffer { sdp },
                                        );
                                        let flushed: Vec<SessionMessage> = {
                                            let mut buffered = buffered_local_ice.lock().await;
                                            offer_sent.store(true, Ordering::Release);
                                            buffered.drain(..).collect()
                                        };
                                        for msg in flushed {
                                            crate::send_encrypted_session_msg(
                                                &out_tx,
                                                &session_id,
                                                &e2e,
                                                &msg,
                                            );
                                        }
                                    }
                                }
                            }

                            SignalMessage::EncryptedRelay { payload, .. } => {
                                if let Some(e2e) = &e2e_opt {
                                    if let Ok(plain) = e2e.decrypt_b64(&payload) {
                                        if let Ok(smsg) = serde_json::from_slice::<SessionMessage>(&plain) {
                                            match smsg {
                                                SessionMessage::RtcAnswer { sdp } => {
                                                    if let Some(pc) = pc_slot.lock().await.clone() {
                                                        if let Ok(desc) = RTCSessionDescription::answer(sdp) {
                                                            if pc.set_remote_description(desc).await.is_ok() {
                                                                remote_desc_set.store(true, Ordering::Release);
                                                                let queued: Vec<_> = pending_ice.lock().await.drain(..).collect();
                                                                for cand in queued {
                                                                    let pc_c = pc.clone();
                                                                    tokio::spawn(async move {
                                                                        let _ = pc_c.add_ice_candidate(cand).await;
                                                                    });
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                                SessionMessage::RtcIceCandidate {
                                                    candidate,
                                                    sdp_mid,
                                                    sdp_mline_index,
                                                } => {
                                                    let init = RTCIceCandidateInit {
                                                        candidate,
                                                        sdp_mid,
                                                        sdp_mline_index,
                                                        username_fragment: None,
                                                    };
                                                    if !remote_desc_set.load(Ordering::Acquire) {
                                                        pending_ice.lock().await.push(init);
                                                    } else if let Some(pc) = pc_slot.lock().await.clone() {
                                                        tokio::spawn(async move {
                                                            let _ = pc.add_ice_candidate(init).await;
                                                        });
                                                    }
                                                }
                                                _ => {}
                                            }
                                        }
                                    }
                                }
                            }

                            SignalMessage::Disconnect { reason, .. } => {
                                if let Ok(mut st) = state.lock() {
                                    st.status = "disconnected".into();
                                    st.status_detail = reason.unwrap_or_else(|| "Sesión finalizada".into());
                                }
                                repaint();
                                break;
                            }

                            SignalMessage::Error { message, .. } => {
                                if let Ok(mut st) = state.lock() {
                                    st.status = "disconnected".into();
                                    st.status_detail = message;
                                }
                                repaint();
                                break;
                            }

                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    session_alive.store(false, Ordering::SeqCst);
    voice_active.store(false, Ordering::SeqCst);
    if let Some(pc) = pc_slot.lock().await.take() {
        let _ = pc.close().await;
    }
    ws_writer.abort();
}
