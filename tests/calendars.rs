mod common;

use common::*;
use serde_json::{Value, json};
use taskobot::{
    domain::calendars::{self, Calendar},
    scheduler,
};

async fn calendar(w: &World, name: &str) -> Option<Calendar> {
    let user = w.user(OWNER).await;
    let all = calendars::all(&w.app, &user).await.unwrap();
    all.into_iter().find(|c| c.name == name)
}

/// Presses a calendar's tick box in the chat.
async fn tick(w: &World, name: &str) {
    let key = calendar(w, name).await.expect("a calendar to tick").key;
    w.press(OWNER, &format!("cal:{key}")).await;
}

fn calendar_names(w: &World) -> Vec<String> {
    w.google.lock().unwrap().calendars.iter().map(|c| c.1.clone()).collect()
}

fn list_names(w: &World) -> Vec<String> {
    w.google.lock().unwrap().tasklists.iter().map(|c| c.1.clone()).collect()
}

fn add_calendar(w: &World, id: &str, name: &str, role: &str) {
    let mut google = w.google.lock().unwrap();
    google.calendars.push((id.into(), name.into(), role.into(), false));
}

/// Has the agent make one call that must be refused.
async fn refused(w: &World, call: Value) {
    w.plan(json!({ "reply": "No.", "calls": [call] }));
    w.say(OWNER, "try").await;
    w.settle().await;
    let result = w.runs().last().unwrap()["results"][0].clone();
    assert_eq!(result["error"], true, "{result}");
}

#[tokio::test]
async fn any_ticked_calendar_can_be_added_to() {
    let w = World::new().await;
    add_calendar(&w, "gym@group", "Gym", "owner");
    add_calendar(&w, "holidays@group", "Holidays", "reader");
    w.onboard(OWNER, TOKEN).await;
    // Not ticked yet.
    refused(
        &w,
        json!(["create_event", { "title": "Legs", "calendar": "Gym", "start": "2026-12-07T07:00" }]),
    )
    .await;

    tick(&w, "Gym").await;
    tick(&w, "Holidays").await;
    let made = w
        .chat(
            OWNER,
            "gym stuff",
            json!([
                ["create_event", { "title": "Legs", "calendar": "gym", "start": "2026-12-07T07:00" }],
                ["create_task", { "title": "Buy shoes", "calendar": "Gym" }],
                ["create_event", { "title": "Misc", "calendar": "Main", "start": "2026-12-08T07:00" }],
                ["create_task", { "title": "Something", "calendar": "Main" }],
                ["list_calendars", {}],
                ["list_tasks", {}],
            ]),
        )
        .await;
    assert_eq!(made[0]["data"]["calendar_id"], "gym@group");
    assert_eq!(made[2]["data"]["calendar_id"], "me@example.com");
    // The main calendar's tasks go to Google's own default list.
    assert_eq!(made[3]["data"]["list_id"], "default");
    assert!(list_names(&w).contains(&"Gym".to_string()));
    let listed: Vec<_> = made[5].as_array().unwrap().iter().map(|t| t["list"].clone()).collect();
    assert!(
        listed.contains(&json!("Main")) && listed.contains(&json!("Gym")),
        "{listed:?}"
    );
    // The agent hears about calendars, and which cannot be written to.
    let prompt = w.runs().last().unwrap()["prompt"].as_str().unwrap().to_string();
    assert!(
        prompt.contains("Calendars: Main (main), Gym, Health, Home, Personal, Work"),
        "{prompt}"
    );
    assert!(prompt.contains("Read-only calendars: Holidays"), "{prompt}");
    refused(
        &w,
        json!(["create_event", { "title": "x", "calendar": "Holidays", "start": "2026-12-07T07:00" }]),
    )
    .await;
}

#[tokio::test]
async fn new_calendars_are_only_an_offer() {
    let w = World::new().await;
    w.say(OWNER, "/start").await;
    let mark = w.mark();
    w.press(OWNER, "lang:en").await;
    w.google_callback(mark).await;
    let mark = w.mark();
    w.press(OWNER, "cal:done").await;
    assert!(w.buttons(OWNER, mark).contains(&"starter:no".to_string()));
    w.press(OWNER, "starter:no").await;
    w.say(OWNER, TOKEN).await;
    assert!(w.user(OWNER).await.ready());
    assert_eq!(calendar_names(&w).len(), 1, "nothing was created");
    assert_eq!(list_names(&w), ["My Tasks"]);
    let words = w
        .telegram
        .lock()
        .unwrap()
        .calls
        .iter()
        .any(|(_, b)| b.to_string().contains("ategor"));
    assert!(!words, "the user never hears of categories");
}

