mod common;

use common::*;
use serde_json::{Value, json};
use taskobot::{domain::categories, scheduler};

async fn category_names(w: &World) -> Vec<String> {
    let user = w.user(OWNER).await;
    let all = categories::all(&w.app, user.id).await.unwrap();
    all.into_iter().map(|c| c.name).collect()
}

fn calendar_names(w: &World) -> Vec<String> {
    w.google.lock().unwrap().calendars.iter().map(|c| c.1.clone()).collect()
}

fn list_names(w: &World) -> Vec<String> {
    w.google.lock().unwrap().tasklists.iter().map(|c| c.1.clone()).collect()
}

#[tokio::test]
async fn renaming_a_category_calendar_renames_all_of_it_and_can_be_undone() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let work = w.calendar("Work");
    let mark = w.mark();
    w.chat(
        OWNER,
        "call work 'Studio' and make it green",
        json!([["update_calendar", { "calendar_id": work, "name": "Studio", "color": "#33B679" }]]),
    )
    .await;
    assert!(category_names(&w).await.contains(&"Studio".to_string()));
    assert!(calendar_names(&w).contains(&"Studio".to_string()));
    assert!(list_names(&w).contains(&"Studio".to_string()));
    assert_eq!(w.google.lock().unwrap().looks[&work]["backgroundColor"], "#33b679");
    // The new name works for new events right away.
    w.chat(
        OWNER,
        "x",
        json!([["create_task", { "title": "T", "category": "Studio" }]]),
    )
    .await;

    let undo = w.button(OWNER, mark, "undo:");
    w.press(OWNER, &undo).await;
    for names in [category_names(&w).await, calendar_names(&w), list_names(&w)] {
        assert!(
            names.contains(&"Work".to_string()) && !names.contains(&"Studio".to_string()),
            "{names:?}"
        );
    }
    assert_eq!(w.google.lock().unwrap().looks[&work]["backgroundColor"], "#9fc6e7");
}

#[tokio::test]
async fn a_name_already_used_by_another_category_is_refused() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.plan(json!({ "reply": "No.", "calls": [["update_calendar", { "calendar_id": w.calendar("Work"), "name": "home" }]] }));
    w.say(OWNER, "rename work to home").await;
    w.settle().await;
    assert_eq!(w.runs().last().unwrap()["results"][0]["error"], true);
    assert!(calendar_names(&w).contains(&"Work".to_string()));
}

#[tokio::test]
async fn deleting_a_category_calendar_needs_a_button_and_is_permanent() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let made = w
        .chat(
            OWNER,
            "stuff",
            json!([
                ["create_event", { "title": "Checkup", "category": "Health", "start": "2026-12-08T09:00" }],
                ["create_task", { "title": "Buy vitamins", "category": "Health", "due_date": "2026-12-09" }],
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
    assert!(!category_names(&w).await.contains(&"Health".to_string()));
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
async fn the_main_calendar_and_the_last_category_cannot_be_deleted_and_shared_ones_are_only_removed() {
    let w = World::new().await;
    w.google
        .lock()
        .unwrap()
        .calendars
        .push(("team@group".into(), "Team".into(), "reader".into(), false));
    w.onboard(OWNER, TOKEN).await;
    let refused = |id: String| {
        let w = &w;
        async move {
            w.plan(json!({ "reply": "No.", "calls": [["delete_calendar", { "calendar_id": id }]] }));
            w.say(OWNER, "delete it").await;
            w.settle().await;
            let result: Value = w.runs().last().unwrap()["results"][0].clone();
            assert_eq!(result["error"], true, "{result}");
        }
    };
    refused("me@example.com".into()).await;
    // Not ticked, so the bot may not touch it.
    refused("team@group".into()).await;

    let user = w.user(OWNER).await;
    let index = categories::calendars(&w.app, user.id)
        .await
        .unwrap()
        .iter()
        .position(|c| c.summary == "Team")
        .unwrap();
    w.press(OWNER, &format!("cal:{index}")).await;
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

    for name in ["Personal", "Work", "Health"] {
        let mark = w.mark();
        w.chat(
            OWNER,
            "drop",
            json!([["delete_calendar", { "calendar_id": w.calendar(name) }]]),
        )
        .await;
        w.press(OWNER, &w.button(OWNER, mark, "ok:")).await;
    }
    refused(w.calendar("Home")).await;
}
