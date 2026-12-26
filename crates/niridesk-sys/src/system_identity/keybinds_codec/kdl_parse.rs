//! Marker-bounded KDL parser for Studio-managed custom Niri keybinds.
//!
//! Responsibility:
//! - Locate the exact byte span of `// BEGIN NIRIDESK-CUSTOM-BINDS` ..
//!   `// END NIRIDESK-CUSTOM-BINDS`, rejecting duplicated or unmatched markers.
//! - Parse `binds { ... }` entries strictly from within that span using `kdl_lex` helpers.
//! - Guard against comment spoofing (`// binds {`), property spoofing inside string literals,
//!   `spawn-sh` confusion, unclosed quotes, and unbounded entry/argument counts.
//!
//! Does NOT touch: KDL rendering, disk I/O, or user rules outside the marker block.
//! Fault-isolation boundary: Unparseable fragments inside the managed block are skipped or yield
//! an empty result without panicking or affecting sibling configuration outside the markers.

use crate::system_ops::SystemOpsError;

use super::kdl_lex::{
    find_matching_brace, parse_kdl_string_at, raw_string_prefix, skip_kdl_comment_at,
    skip_kdl_string_at,
};
use super::validate::{
    is_forbidden_arg_char, sanitize_overlay_title, validate_custom_keybind_chord,
};
use super::{
    CUSTOM_BINDS_BEGIN_MARKER, CUSTOM_BINDS_END_MARKER, CustomKeybindEntry, MAX_COMMAND_ARGS,
    MAX_COMMAND_ARG_BYTES, MAX_CUSTOM_BINDS_BYTES, MAX_CUSTOM_BIND_ENTRIES,
};

/// Return the byte span `[begin, end)` covering the marker lines inside `raw`.
pub(in crate::system_identity) fn find_marker_line_span(
    raw: &str,
) -> Result<Option<(usize, usize)>, SystemOpsError> {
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

fn find_binds_block_open(section: &str) -> Option<usize> {
    let mut i = 0_usize;
    while i < section.len() {
        if let Some(next_i) =
            skip_kdl_comment_at(section, i).or_else(|| skip_kdl_string_at(section, i))
        {
            i = next_i;
            continue;
        }
        let rest = section.get(i..)?;
        let ch = rest.chars().next()?;
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }
        if let Some(after) = rest.strip_prefix("binds") {
            let mut scan = i + "binds".len();
            // Reuse the bounded, non-recursive comment skipper so inline `binds/* ... */{`
            // (including nested block comments) and `binds// ...\n{` are accepted.
            let comment_end = skip_kdl_comment_at(section, scan);
            let next_ok = comment_end.is_some()
                || after
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace() || c == '{');
            if next_ok {
                if let Some(next_s) = comment_end {
                    scan = next_s;
                }
                while scan < section.len() {
                    if let Some(next_s) = skip_kdl_comment_at(section, scan) {
                        scan = next_s;
                        continue;
                    }
                    let c = section.get(scan..)?.chars().next()?;
                    if c.is_whitespace() {
                        scan += c.len_utf8();
                        continue;
                    }
                    return (c == '{').then_some(scan);
                }
                return None;
            }
        }
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '#' | '/'))
            .unwrap_or(rest.len());
        i += end.max(ch.len_utf8());
    }
    None
}

