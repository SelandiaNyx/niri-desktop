//! Deterministic pure-Rust security, hashing, resize, and bounded-decoding tests for
//! `stage_rail_bridge::icon_raster`.
//!
//! - `raster_and_svg`: path/symlink guards, SVG/raster size caps, icon theme lookup, bilinear resize.
//! - `cache_and_bounds`: SNI tray validation/clamping, UI icon spec hashing, app/slot resolvers.

mod cache_and_bounds;
mod raster_and_svg;

pub(super) fn minimal_solid_svg(color: &str) -> Vec<u8> {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\" viewBox=\"0 0 16 16\">\
         <rect width=\"16\" height=\"16\" fill=\"{color}\"/></svg>"
    )
    .into_bytes()
}
