//! Universal `x86_64` Arch Linux system identity probing, RFC-1123 hostname / NTP sync
//! controls, and validated custom Niri keybind management inside `conf/custom-binds.kdl`
//! (with seamless legacy read/migration from `conf/local.kdl`).
//!
//! Designed to work across all Arch Linux derivatives (Arch, EndeavourOS, CachyOS, Garuda,
//! Manjaro) and hardware setups with graceful fallback when optional system services
//! (`systemd-timedated`, `systemd-hostnamed`, `niri`) are unavailable.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::niri::validate_niri_config;
use crate::system_ops::SystemOpsError;

/// Beginning delimiter for Studio-managed custom Niri keybinds inside `conf/custom-binds.kdl`
/// (and legacy `conf/local.kdl` blocks prior to migration).
pub const CUSTOM_BINDS_BEGIN_MARKER: &str = "// BEGIN SELANDIA-CUSTOM-BINDS";
/// Ending delimiter for Studio-managed custom Niri keybinds inside `conf/custom-binds.kdl`
/// (and legacy `conf/local.kdl` blocks prior to migration).
pub const CUSTOM_BINDS_END_MARKER: &str = "// END SELANDIA-CUSTOM-BINDS";

const CUSTOM_BINDS_REL_PATH: &str = "conf/custom-binds.kdl";
const LEGACY_LOCAL_REL_PATH: &str = "conf/local.kdl";
const CUSTOM_BINDS_FILE_HEADER: &str = "\
// Selandia Niri · Studio-Managed Custom Keybinds\n\
// Responsibility: Exclusively stores custom keybinds created, validated (`niri validate`), and\n\
//   persisted by Selandia Studio (`crates/selandia-sys/src/system_identity.rs`).\n\
// Does NOT touch: Core modular keybinds (`conf/binds/*.kdl`), GPU render guard\n\
//   (`conf/render-guard.kdl`), or user manual overrides (`conf/local.kdl`).\n\
// Fault-isolation boundary: Safe to delete, clear, or reset independently without affecting\n\
//   GPU render-guard rules, user overrides, or built-in desktop shortcuts.\n";

const IDENTITY_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const IDENTITY_MUTATE_TIMEOUT: Duration = Duration::from_secs(30);
const NIRI_VALIDATE_TIMEOUT: Duration = Duration::from_secs(5);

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

/// Studio-managed custom Niri keybind entry stored inside `conf/custom-binds.kdl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomKeybindEntry {
    pub chord: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub allow_when_locked: bool,
    #[serde(default)]
    pub title: String,
}

fn command_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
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
            let parsed = unquote_os_release_value(val);
            if !parsed.is_empty() {
                pretty = Some(parsed);
            }
        } else if key == "NAME" {
            let parsed = unquote_os_release_value(val);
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
                let v = unquote_os_release_value(val);
                if !v.is_empty() {
                    lc_all = Some(v);
                }
            }
            "LANG" => {
                let v = unquote_os_release_value(val);
                if !v.is_empty() {
                    lang = Some(v);
                }
            }
            _ => {}
        }
    }

    lc_all.or(lang).unwrap_or_default()
}

