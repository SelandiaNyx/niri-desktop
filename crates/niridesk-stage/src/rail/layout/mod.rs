//! Spatial Glass v2 5-island (`FloatingIslands`) & `UnifiedSpine` optical rail layout across all 4 edges.
//!
//! Coordinates `types`, `builder`, `islands_nav_center/`, and `islands_telem_end`.
//! Pure geometry/draw-list computation: zero Wayland or OpenGL calls.

mod builder;
mod islands_nav_center;
mod islands_telem_end;
mod types;

#[cfg(test)]
mod tests;

pub use builder::build_rail_scene_layout;
pub use types::{
    RailFillRect, RailHitBox, RailHitTarget, RailIconDraw, RailMeterAxis, RailMeterBar,
    RailSceneLayout, RailTextAlign, RailTextDraw, rail_cross_thickness_px, rail_edge_margin_px,
};
