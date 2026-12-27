//! Pure-Rust unit tests for `wayland_host::multi_output`: compile-time bounds invariants,
//! configure gating, per-output multi-DPI scaling, logical size resolution via
//! `StageWaylandState::new()`, defensive hardening guards, `wl_output::release` gating, and
//! canonical whitespace-first Bidi/control/Unicode-WS/truncation output-label sanitization.
//!
//! - **Runtime guarantees**: Zero Wayland/EGL/GPU display requirement, zero `env::set_var`, and
//!   zero hardcoded host paths or connector names.

use std::collections::HashMap;

use super::super::dispatch::StageWaylandState;
use super::geometry::{
    MAX_INT_SCALE, MAX_LOGICAL_DIM, MAX_PHYS_DIM, MAX_RAIL_THICKNESS, MAX_SCALE_120,
    MAX_SECONDARY_OUTPUTS, MIN_INT_SCALE, MIN_LOGICAL_DIM, MIN_RAIL_LOGICAL_H, MIN_RAIL_LOGICAL_W,
    MIN_RAIL_THICKNESS, MIN_SCALE_120, OUTPUT_LABEL_MAX_CHARS, WL_OUTPUT_RELEASE_MIN_VERSION,
    cap_target_additions, clamp_int_scale, clamp_logical_size, clamp_rail_exclusive_zone,
    clamp_rail_thickness, clamp_scale_120, format_output_log_label, resolve_bg_logical_size,
    resolve_rail_logical_size, safe_phys_size, safe_u32_size, sanitize_fade_factor,
    sanitize_fft_bins, sanitize_output_label, should_release_wl_output,
};
use super::{
    SecondaryOutputHost, initial_secondary_rail_phys_size, should_render_secondary_surface,
};
use crate::cli::StageEdge;
use crate::output_manager::OutputDescriptor;

type PhysSizeCase = (i32, i32, u32, (i32, i32));
type RailSizeCase = (StageEdge, i32, i32, u32, i32, (i32, i32));
type LabelCase = (&'static str, usize, &'static str);

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Exact 18 non-control, non-ASCII Unicode whitespace scalar values (`char::is_whitespace`).
const UNICODE_NON_CTRL_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

/// Control characters that `sanitize_output_label` treats as word-separating whitespace.
const CTRL_WS_6: [char; 6] = ['\t', '\n', '\u{000B}', '\u{000C}', '\r', '\u{0085}'];

fn all_65_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

const ALL_EDGES: [StageEdge; 4] = [
    StageEdge::Top,
    StageEdge::Bottom,
    StageEdge::Left,
    StageEdge::Right,
];

#[test]
fn secondary_host_starts_empty_and_configure_gate_blocks_unconfigured_outputs() {
    const {
        assert!(MAX_SECONDARY_OUTPUTS > 0 && MAX_SECONDARY_OUTPUTS <= 64);
        assert!(MIN_SCALE_120 == 60 && MAX_SCALE_120 == 480);
        assert!(MIN_SCALE_120 < MAX_SCALE_120);
        assert!(MIN_INT_SCALE == 1 && MAX_INT_SCALE == 4);
        assert!(MIN_INT_SCALE < MAX_INT_SCALE);
        assert!(MIN_LOGICAL_DIM == 1 && MAX_LOGICAL_DIM == 16_384);
        assert!(MIN_RAIL_LOGICAL_W == 320 && MIN_RAIL_LOGICAL_H == 240);
        assert!(MIN_RAIL_THICKNESS > 0 && MIN_RAIL_THICKNESS < MAX_RAIL_THICKNESS);
        assert!(MAX_RAIL_THICKNESS <= MAX_PHYS_DIM);
        assert!(OUTPUT_LABEL_MAX_CHARS > 0 && OUTPUT_LABEL_MAX_CHARS <= 256);
        assert!(WL_OUTPUT_RELEASE_MIN_VERSION == 3);
        assert!(!should_release_wl_output(0));
        assert!(!should_release_wl_output(1));
        assert!(!should_release_wl_output(2));
        assert!(should_release_wl_output(3));
        assert!(should_release_wl_output(4));
        assert!(should_release_wl_output(u32::MAX));
    }

    let host = SecondaryOutputHost::new();
    assert!(!host.has_secondary_surfaces());

    let mut map = HashMap::new();
    for id in [0_u32, 1, 7, u32::MAX] {
        assert!(!should_render_secondary_surface(&map, id));
    }
    map.insert(7, false);
    assert!(!should_render_secondary_surface(&map, 7));
    map.insert(7, true);
    assert!(should_render_secondary_surface(&map, 7));
    assert!(!should_render_secondary_surface(&map, 8));
}

