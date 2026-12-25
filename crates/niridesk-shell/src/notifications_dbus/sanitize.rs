//! Whitespace-first Bidi/control text sanitization and bounded Freedesktop action-pair parsing.
//!
//! - **Owns**: `sanitize_notification_text`, `sanitize_single_line_text`,
//!   `sanitize_notification_single_line`, `sanitize_key_token`, and `parse_dbus_actions`.
//! - **Does NOT own**: Low-level HTML/entity state machine (`markup.rs`) or hint extraction
//!   (`hints.rs`).
//! - **Safety**: Collapses `\r`, `\n`, `\t`, and non-control whitespace **before**
//!   `char::is_control()`; strips Unicode Bidi format codepoints (including `U+061C`) and
//!   remaining control chars; trims trailing space immediately before `'…'`; zero `unsafe`.

use super::limits::{
    MAX_ACTION_FALLBACK_LABEL_CHARS, MAX_ACTION_KEY_CHARS, MAX_ACTION_LABEL_CHARS,
    MAX_ACTION_PAIRS, MAX_RAW_ACTION_ELEMENTS, MAX_RAW_BODY_BYTES, MAX_RAW_HINT_STR_BYTES,
    truncate_str_to_bytes,
};
use super::markup::strip_markup_and_normalize;

/// Returns `true` for Unicode Bidi overrides, isolates, and directional marks that can spoof
/// visual text ordering in GTK labels or action buttons.
pub(super) const fn is_bidi_format_char(ch: char) -> bool {
    matches!(
        ch,
        // Preserve U+200D (ZWJ) so multi-codepoint emoji sequences in notifications render intact.
        '\u{061C}'
            | '\u{200B}'..='\u{200C}'
            | '\u{200E}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Returns `true` for tabs and non-control horizontal whitespace (excluding `'\n'`).
pub(super) fn is_horizontal_whitespace(ch: char) -> bool {
    ch == '\t' || (!ch.is_control() && ch.is_whitespace() && ch != '\n')
}

/// Returns `true` for NUL, Unicode Bidi format chars, and non-newline/non-tab control chars.
pub(super) fn is_forbidden_control_or_bidi(ch: char) -> bool {
    if ch == '\0' || is_bidi_format_char(ch) {
        return true;
    }
    ch.is_control() && !matches!(ch, '\n' | '\t')
}

/// Sanitize an untrusted single-line field using whitespace-first Bidi/control filtering.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control whitespace to a single `' '` **before**
///   checking `char::is_control()`.
/// - Strips Unicode Bidi format codepoints and remaining C0/C1 control characters.
/// - Trims leading/trailing spaces and truncates to `max_chars` ending with `'…'`,
///   trimming any trailing space immediately before `'…'`.
pub(super) fn sanitize_single_line_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    // Start true so leading whitespace is suppressed without a second trim pass.
    let mut prev_space = true;

    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t') || (!ch.is_control() && ch.is_whitespace()) {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if is_bidi_format_char(ch) || ch.is_control() {
            continue;
        }
        cleaned.push(ch);
        prev_space = false;
    }

    while cleaned.ends_with(' ') {
        cleaned.pop();
    }

    truncate_with_ellipsis(&cleaned, max_chars)
}

