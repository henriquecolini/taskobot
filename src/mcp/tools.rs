//! Tool definitions: thin wrappers over `domain`.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use rmcp::model::Tool;
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::domain::{
    Ctx, agenda, attachments, calendars, categories, events, journal, local, pending, reminders, tasks, users,
};
use crate::{
    i18n::{Msg, t, tf},
    timeutil,
};

#[derive(Deserialize, JsonSchema)]
struct Nothing {}

#[derive(Deserialize, JsonSchema)]
struct Range {
    /// YYYY-MM-DD, default today
    from: Option<String>,
    /// YYYY-MM-DD inclusive, default a week after `from`
    to: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct EventRef {
    calendar_id: String,
    event_id: String,
}

#[derive(Deserialize, JsonSchema)]
struct CalendarRef {
    calendar_id: String,
}

#[derive(Deserialize, JsonSchema)]
struct TaskRef {
    list_id: String,
    task_id: String,
}

#[derive(Deserialize, JsonSchema)]
struct NewReminder {
    /// What to say
    title: String,
    /// YYYY-MM-DDTHH:MM local time
    at: String,
    /// Keep nagging until done
    #[serde(default)]
    persistent: bool,
}

#[derive(Deserialize, JsonSchema)]
struct Id {
    id: i64,
}

#[derive(Deserialize, JsonSchema)]
struct Query {
    /// Words to look for; empty for everything
    #[serde(default)]
    query: String,
}

#[derive(Deserialize, JsonSchema)]
struct ListName {
    list: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct Text {
    text: String,
}

#[derive(Deserialize, JsonSchema)]
struct Name {
    name: String,
}

#[derive(Deserialize, JsonSchema)]
struct Setting {
    /// language (en/pt), timezone (IANA), briefing (HH:MM or off), review (HH:MM or off), quiet (HH:MM-HH:MM or off), nudges, checkins, alerts (on/off)
    name: String,
    value: String,
}

fn tool<T: JsonSchema>(name: &'static str, description: &'static str) -> Tool {
    let mut schema = schema_for!(T).to_value();
    if let Some(object) = schema.as_object_mut() {
        object.remove("$schema");
        object.remove("title");
        object.entry("properties").or_insert_with(|| json!({}));
    }
    let schema = schema.as_object().cloned().unwrap_or_default();
    Tool::new(name, description, Arc::new(schema))
}

pub fn definitions() -> Vec<Tool> {
    vec![
        tool::<Range>(
            "get_agenda",
            "Events from all allowed calendars, tasks due, loosely dated items, birthdays and preferences between two dates. Use it to judge whether the user is free.",
        ),
        tool::<events::Search>("search_events", "Find events by words"),
        tool::<events::NewEvent>(
            "create_event",
            "Add a calendar event. The result lists overlapping events.",
        ),
        tool::<events::EventChanges>(
            "update_event",
            "Change, move or confirm an event. Get ids from get_agenda or search_events. For a recurring event, event_id changes one occurrence and series_id (passed as event_id) the whole series.",
        ),
        tool::<EventRef>(
            "delete_event",
            "Ask the user to confirm deleting an event. For a recurring event, event_id removes one occurrence and series_id (passed as event_id) the whole series.",
        ),
        tool::<Nothing>("list_tasks", "All open tasks"),
        tool::<tasks::NewTask>("create_task", "Add a task"),
        tool::<tasks::TaskChanges>("update_task", "Change a task or mark it done"),
        tool::<TaskRef>("delete_task", "Ask the user to confirm deleting a task"),
        tool::<NewReminder>("add_reminder", "A one-off nudge at a given time"),
        tool::<Nothing>("list_reminders", "Upcoming reminders"),
        tool::<Id>("cancel_reminder", "Cancel a reminder"),
        tool::<local::NewSomeday>(
            "add_someday",
            "Keep something for a loose period, without picking a date",
        ),
        tool::<Nothing>("list_someday", "Open loosely dated items"),
        tool::<local::SomedayChanges>("update_someday", "Change or close a loosely dated item"),
        tool::<local::NewWaiting>("add_waiting", "Track something someone else owes the user"),
        tool::<Nothing>("list_waiting", "What the user is waiting for"),
        tool::<local::WaitingChanges>("update_waiting", "Resolve it, or set when to ask again"),
        tool::<local::NewRoutine>("add_routine", "A repeating chore, kept as one open task at a time"),
        tool::<Nothing>("list_routines", "Active routines"),
        tool::<Id>("stop_routine", "Stop a routine"),
        tool::<local::SaveNote>(
            "save_note",
            "Save or rewrite a note, optionally keeping attached files with it",
        ),
        tool::<Id>("send_note_files", "Send the files kept with a note to the user's chat"),
        tool::<Id>(
            "open_note_files",
            "Get readable paths for the files kept with a note, to open with Read",
        ),
        tool::<Query>("search_notes", "Search notes"),
        tool::<Id>("delete_note", "Ask the user to confirm deleting a note"),
        tool::<local::SavePerson>("save_person", "Remember facts about someone (matched by name)"),
        tool::<Query>("find_people", "Look people up"),
        tool::<Id>("delete_person", "Ask the user to confirm forgetting a person"),
        tool::<local::AddToList>("add_to_list", "Add items to a named list"),
        tool::<ListName>("get_lists", "Items of one list, or of all lists"),
        tool::<local::ListItemChange>("change_list_items", "Check, uncheck or remove list items"),
        tool::<Text>(
            "add_preference",
            "Remember a habit or rule about the user's time or taste",
        ),
        tool::<Nothing>("list_preferences", "Stored preferences with ids"),
        tool::<Id>("delete_preference", "Ask the user to confirm dropping a preference"),
        tool::<Nothing>("list_categories", "Categories and readable calendars"),
        tool::<Name>("propose_category", "Ask the user to approve a new category"),
        tool::<calendars::CalendarChanges>(
            "update_calendar",
            "Rename, recolour or describe a calendar. Renaming a category's calendar renames the category and its task list. Get ids from list_categories.",
        ),
        tool::<CalendarRef>(
            "delete_calendar",
            "Ask the user to confirm permanently deleting a calendar and its events. A category's task list goes with it.",
        ),
        tool::<Setting>("change_setting", "Change one of the user's settings"),
    ]
}

fn args<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).context("invalid arguments")
}

