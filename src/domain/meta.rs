//! What Google can't hold about an event or task.

use anyhow::Result;

use crate::App;

pub const EVENT: &str = "event";
pub const TASK: &str = "task";

#[derive(Clone, Debug, Default, sqlx::FromRow)]
pub struct Meta {
    pub container_id: String,
    pub item_id: String,
    pub due_time: Option<String>,
    /// JSON array of minutes before the start at which to remind.
    pub offsets: String,
    /// JSON array of minutes before the start at which to ring the phone.
    pub alarms: String,
    pub persistent: bool,
    pub checkin: bool,
    pub routine_id: Option<i64>,
}

impl Meta {
    pub fn offsets(&self) -> Vec<i64> {
        serde_json::from_str(&self.offsets).unwrap_or_default()
    }

    pub fn alarms(&self) -> Vec<i64> {
        serde_json::from_str(&self.alarms).unwrap_or_default()
    }
}

const COLUMNS: &str = "container_id, item_id, due_time, offsets, persistent, checkin, routine_id, alarms";

pub async fn get(app: &App, user_id: i64, kind: &str, item_id: &str) -> Result<Option<Meta>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM item_meta WHERE user_id = ? AND kind = ? AND item_id = ?"
    )))
    .bind(user_id)
    .bind(kind)
    .bind(item_id)
    .fetch_optional(&app.db)
    .await?)
}

pub async fn all(app: &App, user_id: i64, kind: &str) -> Result<Vec<Meta>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM item_meta WHERE user_id = ? AND kind = ?"
    )))
    .bind(user_id)
    .bind(kind)
    .fetch_all(&app.db)
    .await?)
}

pub async fn put(app: &App, user_id: i64, kind: &str, m: &Meta) -> Result<()> {
    let offsets = if m.offsets.is_empty() { "[]" } else { &m.offsets };
    let alarms = if m.alarms.is_empty() { "[]" } else { &m.alarms };
    sqlx::query(
        "INSERT OR REPLACE INTO item_meta
         (user_id, kind, container_id, item_id, due_time, offsets, persistent, checkin, routine_id, alarms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(user_id)
    .bind(kind)
    .bind(&m.container_id)
    .bind(&m.item_id)
    .bind(&m.due_time)
    .bind(offsets)
    .bind(m.persistent)
    .bind(m.checkin)
    .bind(m.routine_id)
    .bind(alarms)
    .execute(&app.db)
    .await?;
    Ok(())
}
