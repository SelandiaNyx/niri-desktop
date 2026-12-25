//! UTF-8-safe low-level KDL lexical helpers for custom Niri keybind parsing.
//!
//! Responsibility:
//! - Recognize and skip KDL line comments (`// ...`) and nested block comments (`/* /* ... */ */`).
//! - Recognize, skip, and decode standard escaped double-quoted strings (`"..."`) and bounded
//!   multi-hash raw strings (`#"..."#`, `##"..."##`, up to [`MAX_KDL_RAW_HASHES`]).
//! - Match balanced `{ ... }` braces while ignoring braces inside comments or string literals.
//!
//! Does NOT touch: Marker spans, `binds` entry semantics, validation, or filesystem I/O.
//! Fault-isolation boundary: All slice indexing stays on verified UTF-8 char boundaries and
//! returns `None` or saturates to `s.len()` on malformed input — never panicking.

use super::MAX_KDL_RAW_HASHES;

/// Detect KDL raw string opening `#"`, `##"`, ... up to [`MAX_KDL_RAW_HASHES`].
/// Returns `(hash_count, opening_quote_idx)`.
pub(super) fn raw_string_prefix(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut hashes = 0_usize;
    while hashes < MAX_KDL_RAW_HASHES && bytes.get(start + hashes) == Some(&b'#') {
        hashes += 1;
    }
    if hashes > 0 && bytes.get(start + hashes) == Some(&b'"') {
        Some((hashes, start + hashes))
    } else {
        None
    }
}

fn find_raw_string_end(bytes: &[u8], content_start: usize, hashes: usize) -> Option<usize> {
    let mut i = content_start;
    while i + hashes < bytes.len() {
        if bytes[i] == b'"' && bytes[i + 1..=i + hashes].iter().all(|&b| b == b'#') {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Advance past a KDL `//` line comment or nested `/* ... */` block comment starting at `start`.
pub(super) fn skip_kdl_comment_at(s: &str, start: usize) -> Option<usize> {
    let rest = s.get(start..)?;
    if rest.starts_with("//") {
        return Some(rest.find('\n').map_or(s.len(), |nl| start + nl + 1));
    }
    if rest.starts_with("/*") {
        let bytes = s.as_bytes();
        let mut i = start + 2;
        let mut depth = 1_usize;
        while i + 1 < bytes.len() {
            if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                depth += 1;
                i += 2;
            } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return Some(i);
                }
            } else {
                i += s
                    .get(i..)
                    .and_then(|t| t.chars().next())
                    .map_or(1, char::len_utf8);
            }
        }
        return Some(s.len());
    }
    None
}

/// Advance past a KDL standard or raw string literal starting at `start` (UTF-8 boundary safe).
pub(super) fn skip_kdl_string_at(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if let Some((hashes, quote_idx)) = raw_string_prefix(bytes, start) {
        return Some(
            find_raw_string_end(bytes, quote_idx + 1, hashes)
                .map_or(s.len(), |end| end + 1 + hashes),
        );
    }
    if bytes.get(start) == Some(&b'"') {
        let mut i = start + 1;
        while i < s.len() {
            let ch = s.get(i..)?.chars().next()?;
            if ch == '\\' {
                i += 1;
                if let Some(escaped) = s.get(i..).and_then(|t| t.chars().next()) {
                    i += escaped.len_utf8();
                }
                continue;
            }
            if ch == '"' {
                return Some(i + 1);
            }
            i += ch.len_utf8();
        }
        return Some(s.len());
    }
    None
}

/// Find the closing `}` matching the `{` at `open_idx`, skipping comments and string literals.
pub(super) fn find_matching_brace(s: &str, open_idx: usize) -> Option<usize> {
    if s.as_bytes().get(open_idx) != Some(&b'{') {
        return None;
    }
    let mut depth = 0_usize;
    let mut i = open_idx;
    while i < s.len() {
        if let Some(next_i) = skip_kdl_comment_at(s, i).or_else(|| skip_kdl_string_at(s, i)) {
            i = next_i;
            continue;
        }
        let ch = s.get(i..)?.chars().next()?;
        if ch == '{' {
            depth += 1;
        } else if ch == '}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += ch.len_utf8();
    }
    None
}

/// Decode a KDL standard or raw string literal at the start of `s`, returning `(value, bytes)`.
pub(super) fn parse_kdl_string_at(s: &str) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    if let Some((hashes, quote_idx)) = raw_string_prefix(bytes, 0) {
        let start = quote_idx + 1;
        let end = find_raw_string_end(bytes, start, hashes)?;
        return Some((s.get(start..end)?.to_string(), end + 1 + hashes));
    }
    if bytes.first() == Some(&b'"') {
        let mut i = 1;
        let mut out = String::new();
        while i < s.len() {
            let ch = s.get(i..)?.chars().next()?;
            if ch == '\\' {
                i += 1;
                let esc = s.get(i..)?.chars().next()?;
                match esc {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    _ => out.push(esc),
                }
                i += esc.len_utf8();
                continue;
            }
            if ch == '"' {
                return Some((out, i + 1));
            }
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    None
}
