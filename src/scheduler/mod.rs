//! Everything the bot does unprompted. State lives in the database, so a restart loses nothing.

pub mod briefing;
pub mod policy;

use std::{sync::Arc, time::Duration};

use anyhow::Result;
use jiff::civil::{Time, Weekday};

use crate::{
    App, agent,
    domain::{
        Ctx, alarms,
        events::describe,
        journal, local, new_turn_id,
        reminders::{self, Reminder, kind},
        users::{self, User},
    },
    google::{self, Google, GoogleError, calendar::When},
    i18n::{Msg, t, tf},
    sync,
    telegram::render::{self, Keyboard, button},
    timeutil,
};

const TICK: Duration = Duration::from_secs(30);
/// An alarm found this late, after downtime, would only startle: it is announced without ringing.
const ALARM_LATE: i64 = 30 * 60;
/// Google is polled every this many ticks.
const SYNC_EVERY: u64 = 10;

pub async fn run(app: Arc<App>) {
    let mut ticks = 0u64;
    let mut interval = tokio::time::interval(TICK);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        if ticks.is_multiple_of(SYNC_EVERY)
            && let Err(e) = sync_all(&app).await
        {
            tracing::error!("sync: {e:#}");
        }
        if let Err(e) = tick(&app).await {
            tracing::error!("scheduler: {e:#}");
        }
        ticks += 1;
    }
}

fn background() -> String {
    format!("{}{}", journal::BACKGROUND, new_turn_id())
}

/// Records that something happened for a period; `false` if it already had.
async fn once(app: &App, user_id: i64, kind: &str, period: &str) -> Result<bool> {
    Ok(
        sqlx::query("INSERT OR IGNORE INTO runs (user_id, kind, period) VALUES (?, ?, ?)")
            .bind(user_id)
            .bind(kind)
            .bind(period)
            .execute(&app.db)
            .await?
            .rows_affected()
            > 0,
    )
}

pub async fn sync_all(app: &App) -> Result<()> {
    for user in users::active(app).await? {
        if let Err(e) = sync_user(app, &user).await {
            tracing::warn!(user = user.id, "sync failed: {e:#}");
            let gone = matches!(e.downcast_ref(), Some(GoogleError::Revoked | GoogleError::NotConnected));
            let today = timeutil::local(app.now(), &user.tz()).date().to_string();
            if gone && once(app, user.id, "google_revoked", &today).await? {
                render::say(app, &user, Msg::GoogleRevoked).await?;
            }
        }
    }
    Ok(())
}

async fn sync_user(app: &App, user: &User) -> Result<()> {
    let turn = background();
    let ctx = Ctx { app, user, turn: &turn };
    // Alerts are queued like reminders, so quiet hours apply and a restart keeps them.
    for alert in sync::calendars(ctx).await? {
        sqlx::query("INSERT INTO reminders (user_id, kind, title, fire_at) VALUES (?, ?, ?, ?)")
            .bind(user.id)
            .bind(policy::ALERT)
            .bind(alert)
            .bind(app.now())
            .execute(&app.db)
            .await?;
    }
    sync::tasks(ctx).await
}

pub async fn tick(app: &Arc<App>) -> Result<()> {
    for user in users::active(app).await? {
        if let Err(e) = deliver_due(app, &user).await {
            tracing::warn!(user = user.id, "reminders: {e:#}");
        }
        if let Err(e) = surface_someday(app, &user).await {
            tracing::warn!(user = user.id, "someday: {e:#}");
        }
        briefings(app, &user).await?;
    }
    housekeeping(app).await
}

