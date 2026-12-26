//! Unit tests for `overlay_layout.rs` (OSD/Tooltip geometry, preset coverage, and non-finite guards).

use niridesk_design::{ColorMode, EyeCareMode, all_presets};

use super::*;

#[test]
fn osd_scene_renders_cleanly_across_all_19_presets_and_tones() {
    for preset in all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
            for (tone, progress, swatch) in [
                (StageOsdTone::Normal, Some(0.65), None),
                (StageOsdTone::Warn, Some(1.25), None),
                (StageOsdTone::Muted, None, Some([57, 197, 187])),
            ] {
                let scene = build_osd_scene(
                    &StageOsdState {
                        title: "音量调节".to_string(),
                        value_label: Some("125%".to_string()),
                        progress,
                        swatch_rgb: swatch,
                        tone,
                        ..StageOsdState::default()
                    },
                    &theme,
                );
                assert_eq!(scene.geometry.exclusive_zone, 0);
                assert_eq!(scene.geometry.pills.len(), 1);
                assert!(!scene.geometry.build_squircle_blur_rects(4.0).is_empty());
                assert_eq!(scene.meters.len(), usize::from(progress.is_some()));
            }
        }
    }
}

#[test]
fn tooltip_scene_clamps_cleanly_across_all_four_edges() {
    let theme = niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    for (edge, ax, ay) in [
        ("left", 24, -100),
        ("left", 24, 5000),
        ("right", 1900, 500),
        ("top", -50, 24),
        ("bottom", 5000, 1060),
    ] {
        let (scene, placement) = build_tooltip_scene(
            &StageTooltipState {
                primary: "输入法 Fcitx5".to_string(),
                tech_id: Some("fcitx5".to_string()),
                secondary: Some("当前状态：拼音".to_string()),
                edge: edge.to_string(),
                anchor_x: ax,
                anchor_y: ay,
                monitor_w: 1920,
                monitor_h: 1080,
            },
            &theme,
        );
        assert_eq!(scene.geometry.exclusive_zone, 0);
        assert_eq!(scene.geometry.pills.len(), 1);
        assert!(scene.geometry.surface_width <= 460 + OVERLAY_SHADOW_PAD_PX * 2);
        assert_eq!(scene.geometry.surface_height, 54 + OVERLAY_SHADOW_PAD_PX * 2);
        assert_eq!(scene.texts.len(), 3);
        assert!(placement.surface_w == scene.geometry.surface_width);
        assert!(placement.surface_h == scene.geometry.surface_height);
        match placement.edge {
            StageEdge::Left | StageEdge::Right => {
                assert!(placement.margins[0] >= TOOLTIP_EDGE_CLAMP_PX - OVERLAY_SHADOW_PAD_PX);
                assert!(placement.margins[0] + scene.geometry.surface_height <= 1080 + OVERLAY_SHADOW_PAD_PX);
            }
            StageEdge::Top | StageEdge::Bottom => {
                assert!(placement.margins[3] >= TOOLTIP_EDGE_CLAMP_PX - OVERLAY_SHADOW_PAD_PX);
                assert!(placement.margins[3] + scene.geometry.surface_width <= 1920 + OVERLAY_SHADOW_PAD_PX);
            }
        }
    }
}

#[test]
fn guards_non_finite_floats_and_extreme_tooltip_coords() {
    assert_eq!(estimate_text_px("abc", f32::NAN), 0.0);
    assert_eq!(estimate_text_px("abc", f32::INFINITY), 0.0);
    assert_eq!(ceil_px_i32(f32::NAN, 16, 64), 16);
    assert_eq!(color_f32(10, 20, 30, f32::NAN)[3], 0.0);

    let theme = niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let osd = build_osd_scene(
        &StageOsdState {
            title: "Test".to_string(),
            progress: Some(f32::NAN),
            ..StageOsdState::default()
        },
        &theme,
    );
    assert!(osd.meters.is_empty());

    let placement = compute_stage_tooltip_placement(
        &StageTooltipState {
            edge: "top".to_string(),
            anchor_x: i32::MIN,
            anchor_y: i32::MAX,
            monitor_w: i32::MAX,
            monitor_h: i32::MIN,
            ..StageTooltipState::default()
        },
        i32::MAX,
        -10,
        i32::MAX,
    );
    assert!(placement.surface_w > 0 && placement.surface_h > 0);
}

