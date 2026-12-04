//! One chat turn: context preamble, session handling and the MCP token that scopes the tools.

use std::path::Path;

use anyhow::Result;

use super::{Failure, Request, Session};
use crate::{
    App,
    domain::{Ctx, alarms, calendars, local, users::User},
    timeutil,
};

const SYSTEM: &str = include_str!("../../prompts/secretary.md");
/// A longer pause or conversation starts a fresh session; durable facts are in the database.
const IDLE_LIMIT: i64 = 6 * 3600;
const TURN_LIMIT: i64 = 30;

#[derive(Debug, Default)]
pub struct Input {
    pub text: String,
    /// Names of files inside the turn folder.
    pub files: Vec<String>,
}

pub async fn remember(app: &App, user_id: i64, role: &str, text: &str) -> Result<()> {
    let text: String = text.chars().take(2000).collect();
    sqlx::query("INSERT INTO messages (user_id, role, text, created_at) VALUES (?, ?, ?, ?)")
        .bind(user_id)
        .bind(role)
        .bind(text)
        .bind(app.now())
        .execute(&app.db)
        .await?;
    sqlx::query(
        "DELETE FROM messages WHERE user_id = ?1 AND id <=
         (SELECT id FROM messages WHERE user_id = ?1 ORDER BY id DESC LIMIT 1 OFFSET 200)",
    )
    .bind(user_id)
    .execute(&app.db)
    .await?;
    Ok(())
}

/// The facts that change between turns. The system prompt is frozen for a session's lifetime.
pub async fn preamble(ctx: Ctx<'_>, new_session: bool) -> Result<String> {
    let now = timeutil::local(ctx.now(), &ctx.tz());
    let mut out = format!(
        "<context>\nNow: {} {} ({})\n",
        now.strftime("%A"),
        now.strftime("%Y-%m-%d %H:%M"),
        ctx.user.timezone
    );
    if !ctx.user.name.is_empty() {
        out.push_str(&format!("User's name: {}\n", ctx.user.name));
    }
    let (writable, read_only): (Vec<_>, Vec<_>) = calendars::readable(ctx.app, ctx.user)
        .await?
        .into_iter()
        .partition(|c| c.writable);
    let names: Vec<String> = writable
        .into_iter()
        .map(|c| if c.main { format!("{} (main)", c.name) } else { c.name })
        .collect();
    out.push_str(&format!(
        "Calendars: {}
",
        names.join(", ")
    ));
    if !read_only.is_empty() {
        let names: Vec<String> = read_only.into_iter().map(|c| c.name).collect();
        out.push_str(&format!(
            "Read-only calendars: {}
",
            names.join(", ")
        ));
    }
    if alarms::available(ctx.app) {
        let state = if alarms::connected(ctx.app, ctx.user.id).await? {
            "connected"
        } else {
            "not connected (the user can send /alarm)"
        };
        out.push_str(&format!("Phone alarms: {state}\n"));
    }
    let preferences = local::preferences(ctx).await?;
    if !preferences.is_empty() {
        out.push_str("Preferences:\n");
        for p in preferences {
            out.push_str(&format!("- {}\n", p.text));
        }
    }
    let recent: Vec<(String, String)> = sqlx::query_as(
        "SELECT role, text FROM (SELECT id, role, text FROM messages WHERE user_id = ? ORDER BY id DESC LIMIT 12)
         ORDER BY id",
    )
    .bind(ctx.user.id)
    .fetch_all(&ctx.app.db)
    .await?;
    if new_session && !recent.is_empty() {
        out.push_str("Earlier conversation (for reference):\n");
        for (role, text) in &recent {
            let who = if role == "user" { "User" } else { "You" };
            out.push_str(&format!("{who}: {}\n", text.chars().take(400).collect::<String>()));
        }
    } else {
        // Button presses, reminders and alerts: the session has not seen any of them.
        let since: Vec<_> = recent
            .iter()
            .rev()
            .take_while(|(role, _)| role != "user")
            .filter(|(r, _)| r == "bot")
            .collect();
        if !since.is_empty() {
            out.push_str("Since your last reply (already happened, outside this conversation):\n");
            for (_, text) in since.iter().rev() {
                out.push_str(&format!("- {text}\n"));
            }
        }
    }
    out.push_str("</context>\n");
    Ok(out)
}

/// Runs the agent on one batch of messages. `ctx.turn` names the batch for undo and confirmations.
pub async fn respond(ctx: Ctx<'_>, dir: &Path, input: &Input) -> Result<String, Failure> {
    let app = ctx.app;
    let user: &User = ctx.user;
    let existing: Option<(String, i64, i64)> =
        sqlx::query_as("SELECT session_id, turns, last_used FROM sessions WHERE user_id = ?")
            .bind(user.id)
            .fetch_optional(&app.db)
            .await
            .map_err(anyhow::Error::from)?;
    let mut resume = existing
        .filter(|(_, turns, last)| *turns < TURN_LIMIT && ctx.now() - last < IDLE_LIMIT)
        .map(|(id, turns, _)| (id, turns));

    // The turn folder is new each time, but Claude Code files sessions by working directory.
    let workdir = dir.parent().unwrap_or(dir);
    let attachments = if input.files.is_empty() {
        String::new()
    } else {
        let folder = dir.file_name().and_then(|n| n.to_str()).unwrap_or(".");
        let list: Vec<String> = input.files.iter().map(|f| format!("- ./{folder}/{f}")).collect();
        format!("\nAttached files (open them with Read):\n{}\n", list.join("\n"))
    };

    let token = crate::crypto::token();
    app.turns
        .lock()
        .unwrap()
        .insert(token.clone(), (user.id, ctx.turn.to_string()));
    let system = SYSTEM.replace("{language}", user.lang.name());

    let result = loop {
        let new_id = uuid::Uuid::new_v4().to_string();
        let session = match &resume {
            Some((id, _)) => Session::Resume(id),
            None => Session::New(&new_id),
        };
        let prompt = format!(
            "{}\n{}{attachments}",
            preamble(ctx, resume.is_none()).await?,
            input.text
        );
        let request = Request {
            prompt: &prompt,
            system: &system,
            dir: workdir,
            model: &user.settings.model,
            mcp_token: Some(&token),
            session,
        };
        match super::run(app, user, request).await {
            Ok(text) => {
                let (id, turns) = resume.clone().unwrap_or((new_id, 0));
                break Ok((text, id, turns + 1));
            }
            // A session that cannot be resumed (cleared, pruned) is replaced once. Not if the failed
            // attempt already changed something, which a retry would do twice.
            Err(Failure::Other(_))
                if resume.is_some() && crate::domain::journal::changes(ctx).await?.is_empty() =>
            {
                resume = None;
            }
            Err(e) => break Err(e),
        }
    };
    app.turns.lock().unwrap().remove(&token);
    let (text, session_id, turns) = result?;

    sqlx::query(
        "INSERT INTO sessions (user_id, session_id, turns, last_used) VALUES (?, ?, ?, ?)
         ON CONFLICT (user_id) DO UPDATE SET session_id = excluded.session_id, turns = excluded.turns,
         last_used = excluded.last_used",
    )
    .bind(user.id)
    .bind(session_id)
    .bind(turns)
    .bind(ctx.now())
    .execute(&app.db)
    .await
    .map_err(anyhow::Error::from)?;
    remember(app, user.id, "user", &input.text).await?;
    remember(app, user.id, "assistant", &text).await?;
    Ok(text)
}
