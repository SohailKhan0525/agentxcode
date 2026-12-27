//! Timer calculations use the same civil time rules as the terminal.
use crate::service::Result;
use opencode_util::time::{self, Date, Zone};
use serde_json::Value;

pub(super) const MINUTE: u64 = 60_000;

fn duration(text: &str) -> Result<u64> {
    let text = text.trim();
    let end = text.bytes().take_while(u8::is_ascii_digit).count();
    let unit = match text[end..].trim().to_ascii_lowercase().as_str() {
        "s" | "sec" | "second" | "seconds" => 1_000,
        "m" | "min" | "minute" | "minutes" => MINUTE,
        "h" | "hr" | "hour" | "hours" => 60 * MINUTE,
        "d" | "day" | "days" => 1440 * MINUTE,
        "w" | "week" | "weeks" => 7 * 1440 * MINUTE,
        _ => return Err("Use a duration like 30m, 1 hour or 2 days.".into()),
    };
    text[..end]
        .parse::<u64>()
        .ok()
        .and_then(|v| unit.checked_mul(v))
        .filter(|n| *n > 0 && *n <= 366 * 1440 * MINUTE)
        .ok_or_else(|| "Use a positive duration of at most 366 days.".to_owned())
}

pub(super) fn zone(trigger: &Value) -> Result<Zone> {
    match trigger.get("tz").map(Value::as_str) {
        None | Some(Some("local")) => Ok(Zone::Local),
        Some(Some("UTC" | "Etc/UTC" | "Z")) => Ok(time::UTC),
        _ => {
            Err("Use local time or UTC. For another time zone, set a one-time timestamp with an explicit offset."
                .into())
        }
    }
}

pub(super) fn instant(text: &str, zone: Zone, now: u64) -> Result<u64> {
    let text = text.trim();
    if let Some(span) = text.strip_prefix("in ") {
        return Ok(now + duration(span)?);
    }
    let at = time::parse_rfc3339(text).or_else(|| {
        let date = time::parse(text, "%Y-%m-%dT%H:%M").or_else(|| time::parse(text, "%Y-%m-%dT%H:%M:%S"))?;
        Some(zone.instant(date.date, i64::from(date.hour * 3600 + date.minute * 60 + date.second)))
    });
    at.and_then(|v| u64::try_from(v).ok())
        .filter(|v| *v > now)
        .ok_or_else(|| "Specify a future time like in 30m or YYYY-MM-DDTHH:MM.".into())
}

// Each of the five cron fields has at most 60 possible values.
fn field(text: &str, min: u32, max: u32) -> Option<u64> {
    let mut mask = 0;
    for item in text.split(',') {
        let stepped = item.contains('/');
        let (item, step) = match item.split_once('/') {
            Some((item, step)) => (item, step.parse::<u32>().ok().filter(|s| *s > 0 && *s <= max + 1)?),
            None => (item, 1),
        };
        let (first, last) = if item == "*" {
            (min, max)
        } else if let Some((a, b)) = item.split_once('-') {
            (a.parse().ok()?, b.parse().ok()?)
        } else {
            let n = item.parse().ok()?;
            (n, if stepped { max } else { n })
        };
        if first < min || last > max || first > last {
            return None;
        }
        for v in (first..=last).step_by(step as usize) {
            mask |= 1u64 << v;
        }
    }
    Some(mask)
}

fn cron(expr: &str, zone: Zone, now: u64) -> Option<u64> {
    if expr.len() > 160 {
        return None;
    }
    let mut parts = expr.split_whitespace();
    let minutes = field(parts.next()?, 0, 59)?;
    let hours = field(parts.next()?, 0, 23)?;
    let dom = parts.next()?;
    let days = field(dom, 1, 31)?;
    let months = field(parts.next()?, 1, 12)?;
    let dow = parts.next()?;
    let weekdays = field(dow, 0, 7)?;
    if parts.next().is_some() {
        return None;
    }
    let local = zone.at(now as i64)?;
    // At most eight years covers leap-day schedules around a century boundary.
    for offset in 0..=8 * 366 {
        let date = Date::from_days(local.date.days() + offset);
        if months & (1 << date.month) == 0 {
            continue;
        }
        let weekday = (date.weekday_from_monday() + 1) % 7;
        let weekday_ok = weekdays & (1 << weekday) != 0 || weekday == 0 && weekdays & (1 << 7) != 0;
        let day_ok = days & (1 << date.day) != 0;
        let matches = if dom == "*" || dow == "*" { day_ok && weekday_ok } else { day_ok || weekday_ok };
        if !matches {
            continue;
        }
        for hour in 0..24 {
            if hours & (1 << hour) == 0 || offset == 0 && hour < local.hour {
                continue;
            }
            for minute in 0..60 {
                if minutes & (1 << minute) == 0 || offset == 0 && hour == local.hour && minute <= local.minute {
                    continue;
                }
                let next = zone.instant(date, i64::from(hour * 3600 + minute * 60));
                let wall = zone.at(next)?;
                // Skip nonexistent local times, and never run a repeated fall-back minute twice.
                if next > now as i64 && wall.hour == hour && wall.minute == minute {
                    return Some(next as u64);
                }
            }
        }
    }
    None
}

pub(super) fn next(trigger: &Value, now: u64) -> Result<u64> {
    let zone = zone(trigger)?;
    match trigger["type"].as_str() {
        Some("every") => {
            let period = duration(trigger["every"].as_str().ok_or("Missing automation interval.")?)?;
            if period < MINUTE {
                return Err("Repeating prompts must be at least one minute apart.".into());
            }
            Ok(now + period)
        }
        Some("at") => instant(trigger["at"].as_str().ok_or("Missing automation time.")?, zone, now),
        Some("cron") => cron(trigger["cron"].as_str().unwrap_or_default(), zone, now)
            .ok_or_else(|| "Use a valid five-field numeric cron schedule, e.g. 0 9 * * 1-5.".into()),
        _ => Err("The local service supports at, every and cron timers. Event watches are unavailable.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn one_shot_and_recurring_limits() {
        assert_eq!(instant("in 5 seconds", time::UTC, 5).unwrap(), 5005);
        let ts = 1_735_689_600_000;
        assert_eq!(instant("2025-01-01T00:00", time::UTC, 0).unwrap(), ts);
        assert_eq!(instant("2025-01-01T05:30:00+05:30", time::UTC, 0).unwrap(), ts);
        assert!(instant("2025-02-30T00:00", time::UTC, 0).is_err());
        assert_eq!(next(&json!({"type":"every", "every":"1m"}), 1).unwrap(), 60_001);
        for value in ["59s", "0h", "-1h", "1h1m", "18446744073709551615h"] {
            assert!(next(&json!({"type":"every", "every":value}), 0).is_err());
        }
    }

    #[test]
    fn cron_is_strictly_in_the_future_and_bounded() {
        let time = |s| instant(s, time::UTC, 0).unwrap();
        let friday = time("2026-12-25T09:00");
        assert_eq!(cron("0 9 * * 1-5", time::UTC, friday), Some(time("2026-12-28T09:00")));
        assert_eq!(cron("*/5 9,10 * * *", time::UTC, friday), Some(friday + 5 * MINUTE));
        assert_eq!(cron("0 9 29 2 *", time::UTC, friday), Some(time("2028-02-29T09:00")));
        for bad in ["", "* * * * * *", "*/0 9 * * *", "65 9 * * *", "0 9 31 2 *"] {
            assert!(cron(bad, time::UTC, friday).is_none());
        }
    }
}
