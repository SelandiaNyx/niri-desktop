//! Unit tests for `wayland_host::dispatch` initial state, dimension/scale clamping,
//! bounded pointer queues, overflow guards, and OSD scene/margin invariants.
//!
//! - **Isolation**: Pure in-memory unit tests; zero live Wayland/EGL, zero `env::set_var`, zero host paths.

use niridesk_design::{ColorMode, EyeCareMode};
use niridesk_protocol::stage::{StageOsdState, StageOsdTone};

use super::super::multi_output::safe_phys_size;
use super::state::{
    FeedbackSource, MAX_FRACTIONAL_SCALE_120, MAX_LOGICAL_SURFACE_DIM, MAX_PENDING_POINTER_BUTTONS,
    MAX_PENDING_POINTER_SCROLLS, MAX_PHYSICAL_SURFACE_DIM, MIN_FRACTIONAL_SCALE_120, ScaleTarget,
    StageWaylandState, SurfaceKind, clamp_fractional_scale_120, clamp_logical_dim,
};
use crate::cli::StageEdge;
use crate::output_manager::OutputDescriptor;
use crate::overlay_layout::{
    OSD_SURFACE_HEIGHT_PX, OVERLAY_SHADOW_PAD_PX, build_osd_scene_in_width,
    compute_stage_osd_bottom_margin,
};
use crate::sanitize::is_bidi_or_invisible_format;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Exact 18 non-control, non-ASCII Unicode whitespace scalar values (`\u{0085}` belongs to C1).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

#[test]
fn initial_state_defaults_are_safe_and_idle() {
    let state = StageWaylandState::new();
    assert_eq!(state.fractional_scale_120, 120);
    assert_eq!(state.integer_output_scale, 1);
    assert_eq!(state.osd_scale_120, 120);
    assert_eq!(state.tooltip_scale_120, 120);
    assert_eq!((state.bg_logical_w, state.bg_logical_h), (1, 1));
    assert_eq!((state.osd_logical_w, state.osd_logical_h), (0, 0));
    assert!(!state.bg_configured);
    assert!(state.rail_views.is_empty());
    assert!(!state.osd_configured);
    assert!(!state.tooltip_configured);
    assert!(!state.bg_closed);
    assert!(!state.rail_closed);
    assert!(!state.osd_closed);
    assert!(!state.tooltip_closed);
    assert!(state.pointer_output.is_none());
    assert_eq!((state.cursor_x, state.cursor_y), (0.0, 0.0));
    assert_eq!(state.stray_frame_cbs, 0);
    assert!(state.pending_pointer_buttons.is_empty());
    assert!(state.pending_pointer_scrolls.is_empty());
    assert!(state.secondary_bg_sizes.is_empty());
    assert!(state.secondary_bg_configured.is_empty());
    assert!(state.secondary_bg_closed.is_empty());
    assert!(state.secondary_rail_closed.is_empty());
}

