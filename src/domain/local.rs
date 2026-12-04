//! Things that live only in the bot's database.

use anyhow::{Result, bail};
use jiff::civil::Time;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::AssertSqlSafe;

use super::{Ctx, Done, attachments, calendars, journal, journal::Undo, meta, pending, reminders, tasks};
use crate::{
    i18n::{self, Msg, tf},
    timeutil,
};

async fn row_title(ctx: Ctx<'_>, table: &str, column: &str, id: i64) -> Result<String> {
    let sql = format!("SELECT {column} FROM {table} WHERE id = ? AND user_id = ?");
    let row: Option<(String,)> = sqlx::query_as(AssertSqlSafe(sql))
        .bind(id)
        .bind(ctx.user.id)
        .fetch_optional(&ctx.app.db)
        .await?;
    match row {
        Some((title,)) => Ok(title),
        None => bail!("nothing with id {id}"),
    }
}

/// A confirmed deletion of a local row.
pub async fn apply_delete(ctx: Ctx<'_>, table: &str, id: i64, title: &str) -> Result<Done> {
    let msg = match table {
        "notes" => Msg::NoteRemoved,
        "people" => Msg::PersonRemoved,
        "preferences" => Msg::PreferenceRemoved,
        _ => bail!("cannot delete from {table}"),
    };
    let before = journal::snapshot(ctx, table, id).await?;
    if before.is_none() {
        bail!("it is already gone");
    }
    sqlx::query(AssertSqlSafe(format!(
        "DELETE FROM {table} WHERE id = ? AND user_id = ?"
    )))
    .bind(id)
    .bind(ctx.user.id)
    .execute(&ctx.app.db)
    .await?;
    let summary = tf(ctx.lang(), msg, &[("title", title)]);
    journal::record_row(ctx, &summary, table, id, before).await?;
    Ok(Done::new(summary))
}

async fn propose_delete(ctx: Ctx<'_>, table: &str, column: &str, id: i64, question: Msg) -> Result<Done> {
    let title = row_title(ctx, table, column, id).await?;
    let text = tf(ctx.lang(), question, &[("title", &title)]);
    pending::propose(
        ctx,
        text,
        pending::Action::DeleteRow {
            table: table.into(),
            id,
            title,
        },
    )
    .await
}

