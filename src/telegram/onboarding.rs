//! First-run setup, and the same steps again for reconnecting.

use anyhow::Result;
use teloxide::{
    prelude::*,
    types::{ChatId, InlineKeyboardButton, InlineKeyboardMarkup, MessageId, ParseMode},
};

use super::render::{self, Keyboard, button, escape};
use crate::{
    App, agent,
    domain::{
        Ctx, alarms, calendars, credentials, new_turn_id,
        users::{self, User, step},
    },
    google::{Google, oauth},
    i18n::{Msg, t, tf},
    sync,
};

async fn reload(app: &App, user: &User) -> Result<User> {
    Ok(users::by_id(app, user.id).await?.expect("user exists"))
}

/// Sends whatever the user's current step needs from them.
pub async fn prompt(app: &App, user: &User) -> Result<()> {
    match user.step.as_str() {
        step::LANGUAGE => ask_language(app, user).await,
        step::GOOGLE => ask_google(app, user).await,
        step::CALENDARS => {
            render::send(
                app,
                user.chat_id,
                &t(user.lang, Msg::ChooseCalendars),
                calendar_keyboard(app, user).await?,
            )
            .await
        }
        step::STARTER => {
            let names = missing_starters(app, user).await?.join(", ");
            let text = tf(user.lang, Msg::OfferCalendars, &[("names", &names)]);
            let keyboard = vec![vec![
                button(t(user.lang, Msg::CreateThese), "starter:yes"),
                button(t(user.lang, Msg::NoThanks), "starter:no"),
            ]];
            render::send(app, user.chat_id, &text, keyboard).await
        }
        step::CLAUDE => ask_claude(app, user).await,
        _ => render::say(app, user, Msg::Help).await,
    }
}

pub async fn ask_language(app: &App, user: &User) -> Result<()> {
    let keyboard = vec![vec![button("🇬🇧 English", "lang:en"), button("🇧🇷 Português", "lang:pt")]];
    render::send(app, user.chat_id, &t(user.lang, Msg::ChooseLanguage), keyboard).await
}

pub async fn ask_google(app: &App, user: &User) -> Result<()> {
    let link = oauth::sign_in_url(app, user.id).await?;
    let text = t(user.lang, Msg::ConnectGoogle);
    let url_button = InlineKeyboardButton::url(t(user.lang, Msg::ConnectGoogleButton), link.parse()?);
    let sent = app
        .bot
        .send_message(ChatId(user.chat_id), &text)
        .reply_markup(InlineKeyboardMarkup::new(vec![vec![url_button]]))
        .await;
    // Telegram refuses some URLs in buttons (localhost during development).
    if sent.is_err() {
        render::send(app, user.chat_id, &format!("{text}\n{link}"), vec![]).await?;
    }
    Ok(())
}

pub async fn ask_claude(app: &App, user: &User) -> Result<()> {
    let msg = if app.cfg.owner_id == Some(user.telegram_id) {
        Msg::ConnectClaudeOwner
    } else {
        Msg::ConnectClaudeOther
    };
    render::send_html(app, user.chat_id, &t(user.lang, msg), vec![]).await
}

pub async fn choose_language(app: &App, user: &User, code: &str) -> Result<()> {
    users::set_setting(app, user, "language", code).await?;
    super::set_chat_commands(app, user.chat_id, crate::i18n::Lang::parse(code)).await;
    if user.step == step::LANGUAGE {
        users::set_step(app, user.id, step::GOOGLE).await?;
        prompt(app, &reload(app, user).await?).await?;
    } else {
        render::say(app, &reload(app, user).await?, Msg::SettingsChanged).await?;
    }
    Ok(())
}

/// Runs after the OAuth callback stored the tokens.
pub async fn google_connected(app: &App, user: &User) -> Result<()> {
    let google = Google { app, user };
    let turn = new_turn_id();
    calendars::refresh(Ctx { app, user, turn: &turn }).await?;
    let first_time = matches!(user.step.as_str(), step::LANGUAGE | step::GOOGLE);
    if first_time
        && let Ok(timezone) = google.timezone().await
        && crate::timeutil::valid_zone(&timezone)
    {
        users::set_timezone(app, user.id, &timezone).await?;
    }
    render::say(app, user, Msg::GoogleConnected).await?;
    if first_time {
        users::set_step(app, user.id, step::CALENDARS).await?;
        prompt(app, &reload(app, user).await?).await?;
    }
    Ok(())
}