#[test]
fn clamps_fractional_scale_and_surface_dims_against_overflow() {
    // Keep dispatch caps aligned with `output_manager` and `multi_output::geometry` (4.0× / 16 384 px).
    assert_eq!(MIN_FRACTIONAL_SCALE_120, 60);
    assert_eq!(MAX_FRACTIONAL_SCALE_120, 480);
    assert_eq!(MAX_LOGICAL_SURFACE_DIM, 16_384);
    assert_eq!(MAX_PHYSICAL_SURFACE_DIM, 16_384);

    assert_eq!(clamp_fractional_scale_120(0), MIN_FRACTIONAL_SCALE_120);
    assert_eq!(clamp_fractional_scale_120(1), MIN_FRACTIONAL_SCALE_120);
    assert_eq!(clamp_fractional_scale_120(59), MIN_FRACTIONAL_SCALE_120);
    assert_eq!(clamp_fractional_scale_120(60), 60);
    assert_eq!(clamp_fractional_scale_120(120), 120);
    assert_eq!(clamp_fractional_scale_120(240), 240);
    assert_eq!(clamp_fractional_scale_120(480), 480);
    assert_eq!(clamp_fractional_scale_120(481), MAX_FRACTIONAL_SCALE_120);
    assert_eq!(clamp_fractional_scale_120(960), MAX_FRACTIONAL_SCALE_120);
    assert_eq!(
        clamp_fractional_scale_120(u32::MAX),
        MAX_FRACTIONAL_SCALE_120
    );

    assert_eq!(clamp_logical_dim(0), 0);
    assert_eq!(clamp_logical_dim(1), 1);
    assert_eq!(clamp_logical_dim(1920), 1920);
    assert_eq!(clamp_logical_dim(16_384), MAX_LOGICAL_SURFACE_DIM);
    assert_eq!(clamp_logical_dim(16_385), MAX_LOGICAL_SURFACE_DIM);
    assert_eq!(clamp_logical_dim(i32::MAX as u32), MAX_LOGICAL_SURFACE_DIM);
    assert_eq!(clamp_logical_dim(u32::MAX), MAX_LOGICAL_SURFACE_DIM);

    let mut state = StageWaylandState::new();
    for (scale_120, lw, lh, expected) in [
        (0, 1920, 1080, (960, 540)),
        (60, 1, 1, (1, 1)),
        (60, 3, 5, (2, 3)),
        (120, 0, 0, (1, 1)),
        (120, i32::MIN, -1, (1, 1)),
        (150, 1920, 1080, (2400, 1350)),
        (200, 1920, 1080, (3200, 1800)),
        (480, 1920, 1080, (7680, 4320)),
        (
            480,
            4096,
            4096,
            (MAX_PHYSICAL_SURFACE_DIM, MAX_PHYSICAL_SURFACE_DIM),
        ),
        (
            481,
            4097,
            4097,
            (MAX_PHYSICAL_SURFACE_DIM, MAX_PHYSICAL_SURFACE_DIM),
        ),
        (960, 5000, 3000, (MAX_PHYSICAL_SURFACE_DIM, 12_000)),
        (u32::MAX, i32::MAX, -50, (MAX_PHYSICAL_SURFACE_DIM, 4)),
        (
            u32::MAX,
            i32::MAX,
            i32::MAX,
            (MAX_PHYSICAL_SURFACE_DIM, MAX_PHYSICAL_SURFACE_DIM),
        ),
    ] {
        state.fractional_scale_120 = scale_120;
        assert_eq!(
            state.phys_size(lw, lh),
            expected,
            "phys_size({lw}, {lh}) @ scale_120={scale_120}"
        );
    }
}

#[test]
fn dispatch_caps_match_output_manager_and_multi_output_geometry() {
    let mut state = StageWaylandState::new();
    let mut desc = OutputDescriptor::new(1);
    for scale_120 in [
        0,
        59,
        60,
        120,
        150,
        180,
        200,
        240,
        300,
        480,
        481,
        960,
        u32::MAX,
    ] {
        state.fractional_scale_120 = scale_120;
        desc.fractional_scale_120 = scale_120;
        for (lw, lh) in [
            (i32::MIN, -50),
            (0, 1),
            (1920, 1080),
            (4096, 4096),
            (16_384, 4000),
            (i32::MAX, i32::MAX),
        ] {
            let from_dispatch = state.phys_size(lw, lh);
            assert_eq!(
                from_dispatch,
                desc.phys_size(lw, lh),
                "dispatch vs OutputDescriptor mismatch for ({lw}, {lh}) @ {scale_120}"
            );
            assert_eq!(
                from_dispatch,
                safe_phys_size(lw, lh, scale_120),
                "dispatch vs multi_output mismatch for ({lw}, {lh}) @ {scale_120}"
            );
        }
    }
}

