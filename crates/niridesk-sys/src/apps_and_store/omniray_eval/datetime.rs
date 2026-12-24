//! Zero-network Unix epoch <-> ISO date and world-clock timezone conversion for Omni-Ray.
//!
//! - **What this file owns**: Howard Hinnant `days_from_civil`, US/EU DST approximations,
//!   timezone alias lookup, epoch unit inference (`s`/`ms`/`us`), and `try_eval_datetime`.
//! - **Explicitly does NOT own**: Math parsing (`math_parser.rs`) or physical/CSS units (`units.rs`).

use std::time::{SystemTime, UNIX_EPOCH};

use super::super::omniray_snippets::{local_tz_offset_secs, unix_secs_to_ymd_hms};
use super::OmniEvalResult;

/// Convert a proleptic Gregorian `(year, month, day)` to days since Unix epoch (`1970-01-01`)
/// using Howard Hinnant's `days_from_civil` algorithm.
pub(in crate::apps_and_store) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64; // [0, 399]
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + (doe as i64) - 719_468
}

/// Day of week (`0 = Sunday .. 6 = Saturday`) for days since Unix epoch (`1970-01-01` was Thursday = 4).
pub(in crate::apps_and_store) const fn weekday_from_unix_days(days: i64) -> u32 {
    (days + 4).rem_euclid(7) as u32
}

/// First/nth Sunday day-of-month (`nth = 1..=5`) in a given `(year, month)`.
fn nth_sunday_of_month(year: i64, month: u32, nth: u32) -> u32 {
    let first_dow = weekday_from_unix_days(days_from_civil(year, month, 1));
    let first_sun = 1 + ((7 - first_dow) % 7);
    first_sun + 7 * (nth - 1)
}

/// Last Sunday day-of-month in a given `(year, month)` for months with 31 days (Mar/Oct).
fn last_sunday_of_31_day_month(year: i64, month: u32) -> u32 {
    let last_dow = weekday_from_unix_days(days_from_civil(year, month, 31));
    31 - last_dow
}

/// Pure-Rust approximate DST check for US Eastern/Pacific (2nd Sunday Mar 02:00 -> 1st Sunday Nov 02:00).
fn is_us_dst_utc(unix_secs: i64, std_offset_secs: i32) -> bool {
    let (y, _, _, _, _, _) = unix_secs_to_ymd_hms(unix_secs);
    let start_day = nth_sunday_of_month(y, 3, 2);
    let end_day = nth_sunday_of_month(y, 11, 1);
    let dst_start_utc =
        days_from_civil(y, 3, start_day) * 86_400 + 2 * 3600 - i64::from(std_offset_secs);
    let dst_end_utc =
        days_from_civil(y, 11, end_day) * 86_400 + 2 * 3600 - i64::from(std_offset_secs + 3600);
    unix_secs >= dst_start_utc && unix_secs < dst_end_utc
}

/// Pure-Rust approximate DST check for UK/EU (last Sunday Mar 01:00 UTC -> last Sunday Oct 01:00 UTC).
fn is_eu_dst_utc(unix_secs: i64) -> bool {
    let (y, _, _, _, _, _) = unix_secs_to_ymd_hms(unix_secs);
    let start_day = last_sunday_of_31_day_month(y, 3);
    let end_day = last_sunday_of_31_day_month(y, 10);
    let dst_start_utc = days_from_civil(y, 3, start_day) * 86_400 + 3600;
    let dst_end_utc = days_from_civil(y, 10, end_day) * 86_400 + 3600;
    unix_secs >= dst_start_utc && unix_secs < dst_end_utc
}

