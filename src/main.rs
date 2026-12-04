use std::sync::Arc;

use anyhow::{Context, Result};
use taskobot::{App, config::Config, http, mcp, scheduler, telegram};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let cfg = Config::from_env()?;
    if cfg.allowed_ids.is_empty() {
        tracing::warn!("ALLOWED_TELEGRAM_IDS is empty: the bot will ignore everyone");
    }
    let app = Arc::new(App::new(cfg).await?);

    let mcp_listener = TcpListener::bind(app.cfg.mcp_addr)
        .await
        .context("cannot bind MCP_ADDR")?;
    let http_listener = TcpListener::bind(app.cfg.http_addr)
        .await
        .context("cannot bind HTTP_ADDR")?;
    tracing::info!(
        "listening on {} (public) and {} (MCP)",
        app.cfg.http_addr,
        app.cfg.mcp_addr
    );
    let mcp_router = mcp::router(app.clone());
    let http_router = http::router(app.clone());
    tokio::spawn(async move { axum::serve(mcp_listener, mcp_router).await });
    tokio::spawn(async move { axum::serve(http_listener, http_router).await });

    telegram::queue::resume(&app).await?;
    tokio::spawn(scheduler::run(app.clone()));
    telegram::run(app).await;
    Ok(())
}
