mod common;

use common::*;
use serde_json::{Value, json};
use taskobot::scheduler;

#[tokio::test]
async fn strangers_are_ignored() {
    let w = World::new().await;
    w.say(STRANGER, "/start").await;
    w.say(STRANGER, "hello").await;
    w.press(STRANGER, "lang:en").await;
    assert!(
        w.telegram
            .lock()
            .unwrap()
            .calls
            .iter()
            .all(|(m, _)| m == "answercallbackquery")
    );
    assert!(
        taskobot::domain::users::by_telegram_id(&w.app, STRANGER)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn onboarding_connects_google_and_claude() {
    let w = World::new().await;
    w.say(OWNER, "/start").await;
    assert!(w.buttons(OWNER, 0).contains(&"lang:pt".to_string()));
    w.onboard(OWNER, TOKEN).await;

    let user = w.user(OWNER).await;
    assert_eq!(user.timezone, "America/Sao_Paulo");
    let google = w.google.lock().unwrap();
    for name in ["Personal", "Work", "Health", "Home"] {
        assert!(google.calendars.iter().any(|c| c.1 == name), "{name} calendar");
        assert!(google.tasklists.iter().any(|l| l.1 == name), "{name} task list");
    }
    drop(google);
    // The token message was deleted and the token is not stored in the clear.
    assert!(
        w.telegram
            .lock()
            .unwrap()
            .calls
            .iter()
            .any(|(m, _)| m == "deletemessage")
    );
    let database = std::fs::read(w.dir.path().join("taskobot.db")).unwrap();
    assert!(!String::from_utf8_lossy(&database).contains(TOKEN));
}

#[tokio::test]
async fn only_the_owner_may_use_a_subscription() {
    let w = World::new().await;
    w.say(FRIEND, "/start").await;
    let mark = w.mark();
    w.say(FRIEND, TOKEN).await;
    assert!(w.sent(FRIEND, mark).iter().any(|t| t.contains("Only the server owner")));
    assert!(w.runs().is_empty());
    w.onboard(FRIEND, "sk-ant-api03-friendkey_123456").await;
    let run = &w.runs()[0];
    assert_eq!(run["env"]["ANTHROPIC_API_KEY"], "sk-ant-api03-friendkey_123456");
    assert!(run["env"]["CLAUDE_CODE_OAUTH_TOKEN"].is_null());
}

#[tokio::test]
async fn chat_creates_an_event_that_can_be_undone() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let mark = w.mark();
    let results = w
        .chat(
            OWNER,
            "bob invited me over next friday at 19",
            json!([["create_event", { "title": "Bob's place", "category": "Personal", "start": "2026-12-11T19:00", "kind": "visit" }]]),
        )
        .await;
    assert_eq!(results[0]["status"], "done");
    let personal = w.calendar("Personal");
    let events = w.google.lock().unwrap().live_events(&personal);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["start"]["dateTime"], "2026-12-11T19:00:00-03:00");
    assert!(events[0]["extendedProperties"]["private"]["taskobot_id"].is_string());
    assert!(w.sent(OWNER, mark).contains(&"Alright.".to_string()));

    // How the agent was run: sandboxed, with none of the server's secrets.
    let run = w.runs().last().unwrap().clone();
    let args: Vec<&str> = run["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    for flag in ["--restricted", "--strict-mcp-config", "dontAsk", "Read,WebSearch"] {
        assert!(args.contains(&flag), "missing {flag}");
    }
    let env = run["env"].to_string();
    assert_eq!(run["env"]["CLAUDE_CODE_OAUTH_TOKEN"], TOKEN);
    assert!(!env.contains("TELEGRAMSECRET") && !env.contains("GOOGLESECRET") && !env.contains("0123456789abcdef"));
    assert!(
        run["prompt"]
            .as_str()
            .unwrap()
            .contains("Now: Friday 2026-12-04 10:00 (America/Sao_Paulo)")
    );
    assert!(run["tools"].as_array().unwrap().iter().any(|t| t == "get_agenda"));

    // The per-turn token stops working once the turn is over.
    let server = &run["server"];
    let status = reqwest::Client::new()
        .post(server["url"].as_str().unwrap())
        .header("authorization", server["headers"]["Authorization"].as_str().unwrap())
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, 401);

    let undo = w.button(OWNER, mark, "undo:");
    w.press(OWNER, &undo).await;
    assert!(w.google.lock().unwrap().live_events(&personal).is_empty());
    let mark = w.mark();
    w.press(OWNER, &undo).await;
    assert!(w.sent(OWNER, mark)[0].contains("Nothing to undo"));
}

