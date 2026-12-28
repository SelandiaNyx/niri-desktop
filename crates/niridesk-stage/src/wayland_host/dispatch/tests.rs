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
    assert_eq!((state.bg_logical_w, state.bg_logical_h), (1280, 720));
    assert_eq!((state.rail_logical_w, state.rail_logical_h), (72, 720));
    assert_eq!((state.osd_logical_w, state.osd_logical_h), (0, 0));
    assert!(!state.bg_configured);
    assert!(!state.rail_configured);
    assert!(!state.osd_configured);
    assert!(!state.tooltip_configured);
    assert!(!state.bg_closed);
    assert!(!state.rail_closed);
    assert!(!state.osd_closed);
    assert!(!state.tooltip_closed);
    assert!(!state.pointer_on_rail);
    assert_eq!((state.cursor_x, state.cursor_y), (0.0, 0.0));
    assert_eq!(state.stray_frame_cbs, 0);
    assert!(state.pending_pointer_buttons.is_empty());
    assert!(state.pending_pointer_scrolls.is_empty());
    assert!(state.secondary_bg_sizes.is_empty());
    assert!(state.secondary_rail_sizes.is_empty());
    assert!(state.secondary_bg_configured.is_empty());
    assert!(state.secondary_rail_configured.is_empty());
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
    assert_eq!(clamp_fractional_scale_120(u32::MAX), MAX_FRACTIONAL_SCALE_120);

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
        (480, 4096, 4096, (MAX_PHYSICAL_SURFACE_DIM, MAX_PHYSICAL_SURFACE_DIM)),
        (481, 4097, 4097, (MAX_PHYSICAL_SURFACE_DIM, MAX_PHYSICAL_SURFACE_DIM)),
        (960, 5000, 3000, (MAX_PHYSICAL_SURFACE_DIM, 12_000)),
        (u32::MAX, i32::MAX, -50, (MAX_PHYSICAL_SURFACE_DIM, 4)),
        (u32::MAX, i32::MAX, i32::MAX, (MAX_PHYSICAL_SURFACE_DIM, MAX_PHYSICAL_SURFACE_DIM)),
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
    for scale_120 in [0, 59, 60, 120, 150, 180, 200, 240, 300, 480, 481, 960, u32::MAX] {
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
    assert_eq!(state.pending_pointer_buttons.len(), MAX_PENDING_POINTER_BUTTONS);
    assert_eq!(state.pending_pointer_buttons.first().copied(), Some((0x110, 0.0, 5.0)));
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
    assert_eq!(state.pending_pointer_scrolls.len(), MAX_PENDING_POINTER_SCROLLS);

    // At cap, finite deltas merge into the tail and refresh coordinates.
    state.push_pointer_scroll(5.5, 7.0, 8.0);
    assert_eq!(state.pending_pointer_scrolls.len(), MAX_PENDING_POINTER_SCROLLS);
    assert_eq!(state.pending_pointer_scrolls.last().copied(), Some((15.5, 7.0, 8.0)));

    state.push_pointer_scroll(-20.0, 9.0, 10.0);
    assert_eq!(state.pending_pointer_scrolls.last().copied(), Some((-4.5, 9.0, 10.0)));

    // Overflow guard: merging into +/-INFINITY must leave tail value and coords untouched.
    if let Some(last) = state.pending_pointer_scrolls.last_mut() {
        *last = (f64::MAX, 11.0, 12.0);
    }
    state.push_pointer_scroll(f64::MAX, 99.0, 100.0);
    assert_eq!(state.pending_pointer_scrolls.last().copied(), Some((f64::MAX, 11.0, 12.0)));

    if let Some(last) = state.pending_pointer_scrolls.last_mut() {
        *last = (f64::MIN, 13.0, 14.0);
    }
    state.push_pointer_scroll(f64::MIN, 99.0, 100.0);
    assert_eq!(state.pending_pointer_scrolls.last().copied(), Some((f64::MIN, 13.0, 14.0)));
}

