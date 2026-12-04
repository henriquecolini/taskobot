use anyhow::{Context, Result};
use jiff::{civil::Date, tz::TimeZone};
use reqwest::Method;
use serde_json::{Value, json};

use super::{Google, GoogleError, Service::Calendar};
use crate::timeutil;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    At(i64),
    Day(Date),
}

impl When {
    fn parse(v: &Value) -> Option<When> {
        if let Some(date) = v["date"].as_str() {
            return date.parse().ok().map(When::Day);
        }
        v["dateTime"]
            .as_str()?
            .parse::<jiff::Timestamp>()
            .ok()
            .map(|t| When::At(t.as_second()))
    }

    /// Instant, taking an all-day date as local midnight.
    pub fn ts(self, tz: &TimeZone) -> i64 {
        match self {
            When::At(ts) => ts,
            When::Day(d) => timeutil::to_ts(d, jiff::civil::Time::midnight(), tz),
        }
    }

    pub fn json(self, tz: &TimeZone) -> Value {
        match self {
            // `null` clears the other form when an event switches between timed and all-day.
            When::At(ts) => json!({
                "dateTime": timeutil::rfc3339(ts, tz),
                "timeZone": tz.iana_name().unwrap_or("UTC"),
                "date": null,
            }),
            When::Day(d) => json!({ "date": d.to_string(), "dateTime": null, "timeZone": null }),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Event {
    pub calendar_id: String,
    pub id: String,
    pub title: String,
    pub start: When,
    /// Exclusive, also for all-day events.
    pub end: When,
    pub location: String,
    pub notes: String,
    pub tentative: bool,
    /// Attendees other than the user.
    pub guests: usize,
    pub etag: String,
    /// Series id when this is one instance of a recurring event.
    pub series: Option<String>,
    pub raw: Value,
}

impl Event {
    pub fn parse(calendar_id: &str, raw: Value) -> Option<Event> {
        if raw["status"] == "cancelled" {
            return None;
        }
        let text = |k: &str| raw[k].as_str().unwrap_or_default().to_string();
        let start = When::parse(&raw["start"])?;
        let end = When::parse(&raw["end"]).unwrap_or(start);
        let guests = raw["attendees"]
            .as_array()
            .map(|a| a.iter().filter(|p| p["self"] != true && p["resource"] != true).count())
            .unwrap_or(0);
        Some(Event {
            calendar_id: calendar_id.to_string(),
            id: raw["id"].as_str()?.to_string(),
            title: text("summary"),
            start,
            end,
            location: text("location"),
            notes: text("description"),
            tentative: raw["status"] == "tentative",
            guests,
            etag: text("etag"),
            series: raw["recurringEventId"].as_str().map(str::to_string),
            raw,
        })
    }

    pub fn ours(&self) -> bool {
        self.raw["extendedProperties"]["private"]["taskobot_id"].is_string()
    }
}

#[derive(Clone, Debug)]
pub struct CalendarInfo {
    pub id: String,
    pub summary: String,
    pub writable: bool,
    pub primary: bool,
}

impl Google<'_> {
    pub async fn timezone(&self) -> Result<String> {
        let v = self
            .call(
                Calendar,
                Method::GET,
                &["users", "me", "settings", "timezone"],
                &[],
                None,
            )
            .await?;
        v["value"]
            .as_str()
            .map(str::to_string)
            .context("Google sent no timezone")
    }

    pub async fn calendars(&self) -> Result<Vec<CalendarInfo>> {
        let items = self
            .list(Calendar, &["users", "me", "calendarList"], &[("maxResults", "250")])
            .await?;
        Ok(items
            .into_iter()
            .filter_map(|v| {
                Some(CalendarInfo {
                    id: v["id"].as_str()?.into(),
                    summary: v["summaryOverride"]
                        .as_str()
                        .or(v["summary"].as_str())
                        .unwrap_or("?")
                        .into(),
                    writable: matches!(v["accessRole"].as_str(), Some("owner" | "writer")),
                    primary: v["primary"] == true,
                })
            })
            .collect())
    }

    pub async fn create_calendar(&self, name: &str, timezone: &str) -> Result<String> {
        let body = json!({ "summary": name, "timeZone": timezone });
        let v = self
            .call(Calendar, Method::POST, &["calendars"], &[], Some(&body))
            .await?;
        v["id"]
            .as_str()
            .map(str::to_string)
            .context("Google sent no calendar id")
    }

    /// Events (recurring ones expanded) overlapping `[from, to)`.
    pub async fn events(&self, calendar: &str, from: i64, to: i64, search: Option<&str>) -> Result<Vec<Event>> {
        let min = jiff::Timestamp::from_second(from)?.to_string();
        let max = jiff::Timestamp::from_second(to)?.to_string();
        let mut query = vec![
            ("singleEvents", "true"),
            ("orderBy", "startTime"),
            ("maxResults", "2500"),
            ("timeMin", min.as_str()),
            ("timeMax", max.as_str()),
        ];
        if let Some(q) = search {
            query.push(("q", q));
        }
        let items = self.list(Calendar, &["calendars", calendar, "events"], &query).await?;
        Ok(items.into_iter().filter_map(|v| Event::parse(calendar, v)).collect())
    }

    /// One event; a deleted one is reported as not found.
    pub async fn event(&self, calendar: &str, id: &str) -> Result<Event> {
        let v = self
            .call(Calendar, Method::GET, &["calendars", calendar, "events", id], &[], None)
            .await?;
        Event::parse(calendar, v).ok_or_else(|| GoogleError::NotFound.into())
    }

    // `sendUpdates=none` throughout: the bot never emails anyone's guests.

    pub async fn insert_event(&self, calendar: &str, body: &Value) -> Result<Event> {
        let v = self
            .call(
                Calendar,
                Method::POST,
                &["calendars", calendar, "events"],
                &[("sendUpdates", "none")],
                Some(body),
            )
            .await?;
        Event::parse(calendar, v).context("Google sent an unreadable event")
    }

    pub async fn patch_event(&self, calendar: &str, id: &str, body: &Value) -> Result<Value> {
        self.call(
            Calendar,
            Method::PATCH,
            &["calendars", calendar, "events", id],
            &[("sendUpdates", "none")],
            Some(body),
        )
        .await
    }

    pub async fn delete_event(&self, calendar: &str, id: &str) -> Result<()> {
        self.call(
            Calendar,
            Method::DELETE,
            &["calendars", calendar, "events", id],
            &[("sendUpdates", "none")],
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn move_event(&self, from: &str, id: &str, to: &str) -> Result<Event> {
        let v = self
            .call(
                Calendar,
                Method::POST,
                &["calendars", from, "events", id, "move"],
                &[("destination", to), ("sendUpdates", "none")],
                None,
            )
            .await?;
        Event::parse(to, v).context("Google sent an unreadable event")
    }
}
