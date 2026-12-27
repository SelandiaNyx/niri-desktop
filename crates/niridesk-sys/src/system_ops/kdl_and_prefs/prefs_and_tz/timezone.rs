//! System timezone inspection and Polkit-authenticated switching via `systemd-timedated`.
//!
//! - **What this file owns**: `is_valid_iana_timezone`, `read_system_timezone`,
//!   `list_available_timezones`, and `set_system_timezone`.
//! - **Managed paths & protocols**: Read-only access to `/usr/share/zoneinfo`, `/etc/localtime`,
//!   and `/etc/timezone`; system D-Bus `org.freedesktop.timedate1.SetTimezone`.
//! - **Explicitly does NOT own**: Per-user clock override persistence (`language.rs`) or direct
//!   writes to `/etc/localtime`.
//! - **Safety invariants**: Validates raw IANA identifiers before trimming ASCII spaces against
//!   control chars, non-ASCII whitespace, length, traversal (`..`, `//`, leading/trailing `/`),
//!   ASCII character allowlist, and file existence under `/usr/share/zoneinfo`; sanitizes and caps
//!   echoed invalid inputs in error messages; passes `interactive = true` to `SetTimezone` for
//!   Polkit auth.

use std::fs;
use std::path::Path;

use crate::system_ops::SystemOpsError;
use crate::text_sanitize::strip_bidi_and_controls;

const ZONEINFO_ROOT: &str = "/usr/share/zoneinfo";

/// Validate that `tz` is a safe, installed IANA timezone identifier under `/usr/share/zoneinfo`.
pub fn is_valid_iana_timezone(tz: &str) -> bool {
    // Reject control chars (including trailing `\n`/`\r`/`\t`) and non-ASCII Unicode whitespace
    // before trimming ASCII spaces so header/line-injection or invisible-padding payloads never
    // slip past the ASCII allowlist.
    if tz
        .chars()
        .any(|c| c.is_control() || (c.is_whitespace() && !c.is_ascii()))
    {
        return false;
    }
    let trimmed = tz.trim_matches(' ');
    if trimmed.is_empty()
        || trimmed.len() > 64
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || trimmed.contains("..")
        || trimmed.contains("//")
    {
        return false;
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'))
    {
        return false;
    }
    Path::new(ZONEINFO_ROOT).join(trimmed).is_file()
}

/// Read the active OS system timezone directly from `/etc/localtime` without spawning subprocesses.
pub fn read_system_timezone() -> String {
    if let Ok(resolved) = fs::canonicalize("/etc/localtime") {
        let s = resolved.to_string_lossy();
        if let Some(rel) = s.strip_prefix("/usr/share/zoneinfo/")
            && !rel.is_empty()
            && is_valid_iana_timezone(rel)
        {
            return rel.to_string();
        }
    }
    if let Ok(raw) =
        crate::fs_safe::read_string_bounded_strict(Path::new("/etc/timezone"), 4 * 1024, false)
    {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && is_valid_iana_timezone(trimmed) {
            return trimmed.to_string();
        }
    }
    "UTC".to_string()
}

/// Enumerate installed canonical IANA timezones from `/usr/share/zoneinfo/zone1970.tab` (+ `UTC`).
pub fn list_available_timezones() -> Vec<String> {
    let mut zones: Vec<String> = Vec::with_capacity(440);
    if let Ok(raw) = crate::fs_safe::read_string_bounded_strict(
        &Path::new(ZONEINFO_ROOT).join("zone1970.tab"),
        512 * 1024,
        false,
    ) {
        for line in raw.lines().take(4096) {
            if zones.len() >= 1024 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some(tz) = trimmed.split('\t').nth(2) {
                let tz = tz.trim();
                if is_valid_iana_timezone(tz) {
                    zones.push(tz.to_string());
                }
            }
        }
    }
    for essential in [
        "UTC",
        "Asia/Shanghai",
        "America/New_York",
        "America/Los_Angeles",
        "Asia/Tokyo",
        "Asia/Singapore",
        "Asia/Hong_Kong",
        "Asia/Taipei",
        "Europe/London",
        "Europe/Berlin",
        "Australia/Sydney",
    ] {
        if is_valid_iana_timezone(essential) {
            zones.push(essential.to_string());
        }
    }
    zones.sort();
    zones.dedup();
    zones
}

/// Switch the OS system timezone via `systemd-timedated` (`org.freedesktop.timedate1.SetTimezone`)
/// with interactive Polkit authentication enabled.
pub async fn set_system_timezone(tz: &str) -> Result<(), SystemOpsError> {
    if !is_valid_iana_timezone(tz) {
        let safe_tz = strip_bidi_and_controls(tz.trim(), 64);
        return Err(SystemOpsError::Validation(format!(
            "invalid IANA timezone: {safe_tz}"
        )));
    }
    let clean = tz.trim_matches(' ');
    let conn = zbus::Connection::system().await?;
    conn.call_method(
        Some("org.freedesktop.timedate1"),
        "/org/freedesktop/timedate1",
        Some("org.freedesktop.timedate1"),
        "SetTimezone",
        &(clean, true),
    )
    .await?;
    Ok(())
}