#[test]
fn initial_secondary_rail_phys_size_scales_across_edges_and_dpi() {
    let cases: &[RailSizeCase] = &[
        // Vertical edges scale (thickness, logical_h).
        (StageEdge::Left, 2560, 1440, 150, 80, (100, 1800)),
        (StageEdge::Right, 1920, 1080, 240, 60, (120, 2160)),
        // Horizontal edges scale (logical_w, thickness).
        (StageEdge::Top, 3440, 1440, 180, 48, (5160, 72)),
        (StageEdge::Bottom, 2560, 1440, 150, 80, (3200, 100)),
        // Degenerate descriptor dimensions floor at MIN_RAIL_LOGICAL_{W,H}.
        (
            StageEdge::Left,
            10,
            10,
            120,
            40,
            (40, MIN_RAIL_LOGICAL_H),
        ),
        (
            StageEdge::Top,
            10,
            10,
            120,
            40,
            (MIN_RAIL_LOGICAL_W, 40),
        ),
        // Extreme thickness clamps into [MIN_RAIL_THICKNESS, MAX_RAIL_THICKNESS].
        (
            StageEdge::Left,
            1920,
            1080,
            120,
            -20,
            (MIN_RAIL_THICKNESS, 1080),
        ),
        (
            StageEdge::Bottom,
            1920,
            1080,
            120,
            i32::MAX,
            (1920, MAX_RAIL_THICKNESS),
        ),
    ];

    for &(edge, lw, lh, scale_120, thickness, expected) in cases {
        let mut desc = OutputDescriptor::new(2);
        desc.logical_w = lw;
        desc.logical_h = lh;
        desc.fractional_scale_120 = scale_120;
        assert_eq!(
            initial_secondary_rail_phys_size(Some(&desc), edge, thickness),
            expected,
            "edge={edge:?} ({lw}x{lh}@{scale_120}) t={thickness}"
        );
    }

    // Consistency with `OutputDescriptor::phys_size` on normal monitors.
    let mut normal = OutputDescriptor::new(3);
    normal.logical_w = 2560;
    normal.logical_h = 1440;
    normal.fractional_scale_120 = 210; // 1.75x
    assert_eq!(
        initial_secondary_rail_phys_size(Some(&normal), StageEdge::Right, 64),
        normal.phys_size(64, normal.logical_h)
    );
    assert_eq!(
        initial_secondary_rail_phys_size(Some(&normal), StageEdge::Top, 64),
        normal.phys_size(normal.logical_w, 64)
    );

    // Fallback dimensions when descriptor is unavailable.
    for edge in ALL_EDGES {
        let expected = if edge.is_vertical() {
            (80, 1080)
        } else {
            (1920, 80)
        };
        assert_eq!(initial_secondary_rail_phys_size(None, edge, 80), expected);
    }
    assert_eq!(
        initial_secondary_rail_phys_size(None, StageEdge::Left, -5),
        (MIN_RAIL_THICKNESS, 1080)
    );
}

