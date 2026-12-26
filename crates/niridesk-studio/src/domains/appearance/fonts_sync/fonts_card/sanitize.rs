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

/// Returns `true` for Unicode Bidi override/isolate/mark and zero-width format characters that
/// can reorder or hide glyphs in single-line GTK labels.
fn is_bidi_or_invisible_format(ch: char) -> bool {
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

/// Sanitize untrusted external display text with bounded allocation:
/// 1. Collapse `\r`, `\n`, `\t`, and any Unicode whitespace into a single ASCII `' '` first.
/// 2. Drop remaining control characters and Bidi/zero-width format characters.
/// 3. Truncate to `max_chars` (reserving `'…'` when truncated).
pub(in crate::domains::appearance::fonts_sync) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse whitespace BEFORE is_control() so line breaks/tabs separate tokens cleanly
        // instead of silently fusing adjacent words.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(ch);
        out_len += 1;
    }

    if truncated {
        while out_len >= max_chars && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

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
