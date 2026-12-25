//! Bundled vector SVG assets and aspect-preserving HiDPI rasterizers for `niridesk-shell` and
//! `niridesk-stage` (`AGENTS.md` Rule 1 & Rule 3).
//!
//! ## Submodule Layout
//! - [`assets`]: Embedded SVG fallback slices (`include_bytes!`), [`TelemGlyph`], disk-first
//!   lookup under `niri/assets/` / `$XDG_CONFIG_HOME/niri/assets/`, and `OnceLock` byte caches.
//! - [`rsvg_ffi`]: Runtime-`dlopen` `librsvg-2.so.2` loader and zero-subprocess in-process Cairo
//!   rasterizer (avoids `gdk-pixbuf 2.44`'s `bwrap` + `glycin-svg` sandbox overhead/deadlocks).
//! - [`textures`]: Aspect-preserving RGBA8 rasterizer ([`rasterize_svg_rgba8`]) with `gdk-pixbuf`
//!   fallback, cached brand textures, 32×32 symbolic alpha masks, and startup prewarming.
//!
//! ## What This Module Does NOT Own
//! - Freedesktop icon theme lookups or SNI tray pixmaps (`stage_rail_bridge.rs` / `sni_tray_ui.rs`).

mod assets;
mod rsvg_ffi;
mod textures;

#[cfg(test)]
mod tests;

pub(crate) use assets::{
    TelemGlyph, load_ai_robot_svg_bytes, load_brand_svg_bytes, load_deck_sliders_svg_bytes,
    load_telem_svg_bytes,
};
pub(crate) use textures::{
    build_brand_texture, build_tinted_ai_robot_texture, build_tinted_deck_sliders_texture,
    build_tinted_telem_texture, prewarm_bundled_icons, rasterize_svg_rgba8,
};
