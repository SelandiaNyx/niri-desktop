//! Pure text sanitization, finite size clamps, and single-language display formatters for Card
//! `"appearance-fonts-themes"`.
//!
//! - **What this file owns**: Whitespace-first Bidi/control stripping for Fontconfig family names,
//!   XDG icon/cursor theme IDs, comments, and filesystem paths; finite/bounded clamping for font
//!   point sizes (`6..=48`) and cursor pixel sizes (`16..=96`); pure badge/summary text builders;
//!   and the read-only sensitivity predicate.
//! - **Explicitly does NOT own**: GTK widget creation, async probing, or write validation in
//!   `niridesk-sys`.
//! - **Safety invariant**: Unicode whitespace (including `\r`, `\n`, `\t`, NBSP) is collapsed to a
//!   single ASCII `' '` *before* `char::is_control()` runs, preventing adjacent tokens from fusing
//!   into spoofed identifiers.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::BadgeKind;

/// Minimum UI/monospace font size in points supported by GTK settings and Pango previews.
pub(super) const FONT_SIZE_MIN_PT: u32 = 6;
/// Maximum UI/monospace font size in points supported by GTK settings and Pango previews.
pub(super) const FONT_SIZE_MAX_PT: u32 = 48;
/// Minimum XCursor pixel size aligned with `niridesk_sys::validate_cursor_size`.
pub(super) const CURSOR_SIZE_MIN_PX: u32 = 16;
/// Maximum XCursor pixel size aligned with `niridesk_sys::validate_cursor_size`.
pub(super) const CURSOR_SIZE_MAX_PX: u32 = 96;

/// Character cap for single-line font family and theme ID badges.
pub(in crate::domains::appearance::fonts_sync) const MAX_DISPLAY_TEXT_CHARS: usize = 96;
/// Character cap for icon theme comment and path metadata captions.
pub(in crate::domains::appearance::fonts_sync) const MAX_META_TEXT_CHARS: usize = 160;

/// Re-export canonical whitespace-first Bidi/control single-line sanitizer for display text.
pub(in crate::domains::appearance::fonts_sync) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text;

/// Clamp an integer font size in points strictly into [`FONT_SIZE_MIN_PT`]..=[`FONT_SIZE_MAX_PT`].
pub(super) fn clamp_font_size_pt(size_pt: u32) -> u32 {
    size_pt.clamp(FONT_SIZE_MIN_PT, FONT_SIZE_MAX_PT)
}

/// Clamp a floating-point font size into [`FONT_SIZE_MIN_PT`]..=[`FONT_SIZE_MAX_PT`], falling back
/// to a clamped `fallback_pt` for `NaN`, `+inf`, or `-inf`.
pub(in crate::domains::appearance::fonts_sync) fn clamp_font_size_f64(raw: f64, fallback_pt: u32) -> u32 {
    if !raw.is_finite() {
        return clamp_font_size_pt(fallback_pt);
    }
    raw.round()
        .clamp(f64::from(FONT_SIZE_MIN_PT), f64::from(FONT_SIZE_MAX_PT)) as u32
}

/// Clamp an integer cursor pixel size strictly into [`CURSOR_SIZE_MIN_PX`]..=[`CURSOR_SIZE_MAX_PX`].
pub(super) fn clamp_cursor_size_px(size_px: u32) -> u32 {
    size_px.clamp(CURSOR_SIZE_MIN_PX, CURSOR_SIZE_MAX_PX)
}

/// Clamp a floating-point cursor pixel size into [`CURSOR_SIZE_MIN_PX`]..=[`CURSOR_SIZE_MAX_PX`],
/// falling back to a clamped `fallback_px` for `NaN`, `+inf`, or `-inf`.
pub(in crate::domains::appearance::fonts_sync) fn clamp_cursor_size_f64(raw: f64, fallback_px: u32) -> u32 {
    if !raw.is_finite() {
        return clamp_cursor_size_px(fallback_px);
    }
    raw.round()
        .clamp(f64::from(CURSOR_SIZE_MIN_PX), f64::from(CURSOR_SIZE_MAX_PX)) as u32
}