#[test]
fn osd_scene_in_width_centers_exact_pill_and_sanitizes_hostile_strings() {
    let theme = niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let payloads = [
        ("性能调度", Some("平衡"), None),
        ("性能调度", Some("性能"), None),
        ("性能调度", Some("游戏性能"), None),
        ("性能调度（自动）", Some("游戏性能"), None),
        ("音频输出", Some("125%"), Some(125.0 / 150.0)),
    ];

    for vp_w in [1024, 1920, 2560, 3072, 3440, 5120] {
        for (title, val, progress) in payloads {
            let scene = build_osd_scene_in_width(
                &StageOsdState {
                    title: title.to_string(),
                    value_label: val.map(str::to_string),
                    progress,
                    swatch_rgb: if progress.is_none() { Some([57, 197, 187]) } else { None },
                    ..StageOsdState::default()
                },
                &theme,
                Some(vp_w),
            );
            let pill = scene.geometry.pills[0].rect;
            assert_eq!(scene.geometry.surface_width, vp_w);
            assert_eq!(scene.geometry.surface_height, OSD_SURFACE_HEIGHT_PX);
            assert_eq!(scene.geometry.exclusive_zone, 0);
            assert!(
                (pill.x - (vp_w - pill.right())).abs() <= 1,
                "pill not centered for vp_w={vp_w} title={title} val={val:?}: pill={pill:?}"
            );
            assert_eq!(pill.y, OVERLAY_SHADOW_PAD_PX);

            for fill in &scene.fills {
                assert!(fill.rect.x >= pill.x && fill.rect.right() <= pill.right());
                assert!(fill.rect.y >= pill.y && fill.rect.bottom() <= pill.bottom());
            }
            for text in &scene.texts {
                assert!(text.rect.x >= pill.x && text.rect.right() <= pill.right());
                assert!(text.rect.y >= pill.y && text.rect.bottom() <= pill.bottom());
            }
            for meter in &scene.meters {
                assert!(meter.track_rect.x >= pill.x && meter.track_rect.right() <= pill.right());
                assert!(meter.track_rect.y >= pill.y && meter.track_rect.bottom() <= pill.bottom());
            }
            for br in scene.geometry.build_squircle_blur_rects(4.0) {
                assert!(br.x >= pill.x && br.right() <= pill.right());
                assert!(br.y >= pill.y && br.bottom() <= pill.bottom());
            }
        }
    }

    // Tight surface mode (`None` viewport width) matches pill width + 2 * shadow pad.
    let tight = build_osd_scene_in_width(&StageOsdState::default(), &theme, None);
    assert_eq!(
        tight.geometry.surface_width,
        tight.geometry.pills[0].rect.width + OVERLAY_SHADOW_PAD_PX * 2
    );
    assert_eq!(tight.geometry.pills[0].rect.x, OVERLAY_SHADOW_PAD_PX);

    for narrow in [0, -50, 100] {
        let s = build_osd_scene_in_width(&StageOsdState::default(), &theme, Some(narrow));
        assert_eq!(s.geometry.surface_width, 256 + OVERLAY_SHADOW_PAD_PX * 2);
        assert_eq!(s.geometry.pills[0].rect.x, OVERLAY_SHADOW_PAD_PX);
    }
    let huge = build_osd_scene_in_width(&StageOsdState::default(), &theme, Some(99_999));
    assert_eq!(huge.geometry.surface_width, 16_384);
    let hp = huge.geometry.pills[0].rect;
    assert!((hp.x - (16_384 - hp.right())).abs() <= 1);

    // Hostile payload with all 17 Bidi, 65 controls, 18 Unicode whitespace, and non-finite progress.
    let mut hostile_title = String::from("OSD");
    hostile_title.extend(ALL_17_BIDI);
    hostile_title.extend(all_65_controls());
    hostile_title.extend(UNICODE_WS_18);
    hostile_title.push_str("Title");
    let mut hostile_val = String::from("100%");
    hostile_val.extend(ALL_17_BIDI);
    hostile_val.extend(all_65_controls());
    for bad_progress in [Some(f32::NAN), Some(f32::INFINITY), Some(f32::NEG_INFINITY)] {
        let s = build_osd_scene_in_width(
            &StageOsdState {
                title: hostile_title.clone(),
                value_label: Some(hostile_val.clone()),
                progress: bad_progress,
                ..StageOsdState::default()
            },
            &theme,
            Some(1920),
        );
        let pill = s.geometry.pills[0].rect;
        for text in &s.texts {
            assert!(text.rect.x >= pill.x && text.rect.right() <= pill.right());
            assert!(!text.text.chars().any(|c| ALL_17_BIDI.contains(&c) || c.is_control()));
        }
    }
}

