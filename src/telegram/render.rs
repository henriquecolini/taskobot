//! Turning data into Telegram messages. Everything user- or model-written is HTML-escaped.

use anyhow::Result;
use jiff::civil::Date;
use teloxide::{
    prelude::*,
    types::{ChatId, InlineKeyboardButton, InlineKeyboardMarkup, LinkPreviewOptions, ParseMode},
};

use super::markdown;
use crate::{
    App,
    domain::{agenda::Agenda, local, tasks::TaskView, users::User},
    i18n::{self, Lang, Msg, t, tf},
};

const LIMIT: usize = 3800;

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Splits on line boundaries (or mid-line for a huge line). Counted in characters.
pub fn split(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut length = 0;
    for line in text.split_inclusive('\n') {
        let chars: Vec<char> = line.chars().collect();
        for piece in chars.chunks(LIMIT) {
            if length + piece.len() > LIMIT && !current.is_empty() {
                parts.push(std::mem::take(&mut current));
                length = 0;
            }
            current.extend(piece);
            length += piece.len();
        }
    }
    if !current.trim().is_empty() {
        parts.push(current);
    }
    parts
}

pub type Keyboard = Vec<Vec<InlineKeyboardButton>>;

pub fn button(label: impl Into<String>, data: impl Into<String>) -> InlineKeyboardButton {
    InlineKeyboardButton::callback(label.into(), data.into())
}

/// Link previews are off everywhere: Telegram would fetch any address that ended up in a message.
const NO_PREVIEW: LinkPreviewOptions = LinkPreviewOptions {
    is_disabled: true,
    url: None,
    prefer_small_media: false,
    prefer_large_media: false,
    show_above_text: false,
};

/// Sends one message as HTML, or as `plain` if Telegram rejects the markup.
async fn deliver(app: &App, chat_id: i64, html: &str, plain: &str, keyboard: Option<&Keyboard>) -> Result<()> {
    let request = |text: &str| {
        let request = app
            .bot
            .send_message(ChatId(chat_id), text)
            .link_preview_options(NO_PREVIEW);
        match keyboard.filter(|k| !k.is_empty()) {
            Some(k) => request.reply_markup(InlineKeyboardMarkup::new(k.clone())),
            None => request,
        }
    };
    if let Err(e) = request(html).parse_mode(ParseMode::Html).await {
        if !matches!(&e, teloxide::RequestError::Api(_)) {
            return Err(e.into());
        }
        // Deliver the words rather than nothing.
        request(plain).await?;
    }
    Ok(())
}

/// Sends text that is already safe HTML. Buttons go under the last part.
pub async fn send_html(app: &App, chat_id: i64, html: &str, keyboard: Keyboard) -> Result<()> {
    let parts = split(html);
    let last = parts.len().saturating_sub(1);
    for (i, part) in parts.iter().enumerate() {
        deliver(app, chat_id, part, part, (i == last).then_some(&keyboard)).await?;
    }
    Ok(())
}

/// Sends what Claude wrote, rendering its Markdown.
pub async fn send_markdown(app: &App, chat_id: i64, text: &str, keyboard: Keyboard) -> Result<()> {
    // Split first, so that no tag is cut in half.
    let parts = split(text);
    let last = parts.len().saturating_sub(1);
    for (i, part) in parts.iter().enumerate() {
        let keyboard = (i == last).then_some(&keyboard);
        deliver(app, chat_id, &markdown::to_html(part), part, keyboard).await?;
    }
    Ok(())
}

pub async fn send(app: &App, chat_id: i64, text: &str, keyboard: Keyboard) -> Result<()> {
    send_html(app, chat_id, &escape(text), keyboard).await
}

pub async fn say(app: &App, user: &User, msg: Msg) -> Result<()> {
    send(app, user.chat_id, &t(user.lang, msg), vec![]).await
}

fn day_name(lang: Lang, day: Date, today: Date) -> String {
    let date = i18n::date(lang, day, today);
    if day == today {
        format!("{} · {date}", t(lang, Msg::Today))
    } else if day == crate::timeutil::add_days(today, 1) {
        format!("{} · {date}", t(lang, Msg::Tomorrow))
    } else {
        date
    }
}

pub fn task_line(lang: Lang, task: &TaskView, today: Date) -> String {
    let mut line = format!("☐ {}", escape(&task.task.title));
    if let Some(due) = task.task.due {
        line.push_str(&format!(" — {}", i18n::date(lang, due, today)));
        if let Some(time) = &task.due_time {
            line.push_str(&format!(" {time}"));
        }
    }
    line.push_str(&format!(" <i>({})</i>", escape(&task.list)));
    line
}

