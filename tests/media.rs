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
    let fake = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/common/fake_claude.py");
    let scripts = tempfile::tempdir().unwrap();
    let whisper = scripts.path().join("whisper");
    std::fs::write(&whisper, "#!/bin/sh\necho ' comprar leite amanhã '\n").unwrap();
    std::fs::set_permissions(&whisper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let w = World::build(
        fake.to_string_lossy().into_owned(),
        "true".into(),
        whisper.to_string_lossy().into_owned(),
    )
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
