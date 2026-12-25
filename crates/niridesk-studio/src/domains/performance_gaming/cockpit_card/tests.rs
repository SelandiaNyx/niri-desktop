//! Unit tests for `"perf-cockpit"` Bidi/control sanitization, non-finite clamping, and sparkline
//! safety bounds.
//!
//! - **What this file owns**: Pure unit assertions for `format` and `sparkline` helpers without
//!   requiring a live GTK display or host hardware sensors.
//! - **Explicitly does NOT touch**: Never spawns timers, probes DRM/sysfs, or instantiates GTK.
//! - **Fault-isolation & safety boundaries**: Test-only module compiled under `#[cfg(test)]`.

use std::collections::VecDeque;

use niridesk_design::{Rgb, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::format::{
    clamp_fraction_f64, clamp_percent_f32, format_fan_badge, format_percent_label,
    format_power_badge, format_temp_badge, format_threads_badge, sanitize_gpu_model_name,
};
use super::sparkline::{SPARKLINE_LEN, draw_smooth_sparkline, push_sample};

#[test]
fn sanitize_gpu_model_name_collapses_whitespace_strips_bidi_and_trims_before_ellipsis() {
    let raw = "  \u{202E}AMD\tRadeon\r\n\u{00A0}RX\u{2066}\u{0007} 7900   XTX\u{061C}\u{200F}  ";
    assert_eq!(sanitize_gpu_model_name(raw, 64), "AMD Radeon RX 7900 XTX");

    // Truncation trims trailing space immediately preceding '…'.
    let spaced = "Intel Arc Graphics 140V";
    // First 10 chars before '…' would be "Intel Arc ", trimmed to "Intel Arc".
    assert_eq!(sanitize_gpu_model_name(spaced, 11), "Intel Arc…");

    // Control-only / Bidi-only / zero budget inputs collapse cleanly to empty string.
    assert_eq!(sanitize_gpu_model_name("\u{202E}\u{0000}\r\n\t", 32), "");
    assert_eq!(sanitize_gpu_model_name("GPU", 0), "");
}

#[test]
fn telemetry_clamping_formatters_and_sparkline_handle_non_finite_and_tiny_bounds() {
    assert_eq!(clamp_percent_f32(f32::NAN), 0.0);
    assert_eq!(clamp_percent_f32(f32::INFINITY), 0.0);
    assert_eq!(clamp_percent_f32(f32::NEG_INFINITY), 0.0);
    assert_eq!(clamp_percent_f32(-12.5), 0.0);
    assert_eq!(clamp_percent_f32(142.0), 100.0);

    assert_eq!(clamp_fraction_f64(f64::NAN), 0.0);
    assert_eq!(clamp_fraction_f64(f64::INFINITY), 0.0);
    assert_eq!(clamp_fraction_f64(-0.4), 0.0);
    assert_eq!(clamp_fraction_f64(1.8), 1.0);

    assert_eq!(format_percent_label(f32::NAN), "00.0%");
    assert_eq!(format_percent_label(135.0), "100.0%");

    assert_eq!(format_temp_badge(None), "—");
    assert_eq!(format_temp_badge(Some(f32::NAN)), "—");
    assert_eq!(format_temp_badge(Some(f32::INFINITY)), "—");
    assert_eq!(format_temp_badge(Some(-0.1)), "0°C");
    assert_eq!(format_temp_badge(Some(320.0)), "250°C");

    assert_eq!(format_power_badge(None), "—");
    assert_eq!(format_power_badge(Some(f32::NAN)), "—");
    assert_eq!(format_power_badge(Some(-4.2)), "—");
    assert_eq!(format_power_badge(Some(42.5)), "42.5W");

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for s in [format_threads_badge(16, loc), format_fan_badge(1450, loc)] {
            assert_eq!(
                validate_single_language_copy(loc, &s),
                Ok(()),
                "badge failed single-language check ({loc:?}): {s:?}"
            );
        }
    }

    let mut buf = VecDeque::new();
    for v in [f32::NAN, f32::INFINITY, -5.0, 42.0, 120.0] {
        push_sample(&mut buf, v);
    }
    assert_eq!(buf.iter().copied().collect::<Vec<_>>(), vec![0.0, 0.0, 0.0, 42.0, 100.0]);
    for i in 0..SPARKLINE_LEN {
        push_sample(&mut buf, i as f32);
    }
    assert_eq!(buf.len(), SPARKLINE_LEN);

    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 32, 16)
        .expect("cairo image surface");
    let cr = cairo::Context::new(&surface).expect("cairo context");
    let accent = Rgb { r: 80, g: 160, b: 255 };
    let sunken = Rgb { r: 16, g: 20, b: 28 };
    let dirty_samples = VecDeque::from([f32::NAN, 12.0, f32::INFINITY, 88.0]);
    // Degenerate dimensions (0, tiny h < 4.0, NaN) must not panic.
    for (w, h) in [(0.0, 16.0), (16.0, 0.0), (32.0, 2.0), (f64::NAN, 16.0), (32.0, 16.0)] {
        draw_smooth_sparkline(&cr, w, h, &dirty_samples, &accent, &sunken);
    }
}