/// Checks the subject is still what the reminder was made for.
async fn still_current(app: &App, user: &User, r: &Reminder) -> Result<bool> {
    let google = Google { app, user };
    let (Some(container), Some(item)) = (&r.container_id, &r.item_id) else {
        return Ok(true);
    };
    let current = match r.kind.as_str() {
        kind::TASK => google.task(container, item).await.map(|t| !t.done),
        kind::EVENT | kind::TENTATIVE | kind::CHECKIN => google
            .event(container, item)
            .await
            .map(|e| Some(e.start.ts(&user.tz())) == r.subject_ts),
        _ => return Ok(true),
    };
    match current {
        Ok(current) => Ok(current),
        Err(e) if google::is_not_found(&e) => Ok(false),
        // Better a possibly outdated reminder than none while Google is unreachable.
        Err(e) => {
            tracing::warn!("cannot check a reminder's subject: {e:#}");
            Ok(true)
        }
    }
}

fn message(user: &User, r: &Reminder, app: &App) -> (String, Keyboard) {
    let lang = user.lang;
    let ctx = Ctx { app, user, turn: "" };
    let when = r.subject_ts.map(|ts| describe(ctx, When::At(ts))).unwrap_or_default();
    let data = |action: &str| format!("rem:{}:{action}", r.id);
    let done = || button(t(lang, Msg::ButtonDone), data("done"));
    let hour = || button(t(lang, Msg::ButtonSnooze1h), data("1h"));
    let tomorrow = || button(t(lang, Msg::ButtonSnoozeTomorrow), data("tom"));
    let title = [("title", r.title.as_str()), ("when", when.as_str())];
    let (text, mut keyboard) = match r.kind.as_str() {
        kind::EVENT => (tf(lang, Msg::ReminderEvent, &title), vec![vec![done(), hour()]]),
        kind::TASK => (
            tf(lang, Msg::ReminderTask, &title),
            vec![vec![done(), hour(), tomorrow()]],
        ),
        kind::WAITING => (
            tf(lang, Msg::ReminderWaiting, &title),
            vec![vec![
                button(t(lang, Msg::ButtonYes), data("yes")),
                button(t(lang, Msg::ButtonNotYet), data("later")),
            ]],
        ),
        kind::TENTATIVE => (
            tf(lang, Msg::ReminderTentative, &title),
            vec![vec![
                button(t(lang, Msg::ButtonYes), data("yes")),
                button(t(lang, Msg::ButtonNo), data("no")),
                button(t(lang, Msg::ButtonNotYet), data("later")),
            ]],
        ),
        kind::CHECKIN => (
            tf(lang, Msg::ReminderCheckin, &title),
            vec![vec![button(t(lang, Msg::ButtonNothing), data("done"))]],
        ),
        // Alerts are complete sentences already.
        policy::ALERT => (r.title.clone(), vec![]),
        _ => (
            tf(lang, Msg::ReminderCustom, &title),
            vec![vec![done(), hour(), tomorrow()]],
        ),
    };
    // Waking up often takes one more round.
    if let Some(row) = keyboard.first_mut().filter(|_| r.alarm) {
        row.insert(1, button(t(lang, Msg::ButtonSnooze10m), data("10m")));
    }
    (text, keyboard)
}

