//! Systemd timers & scheduled tasks engine, read-only physical block device SMART & NVMe
//! health inspector, and read-only `/etc/fstab` mount table inspector.
//!
//! - **Owns**:
//!   1. `SystemdTimerInfo` / `TimerScope` (`--user` and system `*.timer` discovery via bounded
//!      `systemctl list-timers --all --output=json` with text-table fallback, active/enabled
//!      state merging, strict unit identifier validation, critical system timer protection,
//!      and user/Polkit `toggle_timer_enabled` + `trigger_timer_now`).
//!   2. `BlockDeviceHealthInfo` / `BlockHealthReport`: read-only sysfs enumeration of physical
//!      disks (`/sys/block/{nvme*,sd*,vd*}`, `/sys/class/nvme` thermals & PCIe link), bounded
//!      `lsblk -J` fallback metadata enrichment, and optional unprivileged `smartctl -j -H -A`
//!      probing (strictly NEVER invokes `sudo` or `pkexec` during read-only probes).
//!   3. `FstabEntry`: strictly read-only parser for `/etc/fstab` cross-referenced against
//!      `/proc/mounts` and `/proc/swaps`.
//! - **Does NOT own**: `.service` lifecycle control (`systemd_ctrl.rs`), `/proc/mounts` `statvfs`
//!   capacity or UDisks2 removable mounting (`system_ops/storage_and_packages.rs`), or writing
//!   `/etc/fstab` (explicitly prohibited by `AGENTS.md` boot safety boundaries).
//! - **Fault-isolation & safety boundaries**: All external commands enforce bounded timeouts (`3s`-`5s`)
//!   with `LC_ALL=C` and `Stdio::null()`; unit identifiers must match `^[A-Za-z0-9@._:-]+$` ending
//!   in `.timer` or `.service`; protected core timers reject `disable`; missing `smartctl`,
//!   permission-denied SMART reads, or absent `/etc/fstab` degrade cleanly without panicking.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

use crate::system_ops::{SystemOpsError, unescape_proc_mounts_field};
use crate::systemd_ctrl::{list_systemd_unit_enablement, lookup_unit_enablement};

const SUBPROCESS_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const POLKIT_CONTROL_TIMEOUT: Duration = Duration::from_secs(60);
const USER_CONTROL_TIMEOUT: Duration = Duration::from_secs(15);

/// Minimum Unix epoch timestamp in microseconds (`2000-01-01T00:00:00Z`) used to distinguish
/// wall-clock timestamps from relative microsecond durations in `systemctl list-timers --output=json`.
const EPOCH_2000_USEC: u64 = 946_684_800_000_000;
const ONE_YEAR_USEC: u64 = 365 * 86_400 * 1_000_000;

/// Core system maintenance and Arch security/keyring timers protected against accidental disable.
/// Note: `fstrim.timer` is intentionally omitted here because Domain 7's dedicated Maintenance
/// Guards card already exposes a Polkit toggle for `fstrim.timer`.
pub const PROTECTED_CRITICAL_SYSTEM_TIMERS: &[&str] = &[
    "systemd-tmpfiles-clean.timer",
    "shadow.timer",
    "archlinux-keyring-wkd-sync.timer",
];

fn command_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

fn current_unix_usec() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}