/// Day by day, then overdue tasks. HTML.
pub fn agenda(lang: Lang, a: &Agenda, today: Date) -> String {
    let mut out = String::new();
    let mut day = a.from;
    while day <= a.to {
        let mut lines = Vec::new();
        for (date, name) in &a.birthdays {
            if *date == day {
                lines.push(escape(&tf(lang, Msg::BirthdayOf, &[("name", name)])));
            }
        }
        // Events that started earlier but still run are listed on the first day.
        for e in a
            .events
            .iter()
            .filter(|e| e.date == day || (day == a.from && e.date < day && e.until.is_some_and(|u| u >= day)))
        {
            let when = match (&e.start, &e.end) {
                (Some(s), Some(end)) => format!("{s}–{end}"),
                _ => t(lang, Msg::AllDay),
            };
            let mut line = format!("• {when} {}", escape(&e.title));
            if !e.location.is_empty() {
                line.push_str(&format!(" — {}", escape(&e.location)));
            }
            lines.push(line);
        }
        for task in a.tasks.iter().filter(|x| x.task.due == Some(day) && !x.overdue) {
            let time = task.due_time.as_ref().map(|t| format!(" {t}")).unwrap_or_default();
            lines.push(format!("☐ {}{time}", escape(&task.task.title)));
        }
        if !lines.is_empty() {
            out.push_str(&format!(
                "<b>{}</b>\n{}\n\n",
                day_name(lang, day, today),
                lines.join("\n")
            ));
        }
        day = crate::timeutil::add_days(day, 1);
    }
    if out.is_empty() {
        out = format!("{}\n\n", t(lang, Msg::NothingScheduled));
    }
    let overdue: Vec<_> = a
        .tasks
        .iter()
        .filter(|x| x.overdue)
        .map(|x| task_line(lang, x, today))
        .collect();
    if !overdue.is_empty() {
        out.push_str(&format!("<b>{}</b>\n{}\n", t(lang, Msg::Overdue), overdue.join("\n")));
    }
    out.trim_end().to_string()
}

pub fn someday(lang: Lang, items: &[local::Someday]) -> String {
    if items.is_empty() {
        return t(lang, Msg::NoSomeday);
    }
    let lines: Vec<_> = items
        .iter()
        .map(|s| format!("• {} — <i>{}</i>", escape(&s.title), escape(&s.window_label)))
        .collect();
    format!("<b>{}</b>\n{}", t(lang, Msg::SomedayHeader), lines.join("\n"))
}

pub fn waiting(lang: Lang, items: &[local::Waiting], today: Date) -> String {
    if items.is_empty() {
        return t(lang, Msg::NoWaiting);
    }
    let lines: Vec<_> = items
        .iter()
        .map(|w| {
            let date = w
                .follow_up
                .parse()
                .map(|d| i18n::date(lang, d, today))
                .unwrap_or_default();
            let who = if w.who.is_empty() {
                String::new()
            } else {
                format!(" ({})", escape(&w.who))
            };
            format!("• {}{who} — {date}", escape(&w.what))
        })
        .collect();
    format!("<b>{}</b>\n{}", t(lang, Msg::WaitingHeader), lines.join("\n"))
}

pub fn notes(lang: Lang, notes: &[local::Note]) -> String {
    if notes.is_empty() {
        return t(lang, Msg::NoNotes);
    }
    notes
        .iter()
        .map(|n| {
            let mut text = format!("<b>{}</b>\n{}", escape(&n.title), escape(&n.body));
            for file in crate::domain::attachments::parse(&n.files) {
                text.push_str(&format!("\n📎 {}", escape(&file.name)));
            }
            text
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub fn lists(lang: Lang, items: &[local::ListItem]) -> String {
    if items.is_empty() {
        return t(lang, Msg::NoLists);
    }
    let mut out = String::new();
    let mut current = String::new();
    for item in items {
        if item.list.to_lowercase() != current {
            current = item.list.to_lowercase();
            out.push_str(&format!("\n<b>{}</b>\n", escape(&item.list)));
        }
        let text = escape(&item.text);
        out.push_str(&if item.done {
            format!("☑ <s>{text}</s>\n")
        } else {
            format!("☐ {text}\n")
        });
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_long_messages_without_losing_text() {
        let text = "line é\n".repeat(2000);
        let parts = split(&text);
        assert!(parts.len() > 1 && parts.iter().all(|p| p.chars().count() <= LIMIT));
        assert_eq!(parts.concat(), text);
        assert_eq!(split(&"x".repeat(LIMIT * 2 + 1)).len(), 3);
    }
}
