//! Pure parsers, unit validators, and duration/timestamp formatters for systemd `.timer` units.
//!
//! - **Owns**: `TimerScope`, `SystemdTimerInfo`, strict unit identifier validation, critical timer
//!   protection checks, UTC/duration formatting, `systemctl list-timers --output=json` parsing,
//!   plain-text fallback parsing, and `list-units --type=timer` state-map parsing.
//! - **Does NOT own**: Subprocess execution or Polkit unit mutation (`timers_ctrl.rs`), SMART disk
//!   health probing (`smart_nvme.rs`), or `/etc/fstab` inspection (`fstab.rs`).
//! - **Safety & degradation boundaries**: Strictly pure in-memory parsing with zero I/O or `unsafe`;
//!   rejects malformed unit names and avoids panics on skewed/monotonic systemd timestamps.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::system_ops::SystemOpsError;
use crate::window_rules::is_bidi_format_char;

use super::{EPOCH_2000_USEC, ONE_YEAR_USEC, PROTECTED_CRITICAL_SYSTEM_TIMERS};

/// Upper bound (`9999-12-31T23:59:59Z`) rejecting systemd `USEC_INFINITY` (`u64::MAX`).
const MAX_REASONABLE_UNIX_USEC: u64 = 253_402_300_799_000_000;
const MAX_TIMER_INPUT_BYTES: usize = 2 * 1024 * 1024;
const MAX_TIMER_ENTRIES: usize = 1024;
const MAX_TIMER_TEXT_CHARS: usize = 256;

fn sanitize_timer_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        // Collapse whitespace before `is_control()` so `\t`/`\n`/`\r` turn into single spaces.
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Execution bus scope for systemd timers and scheduled tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerScope {
    User,
    System,
}

impl TimerScope {
    pub const fn is_user(self) -> bool {
        matches!(self, Self::User)
    }
}

/// Snapshot of a systemd `.timer` scheduled task and its target activation unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemdTimerInfo {
    pub unit: String,
    /// A single reported target only. Empty means unknown or ambiguous.
    /// This is display metadata, never authority to start a unit.
    pub activates: String,
    pub scope: TimerScope,
    pub next_unix_usec: Option<u64>,
    pub left_usec: Option<u64>,
    pub last_unix_usec: Option<u64>,
    pub passed_usec: Option<u64>,
    pub next_text: Option<String>,
    pub left_text: Option<String>,
    pub last_text: Option<String>,
    pub passed_text: Option<String>,
    pub active_state: String,
    pub sub_state: String,
    pub enabled_state: String,
    pub description: String,
    pub is_protected: bool,
}

/// Return `true` if `unit` matches `^[A-Za-z0-9@._:-]+$` (without leading `-` or `..`) and ends
/// with `.timer` or `.service`.
pub fn is_valid_timer_or_service_unit(unit: &str) -> bool {
    !unit.is_empty()
        && unit.len() <= 128
        && !unit.starts_with('-')
        && !unit.contains("..")
        && unit
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'@' | b'.' | b'_' | b':' | b'-'))
        && (unit.ends_with(".timer") || unit.ends_with(".service"))
}

/// Validate a `.timer` unit name strictly (`^[A-Za-z0-9@._:-]+$` ending in `.timer`).
pub fn is_valid_timer_unit(unit: &str) -> bool {
    is_valid_timer_or_service_unit(unit) && unit.ends_with(".timer")
}

/// Return `true` if `unit` is a core system timer protected from accidental disable.
pub fn is_protected_critical_system_timer(unit: &str) -> bool {
    let clean = unit.trim();
    PROTECTED_CRITICAL_SYSTEM_TIMERS.contains(&clean)
}