/// Resolve a zero-network timezone alias (`utc`, `tokyo`, `ny`, `london`, `shanghai`, etc.)
/// to `(offset_secs, short_label)` at `unix_secs`.
fn resolve_timezone_offset(zone_lower: &str, unix_secs: i64) -> Option<(i32, &'static str)> {
    match zone_lower {
        "utc" | "gmt" | "z" => Some((0, "UTC")),
        "tokyo" | "jst" | "japan" | "东京" => Some((9 * 3600, "JST")),
        "shanghai" | "beijing" | "china" | "cst" | "bjt" | "上海" | "北京" => {
            Some((8 * 3600, "CST"))
        }
        "singapore" | "sgt" | "hongkong" | "hkt" | "taipei" => Some((8 * 3600, "UTC+8")),
        "seoul" | "kst" | "首尔" => Some((9 * 3600, "KST")),
        "london" | "uk" | "bst" | "伦敦" => {
            if is_eu_dst_utc(unix_secs) {
                Some((3600, "BST"))
            } else {
                Some((0, "GMT"))
            }
        }
        "paris" | "berlin" | "cet" | "cest" | "eu" => {
            if is_eu_dst_utc(unix_secs) {
                Some((2 * 3600, "CEST"))
            } else {
                Some((3600, "CET"))
            }
        }
        "ny" | "nyc" | "new york" | "newyork" | "est" | "edt" | "et" | "纽约" => {
            if is_us_dst_utc(unix_secs, -5 * 3600) {
                Some((-4 * 3600, "EDT"))
            } else {
                Some((-5 * 3600, "EST"))
            }
        }
        "la" | "los angeles" | "sf" | "pst" | "pdt" | "pt" | "洛杉矶" => {
            if is_us_dst_utc(unix_secs, -8 * 3600) {
                Some((-7 * 3600, "PDT"))
            } else {
                Some((-8 * 3600, "PST"))
            }
        }
        "sydney" | "aest" => Some((10 * 3600, "AEST")),
        "local" | "here" | "本地" => {
            let off = local_tz_offset_secs();
            Some((off, "LOCAL"))
        }
        _ => None,
    }
}

fn format_utc_offset(offset_secs: i32) -> String {
    let sign = if offset_secs >= 0 { '+' } else { '-' };
    let abs = offset_secs.unsigned_abs();
    let h = abs / 3600;
    let m = (abs % 3600) / 60;
    format!("UTC{sign}{h:02}:{m:02}")
}

fn format_timestamp_in_zone(unix_secs: i64, offset_secs: i32, label: &str) -> String {
    let shifted = unix_secs.saturating_add(i64::from(offset_secs));
    let (y, mo, d, h, mi, s) = unix_secs_to_ymd_hms(shifted);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} {label}")
}

