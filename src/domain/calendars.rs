//! The user's calendars. The ticked ones are read; the ticked ones they can edit are also where new
//! events and tasks go. A calendar's tasks live in a Google task list of the same name, created the
//! first time it is needed.

use anyhow::{Result, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Ctx, Done, journal, pending, users::User};
use crate::{
    App,
    google::{self, calendar::CalendarEntry, calendar::CalendarInfo},
    i18n::{Msg, t, tf},
};

#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct Calendar {
    /// Stable handle for buttons.
    #[serde(skip)]
    pub key: i64,
    pub calendar_id: String,
    pub name: String,
    #[serde(skip)]
    pub selected: bool,
    pub writable: bool,
    /// The account's main calendar, used when nothing else fits.
    #[sqlx(rename = "is_main")]
    pub main: bool,
    #[serde(skip)]
    pub tasklist_id: Option<String>,
}

impl Calendar {
    /// Whether new things may be put here.
    pub fn usable(&self) -> bool {
        self.selected && self.writable
    }
}

/// Every calendar in the account, ticked or not.
pub async fn all(app: &App, user: &User) -> Result<Vec<Calendar>> {
    let mut found: Vec<Calendar> = sqlx::query_as(
        "SELECT rowid AS key, calendar_id, summary AS name, selected, writable, is_main, tasklist_id
         FROM calendars WHERE user_id = ? ORDER BY is_main DESC, summary COLLATE NOCASE, calendar_id",
    )
    .bind(user.id)
    .fetch_all(&app.db)
    .await?;
    // The main calendar's own name is the account address, so it is stored empty unless renamed.
    for calendar in found.iter_mut().filter(|c| c.name.is_empty()) {
        calendar.name = t(user.lang, Msg::MainCalendar);
    }
    Ok(found)
}

/// The ticked calendars.
pub async fn readable(app: &App, user: &User) -> Result<Vec<Calendar>> {
    Ok(all(app, user).await?.into_iter().filter(|c| c.selected).collect())
}

/// The ticked calendars that can be written to.
pub async fn usable(app: &App, user: &User) -> Result<Vec<Calendar>> {
    Ok(all(app, user).await?.into_iter().filter(Calendar::usable).collect())
}

/// The calendar, only if the user let the bot see it.
pub async fn require(app: &App, user: &User, calendar_id: &str, write: bool) -> Result<Calendar> {
    let Some(calendar) = readable(app, user)
        .await?
        .into_iter()
        .find(|c| c.calendar_id == calendar_id)
    else {
        bail!("that calendar is not one the user allowed");
    };
    if write && !calendar.writable {
        bail!("the calendar `{}` is read-only", calendar.name);
    }
    Ok(calendar)
}

/// A calendar to put something in, by name or id.
pub async fn find(app: &App, user: &User, wanted: &str) -> Result<Calendar> {
    let usable = usable(app, user).await?;
    let wanted = wanted.trim();
    if let Some(c) = usable.iter().find(|c| c.calendar_id == wanted) {
        return Ok(c.clone());
    }
    let lower = wanted.to_lowercase();
    let named: Vec<_> = usable.iter().filter(|c| c.name.to_lowercase() == lower).collect();
    match named.as_slice() {
        [one] => return Ok((*one).clone()),
        [] => {}
        several => {
            let ids: Vec<_> = several.iter().map(|c| c.calendar_id.as_str()).collect();
            bail!(
                "several calendars are called `{wanted}`; use one of these ids: {}",
                ids.join(", ")
            );
        }
    }
    if let Some(main) = usable
        .iter()
        .find(|c| c.main && ["main", "principal"].contains(&lower.as_str()))
    {
        return Ok(main.clone());
    }
    let names: Vec<_> = usable.iter().map(|c| c.name.as_str()).collect();
    bail!(
        "there is no calendar `{wanted}` to add to. Available: {}. Use one of them, or propose_calendar.",
        names.join(", ")
    )
}

