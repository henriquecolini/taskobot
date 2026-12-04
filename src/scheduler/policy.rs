//! When a notification may be delivered, and whether it repeats. Pure, so it can be tested.

use jiff::{civil::Time, tz::TimeZone};

use crate::{
    domain::{reminders::kind, users::Settings},
    timeutil,
};

/// Unprompted messages (follow-ups, check-ins, alerts…) per day. Requested reminders don't count.
pub const DAILY_NUDGE_CAP: i64 = 12;

const GENTLE_AFTER: i64 = 3 * 3600;
const PERSISTENT_EVERY: i64 = 3 * 3600;

pub const ALERT: &str = "alert";

fn quiet_window(s: &Settings) -> Option<(Time, Time)> {
    let start = timeutil::parse_time(&s.quiet_start).ok()?;
    let end = timeutil::parse_time(&s.quiet_end).ok()?;
    (start != end).then_some((start, end))
}

/// When quiet hours that include `ts` end, or `None` if `ts` is not quiet.
pub fn quiet_until(ts: i64, s: &Settings, tz: &TimeZone) -> Option<i64> {
    let (start, end) = quiet_window(s)?;
    let local = timeutil::local(ts, tz);
    let now = local.time();
    let quiet = if start < end {
        now >= start && now < end
    } else {
        now >= start || now < end
    };
    if !quiet {
        return None;
    }
    let day = if now < end {
        local.date()
    } else {
        timeutil::add_days(local.date(), 1)
    };
    Some(timeutil::to_ts(day, end, tz))
}

/// Something the bot says on its own initiative, as opposed to a reminder that was asked for.
pub fn is_nudge(kind: &str, attempts: i64) -> bool {
    matches!(kind, kind::WAITING | kind::TENTATIVE | kind::CHECKIN | ALERT) || attempts > 0
}

#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    Send,
    /// Try again at this time.
    Defer(i64),
    /// Too late to be of any use.
    Drop,
}

pub struct Item<'a> {
    pub kind: &'a str,
    pub attempts: i64,
    /// Event start or task due time.
    pub subject_ts: Option<i64>,
    pub fire_at: i64,
    pub alarm: bool,
}

pub fn delivery(item: &Item, now: i64, s: &Settings, tz: &TimeZone) -> Delivery {
    // After downtime, don't announce what is long over.
    let stale = match item.kind {
        kind::EVENT => item.subject_ts.is_some_and(|start| now > start + 3600),
        kind::CHECKIN | ALERT => now > item.fire_at + 2 * 86400,
        _ => false,
    };
    if stale {
        return Delivery::Drop;
    }
    // An alarm was asked for at that very time: neither mute nor quiet hours hold it back.
    if item.alarm && item.attempts == 0 {
        return Delivery::Send;
    }
    let nudge = is_nudge(item.kind, item.attempts);
    if nudge && s.muted_until > now {
        return Delivery::Defer(s.muted_until);
    }
    if let Some(wake) = quiet_until(now, s, tz) {
        let urgent = match item.kind {
            // The user named the time.
            kind::CUSTOM => item.attempts == 0,
            // It happens before the quiet hours are over.
            kind::EVENT | kind::TASK => item.attempts == 0 && item.subject_ts.is_some_and(|t| t > now && t <= wake),
            _ => false,
        };
        if !urgent {
            return Delivery::Defer(wake);
        }
    }
    Delivery::Send
}

