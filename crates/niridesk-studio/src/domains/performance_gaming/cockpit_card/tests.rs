//! Unit tests for `"perf-cockpit"` Bidi/control sanitization, non-finite clamping, metric
//! formatting, ring-buffer bounds, Cairo sparkline rendering, and no-GPU widget resets.
//!
//! - **What this file owns**: Pure unit assertions for `format` and `sparkline` helpers plus a
//!   `run_on_adw_test_thread` check ensuring `apply_telemetry_snapshot` clears stale GPU widgets.
//! - **Explicitly does NOT touch**: Never spawns timers, probes DRM/sysfs, or reads host paths.
//! - **Fault-isolation & safety boundaries**: Test-only module compiled under `#[cfg(test)]`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;

use gtk4::prelude::*;
use niridesk_design::{Rgb, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuTelemetry, GpuDeviceInfo, GpuEngineUtilization, GpuTelemetry, MemoryTelemetry,
    NetworkTelemetry, SystemTelemetrySnapshot,
};

use super::format::{
    GPU_NAME_MAX_CHARS, clamp_fraction_f64, clamp_percent_f32, format_fan_badge,
    format_percent_label, format_power_badge, format_ram_ratio, format_temp_badge,
    format_threads_badge, format_vram_ratio, sanitize_gpu_model_name,
};
use super::sparkline::{SPARKLINE_LEN, draw_smooth_sparkline, push_sample};
use super::telemetry_apply::{CockpitWidgetRefs, apply_telemetry_snapshot};

type SampleBuf = VecDeque<f32>;
type RatioPair = (f64, String);
type CanvasSize = (f64, f64);
type ArgbPixel = u32;

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;
const ACCENT: Rgb = Rgb {
    r: 80,
    g: 160,
    b: 255,
};
const SUNKEN: Rgb = Rgb {
    r: 16,
    g: 20,
    b: 28,
};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

// Compile-time invariants guarding display and ring-buffer constants.
const _: () = {
    assert!(GPU_NAME_MAX_CHARS == 64);
    assert!(SPARKLINE_LEN >= 2);
    assert!(SPARKLINE_LEN == 48);
};

fn pack_opaque_argb(rgb: &Rgb) -> ArgbPixel {
    0xFF00_0000 | (u32::from(rgb.r) << 16) | (u32::from(rgb.g) << 8) | u32::from(rgb.b)
}

fn render_sparkline_pixels(
    width: i32,
    height: i32,
    draw_size: CanvasSize,
    samples: &SampleBuf,
) -> (Result<(), cairo::Error>, Vec<ArgbPixel>) {
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width, height)
        .expect("cairo image surface");
    let status = {
        let cr = cairo::Context::new(&surface).expect("cairo context");
        draw_smooth_sparkline(&cr, draw_size.0, draw_size.1, samples, &ACCENT, &SUNKEN);
        cr.status()
    };
    surface.flush();
    let data = surface.data().expect("surface data");
    let pixels = data
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_ne_bytes)
        .collect();
    (status, pixels)
}