fn read_trimmed(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn read_u64_sysfs(path: &Path) -> Option<u64> {
    read_trimmed(path)?.parse::<u64>().ok()
}

fn read_i64_sysfs(path: &Path) -> Option<i64> {
    read_trimmed(path)?.parse::<i64>().ok()
}

// ============================================================================
// 1. Systemd Timers / Scheduled Tasks Engine
// ============================================================================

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
pub fn format_unix_usec_utc(usec: u64) -> String {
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

fn default_activates_for_timer(timer_unit: &str) -> String {
    timer_unit
        .strip_suffix(".timer")
        .map_or_else(String::new, |stem| format!("{stem}.service"))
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
    let arr: Vec<Value> = serde_json::from_str(raw.trim())?;
    let mut timers = Vec::with_capacity(arr.len());

    for item in arr {
        let Some(unit) = item
            .get("unit")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|u| is_valid_timer_unit(u))
        else {
            continue;
        };

        let activates_raw = item
            .get("activates")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let activates = if is_valid_timer_or_service_unit(activates_raw) {
            activates_raw.to_string()
        } else {
            default_activates_for_timer(unit)
        };

        let next_unix_usec = parse_json_u64_opt(item.get("next")).filter(|&v| v > 0);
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

        let last_unix_usec = parse_json_u64_opt(item.get("last")).filter(|&v| v > 0);
        let raw_passed = parse_json_u64_opt(item.get("passed"));
        let passed_usec = match (last_unix_usec, raw_passed) {
            (Some(last_u), _)
                if last_u >= EPOCH_2000_USEC && now_unix_usec >= last_u =>
            {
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
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "-" || trimmed.eq_ignore_ascii_case("n/a") {
        None
    } else {
        Some(trimmed.split_whitespace().collect::<Vec<_>>().join(" "))
    }
}

/// Extract leading datetime (`"Fri 2026-12-18 05:51:03 EST"`) or `"-"` / `"n/a"` and the
/// trailing duration (`"16min"`, `"2 days"`, `"43min ago"`, `"-"`) from a half-row slice.
fn split_datetime_and_duration(segment: &str) -> (Option<String>, Option<String>) {
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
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

    (Some(trimmed.to_string()), None)
}

/// Graceful plain-text fallback parser for `LC_ALL=C systemctl [--user] list-timers --all --no-pager`.
pub fn parse_timers_text(raw: &str, scope: TimerScope) -> Vec<SystemdTimerInfo> {
    let mut timers = Vec::new();
    let mut last_col_hint: Option<usize> = None;

    for line in raw.lines() {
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
            let act = if is_valid_timer_or_service_unit(tok_last) {
                tok_last.to_string()
            } else {
                default_activates_for_timer(tok_prev)
            };
            (tok_prev, act, tok_prev)
        } else if is_valid_timer_unit(tok_last) {
            (tok_last, default_activates_for_timer(tok_last), tok_last)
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
            let mid = schedule_prefix.len() / 2;
            let split_at = schedule_prefix.char_indices().nth(mid).map_or(0, |(i, _)| i);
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

fn parse_timer_units_state_json(raw: &str) -> HashMap<String, (String, String, String)> {
    let Ok(arr) = serde_json::from_str::<Vec<Value>>(raw) else {
        return HashMap::new();
    };
    let mut map = HashMap::with_capacity(arr.len());
    for item in arr {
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
            .unwrap_or("unknown")
            .trim()
            .to_string();
        let sub = item
            .get("sub")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let desc = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        map.insert(unit.to_string(), (active, sub, desc));
    }
    map
}

/// List both active and configured `*.timer` units in `scope`, merging `systemctl list-timers`,
/// `list-units --type=timer`, and `list-unit-files --type=timer`.
pub async fn list_systemd_timers(scope: TimerScope) -> Vec<SystemdTimerInfo> {
    if !command_in_path("systemctl") {
        return Vec::new();
    }

    let user_scope = scope.is_user();
    let now_usec = current_unix_usec();

    let timers_json_fut = async {
        let mut cmd = Command::new("systemctl");
        if user_scope {
            cmd.arg("--user");
        }
        cmd.args([
            "list-timers",
            "--all",
            "--no-pager",
            "--output=json",
        ])
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
        tokio::time::timeout(SUBPROCESS_PROBE_TIMEOUT, cmd.output()).await
    };

    let units_json_fut = async {
        let mut cmd = Command::new("systemctl");
        if user_scope {
            cmd.arg("--user");
        }
        cmd.args([
            "list-units",
            "--type=timer",
            "--all",
            "--no-pager",
            "--output=json",
        ])
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
        tokio::time::timeout(SUBPROCESS_PROBE_TIMEOUT, cmd.output()).await
    };

    let enablement_fut = list_systemd_unit_enablement(user_scope);

    let (timers_res, units_res, enable_map) =
        tokio::join!(timers_json_fut, units_json_fut, enablement_fut);

    let mut timers = match timers_res {
        Ok(Ok(out)) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            match parse_timers_json(&stdout, scope, now_usec) {
                Ok(parsed) => parsed,
                Err(_) => list_timers_text_fallback(user_scope, scope).await,
            }
        }
        _ => list_timers_text_fallback(user_scope, scope).await,
    };

    let unit_states = match units_res {
        Ok(Ok(out)) if out.status.success() => {
            parse_timer_units_state_json(&String::from_utf8_lossy(&out.stdout))
        }
        _ => HashMap::new(),
    };

    let mut seen: HashSet<String> = HashSet::with_capacity(timers.len() + enable_map.len());
    for timer in &mut timers {
        seen.insert(timer.unit.clone());
        if let Some((active, sub, desc)) = unit_states.get(&timer.unit) {
            timer.active_state = active.clone();
            timer.sub_state = sub.clone();
            if timer.description.is_empty() {
                timer.description = desc.clone();
            }
        }
        if let Some(en) = lookup_unit_enablement(&enable_map, &timer.unit) {
            timer.enabled_state = en.to_string();
        }
    }

    // Include non-template `.timer` unit files present on disk that are inactive/disabled and
    // therefore absent from `list-timers --all` (e.g. disabled optional Arch timers).
    for (unit, en_state) in &enable_map {
        if unit.ends_with(".timer")
            && !unit.contains("@.")
            && is_valid_timer_unit(unit)
            && !seen.contains(unit)
        {
            let (active_state, sub_state, description) = unit_states
                .get(unit)
                .cloned()
                .unwrap_or_else(|| ("inactive".to_string(), "dead".to_string(), String::new()));
            let is_protected = !user_scope && is_protected_critical_system_timer(unit);
            timers.push(SystemdTimerInfo {
                unit: unit.clone(),
                activates: default_activates_for_timer(unit),
                scope,
                next_unix_usec: None,
                left_usec: None,
                last_unix_usec: None,
                passed_usec: None,
                next_text: None,
                left_text: None,
                last_text: None,
                passed_text: None,
                active_state,
                sub_state,
                enabled_state: en_state.clone(),
                description,
                is_protected,
            });
        }
    }

    timers.sort_by(|a, b| {
        let a_has_next = a.next_unix_usec.is_some() || a.next_text.is_some();
        let b_has_next = b.next_unix_usec.is_some() || b.next_text.is_some();
        b_has_next
            .cmp(&a_has_next)
            .then_with(|| a.next_unix_usec.cmp(&b.next_unix_usec))
            .then_with(|| a.unit.cmp(&b.unit))
    });
    timers
}

async fn list_timers_text_fallback(user_scope: bool, scope: TimerScope) -> Vec<SystemdTimerInfo> {
    let mut cmd = Command::new("systemctl");
    if user_scope {
        cmd.arg("--user");
    }
    cmd.args(["list-timers", "--all", "--no-pager"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    let Ok(Ok(out)) = tokio::time::timeout(SUBPROCESS_PROBE_TIMEOUT, cmd.output()).await else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_timers_text(&String::from_utf8_lossy(&out.stdout), scope)
}

/// Validate timer unit & safety guard and return the `(program, args)` invocation for
/// `enable --now` / `disable --now` without executing a subprocess.
pub fn build_toggle_timer_invocation(
    scope: TimerScope,
    unit: &str,
    enable: bool,
) -> Result<(&'static str, Vec<String>), SystemOpsError> {
    if !is_valid_timer_unit(unit) {
        return Err(SystemOpsError::Validation(format!(
            "invalid systemd timer unit identifier: {unit}"
        )));
    }
    if !scope.is_user() && !enable && is_protected_critical_system_timer(unit) {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to disable protected critical system timer '{unit}'"
        )));
    }
    let verb = if enable { "enable" } else { "disable" };
    if scope.is_user() {
        Ok((
            "systemctl",
            vec![
                "--user".to_string(),
                verb.to_string(),
                "--now".to_string(),
                unit.to_string(),
            ],
        ))
    } else {
        Ok((
            "pkexec",
            vec![
                "systemctl".to_string(),
                verb.to_string(),
                "--now".to_string(),
                unit.to_string(),
            ],
        ))
    }
}

/// Validate target unit and return the `(program, args)` invocation to run a timer's activated
/// task immediately via `systemctl start <activates_unit>`.
pub fn build_trigger_timer_now_invocation(
    scope: TimerScope,
    activates_unit: &str,
) -> Result<(&'static str, Vec<String>), SystemOpsError> {
    if !is_valid_timer_or_service_unit(activates_unit) {
        return Err(SystemOpsError::Validation(format!(
            "invalid systemd unit identifier: {activates_unit}"
        )));
    }
    if scope.is_user() {
        Ok((
            "systemctl",
            vec![
                "--user".to_string(),
                "start".to_string(),
                activates_unit.to_string(),
            ],
        ))
    } else {
        Ok((
            "pkexec",
            vec![
                "systemctl".to_string(),
                "start".to_string(),
                activates_unit.to_string(),
            ],
        ))
    }
}

async fn run_systemctl_invocation(
    program: &'static str,
    args: Vec<String>,
    user_scope: bool,
    desc: &str,
) -> Result<(), SystemOpsError> {
    if !command_in_path("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "systemctl is not available in PATH".into(),
        ));
    }
    if !user_scope && !command_in_path("pkexec") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec is not available in PATH for privileged system timer control".into(),
        ));
    }
    let timeout = if user_scope {
        USER_CONTROL_TIMEOUT
    } else {
        POLKIT_CONTROL_TIMEOUT
    };

    if !user_scope {
        return crate::polkit::run_pkexec_strict_async(&args, timeout, desc)
            .await
            .map(|_| ())
            .map_err(|err| match err {
                crate::polkit::PkexecError::NotFound => SystemOpsError::CommandFailed(
                    "pkexec is not available in PATH for privileged system timer control".into(),
                ),
                crate::polkit::PkexecError::Dismissed => SystemOpsError::PermissionDenied(
                    "Polkit authentication cancelled or dismissed".into(),
                ),
                crate::polkit::PkexecError::AuthOrExecFailed(msg) => {
                    SystemOpsError::PermissionDenied(msg)
                }
                other => SystemOpsError::CommandFailed(other.to_string()),
            });
    }

    let mut cmd = Command::new(program);
    cmd.args(&args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true);

    let out = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| SystemOpsError::CommandFailed(format!("timed out running {desc}")))??;

    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("{program} exited with status {code}")
        };
        return Err(SystemOpsError::CommandFailed(detail));
    }

    Ok(())
}

