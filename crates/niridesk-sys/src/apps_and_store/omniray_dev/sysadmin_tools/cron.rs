//! 5-field Vixie Cron humanizer and bounded 8-year forward next-fire calculator.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::apps_and_store::omniray_eval::{
    OmniEvalResult, days_from_civil, weekday_from_unix_days,
};
use crate::apps_and_store::omniray_snippets::{local_tz_offset_secs, unix_secs_to_ymd_hms};

const MAX_CRON_EXPR_BYTES: usize = 128;
const MAX_CRON_LIST_ITEMS: usize = 32;
const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const DOW_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

#[derive(Clone)]
struct CronField {
    raw: String,
    restricted: bool,
    bits: u64,
}

impl CronField {
    fn matches(&self, val: u32) -> bool {
        val < 64 && (self.bits & (1_u64 << val)) != 0
    }

    fn single_value(&self) -> Option<u32> {
        if self.bits.count_ones() == 1 {
            Some(self.bits.trailing_zeros())
        } else {
            None
        }
    }
}

fn parse_cron_atom(token: &str, min: u32, max: u32, is_month: bool, is_dow: bool) -> Option<u32> {
    if is_month && token.len() == 3 {
        let lower = token.to_ascii_lowercase();
        let idx = MONTH_NAMES
            .iter()
            .position(|m| m.eq_ignore_ascii_case(&lower))?;
        return Some((idx + 1) as u32);
    }
    if is_dow && token.len() == 3 {
        let lower = token.to_ascii_lowercase();
        let idx = DOW_NAMES
            .iter()
            .position(|d| d.eq_ignore_ascii_case(&lower))?;
        return Some(idx as u32);
    }
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val: u32 = token.parse().ok()?;
    if is_dow && val == 7 {
        return Some(0);
    }
    if val < min || val > max {
        return None;
    }
    Some(val)
}

fn parse_cron_field(raw: &str, min: u32, max: u32, is_month: bool, is_dow: bool) -> Option<CronField> {
    if raw.is_empty() {
        return None;
    }
    let parts: Vec<&str> = raw.split(',').collect();
    if parts.is_empty() || parts.len() > MAX_CRON_LIST_ITEMS {
        return None;
    }
    let mut bits = 0_u64;
    let mut is_wildcard = false;

    for part in parts {
        let (range_part, step) = match part.split_once('/') {
            Some((lhs, rhs)) => {
                if rhs.is_empty() || !rhs.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let s: u32 = rhs.parse().ok()?;
                if s == 0 || s > (max - min + 1) {
                    return None;
                }
                (lhs, s)
            }
            None => (part, 1),
        };

        let (start, end) = if range_part == "*" {
            if step == 1 && raw == "*" {
                is_wildcard = true;
            }
            (min, max)
        } else if let Some((a_str, b_str)) = range_part.split_once('-') {
            let a = parse_cron_atom(a_str, min, max, is_month, is_dow)?;
            // Preserve `7` as upper bound on Sunday-ending ranges like `5-7` (`Fri-Sun`).
            let b_raw = if is_dow && b_str == "7" {
                7
            } else {
                parse_cron_atom(b_str, min, max, is_month, is_dow)?
            };
            if b_raw < a {
                return None;
            }
            (a, b_raw)
        } else {
            let v = parse_cron_atom(range_part, min, max, is_month, is_dow)?;
            (v, v)
        };

        let mut cur = start;
        while cur <= end {
            let bit = if is_dow && cur == 7 { 0 } else { cur };
            bits |= 1_u64 << bit;
            match cur.checked_add(step) {
                Some(next) => cur = next,
                None => break,
            }
        }
    }

    if bits == 0 {
        return None;
    }
    Some(CronField {
        raw: raw.to_string(),
        restricted: !is_wildcard,
        bits,
    })
}

fn expand_cron_macro(expr: &str) -> String {
    let lower = expr.to_ascii_lowercase();
    match lower.as_str() {
        "@yearly" | "@annually" => "0 0 1 1 *".to_string(),
        "@monthly" => "0 0 1 * *".to_string(),
        "@weekly" => "0 0 * * 0".to_string(),
        "@daily" | "@midnight" => "0 0 * * *".to_string(),
        "@hourly" => "0 * * * *".to_string(),
        _ => expr.to_string(),
    }
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 30,
    }
}

fn next_cron_fire_local(
    min_f: &CronField,
    hr_f: &CronField,
    dom_f: &CronField,
    mon_f: &CronField,
    dow_f: &CronField,
    now_unix_secs: i64,
    tz_offset_secs: i32,
) -> Option<(i64, u32, u32, u32, u32)> {
    // Round strictly up to the next whole minute in local time.
    let base_local = now_unix_secs.saturating_add(i64::from(tz_offset_secs));
    let next_min_local = (base_local.div_euclid(60).saturating_add(1)).saturating_mul(60);
    let (mut year, mut month, mut day, mut hour, mut minute, _) =
        unix_secs_to_ymd_hms(next_min_local);
    // 8-year window handles century non-leap transitions such as 2096-03-01 -> 2104-02-29.
    let max_year = year.saturating_add(8);

    while year <= max_year {
        if !mon_f.matches(month) {
            month += 1;
            if month > 12 {
                month = 1;
                year = year.saturating_add(1);
            }
            day = 1;
            hour = 0;
            minute = 0;
            continue;
        }

        let dim = days_in_month(year, month);
        if day > dim {
            day = 1;
            month += 1;
            if month > 12 {
                month = 1;
                year = year.saturating_add(1);
            }
            hour = 0;
            minute = 0;
            continue;
        }

        let dow = weekday_from_unix_days(days_from_civil(year, month, day));
        let day_ok = match (dom_f.restricted, dow_f.restricted) {
            (true, true) => dom_f.matches(day) || dow_f.matches(dow),
            (true, false) => dom_f.matches(day),
            (false, true) => dow_f.matches(dow),
            (false, false) => true,
        };
        if !day_ok {
            day += 1;
            hour = 0;
            minute = 0;
            continue;
        }

        if !hr_f.matches(hour) {
            hour += 1;
            if hour >= 24 {
                hour = 0;
                day += 1;
            }
            minute = 0;
            continue;
        }

        if !min_f.matches(minute) {
            minute += 1;
            if minute >= 60 {
                minute = 0;
                hour += 1;
                if hour >= 24 {
                    hour = 0;
                    day += 1;
                }
            }
            continue;
        }

        return Some((year, month, day, hour, minute));
    }

    None
}

