//! Pure display sanitization and localized error formatters for Home Card 2 (`"home-quick"`).
//!
//! - **Owns**: [`sanitize_display_text`], bounded character limits, and toast error formatters
//!   for Night Light, Performance Mode, and Do Not Disturb actions.
//! - **Does NOT own**: GTK widgets, async IPC, or raw persisted state (raw device names and
//!   SSIDs remain untouched in backend models; sanitization runs strictly at the display boundary).
//! - **Safety**: Pure, side-effect-free, zero `unsafe`, zero panicking paths. Collapses `\r`, `\n`,
//!   `\t`, and non-control whitespace BEFORE checking `is_control()` so line-breaking controls
//!   normalize cleanly to single spaces while Bidi spoofing marks and C0/C1 controls are stripped.

use niridesk_ipc::UiLocale;

/// Maximum displayed character count (including trailing `'…'`) for a Wi-Fi SSID badge.
pub(super) const WIFI_SSID_MAX_CHARS: usize = 64;
/// Maximum displayed character count (including trailing `'…'`) for a wireless peripheral name.
pub(super) const WIRELESS_NAME_MAX_CHARS: usize = 64;
/// Maximum displayed character count (including trailing `'…'`) for error payloads in toasts.
pub(super) const TOAST_ERROR_MAX_CHARS: usize = 200;

/// Returns `true` for Unicode Bidi overrides, isolates, and marks that can spoof visual order
/// inside GTK labels, badges, tooltips, or toast notifications.
const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{200E}'..='\u{200F}'
            | '\u{061C}'
    )
}

/// Sanitize untrusted external text (Wi-Fi SSIDs, peripheral names, IPC/I/O errors) for display
/// inside single-line GTK labels, badges, or toast notifications.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control whitespace runs into a single ASCII space
///   **before** filtering `is_control()`, trimming leading and trailing spaces.
/// - Strips Unicode Bidi overrides/isolates/marks (`U+202A..=U+202E`, `U+2066..=U+2069`,
///   `U+200E..=U+200F`, `U+061C`) and remaining C0/C1 control characters.
/// - Truncates to `max_chars` Unicode scalar values ending with `'…'`, trimming any trailing
///   space immediately before `'…'`.
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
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
        if is_bidi_format_char(c) || c.is_control() {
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

fn format_error_with_prefix(
    prefix_zh: &str,
    prefix_en: &str,
    err: &str,
    loc: UiLocale,
) -> String {
    let safe = sanitize_display_text(err, TOAST_ERROR_MAX_CHARS);
    match (loc, safe.is_empty()) {
        (UiLocale::ZhCn, true) => format!("{prefix_zh}未知错误"),
        (UiLocale::ZhCn, false) => format!("{prefix_zh}{safe}"),
        (UiLocale::EnUs, true) => format!("{prefix_en}unknown error"),
        (UiLocale::EnUs, false) => format!("{prefix_en}{safe}"),
    }
}

/// Format a sanitized single-language toast message for Night Light persistence errors.
pub(super) fn format_night_light_save_error(err: &str, loc: UiLocale) -> String {
    format_error_with_prefix(
        "保存夜灯设置失败：",
        "Failed saving Night Light: ",
        err,
        loc,
    )
}

/// Format a sanitized single-language toast message for Performance Mode switch errors.
pub(super) fn format_perf_switch_error(err: &str, loc: UiLocale) -> String {
    format_error_with_prefix(
        "切换性能模式失败：",
        "Failed switching performance mode: ",
        err,
        loc,
    )
}

/// Format a sanitized single-language toast message for Do Not Disturb toggle errors.
pub(super) fn format_dnd_toggle_error(err: &str, loc: UiLocale) -> String {
    format_error_with_prefix(
        "切换勿扰模式失败：",
        "Failed toggling Do Not Disturb: ",
        err,
        loc,
    )
}
