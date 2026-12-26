//! Display-only Bidi/control sanitization and localized error/warning formatters for
//! `"keybinds-table"` save feedback.
//!
//! - **What this file owns**: Stripping Unicode invisible/Bidi format controls and C0/C1 control
//!   characters from untrusted backend/IPC error strings before displaying them in GTK labels or
//!   toasts, plus formatting validated-save warning/error messages.
//! - **Explicitly does NOT touch**: Raw keybind chords, command argv, or titles sent to KDL
//!   validation/persistence (`validate_custom_keybind_chord`, `split_command_args`, and
//!   `save_custom_keybinds_validated` always receive raw inputs untouched).
//! - **Safety boundaries**: Pure, side-effect-free, zero `unsafe`, zero panics, bounded output.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::sanitize::is_bidi_or_invisible_format;

/// Maximum displayed character count (including trailing `'…'`) for backend error details.
pub(in crate::domains::notifications_keybinds::keybinds_matrix) const KEYBIND_ERROR_MAX_CHARS: usize = 240;

/// Sanitize untrusted backend parse/reload/validation error strings before rendering them in
/// single-line or wrapped GTK status labels and toasts.
///
/// Ordering matters: `\r`, `\n`, `\t`, and non-control Unicode whitespace (`!is_control() &&
/// is_whitespace()`) are collapsed into a single ASCII space **before** `char::is_control()` drops
/// remaining C0/C1 control characters (so line breaks and tabs separate tokens instead of gluing
/// them together). Control-whitespace characters VT (`\x0B`), FF (`\x0C`), and NEL (`\u{0085}`)
/// satisfy `is_control()` and are therefore **stripped** rather than collapsed to `' '` (unlike
/// `niridesk_sys::text_sanitize::sanitize_single_line`). Invisible/Bidi format controls (`U+061C`,
/// `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`) are stripped as
/// well, and any trailing space immediately preceding `'…'` is trimmed on truncation.
pub(in crate::domains::notifications_keybinds::keybinds_matrix) fn sanitize_keybind_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    // Start true so leading whitespace is suppressed without a separate trim_start pass.
    let mut prev_space = true;

    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if is_bidi_or_invisible_format(c) || c.is_control() {
            continue;
        }
        cleaned.push(c);
        prev_space = false;
    }

    while cleaned.ends_with(' ') {
        cleaned.pop();
    }

    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }

    let keep = max_chars.saturating_sub(1);
    let mut truncated: String = cleaned.chars().take(keep).collect();
    while truncated.ends_with(' ') {
        truncated.pop();
    }
    truncated.push('…');
    truncated
}

/// Format post-save parse/reload warnings with sanitized backend details, or `None` if neither
/// warning was reported. Empty or invisible-only detail strings omit their dangling label segment
/// while keeping the base warning when at least one warning `Option` is `Some`.
pub(in crate::domains::notifications_keybinds::keybinds_matrix) fn format_save_warnings_message(
    parse_err: Option<&str>,
    reload_err: Option<&str>,
    loc: UiLocale,
) -> Option<String> {
    if parse_err.is_none() && reload_err.is_none() {
        return None;
    }
    let mut warns = Vec::new();
    if let Some(e) = parse_err {
        let safe = sanitize_keybind_display_text(e, KEYBIND_ERROR_MAX_CHARS);
        if !safe.is_empty() {
            warns.push(format!("{}{safe}", tr(loc, "解析：", "parse: ")));
        }
    }
    if let Some(e) = reload_err {
        let safe = sanitize_keybind_display_text(e, KEYBIND_ERROR_MAX_CHARS);
        if !safe.is_empty() {
            warns.push(format!("{}{safe}", tr(loc, "重载：", "reload: ")));
        }
    }
    let base = tr(
        loc,
        "已保存 custom-binds.kdl，但重载或解析出现异常",
        "Saved custom-binds.kdl, but reload or re-parse failed",
    );
    if warns.is_empty() {
        return Some(base.to_string());
    }
    let sep = tr(loc, "；", "; ");
    Some(format!("{base} ({})", warns.join(sep)))
}

/// Format a failed validation/save error message, omitting the detail suffix when sanitized text
/// is empty.
pub(super) fn format_save_error_message(err: &str, loc: UiLocale) -> String {
    let base = tr(
        loc,
        "Niri 配置校验失败，已拦截写入并保留原有 custom-binds.kdl。",
        "Niri config validation failed; custom-binds.kdl left unchanged.",
    );
    let safe_err = sanitize_keybind_display_text(err, KEYBIND_ERROR_MAX_CHARS);
    if safe_err.is_empty() {
        base.to_string()
    } else {
        format!("{base} ({safe_err})")
    }
}