fn read_first_nonempty(paths: &[&str]) -> Option<String> {
    for path in paths {
        if let Ok(raw) = fs::read_to_string(path) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

async fn probe_timedatectl_ntp() -> (Option<bool>, Option<bool>) {
    if !command_in_path("timedatectl") {
        return (None, None);
    }

    let mut cmd = Command::new("timedatectl");
    cmd.args(["show", "-p", "NTP", "-p", "NTPSynchronized"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null());

    let Ok(Ok(out)) = tokio::time::timeout(IDENTITY_PROBE_TIMEOUT, cmd.output()).await else {
        return (None, None);
    };
    if !out.status.success() {
        return (None, None);
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    parse_timedatectl_show_ntp(&stdout)
}

/// Probe universal system identity, kernel release, CPU architecture, system locale, and NTP
/// synchronization state without blocking or failing on missing services.
pub async fn probe_system_identity() -> SystemIdentityInfo {
    let fs_fut = tokio::task::spawn_blocking(|| {
        let os_raw = read_first_nonempty(&["/etc/os-release", "/usr/lib/os-release"])
            .unwrap_or_default();
        let os_pretty_name = parse_os_release_pretty_name(&os_raw);

        let hostname = read_first_nonempty(&["/proc/sys/kernel/hostname", "/etc/hostname"])
            .unwrap_or_else(|| "localhost".to_string());
        let kernel_release = read_first_nonempty(&["/proc/sys/kernel/osrelease"])
            .unwrap_or_else(|| "unknown".to_string());

        let locale_raw = fs::read_to_string("/etc/locale.conf").unwrap_or_default();
        let mut system_locale = parse_locale_conf(&locale_raw);
        if system_locale.is_empty() {
            system_locale = env::var("LC_ALL")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .or_else(|| env::var("LANG").ok().filter(|v| !v.trim().is_empty()))
                .unwrap_or_else(|| "C.UTF-8".to_string());
        }

        (hostname, os_pretty_name, kernel_release, system_locale)
    });

    let (fs_res, (ntp_enabled, ntp_synchronized)) =
        tokio::join!(fs_fut, probe_timedatectl_ntp());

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
    let clean = name.trim();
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

fn is_polkit_denial(code: i32, stderr: &str) -> bool {
    if matches!(code, 126 | 127) {
        return true;
    }
    let lower = stderr.to_ascii_lowercase();
    lower.contains("access denied")
        || lower.contains("interactive authentication required")
        || lower.contains("not authorized")
        || lower.contains("authentication failed")
        || lower.contains("authentication canceled")
        || lower.contains("authentication cancelled")
        || lower.contains("dismissed")
        || lower.contains("polkit")
}

async fn run_timed_identity_command(
    program: &str,
    args: &[String],
    action_desc: &str,
) -> Result<(), SystemOpsError> {
    if !command_in_path(program) {
        return Err(SystemOpsError::CommandFailed(format!(
            "{program} is not available in PATH"
        )));
    }

    let mut cmd = Command::new(program);
    cmd.args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true);

    let out = tokio::time::timeout(IDENTITY_MUTATE_TIMEOUT, cmd.output())
        .await
        .map_err(|_| {
            SystemOpsError::CommandFailed(format!("timed out running {action_desc}"))
        })??;

    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if is_polkit_denial(code, &stderr) {
            return Err(SystemOpsError::PermissionDenied(if stderr.is_empty() {
                "Polkit authentication cancelled or denied".into()
            } else {
                stderr
            }));
        }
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

/// Set the system hostname via `hostnamectl set-hostname <name>` (30s timeout, Polkit D-Bus auth).
pub async fn set_system_hostname(hostname: &str) -> Result<(), SystemOpsError> {
    let (program, args) = build_set_hostname_invocation(hostname)?;
    run_timed_identity_command(program, &args, "hostnamectl set-hostname").await
}

/// Enable or disable NTP network time synchronization via `timedatectl set-ntp true|false` (30s timeout).
pub async fn set_ntp_sync(enabled: bool) -> Result<(), SystemOpsError> {
    let (program, args) = build_set_ntp_invocation(enabled);
    run_timed_identity_command(program, &args, "timedatectl set-ntp").await
}

/// Strictly validate a Niri keybind chord (rejects whitespace, quotes, `{`, `}`, `;`, newlines,
/// NUL, and other KDL metacharacters; requires non-empty `[a-zA-Z0-9_]` key tokens joined by `+`).
pub fn validate_custom_keybind_chord(chord: &str) -> Result<String, SystemOpsError> {
    if chord.is_empty() || chord.len() > 128 {
        return Err(SystemOpsError::Validation(
            "keybind chord must be between 1 and 128 characters".into(),
        ));
    }
    if chord.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(
                c,
                '"' | '\'' | '{' | '}' | ';' | '/' | '\\' | '=' | '#' | '(' | ')' | '[' | ']'
            )
    }) {
        return Err(SystemOpsError::Validation(
            "keybind chord contains forbidden whitespace or KDL characters".into(),
        ));
    }

    let tokens: Vec<&str> = chord.split('+').collect();
    if tokens.is_empty() {
        return Err(SystemOpsError::Validation(
            "keybind chord must contain at least one key token".into(),
        ));
    }
    for tok in &tokens {
        if tok.is_empty() || tok.len() > 64 {
            return Err(SystemOpsError::Validation(
                "keybind chord has an empty or oversized token".into(),
            ));
        }
        if !tok.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(SystemOpsError::Validation(format!(
                "invalid key token '{tok}' in chord '{chord}'"
            )));
        }
    }

    Ok(chord.to_string())
}

/// Split a shell-like command line string into argv tokens (`"..."` / `'...'` / `\` escaping).
pub fn split_command_args(raw: &str) -> Result<Vec<String>, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SystemOpsError::Validation(
            "command must not be empty".into(),
        ));
    }
    if trimmed.chars().any(|c| matches!(c, '\0' | '\n' | '\r')) {
        return Err(SystemOpsError::Validation(
            "command must not contain NUL or newline characters".into(),
        ));
    }

    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = trimmed.chars();

    while let Some(ch) = chars.next() {
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some('"') => {
                if ch == '"' {
                    quote = None;
                } else if ch == '\\' {
                    let Some(next) = chars.next() else {
                        return Err(SystemOpsError::Validation(
                            "dangling escape inside double-quoted command argument".into(),
                        ));
                    };
                    current.push(next);
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch.is_whitespace() {
                    if in_token {
                        args.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                } else if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                    in_token = true;
                } else if ch == '\\' {
                    let Some(next) = chars.next() else {
                        return Err(SystemOpsError::Validation(
                            "dangling trailing backslash in command".into(),
                        ));
                    };
                    current.push(next);
                    in_token = true;
                } else {
                    current.push(ch);
                    in_token = true;
                }
            }
            Some(_) => unreachable!(),
        }
    }

    if quote.is_some() {
        return Err(SystemOpsError::Validation(
            "unclosed quote in command string".into(),
        ));
    }
    if in_token {
        args.push(current);
    }
    if args.is_empty() || args[0].is_empty() {
        return Err(SystemOpsError::Validation(
            "command executable must not be empty".into(),
        ));
    }
    Ok(args)
}

fn escape_kdl_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn validate_custom_entry(entry: &CustomKeybindEntry) -> Result<(), SystemOpsError> {
    validate_custom_keybind_chord(&entry.chord)?;
    if entry.command.is_empty() || entry.command[0].trim().is_empty() {
        return Err(SystemOpsError::Validation(format!(
            "command for keybind '{}' must not be empty",
            entry.chord
        )));
    }
    for arg in &entry.command {
        if arg.chars().any(|c| matches!(c, '\0' | '\n' | '\r')) {
            return Err(SystemOpsError::Validation(
                "keybind command arguments must not contain NUL or newlines".into(),
            ));
        }
    }
    if entry.title.chars().any(|c| matches!(c, '\0' | '\n' | '\r')) {
        return Err(SystemOpsError::Validation(
            "keybind title must not contain NUL or newlines".into(),
        ));
    }
    Ok(())
}