#[test]
fn hardening_guards_cap_outputs_clamp_geometry_dpi_and_floats() {
    // Output count cap prevents unbounded allocation.
    assert_eq!(cap_target_additions(0, MAX_SECONDARY_OUTPUTS), MAX_SECONDARY_OUTPUTS);
    assert_eq!(cap_target_additions(3, MAX_SECONDARY_OUTPUTS), MAX_SECONDARY_OUTPUTS - 3);
    assert_eq!(cap_target_additions(MAX_SECONDARY_OUTPUTS, MAX_SECONDARY_OUTPUTS), 0);
    assert_eq!(cap_target_additions(MAX_SECONDARY_OUTPUTS + 5, MAX_SECONDARY_OUTPUTS), 0);
    assert_eq!(cap_target_additions(0, 0), 0);
    assert_eq!(cap_target_additions(usize::MAX, MAX_SECONDARY_OUTPUTS), 0);

    // Scale, logical size, and u32 size clamps.
    assert_eq!(clamp_scale_120(0), MIN_SCALE_120);
    assert_eq!(clamp_scale_120(120), 120);
    assert_eq!(clamp_scale_120(150), 150);
    assert_eq!(clamp_scale_120(9999), MAX_SCALE_120);
    assert_eq!(clamp_int_scale(i32::MIN), MIN_INT_SCALE);
    assert_eq!(clamp_int_scale(0), MIN_INT_SCALE);
    assert_eq!(clamp_int_scale(2), 2);
    assert_eq!(clamp_int_scale(99), MAX_INT_SCALE);
    assert_eq!(clamp_logical_size(0, -10), (MIN_LOGICAL_DIM, MIN_LOGICAL_DIM));
    assert_eq!(clamp_logical_size(i32::MAX, 20_000), (MAX_LOGICAL_DIM, MAX_LOGICAL_DIM));
    assert_eq!(safe_u32_size(i32::MIN), 0);
    assert_eq!(safe_u32_size(-1), 0);
    assert_eq!(safe_u32_size(640), 640);
    assert_eq!(safe_u32_size(i32::MAX), MAX_PHYS_DIM as u32);

    // Multi-DPI fractional physical size matrix (including half-away-from-zero rounding and cap).
    let phys_cases: &[PhysSizeCase] = &[
        (1, 3, 60, (1, 2)),                          // 0.5x rounding: 0.5 -> 1, 1.5 -> 2
        (1920, 1080, 90, (1440, 810)),               // 0.75x
        (1920, 1080, 120, (1920, 1080)),             // 1.0x
        (2560, 1440, 150, (3200, 1800)),             // 1.25x
        (2560, 1440, 180, (3840, 2160)),             // 1.5x
        (1080, 1920, 240, (2160, 3840)),             // 2.0x portrait
        (MAX_LOGICAL_DIM, 4000, 480, (MAX_PHYS_DIM, 16_000)),
        (i32::MAX, -50, 9999, (MAX_PHYS_DIM, 4)),
        (i32::MIN, 0, 0, (1, 1)),
    ];
    for &(lw, lh, s120, expected) in phys_cases {
        assert_eq!(safe_phys_size(lw, lh, s120), expected, "({lw}x{lh}@{s120})");
    }

    // Rail thickness and exclusive zone guards reject negative subtraction and overflow.
    assert_eq!(clamp_rail_thickness(i32::MAX, i32::MAX, 14), MAX_RAIL_THICKNESS);
    assert_eq!(clamp_rail_thickness(40, -100, -10), 40);
    assert_eq!(clamp_rail_thickness(-10, -20, 0), MIN_RAIL_THICKNESS);
    assert_eq!(clamp_rail_exclusive_zone(i32::MAX, 10), MAX_RAIL_THICKNESS);
    assert_eq!(clamp_rail_exclusive_zone(36, -50), 36);
    assert_eq!(clamp_rail_exclusive_zone(-5, -1), 0);

    // Non-finite float guards sanitize NaN/Inf/extreme fade and FFT inputs.
    for bad in [f32::NAN, -f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MIN] {
        assert_eq!(sanitize_fade_factor(bad), 0.0);
    }
    assert_eq!(sanitize_fade_factor(-0.0), 0.0);
    assert_eq!(sanitize_fade_factor(0.0), 0.0);
    assert_eq!(sanitize_fade_factor(f32::MIN_POSITIVE), f32::MIN_POSITIVE);
    assert_eq!(sanitize_fade_factor(0.625), 0.625);
    assert_eq!(sanitize_fade_factor(1.0), 1.0);
    assert_eq!(sanitize_fade_factor(1.75), 1.0);
    assert_eq!(sanitize_fade_factor(f32::MAX), 1.0);

    let mut raw_fft = [0.25_f32; 32];
    raw_fft[0] = f32::NAN;
    raw_fft[1] = f32::INFINITY;
    raw_fft[2] = f32::NEG_INFINITY;
    raw_fft[3] = -0.5;
    raw_fft[4] = 2.5;
    raw_fft[31] = 0.9;
    let clean_fft = sanitize_fft_bins(&raw_fft);
    assert_eq!(clean_fft[0], 0.0);
    assert_eq!(clean_fft[1], 0.0);
    assert_eq!(clean_fft[2], 0.0);
    assert_eq!(clean_fft[3], 0.0);
    assert_eq!(clean_fft[4], 1.0);
    assert_eq!(clean_fft[5], 0.25);
    assert_eq!(clean_fft[31], 0.9);
    assert!(clean_fft.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));

    // wl_output::release is valid strictly for protocol version >= 3.
    assert!(!should_release_wl_output(1));
    assert!(!should_release_wl_output(2));
    assert!(should_release_wl_output(3));
    assert!(should_release_wl_output(4));
}

