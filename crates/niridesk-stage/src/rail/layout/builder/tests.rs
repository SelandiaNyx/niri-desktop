//! Unit tests for `rail::layout::builder` extreme-dimension, `NaN` slide, huge-string,
//! and Bidi media title truncation guards.

use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_ipc::stage::{StageRailCapsule, StageRailState};

use super::build::build_rail_scene_layout;
use super::measure::{MAX_RAIL_OUTPUT_DIM, MAX_RAIL_PAD, truncate_media_title};
use crate::cli::StageEdge;
use crate::layout::{IntRect, StagePillSpec, StageSurfaceGeometry, compute_rail_layout};

#[test]
fn builder_handles_extreme_dimensions_nan_slide_and_huge_strings_without_panic() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let huge = "A".repeat(10_000);
    let mut state = StageRailState {
        clock_primary: huge.clone(),
        clock_secondary: Some(huge.clone()),
        show_media_capsule: true,
        media_present: true,
        media_label: Some(huge.clone()),
        custom_capsules: vec![StageRailCapsule {
            id: "c1".into(),
            text: huge,
            active: true,
            warn: false,
        }],
        ..StageRailState::default()
    };
    state.show_workspaces = true;

    let scene = build_rail_scene_layout(
        &state,
        &theme,
        StageEdge::Top,
        i32::MAX,
        i32::MAX,
        i32::MAX,
        i32::MAX,
        None,
        f32::NAN,
    );
    assert_eq!(scene.geometry.surface_width, MAX_RAIL_OUTPUT_DIM);
    assert_eq!(scene.geometry.margin_px, MAX_RAIL_PAD);
    assert_eq!(scene.geometry.shadow_pad_px, MAX_RAIL_PAD);
    assert!(scene.geometry.pills.len() >= 2);
}

#[test]
fn truncate_media_title_strips_bidi_and_truncates_cleanly() {
    assert_eq!(truncate_media_title(" \u{202E}\u{0000}\u{061C} ", 12), None);
    assert_eq!(
        truncate_media_title("Track\u{202E} One", 12),
        Some("Track One".to_string())
    );
    assert_eq!(
        truncate_media_title("ABCDEFGHIJKLMNO", 12),
        Some("ABCDEFGHIJKL…".to_string())
    );
}

#[test]
fn compute_rail_layout_and_squircle_scanlines_guard_tiny_negative_and_nan() {
    for edge in StageEdge::ALL {
        // Large margin shrinks usable_major to 160 so max_center drops to 64 (< 72).
        let geom = compute_rail_layout(edge, 100, 100, 16, 80, 8, 0.5);
        assert_eq!(geom.pills.len(), 3);
        assert_eq!(geom.exclusive_zone, 96);
        assert!(geom.pills.iter().all(|p| !p.rect.is_empty()));
        assert!(!geom.build_squircle_blur_rects(f32::NAN).is_empty());
    }

    let geom = StageSurfaceGeometry {
        edge: StageEdge::Left,
        surface_width: 80,
        surface_height: 120,
        rail_width_px: 48,
        margin_px: 0,
        shadow_pad_px: 0,
        exclusive_zone: 48,
        pills: vec![
            StagePillSpec {
                id: "neg",
                rect: IntRect::new(0, 0, -5, 10),
                radius_px: 12.0,
            },
            StagePillSpec {
                id: "tiny",
                rect: IntRect::new(0, 0, 1, 10),
                radius_px: 12.0,
            },
            StagePillSpec {
                id: "nan_r",
                rect: IntRect::new(0, 0, 48, 120),
                radius_px: f32::NAN,
            },
            StagePillSpec {
                id: "inf_r",
                rect: IntRect::new(0, 0, 48, 120),
                radius_px: f32::INFINITY,
            },
            StagePillSpec {
                id: "neg_r",
                rect: IntRect::new(0, 0, 48, 120),
                radius_px: -10.0,
            },
            StagePillSpec {
                id: "valid",
                rect: IntRect::new(0, 0, 48, 120),
                radius_px: 18.0,
            },
        ],
    };
    let rects = geom.build_squircle_blur_rects(f32::NAN);
    assert!(rects.len() >= 7);
    assert_eq!(rects[0], IntRect::new(0, 0, 1, 10));
    assert_eq!(rects[1], IntRect::new(0, 0, 48, 120));
    assert_eq!(rects[2], IntRect::new(0, 0, 48, 120));
    assert_eq!(rects[3], IntRect::new(0, 0, 48, 120));
    assert!(rects.iter().all(|r| !r.is_empty()));
}