/// Determine whether an apply button should be interactive.
pub(super) fn effective_apply_sensitive(read_only_mode: bool, item_count: usize) -> bool {
    !read_only_mode && item_count > 0
}

/// Format the Fontconfig / Nerd Font status badge state and localized label.
pub(super) fn format_nerd_badge_state(
    fontconfig_available: bool,
    has_nerd_font: bool,
    nerd_count: usize,
    loc: UiLocale,
) -> (BadgeKind, String) {
    if !fontconfig_available {
        (
            BadgeKind::Warn,
            tr(loc, "Fontconfig 不可用", "Fontconfig Unavailable").to_string(),
        )
    } else if has_nerd_font {
        let txt = match loc {
            UiLocale::ZhCn => format!("Nerd Font 已就绪 ({nerd_count})"),
            UiLocale::EnUs => format!("Nerd Font Ready ({nerd_count})"),
        };
        (BadgeKind::Ok, txt)
    } else {
        (
            BadgeKind::Neutral,
            tr(loc, "未检测到 Nerd Font", "No Nerd Font").to_string(),
        )
    }
}

/// Format the active UI or monospace font badge using sanitized family text and clamped size.
pub(in crate::domains::appearance::fonts_sync) fn format_font_badge_text(family: &str, size_pt: u32, loc: UiLocale) -> String {
    let clean = sanitize_display_text(family, MAX_DISPLAY_TEXT_CHARS);
    if clean.is_empty() {
        tr(loc, "未设置", "Unset").to_string()
    } else {
        format!("{clean} {}", clamp_font_size_pt(size_pt))
    }
}

/// Format the active XDG icon theme badge with Bidi/control sanitization.
pub(in crate::domains::appearance::fonts_sync) fn format_icon_badge_text(theme_id: &str, loc: UiLocale) -> String {
    let clean = sanitize_display_text(theme_id, MAX_DISPLAY_TEXT_CHARS);
    if clean.is_empty() {
        tr(loc, "未设置", "Unset").to_string()
    } else {
        clean
    }
}

/// Format icon theme metadata (`comment (path)` or `path`) with Bidi/control sanitization.
pub(super) fn format_icon_meta_text(comment: Option<&str>, path_display: &str) -> String {
    let clean_path = sanitize_display_text(path_display, MAX_META_TEXT_CHARS);
    let clean_comment = comment
        .map(|c| sanitize_display_text(c, MAX_META_TEXT_CHARS))
        .filter(|c| !c.is_empty());
    match (clean_comment, clean_path.is_empty()) {
        (Some(c), false) => sanitize_display_text(&format!("{c} ({clean_path})"), MAX_META_TEXT_CHARS),
        (Some(c), true) => c,
        (None, false) => clean_path,
        (None, true) => "XDG".to_string(),
    }
}

/// Format the active cursor theme and pixel size badge with Bidi/control sanitization.
pub(in crate::domains::appearance::fonts_sync) fn format_cursor_badge_text(theme_id: &str, size_px: u32) -> String {
    let clean = sanitize_display_text(theme_id, MAX_DISPLAY_TEXT_CHARS);
    let size = clamp_cursor_size_px(size_px);
    if clean.is_empty() {
        format!("{size}px")
    } else {
        format!("{clean} · {size}px")
    }
}

/// Format the discovery count summary caption in pure `zh_CN` or `en_US`.
pub(super) fn format_discovery_summary(
    ui_count: usize,
    mono_count: usize,
    icon_count: usize,
    cursor_count: usize,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!(
            "已发现 {ui_count} 款界面字体、{mono_count} 款等宽字体、{icon_count} 套图标主题与 {cursor_count} 套指针主题。"
        ),
        UiLocale::EnUs => format!(
            "Discovered {ui_count} UI fonts, {mono_count} monospace fonts, {icon_count} icon themes, and {cursor_count} cursor themes."
        ),
    }
}