#[test]
fn osd_bottom_margin_clears_only_visible_bottom_rail_and_clamps_extremes() {
    let pad = OVERLAY_SHADOW_PAD_PX;
    for edge in [StageEdge::Top, StageEdge::Left, StageEdge::Right] {
        assert_eq!(compute_stage_osd_bottom_margin(64, edge, true, 60), 64 - pad);
        assert_eq!(compute_stage_osd_bottom_margin(64, edge, false, 60), 64 - pad);
    }
    assert_eq!(compute_stage_osd_bottom_margin(64, StageEdge::Bottom, true, 60), 64 + 60 - pad);
    assert_eq!(compute_stage_osd_bottom_margin(64, StageEdge::Bottom, false, 60), 64 - pad);
    assert_eq!(compute_stage_osd_bottom_margin(0, StageEdge::Bottom, true, 0), 24 - pad);
    assert_eq!(compute_stage_osd_bottom_margin(24, StageEdge::Bottom, true, 256), 24 + 256 - pad);
    assert_eq!(compute_stage_osd_bottom_margin(160, StageEdge::Bottom, true, 999), 160 + 256 - pad);
    assert_eq!(compute_stage_osd_bottom_margin(i32::MIN, StageEdge::Bottom, true, -20), 24 - pad);
    assert_eq!(
        compute_stage_osd_bottom_margin(i32::MAX, StageEdge::Bottom, true, i32::MAX),
        160 + 256 - pad
    );
    // Exact clamp boundary values around [24, 160] margin and [0, 256] rail clearance.
    for (m, z, expected) in [
        (23, -1, 24 - pad),
        (24, 0, 24 - pad),
        (25, 1, 26 - pad),
        (159, 255, 414 - pad),
        (160, 256, 416 - pad),
        (161, 257, 416 - pad),
    ] {
        assert_eq!(compute_stage_osd_bottom_margin(m, StageEdge::Bottom, true, z), expected);
    }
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
    assert!(!state.rail_frame_cb_pending && !state.rail_frame_cb_ready);
    assert!(!state.needs_redraw && state.rail_frame_cb.is_none());
    assert!(state.main_device_dev_t.is_none() && state.rail_surface_id.is_none());
    assert!(state.layout.is_none());
    assert_eq!(
        (state.frames_presented, state.frames_discarded, state.presentation_pending),
        (0, 0, 0)
    );
    assert_eq!(
        (state.pointer_enters, state.pill_clicks, state.gap_clicks, state.shadow_pad_clicks),
        (0, 0, 0, 0)
    );

    // Pointer position rejects quiet NaN payload while accepting subnormal finite coordinates.
    let subnormal = f64::from_bits(1);
    let quiet_nan = f64::from_bits(0x7FF8_0000_0000_0001);
    assert!(state.record_pointer_position(subnormal, -subnormal));
    assert!(!state.record_pointer_position(quiet_nan, 1.0));
    assert_eq!((state.cursor_x.to_bits(), state.cursor_y.to_bits()), (subnormal.to_bits(), (-subnormal).to_bits()));

    // Exact button queue boundary: 63 -> 64 accepted, 65 dropped (FIFO retention).
    for i in 0..(MAX_PENDING_POINTER_BUTTONS - 1) {
        state.push_pointer_button(i as u32, i as f64, 0.0);
    }
    state.push_pointer_button(u32::MAX, subnormal, f64::MAX);
    assert_eq!(state.pending_pointer_buttons.len(), MAX_PENDING_POINTER_BUTTONS);
    state.push_pointer_button(0, 1.0, 2.0);
    assert_eq!(state.pending_pointer_buttons.len(), MAX_PENDING_POINTER_BUTTONS);
    assert_eq!(state.pending_pointer_buttons.last().copied(), Some((u32::MAX, subnormal, f64::MAX)));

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
    assert_eq!(state.pending_pointer_scrolls.len(), MAX_PENDING_POINTER_SCROLLS);
    // NaN/Inf at cap do not perturb the tail.
    state.push_pointer_scroll(quiet_nan, 9.0, 9.0);
    state.push_pointer_scroll(f64::INFINITY, 9.0, 9.0);
    assert_eq!(state.pending_pointer_scrolls.last().copied(), Some((15.0, 5.0, 6.0)));
    // Exact finite cancellation merges to 0.0 and updates coordinates.
    state.push_pointer_scroll(-15.0, 7.0, 8.0);
    assert_eq!(state.pending_pointer_scrolls.last().copied(), Some((0.0, 7.0, 8.0)));
    // `f64::MAX + (-10.0)` remains finite and updates tail.
    if let Some(last) = state.pending_pointer_scrolls.last_mut() {
        *last = (f64::MAX, 1.0, 2.0);
    }
    state.push_pointer_scroll(-10.0, 3.0, 4.0);
    assert_eq!(state.pending_pointer_scrolls.last().copied(), Some((f64::MAX, 3.0, 4.0)));
}

