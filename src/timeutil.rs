//! Wall-clock helpers. Instants are unix seconds; dates and times are the user's local ones.

use anyhow::{Context, Result, bail};
use jiff::{
    Span, Timestamp, ZonedDateTime,
    civil::{Date, DateTime, Time},
    tz::TimeZone,
};

pub fn zone(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap_or(TimeZone::UTC)
}

pub fn valid_zone(name: &str) -> bool {
    TimeZone::get(name).is_ok()
}

pub fn local(ts: i64, tz: &TimeZone) -> ZonedDateTime {
    Timestamp::from_second(ts)
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .to_zoned_datetime(tz.clone())
}

pub fn to_ts(date: Date, time: Time, tz: &TimeZone) -> i64 {
    // `compatible` disambiguation: times skipped or repeated by DST still resolve.
    date.to_datetime(time)
        .to_zoned_datetime(tz.clone())
        .map(|z| z.timestamp().as_second())
        .unwrap_or_default()
}

pub fn parse_date(s: &str) -> Result<Date> {
    s.trim()
        .parse()
        .with_context(|| format!("`{s}` is not a date (YYYY-MM-DD)"))
}

pub fn parse_time(s: &str) -> Result<Time> {
    let s = s.trim();
    let (h, m) = s
        .split_once(':')
        .with_context(|| format!("`{s}` is not a time (HH:MM)"))?;
    Time::new(h.parse()?, m.parse()?, 0, 0).with_context(|| format!("`{s}` is not a time (HH:MM)"))
}

/// `2026-12-04T19:30` (seconds optional) in the user's zone, or a full RFC 3339 instant.
pub fn parse_when(s: &str, tz: &TimeZone) -> Result<i64> {
    let s = s.trim();
    if let Ok(ts) = s.parse::<Timestamp>() {
        return Ok(ts.as_second());
    }
    let dt: DateTime = s
        .parse()
        .with_context(|| format!("`{s}` is not a date-time (YYYY-MM-DDTHH:MM)"))?;
    Ok(to_ts(dt.date(), dt.time(), tz))
}

pub fn rfc3339(ts: i64, tz: &TimeZone) -> String {
    let z = local(ts, tz);
    z.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

pub fn hhmm(time: Time) -> String {
    format!("{:02}:{:02}", time.hour(), time.minute())
}

/// "90m", "2h", "1d", "1w" in minutes.
pub fn parse_offset(s: &str) -> Result<i64> {
    let s = s.trim().to_ascii_lowercase();
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (n, unit) = s.split_at(split);
    let n: i64 = n
        .parse()
        .with_context(|| format!("`{s}` is not a duration like 30m, 2h, 1d, 1w"))?;
    let factor = match unit.trim() {
        "" | "m" | "min" => 1,
        "h" => 60,
        "d" => 60 * 24,
        "w" => 60 * 24 * 7,
        _ => bail!("`{s}` is not a duration like 30m, 2h, 1d, 1w"),
    };
    n.checked_mul(factor)
        .filter(|m| *m <= 60 * 24 * 366)
        .with_context(|| format!("`{s}` is too long"))
}

pub fn add_days(date: Date, days: i64) -> Date {
    Span::new()
        .try_days(days)
        .ok()
        .and_then(|s| date.checked_add(s).ok())
        .unwrap_or(date)
}

/// `date` plus `n` units. Month and year steps clamp to the end of shorter months.
pub fn step(date: Date, n: i64, unit: &str) -> Result<Date> {
    let span = match unit {
        "day" => Span::new().try_days(n)?,
        "week" => Span::new().try_weeks(n)?,
        "month" => Span::new().try_months(n)?,
        "year" => Span::new().try_years(n)?,
        _ => bail!("unit must be day, week, month or year"),
    };
    Ok(date.checked_add(span)?)
}

/// First occurrence of a fixed schedule strictly after `after`. Counted from the anchor, so a
/// "31st of the month" routine returns to the 31st after a short month.
pub fn next_occurrence(anchor: Date, every: i64, unit: &str, after: Date) -> Result<Date> {
    if every < 1 {
        bail!("interval must be at least 1");
    }
    let mut k = 0i64;
    loop {
        let date = step(anchor, k * every, unit)?;
        if date > after {
            return Ok(date);
        }
        k += 1;
        if k > 100_000 {
            bail!("schedule is too far in the past");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn offsets() {
        assert_eq!(parse_offset("30m").unwrap(), 30);
        assert_eq!(parse_offset("2h").unwrap(), 120);
        assert_eq!(parse_offset("1d").unwrap(), 1440);
        assert_eq!(parse_offset("1w").unwrap(), 10080);
        assert!(parse_offset("soon").is_err());
        assert!(parse_offset("9999999999w").is_err());
    }

    #[test]
    fn monthly_schedule_keeps_the_anchor_day() {
        let anchor = date(2026, 1, 31);
        assert_eq!(
            next_occurrence(anchor, 1, "month", date(2026, 1, 31)).unwrap(),
            date(2026, 2, 28)
        );
        assert_eq!(
            next_occurrence(anchor, 1, "month", date(2026, 2, 28)).unwrap(),
            date(2026, 3, 31)
        );
        assert_eq!(
            next_occurrence(date(2026, 12, 8), 1, "week", date(2026, 12, 1)).unwrap(),
            date(2026, 12, 8)
        );
        assert!(next_occurrence(anchor, 0, "day", anchor).is_err());
    }

    #[test]
    fn wall_clock_times_follow_dst() {
        let tz = zone("America/New_York");
        let before = to_ts(date(2026, 3, 7), parse_time("09:00").unwrap(), &tz);
        let after = to_ts(date(2026, 3, 9), parse_time("09:00").unwrap(), &tz);
        assert_eq!(after - before, 47 * 3600);
        assert_eq!(parse_when("2026-03-09T09:00", &tz).unwrap(), after);
    }
}