#[test]
fn resolve_sizes_and_output_log_label_work_without_wayland_display() {
    let mut state = StageWaylandState::new();

    // Missing output falls back safely.
    assert_eq!(resolve_bg_logical_size(&state, 42), (1920, 1080));
    assert_eq!(resolve_rail_logical_size(&state, 42, StageEdge::Top), (1920, 1080));
    assert_eq!(format_output_log_label(&state, 42), "unknown");

    // Populate descriptor via OutputManager.
    state.output_manager.register_output(5);
    state.output_manager.update_mode(5, 2560, 1440, 144_000);
    state.output_manager.update_description(5, "Studio \u{202E}Panel\r\nPro".to_string());
    assert_eq!(resolve_bg_logical_size(&state, 5), (2560, 1440));
    assert_eq!(format_output_log_label(&state, 5), "Studio Panel Pro");

    // Connector name takes precedence over description and truncates cleanly at 96 chars.
    state.output_manager.update_name(5, "  OUT-A\t\u{200F}1  ".to_string());
    assert_eq!(format_output_log_label(&state, 5), "OUT-A 1");

    state.output_manager.update_description(5, "D".repeat(120));
    state.output_manager.update_name(5, "\u{202E}\t\n".to_string());
    let desc_label = format_output_log_label(&state, 5);
    assert_eq!(desc_label.chars().count(), OUTPUT_LABEL_MAX_CHARS);
    assert!(desc_label.ends_with('…'));

    // `secondary_bg_sizes` overrides OutputManager and clamps out-of-range values.
    state.secondary_bg_sizes.insert(5, (0, 99_999));
    assert_eq!(resolve_bg_logical_size(&state, 5), (MIN_LOGICAL_DIM, MAX_LOGICAL_DIM));
    state.secondary_bg_sizes.insert(5, (3440, 1440));
    assert_eq!(resolve_bg_logical_size(&state, 5), (3440, 1440));

    // `resolve_rail_logical_size` picks `rh` for vertical edges, `rw` for horizontal edges,
    // and ignores non-positive configured extents.
    state.secondary_rail_sizes.insert(5, (1280, 720));
    assert_eq!(resolve_rail_logical_size(&state, 5, StageEdge::Left), (2560, 720));
    assert_eq!(resolve_rail_logical_size(&state, 5, StageEdge::Right), (2560, 720));
    assert_eq!(resolve_rail_logical_size(&state, 5, StageEdge::Top), (1280, 1440));
    assert_eq!(resolve_rail_logical_size(&state, 5, StageEdge::Bottom), (1280, 1440));

    state.secondary_rail_sizes.insert(5, (0, -10));
    assert_eq!(resolve_rail_logical_size(&state, 5, StageEdge::Left), (2560, 1440));
    assert_eq!(resolve_rail_logical_size(&state, 5, StageEdge::Top), (2560, 1440));

    state.secondary_rail_sizes.insert(5, (50, 50));
    assert_eq!(
        resolve_rail_logical_size(&state, 5, StageEdge::Right),
        (2560, MIN_RAIL_LOGICAL_H)
    );
    assert_eq!(
        resolve_rail_logical_size(&state, 5, StageEdge::Bottom),
        (MIN_RAIL_LOGICAL_W, 1440)
    );

    // Output with Bidi-only / empty metadata falls back to "unknown".
    state.output_manager.register_output(9);
    state.output_manager.update_name(9, CANONICAL_17_BIDI.into_iter().collect());
    assert_eq!(format_output_log_label(&state, 9), "unknown");
}

