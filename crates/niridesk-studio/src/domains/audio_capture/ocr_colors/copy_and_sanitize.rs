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

/// Re-export canonical single-line sanitizer for OCR/picker labels, tooltips, and toasts.
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_ocr_display_text;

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

/// No claim about installed language packs is made from a binary lookup.
pub(super) fn ocr_engine_tooltip(native: bool, loc: UiLocale) -> &'static str {
    if native {
        tr(
            loc,
            "在本机识别一次框选的内容",
            "Recognize a single selection on this device",
        )
    } else {
        tr(
            loc,
            "缺少截图助手，无法框选",
            "Screen selection requires the capture helper",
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

/// A missing helper blocks both modes. Text and barcode readers are independent.
pub(super) fn format_ocr_engine_badge(
    capture: bool,
    text: bool,
    code: bool,
    locale: UiLocale,
) -> (BadgeKind, &'static str) {
    match (capture, text, code) {
        (false, _, _) => (
            BadgeKind::Warn,
            tr(locale, "缺少截图助手", "Capture unavailable"),
        ),
        (true, true, true) => (BadgeKind::Ok, tr(locale, "识字和扫码", "Text and codes")),
        (true, true, false) => (BadgeKind::Accent, tr(locale, "仅识字", "Text only")),
        (true, false, true) => (BadgeKind::Accent, tr(locale, "仅扫码", "Codes only")),
        (true, false, false) => (
            BadgeKind::Warn,
            tr(locale, "缺少识别组件", "Readers missing"),
        ),
    }
}
