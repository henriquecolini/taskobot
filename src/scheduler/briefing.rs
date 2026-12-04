//! Morning briefing and weekly review: written by Claude, with a plain template when it can't be.

use anyhow::Result;

use crate::{
    App, agent,
    domain::{Ctx, agenda, new_turn_id, users::User},
    i18n::{Msg, t},
    telegram::render,
    timeutil,
};

const SYSTEM: &str = include_str!("../../prompts/briefing.md");

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Morning,
    Weekly,
}

pub async fn send(app: &App, user: &User, kind: Kind) -> Result<()> {
    let turn = new_turn_id();
    let ctx = Ctx { app, user, turn: &turn };
    let today = ctx.today();
    let (days, name, title) = match kind {
        // A couple of days ahead, so preparation can be suggested in time.
        Kind::Morning => (3, "morning briefing", Msg::BriefingTitle),
        Kind::Weekly => (7, "weekly review", Msg::ReviewTitle),
    };
    let data = agenda::gather(ctx, today, timeutil::add_days(today, days - 1)).await?;
    let mut system = SYSTEM.replace("{kind}", name).replace("{language}", user.lang.name());
    if !user.settings.nudges {
        system.push_str("\nThe user turned suggestions off: give none.");
    }
    let prompt = format!(
        "Today is {} {today}.\n{}",
        today.strftime("%A"),
        serde_json::to_string(&data)?
    );
    let dir = app.cfg.user_dir(user.id).join("briefing");
    let request = agent::Request {
        prompt: &prompt,
        system: &system,
        dir: &dir,
        model: &user.settings.model,
        mcp_token: None,
        session: agent::Session::None,
    };
    match agent::run(app, user, request).await {
        Ok(text) if !text.trim().is_empty() => {
            render::send_markdown(app, user.chat_id, &text, vec![]).await?;
            agent::chat::remember(app, user.id, "bot", &text).await?;
        }
        other => {
            if let Err(e) = other {
                tracing::warn!(user = user.id, "briefing without Claude: {e}");
            }
            let mut html = format!("<b>{}</b>\n\n", t(user.lang, title));
            let mut shown = data;
            shown.to = match kind {
                Kind::Morning => today,
                Kind::Weekly => shown.to,
            };
            html.push_str(&render::agenda(user.lang, &shown, today));
            if kind == Kind::Weekly && !shown.someday.is_empty() {
                html.push_str(&format!("\n\n{}", render::someday(user.lang, &shown.someday)));
            }
            render::send_html(app, user.chat_id, &html, vec![]).await?;
            agent::chat::remember(app, user.id, "bot", &t(user.lang, title)).await?;
        }
    }
    Ok(())
}
