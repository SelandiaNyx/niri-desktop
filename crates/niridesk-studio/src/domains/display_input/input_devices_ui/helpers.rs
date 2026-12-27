//! Pure slider clamping, XKB option encoding/decoding, and single-language copy helpers for
//! Domain 3 Sub-Tab 4.
//!
//! ## What This Module Owns
//! - Finite-safe slider clamping constants & helpers (`clamp_accel_speed`, `snap_accel_speed`,
//!   `clamp_repeat_delay`, `clamp_repeat_rate`).
//! - `XKB_CODES`, `build_xkb_options`, `parse_xkb_option` (preserving custom layouts/variants).
//! - `input_category_copy`, `input_bus_label`, `format_input_count_badge`.
//! - Whitespace-first bounded Bidi/control/BOM display sanitization for untrusted kernel input
//!   device names and `/dev/input/*` node paths (re-exported from `crate::domains::sanitize`:
//!   `is_bidi_or_invisible_format`, `sanitize_input_device_text`).

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{InputBusType, InputDeviceCategory};

use crate::domains::BadgeKind;
#[cfg(test)]
pub(super) use crate::domains::sanitize::is_bidi_or_invisible_format;
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_input_device_text;

pub(super) const ACCEL_SPEED_MIN: f64 = -1.0;
pub(super) const ACCEL_SPEED_MAX: f64 = 1.0;
pub(super) const ACCEL_SPEED_DEFAULT: f64 = 0.0;
pub(super) const REPEAT_DELAY_MIN_MS: u32 = 150;
pub(super) const REPEAT_DELAY_MAX_MS: u32 = 800;
pub(super) const REPEAT_DELAY_DEFAULT_MS: u32 = 250;
pub(super) const REPEAT_RATE_MIN: u32 = 15;
pub(super) const REPEAT_RATE_MAX: u32 = 80;
pub(super) const REPEAT_RATE_DEFAULT: u32 = 40;

pub(super) const XKB_CODES: [&str; 5] = ["us", "us(intl)", "gb", "de", "jp"];

/// Maximum Unicode scalar count (including `'…'`) for sanitized input device names.
pub(super) const INPUT_DEVICE_NAME_MAX_CHARS: usize = 96;
/// Maximum Unicode scalar count (including `'…'`) for sanitized `/dev/input/*` node paths.
pub(super) const INPUT_DEV_NODE_MAX_CHARS: usize = 96;

/// Clamps libinput pointer/touchpad acceleration speed into `[-1.0, 1.0]`, falling back to `0.0`
/// for non-finite (`NaN`/`±inf`) inputs and normalizing `-0.0` to `+0.0`.
pub(super) fn clamp_accel_speed(raw: f64) -> f64 {
    if raw.is_finite() {
        let clamped = raw.clamp(ACCEL_SPEED_MIN, ACCEL_SPEED_MAX);
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        ACCEL_SPEED_DEFAULT
    }
}

/// Snaps pointer/touchpad acceleration speed to `0.05` increments after finite-safe clamping,
/// normalizing `-0.0` to `+0.0` so readouts never render `"-0.00"`.
pub(super) fn snap_accel_speed(raw: f64) -> f64 {
    let snapped = (clamp_accel_speed(raw) * 20.0).round() / 20.0;
    if snapped == 0.0 { 0.0 } else { snapped }
}

/// Rounds and clamps keyboard repeat delay into `150..=800` ms, falling back to `250` ms for
/// non-finite (`NaN`/`±inf`) inputs.
pub(super) fn clamp_repeat_delay(raw: f64) -> u32 {
    if raw.is_finite() {
        raw.round()
            .clamp(f64::from(REPEAT_DELAY_MIN_MS), f64::from(REPEAT_DELAY_MAX_MS)) as u32
    } else {
        REPEAT_DELAY_DEFAULT_MS
    }
}

/// Rounds and clamps keyboard repeat rate into `15..=80` Hz, falling back to `40` Hz for
/// non-finite (`NaN`/`±inf`) inputs.
pub(super) fn clamp_repeat_rate(raw: f64) -> u32 {
    if raw.is_finite() {
        raw.round()
            .clamp(f64::from(REPEAT_RATE_MIN), f64::from(REPEAT_RATE_MAX)) as u32
    } else {
        REPEAT_RATE_DEFAULT
    }
}