#[test]
fn sanitize_gpu_model_name_collapses_whitespace_strips_bidi_and_trims_before_ellipsis() {
    let raw = "  \u{202E}AMD\tRadeon\r\n\u{00A0}RX\u{2066}\u{0007} 7900   XTX\u{061C}\u{200F}  ";
    assert_eq!(sanitize_gpu_model_name(raw, 64), "AMD Radeon RX 7900 XTX");

    // Vertical tab, form feed, NEL, and ideographic space normalize to single ASCII spaces.
    let ws = "Mesa\u{000B}Intel\u{000C}Arc\u{0085}B580\u{3000}GPU";
    assert_eq!(sanitize_gpu_model_name(ws, 64), "Mesa Intel Arc B580 GPU");

    // All 17 canonical Bidi/invisible format characters and C0/C1 controls are stripped cleanly.
    let mut hostile = String::from("NVIDIA");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    hostile.push_str("\x00\x07\x1b\x7f RTX 5090");
    assert_eq!(sanitize_gpu_model_name(&hostile, 64), "NVIDIA RTX 5090");

    // Truncation trims trailing space immediately preceding '…'.
    let spaced = "Intel Arc Graphics 140V";
    assert_eq!(sanitize_gpu_model_name(spaced, 11), "Intel Arc…");
    assert_eq!(sanitize_gpu_model_name("alpha \x07", 5), "alpha");

    // Scalar-safe truncation on CJK and tiny budgets.
    assert_eq!(sanitize_gpu_model_name("显卡型号测试名称", 5), "显卡型号…");
    assert_eq!(sanitize_gpu_model_name("GPU", 1), "…");
    assert_eq!(sanitize_gpu_model_name("G", 1), "G");
    assert_eq!(sanitize_gpu_model_name("GPU", 0), "");

    // Exact GPU_NAME_MAX_CHARS boundary vs overflow by one scalar.
    let exact = "X".repeat(GPU_NAME_MAX_CHARS);
    assert_eq!(sanitize_gpu_model_name(&exact, GPU_NAME_MAX_CHARS), exact);
    let over = "X".repeat(GPU_NAME_MAX_CHARS + 1);
    let truncated = sanitize_gpu_model_name(&over, GPU_NAME_MAX_CHARS);
    assert_eq!(truncated.chars().count(), GPU_NAME_MAX_CHARS);
    assert!(truncated.ends_with('…'));

    // Empty / control-only / Bidi-only inputs collapse cleanly to empty string.
    assert_eq!(sanitize_gpu_model_name("", GPU_NAME_MAX_CHARS), "");
    assert_eq!(
        sanitize_gpu_model_name("\u{202E}\u{0000}\r\n\t", 32),
        ""
    );
}

#[test]
fn clamp_percent_and_fraction_handle_non_finite_extremes_and_exact_bounds() {
    for bad in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MIN,
        -12.5,
        -0.001,
        -0.0,
    ] {
        let clamped = clamp_percent_f32(bad);
        assert_eq!(clamped, 0.0, "expected 0.0 for {bad:?}");
        assert!(clamped.is_sign_positive(), "expected +0.0 for {bad:?}");
    }
    assert_eq!(clamp_percent_f32(0.0), 0.0);
    assert_eq!(clamp_percent_f32(f32::MIN_POSITIVE), f32::MIN_POSITIVE);
    let subnormal_f32 = f32::from_bits(1);
    assert_eq!(clamp_percent_f32(subnormal_f32), subnormal_f32);
    assert_eq!(clamp_percent_f32(42.5), 42.5);
    assert_eq!(clamp_percent_f32(100.0), 100.0);
    for high in [100.001, 142.0, f32::MAX] {
        assert_eq!(clamp_percent_f32(high), 100.0, "expected 100.0 for {high:?}");
    }

    for bad in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MIN,
        -0.4,
        -1e-12,
        -0.0,
    ] {
        let clamped = clamp_fraction_f64(bad);
        assert_eq!(clamped, 0.0, "expected 0.0 for {bad:?}");
        assert!(clamped.is_sign_positive(), "expected +0.0 for {bad:?}");
    }
    assert_eq!(clamp_fraction_f64(0.0), 0.0);
    assert_eq!(clamp_fraction_f64(f64::MIN_POSITIVE), f64::MIN_POSITIVE);
    let subnormal_f64 = f64::from_bits(1);
    assert_eq!(clamp_fraction_f64(subnormal_f64), subnormal_f64);
    assert_eq!(clamp_fraction_f64(0.5), 0.5);
    assert_eq!(clamp_fraction_f64(1.0), 1.0);
    for high in [1.0 + f64::EPSILON, 1.8, f64::MAX] {
        assert_eq!(clamp_fraction_f64(high), 1.0, "expected 1.0 for {high:?}");
    }
}

#[test]
fn format_percent_label_pads_single_digits_rounds_and_clamps() {
    let cases = [
        (f32::NAN, "00.0%"),
        (f32::INFINITY, "00.0%"),
        (f32::NEG_INFINITY, "00.0%"),
        (-12.5, "00.0%"),
        (-0.0, "00.0%"),
        (0.0, "00.0%"),
        (f32::MIN_POSITIVE, "00.0%"),
        (f32::from_bits(1), "00.0%"),
        (0.04, "00.0%"),
        (5.25, "05.2%"),
        (9.9, "09.9%"),
        (10.0, "10.0%"),
        (99.9, "99.9%"),
        (99.96, "100.0%"),
        (100.0, "100.0%"),
        (135.0, "100.0%"),
        (f32::MAX, "100.0%"),
    ];
    for (input, expected) in cases {
        let out = format_percent_label(input);
        assert_eq!(out, expected, "unexpected label for {input:?}");
        for loc in UiLocale::ALL {
            assert_eq!(validate_single_language_copy(loc, &out), Ok(()));
        }
    }
}

