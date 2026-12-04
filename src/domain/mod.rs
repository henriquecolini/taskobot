//! Everything that reads or changes a user's data. Telegram handlers, MCP tools and the scheduler
//! all go through here, so user scoping, undo and confirmations cannot be skipped.

pub mod agenda;
pub mod attachments;
pub mod calendars;
pub mod categories;
pub mod credentials;
pub mod events;
pub mod journal;
pub mod local;
pub mod meta;
pub mod pending;
pub mod reminders;
pub mod tasks;
pub mod users;

use jiff::{civil::Date, tz::TimeZone};
use serde::Serialize;
use serde_json::Value;

use crate::{App, google::Google, i18n::Lang, timeutil};
use users::User;

/// One user acting, within one turn (the unit that "Undo" reverses).
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub app: &'a App,
    pub user: &'a User,
    pub turn: &'a str,
}

impl<'a> Ctx<'a> {
    pub fn google(&self) -> Google<'a> {
        Google {
            app: self.app,
            user: self.user,
        }
    }

    pub fn tz(&self) -> TimeZone {
        self.user.tz()
    }

    pub fn lang(&self) -> Lang {
        self.user.lang
    }

    pub fn now(&self) -> i64 {
        self.app.now()
    }

    pub fn today(&self) -> Date {
        timeutil::local(self.now(), &self.tz()).date()
    }
}

/// What a write reports back.
#[derive(Debug, Serialize)]
pub struct Done {
    pub status: &'static str,
    pub summary: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

impl Done {
    pub fn new(summary: String) -> Self {
        Done {
            status: "done",
            summary,
            data: Value::Null,
        }
    }

    pub fn with(mut self, data: Value) -> Self {
        self.data = data;
        self
    }
}

pub fn new_turn_id() -> String {
    crate::crypto::token()[..12].to_string()
}
