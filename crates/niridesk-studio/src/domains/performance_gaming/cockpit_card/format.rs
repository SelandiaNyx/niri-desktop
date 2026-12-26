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

/// Returns `true` for Unicode Bidi overrides, isolates, and marks that can spoof visual order
/// inside GTK labels or badges.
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

/// Sanitize an untrusted GPU model name from DRM/PCI/sysfs for single-line GTK label display.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control whitespace runs into a single ASCII space
///   **before** filtering `is_control()`, trimming leading and trailing spaces.
/// - Strips Unicode Bidi/invisible format controls (`U+061C`, `U+200B..=U+200F`,
///   `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`) and remaining C0/C1 control chars.
/// - Truncates to `max_chars` Unicode scalar values ending with `'…'`, trimming any trailing
///   space immediately before `'…'`.
pub(super) fn sanitize_gpu_model_name(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut prev_space = true;
    let mut truncated = false;

    for c in raw.chars() {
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

/// Clamp a utilization percentage to `[0.0, 100.0]`, mapping `NaN` and infinities to `0.0`.
///
/// Necessary because `f32::NAN.clamp(0.0, 100.0)` returns `NaN`, which breaks sparkline paths
/// and leaks `"NaN%"` into metric labels.
#[inline]
pub(super) fn clamp_percent_f32(val: f32) -> f32 {
    if val.is_finite() {
        val.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

/// Clamp a GTK progress-bar fraction to `[0.0, 1.0]`, mapping `NaN` and infinities to `0.0`.
#[inline]
pub(super) fn clamp_fraction_f64(val: f64) -> f64 {
    if val.is_finite() {
        val.clamp(0.0, 1.0)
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