#[test]
fn format_temp_badge_handles_absent_non_finite_negative_zero_and_clamps() {
    let cases = [
        (None, "—"),
        (Some(f32::NAN), "—"),
        (Some(f32::INFINITY), "—"),
        (Some(f32::NEG_INFINITY), "—"),
        (Some(-0.0), "0°C"),
        (Some(-0.1), "0°C"),
        (Some(-0.4), "0°C"),
        (Some(-0.5), "-1°C"),
        (Some(-0.6), "-1°C"),
        (Some(-50.0), "-50°C"),
        (Some(-50.1), "-50°C"),
        (Some(-120.0), "-50°C"),
        (Some(f32::MIN), "-50°C"),
        // `f32::round()` rounds halfway cases away from zero (unlike `format!` ties-to-even).
        (Some(64.5), "65°C"),
        (Some(65.4), "65°C"),
        (Some(65.5), "66°C"),
        (Some(250.0), "250°C"),
        (Some(250.1), "250°C"),
        (Some(320.0), "250°C"),
        (Some(f32::MAX), "250°C"),
    ];
    for (input, expected) in cases {
        let out = format_temp_badge(input);
        assert_eq!(out, expected, "unexpected temp badge for {input:?}");
        for loc in UiLocale::ALL {
            assert_eq!(validate_single_language_copy(loc, &out), Ok(()));
        }
    }
}

#[test]
fn format_power_badge_handles_absent_negative_non_finite_and_clamps() {
    let cases = [
        (None, "—"),
        (Some(f32::NAN), "—"),
        (Some(f32::INFINITY), "—"),
        (Some(f32::NEG_INFINITY), "—"),
        (Some(-0.0001), "—"),
        (Some(-4.2), "—"),
        (Some(f32::MIN), "—"),
        (Some(-0.0), "0.0W"),
        (Some(0.0), "0.0W"),
        (Some(f32::MIN_POSITIVE), "0.0W"),
        (Some(42.5), "42.5W"),
        (Some(1999.96), "2000.0W"),
        (Some(2000.0), "2000.0W"),
        (Some(2500.0), "2000.0W"),
        (Some(f32::MAX), "2000.0W"),
    ];
    for (input, expected) in cases {
        let out = format_power_badge(input);
        assert_eq!(out, expected, "unexpected power badge for {input:?}");
        for loc in UiLocale::ALL {
            assert_eq!(validate_single_language_copy(loc, &out), Ok(()));
        }
    }
}

#[test]
fn format_threads_and_fan_badges_match_exact_locales_and_extremes() {
    assert_eq!(format_threads_badge(0, UiLocale::ZhCn), "0 线程");
    assert_eq!(format_threads_badge(0, UiLocale::EnUs), "0 Threads");
    assert_eq!(format_threads_badge(16, UiLocale::ZhCn), "16 线程");
    assert_eq!(format_threads_badge(16, UiLocale::EnUs), "16 Threads");
    assert_eq!(format_threads_badge(1024, UiLocale::ZhCn), "1024 线程");
    assert_eq!(format_threads_badge(1024, UiLocale::EnUs), "1024 Threads");

    assert_eq!(format_fan_badge(0, UiLocale::ZhCn), "0 转/分");
    assert_eq!(format_fan_badge(0, UiLocale::EnUs), "0 RPM");
    assert_eq!(format_fan_badge(1450, UiLocale::ZhCn), "1450 转/分");
    assert_eq!(format_fan_badge(1450, UiLocale::EnUs), "1450 RPM");
    assert_eq!(
        format_fan_badge(u32::MAX, UiLocale::ZhCn),
        format!("{} 转/分", u32::MAX)
    );
    assert_eq!(
        format_fan_badge(u32::MAX, UiLocale::EnUs),
        format!("{} RPM", u32::MAX)
    );

    for loc in UiLocale::ALL {
        for count in [0_usize, 1, 16, 128, 1024] {
            let s = format_threads_badge(count, loc);
            assert_eq!(
                validate_single_language_copy(loc, &s),
                Ok(()),
                "threads badge failed purity ({loc:?}): {s:?}"
            );
        }
        for rpm in [0_u32, 1, 1450, 5000, u32::MAX] {
            let s = format_fan_badge(rpm, loc);
            assert_eq!(
                validate_single_language_copy(loc, &s),
                Ok(()),
                "fan badge failed purity ({loc:?}): {s:?}"
            );
        }
    }
}

