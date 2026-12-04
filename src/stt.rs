//! Speech to text with whisper.cpp, run as an external program. The model is fetched once.

use std::{path::Path, process::Stdio, time::Duration};

use anyhow::{Context, Result, bail};
use tokio::{io::AsyncWriteExt, process::Command, sync::Mutex};

use crate::App;

const MODELS: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";
/// One transcription at a time: it is memory and CPU heavy.
static BUSY: Mutex<()> = Mutex::const_new(());

async fn model(app: &App) -> Result<std::path::PathBuf> {
    let name = format!("ggml-{}.bin", app.cfg.whisper_model);
    let dir = app.cfg.data_dir.join("models");
    let path = dir.join(&name);
    if path.exists() {
        return Ok(path);
    }
    tokio::fs::create_dir_all(&dir).await?;
    tracing::info!("downloading speech model {name}");
    let partial = dir.join(format!("{name}.part"));
    let mut response = reqwest::get(format!("{MODELS}/{name}")).await?.error_for_status()?;
    let mut file = tokio::fs::File::create(&partial).await?;
    while let Some(chunk) = response.chunk().await? {
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    tokio::fs::rename(&partial, &path).await?;
    Ok(path)
}

async fn output(command: &mut Command, name: &str) -> Result<Vec<u8>> {
    let child = command.stdin(Stdio::null()).kill_on_drop(true).output();
    let output = tokio::time::timeout(Duration::from_secs(600), child)
        .await
        .with_context(|| format!("{name} took too long"))?
        .with_context(|| format!("cannot start {name}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        bail!("{name} failed: {}", error.lines().last().unwrap_or("unknown error"));
    }
    Ok(output.stdout)
}

pub async fn transcribe(app: &App, audio: &Path) -> Result<String> {
    let _busy = BUSY.lock().await;
    let model = model(app).await.context("cannot get the speech model")?;
    let wav = audio.with_extension("wav");
    let mut ffmpeg = Command::new(&app.cfg.ffmpeg_bin);
    ffmpeg
        .args(["-nostdin", "-y", "-loglevel", "error"])
        // Only read local files, whatever the container claims to reference.
        .args(["-protocol_whitelist", "file,pipe"])
        .arg("-i")
        .arg(audio)
        .args(["-t", "600", "-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"])
        .arg(&wav);
    output(&mut ffmpeg, "ffmpeg").await?;
    let mut whisper = Command::new(&app.cfg.whisper_bin);
    whisper
        .arg("-m")
        .arg(model)
        .arg("-f")
        .arg(&wav)
        .args(["-l", "auto", "-nt", "-np"]);
    let text = output(&mut whisper, "whisper").await;
    let _ = tokio::fs::remove_file(&wav).await;
    let text = String::from_utf8_lossy(&text?)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if text.is_empty() {
        bail!("nothing was said");
    }
    Ok(text)
}