/// Enable or disable a user (`systemctl --user`) or system (`pkexec systemctl`) `.timer` unit.
pub async fn toggle_timer_enabled(
    scope: TimerScope,
    unit: &str,
    enable: bool,
) -> Result<(), SystemOpsError> {
    let (program, args) = build_toggle_timer_invocation(scope, unit, enable)?;
    run_systemctl_invocation(program, args, scope.is_user(), unit).await
}

/// Trigger a timer's activated unit immediately (`systemctl [--user] start <activates_unit>`).
pub async fn trigger_timer_now(
    scope: TimerScope,
    activates_unit: &str,
) -> Result<(), SystemOpsError> {
    let (program, args) = build_trigger_timer_now_invocation(scope, activates_unit)?;
    run_systemctl_invocation(program, args, scope.is_user(), activates_unit).await
}

// ============================================================================
// 2. Block Device SMART & NVMe Health Inspector (Strictly Unprivileged)
// ============================================================================

/// Physical drive media classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveMediaKind {
    NvmeSsd,
    SataOrVirtualSsd,
    Hdd,
    Unknown,
}

/// Read-only SMART diagnostic status (never auto-invokes `sudo` or `pkexec`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartHealthStatus {
    Healthy,
    Warning,
    Failed,
    PermissionRequired,
    ToolUnavailable,
    Unsupported,
}

/// Health, thermal, wear, and identity telemetry for one physical block device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockDeviceHealthInfo {
    pub name: String,
    pub dev_path: String,
    pub model: String,
    pub serial: Option<String>,
    pub firmware_rev: Option<String>,
    pub transport: String,
    pub media_kind: DriveMediaKind,
    pub rotational: bool,
    pub size_bytes: u64,
    pub temp_c: Option<f32>,
    pub temp_crit_c: Option<f32>,
    pub nvme_wear_percent_used: Option<u8>,
    pub nvme_available_spare_percent: Option<u8>,
    pub power_on_hours: Option<u64>,
    pub media_errors: Option<u64>,
    pub pcie_link_speed: Option<String>,
    pub nvme_state: Option<String>,
    pub smart_status: SmartHealthStatus,
    pub smart_detail: Option<String>,
}

/// Combined read-only health snapshot across all detected physical drives.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BlockHealthReport {
    pub smartctl_installed: bool,
    pub devices: Vec<BlockDeviceHealthInfo>,
}

/// Return `true` if a `/sys/block/<name>` entry is a physical disk (`nvme*`, `sd*`, `vd*`)
/// and not a virtual loop, zram, optical, or device-mapper block node.
pub fn is_physical_block_device_name(name: &str) -> bool {
    if name.is_empty() || name.contains('/') || name.contains("..") {
        return false;
    }
    if let Some(rest) = name.strip_prefix("nvme") {
        // Match `nvme<ctrl>n<ns>` (e.g. `nvme0n1`) while excluding multipath char/sub-nodes (`nvme0c0n1`)
        // and partition suffixes (`nvme0n1p1`).
        let Some((ctrl, ns)) = rest.split_once('n') else {
            return false;
        };
        return !ctrl.is_empty()
            && ctrl.chars().all(|c| c.is_ascii_digit())
            && !ns.is_empty()
            && ns.chars().all(|c| c.is_ascii_digit());
    }
    if let Some(rest) = name.strip_prefix("sd") {
        return !rest.is_empty() && rest.chars().all(|c| c.is_ascii_lowercase());
    }
    if let Some(rest) = name.strip_prefix("vd") {
        return !rest.is_empty() && rest.chars().all(|c| c.is_ascii_lowercase());
    }
    false
}

fn nvme_controller_from_block_name(name: &str) -> Option<String> {
    let rest = name.strip_prefix("nvme")?;
    let (ctrl, _) = rest.split_once('n')?;
    if !ctrl.is_empty() && ctrl.chars().all(|c| c.is_ascii_digit()) {
        Some(format!("nvme{ctrl}"))
    } else {
        None
    }
}

fn read_hwmon_temps_in(parent_dir: &Path) -> (Option<f32>, Option<f32>) {
    let Ok(entries) = fs::read_dir(parent_dir) else {
        return (None, None);
    };
    let mut hwmon_dirs: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let s = name.to_string_lossy();
            if s.starts_with("hwmon") && e.path().is_dir() {
                Some(e.path())
            } else {
                None
            }
        })
        .collect();
    hwmon_dirs.sort();

    for hwmon_dir in hwmon_dirs {
        if let Some(mc) = read_i64_sysfs(&hwmon_dir.join("temp1_input")) {
            let temp_c = mc as f32 / 1000.0;
            if (-40.0..=150.0).contains(&temp_c) {
                let crit_c = read_i64_sysfs(&hwmon_dir.join("temp1_crit"))
                    .map(|c| c as f32 / 1000.0)
                    .filter(|&c| (0.0..=200.0).contains(&c));
                return (Some(temp_c), crit_c);
            }
        }
    }
    (None, None)
}

fn compose_vendor_model(vendor: Option<String>, model: Option<String>, fallback_name: &str) -> String {
    match (vendor, model) {
        (Some(v), Some(m)) => {
            if v.eq_ignore_ascii_case("ATA")
                || m.to_ascii_lowercase().starts_with(&v.to_ascii_lowercase())
            {
                m
            } else {
                format!("{v} {m}")
            }
        }
        (None, Some(m)) => m,
        (Some(v), None) => v,
        (None, None) => fallback_name.to_string(),
    }
}

