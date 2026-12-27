//! Fault-isolated XDG path resolution, zero-TOCTOU non-symlink loading, hardened JSON coding,
//! and atomic `0600` persistence for [`super::DayNightSchedule`].
//!
//! ## What This Module Owns
//! - Strict-absolute XDG path resolution ([`default_schedule_path`]).
//! - Minimal dependency-free JSON encoding/decoding rejecting fractional or out-of-range minutes.
//! - [`load_day_night_schedule`] (`O_NOFOLLOW | O_NONBLOCK`, `fstat` regular-file & size gate).
//! - [`save_day_night_schedule`] (ancestor symlink rejection, `O_CREAT | O_EXCL | O_NOFOLLOW`
//!   mode `0600`, `sync_all` error propagation before atomic rename).
//!
//! ## What This Module Does NOT Own
//! - Solar trigonometry or clock evaluation (`solar.rs`), timers, or UI widgets.
//!
//! ## Security Invariants
//! - Zero `unsafe`; all filesystem flags use `libc::O_NOFOLLOW` / `libc::O_NONBLOCK`.
//! - Rejects symlinks on target, immediate parent, and higher ancestor directories not owned by
//!   the current effective UID (matching `writers::atomic_io::fs_atomic::reject_if_symlink_target`).

use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::{DayNightSchedule, DayNightScheduleError, MINUTES_PER_DAY, validate_schedule};

/// Maximum permitted state file size (4 KiB).
pub(super) const MAX_SCHEDULE_BYTES: usize = 4 * 1024;

static SCHED_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Resolve `$XDG_STATE_HOME/niridesk/day-night-schedule.json` (fallback `$HOME/.local/state/...`),
/// enforcing the Freedesktop XDG requirement that both environment values must be absolute paths.
pub(super) fn resolve_schedule_path_from(
    xdg_state_home: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    let base = xdg_state_home
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| Path::is_absolute(p))
        .or_else(|| {
            home.filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .filter(|p| Path::is_absolute(p))
                .map(|h| h.join(".local/state"))
        })?;
    Some(base.join("niridesk").join("day-night-schedule.json"))
}

/// Resolve `$XDG_STATE_HOME/niridesk/day-night-schedule.json` (fallback `~/.local/state/...`).
pub fn default_schedule_path() -> Option<PathBuf> {
    resolve_schedule_path_from(env::var_os("XDG_STATE_HOME"), env::var_os("HOME"))
}

fn encode_schedule_json(schedule: &DayNightSchedule) -> Result<String, DayNightScheduleError> {
    let clean = validate_schedule(schedule)?;
    let body = match clean {
        DayNightSchedule::Off => "{\"kind\":\"off\"}\n".to_string(),
        DayNightSchedule::FixedClock {
            day_start_min,
            night_start_min,
        } => format!(
            "{{\"kind\":\"fixed_clock\",\"day_start_min\":{day_start_min},\"night_start_min\":{night_start_min}}}\n"
        ),
        DayNightSchedule::SolarLatitude { latitude_deg } => {
            format!("{{\"kind\":\"solar_latitude\",\"latitude_deg\":{latitude_deg:.4}}}\n")
        }
    };
    Ok(body)
}

/// Validate outer `{` / `}` JSON object framing (allowing RFC 8259 ASCII whitespace only)
/// and reject concatenated or unclosed objects such as `{"a":1}{"b":2}` or `{"a":1`.
fn strip_outer_json_object(text: &str) -> Option<&str> {
    let trimmed = text.trim_matches([' ', '\t', '\r', '\n']);
    let bytes = trimmed.as_bytes();
    if bytes.first() != Some(&b'{') || bytes.last() != Some(&b'}') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (idx, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 && idx + 1 != bytes.len() {
                    return None;
                }
            }
            _ => {}
        }
    }
    if in_string || depth != 0 {
        return None;
    }
    Some(&trimmed[1..trimmed.len() - 1])
}

/// Return the slice immediately after the last top-level `"<key>" :` entry in `inner`.
///
/// Scanning strictly at top-level depth (skipping string contents, backslash escapes, and nested
/// objects/arrays) enforces JSON last-wins duplicate-key semantics without matching key-like text
/// embedded inside string values.
fn value_after_key<'a>(inner: &'a str, key: &str) -> Option<&'a str> {
    let bytes = inner.as_bytes();
    let mut i = 0;
    let mut last_match = None;
    let mut trailing_comma = false;
    let skip_ws = |idx: &mut usize| {
        while *idx < bytes.len() && matches!(bytes[*idx], b' ' | b'\t' | b'\r' | b'\n') {
            *idx += 1;
        }
    };
    while i < bytes.len() {
        skip_ws(&mut i);
        if i >= bytes.len() {
            break;
        }
        if bytes[i] != b'"' {
            return None;
        }
        trailing_comma = false;
        let key_start = i + 1;
        i += 1;
        let mut escaped = false;
        let mut closed = false;
        while i < bytes.len() {
            let b = bytes[i];
            i += 1;
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                closed = true;
                break;
            }
        }
        if !closed {
            return None;
        }
        let entry_key = &inner[key_start..i - 1];
        skip_ws(&mut i);
        if bytes.get(i) != Some(&b':') {
            return None;
        }
        i += 1;
        skip_ws(&mut i);
        if entry_key == key {
            last_match = Some(&inner[i..]);
        }
        let mut in_string = false;
        let mut esc = false;
        let mut depth = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if in_string {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    in_string = false;
                }
            } else {
                match b {
                    b'"' => in_string = true,
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => depth = depth.checked_sub(1)?,
                    b',' if depth == 0 => {
                        trailing_comma = true;
                        i += 1;
                        break;
                    }
                    _ => {}
                }
            }
            i += 1;
        }
        if in_string || depth != 0 {
            return None;
        }
    }
    if trailing_comma {
        return None;
    }
    last_match
}