/// Token-scan entry header properties outside KDL strings so quoted text such as
/// `hotkey-overlay-title="allow-when-locked=true"` cannot spoof properties.
fn parse_entry_header_props(props: &str) -> (bool, String) {
    let mut allow_when_locked = false;
    let mut title = String::new();
    let mut i = 0_usize;

    while i < props.len() {
        if let Some(next_i) = skip_kdl_comment_at(props, i) {
            i = next_i;
            continue;
        }
        let Some(rest) = props.get(i..) else {
            break;
        };
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }
        if let Some(next_i) = skip_kdl_string_at(props, i) {
            i = next_i;
            continue;
        }
        if let Some(after_key) = rest.strip_prefix("hotkey-overlay-title=") {
            let val_trimmed = after_key.trim_start();
            let consumed_ws = after_key.len() - val_trimmed.len();
            let val_start = i + "hotkey-overlay-title=".len() + consumed_ws;
            if let Some(after_null) = val_trimmed.strip_prefix("null")
                && after_null.chars().next().is_none_or(char::is_whitespace)
            {
                title.clear();
                i = val_start + "null".len();
                continue;
            }
            if let Some((val, consumed)) = parse_kdl_string_at(val_trimmed) {
                title = sanitize_overlay_title(&val);
                i = val_start + consumed;
                continue;
            }
        }
        let tok_end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '#' | '/'))
            .unwrap_or(rest.len());
        let token = &rest[..tok_end];
        match token {
            "allow-when-locked=true" => allow_when_locked = true,
            "allow-when-locked=false" => allow_when_locked = false,
            _ => {}
        }
        i += tok_end.max(ch.len_utf8());
    }

    (allow_when_locked, title)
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
        if let Some(next_i) = skip_kdl_comment_at(s, 0) {
            s = s.get(next_i..).unwrap_or("").trim_start();
            continue;
        }
        if let Some(rest) = s.strip_prefix(';') {
            let mut tail = rest.trim_start();
            while let Some(next_i) = skip_kdl_comment_at(tail, 0) {
                tail = tail.get(next_i..).unwrap_or("").trim_start();
            }
            if !tail.is_empty() {
                return Vec::new();
            }
            break;
        }
        if args.len() >= MAX_COMMAND_ARGS {
            return Vec::new();
        }
        if s.starts_with('"') || raw_string_prefix(s.as_bytes(), 0).is_some() {
            let Some((val, consumed)) = parse_kdl_string_at(s) else {
                return Vec::new();
            };
            if val.len() > MAX_COMMAND_ARG_BYTES || val.chars().any(is_forbidden_arg_char) {
                return Vec::new();
            }
            args.push(val);
            s = s.get(consumed..).unwrap_or("").trim_start();
        } else {
            let end = s
                .find(|c: char| c.is_whitespace() || c == ';')
                .unwrap_or(s.len());
            if end == 0 {
                break;
            }
            let val = &s[..end];
            if val.len() > MAX_COMMAND_ARG_BYTES || val.chars().any(is_forbidden_arg_char) {
                return Vec::new();
            }
            args.push(val.to_string());
            s = s.get(end..).unwrap_or("").trim_start();
        }
    }
    if args.first().is_none_or(|a| a.trim().is_empty()) {
        return Vec::new();
    }
    args
}

/// Parse Studio-managed custom keybind entries exclusively from the
/// `// BEGIN NIRIDESK-CUSTOM-BINDS` .. `// END NIRIDESK-CUSTOM-BINDS` block in
/// `conf/custom-binds.kdl` (or legacy `conf/local.kdl`).
pub fn parse_custom_keybinds_from_local_kdl(raw: &str) -> Vec<CustomKeybindEntry> {
    if raw.len() > MAX_CUSTOM_BINDS_BYTES {
        return Vec::new();
    }
    let Ok(Some((begin_idx, end_idx))) = find_marker_line_span(raw) else {
        return Vec::new();
    };
    let section = &raw[begin_idx..end_idx];

    let Some(open_idx) = find_binds_block_open(section) else {
        return Vec::new();
    };
    let Some(close_idx) = find_matching_brace(section, open_idx) else {
        return Vec::new();
    };

    let block = &section[open_idx + 1..close_idx];
    let mut pos = 0_usize;
    let mut out = Vec::new();

    while pos < block.len() && out.len() < MAX_CUSTOM_BIND_ENTRIES {
        if let Some(next_pos) = skip_kdl_comment_at(block, pos) {
            pos = next_pos;
            continue;
        }
        let Some(ch) = block.get(pos..).and_then(|t| t.chars().next()) else {
            break;
        };
        if ch.is_whitespace() || ch == ';' {
            pos += ch.len_utf8();
            continue;
        }

        let entry_start = pos;
        let mut scan = pos;
        let mut open_brace = None;
        while scan < block.len() {
            if let Some(next_scan) =
                skip_kdl_comment_at(block, scan).or_else(|| skip_kdl_string_at(block, scan))
            {
                scan = next_scan;
                continue;
            }
            let Some(sc) = block.get(scan..).and_then(|t| t.chars().next()) else {
                break;
            };
            if sc == '{' {
                open_brace = Some(scan);
                break;
            }
            scan += sc.len_utf8();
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
            let rest = header.get(chord.len()..).unwrap_or("").trim();
            let (allow_when_locked, title) = parse_entry_header_props(rest);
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
