//! Pure single-language copy formatters and display sanitization helpers for
//! `"configs-portable-bundle"`.
//!
//! - **Owns**: category badge copy, preview summary copy, sanitized localized error formatters,
//!   and [`sanitize_bundle_display_text`] (strips C0/C1 control chars and Unicode Bidi controls).
//! - **Does NOT own**: GTK widget construction (`widgets_and_export.rs`), async wiring
//!   (`preview_and_import.rs`), or archive filesystem I/O (`niridesk-sys`).
//! - **Safety**: Pure, side-effect-free, zero `unsafe`, zero panicking paths, bounded outputs.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::PortableFileCategory;

use crate::i18n_helpers::format_bytes_compact;

/// Maximum displayed character count (including trailing `'…'`) for archive/entry paths.
pub(super) const BUNDLE_PATH_MAX_CHARS: usize = 160;
/// Maximum displayed character count (including trailing `'…'`) for bundle error strings.
pub(super) const BUNDLE_ERROR_MAX_CHARS: usize = 240;

/// Returns `true` for Unicode Bidi overrides, isolates, directional marks, and invisible format
/// chars that can spoof visual order inside GTK labels, tooltips, or toast notifications.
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

/// Sanitize untrusted archive paths or backend errors before placing them in single-line GTK
/// labels, tooltips, or toasts.
///
/// - Strips Unicode Bidi/invisible format characters (`U+061C`, `U+200B..=U+200F`,
///   `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`) and control characters (`\r`, `\n`,
///   `\0`, C0/C1).
/// - Collapses whitespace runs into a single ASCII space and trims leading/trailing spaces.
/// - Truncates to `max_chars` Unicode scalar values ending with `'…'`, trimming any trailing
///   space immediately before `'…'`.
pub(super) fn sanitize_bundle_display_text(raw: &str, max_chars: usize) -> String {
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

pub(in crate::domains::configs_audit) fn format_bundle_category_badge(
    cat: Option<PortableFileCategory>,
    loc: UiLocale,
) -> &'static str {
    match cat {
        Some(PortableFileCategory::NiriConfig) => tr(loc, "Niri 配置", "Niri KDL"),
        Some(PortableFileCategory::DesktopConfig) => tr(loc, "桌面偏好", "Desktop Config"),
        Some(PortableFileCategory::NiriDeskState) => tr(loc, "系统状态", "Studio State"),
        None => tr(loc, "清单文件", "Manifest"),
    }
}

pub(in crate::domains::configs_audit) fn format_bundle_preview_summary(
    count: usize,
    total_bytes: u64,
    has_kdl: bool,
    loc: UiLocale,
) -> String {
    let size_str = format_bytes_compact(total_bytes);
    match (loc, has_kdl) {
        (UiLocale::ZhCn, true) => {
            format!("已校验迁移包清单：包含 {count} 份可移植配置（共 {size_str}），导入前将自动校验 Niri KDL 语法。")
        }
        (UiLocale::ZhCn, false) => {
            format!("已校验迁移包清单：包含 {count} 份可移植配置（共 {size_str}）。")
        }
        (UiLocale::EnUs, true) => {
            format!("Verified bundle manifest: {count} portable files ({size_str}); bundled Niri KDL will be validated before applying.")
        }
        (UiLocale::EnUs, false) => {
            format!("Verified bundle manifest: {count} portable files ({size_str}).")
        }
    }
}

pub(super) fn format_bundle_export_error(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_bundle_display_text(err, BUNDLE_ERROR_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => format!("导出迁移包失败：{safe}"),
        UiLocale::EnUs => format!("Failed exporting bundle: {safe}"),
    }
}

pub(super) fn format_bundle_preview_error(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_bundle_display_text(err, BUNDLE_ERROR_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => format!("安全校验已拦截该压缩包：{safe}"),
        UiLocale::EnUs => format!("Bundle rejected by safety audit: {safe}"),
    }
}

pub(super) fn format_bundle_import_error(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_bundle_display_text(err, BUNDLE_ERROR_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => format!("导入未应用（已安全拦截或回滚）：{safe}"),
        UiLocale::EnUs => format!("Import aborted cleanly (no changes applied): {safe}"),
    }
}