#[tokio::test]
async fn deleting_needs_a_button_press_and_can_be_undone() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let created = w
        .chat(
            OWNER,
            "dentist monday 9",
            json!([["create_event", { "title": "Dentist", "category": "Health", "start": "2026-12-07T09:00" }]]),
        )
        .await;
    let ids =
        json!({ "calendar_id": created[0]["data"]["calendar_id"], "event_id": created[0]["data"]["event_id"] });
    let mark = w.mark();
    let results = w
        .chat(OWNER, "cancel the dentist", json!([["delete_event", ids]]))
        .await;
    assert_eq!(results[0]["status"], "needs_confirmation");
    let health = w.calendar("Health");
    assert_eq!(
        w.google.lock().unwrap().live_events(&health).len(),
        1,
        "nothing deleted yet"
    );

    let confirm = w.button(OWNER, mark, "ok:");
    let mark = w.mark();
    w.press(OWNER, &confirm).await;
    assert!(w.google.lock().unwrap().live_events(&health).is_empty());
    let undo = w.button(OWNER, mark, "undo:");
    // The next turn is told what the button did.
    w.chat(OWNER, "is it gone?", json!([])).await;
    let prompt = w.runs().last().unwrap()["prompt"].as_str().unwrap().to_string();
    assert!(prompt.contains("pressed Confirm, and it is done: Removed"), "{prompt}");
    w.press(OWNER, &undo).await;
    assert_eq!(w.google.lock().unwrap().live_events(&health).len(), 1);
}

#[tokio::test]
async fn undo_refuses_when_the_item_changed_since() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let mark = w.mark();
    w.chat(
        OWNER,
        "lunch",
        json!([["create_event", { "title": "Lunch", "category": "Personal", "start": "2026-12-07T12:00" }]]),
    )
    .await;
    let personal = w.calendar("Personal");
    w.google.lock().unwrap().events.get_mut(&personal).unwrap()[0]["etag"] = json!("edited-in-google");
    let undo = w.button(OWNER, mark, "undo:");
    let mark = w.mark();
    w.press(OWNER, &undo).await;
    assert!(w.sent(OWNER, mark)[0].contains("changed since"));
    assert_eq!(w.google.lock().unwrap().live_events(&personal).len(), 1);
}

#[tokio::test]
async fn events_with_guests_ask_before_changing() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let id = w.google.lock().unwrap().external_event(
        "me@example.com",
        "Planning",
        "2026-12-07T10:00:00-03:00",
        "2026-12-07T11:00:00-03:00",
    );
    w.google.lock().unwrap().events.get_mut("me@example.com").unwrap()[0]["attendees"] =
        json!([{ "email": "ana@example.com" }]);
    let mark = w.mark();
    let results = w
        .chat(OWNER, "move planning to 14h", json!([["update_event", { "calendar_id": "me@example.com", "event_id": id, "start": "2026-12-07T14:00" }]]))
        .await;
    assert_eq!(results[0]["status"], "needs_confirmation");
    let start = || w.google.lock().unwrap().live_events("me@example.com")[0]["start"]["dateTime"].clone();
    assert_eq!(start(), "2026-12-07T10:00:00-03:00");
    w.press(OWNER, &w.button(OWNER, mark, "ok:")).await;
    assert_eq!(start(), "2026-12-07T14:00:00-03:00");
}