#[test]
fn sanitize_output_label_normalizes_whitespace_before_stripping_bidi() {
    let bidi_blob: String = CANONICAL_17_BIDI.into_iter().collect();
    let cases: &[LabelCase] = &[
        ("", 16, ""),
        ("   \t\r\n\u{0085}\u{00A0}\u{2003}\u{3000}", 16, ""),
        ("  DP-1\r\n\tDell\u{202E}\u{0007}\0  U2723QE  ", 64, "DP-1 Dell U2723QE"),
        ("\u{2066}\u{2069}\u{200F}\u{061C}\t\n  ", 16, ""),
        ("HDMI-A-1 Primary Display", 10, "HDMI-A-1…"),
        ("DP-2", 0, ""),
        ("1234567890   ", 10, "1234567890"),
        ("A\x0BB", 10, "A B"),
        ("A\x0CB", 10, "A B"),
        ("A\x0B\x0C\u{0085}B", 10, "A B"),
        ("A\u{0085}B", 10, "A B"),
        ("A\u{00A0}\u{2003}\u{3000}B", 10, "A B"),
        ("A\u{2028}B\u{2029}C", 10, "A B C"),
        ("A\x1b\x7f\u{009F}B", 10, "AB"),
        ("ab", 1, "…"),
        ("ab", 2, "ab"),
        ("abc", 2, "a…"),
        ("显示器 1 🎵", 6, "显示器 1…"),
        ("ab cd", 4, "ab…"),
    ];
    for &(input, max_chars, expected) in cases {
        assert_eq!(
            sanitize_output_label(input, max_chars),
            expected,
            "input={input:?} max_chars={max_chars}"
        );
    }

    assert_eq!(sanitize_output_label(&format!("{bidi_blob}OK"), 10), "OK");
    assert_eq!(sanitize_output_label(&bidi_blob, 10), "");
    assert_eq!(sanitize_output_label(&"X".repeat(10_000), 6).chars().count(), 6);

    // Every `max_chars` in `0..=20` obeys scalar cap, strips all 17 Bidi chars, and never panics.
    let mixed = format!("  {bidi_blob}Aé\r\n中\u{0085}🎵\u{3000}Display\x07\u{202E}End  ");
    for cap in 0..=20 {
        let out = sanitize_output_label(&mixed, cap);
        assert!(out.chars().count() <= cap, "cap={cap} out={out:?}");
        assert!(!out.chars().any(|c| CANONICAL_17_BIDI.contains(&c)));
        assert!(!out.chars().any(char::is_control));
        assert!(!out.starts_with(' ') && !out.ends_with(' '));
        if cap > 0 && out != sanitize_output_label(&mixed, 64) {
            assert!(out.ends_with('…'), "expected ellipsis at cap={cap}, got {out:?}");
        }
    }
}

