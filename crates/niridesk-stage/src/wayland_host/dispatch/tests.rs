//! Unit tests for `wayland_host::dispatch` dimension/scale clamping and pointer queue guards.

use super::state::{
    MAX_FRACTIONAL_SCALE_120, MAX_LOGICAL_SURFACE_DIM, MAX_PENDING_POINTER_BUTTONS,
    MAX_PENDING_POINTER_SCROLLS, MAX_PHYSICAL_SURFACE_DIM, MIN_FRACTIONAL_SCALE_120,
    StageWaylandState, clamp_fractional_scale_120, clamp_logical_dim,
};

#[test]
fn clamps_fractional_scale_and_surface_dims_against_overflow() {
    // Keep dispatch caps aligned with `output_manager` and `multi_output::geometry` (4.0× / 16 384 px).
    assert_eq!(MIN_FRACTIONAL_SCALE_120, 60);
    assert_eq!(MAX_FRACTIONAL_SCALE_120, 480);
    assert_eq!(MAX_LOGICAL_SURFACE_DIM, 16_384);
    assert_eq!(MAX_PHYSICAL_SURFACE_DIM, 16_384);

    assert_eq!(clamp_fractional_scale_120(0), MIN_FRACTIONAL_SCALE_120);
    assert_eq!(clamp_fractional_scale_120(59), MIN_FRACTIONAL_SCALE_120);
    assert_eq!(clamp_fractional_scale_120(60), 60);
    assert_eq!(clamp_fractional_scale_120(120), 120);
    assert_eq!(clamp_fractional_scale_120(480), 480);
    assert_eq!(clamp_fractional_scale_120(481), MAX_FRACTIONAL_SCALE_120);
    assert_eq!(clamp_fractional_scale_120(960), MAX_FRACTIONAL_SCALE_120);
    assert_eq!(clamp_fractional_scale_120(u32::MAX), MAX_FRACTIONAL_SCALE_120);

    assert_eq!(clamp_logical_dim(0), 0);
    assert_eq!(clamp_logical_dim(1920), 1920);
    assert_eq!(clamp_logical_dim(16_384), MAX_LOGICAL_SURFACE_DIM);
    assert_eq!(clamp_logical_dim(16_385), MAX_LOGICAL_SURFACE_DIM);
    assert_eq!(clamp_logical_dim(u32::MAX), MAX_LOGICAL_SURFACE_DIM);

    let mut state = StageWaylandState::new();
    for (scale_120, lw, lh, expected) in [
        (0, 1920, 1080, (960, 540)),
        (480, 1920, 1080, (7680, 4320)),
        (480, 4096, 4096, (MAX_PHYSICAL_SURFACE_DIM, MAX_PHYSICAL_SURFACE_DIM)),
        (481, 4097, 4097, (MAX_PHYSICAL_SURFACE_DIM, MAX_PHYSICAL_SURFACE_DIM)),
        (960, 5000, 3000, (MAX_PHYSICAL_SURFACE_DIM, 12_000)),
        (u32::MAX, i32::MAX, -50, (MAX_PHYSICAL_SURFACE_DIM, 4)),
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
    use crate::output_manager::OutputDescriptor;
    use super::super::multi_output::safe_phys_size;

    let mut state = StageWaylandState::new();
    let mut desc = OutputDescriptor::new(1);
    for scale_120 in [0, 60, 120, 180, 240, 480, 481, 960, u32::MAX] {
        state.fractional_scale_120 = scale_120;
        desc.fractional_scale_120 = scale_120;
        for (lw, lh) in [(-50, 0), (1920, 1080), (4096, 4096), (16_384, 4000), (i32::MAX, i32::MAX)] {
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
fn rejects_non_finite_pointer_coords_and_bounds_event_queues() {
    let mut state = StageWaylandState::new();
    assert!(state.record_pointer_position(12.5, 34.0));
    assert!(!state.record_pointer_position(f64::NAN, 99.0));
    assert!(!state.record_pointer_position(1.0, f64::INFINITY));
    assert_eq!((state.cursor_x, state.cursor_y), (12.5, 34.0));

    state.push_pointer_button(0x110, f64::NAN, 10.0);
    assert!(state.pending_pointer_buttons.is_empty());
    for i in 0..(MAX_PENDING_POINTER_BUTTONS + 20) {
        state.push_pointer_button(0x110, i as f64, 5.0);
    }
    assert_eq!(state.pending_pointer_buttons.len(), MAX_PENDING_POINTER_BUTTONS);

    state.push_pointer_scroll(f64::INFINITY, 1.0, 2.0);
    state.push_pointer_scroll(0.005, 1.0, 2.0);
    assert!(state.pending_pointer_scrolls.is_empty());
    for _ in 0..MAX_PENDING_POINTER_SCROLLS {
        state.push_pointer_scroll(10.0, 1.0, 2.0);
    }
    state.push_pointer_scroll(5.5, 7.0, 8.0);
    assert_eq!(state.pending_pointer_scrolls.len(), MAX_PENDING_POINTER_SCROLLS);
    assert_eq!(
        state.pending_pointer_scrolls.last().copied(),
        Some((15.5, 7.0, 8.0))
    );
}

#[test]
fn osd_scene_in_width_centers_exact_pill_and_clears_only_visible_bottom_rail() {
    use niridesk_design::{ColorMode, EyeCareMode};
    use niridesk_ipc::stage::StageOsdState;

    use crate::cli::StageEdge;
    use crate::overlay_layout::{
        OSD_SURFACE_HEIGHT_PX, OVERLAY_SHADOW_PAD_PX, build_osd_scene_in_width,
        compute_stage_osd_bottom_margin,
    };

    let state = StageWaylandState::new();
    assert_eq!((state.osd_logical_w, state.osd_logical_h), (0, 0));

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

    for narrow in [0, -50, 100] {
        let s = build_osd_scene_in_width(&StageOsdState::default(), &theme, Some(narrow));
        assert_eq!(s.geometry.surface_width, 256 + OVERLAY_SHADOW_PAD_PX * 2);
        assert_eq!(s.geometry.pills[0].rect.x, OVERLAY_SHADOW_PAD_PX);
    }
    let huge = build_osd_scene_in_width(&StageOsdState::default(), &theme, Some(99_999));
    assert_eq!(huge.geometry.surface_width, 16_384);
    let hp = huge.geometry.pills[0].rect;
    assert!((hp.x - (16_384 - hp.right())).abs() <= 1);

    let pad = OVERLAY_SHADOW_PAD_PX;
    for edge in [StageEdge::Top, StageEdge::Left, StageEdge::Right] {
        assert_eq!(compute_stage_osd_bottom_margin(64, edge, true, 60), 64 - pad);
        assert_eq!(compute_stage_osd_bottom_margin(64, edge, false, 60), 64 - pad);
    }
    assert_eq!(compute_stage_osd_bottom_margin(64, StageEdge::Bottom, true, 60), 64 + 60 - pad);
    assert_eq!(compute_stage_osd_bottom_margin(64, StageEdge::Bottom, false, 60), 64 - pad);
    assert_eq!(compute_stage_osd_bottom_margin(i32::MIN, StageEdge::Bottom, true, -20), 24 - pad);
    assert_eq!(
        compute_stage_osd_bottom_margin(i32::MAX, StageEdge::Bottom, true, i32::MAX),
        160 + 256 - pad
    );
}