#[tokio::test]
async fn event_reminders_fire_at_their_lead_times() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.chat(OWNER, "bob saturday 19h", json!([["create_event", { "title": "Bob's place", "category": "Personal", "start": "2026-12-05T19:00", "kind": "visit" }]]))
        .await;
    let mark = w.mark();
    scheduler::tick(&w.app).await.unwrap();
    assert!(!w.sent(OWNER, mark).iter().any(|t| t.contains("⏰")));
    // One day before.
    w.app.set_clock(ts("2026-12-04T22:00:30Z"));
    let mark = w.mark();
    scheduler::tick(&w.app).await.unwrap();
    assert!(
        w.sent(OWNER, mark).iter().any(|t| t.contains("Bob's place")),
        "{:?}",
        w.sent(OWNER, mark)
    );
    // One hour before.
    w.app.set_clock(ts("2026-12-05T21:00:30Z"));
    let mark = w.mark();
    scheduler::tick(&w.app).await.unwrap();
    assert!(w.sent(OWNER, mark).iter().any(|t| t.contains("⏰ Bob")));
    // Nothing repeats.
    let mark = w.mark();
    scheduler::tick(&w.app).await.unwrap();
    assert!(!w.sent(OWNER, mark).iter().any(|t| t.contains("⏰")));
}

#[tokio::test]
async fn task_reminders_follow_up_until_done() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.chat(OWNER, "send the report today at 17", json!([["create_task", { "title": "Send report", "category": "Work", "due_date": "2026-12-04", "due_time": "17:00" }]]))
        .await;
    let reminded = |mark| w.sent(OWNER, mark).iter().any(|t| t.contains("📌 Task: Send report"));
    // An hour before 17:00 local.
    w.app.set_clock(ts("2026-12-04T19:00:30Z"));
    let mark = w.mark();
    scheduler::tick(&w.app).await.unwrap();
    assert!(reminded(mark), "{:?}", w.sent(OWNER, mark));
    let mark_follow = w.mark();
    w.app.set_clock(ts("2026-12-04T22:01:00Z"));
    scheduler::tick(&w.app).await.unwrap();
    assert!(reminded(mark_follow), "gentle follow-up");

    let done = w.button(OWNER, mark, "rem:");
    assert!(done.ends_with(":done"));
    w.press(OWNER, &done).await;
    assert_eq!(w.google.lock().unwrap().all_tasks()[0]["status"], "completed");
    let mark = w.mark();
    w.app.set_clock(ts("2026-12-05T12:01:00Z"));
    scheduler::tick(&w.app).await.unwrap();
    assert!(!reminded(mark), "no more nagging");
}

#[tokio::test]
async fn completing_a_task_in_google_advances_its_routine() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.chat(OWNER, "change the filter every 3 months", json!([["add_routine", { "title": "Change filter", "category": "Home", "mode": "after_done", "every": 3, "unit": "month", "first_due": "2026-12-10" }]]))
        .await;
    {
        let mut google = w.google.lock().unwrap();
        let list = google.tasklists.iter().find(|l| l.1 == "Home").unwrap().0.clone();
        google.tasks.get_mut(&list).unwrap()[0]["status"] = json!("completed");
    }
    scheduler::sync_all(&w.app).await.unwrap();
    scheduler::sync_all(&w.app).await.unwrap();
    let open: Vec<Value> = w
        .google
        .lock()
        .unwrap()
        .all_tasks()
        .into_iter()
        .filter(|t| t["status"] != "completed")
        .collect();
    assert_eq!(open.len(), 1);
    // Counted from the day it was done.
    assert_eq!(open[0]["due"], "2027-03-04T00:00:00.000Z");
}

