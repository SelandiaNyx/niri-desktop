//! Domain 2 Submodule (Sub-tab 1 `"gallery"`) — Local `~/Pictures/Wallpapers` & Steam Workshop
//! `431960` Thumbnail Gallery, Search/Filter Bar, SHA-256 Import/Deduplication, and Inspector Pane
//! (`wallpapers-gallery`).
//!
//! Coordinates `tile_widget`, `card_shell`, `grid_inspector`, `actions_import`, and `actions_apply`.

mod actions_apply;
mod actions_import;
mod card_shell;
mod grid_inspector;
mod tile_widget;

#[cfg(test)]
mod tests;

pub(in crate::domains::wallpapers) use card_shell::build_gallery_card;
