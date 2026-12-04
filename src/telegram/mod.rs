//! Incoming updates. Only private chats with allowlisted Telegram users are answered.

pub mod callbacks;
pub mod commands;
mod markdown;
pub mod onboarding;
pub mod queue;
pub mod render;

use std::sync::Arc;

use anyhow::Result;
use teloxide::{
    net::Download,
    prelude::*,
    types::{BotCommand, BotCommandScope, ChatId, FileId, MessageOrigin, Recipient},
};

use crate::{
    App,
    domain::{
        alarms,
        users::{self, User, step},
    },
    google::GoogleError,
    i18n::{Lang, Msg, t, tf},
};

/// Telegram's download limit for bots.
const MAX_FILE: u32 = 20 * 1024 * 1024;

fn menu(lang: Lang) -> Vec<BotCommand> {
    commands::MENU
        .iter()
        .map(|(name, msg)| BotCommand::new(*name, t(lang, *msg)))
        .collect()
}

/// The default command list, plus a Portuguese one for Portuguese Telegram apps.
pub async fn set_commands(app: &App) {
    if let Err(e) = app.bot.set_my_commands(menu(Lang::En)).await {
        tracing::warn!("cannot register commands: {e}");
    }
    let _ = app.bot.set_my_commands(menu(Lang::Pt)).language_code("pt").await;
}

/// Command descriptions in the language chosen for this account.
pub async fn set_chat_commands(app: &App, chat_id: i64, lang: Lang) {
    let scope = BotCommandScope::Chat {
        chat_id: Recipient::Id(ChatId(chat_id)),
    };
    let _ = app.bot.set_my_commands(menu(lang)).scope(scope).await;
}

/// Tells the user what went wrong, in words they can act on.
pub async fn report(app: &App, user: &User, error: anyhow::Error) {
    tracing::error!(user = user.id, "{error:#}");
    let text = match error.downcast_ref::<GoogleError>() {
        Some(GoogleError::Revoked | GoogleError::NotConnected) => t(user.lang, Msg::GoogleRevoked),
        _ => tf(user.lang, Msg::GenericError, &[("error", &format!("{error:#}"))]),
    };
    let _ = render::send(app, user.chat_id, &text, vec![]).await;
}

pub async fn on_message(app: Arc<App>, msg: Message) -> Result<()> {
    let Some(from) = msg.from.as_ref() else { return Ok(()) };
    let telegram_id = from.id.0 as i64;
    if !msg.chat.is_private() || !app.cfg.allowed_ids.contains(&telegram_id) {
        tracing::info!(telegram_id, "ignored a message from a user who is not allowed");
        return Ok(());
    }
    let hint = from.language_code.as_deref().unwrap_or("en");
    let existing = users::by_telegram_id(&app, telegram_id).await?;
    let user = users::ensure(&app, telegram_id, msg.chat.id.0, &from.first_name, hint).await?;
    if let Err(e) = route(&app, &user, &msg, existing.is_none()).await {
        report(&app, &user, e).await;
    }
    Ok(())
}

async fn route(app: &Arc<App>, user: &User, msg: &Message, first_contact: bool) -> Result<()> {
    let written = msg.text().or(msg.caption()).unwrap_or_default();
    // Secrets are intercepted first so they are never stored in history or shown to a model.
    if let Some(secret) = onboarding::find_secret(written) {
        return onboarding::receive_secret(app, user, &secret, msg.id).await;
    }
    if alarms::available(app)
        && let Some(key) = alarms::find_key(written)
    {
        return onboarding::receive_alarm_key(app, user, key, msg.id).await;
    }
    if first_contact {
        return onboarding::ask_language(app, user).await;
    }
    if let Some((command, args)) = msg.text().and_then(commands::parse) {
        return commands::handle(app, user, &command, args).await;
    }
    if !user.ready() {
        return match (user.step.as_str(), msg.text()) {
            (step::STARTER, Some(names)) => onboarding::starter_calendars(app, user, true, Some(names)).await,
            _ => onboarding::prompt(app, user).await,
        };
    }
    intake(app, user, msg).await
}

