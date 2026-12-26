//! Omni-Ray right-pane rich preview builders for `App`, `Clipboard`, and `Window` items.
//!
//! ## What This Module Owns
//! - Thin module facade re-exporting [`render_app_preview`], [`render_clipboard_preview`], and
//!   [`render_window_preview`] for `preview_items_tools::render_preview_pane`.
//! - Submodule routing across `app_and_window`, `clipboard_media`, and `clipboard_text`.
//!
//! ## What This Module Does NOT Own
//! - Tool/command/utility previews (`super::preview_items_tools`).
//! - Left-pane row construction and icon caching (`super::listbox_and_icons`).
//! - OKLCH color swatch drawing (`super::color_swatches`).
//!
//! ## Safety & Isolation Boundaries
//! - Preserves exact GTK widget append order, CSS classes, single-language `tr(locale, ...)` copy,
//!   NUL-byte stripping with `MAX_CODE_PREVIEW_CHARS` cap, and `Rc` callback cloning without
//!   `.unwrap()`/`.expect()` in production code or any `unsafe` blocks.
//! - Marks untrusted app, window, and clipboard text labels with `.nd-user-content` and strips
//!   the canonical 17 Unicode Bidi/format chars plus dangerous controls (preserving `\n`/`\t` in
//!   multi-line descriptions and code previews).

mod app_and_window;
mod clipboard_media;
mod clipboard_text;

#[cfg(test)]
mod tests;

pub(super) use app_and_window::{render_app_preview, render_window_preview};
pub(super) use clipboard_media::render_clipboard_preview;