#[test]
fn osd_scene_covers_all_tones_swatches_viewport_bounds_and_flags_vt_ff_fusion_bug() {
    let theme = niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);

    // Every tone variant renders cleanly with both dark (<110 lum) and bright (>=110 lum) swatches.
    for tone in [StageOsdTone::Normal, StageOsdTone::Warn, StageOsdTone::Muted] {
        for swatch in [None, Some([0, 0, 0]), Some([255, 255, 255])] {
            let s = build_osd_scene_in_width(
                &StageOsdState {
                    title: String::new(),
                    value_label: Some("   ".to_string()),
                    progress: Some(0.5),
                    swatch_rgb: swatch,
                    tone,
                    ..StageOsdState::default()
                },
                &theme,
                Some(i32::MAX),
            );
            assert_eq!(s.geometry.surface_width, 16_384);
            assert_eq!(s.meters.len(), 1);
            assert!((s.meters[0].fill_fraction - 0.5).abs() < f32::EPSILON);
            assert_eq!(s.texts.len(), 1); // whitespace-only value_label suppressed
            let pill = s.geometry.pills[0].rect;
            assert!((pill.x - (16_384 - pill.right())).abs() <= 1);
        }
    }

    // Clamp progress boundaries and reject negative/zero/i32::MIN viewport widths safely.
    for (raw, expected) in [(-0.5, 0.0), (0.0, 0.0), (1.0, 1.0), (2.5, 1.0)] {
        let s = build_osd_scene_in_width(
            &StageOsdState { progress: Some(raw), ..StageOsdState::default() },
            &theme,
            Some(i32::MIN),
        );
        assert_eq!(s.meters[0].fill_fraction, expected);
        assert_eq!(s.geometry.surface_width, s.geometry.pills[0].rect.width + OVERLAY_SHADOW_PAD_PX * 2);
    }

    // Hostile icon_slot + title + value_label with all 17 Bidi, 65 controls, and 18 non-control WS.
    let mut hostile = String::from("X");
    hostile.extend(ALL_17_BIDI);
    hostile.extend(all_65_controls());
    hostile.extend(UNICODE_WS_18);
    hostile.push('Y');
    let clean = build_osd_scene_in_width(
        &StageOsdState {
            title: hostile.clone(),
            value_label: Some(hostile.clone()),
            icon_slot: Some(hostile),
            ..StageOsdState::default()
        },
        &theme,
        Some(1920),
    );
    for text in &clean.texts {
        assert!(!text.text.chars().any(|c| ALL_17_BIDI.contains(&c) || c.is_control()));
        assert!(!text.text.chars().any(|c| UNICODE_WS_18.contains(&c)));
    }

    // `niridesk-protocol/src/stage/types.rs` (`sanitize_label`) collapses VT (`\u{000B}`) and FF
    // (`\u{000C}`) to ASCII spaces before non-whitespace control stripping.
    let vt_ff = build_osd_scene_in_width(
        &StageOsdState {
            title: "A\x0BB\x0CC".to_string(),
            ..StageOsdState::default()
        },
        &theme,
        Some(1920),
    );
    assert_eq!(vt_ff.texts[0].text, "A B C");

    // Verify `phys_size` rounding and exact saturation boundaries match `multi_output`.
    let mut state = StageWaylandState::new();
    for (s120, lw, lh, expected) in [
        (59, 100, 100, (50, 50)),
        (119, 120, 120, (119, 119)),
        (180, 1, 3, (2, 5)),
        (479, 4096, 4096, (16_350, 16_350)),
        (480, 4096, 4096, (MAX_PHYSICAL_SURFACE_DIM, MAX_PHYSICAL_SURFACE_DIM)),
    ] {
        state.fractional_scale_120 = s120;
        assert_eq!(state.phys_size(lw, lh), expected);
        assert_eq!(safe_phys_size(lw, lh, s120), expected);
    }
}