/// Creates a calendar, or ticks an existing one of that name.
pub async fn create(ctx: Ctx<'_>, name: &str) -> Result<Calendar> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        bail!("a calendar name has 1 to 100 characters");
    }
    if let Ok(existing) = find(ctx.app, ctx.user, name).await {
        return Ok(existing);
    }
    let google = ctx.google();
    let found = google.calendars().await?;
    let calendar_id = match found
        .into_iter()
        .find(|c| c.writable && c.summary.to_lowercase() == name.to_lowercase())
    {
        Some(c) => c.id,
        None => google.create_calendar(name, &ctx.user.timezone).await?,
    };
    sqlx::query(
        "INSERT INTO calendars (user_id, calendar_id, summary, selected, writable) VALUES (?, ?, ?, 1, 1)
         ON CONFLICT (user_id, calendar_id) DO UPDATE SET selected = 1, writable = 1",
    )
    .bind(ctx.user.id)
    .bind(&calendar_id)
    .bind(name)
    .execute(&ctx.app.db)
    .await?;
    require(ctx.app, ctx.user, &calendar_id, true).await
}

/// The calendar's task list, creating it if it has none (or it was deleted in Google).
pub async fn tasklist(ctx: Ctx<'_>, calendar: &Calendar) -> Result<String> {
    let google = ctx.google();
    let lists = google.tasklists().await?;
    if let Some(id) = &calendar.tasklist_id
        && lists.iter().any(|(list, _)| list == id)
    {
        return Ok(id.clone());
    }
    let id = if calendar.main {
        google.default_tasklist().await?
    } else {
        // A list of the same name that no other calendar uses is adopted.
        let taken = all(ctx.app, ctx.user).await?;
        let free = lists.into_iter().find(|(id, title)| {
            *title == calendar.name && !taken.iter().any(|c| c.tasklist_id.as_ref() == Some(id))
        });
        match free {
            Some((id, _)) => id,
            None => google.create_tasklist(&calendar.name).await?,
        }
    };
    sqlx::query("UPDATE calendars SET tasklist_id = ? WHERE user_id = ? AND calendar_id = ?")
        .bind(&id)
        .bind(ctx.user.id)
        .bind(&calendar.calendar_id)
        .execute(&ctx.app.db)
        .await?;
    Ok(id)
}

/// Drops what the bot holds for a calendar it no longer looks at.
async fn stop_watching(ctx: Ctx<'_>, calendar_id: &str) -> Result<()> {
    for sql in [
        "DELETE FROM events_cache WHERE user_id = ? AND calendar_id = ?",
        "DELETE FROM reminders WHERE user_id = ? AND container_id = ? AND status = 'pending'
         AND kind IN ('event', 'tentative', 'checkin')",
    ] {
        sqlx::query(sql)
            .bind(ctx.user.id)
            .bind(calendar_id)
            .execute(&ctx.app.db)
            .await?;
    }
    Ok(())
}

/// Ticks or unticks. `false` if refused because nothing would be left to write to.
pub async fn toggle(ctx: Ctx<'_>, key: i64) -> Result<bool> {
    let calendars = all(ctx.app, ctx.user).await?;
    let Some(c) = calendars.iter().find(|c| c.key == key) else {
        return Ok(true);
    };
    if c.usable() && calendars.iter().filter(|c| c.usable()).count() == 1 {
        return Ok(false);
    }
    sqlx::query("UPDATE calendars SET selected = ?, synced = 0 WHERE user_id = ? AND calendar_id = ?")
        .bind(!c.selected)
        .bind(ctx.user.id)
        .bind(&c.calendar_id)
        .execute(&ctx.app.db)
        .await?;
    stop_watching(ctx, &c.calendar_id).await?;
    Ok(true)
}