#[test]
fn non_finite_helpers_and_osd_progress_boundaries() {
    assert_eq!(estimate_text_px("", 12.0), 0.0);
    assert_eq!(estimate_text_px("abc", f32::NAN), 0.0);
    assert_eq!(estimate_text_px("abc", f32::INFINITY), 0.0);
    assert_eq!(estimate_text_px("abc", f32::NEG_INFINITY), 0.0);
    assert_eq!(estimate_text_px("abc", 0.0), 0.0);
    assert_eq!(estimate_text_px("abc", -4.0), 0.0);
    // Repeated addition overflows f32 to infinity and falls back to 0.0.
    assert_eq!(estimate_text_px("aa", f32::MAX), 0.0);
    assert!((estimate_text_px("ab", 10.0) - 12.4).abs() < 1e-4);
    assert!((estimate_text_px("中", 10.0) - 10.6).abs() < 1e-4);

    assert_eq!(ceil_px_i32(f32::NAN, 16, 64), 16);
    assert_eq!(ceil_px_i32(f32::INFINITY, 16, 64), 16);
    assert_eq!(ceil_px_i32(f32::NEG_INFINITY, 16, 64), 16);
    assert_eq!(ceil_px_i32(-5.0, 16, 64), 16);
    assert_eq!(ceil_px_i32(999.0, 16, 64), 64);
    assert_eq!(ceil_px_i32(20.1, 16, 64), 21);
    assert_eq!(ceil_px_i32(f32::NAN, 64, 16), 16);
    assert_eq!(ceil_px_i32(-5.0, 64, 16), 16);
    assert_eq!(ceil_px_i32(20.1, 64, 16), 21);
    assert_eq!(ceil_px_i32(999.0, 64, 16), 64);

    assert_eq!(color_f32(255, 0, 128, f32::NAN)[3], 0.0);
    assert_eq!(color_f32(255, 0, 128, f32::INFINITY)[3], 0.0);
    assert_eq!(color_f32(255, 0, 128, f32::NEG_INFINITY)[3], 0.0);
    assert_eq!(color_f32(255, 0, 128, -0.5)[3], 0.0);
    assert_eq!(color_f32(255, 0, 128, 2.0)[3], 1.0);

    let theme = niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let osd = build_osd_scene(
            &StageOsdState {
                title: "Brightness".to_string(),
                progress: Some(bad),
                ..StageOsdState::default()
            },
            &theme,
        );
        assert!(osd.meters.is_empty(), "non-finite progress {bad} must drop meter");
        assert_eq!(osd.geometry.exclusive_zone, 0);
    }

    for (raw, expected) in [(-0.25, 0.0), (0.0, 0.0), (1.0, 1.0), (2.5, 1.0)] {
        let osd = build_osd_scene(
            &StageOsdState {
                title: "Volume".to_string(),
                progress: Some(raw),
                ..StageOsdState::default()
            },
            &theme,
        );
        assert_eq!(osd.meters.len(), 1);
        assert_eq!(osd.meters[0].fill_fraction, expected);
        for fill in &osd.fills {
            assert!(fill.rgba.iter().all(|c| c.is_finite() && (0.0..=1.0).contains(c)));
        }
        for meter in &osd.meters {
            assert!(
                meter
                    .fill_rgba
                    .iter()
                    .chain(meter.track_rgba.iter())
                    .all(|c| c.is_finite() && (0.0..=1.0).contains(c))
            );
        }
    }

    let low_margin = build_osd_scene(
        &StageOsdState {
            bottom_margin_px: i32::MIN,
            ..StageOsdState::default()
        },
        &theme,
    );
    let high_margin = build_osd_scene(
        &StageOsdState {
            bottom_margin_px: i32::MAX,
            ..StageOsdState::default()
        },
        &theme,
    );
    assert_eq!(low_margin.geometry.margin_px, 24);
    assert_eq!(high_margin.geometry.margin_px, 160);
}