/// Format a microsecond duration compactly (`<1s`, `42s`, `16m 40s`, `3h 12m`, `2d 5h`).
pub fn format_duration_usec(usec: u64) -> String {
    let total_secs = usec / 1_000_000;
    if total_secs == 0 {
        return "<1s".to_string();
    }
    if total_secs < 60 {
        return format!("{total_secs}s");
    }
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if mins < 60 {
        return if secs > 0 {
            format!("{mins}m {secs}s")
        } else {
            format!("{mins}m")
        };
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    if hours < 24 {
        return if rem_mins > 0 {
            format!("{hours}h {rem_mins}m")
        } else {
            format!("{hours}h")
        };
    }
    let days = hours / 24;
    let rem_hours = hours % 24;
    if rem_hours > 0 {
        format!("{days}d {rem_hours}h")
    } else {
        format!("{days}d")
    }
}

/// Format a Unix epoch timestamp in microseconds as UTC `YYYY-MM-DD HH:MM:SSZ` without `unsafe`.
/// Returns `"-"` for sentinel values above `9999-12-31T23:59:59Z` (e.g. systemd `USEC_INFINITY`).
pub fn format_unix_usec_utc(usec: u64) -> String {
    if usec > MAX_REASONABLE_UNIX_USEC {
        return "-".to_string();
    }
    let secs = (usec / 1_000_000) as i64;
    let days = secs.div_euclid(86_400);
    let sec_of_day = secs.rem_euclid(86_400);
    let hour = sec_of_day / 3_600;
    let min = (sec_of_day % 3_600) / 60;
    let sec = sec_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm (exact Gregorian proleptic calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}:{sec:02}Z")
}

/// Unit= can override the conventional basename and may even name a target.
fn displayed_target(raw: &str) -> Option<&str> {
    let direct = is_valid_timer_or_service_unit(raw);
    let other = crate::systemd_ctrl::is_valid_systemd_unit_name(raw)
        && raw.rsplit_once('.').is_some_and(|(_, suffix)| {
            matches!(
                suffix,
                "target"
                    | "socket"
                    | "path"
                    | "mount"
                    | "automount"
                    | "device"
                    | "scope"
                    | "slice"
                    | "swap"
            )
        });
    (direct || other).then_some(raw)
}

/// Depending on the systemd version, the table renderer uses a string or
/// a list for ACTIVATES. Never pick one arbitrarily from a multi-target list.
fn reported_target(value: Option<&Value>) -> String {
    let raw = match value {
        Some(Value::Array(items)) if items.len() == 1 => items[0].as_str(),
        Some(Value::String(name)) => Some(name.as_str()),
        _ => None,
    };
    raw.and_then(displayed_target)
        .unwrap_or_default()
        .to_owned()
}

fn parse_json_u64_opt(val: Option<&Value>) -> Option<u64> {
    let v = val?;
    v.as_u64()
        .or_else(|| v.as_i64().and_then(|n| u64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

/// Parse `systemctl [--user] list-timers --all --output=json` output into timer entries.
///
/// Note: Modern systemd JSON output sometimes emits `left == next` (a realtime timestamp) or
/// `passed` as a monotonic timestamp (`0` for triggers from before current boot). When `next`/`last`
/// are epoch-scale timestamps (`>= 2000-01-01`) and `now_unix_usec` is positive, we derive exact
/// remaining/elapsed durations directly against `now_unix_usec`.
pub fn parse_timers_json(
    raw: &str,
    scope: TimerScope,
    now_unix_usec: u64,
) -> Result<Vec<SystemdTimerInfo>, SystemOpsError> {
    if raw.len() > MAX_TIMER_INPUT_BYTES {
        return Err(SystemOpsError::Validation(
            "systemd timers JSON output exceeds maximum allowed size".into(),
        ));
    }
    let arr: Vec<Value> = serde_json::from_str(raw.trim())?;
    let mut timers = Vec::with_capacity(arr.len().min(MAX_TIMER_ENTRIES));

    for item in arr.into_iter().take(MAX_TIMER_ENTRIES) {
        let Some(unit) = item
            .get("unit")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|u| is_valid_timer_unit(u))
        else {
            continue;
        };

        let activates = reported_target(item.get("activates"));

        let next_unix_usec = parse_json_u64_opt(item.get("next"))
            .filter(|&v| v > 0 && v <= MAX_REASONABLE_UNIX_USEC);
        let raw_left = parse_json_u64_opt(item.get("left"));
        let left_usec = match (next_unix_usec, raw_left) {
            (Some(next_u), _) if next_u >= EPOCH_2000_USEC && now_unix_usec >= EPOCH_2000_USEC => {
                // If `raw_left` is genuinely a small relative duration (< 1 year) and != next, keep it;
                // otherwise compute exact remaining time `next - now`.
                match raw_left {
                    Some(l) if l < ONE_YEAR_USEC && l != next_u => Some(l),
                    _ => Some(next_u.saturating_sub(now_unix_usec)),
                }
            }
            (_, Some(l)) if l < ONE_YEAR_USEC => Some(l),
            _ => None,
        };

        let last_unix_usec = parse_json_u64_opt(item.get("last"))
            .filter(|&v| v > 0 && v <= MAX_REASONABLE_UNIX_USEC);
        let raw_passed = parse_json_u64_opt(item.get("passed"));
        let passed_usec = match (last_unix_usec, raw_passed) {
            (Some(last_u), _) if last_u >= EPOCH_2000_USEC && now_unix_usec >= last_u => {
                Some(now_unix_usec - last_u)
            }
            (None, Some(p)) if p > 0 && p < ONE_YEAR_USEC => Some(p),
            _ => None,
        };

        let next_text = next_unix_usec.map(format_unix_usec_utc);
        let left_text = left_usec.map(format_duration_usec);
        let last_text = last_unix_usec.map(format_unix_usec_utc);
        let passed_text = passed_usec.map(format_duration_usec);
        let is_protected = !scope.is_user() && is_protected_critical_system_timer(unit);

        timers.push(SystemdTimerInfo {
            unit: unit.to_string(),
            activates,
            scope,
            next_unix_usec,
            left_usec,
            last_unix_usec,
            passed_usec,
            next_text,
            left_text,
            last_text,
            passed_text,
            active_state: "unknown".to_string(),
            sub_state: String::new(),
            enabled_state: "unknown".to_string(),
            description: String::new(),
            is_protected,
        });
    }

    Ok(timers)
}

fn clean_timer_text_cell(raw: &str) -> Option<String> {
    let clean = sanitize_timer_text(raw, MAX_TIMER_TEXT_CHARS);
    if clean.is_empty() || clean == "-" || clean.eq_ignore_ascii_case("n/a") {
        None
    } else {
        Some(clean)
    }
}

/// Extract leading datetime (`"Fri 2026-12-18 05:51:03 EST"`) or `"-"` / `"n/a"` and the
/// trailing duration (`"16min"`, `"2 days"`, `"43min ago"`, `"-"`) from a half-row slice.
fn split_datetime_and_duration(segment: &str) -> (Option<String>, Option<String>) {
    let sanitized = sanitize_timer_text(segment, MAX_TIMER_TEXT_CHARS);
    if sanitized.is_empty() {
        return (None, None);
    }
    let tokens: Vec<&str> = sanitized.split_whitespace().collect();
    if tokens.is_empty() {
        return (None, None);
    }

    // Standard systemd date formats: `Www YYYY-MM-DD HH:MM:SS TZ` (4 tokens) or `YYYY-MM-DD HH:MM:SS TZ` (3 tokens).
    if tokens.len() >= 4
        && tokens[1].len() == 10
        && tokens[1].is_ascii()
        && tokens[1].as_bytes().get(4) == Some(&b'-')
        && tokens[2].contains(':')
    {
        let dt = tokens[..4].join(" ");
        let dur = clean_timer_text_cell(&tokens[4..].join(" "));
        return (Some(dt), dur);
    }
    if tokens.len() >= 3
        && tokens[0].len() == 10
        && tokens[0].is_ascii()
        && tokens[0].as_bytes().get(4) == Some(&b'-')
        && tokens[1].contains(':')
    {
        let dt = tokens[..3].join(" ");
        let dur = clean_timer_text_cell(&tokens[3..].join(" "));
        return (Some(dt), dur);
    }
    if matches!(tokens[0], "-" | "n/a") {
        let dur = clean_timer_text_cell(&tokens[1..].join(" "));
        return (None, dur);
    }

    (Some(sanitized), None)
}

/// Graceful plain-text fallback parser for `LC_ALL=C systemctl [--user] list-timers --all --no-pager`.
pub fn parse_timers_text(raw: &str, scope: TimerScope) -> Vec<SystemdTimerInfo> {
    if raw.len() > MAX_TIMER_INPUT_BYTES {
        return Vec::new();
    }
    let mut timers = Vec::new();
    let mut last_col_hint: Option<usize> = None;

    for line in raw.lines() {
        if timers.len() >= MAX_TIMER_ENTRIES {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.ends_with("timers listed.")
            || trimmed.ends_with("timer listed.")
        {
            continue;
        }
        if trimmed.starts_with("NEXT") && trimmed.contains("UNIT") {
            last_col_hint = line.find("LAST");
            continue;
        }

        // Split the trailing two tokens: `UNIT` (`*.timer`) and `ACTIVATES`.
        let mut rev_parts = trimmed.split_whitespace().rev();
        let Some(tok_last) = rev_parts.next() else {
            continue;
        };
        let Some(tok_prev) = rev_parts.next() else {
            continue;
        };

        let (unit, activates, prefix_end_search) = if is_valid_timer_unit(tok_prev) {
            let act = displayed_target(tok_last).unwrap_or_default().to_owned();
            (tok_prev, act, tok_prev)
        } else if is_valid_timer_unit(tok_last) {
            (tok_last, String::new(), tok_last)
        } else {
            continue;
        };

        let Some(unit_byte_idx) = line.rfind(prefix_end_search) else {
            continue;
        };
        let schedule_prefix = &line[..unit_byte_idx];

        let (next_part, last_part) = if let Some(col) = last_col_hint
            && col < schedule_prefix.len()
            && schedule_prefix.is_char_boundary(col)
        {
            (&schedule_prefix[..col], &schedule_prefix[col..])
        } else {
            // Heuristic fallback if header wasn't aligned: look for second `YYYY-MM-DD` date token.
            let mid = schedule_prefix.chars().count() / 2;
            let split_at = schedule_prefix
                .char_indices()
                .nth(mid)
                .map_or(0, |(i, _)| i);
            (&schedule_prefix[..split_at], &schedule_prefix[split_at..])
        };

        let (next_text, left_text) = split_datetime_and_duration(next_part);
        let (last_text, passed_text) = split_datetime_and_duration(last_part);
        let is_protected = !scope.is_user() && is_protected_critical_system_timer(unit);

        timers.push(SystemdTimerInfo {
            unit: unit.to_string(),
            activates,
            scope,
            next_unix_usec: None,
            left_usec: None,
            last_unix_usec: None,
            passed_usec: None,
            next_text,
            left_text,
            last_text,
            passed_text,
            active_state: "unknown".to_string(),
            sub_state: String::new(),
            enabled_state: "unknown".to_string(),
            description: String::new(),
            is_protected,
        });
    }

    timers
}

pub(super) fn parse_timer_units_state_json(raw: &str) -> HashMap<String, (String, String, String)> {
    if raw.len() > MAX_TIMER_INPUT_BYTES {
        return HashMap::new();
    }
    let Ok(arr) = serde_json::from_str::<Vec<Value>>(raw) else {
        return HashMap::new();
    };
    let mut map = HashMap::with_capacity(arr.len().min(MAX_TIMER_ENTRIES));
    for item in arr.into_iter().take(MAX_TIMER_ENTRIES) {
        let Some(unit) = item
            .get("unit")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|u| is_valid_timer_unit(u))
        else {
            continue;
        };
        let active = item
            .get("active")
            .and_then(Value::as_str)
            .map(|s| sanitize_timer_text(s, 64))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        let sub = item
            .get("sub")
            .and_then(Value::as_str)
            .map(|s| sanitize_timer_text(s, 64))
            .unwrap_or_default();
        let desc = item
            .get("description")
            .and_then(Value::as_str)
            .map(|s| sanitize_timer_text(s, MAX_TIMER_TEXT_CHARS))
            .unwrap_or_default();
        map.insert(unit.to_string(), (active, sub, desc));
    }
    map
}
