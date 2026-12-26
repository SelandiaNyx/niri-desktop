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

use niridesk_sys::text_sanitize::{is_bidi_or_invisible_format, sanitize_single_line};

/// Upper bound for jump-row title labels rendered inside the `620px` overlay.
pub(super) const MAX_JUMP_TITLE_CHARS: usize = 96;
/// Upper bound for jump-row subtitle labels rendered inside the `620px` overlay.
pub(super) const MAX_JUMP_SUBTITLE_CHARS: usize = 128;
/// Upper bound for jump-row keychord/domain badges.
pub(super) const MAX_JUMP_BADGE_CHARS: usize = 40;
/// Upper bound for programmatic seed queries injected into the `SearchEntry`.
pub(super) const MAX_JUMP_QUERY_CHARS: usize = 128;

/// Sanitize a single-line jump-list display label (title, subtitle, or badge), appending
/// `'…'` if it exceeds `max_chars`.
pub(super) fn sanitize_jump_label(raw: &str, max_chars: usize) -> String {
    sanitize_single_line(raw, max_chars)
}

/// Sanitize a programmatic query seed before placing it into the jump `SearchEntry`.
/// Never appends `'…'` so fuzzy search tokens are not polluted by truncation markers.
///
/// Kept local (delegating the canonical 17-char Bidi predicate to `niridesk_sys::text_sanitize`)
/// because `sanitize_single_line` always appends `'…'` on truncation.
pub(super) fn sanitize_query_seed(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_JUMP_QUERY_CHARS.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;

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
        if out_len.saturating_add(need) > MAX_JUMP_QUERY_CHARS {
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

    out
}
