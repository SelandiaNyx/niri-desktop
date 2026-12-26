//! Lossless `/etc/hosts` Custom Entries Manager (`net_advanced::hosts`).
//!
//! - **What this file owns**: Parsing, IPv4/IPv6 + RFC-1123 hostname validation, isolated
//!   `# BEGIN NIRIDESK HOSTS` .. `# END NIRIDESK HOSTS` block patching, read-only probing,
//!   and staged Polkit `install -Dm0644` application with pre-write backup.
//! - **Fault-isolation boundary**: Never touches external distro/localhost/manual `/etc/hosts`
//!   lines; refuses writes if markers are duplicate, unmatched, or unclosed.

use std::collections::HashSet;
use std::net::IpAddr;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::db::state_root_dir;
use crate::system_ops::{
    SystemOpsError, create_config_backup_bytes, ensure_command_available, run_pkexec_args,
    validate_staged_polkit_file, write_staged_polkit_file,
};

use super::{ETC_HOSTS_PATH, HOSTS_BEGIN_MARKER, HOSTS_END_MARKER};

/// A single Studio-managed `/etc/hosts` custom entry inside `# BEGIN NIRIDESK HOSTS`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomHostEntry {
    pub ip: String,
    pub hostnames: Vec<String>,
    pub comment: Option<String>,
}

/// Snapshot of `/etc/hosts` custom entries plus count of preserved system/manual entries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostsEntriesSnapshot {
    pub custom_entries: Vec<CustomHostEntry>,
    pub system_entries_count: usize,
    pub hosts_file_exists: bool,
}

/// Validate an IPv4 or IPv6 address for `/etc/hosts` (no zone IDs, whitespace, or masks).
pub fn validate_hosts_ip(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SystemOpsError::Validation(
            "IP address must not be empty".into(),
        ));
    }
    let parsed: IpAddr = trimmed.parse().map_err(|_| {
        SystemOpsError::Validation(format!("invalid IPv4/IPv6 address: {trimmed:?}"))
    })?;
    Ok(parsed.to_string())
}

/// Validate a single-label or multi-label RFC-1123 hostname (`1..=253` chars, each label `1..=63`
/// chars `[a-zA-Z0-9-]`, no leading/trailing `-` or empty labels).
pub fn validate_hosts_hostname(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err(SystemOpsError::Validation(format!(
            "hostname '{trimmed}' must be between 1 and 253 characters"
        )));
    }
    if trimmed.starts_with('.') || trimmed.ends_with('.') {
        return Err(SystemOpsError::Validation(format!(
            "hostname '{trimmed}' must not start or end with '.'"
        )));
    }
    for label in trimmed.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(SystemOpsError::Validation(format!(
                "invalid label '{label}' in hostname '{trimmed}'"
            )));
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(SystemOpsError::Validation(format!(
                "hostname label '{label}' must not start or end with '-'"
            )));
        }
        if !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(SystemOpsError::Validation(format!(
                "hostname '{trimmed}' may only contain ASCII letters, digits, '-', and '.'"
            )));
        }
    }
    Ok(trimmed.to_string())
}

