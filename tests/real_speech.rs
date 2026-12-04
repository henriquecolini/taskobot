//! Speech to text with the real ffmpeg and whisper.cpp. Downloads the smallest model, so it only runs
//! on request:
//!
//!     WHISPER_BIN=whisper-cli SPEECH_SAMPLE=speech.ogg cargo test --test real_speech -- --ignored --nocapture

mod common;

use common::World;

#[tokio::test]
#[ignore = "needs ffmpeg, whisper-cli and a recording"]
async fn a_recording_is_transcribed() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let w = World::configured(|cfg| {
        cfg.ffmpeg_bin = "ffmpeg".into();
        cfg.whisper_bin = var("WHISPER_BIN");
        cfg.whisper_model = "tiny".into();
    })
    .await;
    // Stored without an extension, as downloads are.
    let audio = w.dir.path().join("voice");
    std::fs::copy(var("SPEECH_SAMPLE"), &audio).unwrap();
    let heard = taskobot::stt::transcribe(&w.app, &audio).await.unwrap();
    println!("heard: {heard}");
    assert!(heard.split_whitespace().count() > 3);
}
