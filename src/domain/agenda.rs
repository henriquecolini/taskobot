//! What is going on between two dates: the basis for availability answers, /today and briefings.

use anyhow::{Result, bail};
use jiff::civil::{Date, Time};
use serde::Serialize;

use super::{Ctx, categories, local, tasks};
use crate::{google::calendar::When, timeutil};

#[derive(Debug, Clone, Serialize)]
pub struct AgendaEvent {
    pub calendar: String,
    pub calendar_id: String,
    pub event_id: String,
    pub title: String,
    pub date: Date,
    /// Last day, when the event spans several
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<Date>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub location: String,
    pub tentative: bool,
    /// For a recurring event: `event_id` is this occurrence, this is the whole series.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_id: Option<String>,
    pub has_guests: bool,
}

#[derive(Debug, Serialize)]
pub struct Agenda {
    pub from: Date,
    pub to: Date,
    pub events: Vec<AgendaEvent>,
    /// Open tasks due in the range, plus overdue ones
    pub tasks: Vec<tasks::TaskView>,
    /// Loosely dated things whose window overlaps the range
    pub someday: Vec<local::Someday>,
    pub waiting: Vec<local::Waiting>,
    pub birthdays: Vec<(Date, String)>,
    pub preferences: Vec<String>,
}

/// Events from every calendar the user allowed, in start order.
pub async fn events_between(ctx: Ctx<'_>, from: i64, to: i64, search: Option<&str>) -> Result<Vec<AgendaEvent>> {
    let google = ctx.google();
    let tz = ctx.tz();
    let mut found = Vec::new();
    for calendar in categories::readable(ctx.app, ctx.user.id).await? {
        for e in google.events(&calendar.calendar_id, from, to, search).await? {
            let (date, until, start, end) = match (e.start, e.end) {
                (When::Day(a), b) => {
                    let last = match b {
                        When::Day(b) => timeutil::add_days(b, -1),
                        When::At(_) => a,
                    };
                    (a, (last > a).then_some(last), None, None)
                }
                (When::At(a), b) => {
                    let (a, b) = (timeutil::local(a, &tz), timeutil::local(b.ts(&tz), &tz));
                    let until = (b.date() > a.date()).then(|| b.date());
                    (
                        a.date(),
                        until,
                        Some(timeutil::hhmm(a.time())),
                        Some(timeutil::hhmm(b.time())),
                    )
                }
            };
            found.push(AgendaEvent {
                calendar: calendar.summary.clone(),
                calendar_id: calendar.calendar_id.clone(),
                event_id: e.id,
                title: e.title,
                date,
                until,
                start,
                end,
                location: e.location,
                tentative: e.tentative,
                series_id: e.series,
                has_guests: e.guests > 0,
            });
        }
    }
    found.sort_by(|a, b| (a.date, &a.start).cmp(&(b.date, &b.start)));
    Ok(found)
}

pub async fn gather(ctx: Ctx<'_>, from: Date, to: Date) -> Result<Agenda> {
    if to < from {
        bail!("`to` is before `from`");
    }
    let to = to.min(timeutil::add_days(from, 400));
    let tz = ctx.tz();
    let events = events_between(
        ctx,
        timeutil::to_ts(from, Time::midnight(), &tz),
        timeutil::to_ts(timeutil::add_days(to, 1), Time::midnight(), &tz),
        None,
    )
    .await?;
    let tasks = tasks::open(ctx)
        .await?
        .into_iter()
        .filter(|t| t.overdue || t.task.due.is_some_and(|d| d >= from && d <= to))
        .collect();
    let (first, last) = (from.to_string(), to.to_string());
    let someday = local::someday(ctx)
        .await?
        .into_iter()
        .filter(|s| s.window_start <= last && s.window_end >= first)
        .collect();
    let mut birthdays = Vec::new();
    let people = local::people(ctx, "").await?;
    let mut day = from;
    while day <= to {
        let key = format!("{:02}-{:02}", day.month(), day.day());
        for p in people.iter().filter(|p| p.birthday.ends_with(&key)) {
            birthdays.push((day, p.name.clone()));
        }
        day = timeutil::add_days(day, 1);
    }
    Ok(Agenda {
        from,
        to,
        events,
        tasks,
        someday,
        waiting: local::waiting(ctx).await?,
        birthdays,
        preferences: local::preferences(ctx).await?.into_iter().map(|p| p.text).collect(),
    })
}