/// Parse whitespace-separated hostnames from a UI entry box into validated deduplicated hostnames.
pub fn parse_hostnames_input(raw: &str) -> Result<Vec<String>, SystemOpsError> {
    if raw.chars().any(|c| matches!(c, '\0' | '\n' | '\r' | '#')) {
        return Err(SystemOpsError::Validation(
            "hostnames field contains forbidden newline or '#' characters".into(),
        ));
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for tok in raw.split_whitespace() {
        let valid = validate_hosts_hostname(tok)?;
        if seen.insert(valid.to_ascii_lowercase()) {
            out.push(valid);
        }
    }
    if out.is_empty() {
        return Err(SystemOpsError::Validation(
            "at least one RFC-1123 hostname is required".into(),
        ));
    }
    Ok(out)
}

/// Validate and normalize a [`CustomHostEntry`].
pub fn validate_custom_host_entry(
    entry: &CustomHostEntry,
) -> Result<CustomHostEntry, SystemOpsError> {
    let ip = validate_hosts_ip(&entry.ip)?;
    if entry.hostnames.is_empty() || entry.hostnames.len() > 16 {
        return Err(SystemOpsError::Validation(
            "custom host entry must specify between 1 and 16 hostnames".into(),
        ));
    }
    let mut clean_hosts = Vec::with_capacity(entry.hostnames.len());
    let mut seen = HashSet::new();
    for h in &entry.hostnames {
        let valid = validate_hosts_hostname(h)?;
        if seen.insert(valid.to_ascii_lowercase()) {
            clean_hosts.push(valid);
        }
    }

    let comment = match entry.comment.as_deref() {
        Some(raw_c) => {
            if raw_c
                .chars()
                .any(|c| c.is_control() || super::is_bidi_format_char(c))
            {
                return Err(SystemOpsError::Validation(
                    "host entry comment must not contain control or bidi characters".into(),
                ));
            }
            let trimmed = raw_c.trim().trim_start_matches('#').trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.len() > 120 {
                return Err(SystemOpsError::Validation(
                    "host entry comment must be at most 120 characters".into(),
                ));
            } else {
                Some(trimmed.to_string())
            }
        }
        None => None,
    };

    Ok(CustomHostEntry {
        ip,
        hostnames: clean_hosts,
        comment,
    })
}

fn find_hosts_marker_span(raw: &str) -> Result<Option<(usize, usize)>, SystemOpsError> {
    let mut begin_byte: Option<usize> = None;
    let mut end_byte: Option<usize> = None;
    let mut offset = 0_usize;

    for segment in raw.split_inclusive('\n') {
        let line_trimmed = segment.trim_end_matches(['\r', '\n']).trim();
        if line_trimmed == HOSTS_BEGIN_MARKER {
            if begin_byte.is_some() {
                return Err(SystemOpsError::Validation(
                    "duplicate BEGIN NIRIDESK HOSTS markers found in hosts file".into(),
                ));
            }
            begin_byte = Some(offset);
        } else if line_trimmed == HOSTS_END_MARKER {
            if begin_byte.is_none() || end_byte.is_some() {
                return Err(SystemOpsError::Validation(
                    "unmatched END NIRIDESK HOSTS marker found in hosts file".into(),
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
            "unclosed BEGIN NIRIDESK HOSTS marker found in hosts file".into(),
        )),
        (None, Some(_)) => Err(SystemOpsError::Validation(
            "unmatched END NIRIDESK HOSTS marker found in hosts file".into(),
        )),
    }
}

/// Parse Studio-managed entries strictly from `# BEGIN NIRIDESK HOSTS` .. `# END NIRIDESK HOSTS`.
pub fn parse_niridesk_hosts_block(raw: &str) -> Result<Vec<CustomHostEntry>, SystemOpsError> {
    let Some((begin_idx, end_idx)) = find_hosts_marker_span(raw)? else {
        return Ok(Vec::new());
    };
    let section = &raw[begin_idx..end_idx];
    let mut entries = Vec::new();

    for raw_line in section.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty()
            || trimmed == HOSTS_BEGIN_MARKER
            || trimmed == HOSTS_END_MARKER
            || trimmed.starts_with('#')
        {
            continue;
        }
        let (body, comment) = match raw_line.split_once('#') {
            Some((b, c)) => {
                let c_trim = c.trim();
                (
                    b.trim(),
                    if c_trim.is_empty() {
                        None
                    } else {
                        Some(c_trim.to_string())
                    },
                )
            }
            None => (trimmed, None),
        };
        if body.is_empty() {
            continue;
        }
        let mut parts = body.split_whitespace();
        let Some(ip_raw) = parts.next() else {
            continue;
        };
        let Ok(ip) = validate_hosts_ip(ip_raw) else {
            continue;
        };
        let hostnames: Vec<String> = parts
            .filter_map(|h| validate_hosts_hostname(h).ok())
            .collect();
        if hostnames.is_empty() {
            continue;
        }
        entries.push(CustomHostEntry {
            ip,
            hostnames,
            comment,
        });
    }

    Ok(entries)
}

/// Count non-comment active host lines outside `# BEGIN NIRIDESK HOSTS` .. `# END NIRIDESK HOSTS`.
pub fn count_external_hosts_entries(raw: &str) -> usize {
    let span = find_hosts_marker_span(raw).ok().flatten();
    let mut count = 0_usize;
    let mut offset = 0_usize;
    for segment in raw.split_inclusive('\n') {
        let line_start = offset;
        offset += segment.len();
        if let Some((b, e)) = span
            && line_start >= b
            && line_start < e
        {
            continue;
        }
        let active = segment.split('#').next().unwrap_or("").trim();
        if !active.is_empty() {
            count += 1;
        }
    }
    count
}

fn render_niridesk_hosts_block(entries: &[CustomHostEntry]) -> String {
    let mut out = String::new();
    out.push_str(HOSTS_BEGIN_MARKER);
    out.push('\n');
    out.push_str("# Managed by NiriDesk Studio · Custom Hosts Entries\n");
    for entry in entries {
        out.push_str(&entry.ip);
        for host in &entry.hostnames {
            out.push(' ');
            out.push_str(host);
        }
        if let Some(ref c) = entry.comment {
            out.push_str(" # ");
            out.push_str(c);
        }
        out.push('\n');
    }
    out.push_str(HOSTS_END_MARKER);
    out.push('\n');
    out
}

/// Losslessly update or remove ONLY `# BEGIN NIRIDESK HOSTS` .. `# END NIRIDESK HOSTS` inside
/// `/etc/hosts` contents, preserving every external distro/localhost/user byte intact.
pub fn patch_etc_hosts_block(
    existing: &str,
    entries: &[CustomHostEntry],
) -> Result<String, SystemOpsError> {
    let mut validated = Vec::with_capacity(entries.len());
    for entry in entries {
        validated.push(validate_custom_host_entry(entry)?);
    }

    let span = find_hosts_marker_span(existing)?;
    if validated.is_empty() {
        let Some((begin_idx, end_idx)) = span else {
            return Ok(existing.to_string());
        };
        let mut prefix = existing[..begin_idx].to_string();
        let mut suffix = existing[end_idx..].to_string();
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

    let rendered = render_niridesk_hosts_block(&validated);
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

/// Probe custom `/etc/hosts` entries from an explicit path (testable without `/etc` access).
pub fn probe_etc_hosts_entries_at(path: &Path) -> Result<HostsEntriesSnapshot, SystemOpsError> {
    let raw = match crate::fs_safe::read_string_bounded_strict(path, 2 * 1024 * 1024, false) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HostsEntriesSnapshot {
                custom_entries: Vec::new(),
                system_entries_count: 0,
                hosts_file_exists: false,
            });
        }
        Err(e) => return Err(SystemOpsError::Io(e)),
    };
    let custom_entries = parse_niridesk_hosts_block(&raw)?;
    let system_entries_count = count_external_hosts_entries(&raw);
    Ok(HostsEntriesSnapshot {
        custom_entries,
        system_entries_count,
        hosts_file_exists: true,
    })
}

/// Probe custom entries and preserved external entry counts from `/etc/hosts`.
pub fn probe_etc_hosts_entries() -> Result<HostsEntriesSnapshot, SystemOpsError> {
    probe_etc_hosts_entries_at(Path::new(ETC_HOSTS_PATH))
}

/// Build validated `pkexec` argv (`install -Dm0644 <staged_path> /etc/hosts`, no shell).
pub fn build_hosts_polkit_args(staged_path: &Path) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "install".to_string(),
        "-Dm0644".to_string(),
        staged_path.to_string_lossy().into_owned(),
        ETC_HOSTS_PATH.to_string(),
    ])
}

