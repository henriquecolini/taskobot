use anyhow::Result;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use sqlx::{Row, sqlite::SqliteRow};

use crate::{App, i18n::Lang, timeutil};

/// Onboarding steps, in order.
pub mod step {
    pub const LANGUAGE: &str = "language";
    pub const GOOGLE: &str = "google";
    pub const CALENDARS: &str = "calendars";
    pub const CATEGORIES: &str = "categories";
    pub const CLAUDE: &str = "claude";
    pub const READY: &str = "ready";
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// `HH:MM`, or empty to switch off.
    pub briefing: String,
    /// Sunday `HH:MM`, or empty.
    pub review: String,
    pub quiet_start: String,
    pub quiet_end: String,
    pub nudges: bool,
    pub checkins: bool,
    pub alerts: bool,
    pub model: String,
    pub muted_until: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            briefing: "08:00".into(),
            review: "18:00".into(),
            quiet_start: "22:00".into(),
            quiet_end: "08:00".into(),
            nudges: true,
            checkins: true,
            alerts: true,
            model: "sonnet".into(),
            muted_until: 0,
        }
    }
}

pub const MODELS: [&str; 3] = ["haiku", "sonnet", "opus"];

#[derive(Clone, Debug)]
pub struct User {
    pub id: i64,
    pub telegram_id: i64,
    pub chat_id: i64,
    pub name: String,
    pub lang: Lang,
    pub timezone: String,
    pub step: String,
    pub settings: Settings,
}

impl User {
    pub fn tz(&self) -> TimeZone {
        timeutil::zone(&self.timezone)
    }

    pub fn ready(&self) -> bool {
        self.step == step::READY
    }

    fn from_row(row: SqliteRow) -> Result<User> {
        let lang: String = row.try_get("lang")?;
        let settings: String = row.try_get("settings")?;
        Ok(User {
            id: row.try_get("id")?,
            telegram_id: row.try_get("telegram_id")?,
            chat_id: row.try_get("chat_id")?,
            name: row.try_get("name")?,
            lang: Lang::parse(&lang),
            timezone: row.try_get("timezone")?,
            step: row.try_get("step")?,
            settings: serde_json::from_str(&settings).unwrap_or_default(),
        })
    }
}

pub async fn by_id(app: &App, id: i64) -> Result<Option<User>> {
    sqlx::query("SELECT * FROM users WHERE id = ?")
        .bind(id)
        .fetch_optional(&app.db)
        .await?
        .map(User::from_row)
        .transpose()
}

pub async fn by_telegram_id(app: &App, telegram_id: i64) -> Result<Option<User>> {
    sqlx::query("SELECT * FROM users WHERE telegram_id = ?")
        .bind(telegram_id)
        .fetch_optional(&app.db)
        .await?
        .map(User::from_row)
        .transpose()
}

/// Creates the row on first contact. The caller has already checked the allowlist.
pub async fn ensure(app: &App, telegram_id: i64, chat_id: i64, name: &str, lang_hint: &str) -> Result<User> {
    sqlx::query(
        "INSERT INTO users (telegram_id, chat_id, name, lang, timezone, created_at) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (telegram_id) DO UPDATE SET chat_id = excluded.chat_id, name = excluded.name",
    )
    .bind(telegram_id)
    .bind(chat_id)
    .bind(name)
    .bind(Lang::parse(lang_hint).code())
    .bind(&app.cfg.default_timezone)
    .bind(app.now())
    .execute(&app.db)
    .await?;
    Ok(by_telegram_id(app, telegram_id).await?.expect("row just written"))
}

/// Users who finished setup and are still on the allowlist.
pub async fn active(app: &App) -> Result<Vec<User>> {
    let rows = sqlx::query("SELECT * FROM users WHERE step = 'ready'")
        .fetch_all(&app.db)
        .await?;
    let mut users = Vec::new();
    for row in rows {
        let user = User::from_row(row)?;
        if app.cfg.allowed_ids.contains(&user.telegram_id) {
            users.push(user);
        }
    }
    Ok(users)
}

