//! Renaming, restyling and deleting calendars. A category's task list follows its calendar.

use anyhow::{Result, bail};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{
    Ctx, Done,
    categories::{self, Category},
    journal, pending,
};
use crate::{
    google::{self, calendar::CalendarEntry},
    i18n::{Msg, t, tf},
};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CalendarChanges {
    pub calendar_id: String,
    pub name: Option<String>,
    /// Background colour as #rrggbb
    pub color: Option<String>,
    pub description: Option<String>,
}

async fn category_of(ctx: Ctx<'_>, calendar_id: &str) -> Result<Option<Category>> {
    let all = categories::all(ctx.app, ctx.user.id).await?;
    Ok(all.into_iter().find(|c| c.calendar_id == calendar_id))
}

/// Whether `name` can be this calendar's category name.
async fn name_is_free(ctx: Ctx<'_>, calendar_id: &str, name: &str) -> Result<bool> {
    let wanted = name.to_lowercase();
    let all = categories::all(ctx.app, ctx.user.id).await?;
    Ok(!all
        .iter()
        .any(|c| c.calendar_id != calendar_id && c.name.to_lowercase() == wanted))
}

/// Brings what the bot stores in line with a calendar's new name.
async fn follow_name(ctx: Ctx<'_>, calendar_id: &str, name: &str) -> Result<()> {
    sqlx::query("UPDATE calendars SET summary = ? WHERE user_id = ? AND calendar_id = ?")
        .bind(name)
        .bind(ctx.user.id)
        .bind(calendar_id)
        .execute(&ctx.app.db)
        .await?;
    let Some(category) = category_of(ctx, calendar_id).await? else {
        return Ok(());
    };
    if category.name == name {
        return Ok(());
    }
    ctx.google().rename_tasklist(&category.tasklist_id, name).await?;
    for sql in [
        "UPDATE categories SET name = ?1 WHERE user_id = ?2 AND name = ?3",
        "UPDATE routines SET category = ?1 WHERE user_id = ?2 AND category = ?3",
        "UPDATE someday SET category = ?1 WHERE user_id = ?2 AND category = ?3",
    ] {
        sqlx::query(sql)
            .bind(name)
            .bind(ctx.user.id)
            .bind(&category.name)
            .execute(&ctx.app.db)
            .await?;
    }
    Ok(())
}

pub async fn update(ctx: Ctx<'_>, changes: CalendarChanges) -> Result<Done> {
    let id = changes.calendar_id.as_str();
    categories::require(ctx.app, ctx.user.id, id, false).await?;
    let before = ctx.google().calendar_entry(id).await?;
    let mut wanted = before.clone();
    if let Some(name) = changes.name.as_deref().map(str::trim) {
        if name.is_empty() || name.chars().count() > 100 {
            bail!("a calendar name has 1 to 100 characters");
        }
        if category_of(ctx, id).await?.is_some() {
            if name.chars().count() > 40 {
                bail!("a category name has at most 40 characters");
            }
            if !name_is_free(ctx, id, name).await? {
                bail!("there is already a category called `{name}`");
            }
        }
        // Only the owner renames a calendar for everyone. Others, and the main calendar, whose real
        // name is the account address, get a personal name.
        if before.owned && !before.primary {
            wanted.summary = name.into();
            wanted.name_override = None;
        } else {
            wanted.name_override = Some(name.into());
        }
    }
    if let Some(color) = &changes.color {
        let hex = color.trim().trim_start_matches('#').to_ascii_lowercase();
        if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("a colour looks like #33b679");
        }
        wanted.color = format!("#{hex}");
    }
    if let Some(description) = &changes.description {
        if !before.owned {
            bail!("only the calendar's owner can change its description");
        }
        wanted.description = description.clone();
    }
    if wanted == before {
        bail!("nothing to change");
    }
    ctx.google().write_calendar(id, &before, &wanted).await?;
    let after = ctx.google().calendar_entry(id).await?;
    follow_name(ctx, id, after.name()).await?;
    let summary = if before.name() == after.name() {
        tf(ctx.lang(), Msg::CalendarUpdated, &[("title", after.name())])
    } else {
        let names = [("before", before.name()), ("title", after.name())];
        tf(ctx.lang(), Msg::CalendarRenamed, &names)
    };
    let undo = journal::Undo::CalendarChanged {
        calendar: id.into(),
        before,
        after,
    };
    journal::record(ctx, &summary, undo).await?;
    Ok(Done::new(summary))
}

