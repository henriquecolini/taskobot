//! Runs every tool and every kind of button at least once. SQL is only checked when it runs.

mod common;

use std::collections::BTreeSet;

use common::*;
use serde_json::{Value, json};
use taskobot::scheduler;

/// Presses every button of one kind sent since `mark`.
async fn press_all(w: &World, mark: usize, prefix: &str) -> usize {
    let found: Vec<String> = w
        .buttons(OWNER, mark)
        .into_iter()
        .filter(|b| b.starts_with(prefix))
        .collect();
    for button in &found {
        w.press(OWNER, button).await;
    }
    found.len()
}

fn called(w: &World) -> BTreeSet<String> {
    w.runs()
        .iter()
        .flat_map(|run| run["results"].as_array().cloned().unwrap_or_default())
        .map(|r| r["tool"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn every_tool_runs_and_can_be_confirmed_and_undone() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;

    let mark = w.mark();
    let first = w
        .chat(
            OWNER,
            "a lot of things",
            json!([
                ["create_event", { "title": "Standup", "category": "Work", "start": "2026-12-07T09:00", "repeat": null }],
                ["search_events", { "query": "standup" }],
                ["update_event", { "calendar_id": "$0.data.calendar_id", "event_id": "$0.data.event_id", "title": "Daily", "start": "2026-12-07T09:30", "location": "Room 1", "notes": "n" }],
                ["create_task", { "title": "Taxes", "category": "Home", "due_date": "2026-12-08", "persistent": true }],
                ["update_task", { "list_id": "$3.data.list_id", "task_id": "$3.data.task_id", "title": "Taxes 2026", "due_date": "2026-12-09", "due_time": "10:00", "notes": "n" }],
                ["list_tasks", {}],
                ["add_reminder", { "title": "Stretch", "at": "2026-12-04T11:00" }],
                ["list_reminders", {}],
                ["add_someday", { "title": "Paint the wall", "window_start": "2027-02-01", "window_end": "2027-02-28", "window_label": "February" }],
                ["update_someday", { "id": "$8.data.id", "title": "Paint walls", "window_label": "late February" }],
                ["list_someday", {}],
                ["add_waiting", { "what": "invoice", "who": "Carl", "follow_up": "2026-12-08" }],
                ["update_waiting", { "id": "$11.data.id", "resolved": false, "follow_up": "2026-12-09" }],
                ["list_waiting", {}],
                ["add_routine", { "title": "Water plants", "category": "Home", "mode": "fixed", "every": 1, "unit": "week", "first_due": "2026-12-06" }],
                ["list_routines", {}],
                ["save_note", { "title": "Car", "body": "plate ABC" }],
                ["save_note", { "id": "$16.data.id", "title": "Car", "body": "plate XYZ" }],
                ["save_person", { "name": "Dana", "relation": "coworker" }],
                ["save_person", { "name": "Dana", "details": "likes tea", "birthday": "02-29" }],
                ["find_people", { "query": "dana" }],
                ["search_notes", { "query": "plate" }],
                ["add_to_list", { "list": "movies", "items": ["Heat", "Ran"] }],
                ["change_list_items", { "item_ids": "$22.data.item_ids", "action": "check" }],
                ["change_list_items", { "item_ids": "$22.data.item_ids", "action": "uncheck" }],
                ["change_list_items", { "item_ids": "$22.data.item_ids", "action": "remove" }],
                ["get_lists", { "list": "movies" }],
                ["add_preference", { "text": "Mornings are for focus" }],
                ["list_preferences", {}],
                ["list_categories", {}],
                ["change_setting", { "name": "briefing", "value": "07:15" }],
                ["get_agenda", {}],
                ["update_calendar", { "calendar_id": "$0.data.calendar_id", "name": "Job", "color": "#33B679", "description": "d" }],
            ]),
        )
        .await;
    let routine = first[15][0]["id"].clone();
    let undo = w.button(OWNER, mark, "undo:");
    assert!(w.buttons(OWNER, mark).iter().any(|b| b.starts_with("edit:")));
    press_all(&w, mark, "edit:").await;

    // Everything in that turn can be taken back at once.
    let mark = w.mark();
    w.press(OWNER, &undo).await;
    let report = w.sent(OWNER, mark).join("\n");
    assert!(!report.contains("changed since"), "{report}");
    assert!(w.google.lock().unwrap().all_live_events().is_empty(), "{report}");
    assert!(w.google.lock().unwrap().all_tasks().is_empty(), "{report}");
    for table in [
        "notes",
        "people",
        "preferences",
        "list_items",
        "someday",
        "waiting",
        "routines",
    ] {
        let (n,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
            .fetch_one(&w.app.db)
            .await
            .unwrap();
        assert_eq!(n, 0, "{table} after undo: {report}");
    }
    assert_eq!(w.user(OWNER).await.settings.briefing, "08:00");
    assert!(routine.is_i64());

    // Removals: each one waits for its button.
    let made = w
        .chat(
            OWNER,
            "again",
            json!([
                ["create_task", { "title": "Old", "category": "Home" }],
                ["save_note", { "title": "Old", "body": "x" }],
                ["save_person", { "name": "Eve" }],
                ["add_preference", { "text": "old" }],
                ["add_routine", { "title": "Chore", "category": "Home", "mode": "after_done", "every": 2, "unit": "day", "first_due": "2026-12-06" }],
                ["add_reminder", { "title": "Old", "at": "2026-12-04T12:00", "persistent": true }],
                ["list_reminders", {}],
                ["create_event", { "title": "Gone", "category": "Work", "start": "2026-12-07T09:00" }],
            ]),
        )
        .await;
    let reminder = made[6]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["title"] == "Old")
        .unwrap()["id"]
        .clone();
    let mark = w.mark();
    w.chat(
        OWNER,
        "clean up",
        json!([
            ["delete_task", { "list_id": made[0]["data"]["list_id"], "task_id": made[0]["data"]["task_id"] }],
            ["delete_note", { "id": made[1]["data"]["id"] }],
            ["delete_person", { "id": made[2]["data"]["id"] }],
            ["delete_preference", { "id": made[3]["data"]["id"] }],
            ["stop_routine", { "id": made[4]["data"]["id"] }],
            ["cancel_reminder", { "id": reminder }],
            ["delete_event", { "calendar_id": made[7]["data"]["calendar_id"], "event_id": made[7]["data"]["event_id"] }],
            ["propose_category", { "name": "Garden" }],
            ["delete_calendar", { "calendar_id": w.calendar("Health") }],
        ]),
    )
    .await;
    assert_eq!(press_all(&w, mark, "ok:").await, 7, "{:?}", w.sent(OWNER, mark));
    assert!(w.google.lock().unwrap().calendars.iter().any(|c| c.1 == "Garden"));
    assert!(w.google.lock().unwrap().all_live_events().is_empty());
    w.say(OWNER, "/undo").await;

    // Cancel instead of confirm.
    let note = w
        .chat(OWNER, "keep", json!([["save_note", { "title": "Keep", "body": "x" }]]))
        .await;
    let mark = w.mark();
    w.chat(
        OWNER,
        "delete?",
        json!([["delete_note", { "id": note[0]["data"]["id"] }]]),
    )
    .await;
    assert_eq!(press_all(&w, mark, "no:").await, 1);

    // Files: covered in detail by tests/media.rs, called here so the check below is complete.
    w.plan(json!({ "reply": "ok", "calls": [["send_note_files", { "id": 0 }], ["open_note_files", { "id": 0 }]] }));
    w.say(OWNER, "files").await;
    w.settle().await;

    let offered: BTreeSet<String> = taskobot::mcp::tools::definitions()
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    let used = called(&w);
    let missed: Vec<_> = offered.difference(&used).collect();
    assert!(missed.is_empty(), "never called: {missed:?}");
}

#[tokio::test]
async fn scheduled_questions_and_their_buttons() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let made = w
        .chat(
            OWNER,
            "set up",
            json!([
                ["add_reminder", { "title": "Snooze me", "at": "2026-12-04T11:00" }],
                ["add_waiting", { "what": "parcel", "follow_up": "2026-12-05" }],
                ["create_event", { "title": "Maybe lunch", "category": "Personal", "start": "2026-12-08T12:00", "tentative": true }],
                ["create_event", { "title": "Interview", "category": "Work", "start": "2026-12-04T11:00", "end": "2026-12-04T12:00", "kind": "appointment", "checkin": true }],
                ["add_someday", { "title": "Visit museum", "window_start": "2026-12-05", "window_end": "2026-12-20", "window_label": "mid December" }],
            ]),
        )
        .await;
    assert_eq!(made.len(), 5);

    // Walk through the next ten days, pressing whatever is offered.
    let mut seen = BTreeSet::new();
    let mut now = ts(NOW);
    let end = now + 10 * 86400;
    let mut snoozed = 0;
    while now < end {
        now += 1800;
        w.app.set_clock(now);
        let mark = w.mark();
        scheduler::tick(&w.app).await.unwrap();
        for button in w.buttons(OWNER, mark) {
            let mut parts = button.split(':');
            let (kind, _, action) = (parts.next().unwrap(), parts.next(), parts.next().unwrap_or(""));
            seen.insert(format!("{kind}:{action}"));
            let press = match action {
                "1h" if snoozed == 0 => true,
                "tom" if snoozed == 1 => true,
                "later" | "when" => true,
                "no" => true,
                _ => false,
            };
            if press {
                snoozed += usize::from(action == "1h" || action == "tom");
                w.press(OWNER, &button).await;
            }
        }
    }
    for expected in [
        "rem:done",
        "rem:1h",
        "rem:tom",
        "rem:yes",
        "rem:later",
        "some:when",
        "some:later",
        "some:drop",
    ] {
        assert!(seen.contains(expected), "never offered {expected}: {seen:?}");
    }
    // The weekly review and the nightly backup happened along the way.
    let (reviews,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM runs WHERE kind = 'review'")
        .fetch_one(&w.app.db)
        .await
        .unwrap();
    assert!(reviews >= 1);
    let backups = std::fs::read_dir(w.dir.path().join("backups")).unwrap().count();
    assert!((1..=7).contains(&backups), "{backups}");
}

#[tokio::test]
async fn commands_and_setting_buttons() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    for (command, expected) in [
        ("/mute 2h", "until"),
        ("/mute off", ""),
        ("/mute soon", "/mute"),
        ("/undo", "Nothing to undo"),
        ("/connect", ""),
        ("/settings timezone Europe/Lisbon", ""),
        ("/settings quiet 23:00-07:00", ""),
        ("/settings quiet nonsense", ""),
        ("/notes nothing", ""),
        ("/someday", ""),
        ("/waiting", ""),
        ("/lists none", ""),
        ("/tasks", ""),
        ("/unknown", "/today"),
    ] {
        let mark = w.mark();
        w.say(OWNER, command).await;
        let sent = w.sent(OWNER, mark).join("\n");
        assert!(!sent.is_empty() && sent.contains(expected), "{command}: {sent}");
    }
    let mark = w.mark();
    w.say(OWNER, "/settings").await;
    let buttons: Vec<Value> = w.buttons(OWNER, mark).into_iter().map(Value::from).collect();
    for button in &buttons {
        w.press(OWNER, button.as_str().unwrap()).await;
    }
    assert_eq!(w.user(OWNER).await.lang.code(), "pt");
    w.press(OWNER, "conn:claude").await;
    w.say(OWNER, "/status").await;
}
