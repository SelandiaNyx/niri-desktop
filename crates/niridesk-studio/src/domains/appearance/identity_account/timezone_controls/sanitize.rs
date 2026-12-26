//! Bidi/control display sanitization and single-language feedback formatters for dual timezone
//! controls (`appearance::identity_account::timezone_controls`).
//!
//! - **Owns**: `sanitize_tz_display_text`, `safe_localized_timezone_label`, and localized
//!   status/preview message formatters for OS timezone, sync toggle, and status-bar clock updates.
//! - **Does NOT own**: GTK widgets, live timers, or Polkit/IPC dispatch.
//! - **Safety boundaries**: Pure, side-effect-free, zero `unsafe`, zero panicking paths. Strips
//!   Unicode Bidi overrides/isolates/marks and C0/C1 control characters from untrusted timezone
//!   identifiers and Polkit error strings strictly at the UI display boundary so visual order
//!   cannot be spoofed inside GTK labels.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::localized_timezone_label;

/// Maximum displayed character count (including trailing `'…'`) for sanitized error feedback.
pub(super) const TZ_ERROR_MAX_CHARS: usize = 200;

/// Maximum displayed character count (including trailing `'…'`) for sanitized timezone labels.
pub(super) const TZ_LABEL_MAX_CHARS: usize = 128;

/// Returns `true` for Unicode Bidi overrides, isolates, and directional marks that can spoof
/// visual ordering inside GTK labels.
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

/// Sanitize untrusted text for single-line display inside GTK labels.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control whitespace BEFORE checking `char::is_control()`
///   so line breaks and tabs normalize to single spaces instead of fusing adjacent words.
/// - Strips Unicode Bidi format controls and remaining C0/C1 control characters.
/// - Trims surrounding spaces and caps output to `max_chars` scalar values ending with `'…'`.
pub(super) fn sanitize_tz_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut prev_space = true;
    let mut truncated = false;

    for c in raw.chars() {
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

/// Return a localized timezone label with Bidi/control characters stripped from unknown IANA IDs.
pub(super) fn safe_localized_timezone_label(tz_id: &str, loc: UiLocale) -> String {
    let raw = localized_timezone_label(tz_id, loc);
    let safe = sanitize_tz_display_text(&raw, TZ_LABEL_MAX_CHARS);
    if safe.is_empty() {
        "UTC".to_string()
    } else {
        safe
    }
}

/// Format the secondary label below the status-bar live clock preview.
pub(super) fn format_bar_preview_tz_label(
    synced: bool,
    sys_tz: &str,
    clock_tz: &str,
    loc: UiLocale,
) -> String {
    if synced {
        let label = safe_localized_timezone_label(sys_tz, loc);
        match loc {
            UiLocale::ZhCn => format!("跟随系统（{label}）"),
            UiLocale::EnUs => format!("Synced ({label})"),
        }
    } else {
        safe_localized_timezone_label(clock_tz, loc)
    }
}

/// Format the success status line after applying a new OS system timezone via Polkit.
pub(super) fn format_sys_tz_updated_msg(live_tz: &str, loc: UiLocale) -> String {
    let label = safe_localized_timezone_label(live_tz, loc);
    match loc {
        UiLocale::ZhCn => {
            format!("系统时区已更新为 {label}；重启浏览器后网页即可读取新时区。")
        }
        UiLocale::EnUs => {
            format!("System timezone updated to {label}; restart browsers for web pages to pick it up.")
        }
    }
}

/// Format the failure/cancellation status line for an OS system timezone update.
pub(super) fn format_sys_tz_error_msg(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_tz_display_text(err, TZ_ERROR_MAX_CHARS);
    match (loc, safe.is_empty()) {
        (UiLocale::ZhCn, true) => "系统时区切换未完成（可能已取消鉴权）：未知错误".to_string(),
        (UiLocale::ZhCn, false) => format!("系统时区切换未完成（可能已取消鉴权）：{safe}"),
        (UiLocale::EnUs, true) => "System timezone update failed or canceled: unknown error".to_string(),
        (UiLocale::EnUs, false) => format!("System timezone update failed or canceled: {safe}"),
    }
}

/// Format the status line when toggling status-bar clock sync with the OS timezone.
pub(super) fn format_sync_mode_msg(synced: bool, clock_tz: &str, loc: UiLocale) -> String {
    if synced {
        tr(
            loc,
            "状态栏、日历与锁屏时钟已恢复与系统时区同步。",
            "Status bar, calendar, and lockscreen clock synced with system timezone.",
        )
        .to_string()
    } else {
        let label = safe_localized_timezone_label(clock_tz, loc);
        match loc {
            UiLocale::ZhCn => format!("状态栏、日历与锁屏时钟已切换为独立显示：{label}。"),
            UiLocale::EnUs => {
                format!("Status bar, calendar, and lockscreen clock set independently to {label}.")
            }
        }
    }
}

/// Format the status line after switching the independent status-bar display timezone.
pub(super) fn format_bar_tz_switched_msg(tz_id: &str, loc: UiLocale) -> String {
    let label = safe_localized_timezone_label(tz_id, loc);
    match loc {
        UiLocale::ZhCn => format!("状态栏时钟已即时切换为：{label}。"),
        UiLocale::EnUs => format!("Status bar clock updated live to {label}."),
    }
}
