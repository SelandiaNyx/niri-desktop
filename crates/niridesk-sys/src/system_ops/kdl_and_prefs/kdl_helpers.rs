//! Shared quote-aware KDL escaping, comment stripping, brace counting, and token extraction
//! helpers for `system_ops::kdl_and_prefs`.
//!
//! - **What this file owns**: Pure string-level KDL lexing helpers shared by `gestures_overview_kdl`,
//!   `input_kdl`, and `desktop_kdl`.
//! - **Explicitly does NOT own**: Struct schemas, range validation, or file I/O.

pub(super) fn escape_kdl_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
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

pub(super) fn extract_kdl_quoted_after(line: &str, keyword: &str) -> Option<String> {
    let idx = find_kdl_token(line, keyword)?;
    let rest = line[idx + keyword.len()..].trim_start();
    let start = rest.find('"')? + 1;
    let mut out = String::new();
    let mut chars = rest[start..].chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(esc) = chars.next() {
                out.push(esc);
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
                    if let Some(esc) = chars.next() {
                        cur.push(esc);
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