/// Validate `entries`, back up `/etc/hosts` to `$XDG_STATE_HOME/niridesk/config-backups/etc.hosts/`,
/// and atomically update ONLY the `# BEGIN NIRIDESK HOSTS` .. `# END NIRIDESK HOSTS` block via Polkit.
pub async fn apply_etc_hosts_entries_via_polkit(
    entries: &[CustomHostEntry],
) -> Result<(), SystemOpsError> {
    let mut validated = Vec::with_capacity(entries.len());
    for e in entries {
        validated.push(validate_custom_host_entry(e)?);
    }
    if !ensure_command_available("install") {
        return Err(SystemOpsError::CommandFailed(
            "install command is unavailable".into(),
        ));
    }
    if !ensure_command_available("pkexec") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec is unavailable for privileged /etc/hosts updates".into(),
        ));
    }

    let hosts_path = Path::new(ETC_HOSTS_PATH);
    let existing =
        match crate::fs_safe::read_string_bounded_strict(hosts_path, 2 * 1024 * 1024, false) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(SystemOpsError::Io(e)),
    };

    let patched = patch_etc_hosts_block(&existing, &validated)?;
    if !existing.is_empty() {
        let backups_root = state_root_dir().join("config-backups");
        let _ = create_config_backup_bytes(&backups_root, "etc.hosts", existing.as_bytes())?;
    }

    let staged = write_staged_polkit_file(patched.as_bytes())?;
    let args = build_hosts_polkit_args(&staged.file_path)?;
    run_pkexec_args(&args).await
}
