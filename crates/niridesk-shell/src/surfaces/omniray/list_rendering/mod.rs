//! Omni-Ray GTK4 list row builder, `440px` Live Rich Preview Pane, app icon rasterizer, and
//! interactive OKLCH/HEX/RGB/HSL color swatch renderer.
//!
//! ## What This Module Owns
//! - Thin module facade exporting `list_rendering/{listbox_and_icons,preview_items_media,preview_items_tools,color_swatches}`.
//!
//! ## What This Module Does NOT Own
//! - Fuzzy query scoring & cache data structures (`query_engine/`).
//! - Static catalog data (`commands_catalog/`).
//! - Layer-Shell window wiring or keyboard controllers (`mod.rs`).

mod color_swatches;
mod listbox_and_icons;
mod preview_items_media;
mod preview_items_tools;

#[cfg(test)]
pub(crate) use color_swatches::{
    format_calc_subtitle_for_locale, format_color_swatch_readouts, swatch_foreground_is_light,
};
pub(crate) use listbox_and_icons::{
    OmniPreviewCtx, decode_icon_bitmap_from_path, populate_omni_listbox,
    rasterize_app_icon_texture, resolve_app_icon_path, texture_from_decoded_bitmap,
};
pub(crate) use preview_items_tools::render_preview_pane;
