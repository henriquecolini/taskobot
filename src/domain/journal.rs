//! Every change is recorded with what is needed to reverse it. Undo refuses when the item has
//! changed since, so it never silently overwrites a newer edit.

use std::collections::HashMap;

use anyhow::{Result, bail};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;

use super::{Ctx, calendars, reminders, users};
use crate::{google, google::Service, google::calendar::CalendarEntry};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Undo {
    EventCreated {
        calendar: String,
        event: String,
        etag: String,
    },
    EventChanged {
        calendar: String,
        event: String,
        before: Value,
        etag: String,
    },
    EventMoved {
        from: String,
        to: String,
        event: String,
        etag: String,
    },
    EventDeleted {
        calendar: String,
        event: String,
        copy: Value,
    },
    TaskCreated {
        list: String,
        task: String,
        updated: String,
    },
    TaskChanged {
        list: String,
        task: String,
        before: Value,
        updated: String,
    },
    TaskDeleted {
        list: String,
        copy: Value,
    },
    CalendarChanged {
        calendar: String,
        before: CalendarEntry,
        after: CalendarEntry,
    },
    /// Something that cannot be taken back.
    Permanent,
    Setting {
        name: String,
        before: String,
        after: String,
    },
    /// A row in one of the bot's own tables.
    Row {
        table: String,
        id: i64,
        before: Option<Value>,
        after: Option<Value>,
    },
}

fn columns(table: &str) -> Result<&'static [&'static str]> {
    Ok(match table {
        "someday" => &[
            "id",
            "user_id",
            "title",
            "notes",
            "calendar",
            "window_start",
            "window_end",
            "window_label",
            "status",
            "surfaced",
        ],
        "waiting" => &["id", "user_id", "what", "who", "follow_up", "status"],
        "routines" => &[
            "id",
            "user_id",
            "title",
            "calendar",
            "mode",
            "every",
            "unit",
            "anchor",
            "next_due",
            "last_done",
            "tasklist_id",
            "task_id",
            "active",
        ],
        "notes" => &["id", "user_id", "title", "body", "files", "updated_at"],
        "people" => &["id", "user_id", "name", "relation", "details", "birthday"],
        "list_items" => &["id", "user_id", "list", "text", "done"],
        "preferences" => &["id", "user_id", "text"],
        "reminders" => &[
            "id",
            "user_id",
            "kind",
            "container_id",
            "item_id",
            "title",
            "subject_ts",
            "offset_min",
            "fire_at",
            "persistent",
            "attempts",
            "status",
            "alarm",
        ],
        _ => bail!("unknown table"),
    })
}

/// The row as JSON, if it exists and belongs to the user.
pub async fn snapshot(ctx: Ctx<'_>, table: &str, id: i64) -> Result<Option<Value>> {
    let pairs: Vec<_> = columns(table)?.iter().map(|c| format!("'{c}', \"{c}\"")).collect();
    let sql = format!(
        "SELECT json_object({}) FROM {table} WHERE id = ? AND user_id = ?",
        pairs.join(", ")
    );
    let row: Option<(String,)> = sqlx::query_as(AssertSqlSafe(sql))
        .bind(id)
        .bind(ctx.user.id)
        .fetch_optional(&ctx.app.db)
        .await?;
    row.map(|(s,)| Ok(serde_json::from_str(&s)?)).transpose()
}

async fn restore_row(ctx: Ctx<'_>, table: &str, id: i64, before: Option<&Value>) -> Result<()> {
    let Some(before) = before else {
        let sql = format!("DELETE FROM {table} WHERE id = ? AND user_id = ?");
        sqlx::query(AssertSqlSafe(sql))
            .bind(id)
            .bind(ctx.user.id)
            .execute(&ctx.app.db)
            .await?;
        return Ok(());
    };
    let cols = columns(table)?;
    let names: Vec<_> = cols.iter().map(|c| format!("\"{c}\"")).collect();
    let values: Vec<_> = cols.iter().map(|c| format!("json_extract(?1, '$.{c}')")).collect();
    let updates: Vec<_> = cols
        .iter()
        .skip(2)
        .map(|c| format!("\"{c}\" = excluded.\"{c}\""))
        .collect();
    // An upsert, not REPLACE, so the full-text index triggers stay consistent.
    let sql = format!(
        "INSERT INTO {table} ({}) SELECT {} WHERE json_extract(?1, '$.user_id') = ?2
         ON CONFLICT (id) DO UPDATE SET {} WHERE user_id = ?2",
        names.join(", "),
        values.join(", "),
        updates.join(", "),
    );
    sqlx::query(AssertSqlSafe(sql))
        .bind(before.to_string())
        .bind(ctx.user.id)
        .execute(&ctx.app.db)
        .await?;
    Ok(())
}