/// Build XKB layout dropdown options while preserving any active layout/variant outside the
/// built-in 5-item list (preventing silent overwrites to `"us"` for `fr`, `ru`, `dvorak`, `us,cn`).
pub(super) fn build_xkb_options(
    layout: &str,
    variant: &str,
    loc: UiLocale,
) -> (Vec<String>, Vec<String>, usize) {
    let base_labels = [
        tr(loc, "美式标准键盘", "US Standard"),
        tr(loc, "美式国际键盘", "US International"),
        tr(loc, "英式标准键盘", "UK Standard"),
        tr(loc, "德语标准键盘", "German"),
        tr(loc, "日语标准键盘", "Japanese"),
    ];
    let mut codes: Vec<String> = XKB_CODES.iter().map(|s| (*s).to_string()).collect();
    let mut labels: Vec<String> = base_labels.iter().map(|s| (*s).to_string()).collect();

    let clean_layout = layout.trim();
    let clean_variant = variant.trim();
    let active_code = if clean_layout.is_empty() {
        "us".to_string()
    } else if clean_variant.is_empty() {
        clean_layout.to_string()
    } else {
        format!("{clean_layout}({clean_variant})")
    };

    if let Some(idx) = codes.iter().position(|c| c == &active_code) {
        (codes, labels, idx)
    } else {
        codes.insert(0, active_code.clone());
        labels.insert(0, active_code);
        (codes, labels, 0)
    }
}

/// Split an encoded XKB option (`"us(intl)"`, `"fr"`, `"us,cn"`) back into `(layout, variant)`.
pub(super) fn parse_xkb_option(code: &str) -> (String, String) {
    let trimmed = code.trim();
    if let Some((lay, rest)) = trimmed.split_once('(')
        && let Some(var) = rest.strip_suffix(')')
    {
        return (lay.trim().to_string(), var.trim().to_string());
    }
    (trimmed.to_string(), String::new())
}

/// Pure single-language label and symbolic icon name for an inferred [`InputDeviceCategory`].
pub(super) fn input_category_copy(
    cat: InputDeviceCategory,
    loc: UiLocale,
) -> (&'static str, &'static str) {
    match cat {
        InputDeviceCategory::Keyboard => (tr(loc, "键盘", "Keyboard"), "input-keyboard-symbolic"),
        InputDeviceCategory::Mouse => (tr(loc, "鼠标", "Mouse"), "input-mouse-symbolic"),
        InputDeviceCategory::Touchpad => (tr(loc, "触控板", "Touchpad"), "input-touchpad-symbolic"),
        InputDeviceCategory::Gamepad => (tr(loc, "游戏手柄", "Gamepad"), "input-gaming-symbolic"),
        InputDeviceCategory::Tablet => (tr(loc, "数位板", "Tablet"), "input-tablet-symbolic"),
    }
}

/// Pure single-language transport bus badge text for [`InputBusType`].
pub(super) fn input_bus_label(bus: InputBusType, loc: UiLocale) -> &'static str {
    match bus {
        InputBusType::Usb => "USB",
        InputBusType::Bluetooth => tr(loc, "蓝牙", "Bluetooth"),
        InputBusType::Ps2 => "PS/2",
        InputBusType::I2c => "I2C",
        InputBusType::Virtual => tr(loc, "虚拟总线", "Virtual"),
        InputBusType::Other(_) => tr(loc, "系统总线", "System Bus"),
    }
}

/// Pure single-language summary badge for connected input devices.
pub(super) fn format_input_count_badge(count: usize, loc: UiLocale) -> (BadgeKind, String) {
    if count == 0 {
        (
            BadgeKind::Neutral,
            tr(loc, "未检测到输入设备", "No Devices").to_string(),
        )
    } else {
        let txt = match loc {
            UiLocale::ZhCn => format!("已识别 {count} 台设备"),
            UiLocale::EnUs => format!(
                "{count} {}",
                if count == 1 { "Device" } else { "Devices" }
            ),
        };
        (BadgeKind::Ok, txt)
    }
}