fn render_custom_binds_block(entries: &[CustomKeybindEntry]) -> String {
    let mut out = String::new();
    out.push_str(CUSTOM_BINDS_BEGIN_MARKER);
    out.push('\n');
    out.push_str("binds {\n");
    for entry in entries {
        out.push_str("    ");
        out.push_str(&entry.chord);
        if entry.allow_when_locked {
            out.push_str(" allow-when-locked=true");
        }
        let clean_title = entry.title.trim();
        if !clean_title.is_empty() {
            out.push_str(" hotkey-overlay-title=\"");
            out.push_str(&escape_kdl_str(clean_title));
            out.push('"');
        }
        out.push_str(" { spawn");
        for arg in &entry.command {
            out.push_str(" \"");
            out.push_str(&escape_kdl_str(arg));
            out.push('"');
        }
        out.push_str("; }\n");
    }
    out.push_str("}\n");
    out.push_str(CUSTOM_BINDS_END_MARKER);
    out.push('\n');
    out
}

fn find_marker_line_span(raw: &str) -> Result<Option<(usize, usize)>, SystemOpsError> {
    let mut begin_byte: Option<usize> = None;
    let mut end_byte: Option<usize> = None;
    let mut offset = 0_usize;

    for segment in raw.split_inclusive('\n') {
        let line_no_nl = segment.trim_end_matches(&['\r', '\n'][..]).trim();
        if line_no_nl == CUSTOM_BINDS_BEGIN_MARKER {
            if begin_byte.is_some() {
                return Err(SystemOpsError::Validation(
                    "duplicate BEGIN SELANDIA-CUSTOM-BINDS markers in custom keybinds KDL".into(),
                ));
            }
            begin_byte = Some(offset);
        } else if line_no_nl == CUSTOM_BINDS_END_MARKER {
            if begin_byte.is_none() || end_byte.is_some() {
                return Err(SystemOpsError::Validation(
                    "unmatched END SELANDIA-CUSTOM-BINDS marker in custom keybinds KDL".into(),
                ));
            }
            end_byte = Some(offset + segment.len());
        }
        offset += segment.len();
    }

    match (begin_byte, end_byte) {
        (None, None) => Ok(None),
        (Some(b), Some(e)) => Ok(Some((b, e))),
        (Some(_), None) => Err(SystemOpsError::Validation(
            "unclosed BEGIN SELANDIA-CUSTOM-BINDS marker in custom keybinds KDL".into(),
        )),
        (None, Some(_)) => Err(SystemOpsError::Validation(
            "unmatched END SELANDIA-CUSTOM-BINDS marker in custom keybinds KDL".into(),
        )),
    }
}

fn skip_kdl_string_at(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) == Some(&b'#') && bytes.get(start + 1) == Some(&b'"') {
        let mut i = start + 2;
        while i + 1 < bytes.len() {
            if bytes[i] == b'"' && bytes[i + 1] == b'#' {
                return Some(i + 2);
            }
            i += 1;
        }
        return Some(bytes.len());
    }
    if bytes.get(start) == Some(&b'"') {
        let mut i = start + 1;
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                return Some(i + 1);
            }
            i += 1;
        }
        return Some(bytes.len());
    }
    None
}

fn find_matching_brace(s: &str, open_idx: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(open_idx) != Some(&b'{') {
        return None;
    }
    let mut depth = 0_usize;
    let mut i = open_idx;
    while i < bytes.len() {
        if let Some(next_i) = skip_kdl_string_at(bytes, i) {
            i = next_i;
            continue;
        }
        if bytes[i] == b'{' {
            depth += 1;
        } else if bytes[i] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        let step = s[i..].chars().next().map_or(1, char::len_utf8);
        i += step;
    }
    None
}

fn parse_kdl_string_at(s: &str) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    if bytes.first() == Some(&b'#') && bytes.get(1) == Some(&b'"') {
        let start = 2;
        let mut end = start;
        while end + 1 < bytes.len() {
            if bytes[end] == b'"' && bytes[end + 1] == b'#' {
                return Some((s[start..end].to_string(), end + 2));
            }
            end += 1;
        }
        return None;
    }
    if bytes.first() == Some(&b'"') {
        let mut i = 1;
        let mut out = String::new();
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 1;
                let ch = s[i..].chars().next()?;
                match ch {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    _ => out.push(ch),
                }
                i += ch.len_utf8();
                continue;
            }
            let ch = s[i..].chars().next()?;
            if ch == '"' {
                return Some((out, i + 1));
            }
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    None
}

fn parse_hotkey_title_prop(props: &str) -> String {
    let key = "hotkey-overlay-title=";
    let Some(idx) = props.find(key) else {
        return String::new();
    };
    let after = props[idx + key.len()..].trim_start();
    if after.starts_with("null") {
        return String::new();
    }
    parse_kdl_string_at(after)
        .map(|(val, _)| val)
        .unwrap_or_default()
}

fn parse_spawn_args(action_body: &str) -> Vec<String> {
    let trimmed = action_body.trim().trim_end_matches(';').trim();
    let Some(rest) = trimmed.strip_prefix("spawn") else {
        return Vec::new();
    };
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return Vec::new();
    }

    let mut args = Vec::new();
    let mut s = rest.trim_start();
    while !s.is_empty() {
        if let Some((val, consumed)) = parse_kdl_string_at(s) {
            args.push(val);
            s = s[consumed..].trim_start();
        } else {
            let end = s
                .find(|c: char| c.is_whitespace() || c == ';')
                .unwrap_or(s.len());
            if end == 0 {
                break;
            }
            args.push(s[..end].to_string());
            s = s[end..].trim_start();
        }
    }
    args
}

