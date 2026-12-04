//! A category is one Google calendar plus one task list. Also which calendars may be read.

use anyhow::{Result, bail};
use serde::Serialize;

use super::Ctx;
use crate::{App, google::calendar::CalendarInfo};

#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct Category {
    pub name: String,
    pub calendar_id: String,
    pub tasklist_id: String,
}

#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct Calendar {
    pub calendar_id: String,
    pub summary: String,
    pub selected: bool,
    pub writable: bool,
}

pub async fn all(app: &App, user_id: i64) -> Result<Vec<Category>> {
    Ok(
        sqlx::query_as("SELECT name, calendar_id, tasklist_id FROM categories WHERE user_id = ? ORDER BY id")
            .bind(user_id)
            .fetch_all(&app.db)
            .await?,
    )
}

pub async fn find(app: &App, user_id: i64, name: &str) -> Result<Category> {
    let categories = all(app, user_id).await?;
    let wanted = name.trim().to_lowercase();
    if let Some(c) = categories.iter().find(|c| c.name.to_lowercase() == wanted) {
        return Ok(c.clone());
    }
    let names: Vec<_> = categories.iter().map(|c| c.name.as_str()).collect();
    bail!(
        "there is no category `{name}`. Existing: {}. Use one of them, or propose_category.",
        names.join(", ")
    )
}

/// Creates the calendar and task list, reusing ones of the same name left from an earlier setup.
pub async fn create(ctx: Ctx<'_>, name: &str) -> Result<Category> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 40 {
        bail!("a category name has 1 to 40 characters");
    }
    if let Ok(existing) = find(ctx.app, ctx.user.id, name).await {
        return Ok(existing);
    }
    let google = ctx.google();
    let calendar_id = match google
        .calendars()
        .await?
        .into_iter()
        .find(|c| c.writable && c.summary == name)
    {
        Some(c) => c.id,
        None => google.create_calendar(name, &ctx.user.timezone).await?,
    };
    let tasklist_id = match google.tasklists().await?.into_iter().find(|(_, title)| title == name) {
        Some((id, _)) => id,
        None => google.create_tasklist(name).await?,
    };
    sqlx::query("INSERT INTO categories (user_id, name, calendar_id, tasklist_id) VALUES (?, ?, ?, ?)")
        .bind(ctx.user.id)
        .bind(name)
        .bind(&calendar_id)
        .bind(&tasklist_id)
        .execute(&ctx.app.db)
        .await?;
    // The bot's own calendars are always readable.
    sqlx::query(
        "INSERT INTO calendars (user_id, calendar_id, summary, selected, writable) VALUES (?, ?, ?, 1, 1)
         ON CONFLICT (user_id, calendar_id) DO UPDATE SET selected = 1, writable = 1",
    )
    .bind(ctx.user.id)
    .bind(&calendar_id)
    .bind(name)
    .execute(&ctx.app.db)
    .await?;
    Ok(Category {
        name: name.to_string(),
        calendar_id,
        tasklist_id,
    })
}

/// Recreates categories whose calendar is gone: deleted in Google, or a different account signed in.
pub async fn repair(ctx: Ctx<'_>) -> Result<()> {
    let found = ctx.google().calendars().await?;
    for category in all(ctx.app, ctx.user.id).await? {
        if !found.iter().any(|c| c.id == category.calendar_id) {
            sqlx::query("DELETE FROM categories WHERE user_id = ? AND name = ?")
                .bind(ctx.user.id)
                .bind(&category.name)
                .execute(&ctx.app.db)
                .await?;
            create(ctx, &category.name).await?;
        }
    }
    Ok(())
}

/// Refreshes the list of calendars, keeping the user's ticks. New users start with the primary one.
pub async fn refresh_calendars(app: &App, user_id: i64, found: &[CalendarInfo]) -> Result<()> {
    let known = calendars(app, user_id).await?;
    for c in found {
        sqlx::query(
            "INSERT INTO calendars (user_id, calendar_id, summary, selected, writable) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (user_id, calendar_id) DO UPDATE SET summary = excluded.summary, writable = excluded.writable",
        )
        .bind(user_id)
        .bind(&c.id)
        .bind(&c.summary)
        .bind(known.is_empty() && c.primary)
        .bind(c.writable)
        .execute(&app.db)
        .await?;
    }
    for old in known.iter().filter(|k| !found.iter().any(|c| c.id == k.calendar_id)) {
        sqlx::query("DELETE FROM calendars WHERE user_id = ? AND calendar_id = ?")
            .bind(user_id)
            .bind(&old.calendar_id)
            .execute(&app.db)
            .await?;
    }
    Ok(())
}

pub async fn calendars(app: &App, user_id: i64) -> Result<Vec<Calendar>> {
    Ok(sqlx::query_as(
        "SELECT calendar_id, summary, selected, writable FROM calendars WHERE user_id = ? ORDER BY summary, calendar_id",
    )
    .bind(user_id)
    .fetch_all(&app.db)
    .await?)
}

pub async fn readable(app: &App, user_id: i64) -> Result<Vec<Calendar>> {
    Ok(calendars(app, user_id)
        .await?
        .into_iter()
        .filter(|c| c.selected)
        .collect())
}

/// The bot's own category calendars cannot be unticked.
pub async fn toggle_calendar(app: &App, user_id: i64, index: usize) -> Result<()> {
    let own = all(app, user_id).await?;
    let found = calendars(app, user_id).await?;
    if let Some(c) = found
        .get(index)
        .filter(|c| !own.iter().any(|o| o.calendar_id == c.calendar_id))
    {
        sqlx::query("UPDATE calendars SET selected = ?, synced = 0 WHERE user_id = ? AND calendar_id = ?")
            .bind(!c.selected)
            .bind(user_id)
            .bind(&c.calendar_id)
            .execute(&app.db)
            .await?;
        sqlx::query("DELETE FROM events_cache WHERE user_id = ? AND calendar_id = ?")
            .bind(user_id)
            .bind(&c.calendar_id)
            .execute(&app.db)
            .await?;
    }
    Ok(())
}

/// The calendar, only if the user let the bot see it.
pub async fn require(app: &App, user_id: i64, calendar_id: &str, write: bool) -> Result<Calendar> {
    let Some(calendar) = readable(app, user_id)
        .await?
        .into_iter()
        .find(|c| c.calendar_id == calendar_id)
    else {
        bail!("that calendar is not one the user allowed");
    };
    if write && !calendar.writable {
        bail!("the calendar `{}` is read-only", calendar.summary);
    }
    Ok(calendar)
}
