//! Domain 1 Sub-tab 1 (`"themes"`) — Dynamic Wallpaper Color Remix & Optical Neutral Frost Ring
//! card (`"appearance-dynamic-remix"`).
//!
//! Decomposed into cohesive submodules under `crates/niridesk-studio/src/domains/appearance/dynamic_remix/`:
//! - `decode_and_metrics`: bounded `Pixbuf` RGBA decoder (1/2/3/4-channel safe), contrast shield
//!   formatting, and fallback seed normalization.
//! - `card_build`: GTK widget construction for the `"appearance-dynamic-remix"` card without
//!   mutating the 19 curated presets.
//! - `wiring`: weak-ref-guarded signal handlers and `AppearanceSyncHooks` reactive updates
//!   preventing `Adjustment`/widget strong reference cycles.
//! - `tests`: unit tests covering grayscale/gray-alpha/RGB/RGBA decoding and contrast badges.
//!
//! Explicitly does NOT own curated 19 static presets (`themes_presets/`) or theme persistence /
//! IPC transport (`runtime.rs`).

mod card_build;
mod decode_and_metrics;
mod wiring;

#[cfg(test)]
mod tests;

pub(super) use card_build::build_dynamic_remix_card;
