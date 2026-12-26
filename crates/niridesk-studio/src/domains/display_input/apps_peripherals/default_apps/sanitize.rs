//! Pure display-boundary sanitization and localized feedback formatters for default-app cards.
//!
//! - **Owns**: [`sanitize_display_text`], bounded character limits, and ok/error toast formatters
//!   for `xdg-mime` core and extended role updates.
//! - **Does NOT own**: Raw `.desktop` ID persistence or `xdg-mime` invocation (raw `.desktop` IDs
//!   always remain untouched in model ID vectors passed to `niridesk_sys`).
//! - **Safety**: Pure, side-effect-free, zero `unsafe`, zero panicking paths. Delegates to
//!   [`crate::domains::sanitize::sanitize_single_line`], which collapses all Unicode whitespace
//!   (incl. `\r`, `\n`, `\t`, `\u{000B}`, `\u{000C}`, `\u{0085}`) **before** checking `is_control()`
//!   and strips the canonical 17 Bidi/invisible format characters.

use niridesk_ipc::UiLocale;

pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text;

/// Maximum displayed character count (including trailing `'…'`) for a dropdown item label.
pub(super) const DISPLAY_LABEL_MAX_CHARS: usize = 96;
/// Maximum displayed character count (including trailing `'…'`) for a `.desktop` ID badge.
pub(super) const BADGE_DESKTOP_ID_MAX_CHARS: usize = 64;
/// Maximum displayed character count (including trailing `'…'`) for error payloads in tooltips/toasts.
pub(super) const ERROR_TEXT_MAX_CHARS: usize = 200;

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
        (UiLocale::EnUs, true) => format!("Failed updating default association: {safe_err}"),
    };
    (safe_err, toast)
}