/// Parse Studio-managed custom keybind entries exclusively from the
/// `// BEGIN SELANDIA-CUSTOM-BINDS` .. `// END SELANDIA-CUSTOM-BINDS` block in
/// `conf/custom-binds.kdl` (or legacy `conf/local.kdl`).
pub fn parse_custom_keybinds_from_local_kdl(raw: &str) -> Vec<CustomKeybindEntry> {
    let Ok(Some((begin_idx, end_idx))) = find_marker_line_span(raw) else {
        return Vec::new();
    };
    let section = &raw[begin_idx..end_idx];

    let Some(binds_rel) = section.find("binds") else {
        return Vec::new();
    };
    let after_binds = binds_rel + "binds".len();
    let Some(open_rel) = section[after_binds..].find('{') else {
        return Vec::new();
    };
    let open_idx = after_binds + open_rel;
    if !section[after_binds..open_idx].trim().is_empty() {
        return Vec::new();
    }
    let Some(close_idx) = find_matching_brace(section, open_idx) else {
        return Vec::new();
    };

    let block = &section[open_idx + 1..close_idx];
    let bytes = block.as_bytes();
    let mut pos = 0_usize;
    let mut out = Vec::new();

    while pos < bytes.len() {
        while pos < bytes.len() && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b';') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        if block[pos..].starts_with("//") {
            if let Some(nl) = block[pos..].find('\n') {
                pos += nl + 1;
                continue;
            }
            break;
        }

        let entry_start = pos;
        let mut scan = pos;
        let mut open_brace = None;
        while scan < bytes.len() {
            if let Some(next_scan) = skip_kdl_string_at(bytes, scan) {
                scan = next_scan;
                continue;
            }
            if bytes[scan] == b'{' {
                open_brace = Some(scan);
                break;
            }
            scan += 1;
        }

        let Some(entry_open) = open_brace else {
            break;
        };
        let Some(entry_close) = find_matching_brace(block, entry_open) else {
            break;
        };

        let header = block[entry_start..entry_open].trim();
        let body = block[entry_open + 1..entry_close].trim();

        if let Some(chord) = header.split_whitespace().next()
            && validate_custom_keybind_chord(chord).is_ok()
        {
            let rest = header[chord.len()..].trim();
            let allow_when_locked = rest.split_whitespace().any(|t| t == "allow-when-locked=true");
            let title = parse_hotkey_title_prop(rest);
            let command = parse_spawn_args(body);
            if !command.is_empty() {
                out.push(CustomKeybindEntry {
                    chord: chord.to_string(),
                    command,
                    allow_when_locked,
                    title,
                });
            }
        }

        pos = entry_close + 1;
    }

    out
}

/// Upsert or remove the `// BEGIN SELANDIA-CUSTOM-BINDS` .. `// END SELANDIA-CUSTOM-BINDS` block
/// inside a KDL text buffer (`conf/custom-binds.kdl` or legacy `conf/local.kdl`), strictly
/// preserving every line outside those markers.
pub fn upsert_custom_keybinds_in_local_kdl(
    existing: &str,
    entries: &[CustomKeybindEntry],
) -> Result<String, SystemOpsError> {
    let mut seen_chords = HashSet::with_capacity(entries.len());
    for entry in entries {
        validate_custom_entry(entry)?;
        if !seen_chords.insert(entry.chord.as_str()) {
            return Err(SystemOpsError::Validation(format!(
                "duplicate custom keybind chord '{}'",
                entry.chord
            )));
        }
    }

    let span = find_marker_line_span(existing)?;

    if entries.is_empty() {
        let Some((begin_idx, end_idx)) = span else {
            return Ok(existing.to_string());
        };
        let mut prefix = existing[..begin_idx].to_string();
        let mut suffix = existing[end_idx..].to_string();

        // Collapse the separator blank line we inserted when appending/splitting blocks.
        if prefix.ends_with("\n\n") && (suffix.is_empty() || suffix.starts_with('\n')) {
            prefix.pop();
        } else if (prefix.is_empty() || prefix.ends_with('\n')) && suffix.starts_with('\n') {
            suffix.remove(0);
        }

        let mut merged = String::with_capacity(prefix.len() + suffix.len());
        merged.push_str(&prefix);
        merged.push_str(&suffix);
        return Ok(merged);
    }

    let rendered = render_custom_binds_block(entries);

    if let Some((begin_idx, end_idx)) = span {
        let prefix = &existing[..begin_idx];
        let suffix = &existing[end_idx..];
        let mut out = String::with_capacity(prefix.len() + rendered.len() + suffix.len() + 2);
        out.push_str(prefix);
        out.push_str(&rendered);
        if !suffix.is_empty() && !rendered.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(suffix);
        return Ok(out);
    }

    let mut out = String::with_capacity(existing.len() + rendered.len() + 4);
    out.push_str(existing);
    if !out.trim().is_empty() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
    } else if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&rendered);
    Ok(out)
}

/// Load Studio-managed custom keybinds from `niri_dir/conf/custom-binds.kdl`.
/// If `conf/custom-binds.kdl` is absent or empty, falls back seamlessly to reading any legacy
/// `SELANDIA-CUSTOM-BINDS` block from `niri_dir/conf/local.kdl`.
pub fn load_custom_keybinds(niri_dir: &Path) -> Vec<CustomKeybindEntry> {
    let custom_binds_kdl = niri_dir.join(CUSTOM_BINDS_REL_PATH);
    if let Ok(raw) = fs::read_to_string(&custom_binds_kdl) {
        let parsed = parse_custom_keybinds_from_local_kdl(&raw);
        if !parsed.is_empty() {
            return parsed;
        }
    }

    let legacy_local_kdl = niri_dir.join(LEGACY_LOCAL_REL_PATH);
    let Ok(raw) = fs::read_to_string(legacy_local_kdl) else {
        return Vec::new();
    };
    parse_custom_keybinds_from_local_kdl(&raw)
}