pub async fn calendar_keyboard(app: &App, user: &User) -> Result<Keyboard> {
    let mut keyboard: Keyboard = calendars::all(app, user)
        .await?
        .iter()
        .take(90)
        .map(|c| {
            let mark = if c.selected { "✅" } else { "⬜" };
            let mut name: String = c.name.chars().take(40).collect();
            if !c.writable {
                name = format!("{name} ({})", t(user.lang, Msg::ReadOnly));
            }
            vec![button(format!("{mark} {name}"), format!("cal:{}", c.key))]
        })
        .collect();
    keyboard.push(vec![button(t(user.lang, Msg::Done), "cal:done")]);
    Ok(keyboard)
}

pub async fn calendar_pressed(app: &App, user: &User, which: &str, message: Option<MessageId>) -> Result<()> {
    if let Ok(key) = which.parse::<i64>() {
        let turn = new_turn_id();
        if !calendars::toggle(Ctx { app, user, turn: &turn }, key).await? {
            return render::say(app, user, Msg::KeepOneCalendar).await;
        }
        if let Some(message) = message {
            let markup = InlineKeyboardMarkup::new(calendar_keyboard(app, user).await?);
            app.bot
                .edit_message_reply_markup(ChatId(user.chat_id), message)
                .reply_markup(markup)
                .await?;
        }
        return Ok(());
    }
    if let Some(message) = message {
        let _ = app.bot.edit_message_reply_markup(ChatId(user.chat_id), message).await;
    }
    if user.step == step::CALENDARS {
        let next = if missing_starters(app, user).await?.is_empty() {
            step::CLAUDE
        } else {
            step::STARTER
        };
        users::set_step(app, user.id, next).await?;
        advance(app, &reload(app, user).await?).await?;
    } else {
        render::say(app, user, Msg::SettingsChanged).await?;
    }
    Ok(())
}

/// The suggested calendars the user does not already use.
async fn missing_starters(app: &App, user: &User) -> Result<Vec<String>> {
    let have: Vec<String> = calendars::usable(app, user)
        .await?
        .iter()
        .map(|c| c.name.to_lowercase())
        .collect();
    Ok(t(user.lang, Msg::StarterCalendars)
        .split(", ")
        .filter(|name| !have.contains(&name.to_lowercase()))
        .map(str::to_string)
        .collect())
}

/// Skips the Claude step when a credential is already stored, then prompts.
async fn advance(app: &App, user: &User) -> Result<()> {
    if user.step == step::CLAUDE && credentials::get(app, user.id, credentials::CLAUDE).await?.is_some() {
        return finish(app, user).await;
    }
    prompt(app, user).await
}

/// The answer to the offer of new calendars: `Some` names typed by the user, or the suggested ones.
/// `create: false` keeps just what they have.
pub async fn starter_calendars(app: &App, user: &User, create: bool, names: Option<&str>) -> Result<()> {
    if user.step != step::STARTER {
        return Ok(());
    }
    if create {
        let names: Vec<String> = match names {
            Some(typed) => typed
                .split(',')
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .take(10)
                .map(str::to_string)
                .collect(),
            None => missing_starters(app, user).await?,
        };
        if names.is_empty() {
            return prompt(app, user).await;
        }
        let turn = new_turn_id();
        let ctx = Ctx { app, user, turn: &turn };
        let mut created = Vec::new();
        for name in names {
            created.push(calendars::create(ctx, &name).await?.name);
        }
        let text = tf(user.lang, Msg::CalendarsCreated, &[("names", &created.join(", "))]);
        render::send(app, user.chat_id, &text, vec![]).await?;
    }
    users::set_step(app, user.id, step::CLAUDE).await?;
    advance(app, &reload(app, user).await?).await
}

