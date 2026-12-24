//! Zero-focus, click-through Wayland Layer-Shell hover tooltip pill for `niridesk-stage-rail`.
//!
//! ## What This Module Owns
//! - Thin module facade exporting `tooltip_pill/{surface,identity,stage_resolve}` and `tests`.
//!
//! ## What This Module Does NOT Own
//! - GTK4 fallback rail tooltips (`gtk4::Widget::set_tooltip_text` on `SpatialRailSurface`).
//! - Dynamic Island media expansion (`dynamic_island.rs` — `"media"` hover is suppressed here).

mod identity;
mod stage_resolve;
mod surface;

#[cfg(test)]
mod tests;

pub use surface::RailTooltipSurface;
pub(crate) use surface::format_gtk4_fallback_tooltip;
pub(crate) use identity::{resolve_running_app_identity, resolve_tray_item_identity};