// ---- Someday: loosely dated things ----

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Someday {
    pub id: i64,
    #[serde(skip)]
    pub user_id: i64,
    pub title: String,
    pub notes: String,
    pub calendar: String,
    pub window_start: String,
    pub window_end: String,
    pub window_label: String,
    pub status: String,
    #[serde(skip)]
    pub surfaced: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NewSomeday {
    pub title: String,
    pub notes: Option<String>,
    pub calendar: Option<String>,
    /// First day it would make sense, YYYY-MM-DD
    pub window_start: String,
    /// Last day, YYYY-MM-DD
    pub window_end: String,
    /// How the user put it, e.g. "January" or "in about 6 months"
    pub window_label: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SomedayChanges {
    pub id: i64,
    pub title: Option<String>,
    pub window_start: Option<String>,
    pub window_end: Option<String>,
    pub window_label: Option<String>,
    /// open, scheduled (you created an event or task for it), done or dropped
    pub status: Option<String>,
}

fn window(start: &str, end: &str) -> Result<(String, String)> {
    let (start, end) = (timeutil::parse_date(start)?, timeutil::parse_date(end)?);
    if end < start {
        bail!("window_end is before window_start");
    }
    Ok((start.to_string(), end.to_string()))
}

pub async fn add_someday(ctx: Ctx<'_>, new: NewSomeday) -> Result<Done> {
    let (start, end) = window(&new.window_start, &new.window_end)?;
    let calendar = match new.calendar.as_deref().filter(|c| !c.is_empty()) {
        Some(c) => calendars::find(ctx.app, ctx.user, c).await?.name,
        None => String::new(),
    };
    let id = sqlx::query(
        "INSERT INTO someday (user_id, title, notes, calendar, window_start, window_end, window_label, surfaced)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.user.id)
    .bind(new.title.trim())
    .bind(new.notes.unwrap_or_default())
    .bind(calendar)
    // A window already open when it is created needs no announcement.
    .bind(&start)
    .bind(&end)
    .bind(&new.window_label)
    .bind(start <= ctx.today().to_string())
    .execute(&ctx.app.db)
    .await?
    .last_insert_rowid();
    let summary = tf(
        ctx.lang(),
        Msg::SomedayAdded,
        &[("title", new.title.trim()), ("when", &new.window_label)],
    );
    journal::record_row(ctx, &summary, "someday", id, None).await?;
    Ok(Done::new(summary).with(serde_json::json!({ "id": id })))
}

pub async fn someday(ctx: Ctx<'_>) -> Result<Vec<Someday>> {
    Ok(
        sqlx::query_as("SELECT * FROM someday WHERE user_id = ? AND status = 'open' ORDER BY window_start, id")
            .bind(ctx.user.id)
            .fetch_all(&ctx.app.db)
            .await?,
    )
}

pub async fn update_someday(ctx: Ctx<'_>, c: SomedayChanges) -> Result<Done> {
    let current: Option<Someday> = sqlx::query_as("SELECT * FROM someday WHERE id = ? AND user_id = ?")
        .bind(c.id)
        .bind(ctx.user.id)
        .fetch_optional(&ctx.app.db)
        .await?;
    let Some(mut item) = current else {
        bail!("nothing with id {}", c.id)
    };
    let before = journal::snapshot(ctx, "someday", c.id).await?;
    if let Some(status) = c.status {
        if !["open", "scheduled", "done", "dropped"].contains(&status.as_str()) {
            bail!("status must be open, scheduled, done or dropped");
        }
        item.status = status;
    }
    if c.window_start.is_some() || c.window_end.is_some() {
        let (start, end) = window(
            c.window_start.as_deref().unwrap_or(&item.window_start),
            c.window_end.as_deref().unwrap_or(&item.window_end),
        )?;
        item.surfaced = start <= ctx.today().to_string();
        (item.window_start, item.window_end) = (start, end);
    }
    item.title = c.title.unwrap_or(item.title);
    item.window_label = c.window_label.unwrap_or(item.window_label);
    sqlx::query(
        "UPDATE someday SET title = ?, window_start = ?, window_end = ?, window_label = ?, status = ?, surfaced = ?
         WHERE id = ? AND user_id = ?",
    )
    .bind(&item.title)
    .bind(&item.window_start)
    .bind(&item.window_end)
    .bind(&item.window_label)
    .bind(&item.status)
    .bind(item.surfaced)
    .bind(c.id)
    .bind(ctx.user.id)
    .execute(&ctx.app.db)
    .await?;
    let summary = tf(ctx.lang(), Msg::SomedayChanged, &[("title", &item.title)]);
    journal::record_row(ctx, &summary, "someday", c.id, before).await?;
    Ok(Done::new(summary))
}

// ---- Waiting for other people ----

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Waiting {
    pub id: i64,
    pub what: String,
    pub who: String,
    pub follow_up: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NewWaiting {
    /// What is expected, e.g. "contract from Ana"
    pub what: String,
    pub who: Option<String>,
    /// When to ask whether it arrived, YYYY-MM-DD. Default: in 3 days.
    pub follow_up: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WaitingChanges {
    pub id: i64,
    /// True once it arrived or no longer matters
    pub resolved: bool,
    /// Otherwise, when to ask again, YYYY-MM-DD
    pub follow_up: Option<String>,
}

async fn schedule_follow_up(ctx: Ctx<'_>, id: i64, what: &str, date: &str) -> Result<()> {
    let tz = ctx.tz();
    let date = timeutil::parse_date(date)?;
    let ts = timeutil::to_ts(date, Time::constant(10, 0, 0, 0), &tz);
    reminders::upsert(
        ctx.app,
        ctx.user.id,
        reminders::Subject {
            kind: reminders::kind::WAITING,
            container: None,
            item: &format!("waiting:{id}"),
            title: what,
            subject_ts: ts,
            offset_min: 0,
            fire_at: ts,
            persistent: false,
            alarm: false,
        },
    )
    .await
}

pub async fn add_waiting(ctx: Ctx<'_>, new: NewWaiting) -> Result<Done> {
    let follow_up = match new.follow_up.as_deref() {
        Some(d) => timeutil::parse_date(d)?,
        None => timeutil::add_days(ctx.today(), 3),
    }
    .to_string();
    let id = sqlx::query("INSERT INTO waiting (user_id, what, who, follow_up) VALUES (?, ?, ?, ?)")
        .bind(ctx.user.id)
        .bind(new.what.trim())
        .bind(new.who.unwrap_or_default())
        .bind(&follow_up)
        .execute(&ctx.app.db)
        .await?
        .last_insert_rowid();
    schedule_follow_up(ctx, id, new.what.trim(), &follow_up).await?;
    let summary = tf(ctx.lang(), Msg::WaitingAdded, &[("title", new.what.trim())]);
    journal::record_row(ctx, &summary, "waiting", id, None).await?;
    Ok(Done::new(summary).with(serde_json::json!({ "id": id, "follow_up": follow_up })))
}

pub async fn waiting(ctx: Ctx<'_>) -> Result<Vec<Waiting>> {
    Ok(sqlx::query_as(
        "SELECT id, what, who, follow_up FROM waiting WHERE user_id = ? AND status = 'open' ORDER BY follow_up, id",
    )
    .bind(ctx.user.id)
    .fetch_all(&ctx.app.db)
    .await?)
}

pub async fn update_waiting(ctx: Ctx<'_>, c: WaitingChanges) -> Result<Done> {
    let what = row_title(ctx, "waiting", "what", c.id).await?;
    let before = journal::snapshot(ctx, "waiting", c.id).await?;
    let item = format!("waiting:{}", c.id);
    if c.resolved {
        sqlx::query("UPDATE waiting SET status = 'done' WHERE id = ? AND user_id = ?")
            .bind(c.id)
            .bind(ctx.user.id)
            .execute(&ctx.app.db)
            .await?;
        reminders::cancel_subject(ctx.app, ctx.user.id, &item).await?;
    } else {
        let follow_up = match c.follow_up.as_deref() {
            Some(d) => timeutil::parse_date(d)?,
            None => timeutil::add_days(ctx.today(), 3),
        }
        .to_string();
        sqlx::query("UPDATE waiting SET follow_up = ?, status = 'open' WHERE id = ? AND user_id = ?")
            .bind(&follow_up)
            .bind(c.id)
            .bind(ctx.user.id)
            .execute(&ctx.app.db)
            .await?;
        reminders::cancel_subject(ctx.app, ctx.user.id, &item).await?;
        schedule_follow_up(ctx, c.id, &what, &follow_up).await?;
    }
    let msg = if c.resolved {
        Msg::WaitingResolved
    } else {
        Msg::WaitingAdded
    };
    let summary = tf(ctx.lang(), msg, &[("title", &what)]);
    journal::record_row(ctx, &summary, "waiting", c.id, before).await?;
    Ok(Done::new(summary))
}

// ---- Routines: tasks that come back ----

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Routine {
    pub id: i64,
    pub title: String,
    pub calendar: String,
    pub mode: String,
    pub every: i64,
    pub unit: String,
    pub anchor: String,
    pub next_due: String,
    pub last_done: Option<String>,
    #[serde(skip)]
    pub tasklist_id: Option<String>,
    #[serde(skip)]
    pub task_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NewRoutine {
    pub title: String,
    pub calendar: String,
    /// "fixed" follows the calendar (every Tuesday, the 5th of each month); "after_done" counts from the last time it was done
    pub mode: String,
    pub every: u32,
    /// day, week, month or year
    pub unit: String,
    /// First due date, YYYY-MM-DD
    pub first_due: String,
}

const ROUTINE_COLUMNS: &str =
    "id, title, calendar, mode, every, unit, anchor, next_due, last_done, tasklist_id, task_id";

pub async fn routines(ctx: Ctx<'_>) -> Result<Vec<Routine>> {
    Ok(sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {ROUTINE_COLUMNS} FROM routines WHERE user_id = ? AND active = 1 ORDER BY next_due, id"
    )))
    .bind(ctx.user.id)
    .fetch_all(&ctx.app.db)
    .await?)
}

/// Creates the task for the routine's next occurrence and links the two.
async fn spawn_task(ctx: Ctx<'_>, routine_id: i64, title: &str, calendar: &str, due: &str) -> Result<()> {
    let done = tasks::create(
        ctx,
        tasks::NewTask {
            title: title.into(),
            calendar: calendar.into(),
            due_date: Some(due.into()),
            ..Default::default()
        },
    )
    .await?;
    let (list, task) = (done.data["list_id"].as_str(), done.data["task_id"].as_str());
    if let Some(task) = task
        && let Some(mut m) = meta::get(ctx.app, ctx.user.id, meta::TASK, task).await?
    {
        m.routine_id = Some(routine_id);
        meta::put(ctx.app, ctx.user.id, meta::TASK, &m).await?;
    }
    sqlx::query("UPDATE routines SET tasklist_id = ?, task_id = ? WHERE id = ? AND user_id = ?")
        .bind(list)
        .bind(task)
        .bind(routine_id)
        .bind(ctx.user.id)
        .execute(&ctx.app.db)
        .await?;
    Ok(())
}

pub async fn add_routine(ctx: Ctx<'_>, new: NewRoutine) -> Result<Done> {
    if !["fixed", "after_done"].contains(&new.mode.as_str()) {
        bail!("mode must be fixed or after_done");
    }
    let due = timeutil::parse_date(&new.first_due)?;
    // Validates the unit before anything is written.
    timeutil::step(due, 1, &new.unit)?;
    if new.every < 1 {
        bail!("every must be at least 1");
    }
    let target = calendars::find(ctx.app, ctx.user, &new.calendar).await?;
    let id = sqlx::query(
        "INSERT INTO routines (user_id, title, calendar, mode, every, unit, anchor, next_due)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.user.id)
    .bind(new.title.trim())
    .bind(&target.name)
    .bind(&new.mode)
    .bind(new.every)
    .bind(&new.unit)
    .bind(due.to_string())
    .bind(due.to_string())
    .execute(&ctx.app.db)
    .await?
    .last_insert_rowid();
    spawn_task(ctx, id, new.title.trim(), &target.name, &due.to_string()).await?;
    let summary = tf(ctx.lang(), Msg::RoutineAdded, &[("title", new.title.trim())]);
    journal::record_row(ctx, &summary, "routines", id, None).await?;
    Ok(Done::new(summary).with(serde_json::json!({ "id": id })))
}

/// Called when a task is completed: if it belongs to a routine, schedules the next one.
pub async fn advance_routine(ctx: Ctx<'_>, task_id: &str) -> Result<()> {
    let routine: Option<Routine> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {ROUTINE_COLUMNS} FROM routines WHERE user_id = ? AND task_id = ? AND active = 1"
    )))
    .bind(ctx.user.id)
    .bind(task_id)
    .fetch_optional(&ctx.app.db)
    .await?;
    let Some(r) = routine else { return Ok(()) };
    let today = ctx.today();
    let next = if r.mode == "after_done" {
        timeutil::step(today, r.every, &r.unit)?
    } else {
        let due = timeutil::parse_date(&r.next_due)?;
        timeutil::next_occurrence(timeutil::parse_date(&r.anchor)?, r.every, &r.unit, today.max(due))?
    };
    let before = journal::snapshot(ctx, "routines", r.id).await?;
    sqlx::query("UPDATE routines SET next_due = ?, last_done = ?, task_id = NULL WHERE id = ? AND user_id = ?")
        .bind(next.to_string())
        .bind(today.to_string())
        .bind(r.id)
        .bind(ctx.user.id)
        .execute(&ctx.app.db)
        .await?;
    // If its calendar is gone, the routine carries on in the main one.
    let target = match calendars::find(ctx.app, ctx.user, &r.calendar).await {
        Ok(found) => found.name,
        Err(_) => "main".into(),
    };
    spawn_task(ctx, r.id, &r.title, &target, &next.to_string()).await?;
    let summary = format!("{} → {}", r.title, i18n::date(ctx.lang(), next, today));
    let after = journal::snapshot(ctx, "routines", r.id).await?;
    journal::record(
        ctx,
        &summary,
        Undo::Row {
            table: "routines".into(),
            id: r.id,
            before,
            after,
        },
    )
    .await
}

pub async fn stop_routine(ctx: Ctx<'_>, id: i64) -> Result<Done> {
    let title = row_title(ctx, "routines", "title", id).await?;
    let before = journal::snapshot(ctx, "routines", id).await?;
    sqlx::query("UPDATE routines SET active = 0 WHERE id = ? AND user_id = ?")
        .bind(id)
        .bind(ctx.user.id)
        .execute(&ctx.app.db)
        .await?;
    let summary = tf(ctx.lang(), Msg::RoutineStopped, &[("title", &title)]);
    journal::record_row(ctx, &summary, "routines", id, before).await?;
    Ok(Done::new(summary))
}

// ---- Notes ----

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Note {
    pub id: i64,
    pub title: String,
    pub body: String,
    #[serde(serialize_with = "attachments::names")]
    pub files: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SaveNote {
    /// Give the id to rewrite an existing note
    pub id: Option<i64>,
    pub title: String,
    pub body: String,
    /// Files to keep with the note, by the paths listed under "Attached files"
    pub attach: Option<Vec<String>>,
}

pub async fn save_note(ctx: Ctx<'_>, note: SaveNote) -> Result<Done> {
    let mut added = Vec::new();
    for path in note.attach.iter().flatten() {
        added.push(attachments::keep(ctx, path).await?);
    }
    let (id, before) = match note.id {
        Some(id) => {
            row_title(ctx, "notes", "title", id).await?;
            let before = journal::snapshot(ctx, "notes", id).await?;
            sqlx::query("UPDATE notes SET title = ?, body = ?, updated_at = ? WHERE id = ? AND user_id = ?")
                .bind(&note.title)
                .bind(&note.body)
                .bind(ctx.now())
                .bind(id)
                .bind(ctx.user.id)
                .execute(&ctx.app.db)
                .await?;
            (id, before)
        }
        None => {
            let id = sqlx::query("INSERT INTO notes (user_id, title, body, updated_at) VALUES (?, ?, ?, ?)")
                .bind(ctx.user.id)
                .bind(&note.title)
                .bind(&note.body)
                .bind(ctx.now())
                .execute(&ctx.app.db)
                .await?
                .last_insert_rowid();
            (id, None)
        }
    };
    if !added.is_empty() {
        let (current,): (String,) = sqlx::query_as("SELECT files FROM notes WHERE id = ?")
            .bind(id)
            .fetch_one(&ctx.app.db)
            .await?;
        let mut files = attachments::parse(&current);
        files.extend(added);
        sqlx::query("UPDATE notes SET files = ? WHERE id = ?")
            .bind(serde_json::to_string(&files)?)
            .bind(id)
            .execute(&ctx.app.db)
            .await?;
    }
    let summary = tf(ctx.lang(), Msg::NoteSaved, &[("title", &note.title)]);
    journal::record_row(ctx, &summary, "notes", id, before).await?;
    Ok(Done::new(summary).with(serde_json::json!({ "id": id })))
}

/// Full-text search; all words first, then any. An empty query lists the newest notes.
pub async fn notes(ctx: Ctx<'_>, query: &str) -> Result<Vec<Note>> {
    let words: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}\"*"))
        .collect();
    if words.is_empty() {
        return Ok(sqlx::query_as(
            "SELECT id, title, body, files FROM notes WHERE user_id = ? ORDER BY updated_at DESC, id DESC LIMIT 20",
        )
        .bind(ctx.user.id)
        .fetch_all(&ctx.app.db)
        .await?);
    }
    for joiner in [" ", " OR "] {
        let found: Vec<Note> = sqlx::query_as(
            "SELECT n.id, n.title, n.body, n.files FROM notes_fts f JOIN notes n ON n.id = f.rowid
             WHERE notes_fts MATCH ? AND n.user_id = ? ORDER BY rank LIMIT 20",
        )
        .bind(words.join(joiner))
        .bind(ctx.user.id)
        .fetch_all(&ctx.app.db)
        .await?;
        if !found.is_empty() {
            return Ok(found);
        }
    }
    Ok(Vec::new())
}