#[test]
fn format_vram_ratio_guards_zero_total_overflow_and_overcommit() {
    let cases: &[(u64, u64, f64, &str)] = &[
        (0, 0, 0.0, "0B / 0B"),
        (1024, 0, 0.0, "1KiB / 0B"),
        (0, 8 * GIB, 0.0, "0B / 8.00GiB"),
        (4 * GIB, 8 * GIB, 0.5, "4.00GiB / 8.00GiB"),
        (8 * GIB, 8 * GIB, 1.0, "8.00GiB / 8.00GiB"),
        (10 * GIB, 8 * GIB, 1.0, "10.00GiB / 8.00GiB"),
        (MIB - 1, MIB, (MIB - 1) as f64 / MIB as f64, "1.0MiB / 1.0MiB"),
    ];
    for &(used, total, exp_frac, exp_text) in cases {
        let (frac, text): RatioPair = format_vram_ratio(used, total);
        assert!(frac.is_finite());
        assert!((frac - exp_frac).abs() < 1e-12, "{used}/{total}: {frac}");
        assert_eq!(text, exp_text);
        for loc in UiLocale::ALL {
            assert_eq!(validate_single_language_copy(loc, &text), Ok(()));
        }
    }

    let (max_eq_frac, max_eq_text) = format_vram_ratio(u64::MAX, u64::MAX);
    assert_eq!(max_eq_frac, 1.0);
    assert!(max_eq_text.contains(" / "));

    let (max_over_frac, _) = format_vram_ratio(u64::MAX, 1);
    assert_eq!(max_over_frac, 1.0);
}

#[test]
fn format_ram_ratio_uses_usage_percent_independently_and_clamps_non_finite() {
    let cases: &[(u64, u64, f32, f64, &str)] = &[
        (0, 0, 50.0, 0.5, "0B / 0B"),
        (8 * GIB, 16 * GIB, f32::NAN, 0.0, "8.00GiB / 16.00GiB"),
        (8 * GIB, 16 * GIB, f32::INFINITY, 0.0, "8.00GiB / 16.00GiB"),
        (
            8 * GIB,
            16 * GIB,
            f32::NEG_INFINITY,
            0.0,
            "8.00GiB / 16.00GiB",
        ),
        (8 * GIB, 16 * GIB, -10.0, 0.0, "8.00GiB / 16.00GiB"),
        (8 * GIB, 16 * GIB, -0.0, 0.0, "8.00GiB / 16.00GiB"),
        (0, 16 * GIB, 0.0, 0.0, "0B / 16.00GiB"),
        (16 * GIB, 16 * GIB, 100.0, 1.0, "16.00GiB / 16.00GiB"),
        (20 * GIB, 16 * GIB, 125.0, 1.0, "20.00GiB / 16.00GiB"),
    ];
    for &(used, total, pct, exp_frac, exp_text) in cases {
        let (frac, text): RatioPair = format_ram_ratio(used, total, pct);
        assert!(frac.is_finite());
        assert!((frac - exp_frac).abs() < 1e-12, "pct={pct}: {frac}");
        if exp_frac == 0.0 {
            assert!(frac.is_sign_positive(), "expected +0.0 for pct={pct:?}");
        }
        assert_eq!(text, exp_text);
        for loc in UiLocale::ALL {
            assert_eq!(validate_single_language_copy(loc, &text), Ok(()));
        }
    }
}

