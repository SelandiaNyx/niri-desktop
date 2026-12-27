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

use crate::domains::sanitize::is_bidi_or_invisible_format;
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_history_display_text;

/// Maximum displayed character count (including trailing `'…'`) for app names.
pub(super) const HISTORY_APP_MAX_CHARS: usize = 80;
/// Maximum displayed character count (including trailing `'…'`) for notification summaries.
pub(super) const HISTORY_SUMMARY_MAX_CHARS: usize = 160;
/// Maximum displayed character count (including trailing `'…'`) for notification bodies.
pub(super) const HISTORY_BODY_MAX_CHARS: usize = 240;
/// Maximum displayed character count (including trailing `'…'`) for backend error details.
pub(super) const HISTORY_ERROR_MAX_CHARS: usize = 200;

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

/// Normalize text for case-insensitive history search using the same whitespace-first collapsing
/// and control/Bidi stripping rules as [`sanitize_history_display_text`], without scalar capping.
fn normalize_filter_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        // Check whitespace BEFORE is_control() so CR/LF/TAB/VT/FF/NEL act as word separators.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out.to_lowercase()
}

/// Filter notification history rows case-insensitively across app name, summary, and body,
/// stripping Bidi/invisible format characters consistently from both query and row fields.
pub(super) fn filter_history_rows<'a>(
    rows: &'a [NotificationRow],
    query: &str,
) -> Vec<&'a NotificationRow> {
    let q_norm = normalize_filter_text(query);
    if q_norm.is_empty() {
        return rows.iter().collect();
    }
    rows.iter()
        .filter(|r| {
            normalize_filter_text(&r.app_name).contains(&q_norm)
                || normalize_filter_text(&r.summary).contains(&q_norm)
                || normalize_filter_text(&r.body).contains(&q_norm)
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