pub async fn set_lang(app: &App, id: i64, lang: Lang) -> Result<()> {
    sqlx::query("UPDATE users SET lang = ? WHERE id = ?")
        .bind(lang.code())
        .bind(id)
        .execute(&app.db)
        .await?;
    // The system prompt is fixed for the life of a Claude session.
    sqlx::query("DELETE FROM sessions WHERE user_id = ?")
        .bind(id)
        .execute(&app.db)
        .await?;
    Ok(())
}

pub async fn set_timezone(app: &App, id: i64, timezone: &str) -> Result<()> {
    sqlx::query("UPDATE users SET timezone = ? WHERE id = ?")
        .bind(timezone)
        .bind(id)
        .execute(&app.db)
        .await?;
    Ok(())
}

pub async fn set_step(app: &App, id: i64, step: &str) -> Result<()> {
    sqlx::query("UPDATE users SET step = ? WHERE id = ?")
        .bind(step)
        .bind(id)
        .execute(&app.db)
        .await?;
    Ok(())
}

pub async fn save_settings(app: &App, id: i64, settings: &Settings) -> Result<()> {
    sqlx::query("UPDATE users SET settings = ? WHERE id = ?")
        .bind(serde_json::to_string(settings)?)
        .bind(id)
        .execute(&app.db)
        .await?;
    Ok(())
}

/// The current value, in the form `set_setting` accepts.
pub fn setting(user: &User, name: &str) -> Option<String> {
    let s = &user.settings;
    let time = |v: &str| if v.is_empty() { "off".to_string() } else { v.to_string() };
    let flag = |on: bool| if on { "on" } else { "off" }.to_string();
    Some(match name {
        "language" => user.lang.code().into(),
        "timezone" => user.timezone.clone(),
        "briefing" => time(&s.briefing),
        "review" => time(&s.review),
        "quiet" if s.quiet_start.is_empty() => "off".into(),
        "quiet" => format!("{}-{}", s.quiet_start, s.quiet_end),
        "nudges" => flag(s.nudges),
        "checkins" => flag(s.checkins),
        "alerts" => flag(s.alerts),
        "model" => s.model.clone(),
        _ => return None,
    })
}

/// Applies one `name value` setting, as typed in `/settings` or asked for in chat.
pub async fn set_setting(app: &App, user: &User, name: &str, value: &str) -> Result<bool> {
    let value = value.trim();
    let mut s = user.settings.clone();
    let time = |v: &str| -> Option<String> {
        if v.eq_ignore_ascii_case("off") {
            return Some(String::new());
        }
        timeutil::parse_time(v).ok().map(timeutil::hhmm)
    };
    let flag = |v: &str| match v.to_ascii_lowercase().as_str() {
        "on" | "true" => Some(true),
        "off" | "false" => Some(false),
        _ => None,
    };
    match name {
        "language" => {
            set_lang(app, user.id, Lang::parse(value)).await?;
            return Ok(true);
        }
        "timezone" => {
            if !timeutil::valid_zone(value) {
                return Ok(false);
            }
            set_timezone(app, user.id, value).await?;
            return Ok(true);
        }
        "briefing" => match time(value) {
            Some(t) => s.briefing = t,
            None => return Ok(false),
        },
        "review" => match time(value) {
            Some(t) => s.review = t,
            None => return Ok(false),
        },
        "quiet" => {
            if value.eq_ignore_ascii_case("off") {
                s.quiet_start.clear();
                s.quiet_end.clear();
            } else {
                match value.split_once('-').map(|(a, b)| (time(a.trim()), time(b.trim()))) {
                    Some((Some(a), Some(b))) if !a.is_empty() && !b.is_empty() => {
                        s.quiet_start = a;
                        s.quiet_end = b;
                    }
                    _ => return Ok(false),
                }
            }
        }
        "nudges" | "checkins" | "alerts" => match flag(value) {
            Some(f) if name == "nudges" => s.nudges = f,
            Some(f) if name == "checkins" => s.checkins = f,
            Some(f) => s.alerts = f,
            None => return Ok(false),
        },
        "model" => {
            if !MODELS.contains(&value) {
                return Ok(false);
            }
            s.model = value.to_string();
        }
        _ => return Ok(false),
    }
    save_settings(app, user.id, &s).await?;
    Ok(true)
}