/// Brings the list in line with Google, keeping the user's ticks. New users start with the main one.
pub async fn refresh(ctx: Ctx<'_>) -> Result<()> {
    let found: Vec<CalendarInfo> = ctx.google().calendars().await?;
    let known = all(ctx.app, ctx.user).await?;
    for c in &found {
        let stored = if c.primary && !c.renamed {
            ""
        } else {
            c.summary.as_str()
        };
        let old = known.iter().find(|k| k.calendar_id == c.id);
        if old.is_none() {
            sqlx::query("INSERT INTO calendars (user_id, calendar_id, summary, selected) VALUES (?, ?, ?, ?)")
                .bind(ctx.user.id)
                .bind(&c.id)
                .bind(stored)
                .bind(known.is_empty() && c.primary)
                .execute(&ctx.app.db)
                .await?;
        }
        sqlx::query("UPDATE calendars SET writable = ?, is_main = ? WHERE user_id = ? AND calendar_id = ?")
            .bind(c.writable)
            .bind(c.primary)
            .bind(ctx.user.id)
            .bind(&c.id)
            .execute(&ctx.app.db)
            .await?;
        // Renamed in Google.
        if old.is_some() {
            follow_name(ctx, &c.id, stored).await?;
        }
    }
    for old in known.iter().filter(|k| !found.iter().any(|c| c.id == k.calendar_id)) {
        stop_watching(ctx, &old.calendar_id).await?;
        sqlx::query("DELETE FROM calendars WHERE user_id = ? AND calendar_id = ?")
            .bind(ctx.user.id)
            .bind(&old.calendar_id)
            .execute(&ctx.app.db)
            .await?;
    }
    // There must always be somewhere to put things.
    if usable(ctx.app, ctx.user).await?.is_empty() {
        sqlx::query("UPDATE calendars SET selected = 1, synced = 0 WHERE user_id = ? AND is_main = 1")
            .bind(ctx.user.id)
            .execute(&ctx.app.db)
            .await?;
    }
    Ok(())
}

// ---- Renaming and restyling ----

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CalendarChanges {
    pub calendar_id: String,
    pub name: Option<String>,
    /// Background colour as #rrggbb
    pub color: Option<String>,
    pub description: Option<String>,
}

fn stored_name(entry: &CalendarEntry) -> &str {
    if entry.primary && entry.name_override.is_none() {
        ""
    } else {
        entry.name()
    }
}

fn shown_name(ctx: Ctx<'_>, entry: &CalendarEntry) -> String {
    match stored_name(entry) {
        "" => t(ctx.lang(), Msg::MainCalendar),
        name => name.into(),
    }
}

/// Whether no other ticked calendar is called `name`.
async fn name_is_free(ctx: Ctx<'_>, calendar_id: &str, name: &str) -> Result<bool> {
    let wanted = name.to_lowercase();
    Ok(!readable(ctx.app, ctx.user)
        .await?
        .iter()
        .any(|c| c.calendar_id != calendar_id && c.name.to_lowercase() == wanted))
}

/// Records a calendar's new name, and renames what goes by it.
async fn follow_name(ctx: Ctx<'_>, calendar_id: &str, stored: &str) -> Result<()> {
    let find = |list: Vec<Calendar>| list.into_iter().find(|c| c.calendar_id == calendar_id);
    let Some(old) = find(all(ctx.app, ctx.user).await?) else {
        return Ok(());
    };
    sqlx::query("UPDATE calendars SET summary = ? WHERE user_id = ? AND calendar_id = ?")
        .bind(stored)
        .bind(ctx.user.id)
        .bind(calendar_id)
        .execute(&ctx.app.db)
        .await?;
    let Some(new) = find(all(ctx.app, ctx.user).await?) else {
        return Ok(());
    };
    if old.name == new.name {
        return Ok(());
    }
    // The main calendar's tasks are in the account's default list, which keeps its name.
    if let Some(list) = new.tasklist_id.as_deref().filter(|_| !new.main)
        && let Err(e) = ctx.google().rename_tasklist(list, &new.name).await
    {
        tracing::warn!("cannot rename a task list: {e:#}");
    }
    for sql in [
        "UPDATE routines SET calendar = ?1 WHERE user_id = ?2 AND calendar = ?3",
        "UPDATE someday SET calendar = ?1 WHERE user_id = ?2 AND calendar = ?3",
    ] {
        sqlx::query(sql)
            .bind(&new.name)
            .bind(ctx.user.id)
            .bind(&old.name)
            .execute(&ctx.app.db)
            .await?;
    }
    Ok(())
}