#[tokio::test]
async fn outside_changes_are_reported_and_own_changes_are_not() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.chat(OWNER, "bob saturday 19h", json!([["create_event", { "title": "Bob's place", "category": "Personal", "start": "2026-12-05T19:00", "repeat": null }]]))
        .await;
    let mark = w.mark();
    scheduler::sync_all(&w.app).await.unwrap();
    scheduler::tick(&w.app).await.unwrap();
    assert!(
        w.sent(OWNER, mark)
            .iter()
            .all(|t| !t.contains("⚠️") && !t.contains("🔁")),
        "{:?}",
        w.sent(OWNER, mark)
    );

    let id = w.google.lock().unwrap().external_event(
        "me@example.com",
        "Work dinner",
        "2026-12-05T19:30:00-03:00",
        "2026-12-05T21:00:00-03:00",
    );
    let mark = w.mark();
    scheduler::sync_all(&w.app).await.unwrap();
    scheduler::tick(&w.app).await.unwrap();
    let sent = w.sent(OWNER, mark);
    assert!(
        sent.iter().any(|t| t.contains("overlaps") && t.contains("Work dinner")),
        "{sent:?}"
    );

    w.google.lock().unwrap().events.get_mut("me@example.com").unwrap()[0]["start"] =
        json!({ "dateTime": "2026-12-08T19:30:00-03:00" });
    w.google.lock().unwrap().events.get_mut("me@example.com").unwrap()[0]["end"] =
        json!({ "dateTime": "2026-12-08T21:00:00-03:00" });
    let mark = w.mark();
    scheduler::sync_all(&w.app).await.unwrap();
    scheduler::tick(&w.app).await.unwrap();
    assert!(w.sent(OWNER, mark).iter().any(|t| t.contains("moved")));

    w.google
        .lock()
        .unwrap()
        .events
        .get_mut("me@example.com")
        .unwrap()
        .retain(|e| e["id"] != id.as_str());
    let mark = w.mark();
    scheduler::sync_all(&w.app).await.unwrap();
    scheduler::tick(&w.app).await.unwrap();
    assert!(
        w.sent(OWNER, mark)
            .iter()
            .any(|t| t.contains("removed from your calendar"))
    );
}

#[tokio::test]
async fn an_event_moved_in_google_moves_its_reminder() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.chat(OWNER, "dentist monday 9", json!([["create_event", { "title": "Dentist", "category": "Health", "start": "2026-12-07T09:00", "remind": ["1h"] }]]))
        .await;
    let health = w.calendar("Health");
    {
        let mut google = w.google.lock().unwrap();
        let event = &mut google.events.get_mut(&health).unwrap()[0];
        event["start"] = json!({ "dateTime": "2026-12-09T15:00:00-03:00" });
        event["end"] = json!({ "dateTime": "2026-12-09T16:00:00-03:00" });
    }
    scheduler::sync_all(&w.app).await.unwrap();
    let (fire_at,): (i64,) = sqlx::query_as("SELECT fire_at FROM reminders WHERE kind = 'event'")
        .fetch_one(&w.app.db)
        .await
        .unwrap();
    assert_eq!(fire_at, ts("2026-12-09T17:00:00Z"));
}

#[tokio::test]
async fn tentative_plans_are_confirmed_by_button() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.chat(OWNER, "bob might have me over on the 11th", json!([["create_event", { "title": "Bob's place", "category": "Personal", "start": "2026-12-11T19:00", "tentative": true, "remind": [] }]]))
        .await;
    let personal = w.calendar("Personal");
    assert_eq!(
        w.google.lock().unwrap().live_events(&personal)[0]["summary"],
        "? Bob's place"
    );
    // Two days before, at 10:00.
    w.app.set_clock(ts("2026-12-09T13:00:30Z"));
    let mark = w.mark();
    scheduler::tick(&w.app).await.unwrap();
    let yes = w.button(OWNER, mark, "rem:");
    assert!(yes.ends_with(":yes"));
    w.press(OWNER, &yes).await;
    let event = w.google.lock().unwrap().live_events(&personal)[0].clone();
    assert_eq!(event["summary"], "Bob's place");
    assert_eq!(event["status"], "confirmed");
}

