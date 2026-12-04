use anyhow::{Context, Result};
use jiff::{civil::Date, tz::TimeZone};
use reqwest::Method;
use serde::{Deserialize, Serialize};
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
    /// The user gave it a personal name.
    pub renamed: bool,
}

/// A calendar as it appears in the user's list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalendarEntry {
    pub summary: String,
    /// A personal name shown instead of the summary.
    pub name_override: Option<String>,
    pub description: String,
    pub color: String,
    pub owned: bool,
    pub primary: bool,
}

impl CalendarEntry {
    pub fn name(&self) -> &str {
        self.name_override.as_deref().unwrap_or(&self.summary)
    }
}

impl Google<'_> {
    pub async fn calendar_entry(&self, calendar: &str) -> Result<CalendarEntry> {
        let path = ["users", "me", "calendarList", calendar];
        let v = self.call(Calendar, Method::GET, &path, &[], None).await?;
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_string();
        Ok(CalendarEntry {
            summary: text("summary"),
            name_override: v["summaryOverride"].as_str().map(str::to_string),
            description: text("description"),
            color: text("backgroundColor").to_ascii_lowercase(),
            owned: v["accessRole"] == "owner",
            primary: v["primary"] == true,
        })
    }

    /// Writes whatever differs between the two states.
    pub async fn write_calendar(&self, calendar: &str, from: &CalendarEntry, to: &CalendarEntry) -> Result<()> {
        let mut shared = serde_json::Map::new();
        if from.summary != to.summary {
            shared.insert("summary".into(), json!(to.summary));
        }
        if from.description != to.description {
            shared.insert("description".into(), json!(to.description));
        }
        if !shared.is_empty() {
            let body = shared.into();
            self.call(Calendar, Method::PATCH, &["calendars", calendar], &[], Some(&body))
                .await?;
        }
        let mut personal = serde_json::Map::new();
        if from.name_override != to.name_override {
            personal.insert("summaryOverride".into(), json!(to.name_override));
        }
        if from.color != to.color && !to.color.is_empty() {
            let channel = |i: usize| to.color.get(i..i + 2).and_then(|h| u32::from_str_radix(h, 16).ok());
            let light = channel(1).unwrap_or(0) * 3 + channel(3).unwrap_or(0) * 6 + channel(5).unwrap_or(0);
            personal.insert("backgroundColor".into(), json!(to.color));
            personal.insert(
                "foregroundColor".into(),
                json!(if light > 1400 { "#000000" } else { "#ffffff" }),
            );
        }
        if !personal.is_empty() {
            let body = personal.into();
            let path = ["users", "me", "calendarList", calendar];
            self.call(
                Calendar,
                Method::PATCH,
                &path,
                &[("colorRgbFormat", "true")],
                Some(&body),
            )
            .await?;
        }
        Ok(())
    }

    /// Deletes a calendar the user owns, with everything in it.
    pub async fn delete_calendar(&self, calendar: &str) -> Result<()> {
        self.call(Calendar, Method::DELETE, &["calendars", calendar], &[], None)
            .await?;
        Ok(())
    }

    /// Takes someone else's calendar off the user's list.
    pub async fn remove_calendar(&self, calendar: &str) -> Result<()> {
        let path = ["users", "me", "calendarList", calendar];
        self.call(Calendar, Method::DELETE, &path, &[], None).await?;
        Ok(())
    }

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
                    renamed: v["summaryOverride"].is_string(),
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
