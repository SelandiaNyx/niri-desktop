//! Pure finite-guarded math, Kelvin preset helpers, and backend badge formatting for
//! `display_input::lighting_color`.
//!
//! - **What this file owns**:
//!   1. Shared range/step constants for hardware brightness (`5..=100%`) and night-light color
//!      temperature (`2500K..=6500K`, step `50K`) plus safe non-finite fallbacks (`50%`, `4500K`).
//!   2. Pure `clamp_brightness_pct`, `snap_kelvin_k`, `nearest_kelvin_preset`, and
//!      `is_kelvin_preset` helpers safe against `NaN`, `±Inf`, and extreme float saturation.
//!   3. Localized backend status badge formatting (`format_brightness_backend_badge`).
//! - **Explicitly does NOT touch**: Never imports GTK/GLib, never spawns tasks, never reads
//!   filesystem paths, and never mutates hardware or IPC state.
//! - **Fault-isolation & safety boundaries**: Every conversion clamps within valid integer bounds
//!   while floating-point to avoid `u16` multiplication overflow or UB-free saturation surprises.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::BrightnessBackend;

use crate::domains::BadgeKind;

/// Minimum hardware backlight percentage exposed by the Studio slider.
pub(super) const BRIGHTNESS_MIN_PCT: u8 = 5;
/// Maximum hardware backlight percentage exposed by the Studio slider.
pub(super) const BRIGHTNESS_MAX_PCT: u8 = 100;
/// Safe fallback percentage when a slider emits a non-finite float (`NaN` / `±Inf`).
pub(super) const BRIGHTNESS_FALLBACK_PCT: u8 = 50;

/// Minimum night-light color temperature (Kelvin).
pub(super) const KELVIN_MIN: u16 = 2500;
/// Maximum night-light color temperature (Kelvin).
pub(super) const KELVIN_MAX: u16 = 6500;
/// Snap increment for the night-light color temperature slider (Kelvin).
pub(super) const KELVIN_STEP: u16 = 50;
/// Safe fallback Kelvin when a slider emits a non-finite float (`NaN` / `±Inf`).
pub(super) const KELVIN_FALLBACK: u16 = 4500;

/// Ordered quick-select night-light presets rendered in the segmented bar.
pub(super) const KELVIN_PRESET_VALUES: [u16; 4] = [3200, 4200, 5200, 6500];

/// Round and clamp a raw brightness slider value into `5..=100`, returning `50` for non-finite input.
pub(super) fn clamp_brightness_pct(raw: f64) -> u8 {
    if !raw.is_finite() {
        return BRIGHTNESS_FALLBACK_PCT;
    }
    raw.round()
        .clamp(f64::from(BRIGHTNESS_MIN_PCT), f64::from(BRIGHTNESS_MAX_PCT)) as u8
}

/// Snap a raw Kelvin slider value to the nearest `50K` within `2500..=6500`, returning `4500` for
/// non-finite input.
///
/// Clamping in `f64` *before* dividing and multiplying avoids both `inf` rounding for `f64::MAX`
/// and `u16` multiplication overflow (`65535 * 50`) on out-of-range inputs.
pub(super) fn snap_kelvin_k(raw: f64) -> u16 {
    if !raw.is_finite() {
        return KELVIN_FALLBACK;
    }
    let min = f64::from(KELVIN_MIN);
    let max = f64::from(KELVIN_MAX);
    let step = f64::from(KELVIN_STEP);
    let clamped = raw.clamp(min, max);
    ((clamped / step).round() * step).clamp(min, max) as u16
}

/// Return the preset in [`KELVIN_PRESET_VALUES`] closest to `kelvin` (ties pick the warmer value).
pub(super) fn nearest_kelvin_preset(kelvin: u16) -> u16 {
    KELVIN_PRESET_VALUES
        .into_iter()
        .min_by_key(|preset| preset.abs_diff(kelvin))
        .unwrap_or(4200)
}

/// Return `true` when `kelvin` matches one of the segmented quick-select presets.
pub(super) fn is_kelvin_preset(kelvin: u16) -> bool {
    KELVIN_PRESET_VALUES.contains(&kelvin)
}

/// Build localized `(kelvin, label, tooltip)` descriptors for the quick-select preset bar.
pub(super) fn kelvin_presets(loc: UiLocale) -> [(u16, &'static str, &'static str); 4] {
    [
        (3200, "3200K", tr(loc, "深夜暖琥珀色温 (3200K)", "Deep warm amber (3200K)")),
        (4200, "4200K", tr(loc, "夜间舒适护眼色温 (4200K)", "Comfortable evening warm (4200K)")),
        (5200, "5200K", tr(loc, "柔和自然暖色温 (5200K)", "Soft neutral warm (5200K)")),
        (6500, "6500K", tr(loc, "标准日光白点 (6500K)", "Standard daylight white point (6500K)")),
    ]
}

/// Format the localized backend status badge text for `BrightnessBackend`.
pub(super) fn format_brightness_backend_badge(
    backend: &BrightnessBackend,
    loc: UiLocale,
) -> (BadgeKind, String) {
    let available = !matches!(backend, BrightnessBackend::Unavailable);
    let text = match (backend, loc) {
        (BrightnessBackend::DdcCi { output_name, .. }, _) => format!("DDC/CI · {output_name}"),
        (BrightnessBackend::SysfsBacklight { device_name, .. }, UiLocale::ZhCn) => {
            format!("内置背光 · {device_name}")
        }
        (BrightnessBackend::SysfsBacklight { device_name, .. }, UiLocale::EnUs) => {
            format!("Backlight · {device_name}")
        }
        (BrightnessBackend::Unavailable, UiLocale::ZhCn) => "亮度控制不可用".into(),
        (BrightnessBackend::Unavailable, UiLocale::EnUs) => "Brightness Unavailable".into(),
    };
    (if available { BadgeKind::Ok } else { BadgeKind::Warn }, text)
}