/// Probe physical block devices purely from sysfs roots (`/sys/block` & `/sys/class/nvme`).
pub fn probe_block_devices_sysfs_in(
    sys_block_root: &Path,
    sys_nvme_root: &Path,
) -> Vec<BlockDeviceHealthInfo> {
    let Ok(entries) = fs::read_dir(sys_block_root) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(ToOwned::to_owned))
        .filter(|n| is_physical_block_device_name(n))
        .collect();
    names.sort();

    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let block_dir = sys_block_root.join(&name);
        if block_dir.join("partition").exists() {
            continue;
        }
        if read_trimmed(&block_dir.join("hidden")).as_deref() == Some("1") {
            continue;
        }

        let sectors = read_u64_sysfs(&block_dir.join("size")).unwrap_or(0);
        let size_bytes = sectors.saturating_mul(512);
        let rotational = read_u64_sysfs(&block_dir.join("queue/rotational")).unwrap_or(0) != 0;

        let dev_sub = block_dir.join("device");
        let nvme_ctrl_dir = nvme_controller_from_block_name(&name).map(|c| sys_nvme_root.join(c));

        let vendor = read_trimmed(&dev_sub.join("vendor"));
        let raw_model = read_trimmed(&dev_sub.join("model")).or_else(|| {
            nvme_ctrl_dir
                .as_ref()
                .and_then(|d| read_trimmed(&d.join("model")))
        });
        let model = compose_vendor_model(vendor, raw_model, &name);

        let serial = read_trimmed(&dev_sub.join("serial"))
            .or_else(|| {
                nvme_ctrl_dir
                    .as_ref()
                    .and_then(|d| read_trimmed(&d.join("serial")))
            })
            .or_else(|| read_trimmed(&dev_sub.join("wwid")));

        let firmware_rev = read_trimmed(&dev_sub.join("firmware_rev"))
            .or_else(|| {
                nvme_ctrl_dir
                    .as_ref()
                    .and_then(|d| read_trimmed(&d.join("firmware_rev")))
            })
            .or_else(|| read_trimmed(&dev_sub.join("rev")));

        let transport = if name.starts_with("nvme") {
            read_trimmed(&dev_sub.join("transport"))
                .or_else(|| {
                    nvme_ctrl_dir
                        .as_ref()
                        .and_then(|d| read_trimmed(&d.join("transport")))
                })
                .unwrap_or_else(|| "nvme".to_string())
        } else if name.starts_with("vd") {
            "virtio".to_string()
        } else {
            "sata".to_string()
        };

        let media_kind = if name.starts_with("nvme") {
            DriveMediaKind::NvmeSsd
        } else if rotational {
            DriveMediaKind::Hdd
        } else {
            DriveMediaKind::SataOrVirtualSsd
        };

        let (mut temp_c, mut temp_crit_c) = read_hwmon_temps_in(&dev_sub);
        if temp_c.is_none()
            && let Some(ref ctrl_dir) = nvme_ctrl_dir
        {
            (temp_c, temp_crit_c) = read_hwmon_temps_in(ctrl_dir);
        }

        let nvme_state = nvme_ctrl_dir
            .as_ref()
            .and_then(|d| read_trimmed(&d.join("state")))
            .or_else(|| read_trimmed(&dev_sub.join("state")));

        let pcie_link_speed = nvme_ctrl_dir.as_ref().and_then(|ctrl_dir| {
            let pci_dir = ctrl_dir.join("device");
            let speed = read_trimmed(&pci_dir.join("current_link_speed"))?;
            let width = read_trimmed(&pci_dir.join("current_link_width"));
            Some(match width {
                Some(w) if !w.is_empty() => format!("{speed} x{w}"),
                _ => speed,
            })
        });

        out.push(BlockDeviceHealthInfo {
            dev_path: format!("/dev/{name}"),
            name,
            model,
            serial,
            firmware_rev,
            transport,
            media_kind,
            rotational,
            size_bytes,
            temp_c,
            temp_crit_c,
            nvme_wear_percent_used: None,
            nvme_available_spare_percent: None,
            power_on_hours: None,
            media_errors: None,
            pcie_link_speed,
            nvme_state,
            smart_status: SmartHealthStatus::ToolUnavailable,
            smart_detail: None,
        });
    }

    out
}

/// Fallback disk metadata parsed from `lsblk -d -J -b -o NAME,PATH,MODEL,SERIAL,SIZE,ROTA,TRAN,TYPE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LsblkDiskMeta {
    pub name: String,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub size_bytes: Option<u64>,
    pub rotational: Option<bool>,
    pub transport: Option<String>,
}

/// Parse `lsblk -d -J -b` output for fallback enrichment of physical disk metadata.
pub fn parse_lsblk_disks_json(raw: &str) -> HashMap<String, LsblkDiskMeta> {
    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return HashMap::new();
    };
    let Some(devs) = root.get("blockdevices").and_then(Value::as_array) else {
        return HashMap::new();
    };

    let mut map = HashMap::new();
    for item in devs {
        let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| is_physical_block_device_name(n))
        else {
            continue;
        };
        let dev_type = item.get("type").and_then(Value::as_str).unwrap_or("disk");
        if dev_type != "disk" {
            continue;
        }
        let model = item
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let serial = item
            .get("serial")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let size_bytes = item.get("size").and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        });
        let rotational = item.get("rota").and_then(Value::as_bool);
        let transport = item
            .get("tran")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        map.insert(
            name.to_string(),
            LsblkDiskMeta {
                name: name.to_string(),
                model,
                serial,
                size_bytes,
                rotational,
                transport,
            },
        );
    }
    map
}

/// Parsed SMART attributes and status from `smartctl -j -H -A`.
#[derive(Debug, Clone, PartialEq)]
pub struct SmartCtlParsed {
    pub status: SmartHealthStatus,
    pub temp_c: Option<f32>,
    pub nvme_wear_percent_used: Option<u8>,
    pub nvme_available_spare_percent: Option<u8>,
    pub power_on_hours: Option<u64>,
    pub media_errors: Option<u64>,
    pub detail: Option<String>,
}

