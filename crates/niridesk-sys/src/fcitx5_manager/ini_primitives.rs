//! Internal Validation, INI Lossless Patching & Backed-Up Atomic Write Helpers
//! (`fcitx5_manager::ini_primitives`).
//!
//! - **What this file owns**: Strict token/value validation, Fcitx5 bool/font quoting helpers,
//!   section-preserving INI key & indexed-section patchers, and symlink-refusing backup writes.
//! - **Explicitly does NOT touch**: Contains no Fcitx5 schema logic or domain-specific paths.

use std::collections::HashSet;
use std::path::Path;

use crate::system_ops::{SystemOpsError, atomic_write_file, create_config_backup_bytes};

pub(super) fn validate_fcitx5_token(val: &str, label: &str) -> Result<(), SystemOpsError> {
    if val.is_empty() || val.len() > 96 {
        return Err(SystemOpsError::Validation(format!(
            "invalid {label} '{val}': length must be 1..=96"
        )));
    }
    if !val
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-' | b'.' | b':'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid {label} '{val}': contains forbidden characters"
        )));
    }
    Ok(())
}

pub(super) fn validate_fcitx5_value(val: &str, label: &str) -> Result<(), SystemOpsError> {
    if val.len() > 160 {
        return Err(SystemOpsError::Validation(format!(
            "invalid {label}: exceeds 160 bytes"
        )));
    }
    if val.chars().any(char::is_control) || val.contains('\n') || val.contains('\r') {
        return Err(SystemOpsError::Validation(format!(
            "invalid {label}: contains forbidden control characters"
        )));
    }
    Ok(())
}

pub(super) fn parse_fcitx_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

pub(super) fn format_fcitx_bool(v: bool) -> &'static str {
    if v { "True" } else { "False" }
}

pub(super) fn unquote_fcitx_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        inner.replace("\\\"", "\"").replace("\\\\", "\\")
    } else {
        trimmed.to_string()
    }
}

pub(super) fn format_fcitx_font_value(font: &str) -> String {
    let escaped = font.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// Update (or insert) key-value pairs inside `target_section` (`""` for Fcitx5 sectionless top
/// keys) while preserving all comments, blank lines, unknown sections, and unknown keys.
pub(super) fn patch_ini_section_keys(
    raw: &str,
    target_section: &str,
    updates: &[(&str, String)],
) -> String {
    let mut lines: Vec<String> = raw.lines().map(ToOwned::to_owned).collect();
    let mut updated_keys: HashSet<&str> = HashSet::new();
    let mut current_section = String::new();
    let mut section_found = target_section.is_empty();
    let mut section_last_line: Option<usize> = None;

    for (idx, line) in lines.iter_mut().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            current_section = trimmed[1..trimmed.len() - 1].to_string();
            if current_section == target_section {
                section_found = true;
                section_last_line = Some(idx);
            }
            continue;
        }
        if current_section != target_section {
            continue;
        }
        if !trimmed.is_empty() {
            section_last_line = Some(idx);
        }
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if let Some((k_raw, _)) = trimmed.split_once('=') {
            let key = k_raw.trim();
            if let Some(&(uk, ref new_val)) = updates.iter().find(|(uk, _)| *uk == key) {
                let replacement = format!("{uk}={new_val}");
                *line = replacement;
                updated_keys.insert(uk);
            }
        }
    }

    let missing: Vec<String> = updates
        .iter()
        .filter(|(k, _)| !updated_keys.contains(*k))
        .map(|(k, v)| format!("{k}={v}"))
        .collect();

    if !missing.is_empty() {
        if target_section.is_empty() {
            // Sectionless keys MUST appear before the first `[Section]` header.
            let insert_at = lines
                .iter()
                .position(|l| {
                    let t = l.trim();
                    t.starts_with('[') && t.ends_with(']')
                })
                .unwrap_or(lines.len());
            for (offset, entry) in missing.into_iter().enumerate() {
                lines.insert(insert_at + offset, entry);
            }
        } else if section_found {
            let insert_at = section_last_line.map_or(lines.len(), |i| i + 1);
            for (offset, entry) in missing.into_iter().enumerate() {
                lines.insert(insert_at + offset, entry);
            }
        } else {
            if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(format!("[{target_section}]"));
            lines.extend(missing);
        }
    }

    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Replace the contents of a list-indexed section such as `[Hotkey/TriggerKeys]` with `0=...`,
/// `1=...` while preserving all other sections and comments verbatim.
pub(super) fn replace_ini_indexed_section(
    raw: &str,
    target_section: &str,
    values: &[String],
) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut in_target = false;
    let mut wrote_section = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let header = &trimmed[1..trimmed.len() - 1];
            if header == target_section {
                if !wrote_section {
                    out_lines.push(format!("[{target_section}]"));
                    for (idx, val) in values.iter().enumerate() {
                        out_lines.push(format!("{idx}={val}"));
                    }
                    wrote_section = true;
                }
                in_target = true;
                continue;
            }
            in_target = false;
        }
        if !in_target {
            out_lines.push(line.to_string());
        }
    }

    if !wrote_section {
        if !out_lines.is_empty() && !out_lines.last().is_some_and(|l| l.trim().is_empty()) {
            out_lines.push(String::new());
        }
        out_lines.push(format!("[{target_section}]"));
        for (idx, val) in values.iter().enumerate() {
            out_lines.push(format!("{idx}={val}"));
        }
    }

    let mut out = out_lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

pub(super) fn write_file_with_backup(
    target: &Path,
    backups_root: &Path,
    spec_id: &str,
    new_content: &str,
) -> Result<(), SystemOpsError> {
    match crate::fs_safe::read_bytes_bounded_strict(target, 512 * 1024, true) {
        Ok(old_bytes) => {
            if old_bytes != new_content.as_bytes() {
                create_config_backup_bytes(backups_root, spec_id, &old_bytes)?;
            } else {
                return Ok(());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing to overwrite symlinked or non-regular config file {}: {e}",
                target.display()
            )));
        }
        Err(e) => return Err(SystemOpsError::Io(e)),
    }
    atomic_write_file(target, new_content.as_bytes(), 0o600)?;
    Ok(())
}
