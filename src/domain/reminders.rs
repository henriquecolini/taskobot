//! Reminder rows. The scheduler sends them; this module keeps them in step with their subjects.

use anyhow::{Result, bail};
use jiff::civil::Time;
use serde::Serialize;

use super::{Ctx, Done, alarms, journal, meta};
use crate::{
    App,
    google::calendar::{Event, When},
    i18n::{self, Msg, tf},
    timeutil,
};

#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct Reminder {
    pub id: i64,
    #[serde(skip)]
    pub user_id: i64,
    pub kind: String,
    #[serde(skip)]
    pub container_id: Option<String>,
    #[serde(skip)]
    pub item_id: Option<String>,
    pub title: String,
    #[serde(skip)]
    pub subject_ts: Option<i64>,
    #[serde(skip)]
    pub offset_min: Option<i64>,
    pub fire_at: i64,
    pub persistent: bool,
    #[serde(skip)]
    pub attempts: i64,
    #[serde(skip)]
    pub status: String,
    /// Rings the phone when first delivered.
    pub alarm: bool,
    #[serde(skip)]
    pub receipt: Option<String>,
}

pub mod kind {
    pub const EVENT: &str = "event";
    pub const TASK: &str = "task";
    pub const CUSTOM: &str = "custom";
    pub const WAITING: &str = "waiting";
    pub const TENTATIVE: &str = "tentative";
    pub const CHECKIN: &str = "checkin";
}

/// A reminder tied to a subject. There is at most one per `(kind, item, offset)`.
pub struct Subject<'a> {
    pub kind: &'a str,
    pub container: Option<&'a str>,
    pub item: &'a str,
    pub title: &'a str,
    pub subject_ts: i64,
    pub offset_min: i64,
    pub fire_at: i64,
    pub persistent: bool,
    pub alarm: bool,
}

/// Inserts the reminder, or moves it when its subject moved. A past time is never scheduled, and
/// one already sent or dismissed comes back only if the subject moved.
pub async fn upsert(app: &App, user_id: i64, s: Subject<'_>) -> Result<()> {
    let existing: Option<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT id, subject_ts FROM reminders WHERE user_id = ? AND kind = ? AND item_id = ? AND offset_min = ?",
    )
    .bind(user_id)
    .bind(s.kind)
    .bind(s.item)
    .bind(s.offset_min)
    .fetch_optional(&app.db)
    .await?;
    let future = s.fire_at > app.now();
    match existing {
        None if future => {
            sqlx::query(
                "INSERT OR IGNORE INTO reminders
                 (user_id, kind, container_id, item_id, title, subject_ts, offset_min, fire_at, persistent, alarm)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(user_id)
            .bind(s.kind)
            .bind(s.container)
            .bind(s.item)
            .bind(s.title)
            .bind(s.subject_ts)
            .bind(s.offset_min)
            .bind(s.fire_at)
            .bind(s.persistent)
            .bind(s.alarm)
            .execute(&app.db)
            .await?;
        }
        Some((id, old)) if old != Some(s.subject_ts) => {
            sqlx::query(
                "UPDATE reminders SET title = ?, container_id = ?, subject_ts = ?, fire_at = ?, persistent = ?,
                 alarm = ?, receipt = NULL, attempts = 0, status = ? WHERE id = ?",
            )
            .bind(s.title)
            .bind(s.container)
            .bind(s.subject_ts)
            .bind(s.fire_at)
            .bind(s.persistent)
            .bind(s.alarm)
            .bind(if future { "pending" } else { "cancelled" })
            .bind(id)
            .execute(&app.db)
            .await?;
        }
        Some((id, _)) => {
            sqlx::query("UPDATE reminders SET title = ?, container_id = ?, alarm = ? WHERE id = ?")
                .bind(s.title)
                .bind(s.container)
                .bind(s.alarm)
                .bind(id)
                .execute(&app.db)
                .await?;
        }
        None => {}
    }
    Ok(())
}

pub async fn cancel_subject(app: &App, user_id: i64, item_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM reminders WHERE user_id = ? AND item_id = ?")
        .bind(user_id)
        .bind(item_id)
        .execute(&app.db)
        .await?;
    Ok(())
}

/// Schedules what an upcoming event instance asks for, from its own or its series' settings.
pub async fn for_event(ctx: Ctx<'_>, event: &Event) -> Result<()> {
    let user = ctx.user.id;
    let own = meta::get(ctx.app, user, meta::EVENT, &event.id).await?;
    let settings = match (own, &event.series) {
        (Some(m), _) => m,
        (None, Some(series)) => match meta::get(ctx.app, user, meta::EVENT, series).await? {
            Some(m) => m,
            None => return Ok(()),
        },
        (None, None) => return Ok(()),
    };
    let tz = ctx.tz();
    let (start, base) = match event.start {
        When::At(ts) => (ts, ts),
        // All-day events are announced in the morning.
        When::Day(d) => (event.start.ts(&tz), timeutil::to_ts(d, Time::constant(9, 0, 0, 0), &tz)),
    };
    let common = |kind, offset_min, fire_at| Subject {
        kind,
        container: Some(&event.calendar_id),
        item: &event.id,
        title: &event.title,
        subject_ts: start,
        offset_min,
        fire_at,
        persistent: settings.persistent,
        alarm: false,
    };
    let ringing = settings.alarms();
    let mut offsets = settings.offsets();
    offsets.extend(ringing.iter().copied());
    offsets.sort_unstable();
    offsets.dedup();
    for offset in offsets {
        let reminder = Subject {
            alarm: ringing.contains(&offset),
            ..common(kind::EVENT, offset, base - offset * 60)
        };
        upsert(ctx.app, user, reminder).await?;
    }
    if event.tentative {
        // Ask two days ahead; failing that, soon, as long as there is still time to matter.
        let day = timeutil::local(start - 2 * 86400, &tz).date();
        let mut ask = timeutil::to_ts(day, Time::constant(10, 0, 0, 0), &tz);
        if ask <= ctx.now() {
            ask = ctx.now() + 3600;
        }
        if ask < start {
            upsert(ctx.app, user, common(kind::TENTATIVE, 0, ask)).await?;
        }
    } else {
        sqlx::query("DELETE FROM reminders WHERE user_id = ? AND item_id = ? AND kind = 'tentative'")
            .bind(user)
            .bind(&event.id)
            .execute(&ctx.app.db)
            .await?;
    }
    if settings.checkin && !event.tentative {
        let end = event.end.ts(&tz);
        upsert(ctx.app, user, common(kind::CHECKIN, 0, end + 2 * 3600)).await?;
    }
    Ok(())
}