fn format_dow_human(raw: &str, dow_f: &CronField) -> String {
    if let Some(d) = dow_f.single_value()
        && let Some(name) = DOW_NAMES.get(d as usize)
    {
        return (*name).to_string();
    }
    if let Some((a, b)) = raw.split_once('-')
        && let (Some(ai), Some(bi)) = (
            parse_cron_atom(a, 0, 6, false, true),
            parse_cron_atom(b, 0, 6, false, true),
        )
        && let (Some(an), Some(bn)) = (DOW_NAMES.get(ai as usize), DOW_NAMES.get(bi as usize))
    {
        return format!("{an}-{bn}");
    }
    raw.to_string()
}

/// Match a standalone `*/<digits>` minute step, rejecting list expressions such as `*/15,30`.
fn plain_minute_step(raw: &str) -> Option<&str> {
    if raw.contains(',') {
        return None;
    }
    let step = raw.strip_prefix("*/")?;
    if !step.is_empty() && step.bytes().all(|b| b.is_ascii_digit()) {
        Some(step)
    } else {
        None
    }
}

fn describe_cron(
    min_f: &CronField,
    hr_f: &CronField,
    dom_f: &CronField,
    mon_f: &CronField,
    dow_f: &CronField,
) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(4);

    if let (Some(m), Some(h)) = (min_f.single_value(), hr_f.single_value()) {
        parts.push(format!("At {h:02}:{m:02}"));
    } else if !min_f.restricted && !hr_f.restricted {
        parts.push("Every minute".to_string());
    } else if let Some(step) = plain_minute_step(&min_f.raw)
        && !hr_f.restricted
    {
        parts.push(format!("Every {step} min"));
    } else if let Some(m) = min_f.single_value()
        && !hr_f.restricted
    {
        parts.push(format!("Every hour at :{m:02}"));
    } else {
        if let Some(step) = plain_minute_step(&min_f.raw) {
            parts.push(format!("Every {step} min"));
        } else {
            parts.push(format!("min {}", min_f.raw));
        }
        if hr_f.restricted {
            if let Some((a, b)) = hr_f.raw.split_once('-')
                && let (Ok(ah), Ok(bh)) = (a.parse::<u32>(), b.parse::<u32>())
            {
                parts.push(format!("{ah:02}:00-{bh:02}:59"));
            } else {
                parts.push(format!("hour {}", hr_f.raw));
            }
        }
    }

    if dom_f.restricted {
        parts.push(format!("day {}", dom_f.raw));
    }
    if mon_f.restricted {
        if let Some(mo) = mon_f.single_value()
            && let Some(mname) = MONTH_NAMES.get(mo.saturating_sub(1) as usize)
        {
            parts.push((*mname).to_string());
        } else {
            parts.push(format!("month {}", mon_f.raw));
        }
    }
    if dow_f.restricted {
        let label = format_dow_human(&dow_f.raw, dow_f);
        if parts.len() == 1 && parts[0].starts_with("At ") {
            parts.push(format!("on {label}"));
            return parts.join(" ");
        }
        parts.push(label);
    }

    parts.join(", ")
}

/// Evaluate a 5-field Vixie Cron expression (or `@daily`/`@hourly`/etc.) against an explicit timestamp.
pub(in crate::apps_and_store::omniray_dev) fn eval_cron_at(
    expr: &str,
    now_unix_secs: i64,
    tz_offset_secs: i32,
) -> Option<OmniEvalResult> {
    let trimmed = expr.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_CRON_EXPR_BYTES {
        return None;
    }
    let expanded = expand_cron_macro(trimmed);
    let fields: Vec<&str> = expanded.split_whitespace().collect();
    if fields.len() != 5 {
        return None;
    }

    let min_f = parse_cron_field(fields[0], 0, 59, false, false)?;
    let hr_f = parse_cron_field(fields[1], 0, 23, false, false)?;
    let dom_f = parse_cron_field(fields[2], 1, 31, false, false)?;
    let mon_f = parse_cron_field(fields[3], 1, 12, true, false)?;
    let dow_f = parse_cron_field(fields[4], 0, 6, false, true)?;

    let (y, mo, d, h, mi) =
        next_cron_fire_local(&min_f, &hr_f, &dom_f, &mon_f, &dow_f, now_unix_secs, tz_offset_secs)?;
    let normalized = fields.join(" ");
    let summary = describe_cron(&min_f, &hr_f, &dom_f, &mon_f, &dow_f);
    Some(OmniEvalResult {
        primary_output: summary,
        subtitle: format!("Cron {normalized} · Next: {y:04}-{mo:02}-{d:02} {h:02}:{mi:02} (LOCAL)"),
        color: None,
    })
}

pub(in crate::apps_and_store::omniray_dev) fn eval_cron(expr: &str) -> Option<OmniEvalResult> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    eval_cron_at(expr, now, local_tz_offset_secs())
}