pub async fn record(ctx: Ctx<'_>, summary: &str, op: Undo) -> Result<()> {
    sqlx::query("INSERT INTO journal (user_id, turn, summary, undo, created_at) VALUES (?, ?, ?, ?, ?)")
        .bind(ctx.user.id)
        .bind(ctx.turn)
        .bind(summary)
        .bind(serde_json::to_string(&op)?)
        .bind(ctx.now())
        .execute(&ctx.app.db)
        .await?;
    Ok(())
}

/// Records a change to a local row, given its state beforehand.
pub async fn record_row(ctx: Ctx<'_>, summary: &str, table: &str, id: i64, before: Option<Value>) -> Result<()> {
    let after = snapshot(ctx, table, id).await?;
    record(
        ctx,
        summary,
        Undo::Row {
            table: table.into(),
            id,
            before,
            after,
        },
    )
    .await
}

/// Turns started by the scheduler rather than the user; `/undo` skips them.
pub const BACKGROUND: &str = "bg";

/// Summaries of what the turn changed and can still be undone.
pub async fn changes(ctx: Ctx<'_>) -> Result<Vec<String>> {
    let rows: Vec<(String,)> =
        sqlx::query_as("SELECT summary FROM journal WHERE user_id = ? AND turn = ? AND undone = 0 ORDER BY id")
            .bind(ctx.user.id)
            .bind(ctx.turn)
            .fetch_all(&ctx.app.db)
            .await?;
    Ok(rows.into_iter().map(|r| r.0).collect())
}

pub async fn last_turn(ctx: Ctx<'_>) -> Result<Option<String>> {
    let row: Option<(String,)> =
        sqlx::query_as(
            "SELECT turn FROM journal WHERE user_id = ? AND undone = 0 AND turn NOT LIKE 'bg%' ORDER BY id DESC LIMIT 1",
        )
            .bind(ctx.user.id)
            .fetch_optional(&ctx.app.db)
            .await?;
    Ok(row.map(|r| r.0))
}

#[derive(Default)]
pub struct UndoReport {
    pub undone: Vec<String>,
    pub conflicts: Vec<String>,
    pub permanent: Vec<String>,
}

/// Reverses a turn's changes, newest first.
pub async fn undo_turn(ctx: Ctx<'_>, turn: &str) -> Result<UndoReport> {
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT id, summary, undo FROM journal WHERE user_id = ? AND turn = ? AND undone = 0 ORDER BY id DESC",
    )
    .bind(ctx.user.id)
    .bind(turn)
    .fetch_all(&ctx.app.db)
    .await?;
    let mut report = UndoReport::default();
    // Reverting gives a Google item a new version. Earlier changes of the same turn must accept it.
    let mut reverted = HashMap::new();
    for (id, summary, op) in rows {
        // Claim the entry first so a double tap cannot undo it twice.
        let claimed = sqlx::query("UPDATE journal SET undone = 1 WHERE id = ? AND undone = 0")
            .bind(id)
            .execute(&ctx.app.db)
            .await?
            .rows_affected();
        if claimed == 0 {
            continue;
        }
        let op = serde_json::from_str(&op)?;
        if matches!(op, Undo::Permanent) {
            report.permanent.push(summary);
            continue;
        }
        match apply(ctx, op, &mut reverted).await {
            Ok(true) => report.undone.push(summary),
            Ok(false) => report.conflicts.push(summary),
            Err(e) if google::is_not_found(&e) => report.conflicts.push(summary),
            Err(e) => {
                sqlx::query("UPDATE journal SET undone = 0 WHERE id = ?")
                    .bind(id)
                    .execute(&ctx.app.db)
                    .await?;
                return Err(e);
            }
        }
    }
    Ok(report)
}

