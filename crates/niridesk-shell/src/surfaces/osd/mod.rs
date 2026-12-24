//! Surface 5: Click-Through Non-Focus-Stealing `Micro-OSD` (`namespace = "niridesk-osd"`).
//!
//! Anchored bottom-center on `Layer::Overlay` with `KeyboardMode::None` AND an explicit empty
//! `0×0` `cairo::Region` input region (`gdk4::Surface::set_input_region`) on realize & map
//! so pointer clicks pass straight through and focus is NEVER stolen.
//!
//! ## Submodules
//! - `surface`: `MicroOsdSurface` widget tree, `show_payload`, `show_desktop_mode`, lifecycle.
//! - `stage_projection`: shared single-language formatters & `StageOsdState` projections.
//! - `reclaim`: monitor margin solver, fade-out timers, frame-idle unmap & GL DMA-BUF reclaim.
//! - `tests`: tone classification, burst coalescing, copy purity & Stage projection tests.

mod reclaim;
mod stage_projection;
mod surface;
#[cfg(test)]
mod tests;

pub(crate) use self::stage_projection::{
    project_desktop_mode_to_stage_osd, project_osd_payload_to_stage,
};
pub use self::surface::MicroOsdSurface;
