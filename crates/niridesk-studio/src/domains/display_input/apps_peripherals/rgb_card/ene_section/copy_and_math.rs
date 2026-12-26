//! Pure math guards, display-boundary Bidi sanitization, and localized copy formatters for the
//! ENE MS-ARGB motherboard lighting subsection.
//!
//! What this file owns:
//! - Finite-safe slider/cairo math helpers (`clamp_brightness_pct`, `rgb_channel_unit`,
//!   `swatch_inner_extent`, `swatch_border_extent`, `brightness_scale_opacity`).
//! - Pure state transitions (`is_ene_writable`, `effective_sync_mode`, `color_for_source`,
//!   `theme_color_for_source`).
//! - Whitespace-first bounded Unicode Bidi & control-character sanitization for single-line GTK
//!   labels, badges, tooltips, and toast notifications.
//! - Localized copy helpers adhering to pure `tr()` single-language output.
//!
//! What this file does NOT own:
//! - GTK widget creation (`controls.rs`) or async hardware dispatch (`actions.rs`).
//!
//! Safety boundaries:
//! - Pure, side-effect-free, zero `unsafe`, zero panicking paths.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{AccessStatus, RgbColor, RgbError, RgbMode};

use crate::domains::display_input::apps_peripherals::rgb_helpers::{
    ArgbColorSource, format_rgb_error_copy, format_rgb_mode_label, razer_udev_permission_hint,
};

/// Default motherboard ARGB brightness percentage on initial load and non-finite fallback.
pub(super) const DEFAULT_ENE_BRIGHTNESS: u8 = 80;
/// Fixed neutral warm-white preset color that ignores dynamic theme accent updates.
pub(super) const WARM_WHITE_COLOR: RgbColor = RgbColor::new(0xF4, 0xF4, 0xF0);
/// Maximum character count (including trailing `'…'`) for status badge labels.
pub(super) const ENE_BADGE_MAX_CHARS: usize = 96;
/// Maximum character count (including trailing `'…'`) for status tooltips.
pub(super) const ENE_TOOLTIP_MAX_CHARS: usize = 200;
/// Maximum character count (including trailing `'…'`) for hex color badge text.
pub(super) const ENE_HEX_MAX_CHARS: usize = 16;
/// Maximum character count (including trailing `'…'`) for error feedback/toast payloads.
pub(super) const ENE_ERROR_MAX_CHARS: usize = 200;

/// Returns `true` for Unicode Bidi overrides, isolates, marks, and invisible format characters
/// that can spoof visual order or inject hidden tokens inside GTK labels, tooltips, or toasts.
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

/// Sanitize untrusted/external text (device paths, error strings, hex strings) strictly for
/// single-line GTK display.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control whitespace runs into a single ASCII space
///   **before** filtering `is_control()`, so line-breaking controls normalize to separators rather
///   than concatenating adjacent tokens.
/// - Strips Unicode Bidi/invisible format controls (`U+061C`, `U+200B..=U+200F`,
///   `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`) and remaining C0/C1 control chars.
/// - Truncates to `max_chars` Unicode scalar values ending with `'…'`, trimming any trailing space
///   immediately before `'…'`.
pub(super) fn sanitize_ene_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut prev_space = true;
    let mut truncated = false;

    for c in raw.chars() {
        // Collapse line-breaking controls and Unicode whitespace BEFORE `is_control()` so `\r`,
        // `\n`, and `\t` separate words cleanly instead of fusing them together.
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            prev_space = true;
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        let need_space = prev_space && !cleaned.is_empty();
        let need = usize::from(need_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if need_space {
            cleaned.push(' ');
            out_len += 1;
        }
        cleaned.push(c);
        out_len += 1;
        prev_space = false;
    }

    if !truncated {
        return cleaned;
    }

    while out_len >= max_chars && cleaned.pop().is_some() {
        out_len -= 1;
    }
    while cleaned.ends_with(' ') {
        cleaned.pop();
    }
    cleaned.push('…');
    cleaned
}

/// Returns `true` only when Studio is writable and the ENE hidraw node has read-write access.
pub(super) const fn is_ene_writable(read_only_mode: bool, access: Option<AccessStatus>) -> bool {
    !read_only_mode && matches!(access, Some(AccessStatus::ReadWrite))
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

/// Return localized `(sync_tooltip, apply_tooltip)` matching read-only and udev permission state.
pub(super) fn ene_action_tooltips(
    read_only_mode: bool,
    access: Option<AccessStatus>,
    loc: UiLocale,
) -> (&'static str, &'static str) {
    if read_only_mode {
        let tip = tr(loc, "只读预览模式", "Read-only preview");
        (tip, tip)
    } else if !matches!(access, Some(AccessStatus::ReadWrite)) {
        let udev_tip = razer_udev_permission_hint(loc);
        (udev_tip, udev_tip)
    } else {
        (
            tr(
                loc,
                "读取当前 NiriDesk 主题强调色并一键写入主板 ARGB 控制器",
                "Load the active NiriDesk theme accent and apply it directly to ENE MS-ARGB",
            ),
            tr(
                loc,
                "将所选颜色、模式与亮度写入主板 ARGB 控制器",
                "Write selected color, mode, and brightness to the motherboard ARGB controller",
            ),
        )
    }
}

/// Format the feedback/toast message after syncing the active theme accent to hardware.
pub(super) fn format_sync_success_copy(
    accent_hex: &str,
    mode: RgbMode,
    brightness: u8,
    loc: UiLocale,
) -> String {
    let safe_hex = sanitize_ene_display_text(accent_hex, ENE_HEX_MAX_CHARS);
    let safe_br = brightness.min(100);
    let mode_lbl = format_rgb_mode_label(mode, loc);
    match loc {
        UiLocale::ZhCn => format!("已同步主题强调色 {safe_hex}（{mode_lbl}，亮度 {safe_br}%）。"),
        UiLocale::EnUs => {
            format!("Synced NiriDesk theme accent {safe_hex} ({mode_lbl}, {safe_br}% brightness).")
        }
    }
}

/// Format the feedback/toast message after applying manual ENE ARGB parameters.
pub(super) fn format_apply_success_copy(
    mode: RgbMode,
    color_hex: &str,
    brightness: u8,
    loc: UiLocale,
) -> String {
    let safe_hex = sanitize_ene_display_text(color_hex, ENE_HEX_MAX_CHARS);
    let safe_br = brightness.min(100);
    let mode_lbl = format_rgb_mode_label(mode, loc);
    match (mode, loc) {
        (RgbMode::Off, UiLocale::ZhCn) => "已关闭主板 ARGB 灯光。".to_string(),
        (RgbMode::Off, UiLocale::EnUs) => "Motherboard ARGB lighting turned off.".to_string(),
        (_, UiLocale::ZhCn) => {
            format!("已应用主板 ARGB：{mode_lbl} · {safe_hex} · 亮度 {safe_br}%。")
        }
        (_, UiLocale::EnUs) => {
            format!("Applied ARGB: {mode_lbl} · {safe_hex} · {safe_br}% brightness.")
        }
    }
}

/// Format an [`RgbError`] for display inside single-line GTK labels and toasts with Bidi/control
/// sanitization and a localized non-empty fallback.
pub(super) fn format_sanitized_rgb_error(err: &RgbError, loc: UiLocale) -> String {
    let sanitized = sanitize_ene_display_text(&format_rgb_error_copy(err, loc), ENE_ERROR_MAX_CHARS);
    if sanitized.is_empty() {
        tr(loc, "硬件操作失败。", "Hardware operation failed.")
            .to_string()
    } else {
        sanitized
    }
}