/// Truncate a cleaned string to at most `max_chars` scalar values, trimming trailing whitespace
/// immediately before appending `'…'` when truncated.
fn truncate_with_ellipsis(cleaned: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if cleaned.chars().count() <= max_chars {
        return cleaned.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut truncated: String = cleaned.chars().take(keep).collect();
    while truncated.ends_with(' ') || truncated.ends_with('\n') {
        truncated.pop();
    }
    truncated.push('…');
    truncated
}

/// Strip HTML/Pango markup, decode XML entities, and normalize to a safe single-line field
/// with explicit pre-parse byte cap and whitespace-first Bidi/control filtering.
pub(super) fn sanitize_notification_single_line(
    raw: &str,
    max_raw_bytes: usize,
    max_chars: usize,
) -> String {
    if raw.is_empty() || max_chars == 0 {
        return String::new();
    }
    let bounded = truncate_str_to_bytes(raw, max_raw_bytes);
    // Allow slight headroom before whitespace collapse & ellipsis truncation.
    let stripped = strip_markup_and_normalize(bounded, max_chars.saturating_add(64));
    sanitize_single_line_text(&stripped, max_chars)
}

/// Validate an exact protocol key (`action_key`, `sync_tag`) without rewriting, collapsing
/// internal spaces, stripping markup, or appending `'…'` (so wire IDs never collide or corrupt).
/// Returns `None` if oversized, empty after outer trim, or containing NUL/control/Bidi chars.
pub(super) fn validate_wire_key_exact(raw: &str, max_chars: usize) -> Option<String> {
    if raw.len() > MAX_RAW_HINT_STR_BYTES || max_chars == 0 {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max_chars {
        return None;
    }
    if trimmed
        .chars()
        .any(|ch| ch == '\0' || is_bidi_format_char(ch) || ch.is_control())
    {
        return None;
    }
    Some(trimmed.to_string())
}

/// Bound a raw Freedesktop identifier/path (`app_icon`, `category`, `desktop_entry`) while
/// stripping ONLY NUL/control/Bidi characters — preserving exact raw bytes, internal spaces,
/// `<`/`>`/`&` characters, and never appending `'…'`.
pub(super) fn sanitize_raw_wire_id(raw: &str, max_raw_bytes: usize, max_chars: usize) -> String {
    if raw.is_empty() || max_chars == 0 {
        return String::new();
    }
    let bounded = truncate_str_to_bytes(raw, max_raw_bytes);
    bounded
        .chars()
        .filter(|ch| *ch != '\0' && !is_bidi_format_char(*ch) && !ch.is_control())
        .take(max_chars)
        .collect()
}

/// Pair `[action_key, localized_label, ...]` safely, bounding raw slice inspection, ignoring any
/// orphan trailing element, rejecting tainted/oversized wire keys verbatim (no rewriting or
/// collision), and sanitizing only display labels.
pub fn parse_dbus_actions(raw: &[String]) -> Vec<(String, String)> {
    // Round down to an even boundary so orphan trailing keys are never paired.
    let capped_len = raw.len().min(MAX_RAW_ACTION_ELEMENTS) & !1;
    let capped = &raw[..capped_len];
    let (pairs_slice, _) = capped.as_chunks::<2>();
    let mut pairs = Vec::with_capacity(pairs_slice.len().min(MAX_ACTION_PAIRS));

    for [raw_key, raw_lbl] in pairs_slice {
        let Some(key) = validate_wire_key_exact(raw_key, MAX_ACTION_KEY_CHARS) else {
            continue;
        };
        let clean_label = sanitize_notification_single_line(
            raw_lbl,
            MAX_RAW_HINT_STR_BYTES,
            MAX_ACTION_LABEL_CHARS,
        );
        let fallback_label = if clean_label.is_empty() {
            sanitize_single_line_text(&key, MAX_ACTION_FALLBACK_LABEL_CHARS)
        } else {
            clean_label
        };
        pairs.push((key, fallback_label));
        if pairs.len() >= MAX_ACTION_PAIRS {
            break;
        }
    }
    pairs
}

/// Strip broken/unclosed HTML & Pango markup tags (`<b>`, `<span ...>`, `<script>...</script>`),
/// decode XML entities (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&#...;`), strip NUL and
/// Bidi override codepoints, normalize whitespace safely (`\r`/`\t`/non-control whitespace before
/// `is_control()` while preserving `<br>` and `\n` line breaks), and clamp to `max_chars`
/// clean plain-text characters (trimming trailing space before `'…'` on truncation).
///
/// Rendering the returned string with `GtkLabel::set_text` (`use_markup = false`) guarantees
/// **zero** `Gtk-WARNING` / `Pango-WARNING` markup errors on arbitrary fuzzed inputs.
pub fn sanitize_notification_text(raw: &str, max_chars: usize) -> String {
    if raw.is_empty() || max_chars == 0 {
        return String::new();
    }
    let bounded = truncate_str_to_bytes(raw, MAX_RAW_BODY_BYTES);
    strip_markup_and_normalize(bounded, max_chars)
}
