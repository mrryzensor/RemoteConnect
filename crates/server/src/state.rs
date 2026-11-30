use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::Instant;

use axum::extract::ws::Message;
use chrono::{DateTime, Utc};
use dashmap::DashMap;
use tokio::sync::mpsc;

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

pub struct ServerState {
    pub auth_token: Option<String>,
    pub started_at: Instant,
    /// Online Host Agents indexed by normalized device_id.
    pub hosts: DashMap<String, HostPeer>,
    /// Active & pending sessions indexed by session_id (36-char UUID string).
    pub sessions: DashMap<String, ActiveSession>,
    /// Live bandwidth & resource consumption counters.
    pub metrics: ServerMetrics,
}

impl ServerState {
    pub fn new(auth_token: Option<String>) -> Arc<Self> {
        Arc::new(Self {
            auth_token,
            started_at: Instant::now(),
            hosts: DashMap::new(),
            sessions: DashMap::new(),
            metrics: ServerMetrics::new(),
        })
    }

    pub fn verify_token(&self, provided: &Option<String>) -> bool {
        match &self.auth_token {
            None => true,
            Some(expected) => provided.as_deref() == Some(expected.as_str()),
        }
    }
}