#[tokio::test]
async fn renaming_a_calendar_renames_its_task_list_and_can_be_undone() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let work = w.calendar("Work");
    w.chat(
        OWNER,
        "x",
        json!([["create_task", { "title": "T", "calendar": "Work" }]]),
    )
    .await;
    let mark = w.mark();
    w.chat(
        OWNER,
        "call work 'Studio' and make it green",
        json!([["update_calendar", { "calendar_id": work, "name": "Studio", "color": "#33B679" }]]),
    )
    .await;
    assert!(calendar(&w, "Studio").await.is_some());
    assert!(calendar_names(&w).contains(&"Studio".to_string()));
    assert!(list_names(&w).contains(&"Studio".to_string()));
    assert_eq!(w.google.lock().unwrap().looks[&work]["backgroundColor"], "#33b679");
    let undo = w.button(OWNER, mark, "undo:");
    w.press(OWNER, &undo).await;
    for names in [calendar_names(&w), list_names(&w)] {
        assert!(
            names.contains(&"Work".to_string()) && !names.contains(&"Studio".to_string()),
            "{names:?}"
        );
    }
    assert_eq!(w.google.lock().unwrap().looks[&work]["backgroundColor"], "#9fc6e7");
    refused(&w, json!(["update_calendar", { "calendar_id": work, "name": "home" }])).await;
}

#[tokio::test]
async fn changes_made_in_google_are_picked_up() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.chat(
        OWNER,
        "chores",
        json!([["add_routine", { "title": "Filter", "calendar": "Home", "mode": "after_done", "every": 3, "unit": "month", "first_due": "2026-12-10" }]]),
    )
    .await;
    let home = w.calendar("Home");
    {
        let mut google = w.google.lock().unwrap();
        google.calendars.iter_mut().find(|c| c.0 == home).unwrap().1 = "House".into();
    }
    scheduler::sync_all(&w.app).await.unwrap();
    assert!(calendar(&w, "House").await.is_some());
    assert!(list_names(&w).contains(&"House".to_string()));

    // Deleted in Google: it is simply gone, and its routine carries on in the main calendar.
    w.google.lock().unwrap().calendars.retain(|c| c.0 != home);
    {
        let mut google = w.google.lock().unwrap();
        let list = google.tasklists.iter().find(|l| l.1 == "House").unwrap().0.clone();
        google.tasks.get_mut(&list).unwrap()[0]["status"] = json!("completed");
    }
    scheduler::sync_all(&w.app).await.unwrap();
    assert!(calendar(&w, "House").await.is_none());
    assert_eq!(w.google.lock().unwrap().tasks["default"].len(), 1);
}

#[tokio::test]
async fn deleting_a_calendar_needs_a_button_and_is_permanent() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let made = w
        .chat(
            OWNER,
            "stuff",
            json!([
                ["create_event", { "title": "Checkup", "calendar": "Health", "start": "2026-12-08T09:00" }],
                ["create_task", { "title": "Buy vitamins", "calendar": "Health", "due_date": "2026-12-09" }],
            ]),
        )
        .await;
    let health = made[0]["data"]["calendar_id"].as_str().unwrap().to_string();
    let mark = w.mark();
    w.chat(
        OWNER,
        "delete health",
        json!([["delete_calendar", { "calendar_id": health }]]),
    )
    .await;
    let asked = w.sent(OWNER, mark).join("\n");
    assert!(
        asked.contains("1 in the coming year") && asked.contains("1 open tasks"),
        "{asked}"
    );
    assert!(
        calendar_names(&w).contains(&"Health".to_string()),
        "nothing deleted yet"
    );

    let confirm = w.button(OWNER, mark, "ok:");
    let mark = w.mark();
    w.press(OWNER, &confirm).await;
    assert!(!calendar_names(&w).contains(&"Health".to_string()));
    assert!(!list_names(&w).contains(&"Health".to_string()));
    assert!(calendar(&w, "Health").await.is_none());
    assert!(
        w.buttons(OWNER, mark).is_empty(),
        "no Undo button for something permanent"
    );
    let (reminders,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM reminders WHERE status = 'pending'")
        .fetch_one(&w.app.db)
        .await
        .unwrap();
    assert_eq!(reminders, 0);

    // No "removed from your calendar" alerts for what the user just deleted.
    let mark = w.mark();
    scheduler::sync_all(&w.app).await.unwrap();
    scheduler::tick(&w.app).await.unwrap();
    assert!(
        w.sent(OWNER, mark).iter().all(|t| !t.contains("Checkup")),
        "{:?}",
        w.sent(OWNER, mark)
    );

    // /undo says it cannot, rather than quietly undoing the turn before.
    let mark = w.mark();
    w.say(OWNER, "/undo").await;
    assert!(w.sent(OWNER, mark).join("\n").contains("permanent"));
}