fn extract_str<'a>(inner: &'a str, key: &str) -> Option<&'a str> {
    let val = value_after_key(inner, key)?.strip_prefix('"')?;
    let end = val.find('"')?;
    Some(&val[..end])
}

fn extract_num(inner: &str, key: &str) -> Option<f64> {
    let rest = value_after_key(inner, key)?;
    let end = rest
        .find([',', '}', '\n', '\r', '\t', ' '])
        .unwrap_or(rest.len());
    let val: f64 = rest[..end].trim().parse().ok()?;
    val.is_finite().then_some(val)
}

fn parse_exact_minute(inner: &str, key: &str) -> Option<u16> {
    let val = extract_num(inner, key)?;
    if !val.is_finite() || val.fract() != 0.0 || !(0.0..f64::from(MINUTES_PER_DAY)).contains(&val) {
        return None;
    }
    let minute = val as u16;
    (minute < MINUTES_PER_DAY).then_some(minute)
}

pub(super) fn decode_schedule_json(text: &str) -> Option<DayNightSchedule> {
    if text.len() > MAX_SCHEDULE_BYTES {
        return None;
    }
    let inner = strip_outer_json_object(text)?;
    let candidate = match extract_str(inner, "kind")? {
        "off" => DayNightSchedule::Off,
        "fixed_clock" => DayNightSchedule::FixedClock {
            day_start_min: parse_exact_minute(inner, "day_start_min")?,
            night_start_min: parse_exact_minute(inner, "night_start_min")?,
        },
        "solar_latitude" => DayNightSchedule::SolarLatitude {
            latitude_deg: extract_num(inner, "latitude_deg")?,
        },
        _ => return None,
    };
    validate_schedule(&candidate).ok()
}

/// Fault-isolated load: missing, symlinked, non-regular, oversized, or corrupt files safely
/// return [`DayNightSchedule::Off`] without TOCTOU metadata races or FIFO blocking.
pub fn load_day_night_schedule(path: &Path) -> DayNightSchedule {
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    else {
        return DayNightSchedule::Off;
    };
    let Ok(meta) = file.metadata() else {
        return DayNightSchedule::Off;
    };
    if !meta.is_file() || meta.len() > MAX_SCHEDULE_BYTES as u64 {
        return DayNightSchedule::Off;
    }
    let mut buf = Vec::new();
    if file
        .take((MAX_SCHEDULE_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .is_err()
        || buf.len() > MAX_SCHEDULE_BYTES
    {
        return DayNightSchedule::Off;
    }
    let Ok(text) = String::from_utf8(buf) else {
        return DayNightSchedule::Off;
    };
    decode_schedule_json(&text).unwrap_or(DayNightSchedule::Off)
}

/// Reject writing if `path` itself or its immediate parent directory is a symbolic link, OR if
/// any higher ancestor directory is a symbolic link NOT owned by the current effective UID.
fn reject_if_symlink_target(path: &Path) -> Result<(), DayNightScheduleError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(DayNightScheduleError::SymlinkRejected(path.to_path_buf()));
    }
    let parent = path.parent().ok_or_else(|| {
        DayNightScheduleError::Io(format!("schedule path has no parent: {}", path.display()))
    })?;
    if parent.as_os_str().is_empty() {
        return Ok(());
    }
    if let Ok(pmeta) = fs::symlink_metadata(parent)
        && pmeta.file_type().is_symlink()
    {
        return Err(DayNightScheduleError::SymlinkRejected(parent.to_path_buf()));
    }
    let current_uid = fs::metadata("/proc/self").ok().map(|m| m.uid());
    let mut cursor = parent;
    while let Some(next) = cursor.parent() {
        if next == cursor || next.as_os_str().is_empty() {
            break;
        }
        cursor = next;
        if let Ok(ameta) = fs::symlink_metadata(cursor)
            && ameta.file_type().is_symlink()
            && current_uid.is_none_or(|uid| ameta.uid() != uid)
        {
            return Err(DayNightScheduleError::SymlinkRejected(cursor.to_path_buf()));
        }
    }
    Ok(())
}

/// Atomically persist `schedule` (`0600`, symlink-rejected, `sync_all` verified before rename).
pub fn save_day_night_schedule(
    path: &Path,
    schedule: &DayNightSchedule,
) -> Result<(), DayNightScheduleError> {
    let payload = encode_schedule_json(schedule)?;
    reject_if_symlink_target(path)?;
    let parent = path.parent().ok_or_else(|| {
        DayNightScheduleError::Io(format!("schedule path has no parent: {}", path.display()))
    })?;
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent).map_err(|e| DayNightScheduleError::Io(e.to_string()))?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        reject_if_symlink_target(path)?;
    }

    let seq = SCHED_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".day-night-{}-{seq}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp_path)
        .map_err(|e| DayNightScheduleError::Io(e.to_string()))?;
    let write_res = (|| -> io::Result<()> {
        file.write_all(payload.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(DayNightScheduleError::Io(err.to_string()));
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(DayNightScheduleError::Io(err.to_string()));
    }
    if !parent.as_os_str().is_empty()
        && let Ok(dir) = fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}
