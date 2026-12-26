//! Unit tests for `wayland_host::multi_output` configure gating, per-output scaling,
//! defensive hardening guards, and whitespace-first Bidi output-label sanitization.

use std::collections::HashMap;

use super::geometry::{
    MAX_PHYS_DIM, MAX_RAIL_THICKNESS, MAX_SCALE_120, MAX_SECONDARY_OUTPUTS, MIN_RAIL_THICKNESS,
    MIN_SCALE_120, cap_target_additions, clamp_rail_exclusive_zone, clamp_rail_thickness,
    clamp_scale_120, safe_phys_size, sanitize_fade_factor, sanitize_fft_bins,
    sanitize_output_label, should_release_wl_output,
};
use super::{initial_secondary_rail_phys_size, should_render_secondary_surface};
use crate::cli::StageEdge;
use crate::output_manager::OutputDescriptor;

#[test]
fn secondary_configure_gate_blocks_unconfigured_and_closed_outputs() {
    let mut map = HashMap::new();
    assert!(!should_render_secondary_surface(&map, 7));
    map.insert(7, false);
    assert!(!should_render_secondary_surface(&map, 7));
    map.insert(7, true);
    assert!(should_render_secondary_surface(&map, 7));
}

#[test]
fn initial_secondary_rail_phys_size_scales_per_output_dimensions() {
    let mut desc = OutputDescriptor::new(2);
    desc.logical_w = 2560;
    desc.logical_h = 1440;
    desc.fractional_scale_120 = 150; // 1.25x

    assert_eq!(
        initial_secondary_rail_phys_size(Some(&desc), StageEdge::Left, 80),
        (100, 1800)
    );
    assert_eq!(
        initial_secondary_rail_phys_size(Some(&desc), StageEdge::Bottom, 80),
        (3200, 100)
    );
    assert_eq!(
        initial_secondary_rail_phys_size(None, StageEdge::Right, 80),
        (80, 1080)
    );
}

#[test]
fn hardening_guards_cap_outputs_clamp_geometry_floats_and_release_version() {
    // Output count cap prevents unbounded allocation.
    assert_eq!(cap_target_additions(0, MAX_SECONDARY_OUTPUTS), MAX_SECONDARY_OUTPUTS);
    assert_eq!(cap_target_additions(MAX_SECONDARY_OUTPUTS, MAX_SECONDARY_OUTPUTS), 0);
    assert_eq!(cap_target_additions(MAX_SECONDARY_OUTPUTS + 5, MAX_SECONDARY_OUTPUTS), 0);

    // Scale and geometry clamping prevent overflow and zero/huge framebuffer dimensions.
    assert_eq!(clamp_scale_120(0), MIN_SCALE_120);
    assert_eq!(clamp_scale_120(9999), MAX_SCALE_120);
    assert_eq!(safe_phys_size(i32::MAX, -50, 9999), (MAX_PHYS_DIM, 4));
    assert_eq!(clamp_rail_thickness(i32::MAX, i32::MAX, 14), MAX_RAIL_THICKNESS);
    assert_eq!(clamp_rail_thickness(-10, -20, 0), MIN_RAIL_THICKNESS);
    assert_eq!(clamp_rail_exclusive_zone(i32::MAX, 10), MAX_RAIL_THICKNESS);
    assert_eq!(clamp_rail_exclusive_zone(-5, -1), 0);

    // Non-finite float guards sanitize NaN/Inf fade and FFT inputs.
    assert_eq!(sanitize_fade_factor(f32::NAN), 0.0);
    assert_eq!(sanitize_fade_factor(f32::INFINITY), 0.0);
    assert_eq!(sanitize_fade_factor(f32::NEG_INFINITY), 0.0);
    assert_eq!(sanitize_fade_factor(1.75), 1.0);
    assert_eq!(sanitize_fade_factor(-0.25), 0.0);

    let mut raw_fft = [0.25_f32; 32];
    raw_fft[0] = f32::NAN;
    raw_fft[1] = f32::INFINITY;
    raw_fft[2] = -0.5;
    raw_fft[3] = 2.5;
    let clean_fft = sanitize_fft_bins(&raw_fft);
    assert_eq!(clean_fft[0], 0.0);
    assert_eq!(clean_fft[1], 0.0);
    assert_eq!(clean_fft[2], 0.0);
    assert_eq!(clean_fft[3], 1.0);
    assert_eq!(clean_fft[4], 0.25);

    // wl_output::release is valid strictly for protocol version >= 3.
    assert!(!should_release_wl_output(1));
    assert!(!should_release_wl_output(2));
    assert!(should_release_wl_output(3));
    assert!(should_release_wl_output(4));
}

#[test]
fn sanitize_output_label_normalizes_whitespace_before_stripping_bidi() {
    assert_eq!(
        sanitize_output_label("  DP-1\r\n\tDell\u{202E}\u{0007}\0  U2723QE  ", 64),
        "DP-1 Dell U2723QE"
    );
    assert_eq!(
        sanitize_output_label("\u{2066}\u{2069}\u{200F}\u{061C}\t\n  ", 16),
        ""
    );
    assert_eq!(sanitize_output_label("HDMI-A-1 Primary Display", 10), "HDMI-A-1…");
    assert_eq!(sanitize_output_label("DP-2", 0), "");
    assert_eq!(sanitize_output_label("1234567890   ", 10), "1234567890");
    assert_eq!(sanitize_output_label("A\u{0085}B", 10), "A B");
    assert_eq!(sanitize_output_label("ab", 1), "…");
    assert_eq!(
        sanitize_output_label(
            "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}OK",
            10,
        ),
        "OK"
    );
    assert_eq!(sanitize_output_label(&"X".repeat(10_000), 6).chars().count(), 6);
}
