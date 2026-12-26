//! Display-only Unicode Bidi/control sanitization and localized status formatters for
//! `zram_maint::card`.
//!
//! - **What this file owns**:
//!   - Whitespace-first Unicode Bidi/control stripping for backend device names, ZRAM config
//!     expressions, compression algorithm names, and probe error messages.
//!   - Pure localized formatting helpers for header badges, readout tiles, maintenance guard
//!     badges, and probe error banners/toasts.
//! - **Explicitly does NOT own**: GTK widgets (`readout`, `controls`), async probing (`status`),
//!   or Polkit execution (`super::super::zram_actions`).
//! - **Safety & degradation boundaries**: Pure, host-independent helpers using UTF-8 scalar
//!   truncation (zero byte-slicing, zero panics, zero `.unwrap()`/`.expect()`).

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::PowerHardwareStatus;

use crate::domains::BadgeKind;

/// Maximum Unicode scalar values shown for device names, size expressions, or algorithms.
pub(super) const MAX_ZRAM_FIELD_CHARS: usize = 64;
/// Maximum Unicode scalar values shown for probe error messages in labels and toasts.
pub(super) const MAX_ERROR_DISPLAY_CHARS: usize = 160;

/// Detect Unicode Bidi overrides/isolates, directional marks, and invisible zero-width chars.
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

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_none() {
        return prefix;
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = prefix.chars().take(max_chars - 1).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

/// Sanitize untrusted single-line backend text for safe display in GTK labels and toasts.
///
/// Whitespace collapsing intentionally runs *before* `is_control()` so `\t`, `\r`, and `\n`
/// become single word-separating spaces instead of gluing adjacent tokens together.
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut pending_space = false;

    for ch in raw.chars() {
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

    truncate_chars(&out, max_chars)
}

/// Compute the header ZRAM badge severity and single-language label.
pub(super) fn format_zram_badge(
    st: &PowerHardwareStatus,
    gen_ok: bool,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    if !gen_ok && !st.zram_active {
        (BadgeKind::Warn, tr(loc, "未安装生成器", "Generator Missing"))
    } else if st.zram_active {
        (BadgeKind::Ok, tr(loc, "已激活", "Active"))
    } else {
        (BadgeKind::Neutral, tr(loc, "未激活", "Inactive"))
    }
}

/// Format the active ZRAM device readout with Bidi/control sanitization on device paths.
pub(super) fn format_zram_device_text(
    st: &PowerHardwareStatus,
    zram_devs: &[String],
    loc: UiLocale,
) -> String {
    if !st.zram_active {
        return tr(loc, "未运行", "Inactive").to_string();
    }
    let clean_devs: Vec<String> = zram_devs
        .iter()
        .map(|d| sanitize_display_text(d, MAX_ZRAM_FIELD_CHARS))
        .filter(|d| !d.is_empty())
        .collect();
    if clean_devs.is_empty() {
        tr(loc, "已激活压缩交换", "Active (ZRAM swap)").to_string()
    } else {
        match loc {
            UiLocale::ZhCn => format!("已挂载 {}", clean_devs.join(", ")),
            UiLocale::EnUs => format!("Active ({})", clean_devs.join(", ")),
        }
    }
}

/// Format the ZRAM size rule readout with Bidi/control sanitization and empty fallback.
pub(super) fn format_zram_expr_text(st: &PowerHardwareStatus, loc: UiLocale) -> String {
    let clean = sanitize_display_text(&st.zram_size_expr, MAX_ZRAM_FIELD_CHARS);
    if clean.is_empty() {
        tr(loc, "未配置", "Not configured").to_string()
    } else {
        clean
    }
}

/// Format the ZRAM compression algorithm readout with Bidi/control sanitization and fallback.
pub(super) fn format_zram_algo_text(st: &PowerHardwareStatus, loc: UiLocale) -> String {
    let clean = sanitize_display_text(&st.zram_algo, MAX_ZRAM_FIELD_CHARS);
    if clean.is_empty() {
        tr(loc, "未配置", "Not configured").to_string()
    } else {
        clean
    }
}

/// Compute badge state and single-language label for a maintenance guard row.
pub(super) fn format_maint_badge(
    active: bool,
    active_zh: &'static str,
    active_en: &'static str,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    if active {
        (BadgeKind::Ok, tr(loc, active_zh, active_en))
    } else {
        (BadgeKind::Neutral, tr(loc, "未启用", "Inactive"))
    }
}

/// Format a sanitized probe failure message suitable for the footer label and toast.
pub(super) fn format_probe_error_msg(err: &str, loc: UiLocale) -> String {
    let clean = sanitize_display_text(err, MAX_ERROR_DISPLAY_CHARS);
    if clean.is_empty() {
        return tr(
            loc,
            "探测 ZRAM 与维护服务状态失败。",
            "Failed probing ZRAM & maintenance status.",
        )
        .to_string();
    }
    match loc {
        UiLocale::ZhCn => format!("探测 ZRAM 与维护服务状态失败：{clean}"),
        UiLocale::EnUs => format!("Failed probing ZRAM & maintenance status: {clean}"),
    }
}
