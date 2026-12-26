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

/// Guarantee every dynamic audit string (which may embed raw PCI ID database strings or
/// `"unknown"`) passes `validate_single_language_copy`.
pub(in super::super) fn sanitize_audit_text(
    raw: &str,
    fallback_zh: &str,
    fallback_en: &str,
    loc: UiLocale,
) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match loc {
        UiLocale::EnUs => {
            if !contains_cjk(trimmed)
                && validate_single_language_copy(DesignLocale::EnUs, trimmed).is_ok()
            {
                trimmed.to_string()
            } else {
                fallback_en.to_string()
            }
        }
        UiLocale::ZhCn => {
            if validate_single_language_copy(DesignLocale::ZhCn, trimmed).is_ok() {
                return trimmed.to_string();
            }
            let normalized = trimmed
                .replace("Intel Corporation", "Intel")
                .replace("Graphics", "图形核心")
                .replace("Device", "设备")
                .replace("Corporation", "")
                .replace("unknown", "未知");
            if validate_single_language_copy(DesignLocale::ZhCn, &normalized).is_ok() {
                normalized
            } else {
                fallback_zh.to_string()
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

/// Returns `true` for the canonical 17 Unicode invisible/Bidi/BOM/ZWSP format characters.
const fn is_bidi_or_invisible_char(c: char) -> bool {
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

/// Sanitize untrusted paths or backend/Polkit errors for single-line GTK labels, tooltips,
/// dialogs, and toasts. Collapses whitespace before stripping remaining C0/C1 controls so tokens
/// never glue together, strips all 17 canonical Bidi/zero-width/BOM chars, and bounds output to
/// `max_chars` Unicode scalar values ending with `'…'`.
pub(in super::super) fn sanitize_pacnew_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut prev_space = true;
    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if is_bidi_or_invisible_char(c) || c.is_control() {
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
    let mut truncated: String = cleaned.chars().take(max_chars.saturating_sub(1)).collect();
    while truncated.ends_with(' ') {
        truncated.pop();
    }
    truncated.push('…');
    truncated
}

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