#[test]
fn rejects_non_finite_pointer_coords_and_bounds_button_queue() {
    let mut state = StageWaylandState::new();
    assert!(state.record_pointer_position(12.5, 34.0));
    for (bad_x, bad_y) in [
        (f64::NAN, 99.0),
        (1.0, f64::NAN),
        (f64::INFINITY, 0.0),
        (0.0, f64::NEG_INFINITY),
        (f64::NEG_INFINITY, f64::INFINITY),
    ] {
        assert!(!state.record_pointer_position(bad_x, bad_y));
        assert_eq!((state.cursor_x, state.cursor_y), (12.5, 34.0));
    }

    assert!(state.record_pointer_position(-0.0, -42.5));
    assert_eq!((state.cursor_x, state.cursor_y), (0.0, -42.5));
    assert!(state.record_pointer_position(f64::MAX, f64::MIN));
    assert_eq!((state.cursor_x, state.cursor_y), (f64::MAX, f64::MIN));
    assert!(state.record_pointer_position(f64::MIN_POSITIVE, 0.0));
    assert_eq!((state.cursor_x, state.cursor_y), (f64::MIN_POSITIVE, 0.0));

    for (bad_x, bad_y) in [
        (f64::NAN, 10.0),
        (10.0, f64::NAN),
        (f64::INFINITY, 10.0),
        (10.0, f64::NEG_INFINITY),
    ] {
        state.push_pointer_button(0x110, bad_x, bad_y);
    }
    assert!(state.pending_pointer_buttons.is_empty());

    let buttons = [0x110_u32, 0x111, 0x112];
    for i in 0..(MAX_PENDING_POINTER_BUTTONS + 20) {
        state.push_pointer_button(buttons[i % buttons.len()], i as f64, 5.0);
    }
    assert_eq!(
        state.pending_pointer_buttons.len(),
        MAX_PENDING_POINTER_BUTTONS
    );
    assert_eq!(
        state.pending_pointer_buttons.first().copied(),
        Some((0x110, 0.0, 5.0))
    );
    assert_eq!(
        state.pending_pointer_buttons.last().copied(),
        Some((
            buttons[(MAX_PENDING_POINTER_BUTTONS - 1) % buttons.len()],
            (MAX_PENDING_POINTER_BUTTONS - 1) as f64,
            5.0,
        ))
    );
}

#[test]
fn pointer_scroll_queue_enforces_deadzone_bounds_and_merge_overflow_guard() {
    let mut state = StageWaylandState::new();
    for (val, x, y) in [
        (f64::NAN, 1.0, 2.0),
        (f64::INFINITY, 1.0, 2.0),
        (f64::NEG_INFINITY, 1.0, 2.0),
        (10.0, f64::NAN, 2.0),
        (10.0, 1.0, f64::INFINITY),
        (10.0, f64::NEG_INFINITY, 2.0),
        (0.0, 1.0, 2.0),
        (-0.0, 1.0, 2.0),
        (0.005, 1.0, 2.0),
        (0.01, 1.0, 2.0),
        (-0.01, 1.0, 2.0),
        (-0.009_999, 1.0, 2.0),
    ] {
        state.push_pointer_scroll(val, x, y);
    }
    assert!(state.pending_pointer_scrolls.is_empty());

    // Just outside deadzone is accepted.
    state.push_pointer_scroll(0.0101, 1.0, 2.0);
    state.push_pointer_scroll(-0.0101, 3.0, 4.0);
    assert_eq!(state.pending_pointer_scrolls.len(), 2);

    while state.pending_pointer_scrolls.len() < MAX_PENDING_POINTER_SCROLLS {
        state.push_pointer_scroll(10.0, 1.0, 2.0);
    }
    assert_eq!(
        state.pending_pointer_scrolls.len(),
        MAX_PENDING_POINTER_SCROLLS
    );

    // At cap, finite deltas merge into the tail and refresh coordinates.
    state.push_pointer_scroll(5.5, 7.0, 8.0);
    assert_eq!(
        state.pending_pointer_scrolls.len(),
        MAX_PENDING_POINTER_SCROLLS
    );
    assert_eq!(
        state.pending_pointer_scrolls.last().copied(),
        Some((15.5, 7.0, 8.0))
    );

    state.push_pointer_scroll(-20.0, 9.0, 10.0);
    assert_eq!(
        state.pending_pointer_scrolls.last().copied(),
        Some((-4.5, 9.0, 10.0))
    );

    // Overflow guard: merging into +/-INFINITY must leave tail value and coords untouched.
    if let Some(last) = state.pending_pointer_scrolls.last_mut() {
        *last = (f64::MAX, 11.0, 12.0);
    }
    state.push_pointer_scroll(f64::MAX, 99.0, 100.0);
    assert_eq!(
        state.pending_pointer_scrolls.last().copied(),
        Some((f64::MAX, 11.0, 12.0))
    );

    if let Some(last) = state.pending_pointer_scrolls.last_mut() {
        *last = (f64::MIN, 13.0, 14.0);
    }
    state.push_pointer_scroll(f64::MIN, 99.0, 100.0);
    assert_eq!(
        state.pending_pointer_scrolls.last().copied(),
        Some((f64::MIN, 13.0, 14.0))
    );
}

