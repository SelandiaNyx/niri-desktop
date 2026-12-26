//! KDL rendering, marker-preserving upsert/removal, and bounded `fs_safe` loading for
//! Studio-managed custom Niri keybinds.
//!
//! Responsibility:
//! - Escape string literals defensively for KDL double-quoted strings (`\`, `"`, `\n`, `\r`, `\t`).
//! - Render validated [`CustomKeybindEntry`] slices inside the managed marker block with
//!   sanitized `hotkey-overlay-title` values.
//! - Upsert or cleanly remove only the managed block while preserving every byte outside the
//!   marker delimiters verbatim, enforcing bounded buffer and entry caps.
//! - Load `conf/custom-binds.kdl` with legacy `conf/local.kdl` fallback via
//!   `crate::fs_safe::read_string_bounded_strict`.
//!
//! Does NOT touch: `niri validate`, staging directories, or atomic writes (owned by `keybinds_save`).
//! Fault-isolation boundary: Any invalid entry, duplicate chord, oversized buffer, or malformed
//! marker fails loudly without altering the caller's existing buffer.

use std::collections::HashSet;
use std::path::Path;

use crate::system_ops::SystemOpsError;

use super::kdl_parse::{find_marker_line_span, parse_custom_keybinds_from_local_kdl};
use super::validate::{is_bidi_format_char, sanitize_overlay_title, validate_custom_entry};
use super::{
    CUSTOM_BINDS_BEGIN_MARKER, CUSTOM_BINDS_END_MARKER, CUSTOM_BINDS_REL_PATH, CustomKeybindEntry,
    LEGACY_LOCAL_REL_PATH, MAX_CUSTOM_BINDS_BYTES, MAX_CUSTOM_BIND_ENTRIES,
};

fn escape_kdl_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() || is_bidi_format_char(c) => {}
            other => out.push(other),
        }
    }
    out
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
        let clean_title = sanitize_overlay_title(&entry.title);
        if !clean_title.is_empty() {
            out.push_str(" hotkey-overlay-title=\"");
            out.push_str(&escape_kdl_str(&clean_title));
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

/// Upsert or remove the `// BEGIN NIRIDESK-CUSTOM-BINDS` .. `// END NIRIDESK-CUSTOM-BINDS` block
/// inside a KDL text buffer (`conf/custom-binds.kdl` or legacy `conf/local.kdl`), strictly
/// preserving every line outside those markers.
pub fn upsert_custom_keybinds_in_local_kdl(
    existing: &str,
    entries: &[CustomKeybindEntry],
) -> Result<String, SystemOpsError> {
    if existing.len() > MAX_CUSTOM_BINDS_BYTES {
        return Err(SystemOpsError::Validation(format!(
            "custom keybinds KDL buffer exceeds maximum size of {MAX_CUSTOM_BINDS_BYTES} bytes"
        )));
    }
    if entries.len() > MAX_CUSTOM_BIND_ENTRIES {
        return Err(SystemOpsError::Validation(format!(
            "custom keybind entry count exceeds maximum of {MAX_CUSTOM_BIND_ENTRIES}"
        )));
    }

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
/// `NIRIDESK-CUSTOM-BINDS` block from `niri_dir/conf/local.kdl`.
pub fn load_custom_keybinds(niri_dir: &Path) -> Vec<CustomKeybindEntry> {
    let custom_binds_kdl = niri_dir.join(CUSTOM_BINDS_REL_PATH);
    if let Ok(raw) =
        crate::fs_safe::read_string_bounded_strict(&custom_binds_kdl, MAX_CUSTOM_BINDS_BYTES, false)
    {
        let parsed = parse_custom_keybinds_from_local_kdl(&raw);
        if !parsed.is_empty() {
            return parsed;
        }
    }

    let legacy_local_kdl = niri_dir.join(LEGACY_LOCAL_REL_PATH);
    let Ok(raw) =
        crate::fs_safe::read_string_bounded_strict(&legacy_local_kdl, MAX_CUSTOM_BINDS_BYTES, false)
    else {
        return Vec::new();
    };
    parse_custom_keybinds_from_local_kdl(&raw)
}
