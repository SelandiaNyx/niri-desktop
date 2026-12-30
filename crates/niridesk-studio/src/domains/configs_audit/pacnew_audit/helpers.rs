//! Pure formatting, badge mapping, deep-link resolution, and single-language sanitization
//! helpers for Domain 10 Sub-Tab 3 (`"audit"`).

use niridesk_design::{UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{AuditSeverity, HealthAuditItem, PacFileAccess, PacFileEntry, PacFileKind};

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
            tr(loc, "未发现候选文件", "No files found").to_string(),
            BadgeKind::Ok,
        )
    } else if loc.is_zh() {
        (format!("{count} 个候选文件"), BadgeKind::Warn)
    } else if count == 1 {
        ("1 candidate".into(), BadgeKind::Warn)
    } else {
        (format!("{count} candidates"), BadgeKind::Warn)
    }
}

pub(in super::super) fn format_pac_kind_badge(kind: PacFileKind) -> &'static str {
    kind.suffix()
}

#[cfg(test)]
pub(in super::super) const PAC_ERROR_MAX_CHARS: usize = 240;
pub(in super::super) const PAC_PATH_MAX_CHARS: usize = 256;

/// Re-exported canonical single-line sanitizer for untrusted paths and backend/Polkit errors
/// displayed in GTK labels, tooltips, dialogs, and toasts.
pub(in super::super) use crate::domains::sanitize::sanitize_single_line as sanitize_pacnew_display_text;

pub(in super::super) fn format_pac_status_badge(
    entry: &PacFileEntry,
    loc: UiLocale,
) -> (&'static str, BadgeKind) {
    match entry.access {
        PacFileAccess::Protected => (
            tr(loc, "敏感项，仅读取名称", "Protected · name only"),
            BadgeKind::Warn,
        ),
        PacFileAccess::Unavailable => (tr(loc, "不可安全读取", "Unavailable"), BadgeKind::Warn),
        PacFileAccess::Compare => (tr(loc, "尚未对比", "Not compared"), BadgeKind::Neutral),
        PacFileAccess::CandidateOnly => (
            tr(loc, "现行配置缺失", "Live file missing"),
            BadgeKind::Warn,
        ),
    }
}
