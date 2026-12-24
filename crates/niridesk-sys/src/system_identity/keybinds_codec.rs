//! Studio-managed custom Niri keybind codec and validation helpers.
//!
//! Responsibility:
//! - Define [`CustomKeybindEntry`] and marker delimiters for `conf/custom-binds.kdl`
//!   (plus legacy fallback reads from `conf/local.kdl`).
//! - Strictly validate keybind chords and shell-like argv command strings to block KDL injection.
//! - Parse, render, upsert, and cleanly remove only the managed marker block while keeping
//!   every line outside the markers untouched.
//!
//! Does NOT touch: Staging, `niri validate`, atomic disk writes, or system identity D-Bus calls.
//! Fault-isolation boundary: Malformed or duplicated marker blocks fail loudly with
//! [`SystemOpsError::Validation`] rather than corrupting user manual overrides in `conf/local.kdl`.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::system_ops::SystemOpsError;

/// Beginning delimiter for Studio-managed custom Niri keybinds inside `conf/custom-binds.kdl`
/// (and legacy `conf/local.kdl` blocks prior to migration).
pub const CUSTOM_BINDS_BEGIN_MARKER: &str = "// BEGIN NIRIDESK-CUSTOM-BINDS";
/// Ending delimiter for Studio-managed custom Niri keybinds inside `conf/custom-binds.kdl`
/// (and legacy `conf/local.kdl` blocks prior to migration).
pub const CUSTOM_BINDS_END_MARKER: &str = "// END NIRIDESK-CUSTOM-BINDS";

pub(super) const CUSTOM_BINDS_REL_PATH: &str = "conf/custom-binds.kdl";
pub(super) const LEGACY_LOCAL_REL_PATH: &str = "conf/local.kdl";
pub(super) const CUSTOM_BINDS_FILE_HEADER: &str = "\
// NiriDesk · Studio-Managed Custom Keybinds\n\
// Responsibility: Exclusively stores custom keybinds created, validated (`niri validate`), and\n\
//   persisted by NiriDesk Studio (`crates/niridesk-sys/src/system_identity.rs`).\n\
// Does NOT touch: Core modular keybinds (`conf/binds/*.kdl`), GPU render guard\n\
//   (`conf/render-guard.kdl`), or user manual overrides (`conf/local.kdl`).\n\
// Fault-isolation boundary: Safe to delete, clear, or reset independently without affecting\n\
//   GPU render-guard rules, user overrides, or built-in desktop shortcuts.\n";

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

pub(super) fn find_marker_line_span(raw: &str) -> Result<Option<(usize, usize)>, SystemOpsError> {
    let mut begin_byte: Option<usize> = None;
    let mut end_byte: Option<usize> = None;
    let mut offset = 0_usize;

    for segment in raw.split_inclusive('\n') {
        let line_no_nl = segment.trim_end_matches(&['\r', '\n'][..]).trim();
        if line_no_nl == CUSTOM_BINDS_BEGIN_MARKER {
            if begin_byte.is_some() {
                return Err(SystemOpsError::Validation(
                    "duplicate BEGIN NIRIDESK-CUSTOM-BINDS markers in custom keybinds KDL".into(),
                ));
            }
            begin_byte = Some(offset);
        } else if line_no_nl == CUSTOM_BINDS_END_MARKER {
            if begin_byte.is_none() || end_byte.is_some() {
                return Err(SystemOpsError::Validation(
                    "unmatched END NIRIDESK-CUSTOM-BINDS marker in custom keybinds KDL".into(),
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
            "unclosed BEGIN NIRIDESK-CUSTOM-BINDS marker in custom keybinds KDL".into(),
        )),
        (None, Some(_)) => Err(SystemOpsError::Validation(
            "unmatched END NIRIDESK-CUSTOM-BINDS marker in custom keybinds KDL".into(),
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
/// `// BEGIN NIRIDESK-CUSTOM-BINDS` .. `// END NIRIDESK-CUSTOM-BINDS` block in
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

/// Upsert or remove the `// BEGIN NIRIDESK-CUSTOM-BINDS` .. `// END NIRIDESK-CUSTOM-BINDS` block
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
/// `NIRIDESK-CUSTOM-BINDS` block from `niri_dir/conf/local.kdl`.
pub fn load_custom_keybinds(niri_dir: &Path) -> Vec<CustomKeybindEntry> {
    const MAX_CUSTOM_BINDS_BYTES: usize = 512 * 1024;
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
