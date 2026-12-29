//! Finite-safe preview math and bilingual feedback. No access decisions
//! or hardware commands are part of the local lighting preview.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{RgbColor, RgbError, RgbMode};

use crate::domains::display_input::apps_peripherals::rgb_helpers::{
    ArgbColorSource, format_rgb_error_copy, format_rgb_mode_label,
};
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_ene_display_text;

/// Default motherboard ARGB brightness percentage on initial load and non-finite fallback.
pub(super) const DEFAULT_ENE_BRIGHTNESS: u8 = 80;
/// Fixed neutral warm-white preset color that ignores dynamic theme accent updates.
pub(super) const WARM_WHITE_COLOR: RgbColor = RgbColor::new(0xF4, 0xF4, 0xF0);
/// Maximum character count (including trailing `'…'`) for hex color badge text.
pub(super) const ENE_HEX_MAX_CHARS: usize = 16;
/// Maximum character count (including trailing `'…'`) for error feedback/toast payloads.
pub(super) const ENE_ERROR_MAX_CHARS: usize = 200;

/// The swatch is a static brightness sample. Breathing mode uses its peak
/// brightness, so it requires neither a timer nor a continuous frame clock.
pub(super) fn preview_color(color: RgbColor, mode: RgbMode, brightness: u8) -> RgbColor {
    let off = RgbColor::new(0, 0, 0);
    if mode == RgbMode::Off {
        off
    } else {
        color.scale_brightness(brightness.min(100)).unwrap_or(off)
    }
}

/// Convert a GTK slider `f64` value to `0..=100` percentage with a finite guard.
///
/// Non-finite values (`NaN`, `+inf`, `-inf`) preserve `fallback` (clamped to `0..=100`) instead of
/// producing undefined float-to-int saturation surprises.
pub(super) fn clamp_brightness_pct(raw: f64, fallback: u8) -> u8 {
    if !raw.is_finite() {
        return fallback.min(100);
    }
    raw.round().clamp(0.0, 100.0) as u8
}

/// Normalize an 8-bit RGB channel into a finite `0.0..=1.0` Cairo color component.
pub(super) fn rgb_channel_unit(channel: u8) -> f64 {
    (f64::from(channel) / 255.0).clamp(0.0, 1.0)
}

/// Compute the filled interior extent of the color swatch rectangle with a minimum floor of `2.0`.
pub(super) fn swatch_inner_extent(size: i32) -> f64 {
    let raw = f64::from(size) - 2.0;
    if raw.is_finite() { raw.max(2.0) } else { 2.0 }
}

/// Compute the outer border extent of the color swatch rectangle with a minimum floor of `2.0`.
pub(super) fn swatch_border_extent(size: i32) -> f64 {
    let raw = f64::from(size) - 1.0;
    if raw.is_finite() { raw.max(2.0) } else { 2.0 }
}

/// Dim the brightness slider when lighting is explicitly turned off.
pub(super) const fn brightness_scale_opacity(mode: RgbMode) -> f64 {
    if matches!(mode, RgbMode::Off) {
        0.5
    } else {
        1.0
    }
}

/// Promote [`RgbMode::Off`] to [`RgbMode::Static`] when clicking Sync Theme Accent so syncing
/// visibly lights the motherboard headers.
pub(super) const fn effective_sync_mode(req_mode: RgbMode) -> RgbMode {
    if matches!(req_mode, RgbMode::Off) {
        RgbMode::Static
    } else {
        req_mode
    }
}

/// Resolve the active swatch color for an explicit user selection of `source`.
pub(super) const fn color_for_source(
    source: ArgbColorSource,
    accent: RgbColor,
    secondary: RgbColor,
) -> RgbColor {
    match source {
        ArgbColorSource::ThemeAccent => accent,
        ArgbColorSource::ThemeSecondary => secondary,
        ArgbColorSource::WarmWhite => WARM_WHITE_COLOR,
    }
}

/// Resolve a live theme-change color update, returning `None` when fixed warm white is active.
pub(super) const fn theme_color_for_source(
    source: ArgbColorSource,
    accent: RgbColor,
    secondary: RgbColor,
) -> Option<RgbColor> {
    match source {
        ArgbColorSource::ThemeAccent => Some(accent),
        ArgbColorSource::ThemeSecondary => Some(secondary),
        ArgbColorSource::WarmWhite => None,
    }
}

/// Human-readable result of selecting the current theme color.
pub(super) fn format_sync_success_copy(
    accent_hex: &str,
    mode: RgbMode,
    brightness: u8,
    loc: UiLocale,
) -> String {
    let safe_hex = sanitize_ene_display_text(accent_hex, ENE_HEX_MAX_CHARS);
    let safe_br = brightness.min(100);
    let mode_lbl = format_rgb_mode_label(mode, loc);
    match (safe_hex.is_empty(), loc) {
        (true, UiLocale::ZhCn) => format!("主题色预览（{mode_lbl}，亮度 {safe_br}%）。"),
        (true, UiLocale::EnUs) => {
            format!("Theme preview ({mode_lbl}, {safe_br}% brightness).")
        }
        (false, UiLocale::ZhCn) => {
            format!("主题色预览 {safe_hex}（{mode_lbl}，亮度 {safe_br}%）。")
        }
        (false, UiLocale::EnUs) => {
            format!("Theme preview {safe_hex} ({mode_lbl}, {safe_br}% brightness).")
        }
    }
}

/// Report the dry-run output color and brightness.
pub(super) fn format_apply_success_copy(
    mode: RgbMode,
    color_hex: &str,
    brightness: u8,
    loc: UiLocale,
) -> String {
    let safe_hex = sanitize_ene_display_text(color_hex, ENE_HEX_MAX_CHARS);
    let safe_br = brightness.min(100);
    let mode_lbl = format_rgb_mode_label(mode, loc);
    match (mode, safe_hex.is_empty(), loc) {
        (RgbMode::Off, _, UiLocale::ZhCn) => "预览 · 关闭".to_string(),
        (RgbMode::Off, _, UiLocale::EnUs) => "Preview · Off".to_string(),
        (_, true, UiLocale::ZhCn) => {
            format!("输出预览 · {mode_lbl} · 亮度 {safe_br}%。")
        }
        (_, true, UiLocale::EnUs) => {
            format!("Preview · {mode_lbl} · {safe_br}% brightness.")
        }
        (_, false, UiLocale::ZhCn) => {
            format!("输出预览 · {mode_lbl} · {safe_hex} · 亮度 {safe_br}%。")
        }
        (_, false, UiLocale::EnUs) => {
            format!("Preview · {mode_lbl} · {safe_hex} · {safe_br}% brightness.")
        }
    }
}

/// Format an [`RgbError`] for display inside single-line GTK labels and toasts with Bidi/control
/// sanitization and a localized non-empty fallback.
pub(super) fn format_sanitized_rgb_error(err: &RgbError, loc: UiLocale) -> String {
    let sanitized =
        sanitize_ene_display_text(&format_rgb_error_copy(err, loc), ENE_ERROR_MAX_CHARS);
    if sanitized.is_empty() {
        tr(loc, "硬件操作失败。", "Hardware operation failed.").to_string()
    } else {
        sanitized
    }
}
