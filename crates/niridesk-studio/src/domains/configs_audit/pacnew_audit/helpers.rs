//! Pure formatting, badge mapping, deep-link resolution, and single-language sanitization
//! helpers for Domain 10 Sub-Tab 3 (`"audit"`).

use niridesk_design::{
    UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy,
};
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{AuditSeverity, HealthAuditItem, PacFileEntry, PacFileKind};

use crate::domains::BadgeKind;
use crate::domains::home_dashboard::deep_link_for_audit_item;

/// Resolve the exact `(StudioTab, card_id)` jump target for an audit row when non-OK (`Warn`/`Error`).
pub(in super::super) fn audit_row_jump_target(
    item: &HealthAuditItem,
) -> Option<(StudioTab, &'static str)> {
    (item.severity != AuditSeverity::Ok).then(|| deep_link_for_audit_item(item))
}

pub(in super::super) fn severity_badge_copy(
    sev: AuditSeverity,
    loc: UiLocale,
) -> (&'static str, BadgeKind) {
    match (sev, loc) {
        (AuditSeverity::Ok, UiLocale::ZhCn) => ("正常", BadgeKind::Ok),
        (AuditSeverity::Warn, UiLocale::ZhCn) => ("提示", BadgeKind::Warn),
        (AuditSeverity::Error, UiLocale::ZhCn) => ("异常", BadgeKind::Err),
        (AuditSeverity::Ok, UiLocale::EnUs) => ("OK", BadgeKind::Ok),
        (AuditSeverity::Warn, UiLocale::EnUs) => ("Warning", BadgeKind::Warn),
        (AuditSeverity::Error, UiLocale::EnUs) => ("Error", BadgeKind::Err),
    }
}

/// Upper scalar cap matching `niridesk-sys` `MAX_AUDIT_TEXT_CHARS` so long valid audit
/// descriptions stay intact while hostile payloads stay bounded.
const AUDIT_TEXT_MAX_CHARS: usize = 1024;

/// Guarantee every dynamic audit string (which may embed raw PCI ID database strings or
/// `"unknown"`) is free of C0/C1 controls and the canonical 17 Bidi/invisible format chars
/// (collapsing Unicode whitespace before control stripping) and passes
/// `validate_single_language_copy`.
pub(in super::super) fn sanitize_audit_text(
    raw: &str,
    fallback_zh: &str,
    fallback_en: &str,
    loc: UiLocale,
) -> String {
    let clean = sanitize_pacnew_display_text(raw, AUDIT_TEXT_MAX_CHARS);
    if clean.is_empty() {
        return String::new();
    }
    match loc {
        UiLocale::EnUs => {
            if !contains_cjk(&clean)
                && validate_single_language_copy(DesignLocale::EnUs, &clean).is_ok()
            {
                clean
            } else {
                sanitize_pacnew_display_text(fallback_en, AUDIT_TEXT_MAX_CHARS)
            }
        }
        UiLocale::ZhCn => {
            if validate_single_language_copy(DesignLocale::ZhCn, &clean).is_ok() {
                return clean;
            }
            let normalized = sanitize_pacnew_display_text(
                &clean
                    .replace("Intel Corporation", "Intel")
                    .replace("Graphics", "图形核心")
                    .replace("Device", "设备")
                    .replace("Corporation", "")
                    .replace("unknown", "未知"),
                AUDIT_TEXT_MAX_CHARS,
            );
            if validate_single_language_copy(DesignLocale::ZhCn, &normalized).is_ok() {
                normalized
            } else {
                sanitize_pacnew_display_text(fallback_zh, AUDIT_TEXT_MAX_CHARS)
            }
        }
    }
}

pub(in super::super) fn format_pac_count_badge(count: usize, loc: UiLocale) -> (String, BadgeKind) {
    if count == 0 {
        (
            tr(loc, "0 项待处理", "0 Pending").to_string(),
            BadgeKind::Ok,
        )
    } else if loc.is_zh() {
        (format!("{count} 项待处理"), BadgeKind::Warn)
    } else {
        (format!("{count} Pending"), BadgeKind::Warn)
    }
}

pub(in super::super) fn format_pac_kind_badge(kind: PacFileKind) -> &'static str {
    kind.suffix()
}

pub(in super::super) const PAC_ERROR_MAX_CHARS: usize = 240;
pub(in super::super) const PAC_PATH_MAX_CHARS: usize = 256;

/// Re-exported canonical single-line sanitizer for untrusted paths and backend/Polkit errors
/// displayed in GTK labels, tooltips, dialogs, and toasts.
pub(in super::super) use crate::domains::sanitize::sanitize_single_line as sanitize_pacnew_display_text;

pub(in super::super) fn format_pac_status_badge(
    entry: &PacFileEntry,
    loc: UiLocale,
) -> (&'static str, BadgeKind) {
    if entry.is_sensitive_auth {
        (
            tr(loc, "敏感认证保护", "Protected Auth"),
            BadgeKind::Err,
        )
    } else if entry.requires_root_read {
        (
            tr(loc, "需管理员读取", "Root Read Needed"),
            BadgeKind::Warn,
        )
    } else if entry.identical {
        (tr(loc, "内容一致", "Identical"), BadgeKind::Ok)
    } else if !entry.live_exists {
        (tr(loc, "现行配置缺失", "Live Missing"), BadgeKind::Warn)
    } else {
        (tr(loc, "存在差异", "Differs"), BadgeKind::Warn)
    }
}