#[test]
fn sanitize_output_label_handles_every_bidi_control_and_unicode_ws_individually() {
    // Confirm the three canonical character classes have exact expected cardinalities.
    assert_eq!(all_65_controls().count(), 65);
    assert_eq!(CANONICAL_17_BIDI.len(), 17);
    assert_eq!(UNICODE_NON_CTRL_WS_18.len(), 18);
    assert!(UNICODE_NON_CTRL_WS_18.iter().all(|c| !c.is_ascii() && !c.is_control() && c.is_whitespace()));

    // All 17 Bidi/format chars strip cleanly in prefix, middle, suffix, and standalone positions.
    for ch in CANONICAL_17_BIDI {
        let cp = ch as u32;
        assert_eq!(sanitize_output_label(&format!("{ch}"), 16), "", "solo U+{cp:04X}");
        assert_eq!(sanitize_output_label(&format!("{ch}A"), 16), "A", "prefix U+{cp:04X}");
        assert_eq!(sanitize_output_label(&format!("A{ch}B"), 16), "AB", "mid U+{cp:04X}");
        assert_eq!(sanitize_output_label(&format!("A{ch}"), 16), "A", "suffix U+{cp:04X}");
        // Bidi adjacent to whitespace still collapses whitespace cleanly without leaving holes.
        assert_eq!(sanitize_output_label(&format!("A {ch} B"), 16), "A B", "ws+bidi U+{cp:04X}");
    }

    // All 65 C0/DEL/C1 controls: 6 whitespace controls fold to ' '; remaining 59 strip silently.
    for ch in all_65_controls() {
        let cp = ch as u32;
        assert_eq!(sanitize_output_label(&format!("{ch}"), 16), "", "solo ctrl U+{cp:04X}");
        assert_eq!(sanitize_output_label(&format!("{ch}A{ch}"), 16), "A", "wrap ctrl U+{cp:04X}");
        let expected_mid = if CTRL_WS_6.contains(&ch) { "A B" } else { "AB" };
        assert_eq!(
            sanitize_output_label(&format!("A{ch}B"), 16),
            expected_mid,
            "mid ctrl U+{cp:04X}"
        );
    }

    // All 18 non-control non-ASCII Unicode whitespace chars collapse to a single ASCII space.
    for ch in UNICODE_NON_CTRL_WS_18 {
        let cp = ch as u32;
        assert_eq!(sanitize_output_label(&format!("{ch}"), 16), "", "solo ws U+{cp:04X}");
        assert_eq!(sanitize_output_label(&format!("{ch}A{ch}"), 16), "A", "wrap ws U+{cp:04X}");
        assert_eq!(sanitize_output_label(&format!("A{ch}{ch}B"), 16), "A B", "run ws U+{cp:04X}");
    }

    // Tight truncation boundaries with pending spaces, stripped Bidi, and `usize::MAX`.
    assert_eq!(sanitize_output_label("a ", 1), "a");
    assert_eq!(sanitize_output_label("a\u{202E}", 1), "a");
    assert_eq!(sanitize_output_label("a \u{202E}", 1), "a");
    assert_eq!(sanitize_output_label("a b", 1), "…");
    assert_eq!(sanitize_output_label("a b", 2), "a…");
    assert_eq!(sanitize_output_label("a b", 3), "a b");
    assert_eq!(sanitize_output_label("a b c", 3), "a…");
    assert_eq!(sanitize_output_label("a b", usize::MAX), "a b");
    assert_eq!(sanitize_output_label("A\u{061C}é\u{202E}中🎵", 4), "Aé中🎵");
    assert_eq!(sanitize_output_label("A\u{061C}é\u{202E}中🎵", 3), "Aé…");
}