/// Puts a calendar back. `false` if it was edited since.
pub async fn revert(ctx: Ctx<'_>, id: &str, before: &CalendarEntry, after: &CalendarEntry) -> Result<bool> {
    let current = ctx.google().calendar_entry(id).await?;
    if current != *after || !name_is_free(ctx, id, before.name()).await? {
        return Ok(false);
    }
    ctx.google().write_calendar(id, &current, before).await?;
    follow_name(ctx, id, before.name()).await?;
    Ok(true)
}

/// What may be deleted, checked both when asking and when doing it.
async fn deletable(ctx: Ctx<'_>, id: &str) -> Result<(CalendarEntry, Option<Category>)> {
    categories::require(ctx.app, ctx.user.id, id, false).await?;
    let entry = ctx.google().calendar_entry(id).await?;
    if entry.primary {
        bail!("Google does not allow deleting the main calendar");
    }
    let category = category_of(ctx, id).await?;
    if category.is_some() && categories::all(ctx.app, ctx.user.id).await?.len() == 1 {
        bail!("this is the only category; create another one first");
    }
    Ok((entry, category))
}

/// Asks the user to confirm, saying what would be lost.
pub async fn propose_delete(ctx: Ctx<'_>, id: &str) -> Result<Done> {
    let (entry, category) = deletable(ctx, id).await?;
    let title = entry.name();
    let mut question = if entry.owned {
        let upcoming = ctx
            .google()
            .events(id, ctx.now(), ctx.now() + 365 * 86400, None)
            .await?;
        let count = upcoming.len().to_string();
        tf(
            ctx.lang(),
            Msg::ConfirmDeleteCalendar,
            &[("title", title), ("events", &count)],
        )
    } else {
        tf(ctx.lang(), Msg::ConfirmRemoveCalendar, &[("title", title)])
    };
    if let Some(category) = category {
        let open = ctx.google().tasks(&category.tasklist_id, false).await?;
        let count = open
            .iter()
            .filter(|t| !t.done && !t.title.trim().is_empty())
            .count()
            .to_string();
        question.push(' ');
        question.push_str(&tf(ctx.lang(), Msg::AlsoTaskList, &[("tasks", &count)]));
    }
    pending::propose(ctx, question, pending::Action::DeleteCalendar { calendar: id.into() }).await
}

/// A confirmed deletion. There is no way back.
pub async fn apply_delete(ctx: Ctx<'_>, id: &str) -> Result<Done> {
    let (entry, category) = deletable(ctx, id).await?;
    let google = ctx.google();
    let gone = if entry.owned {
        google.delete_calendar(id).await
    } else {
        google.remove_calendar(id).await
    };
    if let Err(e) = gone.as_ref()
        && !google::is_not_found(e)
    {
        gone?;
    }
    let msg = if entry.owned {
        Msg::CalendarDeleted
    } else {
        Msg::CalendarRemoved
    };
    let mut summary = tf(ctx.lang(), msg, &[("title", entry.name())]);

    let mut containers = vec![id.to_string()];
    if let Some(category) = &category {
        match google.delete_tasklist(&category.tasklist_id).await {
            Ok(()) => containers.push(category.tasklist_id.clone()),
            Err(e) if google::is_not_found(&e) => containers.push(category.tasklist_id.clone()),
            // Google refuses to delete the account's default list.
            Err(e) => {
                tracing::warn!("cannot delete a task list: {e:#}");
                summary.push(' ');
                summary.push_str(&t(ctx.lang(), Msg::TaskListKept));
            }
        }
        for sql in [
            "DELETE FROM categories WHERE user_id = ? AND name = ?",
            "UPDATE routines SET active = 0 WHERE user_id = ? AND category = ?",
        ] {
            sqlx::query(sql)
                .bind(ctx.user.id)
                .bind(&category.name)
                .execute(&ctx.app.db)
                .await?;
        }
    }
    for container in &containers {
        for sql in [
            "DELETE FROM reminders WHERE user_id = ? AND container_id = ? AND status = 'pending'",
            "DELETE FROM item_meta WHERE user_id = ? AND container_id = ?",
        ] {
            sqlx::query(sql)
                .bind(ctx.user.id)
                .bind(container)
                .execute(&ctx.app.db)
                .await?;
        }
    }
    for sql in [
        "DELETE FROM events_cache WHERE user_id = ? AND calendar_id = ?",
        "DELETE FROM calendars WHERE user_id = ? AND calendar_id = ?",
    ] {
        sqlx::query(sql).bind(ctx.user.id).bind(id).execute(&ctx.app.db).await?;
    }
    // Recorded so that /undo says it cannot, instead of silently undoing something older.
    journal::record(ctx, &summary, journal::Undo::Permanent).await?;
    Ok(Done {
        status: "permanent",
        summary,
        data: json!(null),
    })
}
