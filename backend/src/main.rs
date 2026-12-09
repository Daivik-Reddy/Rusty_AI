mod config;
mod error;
mod llm;
mod routes;

use std::sync::Arc;

use tokio::net::TcpListener;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::config::AppConfig;
use crate::llm::GroqClient;
use crate::routes::{build_router, AppState};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("rusty_ai=info,tower_http=info")),
        )
        .init();

    let config = AppConfig::from_env();
    tokio::fs::create_dir_all(&config.data_dir).await?;

    if !config.has_api_key() {
        warn!("GROQ_API_KEY is not set. /api/chat endpoints will return 503 until configured in .env.");
    }

    let llm = GroqClient::new(&config)?;
    let addr = config.socket_addr();
    let state = Arc::new(AppState { config, llm });
    let app = build_router(state);

    let listener = TcpListener::bind(&addr).await?;
    info!("Rusty_AI listening on http://{addr}");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    info!("Shutdown signal received, draining connections...");
}
