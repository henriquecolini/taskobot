//! Button presses. `callback_data` is untrusted: every id is looked up within the presser's own data.

use anyhow::Result;
use jiff::civil::Time;
use teloxide::{
    prelude::*,
    types::{ChatId, ForceReply, MessageId},
};

use super::{commands, onboarding, queue, render};
use crate::{
    App, agent,
    domain::{
        Ctx, events, journal, local, new_turn_id, pending, reminders, tasks,
        users::{self, User, step},
    },
    i18n::{Msg, t, tf},
    timeutil,
};

/// Removes the buttons of a message that has been dealt with.
async fn clear(app: &App, user: &User, message: Option<MessageId>) {
    if let Some(message) = message {
        let _ = app.bot.edit_message_reply_markup(ChatId(user.chat_id), message).await;
    }
}

pub async fn undo(ctx: Ctx<'_>, turn: &str) -> Result<()> {
    let target = Ctx { turn, ..ctx };
    let report = journal::undo_turn(target, turn).await?;
    let lang = ctx.lang();
    let mut lines = Vec::new();
    if !report.undone.is_empty() {
        let changes: Vec<_> = report.undone.iter().map(|s| format!("• {s}")).collect();
        lines.push(tf(lang, Msg::Undone, &[("changes", &changes.join("\n"))]));
        let note = format!("The user pressed Undo. {}", lines[0]);
        agent::chat::remember(ctx.app, ctx.user.id, "bot", &note).await?;
    }
    for summary in &report.conflicts {
        lines.push(tf(lang, Msg::UndoConflict, &[("summary", summary)]));
    }
    for summary in &report.permanent {
        lines.push(tf(lang, Msg::UndoPermanent, &[("summary", summary)]));
    }
    if lines.is_empty() {
        lines.push(t(lang, Msg::NothingToUndo));
    }
    render::send(ctx.app, ctx.user.chat_id, &lines.join("\n"), vec![]).await
}

/// Asks a question whose reply comes back to the agent with this text as context.
async fn ask(app: &App, user: &User, text: &str) -> Result<()> {
    app.bot
        .send_message(ChatId(user.chat_id), text)
        .reply_markup(ForceReply::new())
        .await?;
    Ok(())
}

/// Tells the next chat turn what a button did.
async fn note(ctx: Ctx<'_>, what: &str) -> Result<()> {
    agent::chat::remember(
        ctx.app,
        ctx.user.id,
        "bot",
        &format!("The user pressed a button: {what}"),
    )
    .await
}