#[test]
fn canonical_unicode_sets_are_exact_and_pairwise_disjoint() {
    let mut found_bidi: Vec<char> = Vec::new();
    let mut found_ctrl: Vec<char> = Vec::new();
    let mut found_non_ctrl_ws: Vec<char> = Vec::new();
    for ch in (0_u32..=char::MAX as u32).filter_map(char::from_u32) {
        if is_bidi_or_invisible_format(ch) {
            found_bidi.push(ch);
        }
        if ch.is_control() {
            found_ctrl.push(ch);
        } else if !ch.is_ascii() && ch.is_whitespace() {
            found_non_ctrl_ws.push(ch);
        }
    }
    let expected_ctrl: Vec<char> = all_65_controls().collect();
    assert_eq!(found_bidi.len(), 17);
    assert_eq!(found_bidi, ALL_17_BIDI.to_vec());
    assert_eq!(found_ctrl.len(), 65);
    assert_eq!(found_ctrl, expected_ctrl);
    assert_eq!(found_non_ctrl_ws.len(), 18);
    assert_eq!(found_non_ctrl_ws, UNICODE_WS_18.to_vec());
    assert!(!ALL_17_BIDI.iter().any(|c| expected_ctrl.contains(c)));
    assert!(!ALL_17_BIDI.iter().any(|c| UNICODE_WS_18.contains(c)));
    assert!(!UNICODE_WS_18.iter().any(|c| expected_ctrl.contains(c)));
}