/// Parse `smartctl -j -H -A <dev>` JSON output, gracefully handling unprivileged permission errors
/// (`"Permission denied"` / `"exit_status": 2`) and unsupported virtual disks without failing.
pub fn parse_smartctl_json(raw: &str) -> SmartCtlParsed {
    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return SmartCtlParsed {
            status: SmartHealthStatus::Unsupported,
            temp_c: None,
            nvme_wear_percent_used: None,
            nvme_available_spare_percent: None,
            power_on_hours: None,
            media_errors: None,
            detail: None,
        };
    };

    let messages: Vec<String> = root
        .pointer("/smartctl/messages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("string").and_then(Value::as_str))
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let combined_msg = messages.join("; ");
    let lower_msg = combined_msg.to_ascii_lowercase();
    if lower_msg.contains("permission denied")
        || lower_msg.contains("operation not permitted")
        || lower_msg.contains("eacces")
    {
        return SmartCtlParsed {
            status: SmartHealthStatus::PermissionRequired,
            temp_c: None,
            nvme_wear_percent_used: None,
            nvme_available_spare_percent: None,
            power_on_hours: None,
            media_errors: None,
            detail: Some(combined_msg),
        };
    }

    let passed = root.pointer("/smart_status/passed").and_then(Value::as_bool);
    let temp_c = root
        .pointer("/temperature/current")
        .and_then(Value::as_f64)
        .map(|t| t as f32);

    let nvme_log = root.get("nvme_smart_health_information_log");
    let nvme_wear_percent_used = nvme_log
        .and_then(|l| l.get("percentage_used"))
        .and_then(Value::as_u64)
        .and_then(|v| u8::try_from(v).ok());
    let nvme_available_spare_percent = nvme_log
        .and_then(|l| l.get("available_spare"))
        .and_then(Value::as_u64)
        .and_then(|v| u8::try_from(v).ok());
    let nvme_poh = nvme_log
        .and_then(|l| l.get("power_on_hours"))
        .and_then(Value::as_u64);
    let media_errors = nvme_log
        .and_then(|l| l.get("media_errors"))
        .and_then(Value::as_u64);
    let critical_warning = nvme_log
        .and_then(|l| l.get("critical_warning"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let mut ata_poh = None;
    let mut ata_pending_or_realloc = 0_u64;
    if let Some(table) = root
        .pointer("/ata_smart_attributes/table")
        .and_then(Value::as_array)
    {
        for attr in table {
            let id = attr.get("id").and_then(Value::as_u64).unwrap_or(0);
            let raw_val = attr.pointer("/raw/value").and_then(Value::as_u64).unwrap_or(0);
            match id {
                9 => ata_poh = Some(raw_val),
                5 | 197 | 198 => ata_pending_or_realloc = ata_pending_or_realloc.saturating_add(raw_val),
                _ => {}
            }
        }
    }

    let power_on_hours = nvme_poh
        .or(ata_poh)
        .or_else(|| root.pointer("/power_on_time/hours").and_then(Value::as_u64));

    let status = match passed {
        Some(false) => SmartHealthStatus::Failed,
        Some(true) => {
            if critical_warning > 0
                || media_errors.unwrap_or(0) > 0
                || ata_pending_or_realloc > 0
                || nvme_wear_percent_used.is_some_and(|w| w >= 90)
            {
                SmartHealthStatus::Warning
            } else {
                SmartHealthStatus::Healthy
            }
        }
        None => SmartHealthStatus::Unsupported,
    };

    SmartCtlParsed {
        status,
        temp_c,
        nvme_wear_percent_used,
        nvme_available_spare_percent,
        power_on_hours,
        media_errors,
        detail: if combined_msg.is_empty() {
            None
        } else {
            Some(combined_msg)
        },
    }
}

async fn probe_single_smartctl_readonly(dev_path: &str) -> SmartCtlParsed {
    // Strictly read-only unprivileged invocation: never auto-invoke `sudo` or `pkexec`.
    let out_res = tokio::time::timeout(
        SUBPROCESS_PROBE_TIMEOUT,
        Command::new("smartctl")
            .args(["-j", "-H", "-A", dev_path])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await;

    let Ok(Ok(out)) = out_res else {
        return SmartCtlParsed {
            status: SmartHealthStatus::Unsupported,
            temp_c: None,
            nvme_wear_percent_used: None,
            nvme_available_spare_percent: None,
            power_on_hours: None,
            media_errors: None,
            detail: None,
        };
    };

    let stdout = String::from_utf8_lossy(&out.stdout);
    if stdout.trim().starts_with('{') {
        return parse_smartctl_json(&stdout);
    }

    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let lower = stderr.to_ascii_lowercase();
    let status = if lower.contains("permission denied") || lower.contains("operation not permitted") {
        SmartHealthStatus::PermissionRequired
    } else {
        SmartHealthStatus::Unsupported
    };
    SmartCtlParsed {
        status,
        temp_c: None,
        nvme_wear_percent_used: None,
        nvme_available_spare_percent: None,
        power_on_hours: None,
        media_errors: None,
        detail: if stderr.is_empty() { None } else { Some(stderr) },
    }
}

/// Probe all physical block devices (`/sys/block/{nvme*,sd*,vd*}`) with bounded `lsblk -J`
/// enrichment and unprivileged `smartctl -j -H -A` checks (NEVER runs `sudo`/`pkexec`).
pub async fn probe_block_devices_health() -> BlockHealthReport {
    let smartctl_installed = command_in_path("smartctl");

    let sysfs_fut = tokio::task::spawn_blocking(|| {
        probe_block_devices_sysfs_in(Path::new("/sys/block"), Path::new("/sys/class/nvme"))
    });

    let lsblk_fut = async {
        if !command_in_path("lsblk") {
            return HashMap::new();
        }
        let Ok(Ok(out)) = tokio::time::timeout(
            SUBPROCESS_PROBE_TIMEOUT,
            Command::new("lsblk")
                .args([
                    "-d",
                    "-J",
                    "-b",
                    "-o",
                    "NAME,PATH,MODEL,SERIAL,SIZE,ROTA,TRAN,TYPE",
                ])
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
        else {
            return HashMap::new();
        };
        if !out.status.success() {
            return HashMap::new();
        }
        parse_lsblk_disks_json(&String::from_utf8_lossy(&out.stdout))
    };

    let (sysfs_res, lsblk_map) = tokio::join!(sysfs_fut, lsblk_fut);
    let mut devices = sysfs_res.unwrap_or_default();

    // Merge lsblk fallback metadata if sysfs left fields empty or discovered an extra physical disk.
    for dev in &mut devices {
        if let Some(meta) = lsblk_map.get(&dev.name) {
            if (dev.model == dev.name || dev.model.is_empty())
                && let Some(ref m) = meta.model
            {
                dev.model = m.clone();
            }
            if dev.serial.is_none() {
                dev.serial = meta.serial.clone();
            }
            if dev.size_bytes == 0
                && let Some(sz) = meta.size_bytes
            {
                dev.size_bytes = sz;
            }
            if let Some(ref tr) = meta.transport {
                dev.transport = tr.clone();
            }
            if let Some(rota) = meta.rotational {
                dev.rotational = rota;
                if !dev.name.starts_with("nvme") {
                    dev.media_kind = if rota {
                        DriveMediaKind::Hdd
                    } else {
                        DriveMediaKind::SataOrVirtualSsd
                    };
                }
            }
        }
    }

    if devices.is_empty() && !lsblk_map.is_empty() {
        let mut fallback_devs: Vec<BlockDeviceHealthInfo> = lsblk_map
            .into_values()
            .map(|meta| {
                let rotational = meta.rotational.unwrap_or(false);
                let media_kind = if meta.name.starts_with("nvme") {
                    DriveMediaKind::NvmeSsd
                } else if rotational {
                    DriveMediaKind::Hdd
                } else {
                    DriveMediaKind::SataOrVirtualSsd
                };
                BlockDeviceHealthInfo {
                    dev_path: format!("/dev/{}", meta.name),
                    model: meta.model.unwrap_or_else(|| meta.name.clone()),
                    name: meta.name,
                    serial: meta.serial,
                    firmware_rev: None,
                    transport: meta.transport.unwrap_or_else(|| "unknown".to_string()),
                    media_kind,
                    rotational,
                    size_bytes: meta.size_bytes.unwrap_or(0),
                    temp_c: None,
                    temp_crit_c: None,
                    nvme_wear_percent_used: None,
                    nvme_available_spare_percent: None,
                    power_on_hours: None,
                    media_errors: None,
                    pcie_link_speed: None,
                    nvme_state: None,
                    smart_status: SmartHealthStatus::ToolUnavailable,
                    smart_detail: None,
                }
            })
            .collect();
        fallback_devs.sort_by(|a, b| a.name.cmp(&b.name));
        devices = fallback_devs;
    }

    if smartctl_installed && !devices.is_empty() {
        let mut handles = Vec::with_capacity(devices.len());
        for dev in &devices {
            let path = dev.dev_path.clone();
            handles.push(tokio::spawn(async move {
                probe_single_smartctl_readonly(&path).await
            }));
        }
        for (idx, handle) in handles.into_iter().enumerate() {
            if let Ok(parsed) = handle.await
                && let Some(dev) = devices.get_mut(idx)
            {
                dev.smart_status = parsed.status;
                if dev.temp_c.is_none() {
                    dev.temp_c = parsed.temp_c;
                }
                dev.nvme_wear_percent_used = parsed.nvme_wear_percent_used;
                dev.nvme_available_spare_percent = parsed.nvme_available_spare_percent;
                dev.power_on_hours = parsed.power_on_hours;
                dev.media_errors = parsed.media_errors;
                dev.smart_detail = parsed.detail;
            }
        }
    }

    BlockHealthReport {
        smartctl_installed,
        devices,
    }
}

// ============================================================================
// 3. Read-Only `/etc/fstab` Mount Table Inspector (Never Blind-Writes fstab)
// ============================================================================

/// Structured `/etc/fstab` record enriched with live mount status from `/proc/mounts` and `/proc/swaps`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FstabEntry {
    pub source: String,
    pub mountpoint: String,
    pub fs_type: String,
    pub options: String,
    pub dump: u8,
    pub pass: u8,
    pub live_mounted: bool,
    pub live_source: Option<String>,
    pub live_fs_type: Option<String>,
}

fn normalize_mountpoint_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == "/" {
        "/".to_string()
    } else {
        trimmed.trim_end_matches('/').to_string()
    }
}

fn resolve_source_device_path(spec: &str, disk_by_dir: Option<&Path>) -> Option<String> {
    let base = disk_by_dir.unwrap_or_else(|| Path::new("/dev/disk"));
    if spec.starts_with("/dev/") {
        return fs::canonicalize(spec)
            .ok()
            .and_then(|p| p.to_str().map(ToOwned::to_owned))
            .or_else(|| Some(spec.to_string()));
    }
    let link = if let Some(uuid) = spec.strip_prefix("UUID=") {
        base.join("by-uuid").join(uuid)
    } else if let Some(puuid) = spec.strip_prefix("PARTUUID=") {
        base.join("by-partuuid").join(puuid)
    } else {
        let label = spec.strip_prefix("LABEL=")?;
        base.join("by-label").join(label)
    };
    fs::canonicalize(link)
        .ok()
        .and_then(|p| p.to_str().map(ToOwned::to_owned))
}

fn parse_proc_mounts_map(raw: &str) -> HashMap<String, Vec<(String, String, String)>> {
    let mut map: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        let dev = unescape_proc_mounts_field(cols[0]);
        let mp = normalize_mountpoint_key(&unescape_proc_mounts_field(cols[1]));
        let fstype = cols[2].to_string();
        let opts = cols[3].to_string();
        map.entry(mp).or_default().push((dev, fstype, opts));
    }
    map
}

fn parse_proc_swaps_devices(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(dev) = trimmed.split_whitespace().next() {
            let canon = fs::canonicalize(dev)
                .ok()
                .and_then(|p| p.to_str().map(ToOwned::to_owned))
                .unwrap_or_else(|| dev.to_string());
            out.push(canon);
        }
    }
    out
}

