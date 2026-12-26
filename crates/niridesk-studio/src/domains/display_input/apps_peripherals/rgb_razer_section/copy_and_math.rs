//! Pure constants, clamping/snapping guards, writability checks, and bilingual copy formatters
//! for the Razer DeathAdder V3 HyperSpeed (`1532:00c5`) subsection.
//!
//! What this file owns:
//! - Default DPI, polling rate, and idle sleep constants.
//! - Finite-guarded DPI clamping and 10-second idle sleep snapping helpers.
//! - Access/udev hint predicates, action button tooltips, and read/apply success messages.
//!
//! What this file does NOT own:
//! - GTK4 widgets (`controls.rs`), async `spawn_scoped` handlers (`actions.rs`), or hidraw I/O
//!   (`rgb_helpers.rs`).
//!
//! Safety boundaries:
//! - Pure Rust with zero GTK dependencies, zero `unsafe`, and zero panicking operations.
//! - Non-finite floating-point inputs (`NaN`, `±inf`) fall back to the clamped default/previous
//!   value, and integer step multiplications use saturating arithmetic.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{
    AccessStatus, PollingRate, RAZER_MAX_DPI, RAZER_MAX_IDLE_SECS, RAZER_MIN_DPI,
    RAZER_MIN_IDLE_SECS,
};

use crate::domains::display_input::apps_peripherals::rgb_helpers::razer_udev_permission_hint;

pub(super) const DEFAULT_RAZER_DPI: u16 = 1600;
pub(super) const DEFAULT_RAZER_POLLING: PollingRate = PollingRate::Hz1000;
pub(super) const DEFAULT_RAZER_IDLE_SECS: u16 = 300;
pub(super) const IDLE_SLEEP_STEP_SECS: u16 = 10;

/// Return whether the Razer mouse control interface accepts write operations right now.
pub(super) fn is_razer_writable(read_only_mode: bool, access: Option<AccessStatus>) -> bool {
    !read_only_mode && access == Some(AccessStatus::ReadWrite)
}

/// Return whether the inline udev permission banner should be displayed for `access`.
pub(super) fn needs_udev_hint(access: Option<AccessStatus>) -> bool {
    matches!(
        access,
        Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly)
    )
}

/// Clamp a `u16` DPI value into the hardware-supported range (`RAZER_MIN_DPI..=RAZER_MAX_DPI`).
pub(super) fn clamp_dpi_u16(value: u16) -> u16 {
    value.clamp(RAZER_MIN_DPI, RAZER_MAX_DPI)
}

/// Clamp a signed spin-button integer DPI value into `RAZER_MIN_DPI..=RAZER_MAX_DPI`.
pub(super) fn clamp_dpi_i32(value: i32) -> u16 {
    value.clamp(i32::from(RAZER_MIN_DPI), i32::from(RAZER_MAX_DPI)) as u16
}

/// Round and clamp a floating-point DPI input, substituting clamped `fallback` when non-finite.
pub(super) fn clamp_dpi_f64(value: f64, fallback: u16) -> u16 {
    if !value.is_finite() {
        return clamp_dpi_u16(fallback);
    }
    let clamped = value.clamp(f64::from(RAZER_MIN_DPI), f64::from(RAZER_MAX_DPI));
    clamp_dpi_u16(clamped.round() as u16)
}

/// Clamp an idle sleep timeout in seconds into `RAZER_MIN_IDLE_SECS..=RAZER_MAX_IDLE_SECS`.
pub(super) fn clamp_idle_sleep_u16(seconds: u16) -> u16 {
    seconds.clamp(RAZER_MIN_IDLE_SECS, RAZER_MAX_IDLE_SECS)
}

/// Snap a slider floating-point timeout to 10-second steps within hardware bounds.
///
/// Non-finite inputs fall back to clamped `fallback`. Clamping before `as u16` and using
/// `saturating_mul` prevents overflow panics in debug builds on extreme inputs.
pub(super) fn snap_idle_sleep_f64(value: f64, fallback: u16) -> u16 {
    if !value.is_finite() {
        return clamp_idle_sleep_u16(fallback);
    }
    let clamped_f = value.clamp(
        f64::from(RAZER_MIN_IDLE_SECS),
        f64::from(RAZER_MAX_IDLE_SECS),
    );
    let steps = (clamped_f / f64::from(IDLE_SLEEP_STEP_SECS)).round() as u16;
    clamp_idle_sleep_u16(steps.saturating_mul(IDLE_SLEEP_STEP_SECS))
}

/// Compute `(read_tooltip, apply_tooltip)` matching read-only preview, udev, and writable states.
pub(super) fn razer_action_tooltips(
    read_only_mode: bool,
    access: Option<AccessStatus>,
    loc: UiLocale,
) -> (&'static str, &'static str) {
    if read_only_mode {
        let ro = tr(loc, "只读预览模式", "Read-only preview");
        (ro, ro)
    } else if needs_udev_hint(access) {
        let udev_tip = razer_udev_permission_hint(loc);
        (udev_tip, udev_tip)
    } else if access != Some(AccessStatus::ReadWrite) {
        let missing = tr(
            loc,
            "未检测到 Razer 鼠标控制接口",
            "Razer mouse control interface not detected",
        );
        (missing, missing)
    } else {
        (
            tr(
                loc,
                "从 Razer 鼠标读取实时电量、充电状态与当前板载参数",
                "Read live battery, charging state, and current onboard settings from Razer mouse",
            ),
            tr(
                loc,
                "将 DPI、USB 回报率与无线休眠延时写入 Razer 鼠标板载存储",
                "Write DPI, polling rate, and idle sleep timeout to Razer mouse onboard memory",
            ),
        )
    }
}

/// Format the localized feedback message after reading live Razer mouse status.
pub(super) fn format_razer_read_success_copy(
    dpi_x: u16,
    polling_rate_hz: u16,
    battery_percent: u8,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!(
            "已读取 Razer 鼠标状态：{dpi_x} DPI · {polling_rate_hz} Hz · 电量 {battery_percent}%。"
        ),
        UiLocale::EnUs => format!(
            "Loaded Razer mouse status: {dpi_x} DPI · {polling_rate_hz} Hz · {battery_percent}% battery."
        ),
    }
}

/// Format the localized feedback message after applying onboard Razer mouse settings.
pub(super) fn format_razer_apply_success_copy(
    dpi_x: u16,
    polling_rate_hz: u16,
    idle_sleep_seconds: u16,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!(
            "已应用 Razer 鼠标设置：{dpi_x} DPI · {polling_rate_hz} Hz · 休眠 {idle_sleep_seconds}s。"
        ),
        UiLocale::EnUs => format!(
            "Applied Razer mouse settings: {dpi_x} DPI · {polling_rate_hz} Hz · {idle_sleep_seconds}s idle sleep."
        ),
    }
}