/// Whether an item is still as the change being reverted left it.
fn same(reverted: &HashMap<String, String>, item: &str, current: &str, recorded: &str) -> bool {
    current == recorded || reverted.get(item).is_some_and(|v| v == current)
}

/// `false` means the item changed since and was left alone. `reverted` maps item ids to the version
/// this undo left them at.
async fn apply(ctx: Ctx<'_>, op: Undo, reverted: &mut HashMap<String, String>) -> Result<bool> {
    let google = ctx.google();
    let user = ctx.user.id;
    match op {
        Undo::EventCreated { calendar, event, etag } => {
            if !same(reverted, &event, &google.event(&calendar, &event).await?.etag, &etag) {
                return Ok(false);
            }
            google.delete_event(&calendar, &event).await?;
            reminders::cancel_subject(ctx.app, user, &event).await?;
            crate::sync::absorb(ctx, &calendar, &event).await?;
        }
        Undo::EventChanged {
            calendar,
            event,
            before,
            etag,
        } => {
            if !same(reverted, &event, &google.event(&calendar, &event).await?.etag, &etag) {
                return Ok(false);
            }
            google.patch_event(&calendar, &event, &before).await?;
            reverted.insert(event.clone(), google.event(&calendar, &event).await?.etag);
            crate::sync::absorb(ctx, &calendar, &event).await?;
        }
        Undo::EventMoved { from, to, event, etag } => {
            if !same(reverted, &event, &google.event(&to, &event).await?.etag, &etag) {
                return Ok(false);
            }
            google.move_event(&to, &event, &from).await?;
            reverted.insert(event.clone(), google.event(&from, &event).await?.etag);
            sqlx::query("UPDATE item_meta SET container_id = ? WHERE user_id = ? AND item_id = ?")
                .bind(&from)
                .bind(user)
                .bind(&event)
                .execute(&ctx.app.db)
                .await?;
            crate::sync::absorb(ctx, &to, &event).await?;
            crate::sync::absorb(ctx, &from, &event).await?;
        }
        Undo::EventDeleted { calendar, event, copy } => {
            // Google keeps deleted events for a while; reviving keeps the id. Otherwise recreate.
            if google
                .patch_event(&calendar, &event, &json!({ "status": "confirmed" }))
                .await
                .is_err()
            {
                google.insert_event(&calendar, &copy).await?;
            }
            crate::sync::absorb(ctx, &calendar, &event).await?;
        }
        Undo::TaskCreated { list, task, updated } => {
            if !same(reverted, &task, &google.task(&list, &task).await?.updated, &updated) {
                return Ok(false);
            }
            google.delete_task(&list, &task).await?;
            reminders::cancel_subject(ctx.app, user, &task).await?;
        }
        Undo::TaskChanged {
            list,
            task,
            before,
            updated,
        } => {
            if !same(reverted, &task, &google.task(&list, &task).await?.updated, &updated) {
                return Ok(false);
            }
            let restored = google.patch_task(&list, &task, &before).await?;
            reverted.insert(task, restored.updated.clone());
            super::tasks::refresh_reminder(ctx, &restored).await?;
        }
        Undo::TaskDeleted { list, copy } => {
            let restored = google
                .call(
                    Service::Tasks,
                    Method::POST,
                    &["lists", &list, "tasks"],
                    &[],
                    Some(&copy),
                )
                .await?;
            if let Some(task) = google::tasks::Task::parse(&list, &restored) {
                super::tasks::refresh_reminder(ctx, &task).await?;
            }
        }
        Undo::CalendarChanged {
            calendar,
            before,
            after,
        } => {
            return calendars::revert(ctx, &calendar, &before, &after).await;
        }
        // Handled by the caller.
        Undo::Permanent => return Ok(false),
        Undo::Setting { name, before, after } => {
            let Some(current) = users::by_id(ctx.app, user).await? else {
                return Ok(false);
            };
            if users::setting(&current, &name) != Some(after) {
                return Ok(false);
            }
            users::set_setting(ctx.app, &current, &name, &before).await?;
        }
        Undo::Row {
            table,
            id,
            before,
            after,
        } => {
            if snapshot(ctx, &table, id).await? != after {
                return Ok(false);
            }
            restore_row(ctx, &table, id, before.as_ref()).await?;
        }
    }
    Ok(true)
}
