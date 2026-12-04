//! Encrypted per-user secrets.

use anyhow::Result;

use crate::{App, crypto};

pub const GOOGLE: &str = "google";
/// A Claude subscription token or an Anthropic API key.
pub const CLAUDE: &str = "claude";
/// A Pushover user key.
pub const PUSHOVER: &str = "pushover";

pub async fn put(app: &App, user_id: i64, kind: &str, plain: &[u8]) -> Result<()> {
    let sealed = crypto::encrypt(&app.cfg.app_secret, user_id, plain)?;
    sqlx::query(
        "INSERT INTO credentials (user_id, kind, data, updated_at) VALUES (?, ?, ?, ?)
         ON CONFLICT (user_id, kind) DO UPDATE SET data = excluded.data, updated_at = excluded.updated_at",
    )
    .bind(user_id)
    .bind(kind)
    .bind(sealed)
    .bind(app.now())
    .execute(&app.db)
    .await?;
    Ok(())
}

pub async fn get(app: &App, user_id: i64, kind: &str) -> Result<Option<Vec<u8>>> {
    let row: Option<(Vec<u8>,)> = sqlx::query_as("SELECT data FROM credentials WHERE user_id = ? AND kind = ?")
        .bind(user_id)
        .bind(kind)
        .fetch_optional(&app.db)
        .await?;
    row.map(|(data,)| crypto::decrypt(&app.cfg.app_secret, user_id, &data))
        .transpose()
}

pub async fn delete(app: &App, user_id: i64, kind: &str) -> Result<()> {
    sqlx::query("DELETE FROM credentials WHERE user_id = ? AND kind = ?")
        .bind(user_id)
        .bind(kind)
        .execute(&app.db)
        .await?;
    Ok(())
}
