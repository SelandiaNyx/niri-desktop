//! Universal `x86_64` Arch Linux system identity probing and RFC-1123 hostname / NTP sync
//! controls backed by `zbus` system-bus calls (`org.freedesktop.hostname1` and
//! `org.freedesktop.timedate1`).
//!
//! Responsibility:
//! - Parse `/etc/os-release`, `/usr/lib/os-release`, `/etc/locale.conf`, and `timedatectl show`.
//! - Probe hostname, OS pretty name, kernel release, architecture, locale, and NTP status
//!   without failing when optional systemd daemons are absent.
//! - Validate RFC-1123 hostnames and issue bounded Polkit-authenticated D-Bus mutations.
//!
//! Does NOT touch: Niri keybind files or user-level configuration.
//! Fault-isolation boundary: D-Bus and filesystem failures degrade cleanly to safe defaults
//! or typed [`SystemOpsError`] values; never panics or blocks indefinitely.

use std::env;
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::system_ops::SystemOpsError;

use super::keybinds_codec::is_bidi_format_char;

const IDENTITY_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const IDENTITY_MUTATE_TIMEOUT: Duration = Duration::from_secs(30);
const IDENTITY_FILE_MAX_BYTES: usize = 64 * 1024;
const IDENTITY_VALUE_MAX_CHARS: usize = 256;

fn sanitize_identity_value(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        // Collapse whitespace before `is_control()` so `\t`/`\n`/`\r` normalize to single spaces.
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

/// Universal Linux / Arch system identity & network time synchronization snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemIdentityInfo {
    pub hostname: String,
    pub os_pretty_name: String,
    pub kernel_release: String,
    pub arch: String,
    pub ntp_enabled: Option<bool>,
    pub ntp_synchronized: Option<bool>,
    pub system_locale: String,
}

pub(super) fn command_in_path(bin: &str) -> bool {
    if bin.is_empty() || bin == "." || bin == ".." || bin.contains('/') || bin.contains('\0') {
        return false;
    }
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return false;
        }
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

fn unquote_os_release_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                } else {
                    out.push('\\');
                }
            } else {
                out.push(ch);
            }
        }
        return out.trim().to_string();
    }
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        return trimmed[1..trimmed.len() - 1].trim().to_string();
    }
    trimmed.to_string()
}

/// Parse `PRETTY_NAME` (falling back to `NAME`) from `/etc/os-release` or `/usr/lib/os-release`.
pub fn parse_os_release_pretty_name(raw: &str) -> String {
    let mut pretty: Option<String> = None;
    let mut name: Option<String> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key == "PRETTY_NAME" {
            let parsed = sanitize_identity_value(&unquote_os_release_value(val), IDENTITY_VALUE_MAX_CHARS);
            if !parsed.is_empty() {
                pretty = Some(parsed);
            }
        } else if key == "NAME" {
            let parsed = sanitize_identity_value(&unquote_os_release_value(val), IDENTITY_VALUE_MAX_CHARS);
            if !parsed.is_empty() {
                name = Some(parsed);
            }
        }
    }

    pretty.or(name).unwrap_or_else(|| "Linux".to_string())
}

fn parse_systemd_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "yes" | "true" | "1" => Some(true),
        "no" | "false" | "0" => Some(false),
        _ => None,
    }
}

/// Parse `NTP=` and `NTPSynchronized=` from `timedatectl show -p NTP -p NTPSynchronized`.
pub fn parse_timedatectl_show_ntp(raw: &str) -> (Option<bool>, Option<bool>) {
    let mut ntp_enabled = None;
    let mut ntp_synchronized = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        match key.trim() {
            "NTP" => ntp_enabled = parse_systemd_bool(val),
            "NTPSynchronized" => ntp_synchronized = parse_systemd_bool(val),
            _ => {}
        }
    }

    (ntp_enabled, ntp_synchronized)
}

/// Parse `LC_ALL` / `LANG` from `/etc/locale.conf`.
pub fn parse_locale_conf(raw: &str) -> String {
    let mut lc_all: Option<String> = None;
    let mut lang: Option<String> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        match key.trim() {
            "LC_ALL" => {
                let v = sanitize_identity_value(&unquote_os_release_value(val), IDENTITY_VALUE_MAX_CHARS);
                if !v.is_empty() {
                    lc_all = Some(v);
                }
            }
            "LANG" => {
                let v = sanitize_identity_value(&unquote_os_release_value(val), IDENTITY_VALUE_MAX_CHARS);
                if !v.is_empty() {
                    lang = Some(v);
                }
            }
            _ => {}
        }
    }

    lc_all.or(lang).unwrap_or_default()
}