struct TempStageDir(PathBuf);

impl Drop for TempStageDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn create_unique_stage_dir() -> std::io::Result<TempStageDir> {
    static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);
    let base = env::temp_dir();
    let pid = std::process::id();
    for _ in 0..32 {
        let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let candidate = base.join(format!("selandia-custom-binds-stage-{pid}-{nonce}-{seq}"));
        match fs::DirBuilder::new().mode(0o700).create(&candidate) {
            Ok(()) => return Ok(TempStageDir(candidate)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "exhausted unique stage dir attempts",
    ))
}

fn copy_kdl_tree_nosymlink(src_root: &Path, dst_root: &Path) -> std::io::Result<()> {
    if !src_root.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(src_root)?.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        if name.to_str() == Some("recovery-snapshots") {
            continue;
        }
        let path = entry.path();
        let dst = dst_root.join(&name);
        if ft.is_dir() {
            fs::DirBuilder::new().mode(0o700).create(&dst)?;
            copy_kdl_tree_nosymlink(&path, &dst)?;
        } else if ft.is_file() && path.extension().and_then(|e| e.to_str()) == Some("kdl") {
            fs::copy(&path, &dst)?;
        }
    }
    Ok(())
}

fn atomic_write_file(target: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    use std::io::Write;
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let pid = std::process::id();
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let base_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("local.kdl");

    for _ in 0..16 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".{base_name}.selandia-tmp-{pid}-{ts_ms}-{seq}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)
        {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                if let Err(err) = fs::rename(&tmp, target) {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to create unique atomic temp file",
    ))
}

struct ValidatedKeybindPlan {
    write_custom: Option<(String, u32)>,
    strip_legacy_local: Option<(String, u32)>,
    stage_guard: Option<TempStageDir>,
    check_target: PathBuf,
}

fn read_existing_file_and_mode(path: &Path) -> Result<(bool, String, u32), SystemOpsError> {
    match fs::read_to_string(path) {
        Ok(content) => {
            let mode = fs::metadata(path)
                .map(|m| m.permissions().mode() & 0o777)
                .unwrap_or(0o644);
            Ok((true, content, mode))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok((false, String::new(), 0o644))
        }
        Err(err) => Err(SystemOpsError::Io(err)),
    }
}

