//! Pure unit tests for `rail::layout::islands_nav_center` (`nav`, `apps`, and `center` islands).
//!
//! Splits coverage into two focused submodules:
//! - `nav_and_apps`: text sanitization, capsule measurement, `nav`, and `apps` islands.
//! - `center_and_bounds`: `center` island, narrow-monitor clamping, and disjointness invariants.

use niridesk_design::{ColorMode, EyeCareMode, ResolvedTheme, default_preset};
use niridesk_protocol::stage::{StageRailApp, StageRailUiIcon, StageRailWorkspace};

use super::super::types::{RailHitTarget, RailSceneLayout};
use crate::layout::IntRect;
use crate::sanitize::is_bidi_or_invisible_format;

mod center_and_bounds;
mod nav_and_apps;

fn test_theme() -> ResolvedTheme {
    default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
}

fn base_icons() -> Vec<StageRailUiIcon> {
    [("brand", 0xB001_u64), ("media", 0xB002), ("mic_muted", 0xB003), ("awake", 0xB004)]
        .into_iter()
        .map(|(slot, icon_hash)| StageRailUiIcon { slot: slot.into(), icon_hash })
        .collect()
}

fn ws(idx: u8, name: Option<&str>, active: bool, occupied: bool, column_count: u8) -> StageRailWorkspace {
    StageRailWorkspace {
        id: u64::from(idx),
        idx,
        name: name.map(str::to_string),
        active,
        occupied,
        column_count,
    }
}

fn app(
    window_id: u64,
    app_id: &str,
    label: &str,
    focused: bool,
    window_count: u8,
    icon_hash: Option<u64>,
) -> StageRailApp {
    StageRailApp {
        window_id,
        app_id: app_id.into(),
        title: format!("Title {window_id}"),
        label: label.into(),
        focused,
        window_count,
        icon_hash,
    }
}

fn pill_rect(scene: &RailSceneLayout, id: &str) -> IntRect {
    scene.geometry.pills.iter().find(|p| p.id == id).unwrap_or_else(|| panic!("missing pill {id}")).rect
}

fn hitbox_rect(scene: &RailSceneLayout, target: &RailHitTarget) -> IntRect {
    scene
        .hit_boxes
        .iter()
        .find(|b| &b.target == target)
        .unwrap_or_else(|| panic!("missing hitbox {target:?}"))
        .rect
}

fn contains_rect(outer: IntRect, inner: IntRect) -> bool {
    !outer.is_empty()
        && !inner.is_empty()
        && inner.x >= outer.x
        && inner.y >= outer.y
        && inner.right() <= outer.right()
        && inner.bottom() <= outer.bottom()
}

fn assert_no_bidi_or_control_texts(scene: &RailSceneLayout) {
    for draw in &scene.texts {
        assert!(
            !draw.text.chars().any(|c| c.is_control() || is_bidi_or_invisible_format(c)),
            "unsanitized text leaked into draw list: {:?}",
            draw.text
        );
    }
}