pub async fn delete_note(ctx: Ctx<'_>, id: i64) -> Result<Done> {
    propose_delete(ctx, "notes", "title", id, Msg::ConfirmDeleteNote).await
}

// ---- People ----

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Person {
    pub id: i64,
    pub name: String,
    pub relation: String,
    pub details: String,
    pub birthday: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SavePerson {
    pub name: String,
    /// friend, coworker, family, doctor…
    pub relation: Option<String>,
    /// Replaces the stored details, so include what should be kept
    pub details: Option<String>,
    /// MM-DD or YYYY-MM-DD
    pub birthday: Option<String>,
}

fn birthday(raw: &str) -> Result<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(String::new());
    }
    // A leap year, so that 02-29 is accepted.
    let full = if raw.len() == 5 {
        format!("2000-{raw}")
    } else {
        raw.to_string()
    };
    timeutil::parse_date(&full)?;
    Ok(raw.to_string())
}

pub async fn save_person(ctx: Ctx<'_>, p: SavePerson) -> Result<Done> {
    let name = p.name.trim();
    if name.is_empty() {
        bail!("a name is needed");
    }
    let existing: Option<Person> =
        sqlx::query_as("SELECT id, name, relation, details, birthday FROM people WHERE user_id = ? AND name = ?")
            .bind(ctx.user.id)
            .bind(name)
            .fetch_optional(&ctx.app.db)
            .await?;
    let day = p.birthday.as_deref().map(birthday).transpose()?;
    let (id, before) = match existing {
        Some(old) => {
            let before = journal::snapshot(ctx, "people", old.id).await?;
            sqlx::query("UPDATE people SET relation = ?, details = ?, birthday = ? WHERE id = ? AND user_id = ?")
                .bind(p.relation.unwrap_or(old.relation))
                .bind(p.details.unwrap_or(old.details))
                .bind(day.unwrap_or(old.birthday))
                .bind(old.id)
                .bind(ctx.user.id)
                .execute(&ctx.app.db)
                .await?;
            (old.id, before)
        }
        None => {
            let id = sqlx::query(
                "INSERT INTO people (user_id, name, relation, details, birthday) VALUES (?, ?, ?, ?, ?)",
            )
            .bind(ctx.user.id)
            .bind(name)
            .bind(p.relation.unwrap_or_default())
            .bind(p.details.unwrap_or_default())
            .bind(day.unwrap_or_default())
            .execute(&ctx.app.db)
            .await?
            .last_insert_rowid();
            (id, None)
        }
    };
    let summary = tf(ctx.lang(), Msg::PersonSaved, &[("title", name)]);
    journal::record_row(ctx, &summary, "people", id, before).await?;
    Ok(Done::new(summary).with(serde_json::json!({ "id": id })))
}

