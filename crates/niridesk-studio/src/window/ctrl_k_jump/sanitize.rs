//! Whitespace-first bounded Unicode Bidi and control-character sanitization for the
//! `Ctrl+K` jump overlay.
//!
//! - **Owns**: Pure text normalization for dynamic jump-list labels (titles, subtitles,
//!   badges sourced from live Niri keybinds/config) and programmatic query seeds.
//! - **Does NOT own**: Fuzzy scoring (`crate::search_jump`) or locale purity validation
//!   (`niridesk_design::validate_single_language_copy`).
//! - **Safety invariant**: All whitespace (including `\r`, `\n`, `\t`, NBSP, and Unicode
//!   spaces) is collapsed to a single ASCII `' '` *before* `char::is_control()` runs, so
//!   line breaks and tabs never fuse adjacent tokens into a spoofed identifier. Output
//!   allocation and length are bounded inside the loop.

/// Upper bound for jump-row title labels rendered inside the `620px` overlay.
pub(super) const MAX_JUMP_TITLE_CHARS: usize = 96;
/// Upper bound for jump-row subtitle labels rendered inside the `620px` overlay.
pub(super) const MAX_JUMP_SUBTITLE_CHARS: usize = 128;
/// Upper bound for jump-row keychord/domain badges.
pub(super) const MAX_JUMP_BADGE_CHARS: usize = 40;
/// Upper bound for programmatic seed queries injected into the `SearchEntry`.
pub(super) const MAX_JUMP_QUERY_CHARS: usize = 128;

/// Returns `true` for Unicode Bidi override/isolate/mark and zero-width format characters
/// that can reorder, disguise, or hide glyphs in single-line overlay labels.
fn is_bidi_or_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Core whitespace-first bounded sanitizer:
/// 1. Collapse `\r`, `\n`, `\t`, and any Unicode whitespace to single ASCII `' '` first.
/// 2. Drop remaining control characters and Unicode Bidi/zero-width format characters.
/// 3. Bound allocation and length to `max_chars` (optionally reserving `'…'` on truncation).
fn sanitize_bounded_text(raw: &str, max_chars: usize, append_ellipsis: bool) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse whitespace BEFORE `is_control()` so `\r`/`\n`/`\t` separate tokens
        // instead of silently fusing adjacent characters together.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(ch);
        out_len += 1;
    }

    if truncated && append_ellipsis {
        while out_len >= max_chars && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }

    out
}

/// Sanitize a single-line jump-list display label (title, subtitle, or badge), appending
/// `'…'` if it exceeds `max_chars`.
pub(super) fn sanitize_jump_label(raw: &str, max_chars: usize) -> String {
    sanitize_bounded_text(raw, max_chars, true)
}

/// Sanitize a programmatic query seed before placing it into the jump `SearchEntry`.
/// Never appends `'…'` so fuzzy search tokens are not polluted by truncation markers.
pub(super) fn sanitize_query_seed(raw: &str) -> String {
    sanitize_bounded_text(raw, MAX_JUMP_QUERY_CHARS, false)
}