pub async fn handle(app: &std::sync::Arc<App>, user: &User, data: &str, message: Option<MessageId>) -> Result<()> {
    let parts: Vec<&str> = data.splitn(3, ':').collect();
    let (kind, first, second) = (
        parts[0],
        parts.get(1).copied().unwrap_or(""),
        parts.get(2).copied().unwrap_or(""),
    );
    match kind {
        "lang" => {
            clear(app, user, message).await;
            return onboarding::choose_language(app, user, first).await;
        }
        "cal" => return onboarding::calendar_pressed(app, user, first, message).await,
        "starter" => {
            clear(app, user, message).await;
            return onboarding::starter_calendars(app, user, first == "yes", None).await;
        }
        "conn" => {
            clear(app, user, message).await;
            return match first {
                "google" => onboarding::ask_google(app, user).await,
                _ => onboarding::ask_claude(app, user).await,
            };
        }
        _ => {}
    }
    if !user.ready() && user.step != step::CLAUDE {
        return onboarding::prompt(app, user).await;
    }

    let turn = new_turn_id();
    let ctx = Ctx { app, user, turn: &turn };
    let lang = user.lang;
    match kind {
        "undo" => {
            clear(app, user, message).await;
            undo(ctx, first).await
        }
        "edit" => {
            let changes = journal::changes(Ctx { turn: first, ..ctx }).await?;
            if changes.is_empty() {
                return render::say(app, user, Msg::Expired).await;
            }
            let list: Vec<_> = changes.iter().map(|s| format!("• {s}")).collect();
            ask(app, user, &format!("{}\n{}", t(lang, Msg::EditPrompt), list.join("\n"))).await
        }
        "ok" | "no" => {
            clear(app, user, message).await;
            let Ok(id) = first.parse::<i64>() else { return Ok(()) };
            if kind == "no" {
                if !pending::cancel(ctx, id).await? {
                    return render::say(app, user, Msg::Expired).await;
                }
                let note = "The user pressed Cancel: the change waiting for confirmation was not made.";
                agent::chat::remember(app, user.id, "bot", note).await?;
                return render::say(app, user, Msg::Cancelled).await;
            }
            // The confirmed change joins this press's turn, so it can be undone.
            match pending::confirm(ctx, id).await? {
                Some(done) => {
                    let note = format!("The user pressed Confirm, and it is done: {}", done.summary);
                    agent::chat::remember(app, user.id, "bot", &note).await?;
                    // Only offered when there is something to take back.
                    let undoable = done.status != "permanent" && !journal::changes(ctx).await?.is_empty();
                    let keyboard = if undoable {
                        vec![vec![render::button(t(lang, Msg::UndoButton), format!("undo:{turn}"))]]
                    } else {
                        vec![]
                    };
                    render::send(app, user.chat_id, &done.summary, keyboard).await
                }
                None => render::say(app, user, Msg::Expired).await,
            }
        }
        "rem" => {
            clear(app, user, message).await;
            reminder_pressed(ctx, first, second).await
        }
        "some" => {
            clear(app, user, message).await;
            someday_pressed(ctx, first, second).await
        }
        "retry" => {
            clear(app, user, message).await;
            queue::retry(app, user.id).await
        }
        "set" => {
            if first == "calendars" {
                let keyboard = onboarding::calendar_keyboard(app, user).await?;
                return render::send(app, user.chat_id, &t(lang, Msg::ChooseCalendars), keyboard).await;
            }
            // Times contain a colon, so the value is everything after the name.
            if !users::set_setting(app, user, first, second).await? {
                return Ok(());
            }
            if first == "language" {
                super::set_chat_commands(app, user.chat_id, crate::i18n::Lang::parse(second)).await;
            }
            let user = users::by_id(app, user.id).await?.expect("user exists");
            let (text, keyboard) = commands::settings_view(&user);
            clear(app, &user, message).await;
            render::send_html(app, user.chat_id, &text, keyboard).await
        }
        _ => Ok(()),
    }
}

fn tomorrow_morning(ctx: Ctx<'_>) -> i64 {
    timeutil::to_ts(
        timeutil::add_days(ctx.today(), 1),
        Time::constant(9, 0, 0, 0),
        &ctx.tz(),
    )
}

