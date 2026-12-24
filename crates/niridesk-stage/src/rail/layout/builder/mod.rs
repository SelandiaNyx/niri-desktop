//! Top-level `build_rail_scene_layout` sizing, anchor placement, pill emission, and
//! `RailDrawCtx` shared by `islands_nav_center` and `islands_telem_end`.
//!
//! Decomposed into cohesive submodules:
//! - `ctx`: `RailDrawCtx`, `RailDrawOut`, and shared rect/divider/icon-button emitters.
//! - `measure`: Bounded text/dimension/offset sanitizers and 5-island major-axis sizing.
//! - `build`: Semantic palette derivation, pill geometry emission, and draw-list assembly.
//! - `tests`: Extreme dimension, `NaN` slide offset, huge-string, and Bidi title truncation tests.
//!
//! Pure geometry/draw-list computation: Zero-GTK, Zero-`tokio`, zero Wayland/OpenGL calls.

mod build;
mod ctx;
mod measure;

#[cfg(test)]
mod tests;

pub use build::build_rail_scene_layout;
pub(in crate::rail::layout) use ctx::{RailDrawCtx, RailDrawOut};