/// Everyone, or those matching in name, relation or details.
pub async fn people(ctx: Ctx<'_>, query: &str) -> Result<Vec<Person>> {
    let like = format!("%{}%", query.trim().replace(['%', '_'], ""));
    Ok(sqlx::query_as(
        "SELECT id, name, relation, details, birthday FROM people
         WHERE user_id = ? AND (name LIKE ?2 OR relation LIKE ?2 OR details LIKE ?2) ORDER BY name LIMIT 100",
    )
    .bind(ctx.user.id)
    .bind(like)
    .fetch_all(&ctx.app.db)
    .await?)
}

pub async fn delete_person(ctx: Ctx<'_>, id: i64) -> Result<Done> {
    propose_delete(ctx, "people", "name", id, Msg::ConfirmDeletePerson).await
}

// ---- Lists ----

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ListItem {
    pub id: i64,
    pub list: String,
    pub text: String,
    pub done: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AddToList {
    /// e.g. "shopping", "movies"
    pub list: String,
    pub items: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListItemChange {
    pub item_ids: Vec<i64>,
    /// check, uncheck or remove
    pub action: String,
}

pub async fn add_to_list(ctx: Ctx<'_>, add: AddToList) -> Result<Done> {
    let list = add.list.trim();
    if list.is_empty() || add.items.is_empty() {
        bail!("give a list name and at least one item");
    }
    let summary = tf(ctx.lang(), Msg::ListChanged, &[("title", list)]);
    let mut ids = Vec::new();
    for text in add.items.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        let id = sqlx::query("INSERT INTO list_items (user_id, list, text) VALUES (?, ?, ?)")
            .bind(ctx.user.id)
            .bind(list)
            .bind(text)
            .execute(&ctx.app.db)
            .await?
            .last_insert_rowid();
        journal::record_row(ctx, &format!("{summary}: + {text}"), "list_items", id, None).await?;
        ids.push(id);
    }
    Ok(Done::new(summary).with(serde_json::json!({ "item_ids": ids })))
}

pub async fn change_list_items(ctx: Ctx<'_>, change: ListItemChange) -> Result<Done> {
    let mut summary = String::new();
    for id in change.item_ids {
        let text = row_title(ctx, "list_items", "text", id).await?;
        let list = row_title(ctx, "list_items", "list", id).await?;
        let before = journal::snapshot(ctx, "list_items", id).await?;
        let (sql, mark) = match change.action.as_str() {
            "check" => ("UPDATE list_items SET done = 1 WHERE id = ? AND user_id = ?", "✓"),
            "uncheck" => ("UPDATE list_items SET done = 0 WHERE id = ? AND user_id = ?", "○"),
            "remove" => ("DELETE FROM list_items WHERE id = ? AND user_id = ?", "−"),
            _ => bail!("action must be check, uncheck or remove"),
        };
        sqlx::query(sql).bind(id).bind(ctx.user.id).execute(&ctx.app.db).await?;
        summary = tf(ctx.lang(), Msg::ListChanged, &[("title", &list)]);
        journal::record_row(ctx, &format!("{summary}: {mark} {text}"), "list_items", id, before).await?;
    }
    Ok(Done::new(summary))
}

/// All items, or those of one list.
pub async fn list_items(ctx: Ctx<'_>, list: Option<&str>) -> Result<Vec<ListItem>> {
    Ok(sqlx::query_as(
        "SELECT id, list, text, done FROM list_items WHERE user_id = ? AND (?2 IS NULL OR list = ?2)
         ORDER BY list, done, id",
    )
    .bind(ctx.user.id)
    .bind(list)
    .fetch_all(&ctx.app.db)
    .await?)
}

// ---- Preferences and habits ----

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Preference {
    pub id: i64,
    pub text: String,
}

pub async fn add_preference(ctx: Ctx<'_>, text: &str) -> Result<Done> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > 300 {
        bail!("a preference is a short sentence");
    }
    let id = sqlx::query("INSERT INTO preferences (user_id, text) VALUES (?, ?)")
        .bind(ctx.user.id)
        .bind(text)
        .execute(&ctx.app.db)
        .await?
        .last_insert_rowid();
    let summary = tf(ctx.lang(), Msg::PreferenceSaved, &[("title", text)]);
    journal::record_row(ctx, &summary, "preferences", id, None).await?;
    Ok(Done::new(summary).with(serde_json::json!({ "id": id })))
}

