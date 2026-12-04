//! Google OAuth for a web-server app: sign-in link, code exchange, token refresh.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::GoogleError;
use crate::{App, crypto, domain::credentials};

pub const SCOPES: [&str; 2] = [
    "https://www.googleapis.com/auth/calendar",
    "https://www.googleapis.com/auth/tasks",
];
const STATE_TTL: i64 = 600;

#[derive(Serialize, Deserialize)]
struct Tokens {
    refresh_token: String,
    access_token: String,
    expires_at: i64,
}

pub fn redirect_uri(app: &App) -> String {
    format!("{}/oauth/google/callback", app.cfg.public_url)
}

/// A one-time sign-in link bound to this user.
pub async fn sign_in_url(app: &App, user_id: i64) -> Result<String> {
    let state = crypto::token();
    sqlx::query("DELETE FROM oauth_states WHERE user_id = ? OR expires_at < ?")
        .bind(user_id)
        .bind(app.now())
        .execute(&app.db)
        .await?;
    sqlx::query("INSERT INTO oauth_states (state_hash, user_id, expires_at) VALUES (?, ?, ?)")
        .bind(crypto::sha256_hex(&state))
        .bind(user_id)
        .bind(app.now() + STATE_TTL)
        .execute(&app.db)
        .await?;
    let mut url = url::Url::parse(&app.cfg.google_auth_url)?;
    url.query_pairs_mut()
        .append_pair("client_id", &app.cfg.google_client_id)
        .append_pair("redirect_uri", &redirect_uri(app))
        .append_pair("response_type", "code")
        .append_pair("scope", &SCOPES.join(" "))
        .append_pair("access_type", "offline")
        .append_pair("prompt", "consent")
        .append_pair("state", &state);
    Ok(url.into())
}

/// Consumes a state, returning the user it was issued to.
pub async fn redeem_state(app: &App, state: &str) -> Result<Option<i64>> {
    let row: Option<(i64,)> =
        sqlx::query_as("DELETE FROM oauth_states WHERE state_hash = ? AND expires_at >= ? RETURNING user_id")
            .bind(crypto::sha256_hex(state))
            .bind(app.now())
            .fetch_optional(&app.db)
            .await?;
    Ok(row.map(|r| r.0))
}

async fn token_request(app: &App, form: &[(&str, &str)]) -> Result<Value> {
    let response = app.http.post(&app.cfg.google_token_url).form(form).send().await?;
    let status = response.status();
    let body: Value = response
        .json()
        .await
        .context("Google sent an unreadable token response")?;
    if body["error"] == "invalid_grant" {
        return Err(GoogleError::Revoked.into());
    }
    if !status.is_success() {
        bail!("Google sign-in error: {}", body["error"].as_str().unwrap_or("unknown"));
    }
    Ok(body)
}

pub enum Exchange {
    Connected,
    /// The user unticked one of the permissions.
    MissingScope,
}

pub async fn exchange_code(app: &App, user_id: i64, code: &str) -> Result<Exchange> {
    let redirect = redirect_uri(app);
    let body = token_request(
        app,
        &[
            ("code", code),
            ("client_id", &app.cfg.google_client_id),
            ("client_secret", &app.cfg.google_client_secret),
            ("redirect_uri", &redirect),
            ("grant_type", "authorization_code"),
        ],
    )
    .await?;
    let granted: Vec<&str> = body["scope"].as_str().unwrap_or_default().split(' ').collect();
    if !SCOPES.iter().all(|s| granted.contains(s)) {
        return Ok(Exchange::MissingScope);
    }
    let tokens = Tokens {
        refresh_token: body["refresh_token"]
            .as_str()
            .context("Google sent no refresh token")?
            .into(),
        access_token: body["access_token"]
            .as_str()
            .context("Google sent no access token")?
            .into(),
        expires_at: app.now() + body["expires_in"].as_i64().unwrap_or(3600),
    };
    credentials::put(app, user_id, credentials::GOOGLE, &serde_json::to_vec(&tokens)?).await?;
    Ok(Exchange::Connected)
}

/// A valid access token, refreshing it when it is about to expire.
pub async fn access_token(app: &App, user_id: i64) -> Result<String> {
    let load = || async {
        let data = credentials::get(app, user_id, credentials::GOOGLE)
            .await?
            .ok_or(GoogleError::NotConnected)?;
        anyhow::Ok(serde_json::from_slice::<Tokens>(&data)?)
    };
    let tokens = load().await?;
    if tokens.expires_at > app.now() + 60 {
        return Ok(tokens.access_token);
    }
    let _guard = app.refresh_lock.lock().await;
    let mut tokens = load().await?;
    if tokens.expires_at > app.now() + 60 {
        return Ok(tokens.access_token);
    }
    let body = token_request(
        app,
        &[
            ("refresh_token", &tokens.refresh_token),
            ("client_id", &app.cfg.google_client_id),
            ("client_secret", &app.cfg.google_client_secret),
            ("grant_type", "refresh_token"),
        ],
    )
    .await;
    let body = match body {
        Ok(body) => body,
        Err(e) => {
            if matches!(e.downcast_ref(), Some(GoogleError::Revoked)) {
                credentials::delete(app, user_id, credentials::GOOGLE).await?;
            }
            return Err(e);
        }
    };
    tokens.access_token = body["access_token"]
        .as_str()
        .context("Google sent no access token")?
        .into();
    tokens.expires_at = app.now() + body["expires_in"].as_i64().unwrap_or(3600);
    credentials::put(app, user_id, credentials::GOOGLE, &serde_json::to_vec(&tokens)?).await?;
    Ok(tokens.access_token)
}