#[tokio::test]
async fn someday_waiting_notes_and_lists() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let results = w
        .chat(
            OWNER,
            "several things",
            json!([
                ["add_someday", { "title": "Go to the dentist", "window_start": "2027-01-01", "window_end": "2027-01-31", "window_label": "January" }],
                ["add_waiting", { "what": "contract from Ana", "who": "Ana" }],
                ["save_note", { "title": "Mom's wifi", "body": "password is café-123" }],
                ["search_notes", { "query": "wifi password" }],
                ["add_to_list", { "list": "shopping", "items": ["milk", "eggs"] }],
                ["add_preference", { "text": "No meetings before 10" }],
                ["save_person", { "name": "Bob", "relation": "friend", "birthday": "12-06" }],
                ["get_agenda", { "from": "2026-12-04", "to": "2026-12-10" }],
            ]),
        )
        .await;
    assert_eq!(results[3][0]["title"], "Mom's wifi");
    assert_eq!(results[7]["birthdays"][0][1], "Bob");
    assert_eq!(results[7]["preferences"][0], "No meetings before 10");

    let mark = w.mark();
    for command in [
        "/someday",
        "/waiting",
        "/notes wifi",
        "/lists",
        "/today",
        "/week",
        "/tasks",
        "/status",
        "/settings",
        "/help",
    ] {
        w.say(OWNER, command).await;
    }
    let sent = w.sent(OWNER, mark).join("\n");
    for expected in [
        "Go to the dentist",
        "contract from Ana",
        "café-123",
        "☐ milk",
        "Bob's birthday",
        "<b>Settings</b>",
    ] {
        assert!(sent.contains(expected), "missing {expected} in {sent}");
    }
    let mark = w.mark();
    w.say(OWNER, "/export").await;
    assert!(
        w.telegram.lock().unwrap().calls[mark..]
            .iter()
            .any(|(m, _)| m == "senddocument")
    );

    // The window opens.
    w.app.set_clock(ts("2027-01-01T13:00:00Z"));
    let mark = w.mark();
    scheduler::tick(&w.app).await.unwrap();
    assert!(w.sent(OWNER, mark).iter().any(|t| t.contains("Go to the dentist")));
    let drop = w
        .buttons(OWNER, mark)
        .into_iter()
        .find(|b| b.starts_with("some:") && b.ends_with(":drop"))
        .unwrap();
    w.press(OWNER, &drop).await;
    let (status,): (String,) = sqlx::query_as("SELECT status FROM someday")
        .fetch_one(&w.app.db)
        .await
        .unwrap();
    assert_eq!(status, "dropped");
}

#[tokio::test]
async fn one_user_cannot_touch_anothers_data() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.onboard(FRIEND, "sk-ant-api03-friendkey_123456").await;
    let mark = w.mark();
    w.chat(
        OWNER,
        "remind me and save a note",
        json!([
            ["add_reminder", { "title": "Secret thing", "at": "2026-12-04T11:00" }],
            ["save_note", { "title": "Private", "body": "mine" }],
            ["delete_note", { "id": "$1.data.id" }],
        ]),
    )
    .await;
    let undo = w.button(OWNER, mark, "undo:");
    let confirm = w.button(OWNER, mark, "ok:");
    let (reminder,): (i64,) = sqlx::query_as("SELECT id FROM reminders")
        .fetch_one(&w.app.db)
        .await
        .unwrap();

    w.press(FRIEND, &undo).await;
    w.press(FRIEND, &confirm).await;
    w.press(FRIEND, &format!("rem:{reminder}:done")).await;
    let results = w
        .chat(
            FRIEND,
            "what do you have?",
            json!([["search_notes", { "query": "" }], ["list_reminders", {}]]),
        )
        .await;
    assert_eq!(results[0], json!([]));
    assert_eq!(results[1], json!([]));

    let (notes,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM notes")
        .fetch_one(&w.app.db)
        .await
        .unwrap();
    let (status,): (String,) = sqlx::query_as("SELECT status FROM reminders")
        .fetch_one(&w.app.db)
        .await
        .unwrap();
    assert_eq!((notes, status.as_str()), (1, "pending"));
}