fn extract_subvol_opt(options: &str) -> Option<&str> {
    options
        .split(',')
        .find_map(|opt| opt.strip_prefix("subvol="))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Pure, deterministic parser for `/etc/fstab` content paired with `/proc/mounts` and optional
/// `/proc/swaps` content. Skips comments and blank lines; strictly read-only.
pub fn parse_fstab_with_live_mounts(
    fstab_raw: &str,
    proc_mounts_raw: &str,
    proc_swaps_raw: Option<&str>,
) -> Vec<FstabEntry> {
    parse_fstab_with_live_mounts_and_disk_dir(fstab_raw, proc_mounts_raw, proc_swaps_raw, None)
}

fn parse_fstab_with_live_mounts_and_disk_dir(
    fstab_raw: &str,
    proc_mounts_raw: &str,
    proc_swaps_raw: Option<&str>,
    disk_by_dir: Option<&Path>,
) -> Vec<FstabEntry> {
    let live_mounts = parse_proc_mounts_map(proc_mounts_raw);
    let active_swaps = proc_swaps_raw.map(parse_proc_swaps_devices).unwrap_or_default();
    let mut entries = Vec::new();

    for line in fstab_raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }

        let source = unescape_proc_mounts_field(cols[0]);
        let mountpoint = unescape_proc_mounts_field(cols[1]);
        let fs_type = cols[2].to_string();
        let options = cols[3].to_string();
        let dump = cols
            .get(4)
            .and_then(|s| s.parse::<u8>().ok())
            .unwrap_or(0);
        let pass = cols
            .get(5)
            .and_then(|s| s.parse::<u8>().ok())
            .unwrap_or(0);

        let (live_mounted, live_source, live_fs_type) = if fs_type.eq_ignore_ascii_case("swap") {
            let resolved = resolve_source_device_path(&source, disk_by_dir);
            let matched = resolved
                .as_deref()
                .and_then(|r| active_swaps.iter().find(|s| s.as_str() == r))
                .cloned()
                .or_else(|| {
                    active_swaps
                        .iter()
                        .find(|s| *s == &source)
                        .cloned()
                });
            match matched {
                Some(dev) => (true, Some(dev), Some("swap".to_string())),
                None => (false, None, None),
            }
        } else {
            let key = normalize_mountpoint_key(&mountpoint);
            let wanted_subvol = extract_subvol_opt(&options);
            let matched = live_mounts.get(&key).and_then(|candidates| {
                if let Some(subvol) = wanted_subvol {
                    candidates
                        .iter()
                        .find(|(_, _, opts)| extract_subvol_opt(opts) == Some(subvol))
                        .or_else(|| candidates.first())
                } else {
                    candidates.first()
                }
            });
            match matched {
                Some((dev, fstype, _)) => (true, Some(dev.clone()), Some(fstype.clone())),
                None => (false, None, None),
            }
        };

        entries.push(FstabEntry {
            source,
            mountpoint,
            fs_type,
            options,
            dump,
            pass,
            live_mounted,
            live_source,
            live_fs_type,
        });
    }

    entries
}

/// Read-only probe reading `fstab_path`, `proc_mounts_path`, and optional `proc_swaps_path`.
pub fn probe_fstab_mounts_from(
    fstab_path: &Path,
    proc_mounts_path: &Path,
    proc_swaps_path: Option<&Path>,
) -> Vec<FstabEntry> {
    let Ok(fstab_raw) = fs::read_to_string(fstab_path) else {
        return Vec::new();
    };
    let proc_mounts_raw = fs::read_to_string(proc_mounts_path).unwrap_or_default();
    let proc_swaps_raw = proc_swaps_path.and_then(|p| fs::read_to_string(p).ok());
    parse_fstab_with_live_mounts(&fstab_raw, &proc_mounts_raw, proc_swaps_raw.as_deref())
}

