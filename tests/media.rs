mod common;

use common::*;
use serde_json::json;

fn document(id: &str, name: &str, size: u32) -> serde_json::Value {
    json!({ "document": { "file_id": id, "file_unique_id": id, "file_name": name, "file_size": size } })
}

#[tokio::test]
async fn photos_and_documents_reach_the_agent_and_are_removed_afterwards() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.plan(json!({ "reply": "Seen." }));
    w.upload("invite", b"BEGIN:VCALENDAR\nSUMMARY:Wedding\nEND:VCALENDAR");
    w.upload("pic", b"not really a jpeg");
    w.app.set_settle_ms(400);
    let before = w.runs().len();
    w.message(OWNER, document("invite", "invite.ics", 60)).await;
    w.message(
        OWNER,
        json!({ "caption": "add this flyer", "photo": [{ "file_id": "pic", "file_unique_id": "pic", "width": 10, "height": 10, "file_size": 17 }] }),
    )
    .await;
    w.settle().await;
    let runs = w.runs();
    assert_eq!(runs.len(), before + 1);
    let run = runs.last().unwrap();
    let prompt = run["prompt"].as_str().unwrap();
    assert!(
        prompt.contains("SUMMARY:Wedding"),
        "calendar files are inlined: {prompt}"
    );
    assert!(prompt.contains("add this flyer"));
    let files = run["files"].as_object().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files.values().next().unwrap(), "not really a jpeg");

    // Nothing is left behind.
    let user = w.user(OWNER).await;
    for folder in ["inbox", "work"] {
        let left = std::fs::read_dir(w.app.cfg.user_dir(user.id).join(folder))
            .unwrap()
            .count();
        assert_eq!(left, 0, "{folder}");
    }
}

#[tokio::test]
async fn oversized_files_are_refused() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    let mark = w.mark();
    w.message(OWNER, document("big", "movie.mp4", 30 * 1024 * 1024)).await;
    assert!(w.sent(OWNER, mark)[0].contains("20 MB"));
}

#[tokio::test]
async fn voice_notes_are_transcribed_and_echoed() {
    // Stand-ins for ffmpeg and whisper.cpp.
    let scripts = tempfile::tempdir().unwrap();
    let whisper = scripts.path().join("whisper");
    std::fs::write(&whisper, "#!/bin/sh\necho ' comprar leite amanhã '\n").unwrap();
    std::fs::set_permissions(&whisper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let w = World::configured(|cfg| {
        cfg.ffmpeg_bin = "true".into();
        cfg.whisper_bin = whisper.to_string_lossy().into_owned();
    })
    .await;
    std::fs::create_dir_all(w.dir.path().join("models")).unwrap();
    std::fs::write(w.dir.path().join("models/ggml-none.bin"), b"model").unwrap();
    w.onboard(OWNER, TOKEN).await;
    w.plan(json!({ "reply": "Anotado." }));
    w.upload("voice", b"ogg");
    let mark = w.mark();
    w.message(OWNER, json!({ "voice": { "file_id": "voice", "file_unique_id": "voice", "duration": 2, "file_size": 3, "mime_type": "audio/ogg" } }))
        .await;
    w.settle().await;
    let sent = w.sent(OWNER, mark);
    assert_eq!(sent, ["🎙 Heard: comprar leite amanhã", "Anotado."]);
    assert!(
        w.runs().last().unwrap()["prompt"]
            .as_str()
            .unwrap()
            .contains("comprar leite amanhã")
    );
}

#[tokio::test]
async fn a_file_kept_with_a_note_can_be_sent_back_and_is_pruned_when_unused() {
    let w = World::new().await;
    w.onboard(OWNER, TOKEN).await;
    w.upload("card", b"policy 123");
    w.plan(json!({ "reply": "Kept.", "calls": [
        ["save_note", { "title": "Insurance", "body": "card", "attach": ["$file0"] }],
    ] }));
    w.message(OWNER, document("card", "card.pdf", 10)).await;
    w.settle().await;
    let folder = w.app.cfg.user_dir(w.user(OWNER).await.id).join("files");
    let stored = std::fs::read_dir(&folder)
        .unwrap()
        .next()
        .expect("a kept file")
        .unwrap()
        .path();
    assert_eq!(std::fs::read(&stored).unwrap(), b"policy 123");

    let mark = w.mark();
    let results = w
        .chat(
            OWNER,
            "send me my insurance card",
            json!([
                ["search_notes", { "query": "insurance" }],
                ["send_note_files", { "id": "$0.0.id" }],
                ["open_note_files", { "id": "$0.0.id" }],
            ]),
        )
        .await;
    assert_eq!(results[0][0]["files"], json!(["card.pdf"]));
    assert!(results[2][0].as_str().unwrap().ends_with("card.pdf"));
    let sent = w.telegram.lock().unwrap().calls[mark..]
        .iter()
        .find(|(m, _)| m == "senddocument")
        .map(|(_, b)| b["raw"].as_str().unwrap().to_string())
        .expect("the file was sent");
    assert!(sent.contains("card.pdf") && sent.contains("policy 123"));

    // Another user cannot reach it, and a path outside the turn folder cannot be attached.
    w.onboard(FRIEND, "sk-ant-api03-friendkey_123456").await;
    for call in [
        json!(["send_note_files", { "id": results[0][0]["id"] }]),
        json!(["save_note", { "title": "x", "body": "x", "attach": ["../../../taskobot.db"] }]),
    ] {
        w.plan(json!({ "calls": [call], "reply": "No." }));
        w.say(FRIEND, "try").await;
        w.settle().await;
        assert_eq!(w.runs().last().unwrap()["results"][0]["error"], true);
    }

    // Still needed while the note exists; removed once nothing refers to it.
    let age = || {
        let file = std::fs::File::options().write(true).open(&stored).unwrap();
        file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7200))
            .unwrap();
    };
    age();
    taskobot::domain::attachments::prune(&w.app).await.unwrap();
    assert!(stored.exists());
    for sql in ["DELETE FROM notes", "DELETE FROM journal"] {
        sqlx::query(sql).execute(&w.app.db).await.unwrap();
    }
    taskobot::domain::attachments::prune(&w.app).await.unwrap();
    assert!(!stored.exists());
}