#[tokio::test]
async fn a_usage_limit_keeps_the_message_for_retry() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.plan(json!({ "fail": "You've hit your limit · resets 5pm" }));
    let mark = w.mark();
    w.say(OWNER, "remember that I like tea").await;
    w.settle().await;
    assert!(w.sent(OWNER, mark).iter().any(|t| t.contains("usage limit")));
    let retry = w.button(OWNER, mark, "retry:");
    w.plan(json!({ "reply": "Noted." }));
    let mark = w.mark();
    w.press(OWNER, &retry).await;
    w.settle().await;
    assert_eq!(w.sent(OWNER, mark), ["Noted."]);
    assert!(
        w.runs().last().unwrap()["prompt"]
            .as_str()
            .unwrap()
            .contains("I like tea")
    );
}

#[tokio::test]
async fn a_burst_is_answered_as_one_turn_with_forward_context() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.app.set_settle_ms(400);
    w.plan(json!({ "reply": "Got it." }));
    let before = w.runs().len();
    w.message(
        OWNER,
        json!({ "text": "dinner thursday?", "forward_origin": { "type": "hidden_user", "sender_user_name": "Ana", "date": 0 } }),
    )
    .await;
    w.say(OWNER, "add that").await;
    w.settle().await;
    let runs = w.runs();
    assert_eq!(runs.len(), before + 1);
    let prompt = runs.last().unwrap()["prompt"].as_str().unwrap();
    assert!(prompt.contains("[Forwarded message from Ana]\ndinner thursday?") && prompt.contains("add that"));
}

#[tokio::test]
async fn the_second_turn_resumes_the_session() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.chat(OWNER, "hi", json!([])).await;
    w.chat(OWNER, "hi again", json!([])).await;
    let runs = w.runs();
    let args = |i: usize| runs[runs.len() - i]["args"].to_string();
    assert!(args(2).contains("--session-id"));
    assert!(args(1).contains("--resume"));
}

#[tokio::test]
async fn the_briefing_is_sent_once_a_day() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.chat(
        OWNER,
        "gym monday",
        json!([["create_event", { "title": "Gym", "category": "Health", "start": "2026-12-04T18:00" }]]),
    )
    .await;
    // The fake only follows its plan for runs with tools, so a briefing gets the default reply.
    w.app.set_clock(ts("2026-12-05T11:00:30Z"));
    let mark = w.mark();
    scheduler::tick(&w.app).await.unwrap();
    for _ in 0..100 {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        if !w.sent(OWNER, mark).is_empty() {
            break;
        }
    }
    assert_eq!(w.sent(OWNER, mark), ["OK"]);
    // Once a day.
    let runs = w.runs().len();
    scheduler::tick(&w.app).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(w.runs().len(), runs);
}

#[tokio::test]
async fn settings_changed_by_chat_can_be_undone() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let mark = w.mark();
    w.chat(
        OWNER,
        "stop the alerts",
        json!([["change_setting", { "name": "alerts", "value": "off" }]]),
    )
    .await;
    assert!(!w.user(OWNER).await.settings.alerts);
    w.press(OWNER, &w.button(OWNER, mark, "undo:")).await;
    assert!(w.user(OWNER).await.settings.alerts);
}

#[tokio::test]
async fn category_calendars_stay_ticked_and_are_recreated_if_lost() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let user = w.user(OWNER).await;
    let calendars = taskobot::domain::categories::calendars(&w.app, user.id).await.unwrap();
    let index = calendars.iter().position(|c| c.summary == "Work").unwrap();
    w.press(OWNER, &format!("cal:{index}")).await;
    assert!(taskobot::domain::categories::calendars(&w.app, user.id).await.unwrap()[index].selected);

    let lost = w.calendar("Work");
    w.google.lock().unwrap().calendars.retain(|c| c.0 != lost);
    let mark = w.mark();
    w.press(OWNER, "conn:google").await;
    assert_eq!(w.google_callback(mark).await, 200);
    assert_ne!(w.calendar("Work"), lost);
}