#[test]
fn state_markers_idle_flags_and_queue_overflow_edges_behave_deterministically() {
    // Exhaustive marker enum distinctness including 0 and u32::MAX payloads.
    let kinds = [
        SurfaceKind::Background,
        SurfaceKind::Rail,
        SurfaceKind::Osd,
        SurfaceKind::Tooltip,
        SurfaceKind::SecondaryBg(0),
        SurfaceKind::SecondaryBg(u32::MAX),
        SurfaceKind::SecondaryRail(0),
        SurfaceKind::SecondaryRail(u32::MAX),
    ];
    for (i, a) in kinds.iter().enumerate() {
        for (j, b) in kinds.iter().enumerate() {
            assert_eq!(a == b, i == j, "{a:?} vs {b:?}");
        }
    }
    let targets = [
        ScaleTarget::Primary,
        ScaleTarget::Osd,
        ScaleTarget::Tooltip,
        ScaleTarget::Secondary(0),
        ScaleTarget::Secondary(u32::MAX),
    ];
    for (i, a) in targets.iter().enumerate() {
        for (j, b) in targets.iter().enumerate() {
            assert_eq!(a == b, i == j, "{a:?} vs {b:?}");
        }
    }
    assert_ne!(FeedbackSource::Surface, FeedbackSource::Default);

    // Additional default flags on `StageWaylandState::new()`.
    let mut state = StageWaylandState::new();
    assert!(!state.outputs_changed && !state.blur_supported && !state.bg_needs_redraw);
    assert!(!state.scale_changed && !state.dmabuf_feedback_done && !state.in_idle_phase);
    assert!(!state.bg_frame_cb_pending && !state.bg_frame_cb_ready);
    assert!(!state.any_frame_pending() && !state.rail_frame_cb_ready);
    assert!(!state.needs_redraw);
    assert!(state.main_device_dev_t.is_none() && state.rail_views.is_empty());
    assert!(state.layout.is_none());
    assert_eq!(
        (
            state.frames_presented,
            state.frames_discarded,
            state.presentation_pending
        ),
        (0, 0, 0)
    );
    assert_eq!(
        (
            state.pointer_enters,
            state.pill_clicks,
            state.gap_clicks,
            state.shadow_pad_clicks
        ),
        (0, 0, 0, 0)
    );

    // Pointer position rejects quiet NaN payload while accepting subnormal finite coordinates.
    let subnormal = f64::from_bits(1);
    let quiet_nan = f64::from_bits(0x7FF8_0000_0000_0001);
    assert!(state.record_pointer_position(subnormal, -subnormal));
    assert!(!state.record_pointer_position(quiet_nan, 1.0));
    assert_eq!(
        (state.cursor_x.to_bits(), state.cursor_y.to_bits()),
        (subnormal.to_bits(), (-subnormal).to_bits())
    );

    // Exact button queue boundary: 63 -> 64 accepted, 65 dropped (FIFO retention).
    for i in 0..(MAX_PENDING_POINTER_BUTTONS - 1) {
        state.push_pointer_button(i as u32, i as f64, 0.0);
    }
    state.push_pointer_button(u32::MAX, subnormal, f64::MAX);
    assert_eq!(
        state.pending_pointer_buttons.len(),
        MAX_PENDING_POINTER_BUTTONS
    );
    state.push_pointer_button(0, 1.0, 2.0);
    assert_eq!(
        state.pending_pointer_buttons.len(),
        MAX_PENDING_POINTER_BUTTONS
    );
    assert_eq!(
        state.pending_pointer_buttons.last().copied(),
        Some((u32::MAX, subnormal, f64::MAX))
    );

    // Scroll queue: subnormal & exact +/-0.01 rejected; just outside accepted; cancellation merges to 0.0.
    state.push_pointer_scroll(subnormal, 0.0, 0.0);
    state.push_pointer_scroll(-subnormal, 0.0, 0.0);
    assert!(state.pending_pointer_scrolls.is_empty());
    state.push_pointer_scroll(0.01 + f64::EPSILON, 1.0, 2.0);
    state.push_pointer_scroll(-0.01 - f64::EPSILON, 3.0, 4.0);
    assert_eq!(state.pending_pointer_scrolls.len(), 2);
    while state.pending_pointer_scrolls.len() < MAX_PENDING_POINTER_SCROLLS - 1 {
        state.push_pointer_scroll(1.0, 0.0, 0.0);
    }
    state.push_pointer_scroll(15.0, 5.0, 6.0);
    assert_eq!(
        state.pending_pointer_scrolls.len(),
        MAX_PENDING_POINTER_SCROLLS
    );
    // NaN/Inf at cap do not perturb the tail.
    state.push_pointer_scroll(quiet_nan, 9.0, 9.0);
    state.push_pointer_scroll(f64::INFINITY, 9.0, 9.0);
    assert_eq!(
        state.pending_pointer_scrolls.last().copied(),
        Some((15.0, 5.0, 6.0))
    );
    // Exact finite cancellation merges to 0.0 and updates coordinates.
    state.push_pointer_scroll(-15.0, 7.0, 8.0);
    assert_eq!(
        state.pending_pointer_scrolls.last().copied(),
        Some((0.0, 7.0, 8.0))
    );
    // `f64::MAX + (-10.0)` remains finite and updates tail.
    if let Some(last) = state.pending_pointer_scrolls.last_mut() {
        *last = (f64::MAX, 1.0, 2.0);
    }
    state.push_pointer_scroll(-10.0, 3.0, 4.0);
    assert_eq!(
        state.pending_pointer_scrolls.last().copied(),
        Some((f64::MAX, 3.0, 4.0))
    );
}

mod osd;
