//! Whitespace-first bounded Bidi/invisible/control-character sanitization helpers for
//! `appearance::users_biometrics_ui`.
//!
//! - **What this file owns**: The canonical 17-character Unicode Bidi/BOM/ZWSP format detector,
//!   [`sanitize_display_text`], [`sanitize_field_or_fallback`], [`format_error_toast`], and display
//!   length caps shared by `users_section`, `fprintd_section`, and `locale_section`.
//! - **Explicitly does NOT own**: GTK widgets, backend validation, or Polkit execution.
//! - **Safety & degradation boundaries**: Pure, side-effect-free, zero `unsafe`, zero panicking
//!   paths. Collapses `\r`, `\n`, `\t`, and non-control Unicode whitespace *before* stripping
//!   control and Bidi/format characters so neighboring tokens never fuse while preventing visual
//!   order spoofing in GTK labels, tooltips, dialogs, and toast banners. Raw backend inputs
//!   (such as usernames passed to Polkit) must never be replaced with sanitized output.

use std::fmt::Display;

use niridesk_ipc::UiLocale;

/// Maximum displayed scalar count (including trailing `'…'`) for local usernames.
pub(super) const MAX_USERNAME_CHARS: usize = 128;

/// Maximum displayed scalar count (including trailing `'…'`) for group labels.
pub(super) const MAX_GROUP_CHARS: usize = 64;

/// Maximum displayed scalar count (including trailing `'…'`) for PAM service labels.
pub(super) const MAX_SERVICE_CHARS: usize = 64;

/// Maximum displayed scalar count (including trailing `'…'`) for login shell paths.
pub(super) const MAX_SHELL_CHARS: usize = 160;

/// Maximum displayed scalar count (including trailing `'…'`) for error toast bodies.
pub(super) const MAX_ERROR_CHARS: usize = 200;

/// Neutral fallback marker when a displayed field becomes empty after sanitization.
pub(super) const EMPTY_FIELD_FALLBACK: &str = "—";

/// Returns `true` for the canonical 17 Unicode Bidi overrides/isolates/marks, BOM, and zero-width
/// format characters that can spoof visual ordering or hide text inside GTK UI surfaces.
const fn is_bidi_or_invisible_format(ch: char) -> bool {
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

/// Sanitize untrusted text for single-line display inside GTK labels, dialogs, and toasts.
///
/// 1. Collapses `\r`, `\n`, `\t`, and non-control Unicode whitespace *before* checking
///    `char::is_control()` so line breaks and tabs normalize to single spaces instead of fusing
///    adjacent tokens.
/// 2. Drops the canonical 17 Bidi/BOM/ZWSP format characters and remaining C0/C1 controls.
/// 3. Trims surrounding whitespace and caps output to `max_chars` scalar values ending with `'…'`.
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut prev_space = true;
    let mut truncated = false;

    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t') || (!ch.is_control() && ch.is_whitespace()) {
            prev_space = true;
            continue;
        }
        if is_bidi_or_invisible_format(ch) || ch.is_control() {
            continue;
        }
        let need_space = prev_space && !cleaned.is_empty();
        let need = usize::from(need_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if need_space {
            cleaned.push(' ');
            out_len += 1;
        }
        cleaned.push(ch);
        out_len += 1;
        prev_space = false;
    }

    if !truncated {
        return cleaned;
    }

    // Reserve one scalar slot for the ellipsis without leaving a trailing space before it.
    while out_len >= max_chars && cleaned.pop().is_some() {
        out_len -= 1;
    }
    while cleaned.ends_with(' ') {
        cleaned.pop();
    }
    cleaned.push('…');
    cleaned
}

/// Sanitize a required display field, returning [`EMPTY_FIELD_FALLBACK`] when nothing remains.
pub(super) fn sanitize_field_or_fallback(raw: &str, max_chars: usize) -> String {
    let safe = sanitize_display_text(raw, max_chars);
    if safe.is_empty() {
        EMPTY_FIELD_FALLBACK.to_string()
    } else {
        safe
    }
}

/// Format a single-language error toast with sanitized, bounded error details.
pub(super) fn format_error_toast(
    loc: UiLocale,
    zh_prefix: &str,
    en_prefix: &str,
    err: &dyn Display,
) -> String {
    let safe = sanitize_display_text(&err.to_string(), MAX_ERROR_CHARS);
    match (loc, safe.is_empty()) {
        (UiLocale::ZhCn, true) => format!("{zh_prefix}：未知错误"),
        (UiLocale::ZhCn, false) => format!("{zh_prefix}：{safe}"),
        (UiLocale::EnUs, true) => format!("{en_prefix}: unknown error"),
        (UiLocale::EnUs, false) => format!("{en_prefix}: {safe}"),
    }
}