pub async fn add_custom(ctx: Ctx<'_>, title: &str, at: &str, persistent: bool, alarm: bool) -> Result<Done> {
    if alarm {
        alarms::require(ctx).await?;
    }
    let fire_at = timeutil::parse_when(at, &ctx.tz())?;
    if fire_at <= ctx.now() {
        bail!("that time is in the past");
    }
    let result = sqlx::query(
        "INSERT INTO reminders (user_id, kind, title, fire_at, persistent, alarm)
         VALUES (?, 'custom', ?, ?, ?, ?)",
    )
    .bind(ctx.user.id)
    .bind(title)
    .bind(fire_at)
    .bind(persistent)
    .bind(alarm)
    .execute(&ctx.app.db)
    .await?;
    let summary = tf(
        ctx.lang(),
        if alarm { Msg::AlarmAdded } else { Msg::ReminderAdded },
        &[("title", title), ("when", &describe(ctx, fire_at))],
    );
    journal::record_row(ctx, &summary, "reminders", result.last_insert_rowid(), None).await?;
    Ok(Done::new(summary))
}

fn describe(ctx: Ctx<'_>, ts: i64) -> String {
    let z = timeutil::local(ts, &ctx.tz());
    format!(
        "{} {}",
        i18n::date(ctx.lang(), z.date(), ctx.today()),
        timeutil::hhmm(z.time())
    )
}

pub async fn upcoming(app: &App, user_id: i64, limit: i64) -> Result<Vec<Reminder>> {
    Ok(sqlx::query_as(
        "SELECT * FROM reminders WHERE user_id = ? AND status = 'pending' AND kind IN ('event', 'task', 'custom')
         ORDER BY fire_at LIMIT ?",
    )
    .bind(user_id)
    .bind(limit)
    .fetch_all(&app.db)
    .await?)
}

pub async fn get(app: &App, user_id: i64, id: i64) -> Result<Option<Reminder>> {
    Ok(sqlx::query_as("SELECT * FROM reminders WHERE id = ? AND user_id = ?")
        .bind(id)
        .bind(user_id)
        .fetch_optional(&app.db)
        .await?)
}

pub async fn set_status(app: &App, user_id: i64, id: i64, status: &str) -> Result<()> {
    sqlx::query("UPDATE reminders SET status = ? WHERE id = ? AND user_id = ?")
        .bind(status)
        .bind(id)
        .bind(user_id)
        .execute(&app.db)
        .await?;
    Ok(())
}

pub async fn cancel(ctx: Ctx<'_>, id: i64) -> Result<Done> {
    let Some(reminder) = get(ctx.app, ctx.user.id, id).await? else {
        bail!("no reminder with id {id}")
    };
    let before = journal::snapshot(ctx, "reminders", id).await?;
    set_status(ctx.app, ctx.user.id, id, "cancelled").await?;
    silence(ctx.app, &reminder).await?;
    let summary = tf(ctx.lang(), Msg::ReminderCancelled, &[("title", &reminder.title)]);
    journal::record_row(ctx, &summary, "reminders", id, before).await?;
    Ok(Done::new(summary))
}

/// Stops the reminder's alarm if it is ringing.
pub async fn silence(app: &App, reminder: &Reminder) -> Result<()> {
    let Some(receipt) = &reminder.receipt else {
        return Ok(());
    };
    alarms::silence(app, receipt).await;
    sqlx::query("UPDATE reminders SET receipt = NULL WHERE id = ?")
        .bind(reminder.id)
        .execute(&app.db)
        .await?;
    Ok(())
}

/// Snoozing keeps task reminders attached to their task; anything else becomes a one-off.
pub async fn snooze(app: &App, reminder: &Reminder, until: i64) -> Result<()> {
    if matches!(
        reminder.kind.as_str(),
        kind::TASK | kind::CUSTOM | kind::WAITING | kind::TENTATIVE
    ) {
        sqlx::query(
            "UPDATE reminders SET fire_at = ?, status = 'pending', attempts = 0, receipt = NULL WHERE id = ?",
        )
        .bind(until)
        .bind(reminder.id)
        .execute(&app.db)
        .await?;
    } else {
        sqlx::query(
            "INSERT INTO reminders (user_id, kind, title, fire_at, persistent, alarm)
             VALUES (?, 'custom', ?, ?, ?, ?)",
        )
        .bind(reminder.user_id)
        .bind(&reminder.title)
        .bind(until)
        .bind(reminder.persistent)
        .bind(reminder.alarm)
        .execute(&app.db)
        .await?;
    }
    Ok(())
}
