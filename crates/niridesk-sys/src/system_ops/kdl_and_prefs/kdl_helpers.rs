//! Shared quote-aware KDL escaping, comment stripping, brace counting, Bidi/control detection,
//! and token extraction helpers for `system_ops::kdl_and_prefs`.
//!
//! - **What this file owns**: Pure string-level KDL lexing helpers shared by `gestures_overview_kdl`,
//!   `input_kdl`, `desktop_kdl`, and `prefs_and_tz`.
//! - **Explicitly does NOT own**: Struct schemas, range validation, or file I/O.

use std::fmt::Write;

use crate::text_sanitize::is_bidi_or_invisible_format;

pub(super) fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

pub(super) fn strip_control_and_bidi(s: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_bytes));
    for c in s.chars() {
        if c.is_control() || is_bidi_or_invisible_format(c) {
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
            c if c.is_control() || is_bidi_or_invisible_format(c) => {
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
    count_kdl_braces_outside_quotes(&line[idx + keyword.len()..]).0 > 0
}

pub(super) fn find_kdl_token(line: &str, keyword: &str) -> Option<usize> {
    if keyword.is_empty() {
        return None;
    }
    let mut search_from = 0;
    while let Some(rel) = line[search_from..].find(keyword) {
        let idx = search_from + rel;
        let left_ok = line[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || matches!(c, '{' | ';'));
        let after_idx = idx + keyword.len();
        let right_ok = line[after_idx..]
            .chars()
            .next()
            .is_none_or(|c| c.is_whitespace() || matches!(c, '{' | ';' | '"' | '='));
        if left_ok && right_ok {
            return Some(idx);
        }
        search_from = after_idx;
    }
    None
}

fn decode_kdl_escape(chars: &mut std::str::Chars<'_>, out: &mut String) {
    let Some(esc) = chars.next() else {
        // Preserve dangling trailing backslash inside a quoted string.
        out.push('\\');
        return;
    };
    match esc {
        'n' => out.push('\n'),
        'r' => out.push('\r'),
        't' => out.push('\t'),
        '\\' => out.push('\\'),
        '"' => out.push('"'),
        'u' => {
            let mut lookahead = chars.clone();
            if lookahead.next() != Some('{') {
                out.push('\\');
                out.push('u');
                return;
            }
            let mut hex = String::with_capacity(6);
            let mut closed = false;
            for c in lookahead.by_ref() {
                if c == '}' {
                    closed = true;
                    break;
                }
                if hex.len() >= 6 || !c.is_ascii_hexdigit() {
                    break;
                }
                hex.push(c);
            }
            if closed
                && !hex.is_empty()
                && let Some(decoded) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
            {
                *chars = lookahead;
                out.push(decoded);
            } else {
                // Invalid or unclosed `\u{...}`: leave `chars` untouched so following chars
                // (including quotes or delimiters) are never swallowed.
                out.push('\\');
                out.push('u');
            }
        }
        other => out.push(other),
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
            decode_kdl_escape(&mut chars, &mut out);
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
            let mut closed = false;
            while let Some(inner) = chars.next() {
                if inner == '\\' {
                    decode_kdl_escape(&mut chars, &mut cur);
                } else if inner == '"' {
                    closed = true;
                    break;
                } else {
                    cur.push(inner);
                }
            }
            if closed {
                out.push(cur);
            }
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