#[test]
fn numeric_boundaries_overflow_guards_and_secondary_size_edge_cases() {
    // `cap_target_additions` saturates across usize boundaries.
    assert_eq!(cap_target_additions(0, usize::MAX), usize::MAX);
    assert_eq!(cap_target_additions(usize::MAX, usize::MAX), 0);
    assert_eq!(cap_target_additions(MAX_SECONDARY_OUTPUTS - 1, MAX_SECONDARY_OUTPUTS), 1);
    assert_eq!(cap_target_additions(MAX_SECONDARY_OUTPUTS + 1, MAX_SECONDARY_OUTPUTS), 0);

    // Exact +/-1 boundaries around every scale/dimension clamp.
    assert_eq!(clamp_scale_120(MIN_SCALE_120 - 1), MIN_SCALE_120);
    assert_eq!(clamp_scale_120(MIN_SCALE_120), MIN_SCALE_120);
    assert_eq!(clamp_scale_120(MAX_SCALE_120), MAX_SCALE_120);
    assert_eq!(clamp_scale_120(MAX_SCALE_120 + 1), MAX_SCALE_120);
    assert_eq!(clamp_scale_120(u32::MAX), MAX_SCALE_120);
    assert_eq!(clamp_int_scale(MIN_INT_SCALE - 1), MIN_INT_SCALE);
    assert_eq!(clamp_int_scale(MAX_INT_SCALE + 1), MAX_INT_SCALE);
    assert_eq!(clamp_int_scale(i32::MAX), MAX_INT_SCALE);
    assert_eq!(
        clamp_logical_size(MIN_LOGICAL_DIM - 1, MAX_LOGICAL_DIM + 1),
        (MIN_LOGICAL_DIM, MAX_LOGICAL_DIM)
    );
    assert_eq!(clamp_logical_size(i32::MIN, i32::MAX), (MIN_LOGICAL_DIM, MAX_LOGICAL_DIM));
    assert_eq!(safe_u32_size(0), 0);
    assert_eq!(safe_u32_size(1), 1);
    assert_eq!(safe_u32_size(MAX_PHYS_DIM), MAX_PHYS_DIM as u32);
    assert_eq!(safe_u32_size(MAX_PHYS_DIM + 1), MAX_PHYS_DIM as u32);

    // Rail thickness & exclusive zone exact threshold and negative-overflow combinations.
    assert_eq!(clamp_rail_thickness(MIN_RAIL_THICKNESS - 1, 0, 0), MIN_RAIL_THICKNESS);
    assert_eq!(clamp_rail_thickness(MAX_RAIL_THICKNESS + 1, 0, 0), MAX_RAIL_THICKNESS);
    assert_eq!(clamp_rail_thickness(i32::MIN, i32::MIN, i32::MIN), MIN_RAIL_THICKNESS);
    assert_eq!(clamp_rail_thickness(MAX_RAIL_THICKNESS, 1, 1), MAX_RAIL_THICKNESS);
    assert_eq!(clamp_rail_exclusive_zone(i32::MIN, i32::MIN), 0);
    assert_eq!(clamp_rail_exclusive_zone(0, 0), 0);
    assert_eq!(clamp_rail_exclusive_zone(MAX_RAIL_THICKNESS, 1), MAX_RAIL_THICKNESS);
    assert_eq!(clamp_rail_exclusive_zone(MAX_RAIL_THICKNESS + 1, -50), MAX_RAIL_THICKNESS);

    // Subnormal, -0.0 sign, epsilon, and NaN payload checks for float sanitizers.
    let subnormal = f32::from_bits(1);
    let quiet_nan = f32::from_bits(0x7FC0_0001);
    assert_eq!(sanitize_fade_factor(quiet_nan), 0.0);
    assert_eq!(sanitize_fade_factor(subnormal), subnormal);
    assert_eq!(sanitize_fade_factor(-f32::MIN_POSITIVE), 0.0);
    assert_eq!(sanitize_fade_factor(-0.0), 0.0);
    // Rust's `f32::clamp` preserves `-0.0` because `-0.0 < 0.0` is false; numerically equals `0.0`.
    assert!(sanitize_fade_factor(-0.0).is_sign_negative());
    assert_eq!(sanitize_fade_factor(1.0 - f32::EPSILON), 1.0 - f32::EPSILON);
    assert_eq!(sanitize_fade_factor(1.0 + f32::EPSILON), 1.0);
    let fft_bad = [quiet_nan; 32];
    assert!(sanitize_fft_bins(&fft_bad).iter().all(|&v| v == 0.0 && v.is_sign_positive()));
    let mut fft_edges = [0.0_f32; 32];
    fft_edges[0] = subnormal;
    fft_edges[15] = 1.0 + f32::EPSILON;
    fft_edges[31] = -subnormal;
    let fft_clean = sanitize_fft_bins(&fft_edges);
    assert_eq!(fft_clean[0], subnormal);
    assert_eq!(fft_clean[15], 1.0);
    assert_eq!(fft_clean[31], 0.0);

    // `should_render_secondary_surface` isolates multiple outputs including `u32::MAX`.
    let mut configured = HashMap::new();
    configured.insert(0, true);
    configured.insert(u32::MAX, false);
    assert!(should_render_secondary_surface(&configured, 0));
    assert!(!should_render_secondary_surface(&configured, u32::MAX));
    configured.remove(&0);
    assert!(!should_render_secondary_surface(&configured, 0));
    assert_eq!(
        initial_secondary_rail_phys_size(None, StageEdge::Right, i32::MAX),
        (MAX_RAIL_THICKNESS, 1080)
    );
    let mut extreme = OutputDescriptor::new(u32::MAX);
    extreme.logical_w = i32::MIN;
    extreme.logical_h = i32::MAX;
    extreme.fractional_scale_120 = u32::MAX;
    assert_eq!(
        initial_secondary_rail_phys_size(Some(&extreme), StageEdge::Left, 40),
        (160, MAX_PHYS_DIM)
    );
    assert_eq!(
        initial_secondary_rail_phys_size(Some(&extreme), StageEdge::Bottom, 40),
        (MIN_RAIL_LOGICAL_W * MAX_INT_SCALE, 160)
    );
}

