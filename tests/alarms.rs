mod common;

use common::{pushover::KEY, *};
use serde_json::json;
use taskobot::scheduler;

/// Onboarded, with alarms connected and the test ring forgotten.
async fn ready() -> World {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.say(OWNER, KEY).await;
    w.pushover.lock().unwrap().rings.clear();
    w
}

async fn at(w: &World, time: &str) {
    w.app.set_clock(ts(time));
    scheduler::tick(&w.app).await.unwrap();
}

fn rings(w: &World) -> Vec<String> {
    let pushover = w.pushover.lock().unwrap();
    pushover.rings.iter().map(|r| r["message"].clone()).collect()
}

async fn reminder_id(w: &World, kind: &str) -> i64 {
    let (id,): (i64,) = sqlx::query_as("SELECT id FROM reminders WHERE kind = ? ORDER BY id DESC LIMIT 1")
        .bind(kind)
        .fetch_one(&w.app.db)
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn pasting_a_key_connects_without_the_model_seeing_it() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let mark = w.mark();
    w.say(OWNER, "/alarm").await;
    assert!(w.sent(OWNER, mark).join("\n").contains("User Key"));

    let runs = w.runs().len();
    let mark = w.mark();
    w.say(OWNER, KEY).await;
    w.settle().await;
    let calls = w.telegram.lock().unwrap().calls[mark..].to_vec();
    assert!(calls.iter().any(|(m, _)| m == "deletemessage"));
    assert!(w.sent(OWNER, mark).join("\n").contains("connected"));
    assert_eq!(w.runs().len(), runs, "the key never reached Claude");
    {
        let pushover = w.pushover.lock().unwrap();
        assert_eq!(pushover.rings[0]["priority"], "2");
        assert_eq!(pushover.rings[0]["token"], "PUSHOVERSECRET");
    }
    let (stored,): (Vec<u8>,) = sqlx::query_as("SELECT data FROM credentials WHERE kind = 'pushover'")
        .fetch_one(&w.app.db)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&stored).contains(KEY));

    w.say(OWNER, "/alarm off").await;
    let mark = w.mark();
    w.say(OWNER, &"z9".repeat(15)).await;
    assert!(w.sent(OWNER, mark).join("\n").contains("didn't accept"));
}

#[tokio::test]
async fn an_alarm_rings_at_night_until_answered() {
    let w = ready().await;
    w.chat(
        OWNER,
        "wake me",
        json!([["add_reminder", { "title": "Wake up", "at": "2026-12-05T06:40", "alarm": true }]]),
    )
    .await;
    let mark = w.mark();
    // 06:40 in São Paulo, inside quiet hours.
    at(&w, "2026-12-05T09:40:20Z").await;
    assert_eq!(rings(&w).len(), 1);
    assert!(rings(&w)[0].contains("Wake up"));
    at(&w, "2026-12-05T09:41:00Z").await;
    assert_eq!(rings(&w).len(), 1, "Pushover repeats it; the bot does not");

    let id = reminder_id(&w, "custom").await;
    assert!(w.buttons(OWNER, mark).contains(&format!("rem:{id}:10m")));
    w.press(OWNER, &format!("rem:{id}:10m")).await;
    assert_eq!(w.pushover.lock().unwrap().cancelled, ["receipt1"]);
    at(&w, "2026-12-05T09:52:00Z").await;
    assert_eq!(rings(&w).len(), 2);
    w.press(OWNER, &format!("rem:{id}:done")).await;
    assert_eq!(w.pushover.lock().unwrap().cancelled, ["receipt1", "receipt2"]);
}

#[tokio::test]
async fn an_event_rings_only_at_the_chosen_lead_time() {
    let w = ready().await;
    let made = w
        .chat(
            OWNER,
            "flight",
            json!([["create_event", { "title": "Flight", "calendar": "Personal", "kind": "travel",
                "start": "2026-12-08T15:00", "alarm": ["2h"] }]]),
        )
        .await;
    assert!(made[0]["data"]["alarm_warning"].is_null(), "{made:?}");
    at(&w, "2026-12-07T18:00:30Z").await; // a day before
    at(&w, "2026-12-08T15:00:30Z").await; // three hours before
    assert!(rings(&w).is_empty());
    at(&w, "2026-12-08T16:00:30Z").await; // two hours before
    assert_eq!(rings(&w).len(), 1);
    assert!(rings(&w)[0].contains("Flight"));

    // Changing it afterwards: the alarm moves, and the other reminders stay.
    w.app.set_clock(ts(NOW));
    let (calendar, event) = (&made[0]["data"]["calendar_id"], &made[0]["data"]["event_id"]);
    w.chat(
        OWNER,
        "ring 4h before instead",
        json!([["update_event", { "calendar_id": calendar, "event_id": event, "alarm": ["4h"] }]]),
    )
    .await;
    let pending: Vec<(i64, bool)> = sqlx::query_as(
        "SELECT offset_min, alarm FROM reminders WHERE kind = 'event' AND status = 'pending' ORDER BY offset_min",
    )
    .fetch_all(&w.app.db)
    .await
    .unwrap();
    assert_eq!(pending, [(180, false), (240, true), (1440, false)]);
}

#[tokio::test]
async fn nothing_is_promised_when_alarms_cannot_ring() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.plan(json!({ "reply": "Send /alarm first.", "calls": [
        ["add_reminder", { "title": "x", "at": "2026-12-05T06:40", "alarm": true }],
        ["create_event", { "title": "x", "calendar": "Personal", "start": "2026-12-08T15:00", "alarm": ["1h"] }],
    ] }));
    w.say(OWNER, "wake me").await;
    w.settle().await;
    let run = w.runs().last().unwrap().clone();
    assert!(run["prompt"].as_str().unwrap().contains("Phone alarms: not connected"));
    for result in run["results"].as_array().unwrap() {
        assert_eq!(result["error"], true, "{result}");
    }
    assert!(w.google.lock().unwrap().all_live_events().is_empty());
}

#[tokio::test]
async fn a_failed_ring_is_said_and_a_very_late_one_is_not_attempted() {
    let w = ready().await;
    w.chat(
        OWNER,
        "two alarms",
        json!([
            ["add_reminder", { "title": "Pills", "at": "2026-12-04T11:00", "alarm": true }],
            ["add_reminder", { "title": "Bread", "at": "2026-12-04T12:00", "alarm": true }],
        ]),
    )
    .await;
    w.pushover.lock().unwrap().failing = true;
    let mark = w.mark();
    at(&w, "2026-12-04T14:00:10Z").await;
    let sent = w.sent(OWNER, mark).join("\n");
    assert!(sent.contains("Pills") && sent.contains("couldn't ring"), "{sent}");

    w.pushover.lock().unwrap().failing = false;
    let mark = w.mark();
    at(&w, "2026-12-04T17:00:00Z").await; // two hours after the second one
    assert!(w.sent(OWNER, mark).join("\n").contains("Bread"));
    assert!(rings(&w).is_empty());
}

#[tokio::test]
async fn a_server_without_pushover_says_so() {
    let w = World::configured(|cfg| cfg.pushover_token = None).await;
    w.onboard(OWNER, TOKEN).await;
    let mark = w.mark();
    w.say(OWNER, "/alarm").await;
    assert!(w.sent(OWNER, mark).join("\n").contains("PUSHOVER_TOKEN"));
}
