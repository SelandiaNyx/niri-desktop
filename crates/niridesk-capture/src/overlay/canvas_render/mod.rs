//! Spatial Glass v2 Cairo/PangoCairo overlay rendering facade (scrim, selection frame, corner
//! handles, vector annotations, Liquid Glass specular rims, and HUD status pills).
//!
//! Coordinates `frame`, `annotating`, `handles`, `pills`, and `theme_helpers`, re-exporting
//! the exact `pub(super)` surface consumed by `overlay::{pointer_kbd, magnifier, tests}`.
//! Does NOT own the pixel magnifier loupe (`magnifier.rs`) or GTK input controllers.

mod annotating;
mod frame;
mod handles;
mod pills;
mod theme_helpers;

#[cfg(test)]
mod tests;

pub(super) use frame::draw_overlay_frame;
#[cfg(test)]
pub(super) use handles::draw_corner_handles;
#[cfg(test)]
pub(super) use pills::{draw_centered_top_pill, draw_hud_pill};
#[cfg(test)]
pub(super) use theme_helpers::backdrop_scrim_rgba;
pub(super) use theme_helpers::{
    capture_mono_font_stack, draw_liquid_glass_specular_rim, hud_glass_fill_alpha,
};