async fn deliver_due(app: &App, user: &User) -> Result<()> {
    let now = app.now();
    let tz = user.tz();
    let due: Vec<Reminder> = sqlx::query_as(
        "SELECT * FROM reminders WHERE user_id = ? AND status = 'pending' AND fire_at <= ? ORDER BY fire_at LIMIT 20",
    )
    .bind(user.id)
    .bind(now)
    .fetch_all(&app.db)
    .await?;
    let today = timeutil::local(now, &tz).date().to_string();
    for r in due {
        let item = policy::Item {
            kind: &r.kind,
            attempts: r.attempts,
            subject_ts: r.subject_ts,
            fire_at: r.fire_at,
            alarm: r.alarm,
        };
        match policy::delivery(&item, now, &user.settings, &tz) {
            policy::Delivery::Drop => {
                reminders::set_status(app, user.id, r.id, "sent").await?;
                continue;
            }
            policy::Delivery::Defer(until) => {
                sqlx::query("UPDATE reminders SET fire_at = ? WHERE id = ?")
                    .bind(until)
                    .bind(r.id)
                    .execute(&app.db)
                    .await?;
                continue;
            }
            policy::Delivery::Send => {}
        }
        if r.kind == kind::CHECKIN && !user.settings.checkins {
            reminders::set_status(app, user.id, r.id, "cancelled").await?;
            continue;
        }
        if !still_current(app, user, &r).await? {
            // A moved event gets a fresh reminder from the next sync.
            reminders::set_status(app, user.id, r.id, "cancelled").await?;
            continue;
        }
        if policy::is_nudge(&r.kind, r.attempts) && !r.persistent {
            let (count,): (i64,) =
                sqlx::query_as("SELECT COUNT(*) FROM runs WHERE user_id = ? AND kind = 'nudge' AND period LIKE ?")
                    .bind(user.id)
                    .bind(format!("{today}:%"))
                    .fetch_one(&app.db)
                    .await?;
            if count >= policy::DAILY_NUDGE_CAP {
                let tomorrow = timeutil::add_days(timeutil::local(now, &tz).date(), 1);
                let until = timeutil::to_ts(tomorrow, Time::constant(9, 0, 0, 0), &tz);
                sqlx::query("UPDATE reminders SET fire_at = ? WHERE id = ?")
                    .bind(until)
                    .bind(r.id)
                    .execute(&app.db)
                    .await?;
                continue;
            }
            once(app, user.id, "nudge", &format!("{today}:{}:{}", r.id, r.attempts)).await?;
        }
        let (mut text, keyboard) = message(user, &r, app);
        // The receipt is saved at once, so a failure further on cannot ring a second time.
        if r.alarm && r.attempts == 0 && r.receipt.is_none() && now - r.fire_at <= ALARM_LATE {
            match alarms::ring(app, user.id, &text, alarms::EXPIRE).await {
                Ok(receipt) => {
                    sqlx::query("UPDATE reminders SET receipt = ? WHERE id = ?")
                        .bind(receipt)
                        .bind(r.id)
                        .execute(&app.db)
                        .await?;
                }
                Err(e) => {
                    tracing::warn!(user = user.id, "alarm failed: {e:#}");
                    let warning = tf(user.lang, Msg::AlarmFailed, &[("error", &e.to_string())]);
                    text = format!("{text}\n\n{warning}");
                }
            }
        }
        render::send(app, user.chat_id, &text, keyboard).await?;
        agent::chat::remember(app, user.id, "bot", &text).await?;
        let sent = r.attempts + 1;
        match policy::follow_up(&r.kind, r.persistent, sent, now, &tz) {
            Some(next) => {
                sqlx::query("UPDATE reminders SET fire_at = ?, attempts = ? WHERE id = ?")
                    .bind(next)
                    .bind(sent)
                    .bind(r.id)
                    .execute(&app.db)
                    .await?;
            }
            None => {
                sqlx::query("UPDATE reminders SET status = 'sent', attempts = ? WHERE id = ?")
                    .bind(sent)
                    .bind(r.id)
                    .execute(&app.db)
                    .await?;
            }
        }
    }
    Ok(())
}

/// Daytime, not muted: a good moment to bring something up unasked.
fn interruptible(app: &App, user: &User) -> bool {
    let local = timeutil::local(app.now(), &user.tz());
    user.settings.muted_until <= app.now()
        && policy::quiet_until(app.now(), &user.settings, &user.tz()).is_none()
        && local.hour() >= 9
}

/// Announces loosely dated items when their window opens.
async fn surface_someday(app: &App, user: &User) -> Result<()> {
    if !interruptible(app, user) {
        return Ok(());
    }
    let turn = background();
    let ctx = Ctx { app, user, turn: &turn };
    let today = ctx.today().to_string();
    for item in local::someday(ctx)
        .await?
        .into_iter()
        .filter(|s| !s.surfaced && s.window_start <= today)
    {
        sqlx::query("UPDATE someday SET surfaced = 1 WHERE id = ?")
            .bind(item.id)
            .execute(&app.db)
            .await?;
        let text = tf(
            user.lang,
            Msg::SomedayOpen,
            &[("title", &item.title), ("when", &item.window_label)],
        );
        let data = |action: &str| format!("some:{}:{action}", item.id);
        let keyboard = vec![vec![
            button(t(user.lang, Msg::ButtonSchedule), data("when")),
            button(t(user.lang, Msg::ButtonLater), data("later")),
            button(t(user.lang, Msg::ButtonDrop), data("drop")),
        ]];
        render::send(app, user.chat_id, &text, keyboard).await?;
        agent::chat::remember(app, user.id, "bot", &text).await?;
    }
    Ok(())
}

