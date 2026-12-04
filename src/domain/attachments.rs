//! Files kept with notes. Everything else a user sends is deleted when its turn ends.

use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, Serializer};
use teloxide::{
    prelude::*,
    types::{ChatId, InputFile},
};

use super::Ctx;
use crate::{App, crypto};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    /// File name under the user's `files` folder.
    pub stored: String,
    /// What the user sees.
    pub name: String,
}

pub fn parse(column: &str) -> Vec<Attachment> {
    serde_json::from_str(column).unwrap_or_default()
}

/// Shows only the names of a `files` column.
pub fn names<S: Serializer>(column: &str, serializer: S) -> Result<S::Ok, S::Error> {
    parse(column)
        .iter()
        .map(|a| &a.name)
        .collect::<Vec<_>>()
        .serialize(serializer)
}

fn folder(app: &App, user_id: i64) -> PathBuf {
    app.cfg.user_dir(user_id).join("files")
}

fn turn_folder(ctx: Ctx<'_>) -> PathBuf {
    ctx.app.cfg.user_dir(ctx.user.id).join("work").join(ctx.turn)
}

/// Copies one of the current turn's attachments, named as the agent saw it, into permanent storage.
pub async fn keep(ctx: Ctx<'_>, listed: &str) -> Result<Attachment> {
    let gone = "that file is not part of this message; ask the user to send it again";
    // Only the final component counts, so nothing outside the turn folder can be named.
    let file = Path::new(listed).file_name().and_then(|n| n.to_str()).context(gone)?;
    let source = turn_folder(ctx).join(file);
    if !tokio::fs::symlink_metadata(&source).await.context(gone)?.is_file() {
        bail!(gone);
    }
    let stored = crypto::token();
    let target = folder(ctx.app, ctx.user.id);
    tokio::fs::create_dir_all(&target).await?;
    tokio::fs::copy(&source, target.join(&stored)).await?;
    // Downloads are prefixed with `{message}-{index}-`.
    let name = file.splitn(3, '-').nth(2).filter(|n| !n.is_empty()).unwrap_or(file);
    Ok(Attachment {
        stored,
        name: name.into(),
    })
}

async fn of_note(ctx: Ctx<'_>, note_id: i64) -> Result<Vec<Attachment>> {
    let row: Option<(String,)> = sqlx::query_as("SELECT files FROM notes WHERE id = ? AND user_id = ?")
        .bind(note_id)
        .bind(ctx.user.id)
        .fetch_optional(&ctx.app.db)
        .await?;
    let files = parse(&row.with_context(|| format!("nothing with id {note_id}"))?.0);
    if files.is_empty() {
        bail!("that note has no files");
    }
    Ok(files)
}

/// Sends a note's files to the user's chat.
pub async fn send(ctx: Ctx<'_>, note_id: i64) -> Result<Vec<String>> {
    let mut sent = Vec::new();
    for file in of_note(ctx, note_id).await? {
        let path = folder(ctx.app, ctx.user.id).join(&file.stored);
        let document = InputFile::file(path).file_name(file.name.clone());
        ctx.app.bot.send_document(ChatId(ctx.user.chat_id), document).await?;
        sent.push(file.name);
    }
    Ok(sent)
}

/// Puts copies in the turn folder so the agent can read them. Returns their paths.
pub async fn open(ctx: Ctx<'_>, note_id: i64) -> Result<Vec<String>> {
    let dir = turn_folder(ctx);
    tokio::fs::create_dir_all(&dir).await?;
    let mut paths = Vec::new();
    for (i, file) in of_note(ctx, note_id).await?.into_iter().enumerate() {
        let name = format!("note{note_id}-{i}-{}", file.name);
        tokio::fs::copy(folder(ctx.app, ctx.user.id).join(&file.stored), dir.join(&name)).await?;
        paths.push(format!("./{}/{name}", ctx.turn));
    }
    Ok(paths)
}

/// Removes files that no note and no undo entry refers to any more.
pub async fn prune(app: &App) -> Result<()> {
    let users: Vec<(i64,)> = sqlx::query_as("SELECT id FROM users").fetch_all(&app.db).await?;
    for (user_id,) in users {
        let Ok(mut entries) = tokio::fs::read_dir(folder(app, user_id)).await else {
            continue;
        };
        while let Some(entry) = entries.next_entry().await? {
            // A file this new may belong to a note that is still being saved.
            let age = SystemTime::now().duration_since(entry.metadata().await?.modified()?);
            if age.unwrap_or_default() < Duration::from_secs(3600) {
                continue;
            }
            let (used,): (bool,) = sqlx::query_as(
                "SELECT EXISTS (SELECT 1 FROM notes WHERE user_id = ?1 AND instr(files, ?2) > 0)
                     OR EXISTS (SELECT 1 FROM journal WHERE user_id = ?1 AND instr(undo, ?2) > 0)",
            )
            .bind(user_id)
            .bind(entry.file_name().to_string_lossy().into_owned())
            .fetch_one(&app.db)
            .await?;
            if !used {
                tokio::fs::remove_file(entry.path()).await?;
            }
        }
    }
    Ok(())
}
