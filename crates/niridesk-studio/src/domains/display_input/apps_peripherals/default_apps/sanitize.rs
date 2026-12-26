//! Pure display-boundary sanitization and localized feedback formatters for default-app cards.
//!
//! - **Owns**: [`sanitize_display_text`], bounded character limits, and ok/error toast formatters
//!   for `xdg-mime` core and extended role updates.
//! - **Does NOT own**: Raw `.desktop` ID persistence or `xdg-mime` invocation (raw `.desktop` IDs
//!   always remain untouched in model ID vectors passed to `niridesk_sys`).
//! - **Safety**: Pure, side-effect-free, zero `unsafe`, zero panicking paths. Collapses `\r`, `\n`,
//!   `\t`, and non-control whitespace **before** checking `is_control()` so line-breaking controls
//!   normalize to single spaces while Bidi spoofing marks and C0/C1 controls are stripped.

use niridesk_ipc::UiLocale;

/// Maximum displayed character count (including trailing `'…'`) for a dropdown item label.
pub(super) const DISPLAY_LABEL_MAX_CHARS: usize = 96;
/// Maximum displayed character count (including trailing `'…'`) for a `.desktop` ID badge.
pub(super) const BADGE_DESKTOP_ID_MAX_CHARS: usize = 64;
/// Maximum displayed character count (including trailing `'…'`) for error payloads in tooltips/toasts.
pub(super) const ERROR_TEXT_MAX_CHARS: usize = 200;

/// Returns `true` for Unicode Bidi overrides, isolates, marks, and invisible format characters
/// that can spoof visual order or inject hidden tokens inside GTK labels, tooltips, or toasts.
const fn is_bidi_format_char(c: char) -> bool {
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

/// Sanitize untrusted external text (`.desktop` names/IDs, `xdg-mime` stderr) strictly for
/// single-line GTK display.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control whitespace runs into a single ASCII space
///   **before** filtering `is_control()`, trimming leading and trailing spaces.
/// - Strips Unicode Bidi/invisible format controls (`U+061C`, `U+200B..=U+200F`,
///   `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`) and remaining C0/C1 control chars.
/// - Truncates to `max_chars` Unicode scalar values ending with `'…'`, trimming any trailing
///   space immediately before `'…'`.
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut prev_space = true;
    let mut truncated = false;

    for c in raw.chars() {
        // Collapse line-breaking controls and non-control Unicode whitespace BEFORE `is_control()`
        // so `\r`, `\n`, and `\t` turn into word separators instead of concatenating tokens.
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            prev_space = true;
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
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
        cleaned.push(c);
        out_len += 1;
        prev_space = false;
    }

    if !truncated {
        return cleaned;
    }

    while out_len >= max_chars && cleaned.pop().is_some() {
        out_len -= 1;
    }
    while cleaned.ends_with(' ') {
        cleaned.pop();
    }
    cleaned.push('…');
    cleaned
}

/// Format a sanitized badge/toast pair `(safe_id, toast_msg)` for a successful `xdg-mime` update.
pub(super) fn format_default_app_ok_feedback(
    raw_id: &str,
    loc: UiLocale,
    extended: bool,
) -> (String, String) {
    let safe_id = sanitize_display_text(raw_id, BADGE_DESKTOP_ID_MAX_CHARS);
    let toast = match (loc, extended) {
        (UiLocale::ZhCn, false) => format!("已更新默认应用：{safe_id}"),
        (UiLocale::EnUs, false) => format!("Default app updated: {safe_id}"),
        (UiLocale::ZhCn, true) => format!("已更新默认关联：{safe_id}"),
        (UiLocale::EnUs, true) => format!("Default association updated: {safe_id}"),
    };
    (safe_id, toast)
}

/// Format a sanitized tooltip/toast pair `(safe_err, toast_msg)` for a failed `xdg-mime` update.
pub(super) fn format_default_app_err_feedback(
    raw_err: &str,
    loc: UiLocale,
    extended: bool,
) -> (String, String) {
    let sanitized = sanitize_display_text(raw_err, ERROR_TEXT_MAX_CHARS);
    let safe_err = if sanitized.is_empty() {
        match loc {
            UiLocale::ZhCn => "未知错误".to_string(),
            UiLocale::EnUs => "unknown error".to_string(),
        }
    } else {
        sanitized
    };
    let toast = match (loc, extended) {
        (UiLocale::ZhCn, false) => format!("更新默认应用失败：{safe_err}"),
        (UiLocale::EnUs, false) => format!("Failed updating default app: {safe_err}"),
        (UiLocale::ZhCn, true) => format!("更新默认关联失败：{safe_err}"),
        (UiLocale::EnUs, true) => format!("Failed updating default app: {safe_err}"),
    };
    (safe_err, toast)
}
