//! Text sanitization for untrusted Polkit authentication prompt fields.
//!
//! Strips control characters (NUL, C0/C1) and Unicode Bidi overrides/isolates/marks that
//! could spoof dialog wording or layout, collapses whitespace, trims leading/trailing spaces,
//! and truncates to a bounded character count with `'…'`.
//!
//! Safety boundary: only used for UI display labels/tooltips/dropdown display entries.
//! Callers MUST retain the raw `PolkitAuthPrompt` for `SubmitPolkitAuth` so PAM/polkitd
//! receives verbatim cookies and usernames.

pub(super) const MAX_POLKIT_MESSAGE_CHARS: usize = 320;
pub(super) const MAX_POLKIT_ACTION_ID_CHARS: usize = 160;
pub(super) const MAX_POLKIT_USERNAME_CHARS: usize = 64;
pub(super) const MAX_POLKIT_ERROR_CHARS: usize = 240;

/// Returns `true` for Unicode Bidi override, isolate, and directional mark code points.
#[inline]
fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
    )
}

/// Sanitize untrusted Polkit text for safe single-line/wrapped GTK label display.
///
/// - Strips C0/C1 control characters (`\0`, ESC, DEL, C1) and Unicode Bidi formatting marks.
/// - Converts `\r`, `\n`, `\t`, and Unicode whitespace runs into a single ASCII space.
/// - Trims leading and trailing whitespace.
/// - Truncates to at most `max_chars` Unicode scalar values, appending `'…'` when truncated.
pub(super) fn sanitize_polkit_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut pending_space = false;

    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        if matches!(ch, '\r' | '\n' | '\t') || (!ch.is_control() && ch.is_whitespace()) {
            if !cleaned.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            cleaned.push(' ');
            pending_space = false;
        }
        cleaned.push(ch);
    }

    let char_count = cleaned.chars().count();
    if char_count <= max_chars {
        return cleaned;
    }

    // Reserve one scalar slot for the ellipsis so the returned string never exceeds `max_chars`.
    let keep = max_chars.saturating_sub(1);
    let mut out: String = cleaned.chars().take(keep).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}
