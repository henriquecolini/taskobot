//! Chat messages wait here so that a burst (several forwards) is answered as one turn and a user
//! never has two agent runs at once.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use teloxide::{
    prelude::*,
    types::{ChatAction, ChatId},
};

use super::{
    onboarding,
    render::{self, button},
};
use crate::{
    App, agent,
    domain::{Ctx, journal, new_turn_id, pending, users},
    i18n::{Msg, t, tf},
    stt,
};

#[derive(Serialize, Deserialize)]
pub struct File {
    /// Where the download was stored.
    pub path: PathBuf,
    pub name: String,
    pub voice: bool,
}

pub async fn enqueue(app: &Arc<App>, user_id: i64, text: &str, files: &[File]) -> Result<()> {
    sqlx::query("INSERT INTO inbox (user_id, text, files, created_at) VALUES (?, ?, ?, ?)")
        .bind(user_id)
        .bind(text)
        .bind(serde_json::to_string(files)?)
        .bind(app.now())
        .execute(&app.db)
        .await?;
    wake(app, user_id).await;
    Ok(())
}

/// Puts failed messages back in line.
pub async fn retry(app: &Arc<App>, user_id: i64) -> Result<()> {
    sqlx::query("UPDATE inbox SET status = 'queued' WHERE user_id = ? AND status = 'failed'")
        .bind(user_id)
        .execute(&app.db)
        .await?;
    wake(app, user_id).await;
    Ok(())
}

/// Starts the user's worker unless one is running.
pub async fn wake(app: &Arc<App>, user_id: i64) {
    if !app.workers.lock().await.insert(user_id) {
        return;
    }
    let app = app.clone();
    tokio::spawn(async move {
        loop {
            // Give the rest of a burst time to arrive.
            tokio::time::sleep(Duration::from_millis(app.settle_ms())).await;
            if let Err(e) = batch(&app, user_id).await {
                tracing::error!(user_id, "chat turn failed: {e:#}");
                let _ = sqlx::query("UPDATE inbox SET status = 'failed' WHERE user_id = ? AND status = 'working'")
                    .bind(user_id)
                    .execute(&app.db)
                    .await;
            }
            // Checked under the lock, so a message arriving now is not stranded.
            let mut workers = app.workers.lock().await;
            let waiting: Result<(i64,), _> =
                sqlx::query_as("SELECT COUNT(*) FROM inbox WHERE user_id = ? AND status = 'queued'")
                    .bind(user_id)
                    .fetch_one(&app.db)
                    .await;
            if !matches!(waiting, Ok((n,)) if n > 0) {
                workers.remove(&user_id);
                break;
            }
        }
    });
}

/// Turns what was received into prompt text and files the agent can open.
async fn prepare(
    app: &App,
    user: &users::User,
    dir: &Path,
    rows: &[(i64, String, String)],
) -> Result<agent::chat::Input> {
    let mut input = agent::chat::Input::default();
    let mut texts = Vec::new();
    for (row_id, text, files) in rows {
        if !text.is_empty() {
            texts.push(text.clone());
        }
        let files: Vec<File> = serde_json::from_str(files)?;
        for (i, file) in files.into_iter().enumerate() {
            if file.voice {
                match stt::transcribe(app, &file.path).await {
                    Ok(heard) => {
                        let echo = tf(user.lang, Msg::Heard, &[("text", &heard)]);
                        render::send(app, user.chat_id, &echo, vec![]).await?;
                        texts.push(format!("[Voice message, transcribed] {heard}"));
                    }
                    Err(e) => {
                        let text = tf(user.lang, Msg::VoiceFailed, &[("error", &format!("{e:#}"))]);
                        render::send(app, user.chat_id, &text, vec![]).await?;
                    }
                }
                continue;
            }
            let lower = file.name.to_lowercase();
            if [".ics", ".txt", ".md", ".csv", ".vcf"]
                .iter()
                .any(|ext| lower.ends_with(ext))
            {
                let content = tokio::fs::read(&file.path).await?;
                let content: String = String::from_utf8_lossy(&content).chars().take(20_000).collect();
                texts.push(format!("[Attached file {}]\n{content}\n[End of file]", file.name));
                continue;
            }
            let safe: String = file
                .name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let name = format!("{row_id}-{i}-{}", safe.trim_start_matches('.'));
            tokio::fs::copy(&file.path, dir.join(&name)).await?;
            input.files.push(name);
        }
    }
    input.text = texts.join("\n\n");
    Ok(input)
}

async fn cleanup(rows: &[(i64, String, String)]) {
    for (_, _, files) in rows {
        for file in serde_json::from_str::<Vec<File>>(files).unwrap_or_default() {
            let _ = tokio::fs::remove_file(file.path).await;
        }
    }
}

pub async fn show_pending(ctx: Ctx<'_>) -> Result<()> {
    for (id, question) in pending::open(ctx).await? {
        let keyboard = vec![vec![
            button(t(ctx.lang(), Msg::Confirm), format!("ok:{id}")),
            button(t(ctx.lang(), Msg::Cancel), format!("no:{id}")),
        ]];
        render::send(ctx.app, ctx.user.chat_id, &question, keyboard).await?;
    }
    Ok(())
}

