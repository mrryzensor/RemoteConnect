use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::extract::ws::Message;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use dashmap::DashMap;
use hmac::{Hmac, Mac};
use remoteconnect_protocol::IceServerConfig;
use sha1::Sha1;
use tokio::sync::mpsc;

type HmacSha1 = Hmac<Sha1>;

#[derive(Debug, Clone, Default)]
pub struct IceConfig {
    pub stun_urls: Vec<String>,
    pub turn_urls: Vec<String>,
    pub turn_username: Option<String>,
    pub turn_credential: Option<String>,
    pub turn_secret: Option<String>,
    pub turn_ttl_secs: u64,
}

pub type OutboundTx = mpsc::UnboundedSender<Message>;

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct HostPeer {
    pub conn_id: uuid::Uuid,
    pub device_id: String,
    pub device_name: String,
    pub os: String,
    pub unattended_enabled: bool,
    pub connected_at: DateTime<Utc>,
    pub tx: OutboundTx,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ActiveSession {
    pub session_id: String,
    pub host_device_id: String,
    pub host_tx: OutboundTx,
    pub viewer_tx: OutboundTx,
    pub established: bool,
    pub created_at: DateTime<Utc>,
}

pub struct ServerMetrics {
    pub total_rx_bytes: AtomicU64,
    pub total_tx_bytes: AtomicU64,
    pub total_signaling_msgs: AtomicU64,
    pub rejected_binary_frames: AtomicU64,
    pub rejected_oversized_relays: AtomicU64,
}

impl ServerMetrics {
    pub fn new() -> Self {
        Self {
            total_rx_bytes: AtomicU64::new(0),
            total_tx_bytes: AtomicU64::new(0),
            total_signaling_msgs: AtomicU64::new(0),
            rejected_binary_frames: AtomicU64::new(0),
            rejected_oversized_relays: AtomicU64::new(0),
        }
    }

    pub fn add_rx(&self, bytes: usize) {
        self.total_rx_bytes.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub fn add_tx(&self, bytes: usize) {
        self.total_tx_bytes.fetch_add(bytes as u64, Ordering::Relaxed);
    }
}

impl IceConfig {
    pub fn is_turn_configured(&self) -> bool {
        !self.turn_urls.is_empty()
            && (self.turn_secret.is_some()
                || (self.turn_username.is_some() && self.turn_credential.is_some()))
    }
}

pub struct ServerState {
    pub auth_token: Option<String>,
    pub ice: IceConfig,
    pub started_at: Instant,
    /// Online Host Agents indexed by normalized device_id.
    pub hosts: DashMap<String, HostPeer>,
    /// Active & pending sessions indexed by session_id (36-char UUID string).
    pub sessions: DashMap<String, ActiveSession>,
    /// Live bandwidth & resource consumption counters.
    pub metrics: ServerMetrics,
}

impl ServerState {
    pub fn new(auth_token: Option<String>, ice: IceConfig) -> Arc<Self> {
        Arc::new(Self {
            auth_token,
            ice,
            started_at: Instant::now(),
            hosts: DashMap::new(),
            sessions: DashMap::new(),
            metrics: ServerMetrics::new(),
        })
    }

    pub fn resolve_ice_servers(&self) -> Vec<IceServerConfig> {
        let mut out = Vec::new();
        if !self.ice.stun_urls.is_empty() {
            out.push(IceServerConfig {
                urls: self.ice.stun_urls.clone(),
                username: None,
                credential: None,
            });
        }
        if !self.ice.turn_urls.is_empty() {
            if let Some(secret) = &self.ice.turn_secret {
                let expiry = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0)
                    + self.ice.turn_ttl_secs.max(60);
                let username = format!("{}:rc", expiry);
                if let Ok(mut mac) = HmacSha1::new_from_slice(secret.as_bytes()) {
                    mac.update(username.as_bytes());
                    let cred = base64::engine::general_purpose::STANDARD
                        .encode(mac.finalize().into_bytes());
                    out.push(IceServerConfig {
                        urls: self.ice.turn_urls.clone(),
                        username: Some(username),
                        credential: Some(cred),
                    });
                }
            } else if let (Some(user), Some(cred)) = (
                self.ice.turn_username.as_ref(),
                self.ice.turn_credential.as_ref(),
            ) {
                out.push(IceServerConfig {
                    urls: self.ice.turn_urls.clone(),
                    username: Some(user.clone()),
                    credential: Some(cred.clone()),
                });
            }
        }
        out
    }

    pub fn verify_token(&self, provided: &Option<String>) -> bool {
        match &self.auth_token {
            None => true,
            Some(expected) => provided.as_deref() == Some(expected.as_str()),
        }
    }
}
