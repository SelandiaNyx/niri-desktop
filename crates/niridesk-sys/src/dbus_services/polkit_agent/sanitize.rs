//! Input bounds, whitespace-first Bidi/control sanitization, and raw identifier validation
//! for `dbus_services::polkit_agent`.
//!
//! - **What this file owns**: Size caps, `sanitize_display_text`, `sanitize_prompt_details`,
//!   `build_sanitized_prompt`, `push_bounded_message`, and validators for raw cookies, usernames,
//!   passwords, locales, and session IDs.
//! - **Explicitly does NOT own**: D-Bus registration, pending session state, or helper execution.
//! - **Security boundary**: Only display fields (`action_id`, `message`, `icon_name`, `details`,
//!   helper info/error lines) are rewritten. Raw `cookie`, `candidate_users`, `default_user`, and
//!   `password` are validated without alteration so PAM/polkitd receive verbatim identifiers.

use std::collections::HashMap;

use super::PolkitAuthPrompt;

pub(super) const MAX_POLKIT_ACTION_ID_CHARS: usize = 256;
pub(super) const MAX_POLKIT_MESSAGE_CHARS: usize = 512;
pub(super) const MAX_POLKIT_ICON_NAME_CHARS: usize = 128;
pub(super) const MAX_POLKIT_DETAIL_KEY_CHARS: usize = 128;
pub(super) const MAX_POLKIT_DETAIL_VALUE_CHARS: usize = 512;
pub(super) const MAX_POLKIT_DETAILS_ENTRIES: usize = 64;

pub(super) const MAX_POLKIT_HELPER_MSG_CHARS: usize = 512;
pub(super) const MAX_POLKIT_HELPER_MESSAGES: usize = 32;

pub(super) const MAX_POLKIT_COOKIE_BYTES: usize = 512;
pub(super) const MAX_POLKIT_USERNAME_BYTES: usize = 256;
pub(super) const MAX_POLKIT_PASSWORD_BYTES: usize = 4096;

pub(super) const MAX_POLKIT_IDENTITIES: usize = 64;
pub(super) const MAX_POLKIT_CANDIDATE_USERS: usize = 32;

pub(super) const MAX_POLKIT_LOCALE_BYTES: usize = 64;
pub(super) const MAX_POLKIT_SESSION_ID_BYTES: usize = 128;

const DEFAULT_POLKIT_LOCALE: &str = "zh_CN.UTF-8";

/// Returns `true` for Unicode Bidi override/isolate marks and invisible zero-width format chars.
#[inline]
fn is_bidi_or_format_char(c: char) -> bool {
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

/// Sanitize untrusted single-line Polkit display text with whitespace-first ordering.
///
/// Whitespace (`\r`, `\n`, `\t`, `\x0B`, `\x0C`, Unicode spaces) is intentionally normalized
/// **before** `char::is_control()` so tabs/newlines collapse into single spaces instead of
/// gluing adjacent words together. Truncates to at most `max_chars` Unicode scalar values,
/// reserving one slot for `'…'` when truncated.
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut pending_space = false;
    let mut char_count = 0_usize;
    let mut truncated = false;

    for ch in raw.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        // Check whitespace BEFORE `is_control()` because `\t`, `\n`, `\r`, `\x0B`, `\x0C` match both.
        if matches!(ch, '\r' | '\n' | '\t') || ch.is_whitespace() {
            if !cleaned.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            if char_count >= max_chars {
                truncated = true;
                break;
            }
            cleaned.push(' ');
            char_count += 1;
            pending_space = false;
        }
        if char_count >= max_chars {
            truncated = true;
            break;
        }
        cleaned.push(ch);
        char_count += 1;
    }

    if !truncated {
        return cleaned;
    }

    while char_count >= max_chars && cleaned.pop().is_some() {
        char_count -= 1;
    }
    while cleaned.ends_with(' ') {
        cleaned.pop();
    }
    cleaned.push('…');
    cleaned
}