async fn batch(app: &Arc<App>, user_id: i64) -> Result<()> {
    let mut rows: Vec<(i64, String, String)> = sqlx::query_as(
        "UPDATE inbox SET status = 'working' WHERE user_id = ? AND status = 'queued' RETURNING id, text, files",
    )
    .bind(user_id)
    .fetch_all(&app.db)
    .await?;
    if rows.is_empty() {
        return Ok(());
    }
    rows.sort_by_key(|r| r.0);
    let Some(user) = users::by_id(app, user_id).await? else {
        return Ok(());
    };
    let turn = new_turn_id();
    let ctx = Ctx {
        app,
        user: &user,
        turn: &turn,
    };

    let typing = tokio::spawn({
        let (bot, chat) = (app.bot.clone(), ChatId(user.chat_id));
        async move {
            loop {
                let _ = bot.send_chat_action(chat, ChatAction::Typing).await;
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
        }
    });
    let work = app.cfg.user_dir(user.id).join("work");
    let dir = work.join(&turn);
    let result = async {
        tokio::fs::create_dir_all(&dir).await?;
        let input = prepare(app, &user, &dir, &rows).await?;
        if input.text.is_empty() && input.files.is_empty() {
            return Ok(None);
        }
        agent::chat::respond(ctx, &dir, &input).await.map(Some)
    }
    .await;
    typing.abort();
    let _ = tokio::fs::remove_dir_all(&dir).await;

    let changed = !journal::changes(ctx).await?.is_empty();
    let mut keyboard = Vec::new();
    if changed {
        keyboard.push(vec![
            button(t(user.lang, Msg::UndoButton), format!("undo:{turn}")),
            button(t(user.lang, Msg::EditButton), format!("edit:{turn}")),
        ]);
    }
    let finished = match result {
        Ok(reply) => {
            match reply {
                // A reply that did something but said nothing still shows what changed.
                Some(r) if r.trim().is_empty() => {
                    let changes = journal::changes(ctx).await?.join("\n");
                    if !changes.is_empty() {
                        render::send(app, user.chat_id, &changes, keyboard).await?;
                    }
                }
                Some(r) => render::send_markdown(app, user.chat_id, &r, keyboard).await?,
                None => {}
            }
            show_pending(ctx).await?;
            true
        }
        Err(failure) => {
            tracing::warn!(user_id, "agent: {failure}");
            let message = match &failure {
                agent::Failure::NoCredential => {
                    onboarding::ask_claude(app, &user).await?;
                    None
                }
                agent::Failure::Auth(_) => Some(t(user.lang, Msg::ClaudeAuth)),
                agent::Failure::Limit(_) => Some(t(user.lang, Msg::ClaudeLimit)),
                agent::Failure::Other(e) => Some(tf(user.lang, Msg::ClaudeError, &[("error", e)])),
            };
            if changed {
                // Say what did happen, and don't offer a retry that would do it twice.
                let done = journal::changes(ctx).await?.join("\n");
                let text = format!("{}\n\n{done}", message.unwrap_or_default());
                render::send(app, user.chat_id, text.trim(), keyboard).await?;
                show_pending(ctx).await?;
                true
            } else {
                if let Some(message) = message {
                    let retry = vec![vec![button(t(user.lang, Msg::Retry), "retry:")]];
                    render::send(app, user.chat_id, &message, retry).await?;
                }
                false
            }
        }
    };
    let status = if finished { "done" } else { "failed" };
    for (id, ..) in &rows {
        sqlx::query("UPDATE inbox SET status = ? WHERE id = ?")
            .bind(status)
            .bind(id)
            .execute(&app.db)
            .await?;
    }
    if finished {
        cleanup(&rows).await;
        sqlx::query("DELETE FROM inbox WHERE user_id = ? AND status = 'done'")
            .bind(user_id)
            .execute(&app.db)
            .await?;
    }
    Ok(())
}

/// After a restart: finishes what was queued, and offers to retry what was interrupted (it may
/// already have made changes, so it is not rerun by itself).
pub async fn resume(app: &Arc<App>) -> Result<()> {
    let interrupted: Vec<(i64,)> =
        sqlx::query_as("UPDATE inbox SET status = 'failed' WHERE status = 'working' RETURNING user_id")
            .fetch_all(&app.db)
            .await?;
    let mut told = std::collections::HashSet::new();
    for (user_id,) in interrupted {
        if let Some(user) = users::by_id(app, user_id).await?.filter(|_| told.insert(user_id)) {
            let retry = vec![vec![button(t(user.lang, Msg::Retry), "retry:")]];
            if let Err(e) = render::send(app, user.chat_id, &t(user.lang, Msg::Interrupted), retry).await {
                tracing::warn!("cannot report an interrupted turn: {e:#}");
            }
        }
    }
    let queued: Vec<(i64,)> = sqlx::query_as("SELECT DISTINCT user_id FROM inbox WHERE status = 'queued'")
        .fetch_all(&app.db)
        .await?;
    for (user_id,) in queued {
        wake(app, user_id).await;
    }
    Ok(())
}