/// Read-only probe of `/etc/fstab` cross-referenced with live `/proc/mounts` and `/proc/swaps`.
pub async fn probe_fstab_mounts() -> Vec<FstabEntry> {
    tokio::task::spawn_blocking(|| {
        probe_fstab_mounts_from(
            Path::new("/etc/fstab"),
            Path::new("/proc/mounts"),
            Some(Path::new("/proc/swaps")),
        )
    })
    .await
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = env::temp_dir().join(format!(
            "niridesk-timers-smart-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn validates_timer_and_service_unit_names_strictly() {
        for good in [
            "paccache.timer",
            "snapper-cleanup.timer",
            "archlinux-keyring-wkd-sync.timer",
            "my_task@1.service",
            "backup:daily.timer",
            "user@1000.service",
        ] {
            assert!(
                is_valid_timer_or_service_unit(good),
                "expected valid unit: {good}"
            );
        }

        for bad in [
            "",
            "-bad.timer",
            "foo/bar.timer",
            "foo..bar.timer",
            "foo bar.timer",
            "foo.socket",
            "foo.target",
            "paccache",
            &format!("{}.timer", "a".repeat(125)),
        ] {
            assert!(
                !is_valid_timer_or_service_unit(bad),
                "expected invalid unit: {bad}"
            );
        }

        assert!(is_valid_timer_unit("fstrim.timer"));
        assert!(!is_valid_timer_unit("fstrim.service"));
    }

    #[test]
    fn protects_critical_timers_and_builds_safe_invocations() {
        for crit in PROTECTED_CRITICAL_SYSTEM_TIMERS {
            assert!(is_protected_critical_system_timer(crit));
            assert!(matches!(
                build_toggle_timer_invocation(TimerScope::System, crit, false),
                Err(SystemOpsError::PermissionDenied(_))
            ));
            assert!(build_toggle_timer_invocation(TimerScope::System, crit, true).is_ok());
            assert!(build_toggle_timer_invocation(TimerScope::User, crit, false).is_ok());
        }

        let (prog, args) =
            build_toggle_timer_invocation(TimerScope::System, "paccache.timer", false).unwrap();
        assert_eq!(prog, "pkexec");
        assert_eq!(args, vec!["systemctl", "disable", "--now", "paccache.timer"]);

        let (prog, args) =
            build_toggle_timer_invocation(TimerScope::User, "protonplus.timer", true).unwrap();
        assert_eq!(prog, "systemctl");
        assert_eq!(
            args,
            vec!["--user", "enable", "--now", "protonplus.timer"]
        );

        let (prog, args) =
            build_trigger_timer_now_invocation(TimerScope::System, "paccache.service").unwrap();
        assert_eq!(prog, "pkexec");
        assert_eq!(args, vec!["systemctl", "start", "paccache.service"]);

        let (prog, args) =
            build_trigger_timer_now_invocation(TimerScope::User, "protonplus.service").unwrap();
        assert_eq!(prog, "systemctl");
        assert_eq!(args, vec!["--user", "start", "protonplus.service"]);

        assert!(build_toggle_timer_invocation(TimerScope::User, "paccache.service", true).is_err());
        assert!(
            build_trigger_timer_now_invocation(TimerScope::System, "bad;rm -rf.service").is_err()
        );
    }

    #[test]
    fn parses_systemd_list_timers_json_and_text_fallback() {
        let now_usec = 1_797_590_056_747_877_u64;
        let json = r#"[
            {
                "next": 1797591063948641,
                "left": 1797591063948641,
                "last": 1797587463431819,
                "passed": 65976567274,
                "unit": "snapper-cleanup.timer",
                "activates": "snapper-cleanup.service"
            },
            {
                "next": null,
                "left": null,
                "last": 1796432755215530,
                "passed": 0,
                "unit": "shadow.timer",
                "activates": "shadow.service"
            }
        ]"#;

        let parsed = parse_timers_json(json, TimerScope::System, now_usec).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].unit, "snapper-cleanup.timer");
        assert_eq!(parsed[0].activates, "snapper-cleanup.service");
        assert!(!parsed[0].is_protected);
        assert_eq!(parsed[0].left_usec, Some(1797591063948641 - now_usec));
        assert_eq!(parsed[0].passed_usec, Some(now_usec - 1797587463431819));
        assert_eq!(parsed[0].left_text.as_deref(), Some("16m 47s"));
        assert_eq!(parsed[0].passed_text.as_deref(), Some("43m 13s"));
        assert!(parsed[0].next_text.as_deref().unwrap().starts_with("2026-12-18 "));

        assert_eq!(parsed[1].unit, "shadow.timer");
        assert!(parsed[1].is_protected);
        assert_eq!(parsed[1].next_unix_usec, None);
        assert_eq!(parsed[1].left_usec, None);
        assert!(parsed[1].passed_usec.is_some());

        let text = "\
NEXT                                  LEFT LAST                              PASSED UNIT                             ACTIVATES
Fri 2026-12-18 05:51:03 EST          16min Fri 2026-12-18 04:51:03 EST    43min ago snapper-cleanup.timer            snapper-cleanup.service
Mon 2026-12-21 00:00:00 EST         2 days Mon 2026-12-14 00:00:12 EST            - paccache.timer                   paccache.service
-                                        - Fri 2026-12-04 19:45:55 EST            - protonplus.timer                 protonplus.service

