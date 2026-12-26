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
