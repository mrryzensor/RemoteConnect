mod handlers;
mod state;

use std::net::SocketAddr;
use std::path::PathBuf;

use axum::{routing::get, Router};
use clap::Parser;
use tower_http::{
    cors::{Any, CorsLayer},
    services::ServeDir,
};
use tracing::info;
use tracing_subscriber::EnvFilter;

use crate::state::{IceConfig, ServerState};

fn parse_csv_urls(raw: Option<String>) -> Vec<String> {
    raw.unwrap_or_default()
        .split([',', ';', '\n'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

#[derive(Parser, Debug)]
#[command(
    name = "remoteconnect-server",
    about = "Self-hosted Rust registration & P2P signaling-only server for RemoteConnect (zero media relay)"
)]
struct Args {
    /// Address and port to listen on
    #[arg(short, long, default_value = "0.0.0.0:8080", env = "REMOTECONNECT_BIND")]
    bind: SocketAddr,

    /// Optional shared secret token required by hosts and viewers
    #[arg(long, env = "REMOTECONNECT_AUTH_TOKEN")]
    auth_token: Option<String>,

    /// Optional path to serve the built web UI (e.g., app/dist)
    #[arg(long, env = "REMOTECONNECT_WEB_DIR")]
    web_dir: Option<PathBuf>,

    /// Optional comma-separated STUN URLs distributed to clients
    #[arg(long, env = "REMOTECONNECT_STUN_URLS")]
    stun_urls: Option<String>,

    /// Optional comma-separated TURN/TURNS URLs distributed to clients for VPN/symmetric NAT traversal
    #[arg(long, env = "REMOTECONNECT_TURN_URLS")]
    turn_urls: Option<String>,

    /// Optional static TURN username
    #[arg(long, env = "REMOTECONNECT_TURN_USERNAME")]
    turn_username: Option<String>,

    /// Optional static TURN credential/password
    #[arg(long, env = "REMOTECONNECT_TURN_CREDENTIAL")]
    turn_credential: Option<String>,

    /// Optional coturn/eturnal shared auth secret (generates time-limited HMAC-SHA1 TURN credentials)
    #[arg(long, env = "REMOTECONNECT_TURN_SECRET")]
    turn_secret: Option<String>,

    /// TTL in seconds for ephemeral TURN credentials generated from --turn-secret
    #[arg(long, default_value_t = 43200, env = "REMOTECONNECT_TURN_TTL_SECS")]
    turn_ttl_secs: u64,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let ice = IceConfig {
        stun_urls: parse_csv_urls(args.stun_urls),
        turn_urls: parse_csv_urls(args.turn_urls),
        turn_username: args.turn_username.filter(|s| !s.trim().is_empty()),
        turn_credential: args.turn_credential.filter(|s| !s.trim().is_empty()),
        turn_secret: args.turn_secret.filter(|s| !s.trim().is_empty()),
        turn_ttl_secs: args.turn_ttl_secs.max(60),
    };
    let turn_enabled = ice.is_turn_configured();
    let state = ServerState::new(args.auth_token.clone(), ice);

    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let mut app = Router::new()
        .route("/api/health", get(handlers::health))
        .route("/api/ice-servers", get(handlers::ice_servers))
        .route("/api/devices/{id}/status", get(handlers::device_status))
        .route("/ws", get(handlers::ws_handler))
        .layer(cors)
        .with_state(state);

    if let Some(dir) = args.web_dir {
        if dir.exists() {
            info!("Serving web UI from {}", dir.display());
            app = app.fallback_service(ServeDir::new(dir));
        }
    }

    let listener = tokio::net::TcpListener::bind(args.bind).await?;
    info!(
        "RemoteConnect Server listening on http://{} (WebSocket: ws://{}/ws)",
        args.bind, args.bind
    );
    if args.auth_token.is_some() {
        info!("Server authentication token is ENABLED");
    } else {
        info!("Server running in open mode (use --auth-token to restrict access)");
    }
    if turn_enabled {
        info!("TURN relay distribution is ENABLED for VPN/symmetric NAT traversal");
    }

    axum::serve(listener, app).await?;
    Ok(())
}
