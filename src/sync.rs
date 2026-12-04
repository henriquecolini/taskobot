//! Polls Google so that changes made outside the bot keep reminders right and, when they matter,
//! are reported to the user.

use std::collections::{HashMap, HashSet};

use anyhow::Result;

use crate::{
    domain::{Ctx, calendars, events::describe, local, meta, reminders, tasks},
    google::{self, calendar::Event, calendar::When},
    i18n::{Msg, tf},
};

const HORIZON: i64 = 120 * 86400;
/// Changes further out than this are not worth interrupting anyone for.
const ALERT_WINDOW: i64 = 14 * 86400;

#[derive(sqlx::FromRow)]
struct Cached {
    calendar_id: String,
    event_id: String,
    title: String,
    start_ts: i64,
    end_ts: i64,
    all_day: bool,
}

async fn cache(ctx: Ctx<'_>, event: &Event) -> Result<()> {
    let tz = ctx.tz();
    sqlx::query(
        "INSERT OR REPLACE INTO events_cache (user_id, calendar_id, event_id, title, start_ts, end_ts, all_day)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.user.id)
    .bind(&event.calendar_id)
    .bind(&event.id)
    .bind(&event.title)
    .bind(event.start.ts(&tz))
    .bind(event.end.ts(&tz))
    .bind(matches!(event.start, When::Day(_)))
    .execute(&ctx.app.db)
    .await?;
    Ok(())
}

/// Drops pending reminders of events that are gone or no longer upcoming.
async fn forget(ctx: Ctx<'_>, event_id: &str) -> Result<()> {
    sqlx::query(
        "DELETE FROM reminders WHERE user_id = ? AND item_id = ? AND kind IN ('event', 'tentative', 'checkin')
         AND status = 'pending' AND subject_ts > ?",
    )
    .bind(ctx.user.id)
    .bind(event_id)
    .bind(ctx.now())
    .execute(&ctx.app.db)
    .await?;
    Ok(())
}

/// Records one of the bot's own writes, so that it is not reported back as an outside change.
pub async fn absorb(ctx: Ctx<'_>, calendar_id: &str, event_id: &str) -> Result<()> {
    let found = ctx
        .google()
        .events(calendar_id, ctx.now() - 86400, ctx.now() + HORIZON, None)
        .await?;
    let ours = |id: &str| id == event_id || id.strip_prefix(event_id).is_some_and(|rest| rest.starts_with('_'));
    let old: Vec<(String,)> =
        sqlx::query_as("SELECT event_id FROM events_cache WHERE user_id = ? AND calendar_id = ?")
            .bind(ctx.user.id)
            .bind(calendar_id)
            .fetch_all(&ctx.app.db)
            .await?;
    let current: HashSet<&str> = found.iter().map(|e| e.id.as_str()).collect();
    for (id,) in old.iter().filter(|(id,)| ours(id)) {
        sqlx::query("DELETE FROM events_cache WHERE user_id = ? AND calendar_id = ? AND event_id = ?")
            .bind(ctx.user.id)
            .bind(calendar_id)
            .bind(id)
            .execute(&ctx.app.db)
            .await?;
        if !current.contains(id.as_str()) {
            forget(ctx, id).await?;
        }
    }
    for event in found
        .iter()
        .filter(|e| ours(&e.id) || e.series.as_deref() == Some(event_id))
    {
        cache(ctx, event).await?;
        reminders::for_event(ctx, event).await?;
    }
    Ok(())
}

/// Compares every readable calendar with what was seen last time. Returns messages for the user.
pub async fn calendars(ctx: Ctx<'_>) -> Result<Vec<String>> {
    // Calendars renamed, added or deleted in Google show up here.
    calendars::refresh(ctx).await?;
    let google = ctx.google();
    let tz = ctx.tz();
    let now = ctx.now();
    let mut listed: HashMap<String, bool> = HashMap::new();
    let mut current: Vec<Event> = Vec::new();
    for calendar in calendars::readable(ctx.app, ctx.user).await? {
        let (synced,): (bool,) =
            sqlx::query_as("SELECT synced FROM calendars WHERE user_id = ? AND calendar_id = ?")
                .bind(ctx.user.id)
                .bind(&calendar.calendar_id)
                .fetch_one(&ctx.app.db)
                .await?;
        match google
            .events(&calendar.calendar_id, now - 86400, now + HORIZON, None)
            .await
        {
            Ok(events) => {
                current.extend(events);
                listed.insert(calendar.calendar_id, synced);
            }
            // A calendar that was deleted or unshared.
            Err(e) if google::is_not_found(&e) => {}
            Err(e) => return Err(e),
        }
    }
    let cached: Vec<Cached> = sqlx::query_as(
        "SELECT calendar_id, event_id, title, start_ts, end_ts, all_day FROM events_cache WHERE user_id = ?",
    )
    .bind(ctx.user.id)
    .fetch_all(&ctx.app.db)
    .await?;
    let before: HashMap<&str, &Cached> = cached.iter().map(|c| (c.event_id.as_str(), c)).collect();
    let after: HashSet<&str> = current.iter().map(|e| e.id.as_str()).collect();
    let soon = |ts: i64| ts > now && ts < now + ALERT_WINDOW;
    let lang = ctx.lang();
    let when = |ts: i64, all_day: bool| {
        let day = crate::timeutil::local(ts, &tz).date();
        describe(ctx, if all_day { When::Day(day) } else { When::At(ts) })
    };
    let mut alerts = Vec::new();
    let mut reported = HashSet::new();
    // A recurring event that moved or disappeared is mentioned once, not once per occurrence.
    let mut series_told: HashSet<&str> = HashSet::new();

    for e in &current {
        let start = e.start.ts(&tz);
        let all_day = matches!(e.start, When::Day(_));
        // Nothing is "new" or "moved" in a calendar seen for the first time.
        if listed.get(&e.calendar_id) != Some(&true) || !reported.insert(e.id.as_str()) {
            continue;
        }
        if e.series.as_deref().is_some_and(|s| series_told.contains(s)) {
            continue;
        }
        let told = alerts.len();
        let changed = match before.get(e.id.as_str()) {
            Some(old) if old.start_ts != start => {
                if soon(start) || soon(old.start_ts) {
                    alerts.push(tf(
                        lang,
                        Msg::AlertMoved,
                        &[
                            ("title", &e.title),
                            ("when", &when(start, all_day)),
                            ("before", &when(old.start_ts, old.all_day)),
                        ],
                    ));
                }
                true
            }
            Some(_) => false,
            None => !e.ours(),
        };
        if changed && !all_day && soon(start) {
            let end = e.end.ts(&tz);
            let other = current.iter().find(|o| {
                o.id != e.id && matches!(o.start, When::At(_)) && o.start.ts(&tz) < end && o.end.ts(&tz) > start
            });
            if let Some(other) = other {
                alerts.push(tf(
                    lang,
                    Msg::AlertClash,
                    &[
                        ("title", &e.title),
                        ("when", &when(start, false)),
                        ("other", &other.title),
                    ],
                ));
            }
        }
        if let Some(series) = e.series.as_deref().filter(|_| alerts.len() > told) {
            series_told.insert(series);
        }
    }

    for old in &cached {
        if !listed.contains_key(&old.calendar_id) || after.contains(old.event_id.as_str()) {
            continue;
        }
        // Past events simply fall out of the window.
        // Occurrence ids are `{series}_{start}`.
        let series = old.event_id.split('_').next().unwrap_or(&old.event_id);
        if old.end_ts > now && soon(old.start_ts) && listed[&old.calendar_id] && series_told.insert(series) {
            alerts.push(tf(
                lang,
                Msg::AlertCancelled,
                &[("title", &old.title), ("when", &when(old.start_ts, old.all_day))],
            ));
        }
        forget(ctx, &old.event_id).await?;
    }

    for calendar_id in listed.keys() {
        sqlx::query("DELETE FROM events_cache WHERE user_id = ? AND calendar_id = ?")
            .bind(ctx.user.id)
            .bind(calendar_id)
            .execute(&ctx.app.db)
            .await?;
        sqlx::query("UPDATE calendars SET synced = 1 WHERE user_id = ? AND calendar_id = ?")
            .bind(ctx.user.id)
            .bind(calendar_id)
            .execute(&ctx.app.db)
            .await?;
    }
    for e in &current {
        cache(ctx, e).await?;
        reminders::for_event(ctx, e).await?;
    }
    if !ctx.user.settings.alerts {
        alerts.clear();
    }
    Ok(alerts)
}

/// Follows tasks the bot tracks: completion, new due dates, deletion and routines.
pub async fn tasks(ctx: Ctx<'_>) -> Result<()> {
    let metas = meta::all(ctx.app, ctx.user.id, meta::TASK).await?;
    let lists: HashSet<&str> = metas.iter().map(|m| m.container_id.as_str()).collect();
    for list in lists {
        let found = match ctx.google().tasks(list, true).await {
            Ok(found) => found,
            Err(e) if google::is_not_found(&e) => continue,
            Err(e) => return Err(e),
        };
        for m in metas.iter().filter(|m| m.container_id == list) {
            match found.iter().find(|t| t.id == m.item_id) {
                Some(task) => {
                    tasks::refresh_reminder(ctx, task).await?;
                    if task.done && m.routine_id.is_some() {
                        local::advance_routine(ctx, &task.id).await?;
                    }
                }
                None => reminders::cancel_subject(ctx.app, ctx.user.id, &m.item_id).await?,
            }
        }
    }
    Ok(())
}