/// Whether a daily time has come, within a few hours so that a late start doesn't send it at night.
fn is_time(now: Time, setting: &str) -> bool {
    let Ok(at) = timeutil::parse_time(setting) else {
        return false;
    };
    let minutes = |t: Time| i32::from(t.hour()) * 60 + i32::from(t.minute());
    (0..240).contains(&(minutes(now) - minutes(at)))
}

async fn briefings(app: &Arc<App>, user: &User) -> Result<()> {
    if user.settings.muted_until > app.now() {
        return Ok(());
    }
    let local = timeutil::local(app.now(), &user.tz());
    let today = local.date().to_string();
    let mut due = Vec::new();
    if is_time(local.time(), &user.settings.briefing) && once(app, user.id, "briefing", &today).await? {
        due.push(briefing::Kind::Morning);
    }
    if local.date().weekday() == Weekday::Sunday
        && is_time(local.time(), &user.settings.review)
        && once(app, user.id, "review", &today).await?
    {
        due.push(briefing::Kind::Weekly);
    }
    for kind in due {
        // Claude takes a while; reminders must not wait for it.
        let (app, user) = (app.clone(), user.clone());
        tokio::spawn(async move {
            if let Err(e) = briefing::send(&app, &user, kind).await {
                tracing::warn!(user = user.id, "briefing failed: {e:#}");
            }
        });
    }
    Ok(())
}

/// Nightly backup (the last seven are kept) and removal of expired rows.
async fn housekeeping(app: &App) -> Result<()> {
    let today = timeutil::local(app.now(), &timeutil::zone(&app.cfg.default_timezone))
        .date()
        .to_string();
    if !once(app, 0, "backup", &today).await? {
        return Ok(());
    }
    let dir = app.cfg.data_dir.join("backups");
    tokio::fs::create_dir_all(&dir).await?;
    let target = dir.join(format!("taskobot-{today}.db"));
    let _ = tokio::fs::remove_file(&target).await;
    sqlx::query("VACUUM INTO ?")
        .bind(target.to_string_lossy().into_owned())
        .execute(&app.db)
        .await?;
    let mut backups = Vec::new();
    let mut entries = tokio::fs::read_dir(&dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        backups.push(entry.path());
    }
    backups.sort();
    for old in backups.iter().take(backups.len().saturating_sub(7)) {
        tokio::fs::remove_file(old).await?;
    }
    let month_ago = app.now() - 30 * 86400;
    for sql in [
        "DELETE FROM journal WHERE created_at < ?",
        "DELETE FROM pending_actions WHERE expires_at < ?",
        "DELETE FROM reminders WHERE status != 'pending' AND fire_at < ?",
        "DELETE FROM inbox WHERE created_at < ?",
        "DELETE FROM oauth_states WHERE expires_at < ?",
    ] {
        sqlx::query(sql).bind(month_ago).execute(&app.db).await?;
    }
    crate::domain::attachments::prune(app).await?;
    let cutoff = timeutil::local(month_ago, &timeutil::zone("UTC")).date().to_string();
    sqlx::query("DELETE FROM runs WHERE period < ?")
        .bind(cutoff)
        .execute(&app.db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn briefing_window() {
        let t = |h, m| Time::constant(h, m, 0, 0);
        assert!(is_time(t(8, 0), "08:00"));
        assert!(is_time(t(11, 59), "08:00"));
        assert!(!is_time(t(12, 0), "08:00"));
        assert!(!is_time(t(7, 59), "08:00"));
        assert!(!is_time(t(8, 0), ""));
    }
}