#[tokio::test]
async fn the_main_calendar_stays_shared_ones_are_only_removed_and_one_must_remain() {
    let w = World::new().await;
    add_calendar(&w, "team@group", "Team", "reader");
    w.onboard(OWNER, TOKEN).await;
    refused(&w, json!(["delete_calendar", { "calendar_id": "me@example.com" }])).await;
    // Not ticked, so the bot may not touch it.
    refused(&w, json!(["delete_calendar", { "calendar_id": "team@group" }])).await;

    tick(&w, "Team").await;
    let mark = w.mark();
    w.chat(
        OWNER,
        "remove team",
        json!([["delete_calendar", { "calendar_id": "team@group" }]]),
    )
    .await;
    assert!(w.sent(OWNER, mark).join("\n").contains("stays for its owner"));
    w.press(OWNER, &w.button(OWNER, mark, "ok:")).await;
    assert!(!calendar_names(&w).contains(&"Team".to_string()));

    for name in ["Main", "Personal", "Work", "Health"] {
        tick(&w, name).await;
    }
    let mark = w.mark();
    tick(&w, "Home").await;
    assert!(w.sent(OWNER, mark).join("\n").contains("stays ticked"));
    assert!(calendar(&w, "Home").await.unwrap().selected);
    refused(&w, json!(["delete_calendar", { "calendar_id": w.calendar("Home") }])).await;
}

#[tokio::test]
async fn unticking_a_calendar_silences_its_reminders() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.chat(
        OWNER,
        "x",
        json!([["create_event", { "title": "Gym", "calendar": "Health", "start": "2026-12-07T07:00" }]]),
    )
    .await;
    let pending = || async {
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM reminders WHERE status = 'pending'")
            .fetch_one(&w.app.db)
            .await
            .unwrap();
        n
    };
    assert_eq!(pending().await, 1);
    tick(&w, "Health").await;
    assert_eq!(pending().await, 0);
    tick(&w, "Health").await;
    scheduler::sync_all(&w.app).await.unwrap();
    assert_eq!(pending().await, 1);
}

#[tokio::test]
async fn a_database_from_before_the_merge_is_upgraded() {
    let db = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../migrations/0001_init.sql"))
        .execute(&db)
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO users (id, telegram_id, chat_id, step, created_at) VALUES (1, 1, 1, 'categories', 0);
         INSERT INTO calendars (user_id, calendar_id, summary, selected, writable) VALUES (1, 'cal', 'Home', 1, 1);
         INSERT INTO categories (user_id, name, calendar_id, tasklist_id) VALUES (1, 'Home', 'cal', 'list');
         INSERT INTO routines (user_id, title, category, mode, every, unit, anchor, next_due)
           VALUES (1, 'Filter', 'Home', 'fixed', 1, 'month', '2026-01-01', '2026-02-01');",
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("../migrations/0002_one_kind_of_calendar.sql"))
        .execute(&db)
        .await
        .unwrap();
    let (list, step, routine): (String, String, String) =
        sqlx::query_as("SELECT c.tasklist_id, u.step, r.calendar FROM calendars c, users u, routines r")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(
        (list.as_str(), step.as_str(), routine.as_str()),
        ("list", "starter", "Home")
    );
}