#[test]
fn osd_scene_extreme_strings_empty_inputs_and_swatch_contrast() {
    let theme = niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let pad = OVERLAY_SHADOW_PAD_PX;

    let empty = build_osd_scene(&StageOsdState::default(), &theme);
    let empty_pill = empty.geometry.pills[0].rect;
    assert_eq!(empty_pill, IntRect::new(pad, pad, 256, 48));
    assert_eq!(empty.geometry.surface_width, 256 + pad * 2);
    assert_eq!(empty.geometry.surface_height, 48 + pad * 2);
    assert_eq!(empty.geometry.exclusive_zone, 0);
    assert_eq!(empty.texts.len(), 1);
    assert!(empty.meters.is_empty());
    assert_eq!(empty.geometry.build_input_rects(), vec![empty_pill]);
    assert!(!empty.geometry.build_squircle_blur_rects(4.0).is_empty());

    let huge = build_osd_scene(
        &StageOsdState {
            title: "中".repeat(2000),
            value_label: Some("9".repeat(500)),
            progress: Some(0.5),
            tone: StageOsdTone::Muted,
            ..StageOsdState::default()
        },
        &theme,
    );
    let huge_pill = huge.geometry.pills[0].rect;
    assert_eq!(huge_pill, IntRect::new(pad, pad, 360, 48));
    assert_eq!(huge.geometry.surface_width, 360 + pad * 2);
    assert_eq!(huge.geometry.exclusive_zone, 0);
    assert_eq!(huge.texts.len(), 2);
    assert_eq!(huge.texts[0].color_rgba[3], 205);
    assert_eq!(huge.meters.len(), 1);
    assert!(!huge.texts[0].rect.intersects(huge.texts[1].rect));
    assert!(!huge.texts[0].rect.intersects(huge.meters[0].track_rect));
    assert!(!huge.texts[1].rect.intersects(huge.meters[0].track_rect));
    for r in huge.texts.iter().map(|t| t.rect).chain([huge.meters[0].track_rect]) {
        assert!(r.x >= huge_pill.x && r.y >= huge_pill.y);
        assert!(r.right() <= huge_pill.right() && r.bottom() <= huge_pill.bottom());
    }

    let dark_swatch = build_osd_scene(
        &StageOsdState {
            title: "Color".to_string(),
            swatch_rgb: Some([0, 0, 0]),
            tone: StageOsdTone::Normal,
            ..StageOsdState::default()
        },
        &theme,
    );
    assert_eq!(dark_swatch.fills[1].rgba, [1.0, 1.0, 1.0, 0.40]);
    assert_eq!(dark_swatch.fills[2].rgba, [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(dark_swatch.texts[0].color_rgba[3], 255);

    let bright_swatch = build_osd_scene(
        &StageOsdState {
            title: "Color".to_string(),
            swatch_rgb: Some([255, 255, 255]),
            tone: StageOsdTone::Warn,
            ..StageOsdState::default()
        },
        &theme,
    );
    assert_eq!(bright_swatch.fills[1].rgba, [0.0, 0.0, 0.0, 0.25]);
    assert_eq!(bright_swatch.fills[2].rgba, [1.0, 1.0, 1.0, 1.0]);
    assert_eq!(bright_swatch.texts[0].color_rgba[3], 255);
}

#[test]
fn tooltip_placement_all_four_edges_exact_margins_and_slug_fallback() {
    let pad = OVERLAY_SHADOW_PAD_PX;
    let pw = 200;
    let ph = 50;
    let cross_eff = TOOLTIP_RAIL_GAP_PX - pad;
    assert_eq!(cross_eff, -8);

    let cases = [
        ("left", 0, -500, StageEdge::Left, [-6, 0, 0, cross_eff]),
        ("left", 0, 500, StageEdge::Left, [461, 0, 0, cross_eff]),
        ("left", 0, 5000, StageEdge::Left, [1008, 0, 0, cross_eff]),
        ("  RIGHT ", 1920, -500, StageEdge::Right, [-6, cross_eff, 0, 0]),
        ("right", 1920, 500, StageEdge::Right, [461, cross_eff, 0, 0]),
        ("right", 1920, 5000, StageEdge::Right, [1008, cross_eff, 0, 0]),
        ("top", -500, 0, StageEdge::Top, [cross_eff, 0, 0, -6]),
        ("top", 960, 0, StageEdge::Top, [cross_eff, 0, 0, 846]),
        ("top", 9999, 0, StageEdge::Top, [cross_eff, 0, 0, 1698]),
        ("bottom", -500, 1080, StageEdge::Bottom, [0, 0, cross_eff, -6]),
        ("bottom", 960, 1080, StageEdge::Bottom, [0, 0, cross_eff, 846]),
        ("bottom", 9999, 1080, StageEdge::Bottom, [0, 0, cross_eff, 1698]),
        ("diagonal", 0, 500, StageEdge::Left, [461, 0, 0, cross_eff]),
        ("", 0, 500, StageEdge::Left, [461, 0, 0, cross_eff]),
    ];

    for (slug, ax, ay, expected_edge, expected_margins) in cases {
        let p = compute_stage_tooltip_placement(
            &StageTooltipState {
                edge: slug.to_string(),
                anchor_x: ax,
                anchor_y: ay,
                monitor_w: 1920,
                monitor_h: 1080,
                ..StageTooltipState::default()
            },
            pw,
            ph,
            pad,
        );
        assert_eq!(p.edge, expected_edge, "slug={slug:?}");
        assert!(p.anchor_top_or_left);
        assert_eq!(p.margins, expected_margins, "slug={slug:?} ax={ax} ay={ay}");
        assert_eq!((p.surface_w, p.surface_h), (pw + pad * 2, ph + pad * 2));
        match p.edge {
            StageEdge::Left | StageEdge::Right => {
                let top = p.margins[0] + pad;
                assert!(top >= TOOLTIP_EDGE_CLAMP_PX && top + ph <= 1080 - TOOLTIP_EDGE_CLAMP_PX);
            }
            StageEdge::Top | StageEdge::Bottom => {
                let left = p.margins[3] + pad;
                assert!(left >= TOOLTIP_EDGE_CLAMP_PX && left + pw <= 1920 - TOOLTIP_EDGE_CLAMP_PX);
            }
        }
    }
}

#[test]
fn tooltip_scene_and_placement_tiny_extreme_and_non_overlapping_bounds() {
    let tiny = compute_stage_tooltip_placement(
        &StageTooltipState {
            edge: "left".to_string(),
            anchor_y: 0,
            monitor_w: 1,
            monitor_h: 1,
            ..StageTooltipState::default()
        },
        0,
        -20,
        -10,
    );
    assert_eq!(tiny.edge, StageEdge::Left);
    assert_eq!((tiny.surface_w, tiny.surface_h), (1, 1));
    assert_eq!(tiny.margins, [8, 0, 0, 6]);

    let oversized_left = compute_stage_tooltip_placement(
        &StageTooltipState {
            edge: "left".to_string(),
            anchor_y: 500,
            monitor_w: 100,
            monitor_h: 100,
            ..StageTooltipState::default()
        },
        900,
        700,
        128,
    );
    assert_eq!((oversized_left.surface_w, oversized_left.surface_h), (1156, 956));
    assert_eq!(oversized_left.margins, [-120, 0, 0, -122]);

    let oversized_top = compute_stage_tooltip_placement(
        &StageTooltipState {
            edge: "top".to_string(),
            anchor_x: 500,
            monitor_w: 100,
            monitor_h: 100,
            ..StageTooltipState::default()
        },
        900,
        700,
        128,
    );
    assert_eq!(oversized_top.margins, [-122, 0, 0, -120]);

    for edge in ["left", "right", "top", "bottom"] {
        let p = compute_stage_tooltip_placement(
            &StageTooltipState {
                edge: edge.to_string(),
                anchor_x: i32::MIN,
                anchor_y: i32::MAX,
                monitor_w: i32::MAX,
                monitor_h: i32::MIN,
                ..StageTooltipState::default()
            },
            i32::MAX,
            i32::MIN,
            i32::MAX,
        );
        assert!(p.surface_w > 0 && p.surface_w <= 16_384 + 256);
        assert!(p.surface_h > 0 && p.surface_h <= 16_384 + 256);
        assert!(p.margins.iter().all(|&m| m >= -128));
    }

    let theme = niridesk_design::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let pad = OVERLAY_SHADOW_PAD_PX;
    let (empty_scene, empty_place) = build_tooltip_scene(
        &StageTooltipState {
            edge: "diagonal".to_string(),
            monitor_w: 0,
            monitor_h: 0,
            ..StageTooltipState::default()
        },
        &theme,
    );
    assert_eq!(empty_place.edge, StageEdge::Left);
    assert_eq!(empty_scene.geometry.exclusive_zone, 0);
    assert_eq!(empty_scene.geometry.pills[0].rect, IntRect::new(pad, pad, 84, 34));
    assert_eq!(empty_scene.geometry.surface_width, 84 + pad * 2);
    assert_eq!(empty_scene.geometry.surface_height, 34 + pad * 2);
    assert_eq!(empty_scene.texts.len(), 1);
    assert_eq!(empty_scene.fills.len(), 1);

    for edge in ["left", "right", "top", "bottom"] {
        for coord in [i32::MIN, i32::MAX] {
            let (scene, place) = build_tooltip_scene(
                &StageTooltipState {
                    primary: "甲".repeat(200),
                    tech_id: Some("tech_identifier_overflow_test".repeat(4)),
                    secondary: Some("乙".repeat(200)),
                    edge: edge.to_string(),
                    anchor_x: coord,
                    anchor_y: coord,
                    monitor_w: 300,
                    monitor_h: 200,
                },
                &theme,
            );
            let pill = scene.geometry.pills[0].rect;
            assert_eq!(scene.geometry.exclusive_zone, 0);
            assert_eq!((pill.width, pill.height), (460, 54));
            assert_eq!(scene.texts.len(), 3);
            assert_eq!(scene.fills.len(), 2);
            assert_eq!(scene.geometry.build_input_rects(), vec![pill]);
            assert!(!scene.geometry.build_squircle_blur_rects(4.0).is_empty());

            let primary = scene.texts[0].rect;
            let badge_fill = scene.fills[1].rect;
            let tech_text = scene.texts[1].rect;
            let secondary = scene.texts[2].rect;
            assert!(!primary.intersects(badge_fill));
            assert!(!primary.intersects(tech_text));
            assert!(!primary.intersects(secondary));
            assert!(!badge_fill.intersects(secondary));
            for r in [primary, badge_fill, tech_text, secondary] {
                assert!(r.x >= pill.x && r.y >= pill.y);
                assert!(r.right() <= pill.right() && r.bottom() <= pill.bottom());
            }
            match place.edge {
                StageEdge::Left | StageEdge::Right => {
                    let top = place.margins[0] + pad;
                    assert!(top >= TOOLTIP_EDGE_CLAMP_PX && top + pill.height <= 480 - TOOLTIP_EDGE_CLAMP_PX);
                }
                StageEdge::Top | StageEdge::Bottom => {
                    let left = place.margins[3] + pad;
                    assert!(left >= TOOLTIP_EDGE_CLAMP_PX && left + pill.width <= 640 - TOOLTIP_EDGE_CLAMP_PX);
                }
            }
        }
    }
}