pub async fn update(ctx: Ctx<'_>, changes: CalendarChanges) -> Result<Done> {
    let id = changes.calendar_id.as_str();
    require(ctx.app, ctx.user, id, false).await?;
    let before = ctx.google().calendar_entry(id).await?;
    let mut wanted = before.clone();
    if let Some(name) = changes.name.as_deref().map(str::trim) {
        if name.is_empty() || name.chars().count() > 100 {
            bail!("a calendar name has 1 to 100 characters");
        }
        if !name_is_free(ctx, id, name).await? {
            bail!("there is already a calendar called `{name}`");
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
    follow_name(ctx, id, stored_name(&after)).await?;
    let (old, new) = (shown_name(ctx, &before), shown_name(ctx, &after));
    let summary = if old == new {
        tf(ctx.lang(), Msg::CalendarUpdated, &[("title", &new)])
    } else {
        tf(ctx.lang(), Msg::CalendarRenamed, &[("before", &old), ("title", &new)])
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
    if current != *after || !name_is_free(ctx, id, &shown_name(ctx, before)).await? {
        return Ok(false);
    }
    ctx.google().write_calendar(id, &current, before).await?;
    follow_name(ctx, id, stored_name(before)).await?;
    Ok(true)
}

// ---- Deleting ----

/// What may be deleted, checked both when asking and when doing it.
async fn deletable(ctx: Ctx<'_>, id: &str) -> Result<(CalendarEntry, Calendar)> {
    let calendar = require(ctx.app, ctx.user, id, false).await?;
    let entry = ctx.google().calendar_entry(id).await?;
    if entry.primary {
        bail!("Google does not allow deleting the main calendar");
    }
    if calendar.usable() && usable(ctx.app, ctx.user).await?.len() == 1 {
        bail!("this is the only calendar things can be added to; tick or create another one first");
    }
    Ok((entry, calendar))
}

/// Asks the user to confirm, saying what would be lost.
pub async fn propose_delete(ctx: Ctx<'_>, id: &str) -> Result<Done> {
    let (entry, calendar) = deletable(ctx, id).await?;
    let title = calendar.name.as_str();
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
    if let Some(list) = &calendar.tasklist_id {
        let open = match ctx.google().tasks(list, false).await {
            Ok(tasks) => tasks,
            Err(e) if google::is_not_found(&e) => Vec::new(),
            Err(e) => return Err(e),
        };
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
    let (entry, calendar) = deletable(ctx, id).await?;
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
    let mut summary = tf(ctx.lang(), msg, &[("title", &calendar.name)]);

    let mut containers = vec![id.to_string()];
    if let Some(list) = &calendar.tasklist_id {
        match google.delete_tasklist(list).await {
            Ok(()) => containers.push(list.clone()),
            Err(e) if google::is_not_found(&e) => containers.push(list.clone()),
            // Google refuses to delete the account's default list.
            Err(e) => {
                tracing::warn!("cannot delete a task list: {e:#}");
                summary.push(' ');
                summary.push_str(&t(ctx.lang(), Msg::TaskListKept));
            }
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
    sqlx::query("UPDATE routines SET active = 0 WHERE user_id = ? AND calendar = ?")
        .bind(ctx.user.id)
        .bind(&calendar.name)
        .execute(&ctx.app.db)
        .await?;
    stop_watching(ctx, id).await?;
    sqlx::query("DELETE FROM calendars WHERE user_id = ? AND calendar_id = ?")
        .bind(ctx.user.id)
        .bind(id)
        .execute(&ctx.app.db)
        .await?;
    // Recorded so that /undo says it cannot, instead of silently undoing something older.
    journal::record(ctx, &summary, journal::Undo::Permanent).await?;
    Ok(Done {
        status: "permanent",
        summary,
        data: json!(null),
    })
}
