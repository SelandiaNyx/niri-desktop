//! Whitespace-first bounded Bidi/control sanitization, row display resolution, query filtering,
//! and pure helper logic for `notifications_keybinds::notif_rules::history_card`.
//!
//! - **Owns**: Pure (non-GTK) normalization of untrusted notification payloads and backend errors
//!   for safe single-line label/toast display, `.nd-user-content` eligibility flags, history row
//!   filtering, and urgency dropdown mapping.
//! - **Explicitly does NOT own**: GTK widget construction, SQLite queries, or D-Bus dispatch.
//! - **Safety invariant**: All whitespace (`\r`, `\n`, `\t`, spaces, Unicode whitespace) is
//!   collapsed to single ASCII `' '` *before* `char::is_control()` runs so line breaks and tabs
//!   act as word separators instead of fusing adjacent tokens; allocation stops inside the loop
//!   once `max_chars` is reached.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::NotificationRow;

/// Maximum displayed character count (including trailing `'…'`) for app names.
pub(super) const HISTORY_APP_MAX_CHARS: usize = 80;
/// Maximum displayed character count (including trailing `'…'`) for notification summaries.
pub(super) const HISTORY_SUMMARY_MAX_CHARS: usize = 160;
/// Maximum displayed character count (including trailing `'…'`) for notification bodies.
pub(super) const HISTORY_BODY_MAX_CHARS: usize = 240;
/// Maximum displayed character count (including trailing `'…'`) for backend error details.
pub(super) const HISTORY_ERROR_MAX_CHARS: usize = 200;

/// Returns `true` for Unicode Bidi override/isolate/mark and zero-width format characters that
/// can reorder or conceal glyphs inside GTK labels or toasts.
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

/// Sanitize untrusted notification text or backend errors for single-line GTK display:
/// 1. Collapse `\r`, `\n`, `\t`, and any Unicode whitespace into a single ASCII `' '` first.
/// 2. Drop remaining control characters and Bidi/zero-width format characters.
/// 3. Bound allocation inside the loop to `max_chars` Unicode scalar values, reserving `'…'`
///    when truncated and trimming any trailing space right before `'…'`.
pub(super) fn sanitize_history_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse whitespace BEFORE is_control() so line breaks/tabs separate tokens cleanly
        // instead of silently fusing adjacent words into a spoofed identifier.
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

    if truncated {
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

/// Resolved single-line display strings and `.nd-user-content` flags for one history row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DisplayHistoryRow {
    pub(super) app_text: String,
    pub(super) app_is_user: bool,
    pub(super) summary_text: String,
    pub(super) summary_is_user: bool,
    pub(super) body_text: Option<String>,
}

/// Sanitize a [`NotificationRow`] for display while keeping localized fallbacks free of
/// `.nd-user-content` when source fields are empty or consist solely of control/Bidi characters.
pub(super) fn resolve_display_history_row(
    item: &NotificationRow,
    loc: UiLocale,
) -> DisplayHistoryRow {
    let app_clean = sanitize_history_display_text(&item.app_name, HISTORY_APP_MAX_CHARS);
    let (app_text, app_is_user) = if app_clean.is_empty() {
        (tr(loc, "未知应用", "Unknown App").to_string(), false)
    } else {
        (app_clean, true)
    };

    let sum_clean = sanitize_history_display_text(&item.summary, HISTORY_SUMMARY_MAX_CHARS);
    let (summary_text, summary_is_user) = if sum_clean.is_empty() {
        (
            tr(loc, "（无标题通知）", "(Untitled Notification)").to_string(),
            false,
        )
    } else {
        (sum_clean, true)
    };

    let body_clean = sanitize_history_display_text(&item.body, HISTORY_BODY_MAX_CHARS);
    let body_text = if body_clean.is_empty() {
        None
    } else {
        Some(body_clean)
    };

    DisplayHistoryRow {
        app_text,
        app_is_user,
        summary_text,
        summary_is_user,
        body_text,
    }
}

/// Filter notification history rows case-insensitively across app name, summary, and body.
pub(super) fn filter_history_rows<'a>(
    rows: &'a [NotificationRow],
    query: &str,
) -> Vec<&'a NotificationRow> {
    let q_trim = query.trim().to_lowercase();
    rows.iter()
        .filter(|r| {
            if q_trim.is_empty() {
                return true;
            }
            r.app_name.to_lowercase().contains(&q_trim)
                || r.summary.to_lowercase().contains(&q_trim)
                || r.body.to_lowercase().contains(&q_trim)
        })
        .collect()
}

/// Format a SQLite history read error with bounded whitespace-first Bidi/control sanitization.
pub(super) fn format_history_error_text(err: &str, loc: UiLocale) -> String {
    let base = tr(
        loc,
        "读取本地 SQLite 通知历史失败",
        "Failed reading local SQLite notification history",
    );
    let clean = sanitize_history_display_text(err, HISTORY_ERROR_MAX_CHARS);
    if clean.is_empty() {
        base.to_string()
    } else {
        format!("{base} ({clean})")
    }
}

/// Format a test-notification dispatch error with bounded whitespace-first Bidi/control
/// sanitization.
pub(super) fn format_test_send_error_text(err: &str, loc: UiLocale) -> String {
    let base = tr(
        loc,
        "发送测试通知失败：未检测到可用的桌面通知服务",
        "Failed sending test notification: no notification daemon available",
    );
    let clean = sanitize_history_display_text(err, HISTORY_ERROR_MAX_CHARS);
    if clean.is_empty() {
        base.to_string()
    } else {
        format!("{base} ({clean})")
    }
}

/// Map the test notification urgency dropdown selection index to freedesktop urgency byte.
pub(super) const fn urgency_from_dropdown_index(idx: u32) -> u8 {
    match idx {
        0 => 0_u8,
        2 => 2_u8,
        _ => 1_u8,
    }
}
