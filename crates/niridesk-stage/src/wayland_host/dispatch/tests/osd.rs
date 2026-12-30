//! OSD scene bounds, text sanitation, margins and tone combinations.
//! Pure layout tests use no Wayland connection or graphics device.

use super::*;

#[test]
fn osd_scene_in_width_centers_exact_pill_and_sanitizes_hostile_strings() {
    let theme =
        niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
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
                    swatch_rgb: if progress.is_none() {
                        Some([57, 197, 187])
                    } else {
                        None
                    },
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
            assert!(
                !text
                    .text
                    .chars()
                    .any(|c| ALL_17_BIDI.contains(&c) || c.is_control())
            );
        }
    }
}

#[test]
fn osd_bottom_margin_clears_only_visible_bottom_rail_and_clamps_extremes() {
    let pad = OVERLAY_SHADOW_PAD_PX;
    for edge in [StageEdge::Top, StageEdge::Left, StageEdge::Right] {
        assert_eq!(
            compute_stage_osd_bottom_margin(64, edge, true, 60),
            64 - pad
        );
        assert_eq!(
            compute_stage_osd_bottom_margin(64, edge, false, 60),
            64 - pad
        );
    }
    assert_eq!(
        compute_stage_osd_bottom_margin(64, StageEdge::Bottom, true, 60),
        64 + 60 - pad
    );
    assert_eq!(
        compute_stage_osd_bottom_margin(64, StageEdge::Bottom, false, 60),
        64 - pad
    );
    assert_eq!(
        compute_stage_osd_bottom_margin(0, StageEdge::Bottom, true, 0),
        24 - pad
    );
    assert_eq!(
        compute_stage_osd_bottom_margin(24, StageEdge::Bottom, true, 256),
        24 + 256 - pad
    );
    assert_eq!(
        compute_stage_osd_bottom_margin(160, StageEdge::Bottom, true, 999),
        160 + 256 - pad
    );
    assert_eq!(
        compute_stage_osd_bottom_margin(i32::MIN, StageEdge::Bottom, true, -20),
        24 - pad
    );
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
        assert_eq!(
            compute_stage_osd_bottom_margin(m, StageEdge::Bottom, true, z),
            expected
        );
    }
}

#[test]
fn osd_scene_covers_all_tones_swatches_viewport_bounds_and_flags_vt_ff_fusion_bug() {
    let theme =
        niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);

    // Every tone variant renders cleanly with both dark (<110 lum) and bright (>=110 lum) swatches.
    for tone in [
        StageOsdTone::Normal,
        StageOsdTone::Warn,
        StageOsdTone::Muted,
    ] {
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
            &StageOsdState {
                progress: Some(raw),
                ..StageOsdState::default()
            },
            &theme,
            Some(i32::MIN),
        );
        assert_eq!(s.meters[0].fill_fraction, expected);
        assert_eq!(
            s.geometry.surface_width,
            s.geometry.pills[0].rect.width + OVERLAY_SHADOW_PAD_PX * 2
        );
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
        assert!(
            !text
                .text
                .chars()
                .any(|c| ALL_17_BIDI.contains(&c) || c.is_control())
        );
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
        (
            480,
            4096,
            4096,
            (MAX_PHYSICAL_SURFACE_DIM, MAX_PHYSICAL_SURFACE_DIM),
        ),
    ] {
        state.fractional_scale_120 = s120;
        assert_eq!(state.phys_size(lw, lh), expected);
        assert_eq!(safe_phys_size(lw, lh, s120), expected);
    }
}
