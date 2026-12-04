use anyhow::{Result, bail};
use jiff::civil::{Date, Time};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Ctx, Done, calendars, journal, journal::Undo, local, meta, pending, reminders};
use crate::{
    google::tasks::{Task, due_json},
    i18n::{Msg, tf},
    timeutil,
};

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct NewTask {
    pub title: String,
    /// Name of one of the user's calendars
    pub calendar: String,
    /// YYYY-MM-DD
    pub due_date: Option<String>,
    /// HH:MM, only with due_date
    pub due_time: Option<String>,
    pub notes: Option<String>,
    /// Remind on the due date (default true)
    pub remind: Option<bool>,
    /// The user said not to let them forget
    #[serde(default)]
    pub persistent: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct TaskChanges {
    pub list_id: String,
    pub task_id: String,
    pub title: Option<String>,
    /// YYYY-MM-DD, or "" to remove the date
    pub due_date: Option<String>,
    /// HH:MM, or "" to remove the time
    pub due_time: Option<String>,
    pub notes: Option<String>,
    pub done: Option<bool>,
    pub persistent: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct TaskView {
    #[serde(flatten)]
    pub task: Task,
    /// Calendar, or the name of a list the bot didn't create.
    pub list: String,
    pub due_time: Option<String>,
    pub overdue: bool,
}

fn parse_due(date: Option<&str>) -> Result<Option<Date>> {
    date.filter(|d| !d.trim().is_empty())
        .map(timeutil::parse_date)
        .transpose()
}

/// Keeps the task's reminder in step with the task.
pub async fn refresh_reminder(ctx: Ctx<'_>, task: &Task) -> Result<()> {
    let user = ctx.user.id;
    let m = meta::get(ctx.app, user, meta::TASK, &task.id).await?;
    let Some(m) = m else { return Ok(()) };
    if task.done {
        sqlx::query(
            "UPDATE reminders SET status = 'done' WHERE user_id = ? AND item_id = ? AND status != 'cancelled'",
        )
        .bind(user)
        .bind(&task.id)
        .execute(&ctx.app.db)
        .await?;
        return Ok(());
    }
    // `offsets` holds [] for tasks the user asked not to be reminded about.
    let Some(due) = task.due.filter(|_| !m.offsets().is_empty()) else {
        return reminders::cancel_subject(ctx.app, user, &task.id).await;
    };
    let tz = ctx.tz();
    let at = |h, min| timeutil::to_ts(due, Time::constant(h, min, 0, 0), &tz);
    let (subject_ts, fire_at) = match m.due_time.as_deref().and_then(|t| timeutil::parse_time(t).ok()) {
        Some(time) => {
            let ts = timeutil::to_ts(due, time, &tz);
            let early = ts - 3600;
            (ts, if early > ctx.now() { early } else { ts })
        }
        // In the morning; if that has passed, that evening.
        None => (at(0, 0), if at(9, 0) > ctx.now() { at(9, 0) } else { at(18, 0) }),
    };
    reminders::upsert(
        ctx.app,
        user,
        reminders::Subject {
            kind: reminders::kind::TASK,
            container: Some(&task.list_id),
            item: &task.id,
            title: &task.title,
            subject_ts,
            offset_min: 0,
            fire_at,
            persistent: m.persistent,
            alarm: false,
        },
    )
    .await?;
    // A reopened task gets its reminder back.
    sqlx::query("UPDATE reminders SET status = 'pending' WHERE user_id = ? AND item_id = ? AND status = 'done' AND fire_at > ?")
        .bind(user)
        .bind(&task.id)
        .bind(ctx.now())
        .execute(&ctx.app.db)
        .await?;
    Ok(())
}

pub async fn create(ctx: Ctx<'_>, new: NewTask) -> Result<Done> {
    if new.title.trim().is_empty() {
        bail!("the task needs a title");
    }
    let target = calendars::find(ctx.app, ctx.user, &new.calendar).await?;
    let due = parse_due(new.due_date.as_deref())?;
    let due_time = new
        .due_time
        .as_deref()
        .filter(|t| !t.is_empty() && due.is_some())
        .map(|t| timeutil::parse_time(t).map(timeutil::hhmm))
        .transpose()?;
    let body = json!({ "title": new.title.trim(), "notes": new.notes, "due": due_json(due) });
    let list = calendars::tasklist(ctx, &target).await?;
    let task = ctx.google().insert_task(&list, &body).await?;
    meta::put(
        ctx.app,
        ctx.user.id,
        meta::TASK,
        &meta::Meta {
            container_id: list.clone(),
            item_id: task.id.clone(),
            due_time,
            offsets: if new.remind.unwrap_or(true) {
                "[0]".into()
            } else {
                "[]".into()
            },
            persistent: new.persistent,
            ..Default::default()
        },
    )
    .await?;
    let summary = tf(ctx.lang(), Msg::TaskAdded, &[("title", &task.title)]);
    let undo = Undo::TaskCreated {
        list: task.list_id.clone(),
        task: task.id.clone(),
        updated: task.updated.clone(),
    };
    journal::record(ctx, &summary, undo).await?;
    refresh_reminder(ctx, &task).await?;
    Ok(Done::new(summary).with(json!({ "list_id": task.list_id, "task_id": task.id, "calendar": target.name })))
}

pub async fn update(ctx: Ctx<'_>, changes: TaskChanges) -> Result<Done> {
    let google = ctx.google();
    let current = google.task(&changes.list_id, &changes.task_id).await?;
    let before = json!({
        "title": current.title,
        "notes": current.notes,
        "due": due_json(current.due),
        "status": if current.done { "completed" } else { "needsAction" },
        "completed": null,
    });
    let mut patch = json!({});
    if let Some(title) = &changes.title {
        patch["title"] = json!(title);
    }
    if let Some(notes) = &changes.notes {
        patch["notes"] = json!(notes);
    }
    if let Some(date) = &changes.due_date {
        patch["due"] = due_json(parse_due(Some(date))?);
    }
    if let Some(done) = changes.done {
        patch["status"] = json!(if done { "completed" } else { "needsAction" });
        if !done {
            patch["completed"] = json!(null);
        }
    }
    let mut m = meta::get(ctx.app, ctx.user.id, meta::TASK, &current.id)
        .await?
        .unwrap_or_else(|| meta::Meta {
            container_id: current.list_id.clone(),
            item_id: current.id.clone(),
            // A task the user dated through the bot gets a reminder.
            offsets: if changes.due_date.is_some() {
                "[0]".into()
            } else {
                "[]".into()
            },
            ..Default::default()
        });
    if let Some(time) = &changes.due_time {
        m.due_time = if time.is_empty() {
            None
        } else {
            Some(timeutil::hhmm(timeutil::parse_time(time)?))
        };
    }
    if let Some(persistent) = changes.persistent {
        m.persistent = persistent;
    }
    meta::put(ctx.app, ctx.user.id, meta::TASK, &m).await?;

    let patched = patch.as_object().is_some_and(|o| !o.is_empty());
    let task = if patched {
        google.patch_task(&current.list_id, &current.id, &patch).await?
    } else {
        current.clone()
    };
    if changes.due_time.is_some() || changes.persistent.is_some() {
        reminders::cancel_subject(ctx.app, ctx.user.id, &task.id).await?;
    }
    refresh_reminder(ctx, &task).await?;

    let completed = task.done && !current.done;
    let msg = if completed { Msg::TaskDone } else { Msg::TaskChanged };
    let summary = tf(ctx.lang(), msg, &[("title", &task.title)]);
    if patched {
        let undo = Undo::TaskChanged {
            list: task.list_id.clone(),
            task: task.id.clone(),
            before,
            updated: task.updated.clone(),
        };
        journal::record(ctx, &summary, undo).await?;
    }
    if completed {
        local::advance_routine(ctx, &task.id).await?;
    }
    Ok(Done::new(summary).with(json!({ "list_id": task.list_id, "task_id": task.id })))
}

pub async fn complete(ctx: Ctx<'_>, list_id: &str, task_id: &str) -> Result<Done> {
    update(
        ctx,
        TaskChanges {
            list_id: list_id.into(),
            task_id: task_id.into(),
            done: Some(true),
            ..Default::default()
        },
    )
    .await
}

pub async fn delete(ctx: Ctx<'_>, list_id: &str, task_id: &str) -> Result<Done> {
    let task = ctx.google().task(list_id, task_id).await?;
    let question = tf(ctx.lang(), Msg::ConfirmDeleteTask, &[("title", &task.title)]);
    let action = pending::Action::DeleteTask {
        list: list_id.into(),
        task: task_id.into(),
    };
    pending::propose(ctx, question, action).await
}

pub async fn apply_delete(ctx: Ctx<'_>, list_id: &str, task_id: &str) -> Result<Done> {
    let google = ctx.google();
    let task = google.task(list_id, task_id).await?;
    google.delete_task(list_id, task_id).await?;
    reminders::cancel_subject(ctx.app, ctx.user.id, task_id).await?;
    let summary = tf(ctx.lang(), Msg::TaskRemoved, &[("title", &task.title)]);
    let copy = json!({ "title": task.title, "notes": task.notes, "due": due_json(task.due) });
    journal::record(
        ctx,
        &summary,
        Undo::TaskDeleted {
            list: list_id.into(),
            copy,
        },
    )
    .await?;
    Ok(Done::new(summary))
}

/// Open tasks in every list, earliest due date first and undated last.
pub async fn open(ctx: Ctx<'_>) -> Result<Vec<TaskView>> {
    let google = ctx.google();
    let calendars = calendars::all(ctx.app, ctx.user).await?;
    let metas = meta::all(ctx.app, ctx.user.id, meta::TASK).await?;
    let today = ctx.today();
    let mut out = Vec::new();
    for (list_id, title) in google.tasklists().await? {
        let name = calendars
            .iter()
            .find(|c| c.tasklist_id.as_ref() == Some(&list_id))
            .map_or(title, |c| c.name.clone());
        for task in google.tasks(&list_id, false).await? {
            if task.done || task.title.trim().is_empty() {
                continue;
            }
            let due_time = metas
                .iter()
                .find(|m| m.item_id == task.id)
                .and_then(|m| m.due_time.clone());
            let overdue = task.due.is_some_and(|d| d < today);
            out.push(TaskView {
                task,
                list: name.clone(),
                due_time,
                overdue,
            });
        }
    }
    out.sort_by_key(|t| (t.task.due.is_none(), t.task.due, t.due_time.clone()));
    Ok(out)
}
