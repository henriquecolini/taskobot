//! The public endpoints: Google's OAuth redirect, a health check, and the home page and privacy policy
//! that Google requires before an OAuth app can be published.

use std::{collections::HashMap, sync::Arc};

use anyhow::Result;
use axum::{
    Router,
    extract::{Query, State},
    http::StatusCode,
    response::Html,
    routing::get,
};

use crate::{
    App,
    domain::users,
    google::oauth::{self, Exchange},
    i18n::{Msg, t, tf},
    telegram::{self, onboarding, render},
};

fn page(status: StatusCode, message: &str) -> (StatusCode, Html<String>) {
    let html = format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\">\
         <title>taskobot</title><body style=\"font-family:system-ui;text-align:center;margin-top:20vh\"><p>{message}</p>"
    );
    (status, Html(html))
}

async fn finish(app: &App, params: &HashMap<String, String>) -> Result<(StatusCode, Html<String>)> {
    let invalid = || {
        page(
            StatusCode::BAD_REQUEST,
            "This link has expired. Send /connect to the bot for a new one.",
        )
    };
    let Some(state) = params.get("state") else {
        return Ok(invalid());
    };
    let Some(user_id) = oauth::redeem_state(app, state).await? else {
        return Ok(invalid());
    };
    let Some(user) = users::by_id(app, user_id).await? else {
        return Ok(invalid());
    };
    if !app.cfg.allowed_ids.contains(&user.telegram_id) {
        return Ok(invalid());
    }
    let failed = || {
        page(
            StatusCode::BAD_REQUEST,
            "Sign-in failed. Go back to Telegram and send /connect.",
        )
    };
    let outcome = match params.get("code") {
        Some(code) => oauth::exchange_code(app, user.id, code).await,
        None => Err(anyhow::anyhow!(
            "{}",
            params.get("error").map_or("no code", String::as_str)
        )),
    };
    match outcome {
        Ok(Exchange::Connected) => {
            if let Err(e) = onboarding::google_connected(app, &user).await {
                telegram::report(app, &user, e).await;
            }
            Ok(page(
                StatusCode::OK,
                "Connected. You can close this tab and go back to Telegram.",
            ))
        }
        Ok(Exchange::MissingScope) => {
            let reason = t(user.lang, Msg::GoogleMissingScope);
            render::send(
                app,
                user.chat_id,
                &tf(user.lang, Msg::GoogleFailed, &[("error", &reason)]),
                vec![],
            )
            .await?;
            Ok(failed())
        }
        Err(e) => {
            tracing::warn!("OAuth failed: {e:#}");
            let text = tf(user.lang, Msg::GoogleFailed, &[("error", &e.to_string())]);
            render::send(app, user.chat_id, &text, vec![]).await?;
            Ok(failed())
        }
    }
}

async fn callback(
    State(app): State<Arc<App>>,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Html<String>) {
    finish(&app, &params).await.unwrap_or_else(|e| {
        tracing::error!("OAuth callback: {e:#}");
        page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong. Go back to Telegram and send /connect.",
        )
    })
}

async fn health(State(app): State<Arc<App>>) -> StatusCode {
    match sqlx::query("SELECT 1").execute(&app.db).await {
        Ok(_) => StatusCode::OK,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/", get(|| async { Html(include_str!("pages/home.html")) }))
        .route("/privacy", get(|| async { Html(include_str!("pages/privacy.html")) }))
        .route("/health", get(health))
        .route("/oauth/google/callback", get(callback))
        .with_state(app)
}