fn read_proc_bounded(path: &str, max_bytes: u64) -> Option<String> {
    // procfs files report st_size == 0, so read via a capped stream instead of `read_string_bounded_strict`.
    let file = fs::File::open(path).ok()?;
    let mut buf = String::new();
    file.take(max_bytes).read_to_string(&mut buf).ok()?;
    Some(buf)
}

pub(super) fn read_first_nonempty(paths: &[&str]) -> Option<String> {
    for path in paths {
        let raw = if path.starts_with("/proc/") {
            read_proc_bounded(path, IDENTITY_FILE_MAX_BYTES as u64)
        } else {
            // System identity files (e.g. `/etc/os-release`) are commonly symlinks.
            crate::fs_safe::read_string_bounded_strict(
                Path::new(path),
                IDENTITY_FILE_MAX_BYTES,
                false,
            )
            .ok()
        };
        if let Some(content) = raw {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

async fn probe_timedate1_ntp_dbus() -> (Option<bool>, Option<bool>) {
    let Ok(Ok(conn)) = tokio::time::timeout(IDENTITY_PROBE_TIMEOUT, zbus::Connection::system()).await
    else {
        return (None, None);
    };
    let Ok(Ok(proxy)) = tokio::time::timeout(
        IDENTITY_PROBE_TIMEOUT,
        zbus::Proxy::new(
            &conn,
            "org.freedesktop.timedate1",
            "/org/freedesktop/timedate1",
            "org.freedesktop.timedate1",
        ),
    )
    .await
    else {
        return (None, None);
    };
    let ntp_enabled = tokio::time::timeout(
        IDENTITY_PROBE_TIMEOUT,
        proxy.get_property::<bool>("NTP"),
    )
    .await
    .ok()
    .and_then(Result::ok);
    let ntp_synchronized = tokio::time::timeout(
        IDENTITY_PROBE_TIMEOUT,
        proxy.get_property::<bool>("NTPSynchronized"),
    )
    .await
    .ok()
    .and_then(Result::ok);
    (ntp_enabled, ntp_synchronized)
}

/// Probe universal system identity, kernel release, CPU architecture, system locale, and NTP
/// synchronization state without blocking or failing on missing services.
pub async fn probe_system_identity() -> SystemIdentityInfo {
    let fs_fut = tokio::task::spawn_blocking(|| {
        let os_raw = read_first_nonempty(&["/etc/os-release", "/usr/lib/os-release"])
            .unwrap_or_default();
        let os_pretty_name = parse_os_release_pretty_name(&os_raw);

        let hostname = read_first_nonempty(&["/proc/sys/kernel/hostname", "/etc/hostname"])
            .map(|s| sanitize_identity_value(&s, IDENTITY_VALUE_MAX_CHARS))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "localhost".to_string());
        let kernel_release = read_first_nonempty(&["/proc/sys/kernel/osrelease"])
            .map(|s| sanitize_identity_value(&s, IDENTITY_VALUE_MAX_CHARS))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".to_string());

        let locale_raw = crate::fs_safe::read_string_bounded_strict(
            Path::new("/etc/locale.conf"),
            IDENTITY_FILE_MAX_BYTES,
            false,
        )
        .unwrap_or_default();
        let mut system_locale = parse_locale_conf(&locale_raw);
        if system_locale.is_empty() {
            system_locale = env::var("LC_ALL")
                .ok()
                .map(|v| sanitize_identity_value(&v, IDENTITY_VALUE_MAX_CHARS))
                .filter(|v| !v.is_empty())
                .or_else(|| {
                    env::var("LANG")
                        .ok()
                        .map(|v| sanitize_identity_value(&v, IDENTITY_VALUE_MAX_CHARS))
                        .filter(|v| !v.is_empty())
                })
                .unwrap_or_else(|| "C.UTF-8".to_string());
        }

        (hostname, os_pretty_name, kernel_release, system_locale)
    });

    let (fs_res, (ntp_enabled, ntp_synchronized)) =
        tokio::join!(fs_fut, probe_timedate1_ntp_dbus());

    let (hostname, os_pretty_name, kernel_release, system_locale) = fs_res.unwrap_or_else(|_| {
        (
            "localhost".to_string(),
            "Linux".to_string(),
            "unknown".to_string(),
            "C.UTF-8".to_string(),
        )
    });

    SystemIdentityInfo {
        hostname,
        os_pretty_name,
        kernel_release,
        arch: env::consts::ARCH.to_string(),
        ntp_enabled,
        ntp_synchronized,
        system_locale,
    }
}

/// Validate a single-label RFC-1123 hostname (`1..=63` chars, `[a-zA-Z0-9-]`, no leading or trailing `-`).
pub fn validate_rfc1123_hostname(name: &str) -> Result<String, SystemOpsError> {
    if name.chars().any(|c| c.is_control() || is_bidi_format_char(c)) {
        return Err(SystemOpsError::Validation(
            "hostname must not contain control, Bidi, or newline characters".into(),
        ));
    }
    // Only trim ASCII space/tab so non-ASCII Unicode whitespace is explicitly rejected below.
    let clean = name.trim_matches([' ', '\t']);
    if clean.is_empty() || clean.len() > 63 {
        return Err(SystemOpsError::Validation(
            "hostname must be between 1 and 63 characters".into(),
        ));
    }
    if clean.starts_with('-') || clean.ends_with('-') {
        return Err(SystemOpsError::Validation(
            "hostname must not start or end with '-'".into(),
        ));
    }
    if !clean
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(SystemOpsError::Validation(
            "hostname may only contain ASCII letters, digits, and '-'".into(),
        ));
    }
    Ok(clean.to_string())
}

/// Build the validated `hostnamectl set-hostname <name>` command invocation without running it.
pub fn build_set_hostname_invocation(
    hostname: &str,
) -> Result<(&'static str, Vec<String>), SystemOpsError> {
    let clean = validate_rfc1123_hostname(hostname)?;
    Ok((
        "hostnamectl",
        vec!["set-hostname".to_string(), clean],
    ))
}

/// Build the `timedatectl set-ntp true|false` command invocation without running it.
pub fn build_set_ntp_invocation(enabled: bool) -> (&'static str, Vec<String>) {
    (
        "timedatectl",
        vec![
            "set-ntp".to_string(),
            if enabled { "true" } else { "false" }.to_string(),
        ],
    )
}

fn classify_dbus_identity_error(err: zbus::Error, op: &str) -> SystemOpsError {
    let detail = err.to_string();
    let lower = detail.to_ascii_lowercase();
    if lower.contains("access denied")
        || lower.contains("interactive authentication")
        || lower.contains("not authorized")
        || lower.contains("authentication")
        || lower.contains("polkit")
        || lower.contains("dismissed")
    {
        SystemOpsError::PermissionDenied(detail)
    } else {
        SystemOpsError::CommandFailed(format!("{op}: {detail}"))
    }
}

/// Set the system hostname via `zbus` `org.freedesktop.hostname1.SetStaticHostname` (30s timeout, Polkit auth).
pub async fn set_system_hostname(hostname: &str) -> Result<(), SystemOpsError> {
    let clean = validate_rfc1123_hostname(hostname)?;
    let fut = async {
        let conn = zbus::Connection::system()
            .await
            .map_err(|e| classify_dbus_identity_error(e, "connect system bus"))?;
        let proxy = zbus::Proxy::new(
            &conn,
            "org.freedesktop.hostname1",
            "/org/freedesktop/hostname1",
            "org.freedesktop.hostname1",
        )
        .await
        .map_err(|e| classify_dbus_identity_error(e, "hostname1 proxy"))?;
        proxy
            .call::<_, _, ()>("SetStaticHostname", &(clean.as_str(), true))
            .await
            .map_err(|e| classify_dbus_identity_error(e, "SetStaticHostname"))
    };
    tokio::time::timeout(IDENTITY_MUTATE_TIMEOUT, fut)
        .await
        .map_err(|_| {
            SystemOpsError::CommandFailed("timed out calling hostname1.SetStaticHostname".into())
        })?
}

/// Enable or disable NTP network time synchronization via `zbus` `org.freedesktop.timedate1.SetNTP` (30s timeout).
pub async fn set_ntp_sync(enabled: bool) -> Result<(), SystemOpsError> {
    let fut = async {
        let conn = zbus::Connection::system()
            .await
            .map_err(|e| classify_dbus_identity_error(e, "connect system bus"))?;
        let proxy = zbus::Proxy::new(
            &conn,
            "org.freedesktop.timedate1",
            "/org/freedesktop/timedate1",
            "org.freedesktop.timedate1",
        )
        .await
        .map_err(|e| classify_dbus_identity_error(e, "timedate1 proxy"))?;
        proxy
            .call::<_, _, ()>("SetNTP", &(enabled, true))
            .await
            .map_err(|e| classify_dbus_identity_error(e, "SetNTP"))
    };
    tokio::time::timeout(IDENTITY_MUTATE_TIMEOUT, fut)
        .await
        .map_err(|_| SystemOpsError::CommandFailed("timed out calling timedate1.SetNTP".into()))?
}
