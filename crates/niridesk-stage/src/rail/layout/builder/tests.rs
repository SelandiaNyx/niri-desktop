//! Unit tests for `rail::layout::builder` extreme-dimension, `NaN` slide, huge-string,
//! and Bidi media title truncation guards.

use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_ipc::stage::{StageRailCapsule, StageRailState};

use super::build::build_rail_scene_layout;
use super::measure::{MAX_RAIL_OUTPUT_DIM, MAX_RAIL_PAD, truncate_media_title};
use crate::cli::StageEdge;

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