/// Update `niri_dir/conf/custom-binds.kdl` with `entries`, stage the full KDL tree in a `0o700`
/// temporary directory, run `niri validate` when `niri` is in `PATH`, and atomically write
/// `conf/custom-binds.kdl` ONLY if validation succeeds.
///
/// If `niri_dir/conf/local.kdl` still contains a legacy `// BEGIN SELANDIA-CUSTOM-BINDS` ..
/// `// END SELANDIA-CUSTOM-BINDS` block, strips ONLY that block atomically during the same
/// validated transaction while preserving all other lines in `conf/local.kdl`.
pub async fn save_custom_keybinds_validated(
    niri_dir: &Path,
    entries: &[CustomKeybindEntry],
) -> Result<(), SystemOpsError> {
    let niri_dir_owned = niri_dir.to_path_buf();
    let entries_owned = entries.to_vec();
    let target_file = niri_dir_owned.join(CUSTOM_BINDS_REL_PATH);
    let legacy_local_file = niri_dir_owned.join(LEGACY_LOCAL_REL_PATH);

    let plan = tokio::task::spawn_blocking(move || -> Result<ValidatedKeybindPlan, SystemOpsError> {
        let (existed_custom, existing_custom, custom_mode) =
            read_existing_file_and_mode(&target_file)?;

        let base_custom = if !entries_owned.is_empty() && existing_custom.trim().is_empty() {
            CUSTOM_BINDS_FILE_HEADER.to_string()
        } else {
            existing_custom.clone()
        };
        let new_custom = upsert_custom_keybinds_in_local_kdl(&base_custom, &entries_owned)?;

        let write_custom = if (!existed_custom && entries_owned.is_empty() && new_custom.is_empty())
            || (existed_custom && new_custom == existing_custom)
        {
            None
        } else {
            Some((new_custom, custom_mode))
        };

        let (existed_local, existing_local, local_mode) =
            read_existing_file_and_mode(&legacy_local_file)?;
        let strip_legacy_local = if existed_local
            && matches!(find_marker_line_span(&existing_local), Ok(Some(_)))
        {
            let cleaned_local = upsert_custom_keybinds_in_local_kdl(&existing_local, &[])?;
            if cleaned_local != existing_local {
                Some((cleaned_local, local_mode))
            } else {
                None
            }
        } else {
            None
        };

        if write_custom.is_none() && strip_legacy_local.is_none() {
            return Ok(ValidatedKeybindPlan {
                write_custom: None,
                strip_legacy_local: None,
                stage_guard: None,
                check_target: target_file,
            });
        }

        let stage = create_unique_stage_dir()?;
        let stage_root = stage.0.clone();
        copy_kdl_tree_nosymlink(&niri_dir_owned, &stage_root)?;

        let staged_custom = stage_root.join(CUSTOM_BINDS_REL_PATH);
        if let Some((ref content, _)) = write_custom {
            if let Some(parent) = staged_custom.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&staged_custom, content.as_bytes())?;
        }

        let staged_local = stage_root.join(LEGACY_LOCAL_REL_PATH);
        if let Some((ref local_content, _)) = strip_legacy_local {
            if let Some(parent) = staged_local.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&staged_local, local_content.as_bytes())?;
        }

        let staged_root_cfg = stage_root.join("config.kdl");
        let check_target = if staged_root_cfg.is_file() {
            staged_root_cfg
        } else if staged_custom.is_file() {
            staged_custom
        } else {
            staged_local
        };

        Ok(ValidatedKeybindPlan {
            write_custom,
            strip_legacy_local,
            stage_guard: Some(stage),
            check_target,
        })
    })
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    if plan.write_custom.is_none() && plan.strip_legacy_local.is_none() {
        return Ok(());
    }

    if command_in_path("niri") {
        let validation_res = tokio::time::timeout(
            NIRI_VALIDATE_TIMEOUT,
            validate_niri_config(&plan.check_target),
        )
        .await
        .map_err(|_| {
            SystemOpsError::CommandFailed("timed out running niri validate".into())
        })?;
        drop(plan.stage_guard);
        validation_res?;
    } else {
        drop(plan.stage_guard);
    }

    let final_custom = niri_dir.join(CUSTOM_BINDS_REL_PATH);
    let final_local = niri_dir.join(LEGACY_LOCAL_REL_PATH);
    let write_custom = plan.write_custom;
    let strip_legacy_local = plan.strip_legacy_local;
    tokio::task::spawn_blocking(move || -> Result<(), SystemOpsError> {
        if let Some((content, mode)) = write_custom {
            atomic_write_file(&final_custom, content.as_bytes(), mode)?;
        }
        if let Some((local_content, mode)) = strip_legacy_local {
            atomic_write_file(&final_local, local_content.as_bytes(), mode)?;
        }
        Ok(())
    })
    .await
    .map_err(|e| SystemOpsError::Io(std::io::Error::other(e.to_string())))??;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::niri::parse_niri_keybinds;

    fn unique_test_dir(prefix: &str) -> PathBuf {
        static TEST_SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("{prefix}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rfc1123_hostname_validation_accepts_valid_and_rejects_invalid() {
        assert_eq!(
            validate_rfc1123_hostname("arch-by-selandianyx").unwrap(),
            "arch-by-selandianyx"
        );
        assert_eq!(validate_rfc1123_hostname("  node01  ").unwrap(), "node01");
        assert_eq!(validate_rfc1123_hostname("A").unwrap(), "A");
        assert_eq!(
            validate_rfc1123_hostname(&"a".repeat(63)).unwrap().len(),
            63
        );

        for bad in [
            "",
            "   ",
            "-leading",
            "trailing-",
            "has space",
            "has_underscore",
            "fqdn.example",
            "bad/slash",
            "bad;semi",
            "bad\nline",
            "bad\0nul",
            &"a".repeat(64),
        ] {
            assert!(
                validate_rfc1123_hostname(bad).is_err(),
                "expected invalid hostname to fail: {bad:?}"
            );
        }

        let (prog, args) = build_set_hostname_invocation("my-arch-rig").unwrap();
        assert_eq!(prog, "hostnamectl");
        assert_eq!(args, vec!["set-hostname", "my-arch-rig"]);
        assert_eq!(
            build_set_ntp_invocation(true),
            ("timedatectl", vec!["set-ntp".to_string(), "true".to_string()])
        );
        assert_eq!(
            build_set_ntp_invocation(false),
            ("timedatectl", vec!["set-ntp".to_string(), "false".to_string()])
        );
    }

    #[test]
    fn parses_os_release_locale_conf_and_timedatectl_show_ntp_gracefully() {
        let arch = r#"
NAME="Arch Linux"
PRETTY_NAME="Arch Linux"
ID=arch
"#;
        assert_eq!(parse_os_release_pretty_name(arch), "Arch Linux");

        let cachy = "NAME='CachyOS'\nPRETTY_NAME='CachyOS Linux'\n";
        assert_eq!(parse_os_release_pretty_name(cachy), "CachyOS Linux");

        let fallback_name = "NAME=\"EndeavourOS\"\nPRETTY_NAME=\"\"\n";
        assert_eq!(parse_os_release_pretty_name(fallback_name), "EndeavourOS");
        assert_eq!(parse_os_release_pretty_name(""), "Linux");

        assert_eq!(
            parse_timedatectl_show_ntp("NTP=yes\nNTPSynchronized=yes\n"),
            (Some(true), Some(true))
        );
        assert_eq!(
            parse_timedatectl_show_ntp("NTP=no\r\nNTPSynchronized=no\r\n"),
            (Some(false), Some(false))
        );
        assert_eq!(
            parse_timedatectl_show_ntp("NTP=n/a\n"),
            (None, None)
        );
        assert_eq!(parse_timedatectl_show_ntp(""), (None, None));

        assert_eq!(parse_locale_conf("LANG=zh_CN.UTF-8\n"), "zh_CN.UTF-8");
        assert_eq!(
            parse_locale_conf("LANG=\"en_US.UTF-8\"\nLC_ALL=\"C.UTF-8\"\n"),
            "C.UTF-8"
        );
    }

    #[test]
    fn custom_keybind_chord_and_command_validation_rejects_injection() {
        for good in [
            "Mod+Shift+T",
            "Ctrl+Alt+Delete",
            "Print",
            "XF86AudioRaiseVolume",
            "Mod+Page_Up",
            "Mod+1",
        ] {
            assert_eq!(validate_custom_keybind_chord(good).unwrap(), good);
        }

        for bad in [
            "",
            "Mod + T",
            " Mod+T",
            "Mod+T\n",
            "Mod+T\0",
            "Mod+\"T\"",
            "Mod+T{quit;}",
            "Mod+T;exec",
            "Mod++T",
            "+T",
            "Mod+",
            "Mod+'T'",
            "Mod+T//comment",
        ] {
            assert!(
                validate_custom_keybind_chord(bad).is_err(),
                "expected invalid chord to be rejected: {bad:?}"
            );
        }

        assert_eq!(
            split_command_args("alacritty --title \"My Term\"").unwrap(),
            vec!["alacritty", "--title", "My Term"]
        );
        assert!(split_command_args("").is_err());
        assert!(split_command_args("alacritty \"unclosed").is_err());
    }

    #[test]
    fn custom_keybinds_kdl_round_trip_preserves_render_guard_and_cleans_up_empty() {
        let existing = r#"// Selandia Niri · Machine-Local Overrides

// BEGIN SELANDIA-RENDER-GUARD
debug {
    render-drm-device "/dev/dri/by-path/pci-0000:0a:00.0-render"
}
// END SELANDIA-RENDER-GUARD

// User custom rule outside managed block
window-rule {
    match app-id="^firefox$"
    open-maximized true
}
"#;

        let entries = vec![
            CustomKeybindEntry {
                chord: "Mod+Shift+T".into(),
                command: vec!["alacritty".into(), "--title".into(), "Dev \"Shell\"".into()],
                allow_when_locked: true,
                title: "Custom \"Dev\" Terminal".into(),
            },
            CustomKeybindEntry {
                chord: "Mod+Alt+F".into(),
                command: vec!["firefox".into()],
                allow_when_locked: false,
                title: String::new(),
            },
        ];

        let updated = upsert_custom_keybinds_in_local_kdl(existing, &entries).unwrap();
        assert!(updated.contains("// BEGIN SELANDIA-RENDER-GUARD"));
        assert!(updated.contains("// END SELANDIA-RENDER-GUARD"));
        assert!(updated.contains("match app-id=\"^firefox$\""));
        assert!(updated.contains(CUSTOM_BINDS_BEGIN_MARKER));
        assert!(updated.contains(CUSTOM_BINDS_END_MARKER));

        let parsed = parse_custom_keybinds_from_local_kdl(&updated);
        assert_eq!(parsed, entries);

        // Second upsert replaces block cleanly without duplicating markers or touching render guard
        let updated_2 = upsert_custom_keybinds_in_local_kdl(&updated, &entries[..1]).unwrap();
        assert_eq!(updated_2.matches(CUSTOM_BINDS_BEGIN_MARKER).count(), 1);
        assert_eq!(parse_custom_keybinds_from_local_kdl(&updated_2), entries[..1]);
        assert!(updated_2.contains("// BEGIN SELANDIA-RENDER-GUARD"));

        // Empty list cleanly removes marker block while keeping everything outside intact
        let cleaned = upsert_custom_keybinds_in_local_kdl(&updated_2, &[]).unwrap();
        assert!(!cleaned.contains(CUSTOM_BINDS_BEGIN_MARKER));
        assert!(!cleaned.contains(CUSTOM_BINDS_END_MARKER));
        assert!(parse_custom_keybinds_from_local_kdl(&cleaned).is_empty());
        assert_eq!(cleaned, existing);
    }

    #[tokio::test]
    async fn save_custom_keybinds_validated_isolates_custom_binds_from_render_guard_and_local() {
        let dir = unique_test_dir("selandia-custom-binds-io");
        let niri_dir = dir.join("niri");
        let conf_dir = niri_dir.join("conf");
        fs::create_dir_all(&conf_dir).unwrap();

        let root_kdl = concat!(
            "include optional=true \"conf/render-guard.kdl\"\n",
            "include optional=true \"conf/custom-binds.kdl\"\n",
            "include optional=true \"conf/local.kdl\"\n",
        );
        fs::write(niri_dir.join("config.kdl"), root_kdl).unwrap();

        let initial_guard = r#"// BEGIN SELANDIA-RENDER-GUARD
debug {
    render-drm-device "/dev/dri/by-path/pci-0000:0a:00.0-render"
}
// END SELANDIA-RENDER-GUARD
"#;
        let initial_local = r#"// Pure user manual overrides
window-rule {
    match app-id="^firefox$"
    open-maximized true
}
"#;
        fs::write(conf_dir.join("render-guard.kdl"), initial_guard).unwrap();
        fs::write(conf_dir.join("local.kdl"), initial_local).unwrap();

        let entries = vec![CustomKeybindEntry {
            chord: "Mod+Shift+Y".into(),
            command: vec!["alacritty".into(), "-e".into(), "yazi".into()],
            allow_when_locked: true,
            title: "Launch Yazi".into(),
        }];

        save_custom_keybinds_validated(&niri_dir, &entries)
            .await
            .expect("valid custom keybinds pass niri validate and atomic write");

        let loaded = load_custom_keybinds(&niri_dir);
        assert_eq!(loaded, entries);

        let custom_raw = fs::read_to_string(conf_dir.join("custom-binds.kdl")).unwrap();
        assert!(custom_raw.contains(CUSTOM_BINDS_BEGIN_MARKER));
        assert!(custom_raw.contains("Mod+Shift+Y"));
        assert_eq!(
            fs::read_to_string(conf_dir.join("render-guard.kdl")).unwrap(),
            initial_guard
        );
        assert_eq!(
            fs::read_to_string(conf_dir.join("local.kdl")).unwrap(),
            initial_local
        );

        let all_binds = parse_niri_keybinds(niri_dir.join("config.kdl")).unwrap();
        assert!(all_binds.iter().any(|b| {
            b.chord == "Mod+Shift+Y"
                && b.allow_when_locked
                && b.title.as_deref() == Some("Launch Yazi")
        }));

        // Invalid entry must fail without modifying disk
        let bad = vec![CustomKeybindEntry {
            chord: "Mod+T { bad; }".into(),
            command: vec!["alacritty".into()],
            allow_when_locked: false,
            title: String::new(),
        }];
        assert!(save_custom_keybinds_validated(&niri_dir, &bad).await.is_err());
        assert_eq!(load_custom_keybinds(&niri_dir), entries);

        // Cleaning up removes marker block from custom-binds.kdl and keeps render-guard & local intact
        save_custom_keybinds_validated(&niri_dir, &[])
            .await
            .expect("cleanup save succeeds");
        assert!(load_custom_keybinds(&niri_dir).is_empty());
        let final_custom_raw = fs::read_to_string(conf_dir.join("custom-binds.kdl")).unwrap();
        assert!(!final_custom_raw.contains(CUSTOM_BINDS_BEGIN_MARKER));
        assert!(!final_custom_raw.contains(CUSTOM_BINDS_END_MARKER));
        assert_eq!(
            fs::read_to_string(conf_dir.join("render-guard.kdl")).unwrap(),
            initial_guard
        );
        assert_eq!(
            fs::read_to_string(conf_dir.join("local.kdl")).unwrap(),
            initial_local
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn legacy_local_kdl_custom_binds_fallback_and_migration_strips_only_custom_block() {
        let dir = unique_test_dir("selandia-custom-binds-migrate");
        let niri_dir = dir.join("niri");
        let conf_dir = niri_dir.join("conf");
        fs::create_dir_all(&conf_dir).unwrap();

        let root_kdl = concat!(
            "include optional=true \"conf/render-guard.kdl\"\n",
            "include optional=true \"conf/custom-binds.kdl\"\n",
            "include optional=true \"conf/local.kdl\"\n",
        );
        fs::write(niri_dir.join("config.kdl"), root_kdl).unwrap();

        let legacy_local = r#"// Selandia Niri · Machine-Local Overrides

// BEGIN SELANDIA-RENDER-GUARD
debug {
    render-drm-device "/dev/dri/by-path/pci-0000:0a:00.0-render"
}
// END SELANDIA-RENDER-GUARD

// BEGIN SELANDIA-CUSTOM-BINDS
binds {
    Mod+Shift+Y allow-when-locked=true hotkey-overlay-title="Legacy Yazi" { spawn "alacritty" "-e" "yazi"; }
}
// END SELANDIA-CUSTOM-BINDS

window-rule {
    match app-id="^firefox$"
    open-maximized true
}
"#;
        fs::write(conf_dir.join("local.kdl"), legacy_local).unwrap();
        // Also verify fallback works when custom-binds.kdl exists as header-only template.
        fs::write(conf_dir.join("custom-binds.kdl"), CUSTOM_BINDS_FILE_HEADER).unwrap();

        let fallback_loaded = load_custom_keybinds(&niri_dir);
        assert_eq!(fallback_loaded.len(), 1);
        assert_eq!(fallback_loaded[0].chord, "Mod+Shift+Y");
        assert_eq!(fallback_loaded[0].title, "Legacy Yazi");

        let migrated_entries = vec![CustomKeybindEntry {
            chord: "Mod+Shift+U".into(),
            command: vec!["alacritty".into()],
            allow_when_locked: false,
            title: "Migrated Term".into(),
        }];
        save_custom_keybinds_validated(&niri_dir, &migrated_entries)
            .await
            .expect("migration save succeeds");

        assert_eq!(load_custom_keybinds(&niri_dir), migrated_entries);
        let custom_raw = fs::read_to_string(conf_dir.join("custom-binds.kdl")).unwrap();
        assert!(custom_raw.contains("Mod+Shift+U"));

        // Legacy SELANDIA-CUSTOM-BINDS block must be stripped from conf/local.kdl,
        // while SELANDIA-RENDER-GUARD and user window-rule stay 100% preserved.
        let local_after = fs::read_to_string(conf_dir.join("local.kdl")).unwrap();
        assert!(!local_after.contains(CUSTOM_BINDS_BEGIN_MARKER));
        assert!(!local_after.contains(CUSTOM_BINDS_END_MARKER));
        assert!(local_after.contains("// BEGIN SELANDIA-RENDER-GUARD"));
        assert!(local_after.contains("match app-id=\"^firefox$\""));

        // Deleting all custom binds when only legacy local.kdl has a block also strips it cleanly.
        fs::remove_file(conf_dir.join("custom-binds.kdl")).unwrap();
        fs::write(conf_dir.join("local.kdl"), legacy_local).unwrap();
        save_custom_keybinds_validated(&niri_dir, &[])
            .await
            .expect("empty save strips legacy block from local.kdl");
        assert!(!conf_dir.join("custom-binds.kdl").exists());
        let local_cleaned = fs::read_to_string(conf_dir.join("local.kdl")).unwrap();
        assert!(!local_cleaned.contains(CUSTOM_BINDS_BEGIN_MARKER));
        assert!(local_cleaned.contains("match app-id=\"^firefox$\""));

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn probe_system_identity_returns_populated_universal_fields() {
        let info = probe_system_identity().await;
        assert!(!info.hostname.is_empty());
        assert!(!info.os_pretty_name.is_empty());
        assert!(!info.kernel_release.is_empty());
        assert_eq!(info.arch, env::consts::ARCH);
        assert!(!info.system_locale.is_empty());
    }
}