/// Bound and sanitize Polkit `details` map deterministically by sorted raw key order.
pub(super) fn sanitize_prompt_details(raw: HashMap<String, String>) -> HashMap<String, String> {
    let mut entries: Vec<(String, String)> = raw.into_iter().collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = HashMap::with_capacity(entries.len().min(MAX_POLKIT_DETAILS_ENTRIES));
    for (raw_key, raw_val) in entries {
        if out.len() >= MAX_POLKIT_DETAILS_ENTRIES {
            break;
        }
        let key = sanitize_display_text(&raw_key, MAX_POLKIT_DETAIL_KEY_CHARS);
        if key.is_empty() {
            continue;
        }
        let val = sanitize_display_text(&raw_val, MAX_POLKIT_DETAIL_VALUE_CHARS);
        out.entry(key).or_insert(val);
    }
    out
}

/// Construct a `PolkitAuthPrompt` sanitizing display fields while keeping raw identifiers intact.
pub(super) fn build_sanitized_prompt(
    action_id: String,
    message: String,
    icon_name: String,
    details: HashMap<String, String>,
    raw_cookie: String,
    candidate_users: Vec<String>,
    default_user: String,
) -> PolkitAuthPrompt {
    PolkitAuthPrompt {
        action_id: sanitize_display_text(&action_id, MAX_POLKIT_ACTION_ID_CHARS),
        message: sanitize_display_text(&message, MAX_POLKIT_MESSAGE_CHARS),
        icon_name: sanitize_display_text(&icon_name, MAX_POLKIT_ICON_NAME_CHARS),
        details: sanitize_prompt_details(details),
        cookie: raw_cookie,
        candidate_users,
        default_user,
    }
}

/// Append a sanitized helper info/error line if non-empty and still within message cap.
pub(super) fn push_bounded_message(out: &mut Vec<String>, raw: &str) {
    if out.len() >= MAX_POLKIT_HELPER_MESSAGES {
        return;
    }
    let clean = sanitize_display_text(raw, MAX_POLKIT_HELPER_MSG_CHARS);
    if !clean.is_empty() {
        out.push(clean);
    }
}

/// Validate a raw Polkit cookie without rewriting it.
#[inline]
pub(super) fn is_valid_cookie(cookie: &str) -> bool {
    !cookie.is_empty()
        && cookie.len() <= MAX_POLKIT_COOKIE_BYTES
        && !cookie.chars().any(char::is_control)
}

/// Validate a raw UNIX username without rewriting it (rejects leading `-` option injection).
#[inline]
pub(super) fn is_valid_username(username: &str) -> bool {
    !username.is_empty()
        && !username.starts_with('-')
        && username.len() <= MAX_POLKIT_USERNAME_BYTES
        && !username.chars().any(char::is_control)
}

/// Validate raw passphrase bytes for the line-delimited helper protocol.
#[inline]
pub(super) fn is_valid_password(password: &[u8]) -> bool {
    password.len() <= MAX_POLKIT_PASSWORD_BYTES
        && !password.iter().any(|&b| matches!(b, b'\r' | b'\n' | 0))
}

/// Return a bounded, control/whitespace/Bidi-free locale string for agent registration.
pub(super) fn sanitize_locale(locale: &str) -> &str {
    let trimmed = locale.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_POLKIT_LOCALE_BYTES
        || trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || is_bidi_or_format_char(c))
    {
        DEFAULT_POLKIT_LOCALE
    } else {
        trimmed
    }
}

/// Validate a logind / `XDG_SESSION_ID` token before registering the Polkit subject.
pub(super) fn is_valid_session_id(sid: &str) -> bool {
    !sid.is_empty()
        && sid.len() <= MAX_POLKIT_SESSION_ID_BYTES
        && !sid
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || is_bidi_or_format_char(c))
}