3 timers listed.
";
        let text_parsed = parse_timers_text(text, TimerScope::User);
        assert_eq!(text_parsed.len(), 3);
        assert_eq!(text_parsed[0].unit, "snapper-cleanup.timer");
        assert_eq!(text_parsed[0].activates, "snapper-cleanup.service");
        assert_eq!(
            text_parsed[0].next_text.as_deref(),
            Some("Fri 2026-12-18 05:51:03 EST")
        );
        assert_eq!(text_parsed[0].left_text.as_deref(), Some("16min"));
        assert_eq!(
            text_parsed[0].last_text.as_deref(),
            Some("Fri 2026-12-18 04:51:03 EST")
        );
        assert_eq!(text_parsed[0].passed_text.as_deref(), Some("43min ago"));

        assert_eq!(text_parsed[1].unit, "paccache.timer");
        assert_eq!(text_parsed[1].left_text.as_deref(), Some("2 days"));
        assert_eq!(text_parsed[1].passed_text, None);

        assert_eq!(text_parsed[2].unit, "protonplus.timer");
        assert_eq!(text_parsed[2].next_text, None);
        assert_eq!(text_parsed[2].left_text, None);
        assert_eq!(
            text_parsed[2].last_text.as_deref(),
            Some("Fri 2026-12-04 19:45:55 EST")
        );
    }

    #[test]
    fn probes_physical_block_devices_sysfs_lsblk_and_smartctl_gracefully() {
        assert!(is_physical_block_device_name("nvme0n1"));
        assert!(is_physical_block_device_name("sda"));
        assert!(is_physical_block_device_name("vdb"));
        assert!(!is_physical_block_device_name("loop0"));
        assert!(!is_physical_block_device_name("zram0"));
        assert!(!is_physical_block_device_name("nvme0c0n1"));
        assert!(!is_physical_block_device_name("nvme0n1p1"));
        assert!(!is_physical_block_device_name("sda1"));

        let tmp = unique_tmp_dir("sysfs-block");
        let sys_block = tmp.join("sys_block");
        let sys_nvme = tmp.join("sys_nvme");

        // nvme0n1 (NVMe SSD with hwmon thermal + PCIe link)
        let nvme_block = sys_block.join("nvme0n1");
        fs::create_dir_all(nvme_block.join("queue")).unwrap();
        fs::create_dir_all(nvme_block.join("device")).unwrap();
        fs::write(nvme_block.join("size"), "1953525168\n").unwrap();
        fs::write(nvme_block.join("queue/rotational"), "0\n").unwrap();

        let nvme0_ctrl = sys_nvme.join("nvme0");
        fs::create_dir_all(nvme0_ctrl.join("hwmon1")).unwrap();
        fs::create_dir_all(nvme0_ctrl.join("device")).unwrap();
        fs::write(nvme0_ctrl.join("model"), "Samsung SSD 990 EVO Plus 1TB\n").unwrap();
        fs::write(nvme0_ctrl.join("serial"), "S7U4NU0Y876203X\n").unwrap();
        fs::write(nvme0_ctrl.join("firmware_rev"), "1B2QKXG7\n").unwrap();
        fs::write(nvme0_ctrl.join("state"), "live\n").unwrap();
        fs::write(nvme0_ctrl.join("hwmon1/temp1_input"), "38500\n").unwrap();
        fs::write(nvme0_ctrl.join("hwmon1/temp1_crit"), "85000\n").unwrap();
        fs::write(
            nvme0_ctrl.join("device/current_link_speed"),
            "16.0 GT/s PCIe\n",
        )
        .unwrap();
        fs::write(nvme0_ctrl.join("device/current_link_width"), "4\n").unwrap();

        // sda (SATA HDD with ATA vendor stripped and drivetemp hwmon)
        let sda_block = sys_block.join("sda");
        fs::create_dir_all(sda_block.join("queue")).unwrap();
        fs::create_dir_all(sda_block.join("device/hwmon0")).unwrap();
        fs::write(sda_block.join("size"), "7814037168\n").unwrap();
        fs::write(sda_block.join("queue/rotational"), "1\n").unwrap();
        fs::write(sda_block.join("device/vendor"), "ATA     \n").unwrap();
        fs::write(sda_block.join("device/model"), "ST4000VX007-2DT1\n").unwrap();
        fs::write(sda_block.join("device/serial"), "T5G291LT\n").unwrap();
        fs::write(sda_block.join("device/hwmon0/temp1_input"), "31000\n").unwrap();

        // Virtual / ignored entries (loop0, zram0, hidden nvme0c0n1)
        fs::create_dir_all(sys_block.join("loop0")).unwrap();
        fs::create_dir_all(sys_block.join("zram0")).unwrap();
        fs::create_dir_all(sys_block.join("nvme0c0n1")).unwrap();

        let probed = probe_block_devices_sysfs_in(&sys_block, &sys_nvme);
        assert_eq!(probed.len(), 2);

        let nvme = &probed[0];
        assert_eq!(nvme.name, "nvme0n1");
        assert_eq!(nvme.model, "Samsung SSD 990 EVO Plus 1TB");
        assert_eq!(nvme.serial.as_deref(), Some("S7U4NU0Y876203X"));
        assert_eq!(nvme.firmware_rev.as_deref(), Some("1B2QKXG7"));
        assert_eq!(nvme.media_kind, DriveMediaKind::NvmeSsd);
        assert!(!nvme.rotational);
        assert_eq!(nvme.size_bytes, 1953525168 * 512);
        assert!((nvme.temp_c.unwrap() - 38.5).abs() < 0.01);
        assert!((nvme.temp_crit_c.unwrap() - 85.0).abs() < 0.01);
        assert_eq!(nvme.pcie_link_speed.as_deref(), Some("16.0 GT/s PCIe x4"));
        assert_eq!(nvme.nvme_state.as_deref(), Some("live"));

        let hdd = &probed[1];
        assert_eq!(hdd.name, "sda");
        assert_eq!(hdd.model, "ST4000VX007-2DT1");
        assert_eq!(hdd.media_kind, DriveMediaKind::Hdd);
        assert!(hdd.rotational);
        assert!((hdd.temp_c.unwrap() - 31.0).abs() < 0.01);

        // lsblk JSON fallback parser
        let lsblk_json = r#"{
            "blockdevices": [
                {"name": "loop0", "type": "loop", "size": 1024, "rota": false},
                {"name": "vda", "path": "/dev/vda", "model": "VirtIO Block", "serial": "VM-01", "size": 68719476736, "rota": false, "tran": "virtio", "type": "disk"}
            ]
        }"#;
        let lsblk_map = parse_lsblk_disks_json(lsblk_json);
        assert_eq!(lsblk_map.len(), 1);
        assert_eq!(lsblk_map["vda"].model.as_deref(), Some("VirtIO Block"));

        // smartctl JSON parser: healthy NVMe, warning ATA, failed, and unprivileged permission denied
        let smart_nvme_ok = r#"{
            "smart_status": {"passed": true},
            "temperature": {"current": 41},
            "nvme_smart_health_information_log": {
                "critical_warning": 0,
                "available_spare": 100,
                "percentage_used": 3,
                "media_errors": 0,
                "power_on_hours": 1420
            }
        }"#;
        let parsed_ok = parse_smartctl_json(smart_nvme_ok);
        assert_eq!(parsed_ok.status, SmartHealthStatus::Healthy);
        assert_eq!(parsed_ok.nvme_wear_percent_used, Some(3));
        assert_eq!(parsed_ok.power_on_hours, Some(1420));

        let smart_ata_warn = r#"{
            "smart_status": {"passed": true},
            "ata_smart_attributes": {
                "table": [
                    {"id": 5, "raw": {"value": 2}},
                    {"id": 9, "raw": {"value": 8500}}
                ]
            }
        }"#;
        let parsed_warn = parse_smartctl_json(smart_ata_warn);
        assert_eq!(parsed_warn.status, SmartHealthStatus::Warning);
        assert_eq!(parsed_warn.power_on_hours, Some(8500));

        let smart_perm_denied = r#"{
            "smartctl": {
                "messages": [{"string": "Smartctl open device: /dev/nvme0n1 failed: Permission denied", "severity": "error"}],
                "exit_status": 2
            }
        }"#;
        let parsed_perm = parse_smartctl_json(smart_perm_denied);
        assert_eq!(parsed_perm.status, SmartHealthStatus::PermissionRequired);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parses_etc_fstab_with_comments_subvols_escapes_and_live_mounts() {
        let tmp = unique_tmp_dir("fstab");
        let dev_dir = tmp.join("dev");
        let disk_by_uuid = dev_dir.join("disk/by-uuid");
        fs::create_dir_all(&disk_by_uuid).unwrap();
        let swap_dev = dev_dir.join("nvme0n1p2");
        fs::write(&swap_dev, "").unwrap();
        symlink(&swap_dev, disk_by_uuid.join("swap-uuid-1234")).unwrap();
        let swap_dev_canon = fs::canonicalize(&swap_dev).unwrap();

        let fstab = "\
# Static information about filesystems

UUID=root-uuid / btrfs rw,noatime,compress=zstd:3,subvol=/@ 0 0
UUID=root-uuid /home btrfs rw,noatime,compress=zstd:3,subvol=/@home 0 0
UUID=efi-uuid /boot vfat rw,relatime,fmask=0077 0 2
UUID=swap-uuid-1234 none swap defaults,pri=10 0 0
UUID=cold-uuid /mnt/My\\040Media ext4 defaults,noauto,nofail 0 2
";
        let proc_mounts = "\
/dev/nvme0n1p3 / btrfs rw,noatime,compress=zstd:3,subvol=/@ 0 0
/dev/nvme0n1p3 /home btrfs rw,noatime,compress=zstd:3,subvol=/@home 0 0
/dev/nvme0n1p1 /boot vfat rw,relatime 0 0
";
        let proc_swaps = format!(
            "Filename\tType\tSize\tUsed\tPriority\n{} partition 33554428 0 10\n",
            swap_dev_canon.display()
        );

        let entries = parse_fstab_with_live_mounts_and_disk_dir(
            fstab,
            proc_mounts,
            Some(&proc_swaps),
            Some(&dev_dir.join("disk")),
        );
        assert_eq!(entries.len(), 5);

        assert_eq!(entries[0].mountpoint, "/");
        assert_eq!(entries[0].fs_type, "btrfs");
        assert!(entries[0].live_mounted);
        assert_eq!(entries[0].live_source.as_deref(), Some("/dev/nvme0n1p3"));

        assert_eq!(entries[1].mountpoint, "/home");
        assert!(entries[1].live_mounted);

        assert_eq!(entries[2].mountpoint, "/boot");
        assert_eq!(entries[2].dump, 0);
        assert_eq!(entries[2].pass, 2);
        assert!(entries[2].live_mounted);

        assert_eq!(entries[3].fs_type, "swap");
        assert!(entries[3].live_mounted);

        assert_eq!(entries[4].mountpoint, "/mnt/My Media");
        assert!(!entries[4].live_mounted);
        assert_eq!(entries[4].live_source, None);

        // Also test reading directly from files via `probe_fstab_mounts_from`
        let fstab_p = tmp.join("fstab");
        let mounts_p = tmp.join("mounts");
        fs::write(&fstab_p, fstab).unwrap();
        fs::write(&mounts_p, proc_mounts).unwrap();
        let file_entries = probe_fstab_mounts_from(&fstab_p, &mounts_p, None);
        assert_eq!(file_entries.len(), 5);
        assert!(file_entries[0].live_mounted);
        assert!(!file_entries[4].live_mounted);

        let _ = fs::remove_dir_all(&tmp);
    }
}
