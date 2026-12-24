//! Symbolic/brand UI icon specs and hash-incremental HiDPI RGBA8 icon rasterization for
//! `stage_rail_bridge`.
//!
//! # Responsibilities
//! - `ui_specs`: builds deterministic `UiIconSpec` lists and FNV-1a slot hashes.
//! - `raster_io`: bilinear RGBA8 resizing, bounded zero-TOCTOU `fs_safe` raster/SVG decoding
//!   (`4 MiB` raster / `2 MiB` SVG caps), traversal-safe theme lookup, and symbolic tinting.
//! - `resolvers`: resolves UI slot, desktop app, and SNI tray icons with shared path validation
//!   and capped dynamic `IconThemePath` registration (`MAX_DYNAMIC_ICON_THEME_PATHS = 32`).
//!
//! # Safety & Invariants
//! - Delegates `Pixbuf` extraction to `crate::surfaces::pixbuf_to_rgba_checked` (zero raw pixel
//!   `unsafe` in this module).
//! - Reuses `crate::surfaces::rail::{is_safe_absolute_icon_file, is_safe_icon_lookup_name,
//!   should_register_icon_theme_path}` as single source of truth against untrusted D-Bus payloads.

mod raster_io;
mod resolvers;
mod ui_specs;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use raster_io::resize_rgba8_bilinear;
pub(in crate::daemon::stage_rail_bridge) use resolvers::{
    resolve_app_icon_rgba8, resolve_ui_slot_icon_rgba8,
};
pub(crate) use resolvers::resolve_sni_tray_icon_rgba8;
pub(in crate::daemon::stage_rail_bridge) use ui_specs::{
    build_ui_icon_specs, compute_ui_slot_hash,
};