async fn reminder_pressed(ctx: Ctx<'_>, id: &str, action: &str) -> Result<()> {
    let app = ctx.app;
    let user = ctx.user;
    let Ok(id) = id.parse::<i64>() else { return Ok(()) };
    let Some(reminder) = reminders::get(app, user.id, id).await? else {
        return render::say(app, user, Msg::Expired).await;
    };
    // Any answer in the chat also stops the ringing.
    reminders::silence(app, &reminder).await?;
    let lang = user.lang;
    let item = reminder.item_id.clone().unwrap_or_default();
    let container = reminder.container_id.clone().unwrap_or_default();
    match (reminder.kind.as_str(), action) {
        (reminders::kind::WAITING, "yes" | "later") => {
            let Some(waiting_id) = item.strip_prefix("waiting:").and_then(|s| s.parse().ok()) else {
                return Ok(());
            };
            let done = local::update_waiting(
                ctx,
                local::WaitingChanges {
                    id: waiting_id,
                    resolved: action == "yes",
                    follow_up: None,
                },
            )
            .await?;
            let text = if action == "yes" {
                done.summary
            } else {
                t(lang, Msg::Noted)
            };
            render::send(app, user.chat_id, &text, vec![]).await
        }
        (reminders::kind::TENTATIVE, "yes") => {
            reminders::set_status(app, user.id, id, "done").await?;
            let changes = events::EventChanges {
                calendar_id: container,
                event_id: item,
                tentative: Some(false),
                ..Default::default()
            };
            let done = events::update(ctx, changes).await?;
            note(ctx, &done.summary).await?;
            if done.status == "needs_confirmation" {
                return queue::show_pending(ctx).await;
            }
            render::send(app, user.chat_id, &done.summary, vec![]).await
        }
        (reminders::kind::TENTATIVE, "no") => {
            reminders::set_status(app, user.id, id, "done").await?;
            // Pressing "No" is the confirmation.
            let done = events::apply_delete(ctx, &container, &item).await?;
            note(ctx, &done.summary).await?;
            let keyboard = vec![vec![render::button(
                t(lang, Msg::UndoButton),
                format!("undo:{}", ctx.turn),
            )]];
            render::send(app, user.chat_id, &done.summary, keyboard).await
        }
        (reminders::kind::CHECKIN, _) => reminders::set_status(app, user.id, id, "done").await,
        (reminders::kind::TASK, "done") => {
            reminders::set_status(app, user.id, id, "done").await?;
            let done = tasks::complete(ctx, &container, &item).await?;
            note(ctx, &done.summary).await?;
            let keyboard = vec![vec![render::button(
                t(lang, Msg::UndoButton),
                format!("undo:{}", ctx.turn),
            )]];
            render::send(app, user.chat_id, &done.summary, keyboard).await
        }
        (_, "done") => {
            reminders::set_status(app, user.id, id, "done").await?;
            let text = tf(lang, Msg::MarkedDone, &[("title", &reminder.title)]);
            note(ctx, &text).await?;
            render::send(app, user.chat_id, &text, vec![]).await
        }
        (_, "10m" | "1h" | "tom" | "later") => {
            let until = match action {
                "10m" => ctx.now() + 600,
                "1h" => ctx.now() + 3600,
                _ => tomorrow_morning(ctx),
            };
            reminders::snooze(app, &reminder, until).await?;
            let z = timeutil::local(until, &ctx.tz());
            let when = format!(
                "{} {}",
                crate::i18n::date(lang, z.date(), ctx.today()),
                timeutil::hhmm(z.time())
            );
            let text = tf(lang, Msg::Snoozed, &[("when", &when)]);
            render::send(app, user.chat_id, &text, vec![]).await
        }
        _ => Ok(()),
    }
}

async fn someday_pressed(ctx: Ctx<'_>, id: &str, action: &str) -> Result<()> {
    let app = ctx.app;
    let user = ctx.user;
    let Ok(id) = id.parse::<i64>() else { return Ok(()) };
    let Some(item) = local::someday(ctx).await?.into_iter().find(|s| s.id == id) else {
        return render::say(app, user, Msg::Expired).await;
    };
    match action {
        "when" => {
            ask(
                app,
                user,
                &tf(user.lang, Msg::SchedulePrompt, &[("title", &item.title)]),
            )
            .await
        }
        "drop" => {
            let done = local::update_someday(
                ctx,
                local::SomedayChanges {
                    id,
                    title: None,
                    window_start: None,
                    window_end: None,
                    window_label: None,
                    status: Some("dropped".into()),
                },
            )
            .await?;
            let keyboard = vec![vec![render::button(
                t(user.lang, Msg::UndoButton),
                format!("undo:{}", ctx.turn),
            )]];
            render::send(app, user.chat_id, &done.summary, keyboard).await
        }
        // "Later": it stays on the list and comes up again in weekly reviews.
        _ => render::say(app, user, Msg::Noted).await,
    }
}