fn parse_epoch_to_secs(raw: &str) -> Option<(i64, &'static str)> {
    let clean: String = raw.chars().filter(|&c| c != '_').collect();
    if clean.is_empty() {
        return None;
    }
    let val = clean.parse::<i64>().ok()?;
    // Guard against absurd dates outside ±200 years of year 2000 for auto unit inference.
    let abs = val.unsigned_abs();
    if abs >= 100_000_000_000_000 {
        // Microseconds (16+ digits)
        let secs = val.div_euclid(1_000_000);
        if !(-62_135_596_800..=253_402_300_799).contains(&secs) {
            return None;
        }
        Some((secs, "us"))
    } else if abs >= 100_000_000_000 {
        // Milliseconds (12–14 digits)
        let secs = val.div_euclid(1_000);
        if !(-62_135_596_800..=253_402_300_799).contains(&secs) {
            return None;
        }
        Some((secs, "ms"))
    } else if abs >= 1_000_000 || val == 0 {
        // Seconds (0 or >= 1970-01-12)
        if !(-62_135_596_800..=253_402_300_799).contains(&val) {
            return None;
        }
        Some((val, "s"))
    } else {
        None
    }
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Parse `YYYY-MM-DD`, `YYYY-MM-DD HH:MM[:SS]`, or `YYYY-MM-DDTHH:MM[:SS][Z]` as UTC Unix seconds.
fn parse_iso_date_to_unix_secs(input: &str) -> Option<i64> {
    let s = input.trim().trim_end_matches(['Z', 'z']);
    let (date_part, time_part) = if let Some(pair) = s.split_once('T') {
        pair
    } else if let Some(pair) = s.split_once(' ') {
        pair
    } else {
        (s, "00:00:00")
    };
    let mut dp = date_part.split('-');
    let year = dp.next()?.parse::<i64>().ok()?;
    let month = dp.next()?.parse::<u32>().ok()?;
    let day = dp.next()?.parse::<u32>().ok()?;
    if dp.next().is_some()
        || !(1..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
    {
        return None;
    }

    let mut tp = time_part.trim().split(':');
    let hour = tp.next()?.parse::<u32>().ok()?;
    let min = tp.next().unwrap_or("0").parse::<u32>().ok()?;
    let sec = tp.next().unwrap_or("0").parse::<u32>().ok()?;
    if tp.next().is_some() || hour >= 24 || min >= 60 || sec >= 60 {
        return None;
    }

    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + i64::from(hour) * 3600 + i64::from(min) * 60 + i64::from(sec))
}

pub(super) fn try_eval_datetime(input: &str) -> Option<OmniEvalResult> {
    let lower = input.to_ascii_lowercase();
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);

    // Direct `now` / `epoch` / `unix`
    if matches!(lower.as_str(), "now" | "now local") {
        let off = local_tz_offset_secs();
        let primary = format_timestamp_in_zone(now_secs, off, &format_utc_offset(off));
        let utc = format_timestamp_in_zone(now_secs, 0, "UTC");
        return Some(OmniEvalResult {
            primary_output: primary,
            subtitle: format!("{utc} · Unix {now_secs}"),
            color: None,
        });
    }

    let (lhs, rhs) = if let Some(idx) = lower.rfind(" in ") {
        (input[..idx].trim(), input[idx + 4..].trim())
    } else {
        let idx = lower.rfind(" to ")?;
        (input[..idx].trim(), input[idx + 4..].trim())
    };

    let lhs_low = lhs.to_ascii_lowercase();
    let rhs_low = rhs.to_ascii_lowercase();

    // Case A: `now in <zone>` or `now to epoch|unix|date|iso`
    if lhs_low == "now" {
        if matches!(rhs_low.as_str(), "epoch" | "unix" | "ts" | "timestamp") {
            let utc = format_timestamp_in_zone(now_secs, 0, "UTC");
            return Some(OmniEvalResult {
                primary_output: now_secs.to_string(),
                subtitle: format!("{utc} · {} ms", now_secs.saturating_mul(1000)),
                color: None,
            });
        }
        if matches!(rhs_low.as_str(), "date" | "datetime" | "iso") {
            let primary = format_timestamp_in_zone(now_secs, 0, "UTC");
            return Some(OmniEvalResult {
                primary_output: primary,
                subtitle: format!("Unix {now_secs} · {} ms", now_secs.saturating_mul(1000)),
                color: None,
            });
        }
        if let Some((off, label)) = resolve_timezone_offset(&rhs_low, now_secs) {
            let primary = format_timestamp_in_zone(now_secs, off, label);
            let utc = format_timestamp_in_zone(now_secs, 0, "UTC");
            return Some(OmniEvalResult {
                primary_output: primary,
                subtitle: format!("{} · {utc} · Unix {now_secs}", format_utc_offset(off)),
                color: None,
            });
        }
        return None;
    }

    // Case B: `<unix_epoch> to date|datetime|iso|<zone>`
    if let Some((epoch_secs, unit_kind)) = parse_epoch_to_secs(lhs) {
        if matches!(rhs_low.as_str(), "date" | "datetime" | "iso") {
            let utc = format_timestamp_in_zone(epoch_secs, 0, "UTC");
            let local_off = local_tz_offset_secs();
            let local =
                format_timestamp_in_zone(epoch_secs, local_off, &format_utc_offset(local_off));
            return Some(OmniEvalResult {
                primary_output: utc,
                subtitle: format!("Local {local} · src {unit_kind} · Unix {epoch_secs}"),
                color: None,
            });
        }
        if let Some((off, label)) = resolve_timezone_offset(&rhs_low, epoch_secs) {
            let primary = format_timestamp_in_zone(epoch_secs, off, label);
            let utc = format_timestamp_in_zone(epoch_secs, 0, "UTC");
            return Some(OmniEvalResult {
                primary_output: primary,
                subtitle: format!("{} · {utc} · src {unit_kind}", format_utc_offset(off)),
                color: None,
            });
        }
    }

    // Case C: `<YYYY-MM-DD [HH:MM[:SS]]> to epoch|unix|ts|timestamp`
    if matches!(rhs_low.as_str(), "epoch" | "unix" | "ts" | "timestamp")
        && let Some(unix_secs) = parse_iso_date_to_unix_secs(lhs)
    {
        let utc = format_timestamp_in_zone(unix_secs, 0, "UTC");
        return Some(OmniEvalResult {
            primary_output: unix_secs.to_string(),
            subtitle: format!("{utc} · {} ms", unix_secs.saturating_mul(1000)),
            color: None,
        });
    }

    None
}