#[test]
fn push_sample_clamps_values_and_enforces_sliding_ring_capacity() {
    let mut buf = SampleBuf::new();
    for v in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -5.0,
        -0.0,
        f32::MIN,
        42.0,
        120.0,
        f32::MAX,
    ] {
        push_sample(&mut buf, v);
    }
    assert_eq!(
        buf.iter().copied().collect::<Vec<_>>(),
        vec![0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 42.0, 100.0, 100.0]
    );
    assert!(buf[4].is_sign_positive(), "expected -0.0 sample normalized to +0.0");

    // Fill to exact capacity and verify oldest stays until overflow by 1.
    let mut exact = SampleBuf::new();
    for i in 0..SPARKLINE_LEN {
        push_sample(&mut exact, i as f32);
    }
    assert_eq!(exact.len(), SPARKLINE_LEN);
    assert_eq!(exact.front().copied(), Some(0.0));
    assert_eq!(exact.back().copied(), Some((SPARKLINE_LEN - 1) as f32));

    push_sample(&mut exact, 99.0);
    assert_eq!(exact.len(), SPARKLINE_LEN);
    assert_eq!(exact.front().copied(), Some(1.0));
    assert_eq!(exact.back().copied(), Some(99.0));

    // Overflow over multiple full windows keeps exact trailing SPARKLINE_LEN samples.
    let total = SPARKLINE_LEN * 2 + 5;
    let mut sliding = SampleBuf::new();
    for i in 0..total {
        push_sample(&mut sliding, (i % 101) as f32);
    }
    assert_eq!(sliding.len(), SPARKLINE_LEN);
    let expected: Vec<f32> = ((total - SPARKLINE_LEN)..total)
        .map(|i| (i % 101) as f32)
        .collect();
    assert_eq!(sliding.iter().copied().collect::<Vec<_>>(), expected);
}

#[test]
fn draw_smooth_sparkline_ignores_degenerate_non_finite_and_negative_dimensions() {
    let samples = SampleBuf::from([10.0, 50.0, 90.0]);
    let invalid_sizes: [CanvasSize; 8] = [
        (0.0, 16.0),
        (16.0, 0.0),
        (-10.0, 16.0),
        (16.0, -0.0),
        (f64::NAN, 16.0),
        (32.0, f64::NAN),
        (f64::INFINITY, 16.0),
        (32.0, f64::NEG_INFINITY),
    ];
    for size in invalid_sizes {
        let (status, pixels) = render_sparkline_pixels(32, 16, size, &samples);
        assert_eq!(status, Ok(()), "cairo status error for {size:?}");
        assert!(
            pixels.iter().all(|&px| px == 0),
            "early-return should leave surface untouched for {size:?}"
        );
    }
}

#[test]
fn draw_smooth_sparkline_renders_empty_single_min_full_and_dirty_curves_cleanly() {
    let sunken_px = pack_opaque_argb(&SUNKEN);
    let accent_px = pack_opaque_argb(&ACCENT);

    // Empty and 1-sample renders draw only background + gridlines and produce identical pixels.
    let (empty_status, empty_px) = render_sparkline_pixels(32, 16, (32.0, 16.0), &SampleBuf::new());
    let (one_status, one_px) = render_sparkline_pixels(32, 16, (32.0, 16.0), &SampleBuf::from([50.0]));
    assert_eq!(empty_status, Ok(()));
    assert_eq!(one_status, Ok(()));
    assert_eq!(empty_px, one_px);
    assert!(empty_px.contains(&sunken_px));
    assert!(!empty_px.contains(&accent_px));

    // Curve renders (min 2 pts, full ring, flat extremes, dirty non-finite) succeed and paint accent.
    let full_ring: SampleBuf = (0..SPARKLINE_LEN).map(|i| ((i * 7) % 101) as f32).collect();
    let sample_sets = [
        SampleBuf::from([20.0, 80.0]),
        SampleBuf::from([0.0, 0.0, 0.0]),
        SampleBuf::from([100.0, 100.0, 100.0]),
        SampleBuf::from([f32::NAN, 12.0, f32::INFINITY, f32::NEG_INFINITY, -50.0, 250.0]),
        full_ring,
    ];
    for set in &sample_sets {
        let (status, pixels) = render_sparkline_pixels(48, 24, (48.0, 24.0), set);
        assert_eq!(status, Ok(()));
        assert_ne!(pixels[0], 0);
        assert!(pixels.contains(&accent_px), "missing trailing accent dot");
    }

    // Tiny positive canvas bounds (including h < 4.0 where naive clamp would panic) stay healthy.
    let dirty = SampleBuf::from([f32::NAN, 12.0, f32::INFINITY, 88.0]);
    for size in [
        (0.1, 0.1),
        (1.0, 1.0),
        (2.0, 0.5),
        (32.0, 2.0),
        (32.0, 3.9),
        (32.0, 4.0),
    ] {
        let (status, _) = render_sparkline_pixels(32, 16, size, &dirty);
        assert_eq!(status, Ok(()), "cairo status error for {size:?}");
    }
}

