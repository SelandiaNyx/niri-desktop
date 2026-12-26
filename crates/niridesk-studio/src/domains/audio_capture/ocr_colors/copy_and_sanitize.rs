//! Pure formatting, clipboard-safe display sanitization, and error/badge helpers for Domain 4
//! sub-tab `"ocr-colors"` (`"capture-ocr-swatches"`).
//!
//! - **What this file owns**:
//!   - [`PickColorErr`] and localized error formatters ([`format_pick_color_error`],
//!     [`format_ocr_error`]).
//!   - [`sanitize_ocr_display_text`] to strip control characters (`\r`, `\n`, `\0`, C0/C1) and
//!     Unicode Bidi formatting controls before placing untrusted OCR/IPC/swatch strings into GTK
//!     labels, tooltips, accessible properties, or toast notifications.
//!   - Single-language badge/tooltip formatters ([`format_swatch_count_badge`],
//!     [`format_ocr_engine_badge`], [`ocr_engine_tooltip`]).
//! - **Does NOT own**: GTK widget construction (`mod.rs`), swatch grid/detail strip
//!   (`swatch_detail.rs`), or signal/async wiring (`wiring.rs`).
//! - **Fault-isolation boundaries**: Pure, side-effect-free functions with zero `unsafe`, zero
//!   panicking paths, and bounded output lengths (`MAX_ERROR_CHARS`, `MAX_HEX_CHARS`,
//!   `MAX_RGB_CSS_CHARS`).

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::BadgeKind;

/// Maximum displayed character count (including trailing `'…'`) for OCR/picker error strings.
pub(super) const MAX_ERROR_CHARS: usize = 240;
/// Maximum displayed character count (including trailing `'…'`) for swatch HEX strings.
pub(super) const MAX_HEX_CHARS: usize = 32;
/// Maximum displayed character count (including trailing `'…'`) for swatch CSS RGB strings.
pub(super) const MAX_RGB_CSS_CHARS: usize = 64;

/// Failure categories returned by the screen color picker workflow.
pub(super) enum PickColorErr {
    Cancelled,
    Failed(String),
}

/// Returns `true` for Unicode Bidi embedding, override, isolate, mark, and invisible format
/// controls that bypass `char::is_control()` and could spoof display order in labels, tooltips, or
/// toasts.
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

/// Sanitize untrusted display text for single-line GTK labels, tooltips, accessible labels, and
/// toasts.
///
/// - Strips Unicode Bidi/invisible format controls (`U+061C`, `U+200B..=U+200F`,
///   `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`).
/// - Collapses all whitespace (including `\r`, `\n`, `\t`, and Unicode spaces) into a single ASCII
///   space and trims leading/trailing whitespace.
/// - Strips `\0` and all remaining C0/C1 control characters (`char::is_control`).
/// - Caps output length at `max_chars` Unicode scalar values, ending with `'…'` when truncated.
///   Valid `#RRGGBB` strings pass through unmodified.
pub(super) fn sanitize_ocr_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    // Start true so leading whitespace is suppressed without a separate trim_start pass.
    let mut prev_space = true;

    for c in raw.chars() {
        if is_bidi_format_char(c) {
            continue;
        }
        if c.is_whitespace() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        cleaned.push(c);
        prev_space = false;
    }

    if cleaned.ends_with(' ') {
        cleaned.pop();
    }

    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }

    let keep = max_chars.saturating_sub(1);
    let mut truncated: String = cleaned.chars().take(keep).collect();
    if truncated.ends_with(' ') {
        truncated.pop();
    }
    truncated.push('…');
    truncated
}

/// Format a localized color-picker error, sanitizing arbitrary failure messages to
/// [`MAX_ERROR_CHARS`] characters.
pub(super) fn format_pick_color_error(err: &PickColorErr, loc: UiLocale) -> String {
    match (err, loc) {
        (PickColorErr::Cancelled, UiLocale::ZhCn) => "已取消屏幕取色。".to_string(),
        (PickColorErr::Cancelled, UiLocale::EnUs) => "Color pick cancelled.".to_string(),
        (PickColorErr::Failed(msg), UiLocale::ZhCn) => {
            let safe = sanitize_ocr_display_text(msg, MAX_ERROR_CHARS);
            format!("屏幕取色失败：{safe}")
        }
        (PickColorErr::Failed(msg), UiLocale::EnUs) => {
            let safe = sanitize_ocr_display_text(msg, MAX_ERROR_CHARS);
            format!("Color pick failed: {safe}")
        }
    }
}

/// Format a localized OCR failure message, sanitizing control/Bidi payloads to
/// [`MAX_ERROR_CHARS`] characters.
pub(super) fn format_ocr_error(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_ocr_display_text(err, MAX_ERROR_CHARS);
    match loc {
        UiLocale::ZhCn => format!("屏幕识字未完成：{safe}"),
        UiLocale::EnUs => format!("Screen OCR failed: {safe}"),
    }
}

/// Localized tooltip describing which OCR backend is active.
pub(super) fn ocr_engine_tooltip(native: bool, loc: UiLocale) -> &'static str {
    if native {
        tr(
            loc,
            "离线屏幕识字 OCR (niridesk-capture)",
            "Offline Screen OCR (niridesk-capture)",
        )
    } else {
        tr(
            loc,
            "离线屏幕识字 OCR (tesseract)",
            "Offline Screen OCR (tesseract)",
        )
    }
}

/// Localized badge text summarizing how many slots of the 24-color ring buffer are populated.
pub(super) fn format_swatch_count_badge(count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("已存 {count} / 24 色"),
        UiLocale::EnUs => format!("{count} / 24 Swatches"),
    }
}

/// Localized badge kind and text reporting OCR engine / language pack readiness.
pub(super) fn format_ocr_engine_badge(
    native_capture: bool,
    has_tesseract: bool,
    has_chi_sim: bool,
    locale: UiLocale,
) -> (BadgeKind, &'static str) {
    match (native_capture, has_tesseract, has_chi_sim) {
        (true, _, true) => (
            BadgeKind::Ok,
            tr(locale, "原生中英双语就绪", "Native ZH+EN Ready"),
        ),
        (true, true, false) => (
            BadgeKind::Ok,
            tr(locale, "原生英文识字就绪", "Native EN Ready"),
        ),
        (true, false, false) => (
            BadgeKind::Ok,
            tr(
                locale,
                "niridesk-capture OCR 就绪",
                "niridesk-capture OCR Ready",
            ),
        ),
        (false, _, true) => (
            BadgeKind::Ok,
            tr(locale, "中英双语包已就绪", "Chinese + English Ready"),
        ),
        (false, true, false) => (
            BadgeKind::Accent,
            tr(locale, "英文识别包已就绪", "English Pack Ready"),
        ),
        (false, false, false) => (
            BadgeKind::Warn,
            tr(locale, "未安装 OCR 语言包", "OCR Language Pack Missing"),
        ),
    }
}
