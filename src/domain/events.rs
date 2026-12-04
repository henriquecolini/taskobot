use anyhow::{Result, bail};
use jiff::civil::{Date, Time};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Ctx, Done, alarms, calendars, journal, journal::Undo, meta, pending, reminders};
use crate::{
    google::calendar::{Event, When},
    i18n::{self, Msg, tf},
    sync, timeutil,
};

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct Repeat {
    /// day, week, month or year
    pub unit: String,
    /// Every how many units (default 1)
    pub every: Option<u32>,
    /// Last date, YYYY-MM-DD
    pub until: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct NewEvent {
    pub title: String,
    /// Name of one of the user's calendars
    pub calendar: String,
    /// YYYY-MM-DD for an all-day event, or YYYY-MM-DDTHH:MM local time
    pub start: String,
    /// Same format as start. For all-day events, the last day (inclusive). Default: 1 hour, or 1 day.
    pub end: Option<String>,
    pub location: Option<String>,
    pub notes: Option<String>,
    /// True for plans that are not confirmed yet ("might", "maybe")
    #[serde(default)]
    pub tentative: bool,
    pub repeat: Option<Repeat>,
    /// visit, appointment, meeting, travel, birthday or other. Picks the default reminders.
    pub kind: Option<String>,
    /// Reminder lead times such as ["1d","2h","15m"]. Omit for the defaults; [] for none.
    pub remind: Option<Vec<String>>,
    /// The user said not to let them forget
    #[serde(default)]
    pub persistent: bool,
    /// Lead times at which to ring the phone loudly, such as ["2h"], or ["0m"] for the start. Only
    /// when the user asks for an alarm or a preference of theirs says so.
    pub alarm: Option<Vec<String>>,
    /// Ask afterwards how it went. Default: only for appointments.
    pub check_in: Option<bool>,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct EventChanges {
    pub calendar_id: String,
    pub event_id: String,
    pub title: Option<String>,
    /// New start; the duration is kept unless `end` is given
    pub start: Option<String>,
    pub end: Option<String>,
    pub location: Option<String>,
    pub notes: Option<String>,
    pub tentative: Option<bool>,
    /// Name of another calendar to move the event to
    #[serde(alias = "category")]
    pub move_to: Option<String>,
    /// Replace the reminder lead times
    pub remind: Option<Vec<String>>,
    /// Replace the lead times at which the phone rings loudly; [] for no alarm
    pub alarm: Option<Vec<String>>,
}

pub fn default_offsets(kind: Option<&str>, all_day: bool) -> Vec<i64> {
    const HOUR: i64 = 60;
    const DAY: i64 = 24 * HOUR;
    let offsets = match kind.unwrap_or("other") {
        "visit" => vec![DAY, HOUR],
        "appointment" => vec![DAY, 2 * HOUR],
        "meeting" => vec![15],
        "travel" => vec![DAY, 3 * HOUR],
        "birthday" => vec![DAY, 0],
        _ => vec![HOUR],
    };
    if all_day {
        // Counted from 09:00 on the day, so lead times under a day make no sense.
        let mut days: Vec<i64> = offsets.into_iter().filter(|o| *o >= DAY).collect();
        days.push(0);
        days.dedup();
        days
    } else {
        offsets
    }
}

pub fn offsets_from(list: &[String]) -> Result<Vec<i64>> {
    let mut offsets = list
        .iter()
        .map(|s| timeutil::parse_offset(s))
        .collect::<Result<Vec<_>>>()?;
    offsets.sort_unstable_by(|a, b| b.cmp(a));
    offsets.dedup();
    Ok(offsets)
}

fn parse_point(ctx: Ctx<'_>, s: &str) -> Result<When> {
    Ok(if s.trim().len() == 10 {
        When::Day(timeutil::parse_date(s)?)
    } else {
        When::At(timeutil::parse_when(s, &ctx.tz())?)
    })
}

/// Start and exclusive end.
fn span(ctx: Ctx<'_>, start: &str, end: Option<&str>) -> Result<(When, When)> {
    let start = parse_point(ctx, start)?;
    let end = end.map(|e| parse_point(ctx, e)).transpose()?;
    Ok(match (start, end) {
        (When::At(s), None) => (start, When::At(s + 3600)),
        (When::At(s), Some(When::At(e))) if e >= s => (start, When::At(e)),
        (When::Day(s), None) => (start, When::Day(timeutil::add_days(s, 1))),
        (When::Day(s), Some(When::Day(e))) if e >= s => (start, When::Day(timeutil::add_days(e, 1))),
        _ => bail!("end must be after start and in the same format"),
    })
}

/// "Fri 4 Dec 19:00" or "Fri 4 Dec".
pub fn describe(ctx: Ctx<'_>, start: When) -> String {
    match start {
        When::Day(d) => i18n::date(ctx.lang(), d, ctx.today()),
        When::At(ts) => {
            let z = timeutil::local(ts, &ctx.tz());
            format!(
                "{} {}",
                i18n::date(ctx.lang(), z.date(), ctx.today()),
                timeutil::hhmm(z.time())
            )
        }
    }
}

fn display_title(title: &str) -> &str {
    title.strip_prefix("? ").unwrap_or(title)
}

fn titled(title: &str, tentative: bool) -> String {
    if tentative {
        format!("? {}", display_title(title))
    } else {
        display_title(title).to_string()
    }
}

fn rrule(repeat: &Repeat, all_day: bool) -> Result<String> {
    let freq = match repeat.unit.as_str() {
        "day" => "DAILY",
        "week" => "WEEKLY",
        "month" => "MONTHLY",
        "year" => "YEARLY",
        _ => bail!("repeat.unit must be day, week, month or year"),
    };
    let mut rule = format!("RRULE:FREQ={freq};INTERVAL={}", repeat.every.unwrap_or(1).max(1));
    if let Some(until) = &repeat.until {
        let date: Date = timeutil::parse_date(until)?;
        let compact = date.strftime("%Y%m%d").to_string();
        let suffix = if all_day { "" } else { "T235959Z" };
        rule.push_str(&format!(";UNTIL={compact}{suffix}"));
    }
    Ok(rule)
}

/// Timed events that overlap, across everything the user lets the bot read.
pub async fn overlapping(ctx: Ctx<'_>, start: i64, end: i64, except: &str) -> Result<Vec<String>> {
    let google = ctx.google();
    let tz = ctx.tz();
    let mut found = Vec::new();
    for calendar in calendars::readable(ctx.app, ctx.user).await? {
        for e in google.events(&calendar.calendar_id, start, end, None).await? {
            let same = e.id == except || e.series.as_deref() == Some(except);
            if !same && matches!(e.start, When::At(_)) && e.start.ts(&tz) < end && e.end.ts(&tz) > start {
                found.push(format!("{} ({})", e.title, describe(ctx, e.start)));
            }
        }
    }
    Ok(found)
}

pub async fn create(ctx: Ctx<'_>, new: NewEvent) -> Result<Done> {
    if new.title.trim().is_empty() {
        bail!("the event needs a title");
    }
    let target = calendars::find(ctx.app, ctx.user, &new.calendar).await?;
    let (start, end) = span(ctx, &new.start, new.end.as_deref())?;
    let all_day = matches!(start, When::Day(_));
    let tz = ctx.tz();
    let offsets = match &new.remind {
        Some(list) => offsets_from(list)?,
        None => default_offsets(new.kind.as_deref(), all_day),
    };
    let ringing = offsets_from(new.alarm.as_deref().unwrap_or_default())?;
    if !ringing.is_empty() {
        alarms::require(ctx).await?;
    }
    let mut body = json!({
        "summary": titled(new.title.trim(), new.tentative),
        "location": new.location,
        "description": new.notes,
        "status": if new.tentative { "tentative" } else { "confirmed" },
        "start": start.json(&tz),
        "end": end.json(&tz),
        "extendedProperties": { "private": { "taskobot_id": crate::crypto::token() } },
    });
    if let Some(repeat) = &new.repeat {
        body["recurrence"] = json!([rrule(repeat, all_day)?]);
    }
    let event = ctx.google().insert_event(&target.calendar_id, &body).await?;

    meta::put(
        ctx.app,
        ctx.user.id,
        meta::EVENT,
        &meta::Meta {
            container_id: target.calendar_id.clone(),
            item_id: event.id.clone(),
            offsets: serde_json::to_string(&offsets)?,
            alarms: serde_json::to_string(&ringing)?,
            persistent: new.persistent,
            checkin: ctx.user.settings.checkins
                && new.check_in.unwrap_or(new.kind.as_deref() == Some("appointment"))
                && new.repeat.is_none(),
            ..Default::default()
        },
    )
    .await?;

    let summary = tf(
        ctx.lang(),
        Msg::EventAdded,
        &[
            ("title", display_title(&event.title)),
            ("when", &describe(ctx, event.start)),
        ],
    );
    journal::record(
        ctx,
        &summary,
        Undo::EventCreated {
            calendar: target.calendar_id.clone(),
            event: event.id.clone(),
            etag: event.etag.clone(),
        },
    )
    .await?;
    sync::absorb(ctx, &target.calendar_id, &event.id).await?;

    let conflicts = if all_day {
        Vec::new()
    } else {
        overlapping(ctx, start.ts(&tz), end.ts(&tz), &event.id).await?
    };
    let mut data = json!({
        "calendar_id": target.calendar_id,
        "event_id": event.id,
        "calendar": target.name,
        "overlaps": conflicts,
    });
    note_missed(ctx, &mut data, start, &ringing);
    Ok(Done::new(summary).with(data))
}

/// Says so when an alarm was asked for at a time that is already over.
fn note_missed(ctx: Ctx<'_>, data: &mut Value, start: When, ringing: &[i64]) {
    let base = match start {
        When::At(ts) => ts,
        When::Day(d) => timeutil::to_ts(d, Time::constant(9, 0, 0, 0), &ctx.tz()),
    };
    if ringing.iter().any(|offset| base - offset * 60 <= ctx.now()) {
        data["alarm_warning"] = json!("an alarm time has already passed and will not ring");
    }
}

pub async fn update(ctx: Ctx<'_>, changes: EventChanges) -> Result<Done> {
    // Before anything is changed or proposed.
    if changes.alarm.as_ref().is_some_and(|a| !a.is_empty()) {
        alarms::require(ctx).await?;
    }
    calendars::require(ctx.app, ctx.user, &changes.calendar_id, true).await?;
    let current = ctx.google().event(&changes.calendar_id, &changes.event_id).await?;
    let only_reminders = changes.title.is_none()
        && changes.start.is_none()
        && changes.end.is_none()
        && changes.location.is_none()
        && changes.notes.is_none()
        && changes.tentative.is_none()
        && changes.move_to.is_none();
    // Guests would see the change, and undo cannot take that back.
    if current.guests > 0 && !only_reminders {
        let details = serde_json::to_value(&changes)?
            .as_object()
            .map(|o| {
                o.iter()
                    .filter(|(k, v)| !v.is_null() && !k.ends_with("_id"))
                    .map(|(k, v)| format!("• {k}: {}", v.as_str().map(str::to_string).unwrap_or(v.to_string())))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        let question = tf(
            ctx.lang(),
            Msg::ConfirmGuestEvent,
            &[("title", &current.title), ("details", &details)],
        );
        return pending::propose(ctx, question, pending::Action::UpdateEvent(changes)).await;
    }
    apply_update(ctx, changes).await
}

/// The fields an update can touch, as a patch that restores them.
fn restore_patch(ctx: Ctx<'_>, e: &Event) -> Value {
    json!({
        "summary": e.title,
        "location": e.location,
        "description": e.notes,
        "status": if e.tentative { "tentative" } else { "confirmed" },
        "start": e.start.json(&ctx.tz()),
        "end": e.end.json(&ctx.tz()),
    })
}

pub async fn apply_update(ctx: Ctx<'_>, changes: EventChanges) -> Result<Done> {
    calendars::require(ctx.app, ctx.user, &changes.calendar_id, true).await?;
    let google = ctx.google();
    let tz = ctx.tz();
    let mut calendar = changes.calendar_id.clone();
    let mut event = google.event(&calendar, &changes.event_id).await?;
    let before = restore_patch(ctx, &event);

    let (mut start, mut end) = (event.start, event.end);
    if let Some(new_start) = &changes.start {
        start = parse_point(ctx, new_start)?;
        end = match (start, event.start, event.end) {
            (When::At(s), When::At(a), When::At(b)) => When::At(s + (b - a)),
            (When::At(s), ..) => When::At(s + 3600),
            (When::Day(s), When::Day(a), When::Day(b)) => {
                When::Day(timeutil::add_days(s, i64::from((b - a).get_days())))
            }
            (When::Day(s), ..) => When::Day(timeutil::add_days(s, 1)),
        };
    }
    if let Some(new_end) = &changes.end {
        end = match (start, parse_point(ctx, new_end)?) {
            (When::At(s), When::At(e)) if e >= s => When::At(e),
            (When::Day(s), When::Day(e)) if e >= s => When::Day(timeutil::add_days(e, 1)),
            _ => bail!("end must be after start and in the same format"),
        };
    }

    let mut patch = json!({});
    let tentative = changes.tentative.unwrap_or(event.tentative);
    if changes.title.is_some() || changes.tentative.is_some() {
        patch["summary"] = json!(titled(changes.title.as_deref().unwrap_or(&event.title), tentative));
    }
    if changes.tentative.is_some() {
        patch["status"] = json!(if tentative { "tentative" } else { "confirmed" });
    }
    if let Some(location) = &changes.location {
        patch["location"] = json!(location);
    }
    if let Some(notes) = &changes.notes {
        patch["description"] = json!(notes);
    }
    if changes.start.is_some() || changes.end.is_some() {
        patch["start"] = start.json(&tz);
        patch["end"] = end.json(&tz);
    }
    let patched = patch.as_object().is_some_and(|o| !o.is_empty());
    if patched {
        google.patch_event(&calendar, &event.id, &patch).await?;
        event = google.event(&calendar, &event.id).await?;
    }

    // Undo runs newest first: record the field change before the move.
    let summary = |ctx: Ctx<'_>, e: &Event| {
        tf(
            ctx.lang(),
            Msg::EventChanged,
            &[("title", display_title(&e.title)), ("when", &describe(ctx, e.start))],
        )
    };
    if patched {
        let undo = Undo::EventChanged {
            calendar: calendar.clone(),
            event: event.id.clone(),
            before,
            etag: event.etag.clone(),
        };
        journal::record(ctx, &summary(ctx, &event), undo).await?;
    }

    if let Some(name) = &changes.move_to {
        let target = calendars::find(ctx.app, ctx.user, name).await?;
        if target.calendar_id != calendar {
            let from = calendar.clone();
            event = google.move_event(&from, &event.id, &target.calendar_id).await?;
            calendar = target.calendar_id;
            sqlx::query("UPDATE item_meta SET container_id = ? WHERE user_id = ? AND item_id = ?")
                .bind(&calendar)
                .bind(ctx.user.id)
                .bind(&event.id)
                .execute(&ctx.app.db)
                .await?;
            let undo = Undo::EventMoved {
                from: from.clone(),
                to: calendar.clone(),
                event: event.id.clone(),
                etag: event.etag.clone(),
            };
            journal::record(ctx, &summary(ctx, &event), undo).await?;
            sync::absorb(ctx, &from, &event.id).await?;
        }
    }

    if changes.remind.is_some() || changes.alarm.is_some() {
        // An occurrence without settings of its own starts from its series'.
        let mut m = meta::get(ctx.app, ctx.user.id, meta::EVENT, &event.id).await?;
        if m.is_none()
            && let Some(series) = &event.series
        {
            m = meta::get(ctx.app, ctx.user.id, meta::EVENT, series).await?;
        }
        let mut m = m.unwrap_or_default();
        m.container_id = calendar.clone();
        m.item_id = event.id.clone();
        if let Some(list) = &changes.remind {
            m.offsets = serde_json::to_string(&offsets_from(list)?)?;
        }
        if let Some(list) = &changes.alarm {
            m.alarms = serde_json::to_string(&offsets_from(list)?)?;
        }
        meta::put(ctx.app, ctx.user.id, meta::EVENT, &m).await?;
        sqlx::query("DELETE FROM reminders WHERE user_id = ? AND item_id = ? AND kind = 'event'")
            .bind(ctx.user.id)
            .bind(&event.id)
            .execute(&ctx.app.db)
            .await?;
    }
    sync::absorb(ctx, &calendar, &event.id).await?;

    let mut data = json!({ "calendar_id": calendar, "event_id": event.id });
    if let Some(list) = &changes.alarm {
        note_missed(ctx, &mut data, event.start, &offsets_from(list)?);
    }
    Ok(Done::new(summary(ctx, &event)).with(data))
}

/// Deleting always waits for the user's button.
pub async fn delete(ctx: Ctx<'_>, calendar_id: &str, event_id: &str) -> Result<Done> {
    calendars::require(ctx.app, ctx.user, calendar_id, true).await?;
    let event = ctx.google().event(calendar_id, event_id).await?;
    let msg = if event.guests > 0 {
        Msg::ConfirmDeleteGuestEvent
    } else {
        Msg::ConfirmDeleteEvent
    };
    let question = tf(
        ctx.lang(),
        msg,
        &[
            ("title", display_title(&event.title)),
            ("when", &describe(ctx, event.start)),
        ],
    );
    let action = pending::Action::DeleteEvent {
        calendar: calendar_id.into(),
        event: event_id.into(),
    };
    pending::propose(ctx, question, action).await
}

pub async fn apply_delete(ctx: Ctx<'_>, calendar_id: &str, event_id: &str) -> Result<Done> {
    calendars::require(ctx.app, ctx.user, calendar_id, true).await?;
    let google = ctx.google();
    let event = google.event(calendar_id, event_id).await?;
    let mut copy = restore_patch(ctx, &event);
    copy["extendedProperties"] = event.raw["extendedProperties"].clone();
    copy["recurrence"] = event.raw["recurrence"].clone();
    google.delete_event(calendar_id, event_id).await?;
    reminders::cancel_subject(ctx.app, ctx.user.id, event_id).await?;
    let summary = tf(
        ctx.lang(),
        Msg::EventRemoved,
        &[
            ("title", display_title(&event.title)),
            ("when", &describe(ctx, event.start)),
        ],
    );
    let undo = Undo::EventDeleted {
        calendar: calendar_id.into(),
        event: event_id.into(),
        copy,
    };
    journal::record(ctx, &summary, undo).await?;
    sync::absorb(ctx, calendar_id, event_id).await?;
    Ok(Done::new(summary))
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Search {
    /// Words to look for
    pub query: String,
    /// YYYY-MM-DD, default 30 days ago
    pub from: Option<String>,
    /// YYYY-MM-DD, default a year ahead
    pub to: Option<String>,
}

pub async fn search(ctx: Ctx<'_>, search: Search) -> Result<Vec<super::agenda::AgendaEvent>> {
    let from = match &search.from {
        Some(d) => timeutil::parse_date(d)?,
        None => timeutil::add_days(ctx.today(), -30),
    };
    let to = match &search.to {
        Some(d) => timeutil::parse_date(d)?,
        None => timeutil::add_days(ctx.today(), 365),
    };
    let tz = ctx.tz();
    let (from, to) = (
        timeutil::to_ts(from, Time::midnight(), &tz),
        timeutil::to_ts(timeutil::add_days(to, 1), Time::midnight(), &tz),
    );
    let mut found = super::agenda::events_between(ctx, from, to, Some(&search.query)).await?;
    found.truncate(40);
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminder_defaults_depend_on_the_kind() {
        assert_eq!(default_offsets(Some("visit"), false), vec![1440, 60]);
        assert_eq!(default_offsets(Some("meeting"), false), vec![15]);
        assert_eq!(default_offsets(None, false), vec![60]);
        assert_eq!(default_offsets(Some("appointment"), true), vec![1440, 0]);
        assert_eq!(default_offsets(Some("meeting"), true), vec![0]);
    }

    #[test]
    fn recurrence_rules() {
        let weekly = Repeat {
            unit: "week".into(),
            every: None,
            until: Some("2027-03-01".into()),
        };
        assert_eq!(
            rrule(&weekly, false).unwrap(),
            "RRULE:FREQ=WEEKLY;INTERVAL=1;UNTIL=20270301T235959Z"
        );
        assert_eq!(
            rrule(&weekly, true).unwrap(),
            "RRULE:FREQ=WEEKLY;INTERVAL=1;UNTIL=20270301"
        );
        assert!(
            rrule(
                &Repeat {
                    unit: "fortnight".into(),
                    ..Default::default()
                },
                false
            )
            .is_err()
        );
    }
}
