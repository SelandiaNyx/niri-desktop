//! Canonical Unicode Bidi/Control Sanitization, Header Token Validation & Secret Redaction (`ai::sanitize`).
//!
//! - **What this file owns**: The canonical 17-char Unicode Bidi/invisible format predicate,
//!   single-line display/metadata sanitization, env var identifier & ASCII header token guards,
//!   and case-insensitive secret scrubbing for error strings and diagnostics.
//! - **Explicitly does NOT touch**: Performs no network or filesystem I/O.

use super::config::AiError;

const MAX_API_KEY_BYTES: usize = 8192;
const MAX_ERROR_TEXT_CHARS: usize = 512;

/// Canonical 17-character Unicode Bidi / invisible format code-point predicate.
#[inline]
pub(super) fn is_bidi_format_char(c: char) -> bool {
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

/// Strip canonical Bidi/invisible format chars and control chars, collapse whitespace runs to a
/// single ASCII space, trim ends, and cap length at `max_chars` Unicode scalar values.
pub(super) fn sanitize_single_line_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut char_count = 0usize;
    let mut pending_space = false;

    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        // Collapse `\r`, `\n`, `\t`, and Unicode whitespace before discarding remaining controls
        // so words separated by control whitespace stay readable instead of gluing together.
        if matches!(ch, '\r' | '\n' | '\t') || (!ch.is_control() && ch.is_whitespace()) {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            if char_count.saturating_add(1) >= max_chars {
                break;
            }
            out.push(' ');
            char_count += 1;
            pending_space = false;
        }
        if char_count >= max_chars {
            break;
        }
        out.push(ch);
        char_count += 1;
    }
    out
}

/// Sanitize and redact an error message before surfacing it over IPC, logs, or UI labels.
///
/// Strips Bidi/control chars BEFORE redaction so zero-width characters cannot split a
/// `Bearer\u{200B} <token>` prefix and evade scrubbing.
pub(super) fn sanitize_ai_error_text(raw: &str, known_secret: Option<&str>) -> String {
    let cleaned = sanitize_single_line_text(raw, MAX_ERROR_TEXT_CHARS * 2);
    let redacted = redact_ai_secrets(&cleaned, known_secret);
    redacted.chars().take(MAX_ERROR_TEXT_CHARS).collect()
}

pub(super) fn is_valid_env_var_name(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') || s.len() > 128 {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(super) fn validate_ascii_header_token(key: &str) -> Result<(), AiError> {
    if key.len() > MAX_API_KEY_BYTES {
        return Err(AiError::InvalidConfig(
            "API key exceeds maximum supported length".into(),
        ));
    }
    if key.bytes().all(|b| (33..=126).contains(&b)) {
        Ok(())
    } else {
        Err(AiError::InvalidConfig(
            "API key contains whitespace or non-ASCII control characters".into(),
        ))
    }
}

/// Scrub secret tokens, `Bearer ...`, `Basic ...`, API-key headers, and query/form key parameters
/// (ASCII case-insensitive) from any diagnostic string without halting after an earlier `[REDACTED]`.
pub fn redact_ai_secrets(text: &str, known_secret: Option<&str>) -> String {
    let mut out = text.to_string();
    if let Some(sec) = known_secret
        && !sec.is_empty()
    {
        out = out.replace(sec, "[REDACTED]");
    }
    // Tuple: (lowercase ASCII prefix, require >=1 horizontal whitespace after prefix).
    // Do NOT list `"authorization:"` here so `"Authorization: Bearer <tok>"` keeps `"Bearer [REDACTED]"`.
    for (prefix, require_ws) in [
        ("bearer", true),
        ("basic", true),
        ("x-goog-api-key:", false),
        ("x-api-key:", false),
        ("api-key:", false),
        ("access_token=", false),
        ("api_key=", false),
        ("apikey=", false),
        ("key=", false),
    ] {
        let mut search_from = 0usize;
        while search_from < out.len() {
            // `to_ascii_lowercase` preserves exact byte offsets for all UTF-8 strings.
            let lower = out.to_ascii_lowercase();
            let Some(rel_idx) = lower[search_from..].find(prefix) else {
                break;
            };
            let after_prefix = search_from + rel_idx + prefix.len();
            let ws_len = out[after_prefix..]
                .bytes()
                .take_while(|b| matches!(*b, b' ' | b'\t'))
                .count();
            if require_ws && ws_len == 0 {
                search_from = after_prefix;
                continue;
            }
            let token_start = after_prefix + ws_len;
            let rest = &out[token_start..];
            if rest.starts_with("[REDACTED]") {
                search_from = token_start + "[REDACTED]".len();
                continue;
            }
            let token_len = rest
                .chars()
                .take_while(|c| {
                    !c.is_whitespace()
                        && !matches!(*c, '"' | '\'' | '&' | ',' | ';' | ')' | '}' | ']')
                })
                .map(char::len_utf8)
                .sum::<usize>();
            if token_len == 0 {
                search_from = token_start;
                continue;
            }
            out.replace_range(token_start..token_start + token_len, "[REDACTED]");
            search_from = token_start + "[REDACTED]".len();
        }
    }
    out
}
