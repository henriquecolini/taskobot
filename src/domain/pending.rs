//! Changes that wait for a button press: deletions, events with guests, new calendars.
//! The model can only propose these; nothing it says executes them.

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::{Ctx, Done, calendars, events, local, tasks};
use crate::i18n::{Msg, tf};

const TTL: i64 = 48 * 3600;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    DeleteEvent {
        calendar: String,
        event: String,
    },
    UpdateEvent(events::EventChanges),
    DeleteTask {
        list: String,
        task: String,
    },
    DeleteRow {
        table: String,
        id: i64,
        title: String,
    },
    #[serde(alias = "create_category")]
    CreateCalendar {
        name: String,
    },
    DeleteCalendar {
        calendar: String,
    },
}

pub async fn propose(ctx: Ctx<'_>, question: String, action: Action) -> Result<Done> {
    sqlx::query("INSERT INTO pending_actions (user_id, turn, summary, action, expires_at) VALUES (?, ?, ?, ?, ?)")
        .bind(ctx.user.id)
        .bind(ctx.turn)
        .bind(&question)
        .bind(serde_json::to_string(&action)?)
        .bind(ctx.now() + TTL)
        .execute(&ctx.app.db)
        .await?;
    Ok(Done {
        status: "needs_confirmation",
        summary: format!("NOT done yet. The user is being shown Confirm/Cancel buttons for: {question}"),
        data: serde_json::Value::Null,
    })
}

/// `(id, question)` of what the turn left waiting.
pub async fn open(ctx: Ctx<'_>) -> Result<Vec<(i64, String)>> {
    Ok(sqlx::query_as(
        "SELECT id, summary FROM pending_actions WHERE user_id = ? AND turn = ? AND status = 'pending' ORDER BY id",
    )
    .bind(ctx.user.id)
    .bind(ctx.turn)
    .fetch_all(&ctx.app.db)
    .await?)
}

async fn claim(ctx: Ctx<'_>, id: i64, status: &str) -> Result<Option<Action>> {
    let row: Option<(String,)> = sqlx::query_as(
        "UPDATE pending_actions SET status = ?
         WHERE id = ? AND user_id = ? AND status = 'pending' AND expires_at >= ? RETURNING action",
    )
    .bind(status)
    .bind(id)
    .bind(ctx.user.id)
    .bind(ctx.now())
    .fetch_optional(&ctx.app.db)
    .await?;
    row.map(|(a,)| Ok(serde_json::from_str(&a)?)).transpose()
}

/// `false` if it was already handled or has expired.
pub async fn cancel(ctx: Ctx<'_>, id: i64) -> Result<bool> {
    Ok(claim(ctx, id, "cancelled").await?.is_some())
}

/// Executes a confirmed action. `None` if it was already handled or has expired.
pub async fn confirm(ctx: Ctx<'_>, id: i64) -> Result<Option<Done>> {
    let Some(action) = claim(ctx, id, "confirmed").await? else {
        return Ok(None);
    };
    let done = match action {
        Action::DeleteEvent { calendar, event } => events::apply_delete(ctx, &calendar, &event).await?,
        Action::UpdateEvent(changes) => events::apply_update(ctx, changes).await?,
        Action::DeleteTask { list, task } => tasks::apply_delete(ctx, &list, &task).await?,
        Action::DeleteRow { table, id, title } => local::apply_delete(ctx, &table, id, &title).await?,
        Action::DeleteCalendar { calendar } => calendars::apply_delete(ctx, &calendar).await?,
        Action::CreateCalendar { name } => {
            calendars::create(ctx, &name).await?;
            Done::new(tf(ctx.lang(), Msg::CalendarAdded, &[("title", &name)]))
        }
    };
    Ok(Some(done))
}
