//! Unit tests for `wayland_host::dispatch` initial state, dimension/scale clamping,
//! bounded pointer queues, overflow guards, and OSD scene/margin invariants.
//!
//! - **Isolation**: Pure in-memory unit tests; zero live Wayland/EGL, zero `env::set_var`, zero host paths.

use niridesk_design::{ColorMode, EyeCareMode};
use niridesk_ipc::stage::StageOsdState;

use super::super::multi_output::safe_phys_size;
use super::state::{
    MAX_FRACTIONAL_SCALE_120, MAX_LOGICAL_SURFACE_DIM, MAX_PENDING_POINTER_BUTTONS,
    MAX_PENDING_POINTER_SCROLLS, MAX_PHYSICAL_SURFACE_DIM, MIN_FRACTIONAL_SCALE_120,
    StageWaylandState, clamp_fractional_scale_120, clamp_logical_dim,
};
use crate::cli::StageEdge;
use crate::output_manager::OutputDescriptor;
use crate::overlay_layout::{
    OSD_SURFACE_HEIGHT_PX, OVERLAY_SHADOW_PAD_PX, build_osd_scene_in_width,
    compute_stage_osd_bottom_margin,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WS_18: [char; 18] = [
    '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}',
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
}
