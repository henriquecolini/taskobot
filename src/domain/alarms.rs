//! Loud alarms on the user's phone. The server holds the Pushover application token; each user adds
//! their own user key.

use anyhow::{Context, Result, bail};

use super::{Ctx, credentials};
use crate::{App, pushover};

/// How long an unacknowledged alarm keeps ringing. Pushover stops after 50 repeats (25 minutes).
pub const EXPIRE: u32 = 25 * 60;
/// A test needn't go on for long.
pub const TEST_EXPIRE: u32 = 120;

/// Whether this server can ring anyone at all.
pub fn available(app: &App) -> bool {
    app.cfg.pushover_token.is_some()
}

fn token(app: &App) -> Result<&str> {
    app.cfg
        .pushover_token
        .as_deref()
        .context("alarms are not set up on this server")
}

pub async fn connected(app: &App, user_id: i64) -> Result<bool> {
    Ok(available(app) && credentials::get(app, user_id, credentials::PUSHOVER).await?.is_some())
}

/// Refuses to promise an alarm that could not ring.
pub async fn require(ctx: Ctx<'_>) -> Result<()> {
    if !available(ctx.app) {
        bail!("phone alarms are not set up on this server");
    }
    if !connected(ctx.app, ctx.user.id).await? {
        bail!("phone alarms are not connected; the user has to send /alarm and follow the steps");
    }
    Ok(())
}

/// A Pushover key in a message: 30 letters and digits, alone or next to a mention of Pushover.
pub fn find_key(text: &str) -> Option<&str> {
    let is_key = |w: &str| {
        w.len() == 30
            && w.bytes().all(|b| b.is_ascii_alphanumeric())
            && w.bytes().any(|b| b.is_ascii_digit())
            && w.bytes().any(|b| b.is_ascii_alphabetic())
    };
    let trimmed = text.trim();
    if is_key(trimmed) {
        return Some(trimmed);
    }
    let lower = trimmed.to_lowercase();
    if lower.contains("pushover") || lower.starts_with("/alarm") {
        return text.split(|c: char| !c.is_ascii_alphanumeric()).find(|w| is_key(w));
    }
    None
}

/// Stores the key if Pushover accepts it.
pub async fn connect(app: &App, user_id: i64, key: &str) -> Result<bool> {
    if !pushover::validate(app, token(app)?, key).await? {
        return Ok(false);
    }
    credentials::put(app, user_id, credentials::PUSHOVER, key.as_bytes()).await?;
    Ok(true)
}

pub async fn disconnect(app: &App, user_id: i64) -> Result<()> {
    credentials::delete(app, user_id, credentials::PUSHOVER).await
}

/// Rings the user's phone and returns the receipt.
pub async fn ring(app: &App, user_id: i64, message: &str, expire: u32) -> Result<String> {
    let key = credentials::get(app, user_id, credentials::PUSHOVER)
        .await?
        .context("alarms are not connected")?;
    pushover::ring(app, token(app)?, &String::from_utf8(key)?, message, expire).await
}

/// Stops an alarm that may still be ringing. Failing to is not worth bothering anyone: it expires.
pub async fn silence(app: &App, receipt: &str) {
    let Ok(token) = token(app) else { return };
    if let Err(e) = pushover::cancel(app, token, receipt).await {
        tracing::warn!("cannot cancel an alarm: {e:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::find_key;

    #[test]
    fn keys_are_recognised_without_eating_ordinary_messages() {
        let key = "u1234567890abcdefghijklmnopqrs";
        assert_eq!(find_key(&format!(" {key}\n")), Some(key));
        assert_eq!(find_key(&format!("my Pushover key is {key}.")), Some(key));
        assert_eq!(find_key(&format!("/alarm {key}")), Some(key));
        assert_eq!(find_key(&format!("the tracking code is {key}")), None);
        assert_eq!(find_key(&"a".repeat(30)), None);
        assert_eq!(find_key("pushover is great"), None);
    }
}