fn out<T: serde::Serialize>(value: T) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}

pub async fn call(ctx: Ctx<'_>, name: &str, a: Value) -> Result<Value> {
    match name {
        "get_agenda" => {
            let r: Range = args(a)?;
            let from = r
                .from
                .as_deref()
                .map(timeutil::parse_date)
                .transpose()?
                .unwrap_or(ctx.today());
            let to = r.to.as_deref().map(timeutil::parse_date).transpose()?;
            out(agenda::gather(ctx, from, to.unwrap_or(timeutil::add_days(from, 7))).await?)
        }
        "search_events" => out(events::search(ctx, args(a)?).await?),
        "create_event" => out(events::create(ctx, args(a)?).await?),
        "update_event" => out(events::update(ctx, args(a)?).await?),
        "delete_event" => {
            let r: EventRef = args(a)?;
            out(events::delete(ctx, &r.calendar_id, &r.event_id).await?)
        }
        "list_tasks" => out(tasks::open(ctx).await?),
        "create_task" => out(tasks::create(ctx, args(a)?).await?),
        "update_task" => out(tasks::update(ctx, args(a)?).await?),
        "delete_task" => {
            let r: TaskRef = args(a)?;
            out(tasks::delete(ctx, &r.list_id, &r.task_id).await?)
        }
        "add_reminder" => {
            let r: NewReminder = args(a)?;
            out(reminders::add_custom(ctx, &r.title, &r.at, r.persistent).await?)
        }
        "list_reminders" => {
            let tz = ctx.tz();
            let list = reminders::upcoming(ctx.app, ctx.user.id, 50).await?;
            Ok(list
                .iter()
                .map(|r| json!({ "id": r.id, "title": r.title, "kind": r.kind, "at": timeutil::rfc3339(r.fire_at, &tz) }))
                .collect())
        }
        "cancel_reminder" => out(reminders::cancel(ctx, args::<Id>(a)?.id).await?),
        "add_someday" => out(local::add_someday(ctx, args(a)?).await?),
        "list_someday" => out(local::someday(ctx).await?),
        "update_someday" => out(local::update_someday(ctx, args(a)?).await?),
        "add_waiting" => out(local::add_waiting(ctx, args(a)?).await?),
        "list_waiting" => out(local::waiting(ctx).await?),
        "update_waiting" => out(local::update_waiting(ctx, args(a)?).await?),
        "add_routine" => out(local::add_routine(ctx, args(a)?).await?),
        "list_routines" => out(local::routines(ctx).await?),
        "stop_routine" => out(local::stop_routine(ctx, args::<Id>(a)?.id).await?),
        "save_note" => out(local::save_note(ctx, args(a)?).await?),
        "search_notes" => out(local::notes(ctx, &args::<Query>(a)?.query).await?),
        "delete_note" => out(local::delete_note(ctx, args::<Id>(a)?.id).await?),
        "send_note_files" => out(attachments::send(ctx, args::<Id>(a)?.id).await?),
        "open_note_files" => out(attachments::open(ctx, args::<Id>(a)?.id).await?),
        "save_person" => out(local::save_person(ctx, args(a)?).await?),
        "find_people" => out(local::people(ctx, &args::<Query>(a)?.query).await?),
        "delete_person" => out(local::delete_person(ctx, args::<Id>(a)?.id).await?),
        "add_to_list" => out(local::add_to_list(ctx, args(a)?).await?),
        "get_lists" => out(local::list_items(ctx, args::<ListName>(a)?.list.as_deref()).await?),
        "change_list_items" => out(local::change_list_items(ctx, args(a)?).await?),
        "add_preference" => out(local::add_preference(ctx, &args::<Text>(a)?.text).await?),
        "list_preferences" => out(local::preferences(ctx).await?),
        "delete_preference" => out(local::delete_preference(ctx, args::<Id>(a)?.id).await?),
        "list_categories" => {
            let names: Vec<String> = categories::all(ctx.app, ctx.user.id)
                .await?
                .into_iter()
                .map(|c| c.name)
                .collect();
            Ok(json!({ "categories": names, "calendars": categories::readable(ctx.app, ctx.user.id).await? }))
        }
        "propose_category" => {
            let name = args::<Name>(a)?.name.trim().to_string();
            if categories::find(ctx.app, ctx.user.id, &name).await.is_ok() {
                bail!("that category already exists");
            }
            let question = tf(ctx.lang(), Msg::ConfirmCategory, &[("title", &name)]);
            out(pending::propose(ctx, question, pending::Action::CreateCategory { name }).await?)
        }
        "update_calendar" => out(calendars::update(ctx, args(a)?).await?),
        "delete_calendar" => out(calendars::propose_delete(ctx, &args::<CalendarRef>(a)?.calendar_id).await?),
        "change_setting" => {
            let s: Setting = args(a)?;
            let before = users::setting(ctx.user, &s.name).filter(|_| s.name != "model");
            let Some(before) = before else { bail!("unknown setting") };
            if !users::set_setting(ctx.app, ctx.user, &s.name, &s.value).await? {
                bail!("invalid value");
            }
            let user = users::by_id(ctx.app, ctx.user.id).await?.context("no such user")?;
            let after = users::setting(&user, &s.name).context("unknown setting")?;
            let summary = format!("{}: {} → {after}", t(ctx.lang(), Msg::SettingsChanged), s.name);
            let undo = journal::Undo::Setting {
                name: s.name,
                before,
                after,
            };
            journal::record(ctx, &summary, undo).await?;
            Ok(json!({ "status": "done", "summary": summary }))
        }
        _ => bail!("unknown tool {name}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_schema_is_an_object() {
        for tool in super::definitions() {
            assert_eq!(
                tool.input_schema.get("type").and_then(|t| t.as_str()),
                Some("object"),
                "{}",
                tool.name
            );
        }
    }
}