#[test]
fn resolve_sizes_and_log_label_edge_cases_cover_partial_overrides_and_fallbacks() {
    let mut state = StageWaylandState::new();
    let hostile: String = all_65_controls()
        .chain(CANONICAL_17_BIDI)
        .chain(UNICODE_NON_CTRL_WS_18)
        .collect();

    // Missing output with `secondary_rail_sizes` override still uses `(1920, 1080)` base.
    state.secondary_rail_sizes.insert(u32::MAX, (500, 600));
    assert_eq!(resolve_rail_logical_size(&state, u32::MAX, StageEdge::Left), (1920, 600));
    assert_eq!(resolve_rail_logical_size(&state, u32::MAX, StageEdge::Top), (500, 1080));

    // Partial non-positive pairs override only the axis matching the edge orientation.
    state.output_manager.register_output(11);
    state.output_manager.update_mode(11, 2560, 1440, 60_000);
    state.secondary_rail_sizes.insert(11, (i32::MIN, 500));
    assert_eq!(resolve_rail_logical_size(&state, 11, StageEdge::Left), (2560, 500));
    assert_eq!(resolve_rail_logical_size(&state, 11, StageEdge::Top), (2560, 1440));
    state.secondary_rail_sizes.insert(11, (500, i32::MIN));
    assert_eq!(resolve_rail_logical_size(&state, 11, StageEdge::Right), (2560, 1440));
    assert_eq!(resolve_rail_logical_size(&state, 11, StageEdge::Bottom), (500, 1440));
    state.secondary_rail_sizes.insert(11, (i32::MAX, i32::MAX));
    assert_eq!(resolve_rail_logical_size(&state, 11, StageEdge::Left), (2560, MAX_LOGICAL_DIM));
    assert_eq!(resolve_rail_logical_size(&state, 11, StageEdge::Top), (MAX_LOGICAL_DIM, 1440));

    // `update_name` with all controls+Bidi+Unicode-WS sanitizes to None so description wins.
    state.output_manager.update_description(11, "Fallback Panel".to_string());
    state.output_manager.update_name(11, hostile);
    assert_eq!(format_output_log_label(&state, 11), "Fallback Panel");

    // Exact OUTPUT_LABEL_MAX_CHARS boundary: exact fits without ellipsis; +1 truncates with '…'.
    state.output_manager.update_name(11, "N".repeat(64));
    assert_eq!(format_output_log_label(&state, 11).chars().count(), 64);
    assert!(!format_output_log_label(&state, 11).ends_with('…'));
    state.output_manager.update_name(11, String::new());
    state.output_manager.update_description(11, "E".repeat(OUTPUT_LABEL_MAX_CHARS));
    let exact = format_output_log_label(&state, 11);
    assert_eq!(exact.chars().count(), OUTPUT_LABEL_MAX_CHARS);
    assert!(!exact.ends_with('…'));
    state.output_manager.update_description(11, "E".repeat(OUTPUT_LABEL_MAX_CHARS + 1));
    let over = format_output_log_label(&state, 11);
    assert_eq!(over.chars().count(), OUTPUT_LABEL_MAX_CHARS);
    assert!(over.ends_with('…'));

    // Both connector and description sanitized to empty -> falls back to "unknown".
    state.output_manager.update_name(11, "\u{202E}\u{3000}".to_string());
    state.output_manager.update_description(11, all_65_controls().chain(CANONICAL_17_BIDI).collect());
    assert_eq!(format_output_log_label(&state, 11), "unknown");
    assert_eq!(format_output_log_label(&state, 0), "unknown");
    assert_eq!(format_output_log_label(&state, u32::MAX), "unknown");
}
