//! Slash commands. None of them uses the AI.

use anyhow::Result;
use teloxide::{
    prelude::*,
    types::{ChatId, InputFile},
};

use super::{
    onboarding,
    render::{self, Keyboard, button, escape},
};
use crate::{
    App,
    domain::{
        Ctx, agenda, alarms, credentials, journal, local, new_turn_id, tasks,
        users::{self, User, step},
    },
    i18n::{Lang, Msg, t, tf},
    timeutil,
};

/// `(command, description)` as registered with Telegram.
pub const MENU: [(&str, Msg); 15] = [
    ("today", Msg::CmdToday),
    ("week", Msg::CmdWeek),
    ("tasks", Msg::CmdTasks),
    ("someday", Msg::CmdSomeday),
    ("waiting", Msg::CmdWaiting),
    ("notes", Msg::CmdNotes),
    ("lists", Msg::CmdLists),
    ("undo", Msg::CmdUndo),
    ("mute", Msg::CmdMute),
    ("alarm", Msg::CmdAlarm),
    ("settings", Msg::CmdSettings),
    ("connect", Msg::CmdConnect),
    ("status", Msg::CmdStatus),
    ("export", Msg::CmdExport),
    ("help", Msg::CmdHelp),
];

/// Splits `/cmd@botname rest`.
pub fn parse(text: &str) -> Option<(String, &str)> {
    let rest = text.strip_prefix('/')?;
    let (head, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let name = head.split('@').next().unwrap_or(head);
    Some((name.to_ascii_lowercase(), args.trim()))
}

pub async fn handle(app: &App, user: &User, command: &str, args: &str) -> Result<()> {
    match command {
        "start" => {
            if user.ready() {
                return render::say(app, user, Msg::Help).await;
            }
            return onboarding::prompt(app, user).await;
        }
        "help" => return render::say(app, user, Msg::Help).await,
        "status" => return status(app, user).await,
        "connect" if user.step != step::LANGUAGE => {
            let keyboard = vec![vec![button("Google", "conn:google"), button("Claude", "conn:claude")]];
            return render::send(app, user.chat_id, &t(user.lang, Msg::ReconnectWhich), keyboard).await;
        }
        _ => {}
    }
    if !user.ready() {
        render::say(app, user, Msg::FinishSetup).await?;
        return onboarding::prompt(app, user).await;
    }
    if command == "alarm" {
        return alarm(app, user, args).await;
    }
    let turn = new_turn_id();
    let ctx = Ctx { app, user, turn: &turn };
    let today = ctx.today();
    let lang = user.lang;
    let html = match command {
        "today" => render::agenda(lang, &agenda::gather(ctx, today, today).await?, today),
        "week" => render::agenda(
            lang,
            &agenda::gather(ctx, today, timeutil::add_days(today, 6)).await?,
            today,
        ),
        "tasks" => {
            let open = tasks::open(ctx).await?;
            if open.is_empty() {
                t(lang, Msg::NoTasks)
            } else {
                open.iter()
                    .map(|x| render::task_line(lang, x, today))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        "someday" => render::someday(lang, &local::someday(ctx).await?),
        "waiting" => render::waiting(lang, &local::waiting(ctx).await?, today),
        "notes" => render::notes(lang, &local::notes(ctx, args).await?),
        "lists" => {
            let name = (!args.is_empty()).then_some(args);
            render::lists(lang, &local::list_items(ctx, name).await?)
        }
        "undo" => match journal::last_turn(ctx).await? {
            Some(last) => return super::callbacks::undo(ctx, &last).await,
            None => t(lang, Msg::NothingToUndo),
        },
        "mute" => mute(app, user, args).await?,
        "settings" => return settings(app, user, args).await,
        "export" => {
            let file = InputFile::memory(local::export(ctx).await?.into_bytes()).file_name("taskobot-export.md");
            app.bot
                .send_document(ChatId(user.chat_id), file)
                .caption(t(lang, Msg::ExportCaption))
                .await?;
            return Ok(());
        }
        _ => t(lang, Msg::Help).replace('<', "&lt;"),
    };
    render::send_html(app, user.chat_id, &html, vec![]).await
}

async fn mute(app: &App, user: &User, args: &str) -> Result<String> {
    let mut settings = user.settings.clone();
    if args.eq_ignore_ascii_case("off") {
        settings.muted_until = 0;
        users::save_settings(app, user.id, &settings).await?;
        return Ok(t(user.lang, Msg::Unmuted));
    }
    let Some(minutes) = timeutil::parse_offset(args).ok().filter(|m| *m > 0) else {
        return Ok(t(user.lang, Msg::MuteUsage));
    };
    settings.muted_until = app.now() + minutes * 60;
    users::save_settings(app, user.id, &settings).await?;
    let until = timeutil::local(settings.muted_until, &user.tz());
    let when = format!(
        "{} {}",
        crate::i18n::date(user.lang, until.date(), timeutil::local(app.now(), &user.tz()).date()),
        timeutil::hhmm(until.time())
    );
    Ok(tf(user.lang, Msg::Muted, &[("when", &when)]))
}

async fn alarm(app: &App, user: &User, args: &str) -> Result<()> {
    if !alarms::available(app) {
        return render::say(app, user, Msg::AlarmUnavailable).await;
    }
    if !alarms::connected(app, user.id).await? {
        return render::say(app, user, Msg::AlarmSetup).await;
    }
    match args {
        "test" => onboarding::ring_test(app, user).await,
        "off" => {
            alarms::disconnect(app, user.id).await?;
            render::say(app, user, Msg::AlarmOff).await
        }
        _ => render::say(app, user, Msg::AlarmReady).await,
    }
}

async fn status(app: &App, user: &User) -> Result<()> {
    let state = |connected: bool| t(user.lang, if connected { Msg::Connected } else { Msg::NotConnected });
    let google = credentials::get(app, user.id, credentials::GOOGLE).await?.is_some();
    let claude = credentials::get(app, user.id, credentials::CLAUDE).await?.is_some();
    let text = tf(
        user.lang,
        Msg::Status,
        &[
            ("google", &state(google)),
            ("claude", &state(claude)),
            ("timezone", &user.timezone),
        ],
    );
    render::send(app, user.chat_id, &text, vec![]).await
}

pub fn settings_view(user: &User) -> (String, Keyboard) {
    let lang = user.lang;
    let s = &user.settings;
    let flag = |on: bool| t(lang, if on { Msg::On } else { Msg::Off });
    let time = |v: &str| if v.is_empty() { t(lang, Msg::Off) } else { v.to_string() };
    let quiet = if s.quiet_start.is_empty() {
        t(lang, Msg::Off)
    } else {
        format!("{}–{}", s.quiet_start, s.quiet_end)
    };
    let language = if lang == Lang::Pt { "Português" } else { "English" };
    let text = tf(
        lang,
        Msg::SettingsHeader,
        &[
            ("language", language),
            ("timezone", &escape(&user.timezone)),
            ("briefing", &time(&s.briefing)),
            ("review", &time(&s.review)),
            ("quiet", &quiet),
            ("nudges", &flag(s.nudges)),
            ("checkins", &flag(s.checkins)),
            ("alerts", &flag(s.alerts)),
            ("model", &s.model),
        ],
    );
    let toggle = |msg: Msg, name: &str, on: bool| {
        let next = if on { "off" } else { "on" };
        button(format!("{}: {}", t(lang, msg), flag(on)), format!("set:{name}:{next}"))
    };
    let model_index = users::MODELS.iter().position(|m| *m == s.model).unwrap_or(0);
    let next_model = users::MODELS[(model_index + 1) % users::MODELS.len()];
    let next_lang = if lang == Lang::Pt { "en" } else { "pt" };
    let keyboard = vec![
        vec![
            button(
                format!("{}: {language}", t(lang, Msg::SettingLanguage)),
                format!("set:language:{next_lang}"),
            ),
            button(
                format!("{}: {}", t(lang, Msg::SettingModel), s.model),
                format!("set:model:{next_model}"),
            ),
        ],
        vec![
            button(
                format!("{}: {}", t(lang, Msg::SettingBriefing), time(&s.briefing)),
                format!("set:briefing:{}", if s.briefing.is_empty() { "08:00" } else { "off" }),
            ),
            button(
                format!("{}: {}", t(lang, Msg::SettingReview), time(&s.review)),
                format!("set:review:{}", if s.review.is_empty() { "18:00" } else { "off" }),
            ),
        ],
        vec![
            toggle(Msg::SettingNudges, "nudges", s.nudges),
            toggle(Msg::SettingCheckins, "checkins", s.checkins),
        ],
        vec![
            toggle(Msg::SettingAlerts, "alerts", s.alerts),
            button(t(lang, Msg::SettingCalendars), "set:calendars:"),
        ],
    ];
    (text, keyboard)
}

async fn settings(app: &App, user: &User, args: &str) -> Result<()> {
    if let Some((name, value)) = args.split_once(char::is_whitespace) {
        if !users::set_setting(app, user, &name.to_ascii_lowercase(), value).await? {
            return render::say(app, user, Msg::BadSetting).await;
        }
    } else if !args.is_empty() {
        return render::say(app, user, Msg::BadSetting).await;
    }
    let user = users::by_id(app, user.id).await?.expect("user exists");
    let (text, keyboard) = settings_view(&user);
    render::send_html(app, user.chat_id, &text, keyboard).await
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn parses_commands() {
        assert_eq!(parse("/notes wifi mom"), Some(("notes".into(), "wifi mom")));
        assert_eq!(parse("/Today@my_bot"), Some(("today".into(), "")));
        assert_eq!(parse("today"), None);
    }
}