async fn finish(app: &App, user: &User) -> Result<()> {
    users::set_step(app, user.id, step::READY).await?;
    let user = reload(app, user).await?;
    let briefing = if user.settings.briefing.is_empty() {
        t(user.lang, Msg::Off)
    } else {
        user.settings.briefing.clone()
    };
    let text = tf(
        user.lang,
        Msg::Ready,
        &[("timezone", &user.timezone), ("briefing", &briefing)],
    );
    render::send(app, user.chat_id, &text, vec![]).await?;
    // The first pass only takes a baseline, so nothing already there is reported as new.
    let turn = format!("{}{}", crate::domain::journal::BACKGROUND, new_turn_id());
    if let Err(e) = sync::calendars(Ctx {
        app,
        user: &user,
        turn: &turn,
    })
    .await
    {
        tracing::warn!("first sync failed: {e:#}");
    }
    Ok(())
}

/// Pulls an Anthropic key or token out of a message. Terminals often wrap them across lines.
pub fn find_secret(text: &str) -> Option<String> {
    let joined = if text.trim_start().starts_with("sk-ant-") {
        text.split_whitespace().collect::<String>()
    } else {
        text.to_string()
    };
    let start = joined.find("sk-ant-")?;
    let secret: String = joined[start..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    (secret.len() > 12).then_some(secret)
}

/// Like any secret, the key leaves the chat first.
pub async fn receive_alarm_key(app: &App, user: &User, key: &str, message: MessageId) -> Result<()> {
    if app.bot.delete_message(ChatId(user.chat_id), message).await.is_err() {
        render::say(app, user, Msg::DeleteFailed).await?;
    }
    if !alarms::connect(app, user.id, key).await? {
        return render::say(app, user, Msg::AlarmBadKey).await;
    }
    render::say(app, user, Msg::AlarmConnected).await?;
    ring_test(app, user).await
}

/// Rings the phone once so the user can hear what they will get.
pub async fn ring_test(app: &App, user: &User) -> Result<()> {
    if let Err(e) = alarms::ring(app, user.id, &t(user.lang, Msg::AlarmTest), alarms::TEST_EXPIRE).await {
        let text = tf(user.lang, Msg::AlarmFailed, &[("error", &e.to_string())]);
        render::send(app, user.chat_id, &text, vec![]).await?;
    }
    Ok(())
}

/// The message holding the secret is deleted before anything else happens.
pub async fn receive_secret(app: &App, user: &User, secret: &str, message: MessageId) -> Result<()> {
    if app.bot.delete_message(ChatId(user.chat_id), message).await.is_err() {
        render::say(app, user, Msg::DeleteFailed).await?;
    }
    if !agent::may_use(app, user, secret) {
        return render::say(app, user, Msg::TokenNotAllowed).await;
    }
    render::say(app, user, Msg::TokenChecking).await?;
    let dir = app.cfg.user_dir(user.id).join("check");
    let request = agent::Request {
        prompt: "Reply with the single word OK.",
        system: "You are a connection test.",
        dir: &dir,
        model: "haiku",
        mcp_token: None,
        session: agent::Session::None,
    };
    match agent::run_with(app, user, secret, request).await {
        // A usage limit still proves the credential is accepted.
        Ok(_) | Err(agent::Failure::Limit(_)) => {}
        Err(e) => {
            let text = tf(user.lang, Msg::TokenBad, &[("error", &escape(&e.to_string()))]);
            return render::send_html(app, user.chat_id, &text, vec![]).await;
        }
    }
    credentials::put(app, user.id, credentials::CLAUDE, secret.as_bytes()).await?;
    sqlx::query("DELETE FROM sessions WHERE user_id = ?")
        .bind(user.id)
        .execute(&app.db)
        .await?;
    app.bot
        .send_message(ChatId(user.chat_id), t(user.lang, Msg::TokenOk))
        .parse_mode(ParseMode::Html)
        .await?;
    if user.step == step::CLAUDE {
        finish(app, user).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::find_secret;

    #[test]
    fn finds_wrapped_and_embedded_secrets() {
        assert_eq!(
            find_secret("sk-ant-oat01-abc\n  def_GHI").as_deref(),
            Some("sk-ant-oat01-abcdef_GHI")
        );
        assert_eq!(
            find_secret("here: sk-ant-api03-abcdef thanks").as_deref(),
            Some("sk-ant-api03-abcdef")
        );
        assert_eq!(find_secret("what is sk-ant-?"), None);
        assert_eq!(find_secret("hello"), None);
    }
}