fn make_test_widgets() -> CockpitWidgetRefs {
    CockpitWidgetRefs {
        sampler_badge: gtk4::Label::new(None),
        cpu_big_lbl: gtk4::Label::new(None),
        cpu_temp_badge: gtk4::Label::new(None),
        cpu_freq_badge: gtk4::Label::new(None),
        cpu_cores_badge: gtk4::Label::new(None),
        cpu_spark: gtk4::DrawingArea::new(),
        gpu_name_lbl: gtk4::Label::new(None),
        gpu_big_lbl: gtk4::Label::new(None),
        vram_title: gtk4::Label::new(None),
        vram_val_lbl: gtk4::Label::new(None),
        vram_bar: gtk4::ProgressBar::new(),
        gpu_clock_badge: gtk4::Label::new(None),
        gpu_watts_badge: gtk4::Label::new(None),
        gpu_temps_badge: gtk4::Label::new(None),
        gpu_fan_badge: gtk4::Label::new(None),
        gpu_spark: gtk4::DrawingArea::new(),
        ram_val_lbl: gtk4::Label::new(None),
        ram_bar: gtk4::ProgressBar::new(),
    }
}

fn make_test_snapshot(gpus: Vec<GpuTelemetry>) -> SystemTelemetrySnapshot {
    SystemTelemetrySnapshot {
        cpu: CpuTelemetry {
            usage_percent: 25.0,
            per_core_percent: vec![20.0, 30.0],
            cur_freq_mhz: 3600,
            min_freq_mhz: 800,
            max_freq_mhz: 5000,
            scaling_driver: String::new(),
            scaling_governor: String::new(),
            epp: None,
            available_epp: Vec::new(),
            package_temp_c: Some(52.0),
        },
        memory: MemoryTelemetry {
            total_bytes: 16 * GIB,
            available_bytes: 8 * GIB,
            used_bytes: 8 * GIB,
            usage_percent: 50.0,
            swap_total_bytes: 0,
            swap_free_bytes: 0,
            swap_used_bytes: 0,
            swap_usage_percent: 0.0,
        },
        disks: Vec::new(),
        nvme_temps: Vec::new(),
        gpus,
        network: NetworkTelemetry::default(),
    }
}

fn make_test_gpu() -> GpuTelemetry {
    GpuTelemetry {
        info: GpuDeviceInfo {
            card_name: "card0".to_string(),
            sysfs_card_path: PathBuf::from("/sys/class/drm/card0"),
            sysfs_device_path: PathBuf::from("/sys/class/drm/card0/device"),
            render_node: None,
            pci_bdf: "0000:01:00.0".to_string(),
            vendor_id: "0x1002".to_string(),
            device_id: "0x744c".to_string(),
            driver: "amdgpu".to_string(),
            model_name: "Test GPU Alpha".to_string(),
            has_connected_display: true,
        },
        runtime_suspended: Some(false),
        busy_percent: 64.5,
        engines: GpuEngineUtilization::default(),
        vram_total_bytes: 8 * GIB,
        vram_used_bytes: 4 * GIB,
        sysmem_used_bytes: 0,
        act_freq_mhz: 2100,
        cur_freq_mhz: 2100,
        max_freq_mhz: 2500,
        power_profile: None,
        power_watts: Some(123.4),
        power_cap_watts: Some(250.0),
        pkg_temp_c: Some(67.0),
        vram_temp_c: None,
        fan_rpm: Some(1500),
    }
}

