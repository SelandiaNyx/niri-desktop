//! Shared quote-aware KDL escaping, comment stripping, brace counting, Bidi/control detection,
//! and token extraction helpers for `system_ops::kdl_and_prefs`.
//!
//! - **What this file owns**: Pure string-level KDL lexing helpers shared by `gestures_overview_kdl`,
//!   `input_kdl`, `desktop_kdl`, and `prefs_and_tz`.
//! - **Explicitly does NOT own**: Struct schemas, range validation, or file I/O.

use std::fmt::Write;

/// Canonical 17-character Bidi / invisible format character predicate.
pub(super) fn is_bidi_or_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

pub(super) fn has_control_or_bidi(s: &str) -> bool {
    s.chars().any(|c| c.is_control() || is_bidi_or_format_char(c))
}

pub(super) fn strip_control_and_bidi(s: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_bytes));
    for c in s.chars() {
        if c.is_control() || is_bidi_or_format_char(c) {
            continue;
        }
        if out.len().saturating_add(c.len_utf8()) > max_bytes {
            break;
        }
        out.push(c);
    }
    out
}

pub(super) fn escape_kdl_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() || is_bidi_or_format_char(c) => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            _ => out.push(ch),
        }
    }
    out
}

pub(super) fn is_valid_kdl_hex_color(s: &str) -> bool {
    let Some(hex) = s.strip_prefix('#') else {
        return false;
    };
    (hex.len() == 6 || hex.len() == 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn strip_kdl_line_comment(raw: &str) -> &str {
    let mut in_quotes = false;
    let mut escaped = false;
    let bytes = raw.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        let b = bytes[idx];
        if in_quotes {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
        } else if b == b'"' {
            in_quotes = true;
        } else if b == b'/' && idx + 1 < bytes.len() && bytes[idx + 1] == b'/' {
            return raw[..idx].trim();
        }
        idx += 1;
    }
    raw.trim()
}

pub(super) fn count_kdl_braces_outside_quotes(line: &str) -> (usize, usize) {
    let mut in_quotes = false;
    let mut escaped = false;
    let mut opens = 0_usize;
    let mut closes = 0_usize;
    for b in line.bytes() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
        } else {
            match b {
                b'"' => in_quotes = true,
                b'{' => opens += 1,
                b'}' => closes += 1,
                _ => {}
            }
        }
    }
    (opens, closes)
}

pub(super) fn kdl_line_opens_block(line: &str, keyword: &str) -> bool {
    let Some(idx) = find_kdl_token(line, keyword) else {
        return false;
    };
    line[idx + keyword.len()..].contains('{')
}

pub(super) fn find_kdl_token(line: &str, keyword: &str) -> Option<usize> {
    if keyword.is_empty() {
        return None;
    }
    let bytes = line.as_bytes();
    let mut search_from = 0;
    while let Some(rel) = line[search_from..].find(keyword) {
        let idx = search_from + rel;
        let left_ok = idx == 0
            || bytes[idx - 1].is_ascii_whitespace()
            || matches!(bytes[idx - 1], b'{' | b';');
        let after_idx = idx + keyword.len();
        let right_ok = after_idx >= bytes.len()
            || bytes[after_idx].is_ascii_whitespace()
            || matches!(bytes[after_idx], b'{' | b';' | b'"' | b'=');
        if left_ok && right_ok {
            return Some(idx);
        }
        search_from = idx + keyword.len();
    }
    None
}

fn decode_kdl_escape(chars: &mut std::str::Chars<'_>) -> Option<char> {
    let esc = chars.next()?;
    match esc {
        'n' => Some('\n'),
        'r' => Some('\r'),
        't' => Some('\t'),
        '\\' => Some('\\'),
        '"' => Some('"'),
        'u' => {
            if chars.next()? != '{' {
                return None;
            }
            let mut hex = String::with_capacity(6);
            let mut closed = false;
            for c in chars.by_ref() {
                if c == '}' {
                    closed = true;
                    break;
                }
                if hex.len() >= 6 || !c.is_ascii_hexdigit() {
                    return None;
                }
                hex.push(c);
            }
            if !closed || hex.is_empty() {
                return None;
            }
            u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
        }
        other => Some(other),
    }
}

pub(super) fn extract_kdl_quoted_after(line: &str, keyword: &str) -> Option<String> {
    let idx = find_kdl_token(line, keyword)?;
    let mut rest = line[idx + keyword.len()..].trim_start();
    if let Some(after_eq) = rest.strip_prefix('=') {
        rest = after_eq.trim_start();
    }
    let body = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(decoded) = decode_kdl_escape(&mut chars) {
                out.push(decoded);
            }
        } else if c == '"' {
            return Some(out);
        } else {
            out.push(c);
        }
    }
    None
}

pub(super) fn extract_all_kdl_quoted(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '"' {
            let mut cur = String::new();
            while let Some(inner) = chars.next() {
                if inner == '\\' {
                    if let Some(decoded) = decode_kdl_escape(&mut chars) {
                        cur.push(decoded);
                    }
                } else if inner == '"' {
                    break;
                } else {
                    cur.push(inner);
                }
            }
            out.push(cur);
        }
    }
    out
}

pub(super) fn extract_kdl_number_after<T: std::str::FromStr>(line: &str, keyword: &str) -> Option<T> {
    let idx = find_kdl_token(line, keyword)?;
    let after = &line[idx + keyword.len()..];
    if !after.starts_with(char::is_whitespace) {
        return None;
    }
    let tok = after
        .split_whitespace()
        .next()?
        .trim_end_matches([';', '}']);
    tok.parse::<T>().ok()
}
