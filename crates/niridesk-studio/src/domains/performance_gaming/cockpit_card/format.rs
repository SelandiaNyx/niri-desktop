//! Pure display sanitization, clamping, and single-language metric formatters for `"perf-cockpit"`.
//!
//! - **What this file owns**:
//!   Bounded Bidi-safe GPU model sanitization ([`sanitize_gpu_model_name`]), non-finite-safe
//!   percentage/fraction clamping, and temperature, power, thread-count, fan-RPM, RAM, and VRAM
//!   label formatters.
//! - **Explicitly does NOT touch**: GTK widgets, Cairo rendering, timers, or hardware probes.
//! - **Fault-isolation & safety boundaries**: Pure, side-effect-free, zero `unsafe`, zero panicking
//!   paths. Collapses `\r`, `\n`, `\t`, and non-control whitespace runs **before** checking
//!   `is_control()` so line breaks normalize cleanly to single spaces while Bidi spoofing marks and
//!   remaining C0/C1 control characters are stripped.

use niridesk_ipc::UiLocale;

use crate::i18n_helpers::format_bytes_compact;

/// Maximum displayed Unicode scalar count (including trailing `'…'`) for a GPU model label.
pub(super) const GPU_NAME_MAX_CHARS: usize = 64;

/// Re-export the canonical single-line Bidi/control sanitizer for untrusted GPU model names from
/// DRM/PCI/sysfs (whitespace-first collapsing including VT/FF/NEL, canonical 17-char Bidi +
/// control stripping, scalar-bounded `'…'` truncation trimming trailing spaces before `'…'`).
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_gpu_model_name;

/// Clamp a utilization percentage to `[0.0, 100.0]`, mapping `NaN`, infinities, and `-0.0` to
/// `+0.0`.
///
/// Necessary because `f32::NAN.clamp(0.0, 100.0)` returns `NaN`, and `(-0.0_f32).clamp(0.0, 100.0)`
/// preserves the negative sign bit (`-0.0 < 0.0` is `false`), which would leak `"-0.0%"` into labels.
#[inline]
pub(super) fn clamp_percent_f32(val: f32) -> f32 {
    if val.is_finite() {
        let clamped = val.clamp(0.0, 100.0);
        // Normalize -0.0 to +0.0 so labels never emit "-0.0%".
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        0.0
    }
}

/// Clamp a GTK progress-bar fraction to `[0.0, 1.0]`, mapping `NaN`, infinities, and `-0.0` to
/// `+0.0`.
#[inline]
pub(super) fn clamp_fraction_f64(val: f64) -> f64 {
    if val.is_finite() {
        let clamped = val.clamp(0.0, 1.0);
        // Normalize -0.0 to +0.0 so progress ratios never carry a negative zero sign bit.
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        0.0
    }
}

/// Format a clamped percentage readout (`"00.0%"` .. `"100.0%"`).
pub(super) fn format_percent_label(val: f32) -> String {
    format!("{:04.1}%", clamp_percent_f32(val))
}

/// Format a temperature sensor badge in °C, returning `"—"` for absent or non-finite values.
pub(super) fn format_temp_badge(temp_c: Option<f32>) -> String {
    match temp_c {
        Some(c) if c.is_finite() => {
            let clamped = c.clamp(-50.0, 250.0);
            let rounded = clamped.round();
            // Normalize -0.0 to +0.0 so labels never show "-0°C".
            let normalized = if rounded == 0.0 { 0.0 } else { rounded };
            format!("{normalized:.0}°C")
        }
        _ => "—".to_string(),
    }
}

/// Format a GPU power readout in watts, returning `"—"` for absent, negative, or non-finite values.
pub(super) fn format_power_badge(watts: Option<f32>) -> String {
    match watts {
        Some(w) if w.is_finite() && w >= 0.0 => {
            let clamped = w.clamp(0.0, 2000.0);
            // Normalize -0.0 to +0.0 so labels never show "-0.0W".
            let normalized = if clamped == 0.0 { 0.0 } else { clamped };
            format!("{normalized:.1}W")
        }
        _ => "—".to_string(),
    }
}

/// Format the CPU logical thread count badge strictly in `loc`.
pub(super) fn format_threads_badge(count: usize, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => format!("{count} 线程"),
        UiLocale::EnUs => format!("{count} Threads"),
    }
}

/// Format the GPU fan speed badge strictly in `loc`.
pub(super) fn format_fan_badge(rpm: u32, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => format!("{rpm} 转/分"),
        UiLocale::EnUs => format!("{rpm} RPM"),
    }
}

/// Format dedicated VRAM meter fraction and compact `"used / total"` readout.
pub(super) fn format_vram_ratio(used_bytes: u64, total_bytes: u64) -> (f64, String) {
    let frac = if total_bytes > 0 {
        clamp_fraction_f64(used_bytes as f64 / total_bytes as f64)
    } else {
        0.0
    };
    let text = format!(
        "{} / {}",
        format_bytes_compact(used_bytes),
        format_bytes_compact(total_bytes)
    );
    (frac, text)
}

/// Format system RAM meter fraction and compact `"used / total"` readout.
pub(super) fn format_ram_ratio(
    used_bytes: u64,
    total_bytes: u64,
    usage_percent: f32,
) -> (f64, String) {
    let frac = clamp_fraction_f64(f64::from(usage_percent) / 100.0);
    let text = format!(
        "{} / {}",
        format_bytes_compact(used_bytes),
        format_bytes_compact(total_bytes)
    );
    (frac, text)
}