/// Describes the message for the agent, downloads attachments and queues it.
async fn intake(app: &Arc<App>, user: &User, msg: &Message) -> Result<()> {
    let mut attachments: Vec<(FileId, u32, String, bool)> = Vec::new();
    if let Some(voice) = msg.voice() {
        attachments.push((voice.file.id.clone(), voice.file.size, "voice.ogg".into(), true));
    }
    if let Some(audio) = msg.audio() {
        attachments.push((audio.file.id.clone(), audio.file.size, "audio".into(), true));
    }
    if let Some(note) = msg.video_note() {
        attachments.push((note.file.id.clone(), note.file.size, "video-note.mp4".into(), true));
    }
    // The last size is the largest.
    if let Some(photo) = msg.photo().and_then(|sizes| sizes.last()) {
        attachments.push((photo.file.id.clone(), photo.file.size, "photo.jpg".into(), false));
    }
    if let Some(document) = msg.document() {
        let name = document.file_name.clone().unwrap_or_else(|| "file".into());
        attachments.push((document.file.id.clone(), document.file.size, name, false));
    }

    let mut text = String::new();
    if let Some(replied) = msg.reply_to_message().and_then(|m| m.text().or(m.caption())) {
        let quote: String = replied.chars().take(600).collect();
        text.push_str(&format!("[Replying to this message: \"{quote}\"]\n"));
    }
    let forwarded = msg.forward_origin().map(|origin| match origin {
        MessageOrigin::User { sender_user, .. } => sender_user.full_name(),
        MessageOrigin::HiddenUser { sender_user_name, .. } => sender_user_name.clone(),
        MessageOrigin::Chat { sender_chat, .. } => sender_chat.title().unwrap_or("a group").to_string(),
        MessageOrigin::Channel { chat, .. } => chat.title().unwrap_or("a channel").to_string(),
    });
    let mut body = msg.text().or(msg.caption()).unwrap_or_default().to_string();
    if let Some(place) = msg.location() {
        body = format!("[Shared location: {}, {}]", place.latitude, place.longitude);
    }
    if body.is_empty() && attachments.is_empty() {
        return render::say(app, user, Msg::Unsupported).await;
    }
    match forwarded {
        Some(sender) => text.push_str(&format!(
            "[Forwarded message from {sender}]\n{body}\n[End of forwarded message]"
        )),
        None => text.push_str(&body),
    }

    let inbox = app.cfg.user_dir(user.id).join("inbox");
    tokio::fs::create_dir_all(&inbox).await?;
    let mut files = Vec::new();
    for (id, size, name, voice) in attachments {
        if size > MAX_FILE {
            render::say(app, user, Msg::FileTooBig).await?;
            continue;
        }
        let remote = app.bot.get_file(id).await?;
        let path = inbox.join(crate::crypto::token());
        let mut out = tokio::fs::File::create(&path).await?;
        app.bot.download_file(&remote.path, &mut out).await?;
        tokio::io::AsyncWriteExt::flush(&mut out).await?;
        files.push(queue::File { path, name, voice });
    }
    if text.trim().is_empty() && files.is_empty() {
        return Ok(());
    }
    queue::enqueue(app, user.id, text.trim(), &files).await
}

pub async fn on_callback(app: Arc<App>, query: CallbackQuery) -> Result<()> {
    let telegram_id = query.from.id.0 as i64;
    let _ = app.bot.answer_callback_query(query.id.clone()).await;
    if !app.cfg.allowed_ids.contains(&telegram_id) {
        return Ok(());
    }
    let Some(user) = users::by_telegram_id(&app, telegram_id).await? else {
        return Ok(());
    };
    let message = query.message.as_ref().map(|m| m.id());
    if let Some(data) = &query.data
        && let Err(e) = callbacks::handle(&app, &user, data, message).await
    {
        report(&app, &user, e).await;
    }
    Ok(())
}

/// Long-polls Telegram until interrupted.
pub async fn run(app: Arc<App>) {
    set_commands(&app).await;
    let handler = dptree::entry()
        .branch(Update::filter_message().endpoint(|app: Arc<App>, msg: Message| on_message(app, msg)))
        .branch(Update::filter_callback_query().endpoint(|app: Arc<App>, q: CallbackQuery| on_callback(app, q)));
    Dispatcher::builder(app.bot.clone(), handler)
        .dependencies(dptree::deps![app])
        .default_handler(|_| async {})
        .enable_ctrlc_handler()
        .build()
        .dispatch()
        .await;
}
