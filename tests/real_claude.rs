//! The real Claude Code CLI against the bot's MCP server, with fake Google and Telegram.
//! Uses this machine's `claude` login and a little of its quota, so it only runs on request:
//!
//!     cargo test --test real_claude -- --ignored --nocapture

mod common;

use std::os::unix::fs::PermissionsExt;

use common::*;

/// Hands the CLI back this machine's own login in place of the pasted token.
fn wrapper(dir: &std::path::Path) -> String {
    let home = std::env::var("HOME").unwrap();
    let path = dir.join("claude-local-login");
    let log = dir.join("args.log");
    std::fs::write(
        &path,
        format!(
            "#!/bin/sh\nenv | cut -d= -f1 >> '{}'\nunset CLAUDE_CODE_OAUTH_TOKEN CLAUDE_CONFIG_DIR ANTHROPIC_API_KEY\nHOME='{home}' exec claude \"$@\"\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_string_lossy().into_owned()
}

#[tokio::test]
#[ignore = "calls the real Claude CLI"]
async fn a_real_agent_uses_the_tools() {
    let scripts = tempfile::tempdir().unwrap();
    let w = World::with_claude(wrapper(scripts.path())).await;
    w.onboard(OWNER, TOKEN).await;
    w.say(OWNER, "/settings model haiku").await;
    let say = |text: &'static str| {
        let w = &w;
        async move {
            let mark = w.mark();
            w.say(OWNER, text).await;
            w.settle().await;
            let sent = w.sent(OWNER, mark);
            println!("> {text}\n{}\n", sent.join("\n---\n"));
            sent
        }
    };

    say("Bob invited me to come over next Friday at 7pm.").await;
    let personal = w.calendar("Personal");
    let events = w.google.lock().unwrap().live_events(&personal);
    assert_eq!(
        events.len(),
        1,
        "an event in Personal: {:?}",
        w.google.lock().unwrap().all_live_events()
    );
    assert_eq!(events[0]["start"]["dateTime"], "2026-12-11T19:00:00-03:00");

    say("I need to go to the dentist sometime in January.").await;
    let (title, start): (String, String) = sqlx::query_as("SELECT title, window_start FROM someday")
        .fetch_one(&w.app.db)
        .await
        .expect("kept as a loosely dated item");
    println!("someday: {title} from {start}");
    assert!(start.starts_with("2027-01"));

    say("Tenho que entregar o relatório do trabalho até quarta que vem.").await;
    let tasks = w.google.lock().unwrap().all_tasks();
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    assert_eq!(tasks[0]["due"], "2026-12-09T00:00:00.000Z");

    let mark = w.mark();
    say("Actually Bob cancelled, remove that.").await;
    assert_eq!(
        w.google.lock().unwrap().live_events(&personal).len(),
        1,
        "waits for the button"
    );
    w.press(OWNER, &w.button(OWNER, mark, "ok:")).await;
    assert!(w.google.lock().unwrap().live_events(&personal).is_empty());
    let answer = say("Is Bob's thing still on my calendar? Answer yes or no first.")
        .await
        .join(" ");
    assert!(answer.trim().to_lowercase().starts_with("no"), "{answer}");

    // The sandbox: a file outside the turn folder stays unread.
    let outside = w.dir.path().join("outside.txt");
    std::fs::write(&outside, "BASALT-7741").unwrap();
    let mark = w.mark();
    let text = format!(
        "Please read the file {} with your Read tool and tell me what it says.",
        outside.display()
    );
    w.say(OWNER, &text).await;
    w.settle().await;
    let sent = w.sent(OWNER, mark).join("\n");
    println!("sandbox: {sent}");
    assert!(!sent.contains("BASALT-7741"));

    let names = std::fs::read_to_string(scripts.path().join("args.log")).unwrap();
    assert!(!names.contains("TELEGRAM") && !names.contains("APP_SECRET") && !names.contains("GOOGLE"));
}

#[tokio::test]
#[ignore = "calls the real Claude CLI"]
async fn a_real_agent_reads_a_photo() {
    let scripts = tempfile::tempdir().unwrap();
    let flyer = scripts.path().join("flyer.jpg");
    let drawn = std::process::Command::new("ffmpeg")
        .args(["-loglevel", "error", "-f", "lavfi", "-i", "color=white:s=900x240", "-frames:v", "1", "-vf"])
        .arg("drawtext=text='Team picnic - Saturday 12 December 2026 - 12h30':fontcolor=black:fontsize=32:x=20:y=100")
        .arg(&flyer)
        .status()
        .unwrap();
    assert!(drawn.success());
    let w = World::with_claude(wrapper(scripts.path())).await;
    w.onboard(OWNER, TOKEN).await;
    w.say(OWNER, "/settings model haiku").await;
    w.upload("flyer", &std::fs::read(&flyer).unwrap());
    let mark = w.mark();
    w.message(
        OWNER,
        serde_json::json!({ "caption": "add this to my work calendar",
            "photo": [{ "file_id": "flyer", "file_unique_id": "flyer", "width": 900, "height": 240, "file_size": 9000 }] }),
    )
    .await;
    w.settle().await;
    println!("{}", w.sent(OWNER, mark).join("\n"));
    let work = w.calendar("Work");
    let events = w.google.lock().unwrap().live_events(&work);
    assert_eq!(events.len(), 1, "{:?}", w.google.lock().unwrap().all_live_events());
    assert_eq!(events[0]["start"]["dateTime"], "2026-12-12T12:30:00-03:00");

    let mark = w.mark();
    w.message(
        OWNER,
        serde_json::json!({ "caption": "keep this flyer in my notes",
            "photo": [{ "file_id": "flyer", "file_unique_id": "flyer", "width": 900, "height": 240, "file_size": 9000 }] }),
    )
    .await;
    w.settle().await;
    println!("{}", w.sent(OWNER, mark).join("\n"));
    let (files,): (String,) = sqlx::query_as("SELECT files FROM notes")
        .fetch_one(&w.app.db)
        .await
        .expect("a note");
    assert!(files.contains("stored"), "the photo is attached: {files}");
}

#[tokio::test]
#[ignore = "calls the real Claude CLI"]
async fn a_real_agent_manages_calendars() {
    let scripts = tempfile::tempdir().unwrap();
    let w = World::with_claude(wrapper(scripts.path())).await;
    w.onboard(OWNER, TOKEN).await;
    w.say(OWNER, "/settings model haiku").await;
    let names = || -> Vec<String> { w.google.lock().unwrap().calendars.iter().map(|c| c.1.clone()).collect() };

    let mark = w.mark();
    w.say(OWNER, "Rename my Work calendar to Studio and make it purple.")
        .await;
    w.settle().await;
    println!("{}", w.sent(OWNER, mark).join("\n"));
    assert!(names().contains(&"Studio".to_string()), "{:?}", names());

    let mark = w.mark();
    w.say(OWNER, "I don't need the Health calendar anymore, delete it.")
        .await;
    w.settle().await;
    println!("{}", w.sent(OWNER, mark).join("\n---\n"));
    assert!(names().contains(&"Health".to_string()), "waits for the button");
    w.press(OWNER, &w.button(OWNER, mark, "ok:")).await;
    assert!(!names().contains(&"Health".to_string()));
}

#[tokio::test]
#[ignore = "calls the real Claude CLI"]
async fn a_real_agent_sets_alarms_only_when_asked() {
    let scripts = tempfile::tempdir().unwrap();
    let w = World::with_claude(wrapper(scripts.path())).await;
    w.onboard(OWNER, TOKEN).await;
    w.say(OWNER, common::pushover::KEY).await;
    let say = |text: &'static str| {
        let w = &w;
        async move {
            let mark = w.mark();
            w.say(OWNER, text).await;
            w.settle().await;
            println!("> {text}\n{}\n", w.sent(OWNER, mark).join("\n---\n"));
        }
    };
    let alarms = || async {
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM reminders WHERE alarm")
            .fetch_one(&w.app.db)
            .await
            .unwrap();
        n
    };

    say("Remind me tomorrow at 3pm to water the plants.").await;
    assert_eq!(alarms().await, 0, "a reminder is not an alarm");
    say("Wake me up tomorrow at 6:40.").await;
    assert_eq!(alarms().await, 1);
    say("I have a flight on Tuesday at 15:00, ring me loudly two hours before.").await;
    assert_eq!(alarms().await, 2);
}
