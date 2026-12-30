//! Plain labels and inventory limits. File access belongs to the reviewed backend.

use niridesk_design::{UiLocale as DesignLocale, contains_cjk, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::ConfigSnapshotMeta;

use crate::domains::sanitize::is_bidi_or_invisible_format;

pub(super) const INITIAL_SNAPSHOT_CAP: usize = 12;
pub(in crate::domains::configs_audit::backup_reset) const INITIAL_BACKUP_CAP: usize = 40;
pub(in crate::domains::configs_audit::backup_reset) const MAX_FETCH_BACKUPS: usize = 1000;
const MAX_SNAPSHOT_LABEL_CHARS: usize = 120;
pub(in crate::domains::configs_audit::backup_reset) const MAX_SNAPSHOT_ERROR_CHARS: usize = 240;

fn is_bidi_invisible_or_control(ch: char) -> bool {
    ch.is_control() || is_bidi_or_invisible_format(ch)
}

/// Re-exported canonical single-line sanitizer for untrusted snapshot labels and backend errors.
pub(in crate::domains::configs_audit::backup_reset) use crate::domains::sanitize::sanitize_single_line as sanitize_snapshot_display;

/// Sanitize a user-provided snapshot label: collapse Unicode whitespace runs (including CR/LF/TAB,
/// VT, FF, and NEL before control filtering, matching `niridesk_sys::text_sanitize::sanitize_single_line`),
/// strip the canonical 17 invisible/Bidi/BOM/ZWSP and remaining control characters, cap at 120 Unicode
/// chars (without ellipsis for stored labels), and supply a localized fallback when empty.
pub(super) fn sanitize_snapshot_label(raw: &str, loc: UiLocale) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut char_count = 0usize;
    for ch in raw.chars() {
        // Check whitespace BEFORE is_control() so CR/LF/TAB/VT/FF/NEL act as word separators.
        if ch.is_whitespace() {
            if !prev_ws {
                if char_count >= MAX_SNAPSHOT_LABEL_CHARS {
                    break;
                }
                out.push(' ');
                char_count += 1;
                prev_ws = true;
            }
            continue;
        }
        if is_bidi_invisible_or_control(ch) {
            continue;
        }
        if char_count >= MAX_SNAPSHOT_LABEL_CHARS {
            break;
        }
        out.push(ch);
        char_count += 1;
        prev_ws = false;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    if !out.is_empty() {
        out
    } else if loc.is_zh() {
        "手动创建快照".to_string()
    } else {
        "Manual Snapshot".to_string()
    }
}

pub(in crate::domains::configs_audit) fn localize_snapshot_title(
    snap: &ConfigSnapshotMeta,
    idx: usize,
    loc: UiLocale,
) -> String {
    let clean = sanitize_snapshot_display(&snap.label, MAX_SNAPSHOT_LABEL_CHARS);
    match loc {
        UiLocale::ZhCn => {
            if !clean.is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, &clean).is_ok()
            {
                clean
            } else {
                format!("配置恢复快照 #{:02}", idx.saturating_add(1))
            }
        }
        UiLocale::EnUs => {
            if !clean.is_empty()
                && !contains_cjk(&clean)
                && validate_single_language_copy(DesignLocale::EnUs, &clean).is_ok()
            {
                clean
            } else {
                format!("Recovery Snapshot #{:02}", idx.saturating_add(1))
            }
        }
    }
}
