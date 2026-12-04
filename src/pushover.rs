//! The three Pushover calls the bot needs. <https://pushover.net/api>

use std::time::Duration;

use anyhow::{Result, bail};
use serde_json::Value;

use crate::App;

const TIMEOUT: Duration = Duration::from_secs(10);

async fn post(app: &App, path: &str, form: &[(&str, &str)]) -> Result<(reqwest::StatusCode, Value)> {
    let url = format!("{}/1/{path}", app.cfg.pushover_url);
    let response = app.http.post(url).timeout(TIMEOUT).form(form).send().await?;
    let status = response.status();
    Ok((status, response.json().await.unwrap_or_default()))
}

fn failure(status: reqwest::StatusCode, body: &Value) -> String {
    let errors: Vec<&str> = body["errors"]
        .as_array()
        .map(|e| e.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if errors.is_empty() {
        format!("Pushover answered {status}")
    } else {
        errors.join("; ")
    }
}

/// Whether the key belongs to someone with a device that can be rung.
pub async fn validate(app: &App, token: &str, user: &str) -> Result<bool> {
    let (status, body) = post(app, "users/validate.json", &[("token", token), ("user", user)]).await?;
    if status.is_server_error() {
        bail!("{}", failure(status, &body));
    }
    Ok(body["status"] == 1)
}

/// An emergency message: it repeats every 30 seconds until acknowledged or `expire` seconds pass.
/// Returns the receipt that cancels it.
pub async fn ring(app: &App, token: &str, user: &str, message: &str, expire: u32) -> Result<String> {
    let message: String = message.chars().take(1024).collect();
    let expire = expire.to_string();
    let form = [
        ("token", token),
        ("user", user),
        ("title", "taskobot"),
        ("message", message.as_str()),
        ("priority", "2"),
        ("retry", "30"),
        ("expire", expire.as_str()),
        ("sound", "persistent"),
    ];
    let (status, body) = post(app, "messages.json", &form).await?;
    match body["receipt"].as_str() {
        Some(receipt) if body["status"] == 1 => Ok(receipt.to_string()),
        _ => bail!("{}", failure(status, &body)),
    }
}

pub async fn cancel(app: &App, token: &str, receipt: &str) -> Result<()> {
    // The receipt goes into the path.
    if !receipt.bytes().all(|b| b.is_ascii_alphanumeric()) {
        bail!("not a receipt");
    }
    let path = format!("receipts/{receipt}/cancel.json");
    let (status, body) = post(app, &path, &[("token", token)]).await?;
    if !status.is_success() {
        bail!("{}", failure(status, &body));
    }
    Ok(())
}