/// When to repeat a reminder nobody reacted to. `sent` counts deliveries so far, this one included.
pub fn follow_up(kind: &str, persistent: bool, sent: i64, now: i64, tz: &TimeZone) -> Option<i64> {
    if !matches!(kind, kind::TASK | kind::CUSTOM) {
        return None;
    }
    if persistent {
        return Some(now + PERSISTENT_EVERY);
    }
    // Gentle: once more after a few hours, once the next morning, then only briefings mention it.
    match sent {
        1 => Some(now + GENTLE_AFTER),
        2 => {
            let tomorrow = timeutil::add_days(timeutil::local(now, tz).date(), 1);
            Some(timeutil::to_ts(tomorrow, Time::constant(9, 0, 0, 0), tz))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> i64 {
        timeutil::parse_when(s, &tz()).unwrap()
    }

    fn tz() -> TimeZone {
        timeutil::zone("America/Sao_Paulo")
    }

    fn item(kind: &str, attempts: i64, subject_ts: Option<i64>, fire_at: i64) -> Item<'_> {
        Item {
            kind,
            attempts,
            subject_ts,
            fire_at,
            alarm: false,
        }
    }

    #[test]
    fn alarms_ignore_quiet_hours_and_mute_until_first_delivered() {
        let night = at("2026-12-05T03:00");
        let s = Settings {
            muted_until: night + 3600,
            ..Settings::default()
        };
        let alarm = Item {
            alarm: true,
            ..item(kind::CUSTOM, 0, None, night)
        };
        assert_eq!(delivery(&alarm, night, &s, &tz()), Delivery::Send);
        let again = Item { attempts: 1, ..alarm };
        assert!(matches!(delivery(&again, night, &s, &tz()), Delivery::Defer(_)));
    }

    #[test]
    fn quiet_hours_wrap_midnight() {
        let s = Settings::default();
        assert_eq!(
            quiet_until(at("2026-12-04T23:00"), &s, &tz()),
            Some(at("2026-12-05T08:00"))
        );
        assert_eq!(
            quiet_until(at("2026-12-05T07:59"), &s, &tz()),
            Some(at("2026-12-05T08:00"))
        );
        assert_eq!(quiet_until(at("2026-12-05T08:00"), &s, &tz()), None);
        let off = Settings {
            quiet_start: String::new(),
            ..s
        };
        assert_eq!(quiet_until(at("2026-12-04T23:00"), &off, &tz()), None);
    }

    #[test]
    fn requested_times_beat_quiet_hours_and_nudges_wait() {
        let s = Settings::default();
        let night = at("2026-12-04T23:00");
        let wake = at("2026-12-05T08:00");
        assert_eq!(
            delivery(&item("custom", 0, None, night), night, &s, &tz()),
            Delivery::Send
        );
        assert_eq!(
            delivery(&item("custom", 1, None, night), night, &s, &tz()),
            Delivery::Defer(wake)
        );
        // A flight at 05:00 is announced at night; a lunch is not.
        let flight = Some(at("2026-12-05T05:00"));
        assert_eq!(
            delivery(&item("event", 0, flight, night), night, &s, &tz()),
            Delivery::Send
        );
        let lunch = Some(at("2026-12-05T12:00"));
        assert_eq!(
            delivery(&item("event", 0, lunch, night), night, &s, &tz()),
            Delivery::Defer(wake)
        );
        assert_eq!(
            delivery(&item("checkin", 0, None, night), night, &s, &tz()),
            Delivery::Defer(wake)
        );
    }

    #[test]
    fn mute_holds_nudges_only() {
        let now = at("2026-12-04T12:00");
        let s = Settings {
            muted_until: now + 600,
            ..Settings::default()
        };
        assert_eq!(
            delivery(&item("waiting", 0, None, now), now, &s, &tz()),
            Delivery::Defer(now + 600)
        );
        assert_eq!(delivery(&item("custom", 0, None, now), now, &s, &tz()), Delivery::Send);
    }

    #[test]
    fn old_event_reminders_are_dropped() {
        let now = at("2026-12-04T12:00");
        let past = item("event", 0, Some(now - 7200), now - 10000);
        assert_eq!(delivery(&past, now, &Settings::default(), &tz()), Delivery::Drop);
    }

    #[test]
    fn follow_ups_are_gentle_unless_persistent() {
        let now = at("2026-12-04T12:00");
        assert_eq!(follow_up("task", false, 1, now, &tz()), Some(now + 3 * 3600));
        assert_eq!(follow_up("task", false, 2, now, &tz()), Some(at("2026-12-05T09:00")));
        assert_eq!(follow_up("task", false, 3, now, &tz()), None);
        assert_eq!(follow_up("task", true, 9, now, &tz()), Some(now + 3 * 3600));
        assert_eq!(follow_up("event", true, 1, now, &tz()), None);
    }
}