#[test]
fn apply_telemetry_snapshot_resets_all_gpu_widgets_when_gpu_disappears() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let w = make_test_widgets();
            let cpu_hist = RefCell::new(SampleBuf::new());
            let gpu_hist = RefCell::new(SampleBuf::new());

            // Populate every GPU widget from a live snapshot first.
            let with_gpu = make_test_snapshot(vec![make_test_gpu()]);
            apply_telemetry_snapshot(&w, &cpu_hist, &gpu_hist, &with_gpu, loc);
            assert_eq!(w.gpu_name_lbl.text().as_str(), "Test GPU Alpha");
            assert_eq!(w.gpu_big_lbl.text().as_str(), "64.5%");
            assert_eq!(w.vram_val_lbl.text().as_str(), "4.00GiB / 8.00GiB");
            assert!((w.vram_bar.fraction() - 0.5).abs() < 1e-12);
            assert_eq!(w.gpu_clock_badge.text().as_str(), "2100MHz");
            assert_eq!(w.gpu_watts_badge.text().as_str(), "123.4W");
            assert_eq!(w.gpu_temps_badge.text().as_str(), "67°C");
            assert_eq!(w.gpu_fan_badge.text().as_str(), format_fan_badge(1500, loc));
            assert!(!w.gpu_fan_badge.has_css_class("nd-badge-warn"));
            assert_eq!(gpu_hist.borrow().len(), 1);

            // Drop the GPU and ensure no stale name, metric, bar, badge, or history survives.
            let no_gpu = make_test_snapshot(Vec::new());
            apply_telemetry_snapshot(&w, &cpu_hist, &gpu_hist, &no_gpu, loc);
            let exp_name = tr(loc, "显卡设备", "Graphics Processor");
            let exp_vram_title = tr(loc, "显存 / 共享内存：", "GPU Memory:");
            let exp_fan = tr(loc, "未检测到显卡", "No GPU");
            for txt in [exp_name, exp_vram_title, exp_fan] {
                assert_eq!(validate_single_language_copy(loc, txt), Ok(()));
            }
            assert_eq!(w.gpu_name_lbl.text().as_str(), exp_name);
            assert_eq!(w.gpu_big_lbl.text().as_str(), "—");
            assert_eq!(w.vram_title.text().as_str(), exp_vram_title);
            assert_eq!(w.vram_val_lbl.text().as_str(), "—");
            assert_eq!(w.vram_bar.fraction(), 0.0);
            assert!(w.vram_bar.fraction().is_sign_positive());
            assert_eq!(w.gpu_clock_badge.text().as_str(), "—");
            assert_eq!(w.gpu_watts_badge.text().as_str(), "—");
            assert_eq!(w.gpu_temps_badge.text().as_str(), "—");
            assert_eq!(w.gpu_fan_badge.text().as_str(), exp_fan);
            assert!(w.gpu_fan_badge.has_css_class("nd-badge-warn"));
            assert!(gpu_hist.borrow().is_empty());

            for (state, copy) in [
                (Some(true), tr(loc, "显卡休眠中", "GPU asleep")),
                (None, tr(loc, "暂停采样", "Sampling paused")),
            ] {
                let mut paused = make_test_gpu();
                paused.runtime_suspended = state;
                let snapshot = make_test_snapshot(vec![paused.clone()]);
                apply_telemetry_snapshot(&w, &cpu_hist, &gpu_hist, &snapshot, loc);
                assert_eq!(w.gpu_fan_badge.text().as_str(), copy);
                assert_eq!(w.gpu_watts_badge.text().as_str(), "—");
                assert!(gpu_hist.borrow().is_empty());
                let hybrid = make_test_snapshot(vec![paused, make_test_gpu()]);
                assert_eq!(hybrid.primary_gpu().unwrap().runtime_suspended, Some(false));
            }
            // Recover cleanly when a GPU returns.
            apply_telemetry_snapshot(&w, &cpu_hist, &gpu_hist, &with_gpu, loc);
            assert_eq!(w.gpu_name_lbl.text().as_str(), "Test GPU Alpha");
            assert!(!w.gpu_fan_badge.has_css_class("nd-badge-warn"));
            assert_eq!(gpu_hist.borrow().len(), 1);
        }
    });
}