#[tokio::test]
async fn a_moved_series_is_reported_once() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let occurrence = |day: u32, hour: u32| {
        json!({ "id": format!("gym_{day}"), "recurringEventId": "gym", "summary": "Gym", "etag": "1", "status": "confirmed",
            "start": { "dateTime": format!("2026-12-{day:02}T{hour:02}:00:00-03:00") },
            "end": { "dateTime": format!("2026-12-{day:02}T{:02}:00:00-03:00", hour + 1) } })
    };
    w.google
        .lock()
        .unwrap()
        .events
        .insert("me@example.com".into(), vec![occurrence(7, 18), occurrence(14, 18)]);
    scheduler::sync_all(&w.app).await.unwrap();
    scheduler::tick(&w.app).await.unwrap();
    w.google
        .lock()
        .unwrap()
        .events
        .insert("me@example.com".into(), vec![occurrence(7, 7), occurrence(14, 7)]);
    let mark = w.mark();
    scheduler::sync_all(&w.app).await.unwrap();
    scheduler::tick(&w.app).await.unwrap();
    let moved: Vec<_> = w
        .sent(OWNER, mark)
        .into_iter()
        .filter(|t| t.contains("moved"))
        .collect();
    assert_eq!(moved.len(), 1, "{moved:?}");
}

#[tokio::test]
async fn messages_survive_a_restart() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.onboard(FRIEND, "sk-ant-api03-friendkey_123456").await;
    // As left behind by a crash: one turn half done, one message not yet started.
    for (who, text, status) in [(OWNER, "half done", "working"), (FRIEND, "still waiting", "queued")] {
        sqlx::query("INSERT INTO inbox (user_id, text, status, created_at) VALUES (?, ?, ?, ?)")
            .bind(w.user(who).await.id)
            .bind(text)
            .bind(status)
            .bind(ts(NOW))
            .execute(&w.app.db)
            .await
            .unwrap();
    }
    w.plan(json!({ "reply": "Back." }));
    let mark = w.mark();
    taskobot::telegram::queue::resume(&w.app).await.unwrap();
    w.settle().await;
    // The queued message is answered; the interrupted one is not repeated without being asked.
    assert_eq!(w.sent(FRIEND, mark), ["Back."]);
    let retry = w.button(OWNER, mark, "retry:");
    assert!(!w.sent(OWNER, mark).contains(&"Back.".to_string()));
    let mark = w.mark();
    w.press(OWNER, &retry).await;
    w.settle().await;
    assert_eq!(w.sent(OWNER, mark), ["Back."]);
    assert!(
        w.runs().last().unwrap()["prompt"]
            .as_str()
            .unwrap()
            .contains("half done")
    );
}

#[tokio::test]
async fn changes_to_the_bots_own_data_can_be_undone() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let mark = w.mark();
    w.chat(
        OWNER,
        "shopping and a note",
        json!([["add_to_list", { "list": "shopping", "items": ["milk"] }], ["save_note", { "title": "Gate", "body": "code 12" }]]),
    )
    .await;
    w.press(OWNER, &w.button(OWNER, mark, "undo:")).await;
    for table in ["list_items", "notes"] {
        let (n,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
            .fetch_one(&w.app.db)
            .await
            .unwrap();
        assert_eq!(n, 0, "{table}");
    }
}

#[tokio::test]
async fn the_pages_google_requires_are_public() {
    use tower::ServiceExt;
    let w = World::new().await;
    for (path, expected) in [("/", "/privacy"), ("/privacy", "Limited Use")] {
        let request = axum::http::Request::get(path).body(axum::body::Body::empty()).unwrap();
        let response = taskobot::http::router(w.app.clone()).oneshot(request).await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        let body = axum::body::to_bytes(response.into_body(), 100_000).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains(expected), "{path}");
    }
}