pub async fn preferences(ctx: Ctx<'_>) -> Result<Vec<Preference>> {
    Ok(
        sqlx::query_as("SELECT id, text FROM preferences WHERE user_id = ? ORDER BY id LIMIT 100")
            .bind(ctx.user.id)
            .fetch_all(&ctx.app.db)
            .await?,
    )
}

pub async fn delete_preference(ctx: Ctx<'_>, id: i64) -> Result<Done> {
    propose_delete(ctx, "preferences", "text", id, Msg::ConfirmDeletePreference).await
}

// ---- Export ----

/// Everything that exists only in the bot, as Markdown.
pub async fn export(ctx: Ctx<'_>) -> Result<String> {
    let mut out = String::from("# taskobot export\n");
    out.push_str("\n## Notes\n");
    let all_notes: Vec<Note> =
        sqlx::query_as("SELECT id, title, body, files FROM notes WHERE user_id = ? ORDER BY id")
            .bind(ctx.user.id)
            .fetch_all(&ctx.app.db)
            .await?;
    for n in all_notes {
        out.push_str(&format!("\n### {}\n\n{}\n", n.title, n.body));
        for file in attachments::parse(&n.files) {
            out.push_str(&format!("\n- Attached file: {}\n", file.name));
        }
    }
    out.push_str("\n## People\n\n");
    for p in people(ctx, "").await? {
        let facts: Vec<_> = [p.relation, p.birthday, p.details]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        out.push_str(&format!("- **{}** — {}\n", p.name, facts.join("; ")));
    }
    out.push_str("\n## Lists\n");
    let mut current = String::new();
    for item in list_items(ctx, None).await? {
        if item.list.to_lowercase() != current {
            current = item.list.to_lowercase();
            out.push_str(&format!("\n### {}\n\n", item.list));
        }
        out.push_str(&format!("- [{}] {}\n", if item.done { "x" } else { " " }, item.text));
    }
    out.push_str("\n## Preferences\n\n");
    for p in preferences(ctx).await? {
        out.push_str(&format!("- {}\n", p.text));
    }
    out.push_str("\n## Without a date yet\n\n");
    for s in someday(ctx).await? {
        out.push_str(&format!(
            "- {} ({}: {} to {}) {}\n",
            s.title, s.window_label, s.window_start, s.window_end, s.notes
        ));
    }
    out.push_str("\n## Waiting for\n\n");
    for w in waiting(ctx).await? {
        out.push_str(&format!("- {} {} (follow up {})\n", w.what, w.who, w.follow_up));
    }
    out.push_str("\n## Routines\n\n");
    for r in routines(ctx).await? {
        out.push_str(&format!(
            "- {}: every {} {} ({}), next {}\n",
            r.title, r.every, r.unit, r.mode, r.next_due
        ));
    }
    Ok(out)
}
