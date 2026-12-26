//! Runtime-`dlopen` Pango/Cairo LRU glyph & label texture atlas for `niridesk-stage`.
//!
//! # Responsibilities
//! - `pango_cairo`: dynamically loads `libcairo.so.2`, `libpangocairo-1.0.so.0`,
//!   `libpango-1.0.so.0`, and `libgobject-2.0.so.0` via [`super::DynLib`] (`RTLD_LAZY | RTLD_LOCAL`).
//! - `atlas`: maintains the shelf-packed `512×512` premultiplied RGBA8 texture atlas (`1.0 MiB`)
//!   with a strict LRU entry cap (`DEFAULT_MAX_ATLAS_ENTRIES = 128`) and DPI invalidation.
//! - `bitmap_fallback`: zero-dependency 5×7 ASCII bitmap fallback when Pango/Cairo is absent.
//!
//! # Non-Responsibilities
//! - Does NOT call OpenGL directly (emits [`AtlasUploadRect`] batches consumed by `gpu_pipeline.rs`
//!   via `glTexSubImage2D`), and does NOT link or initialize GTK4, GDK4, `libadwaita`, `libmpv`,
//!   `gdk-pixbuf`, `libglycin`, `tiny-skia`, or `tokio`.
//!
//! # Safety & Invariants
//! - Font sizes are guarded with [`clamp_finite_f32`] so `NaN`/`Inf` never collapses to `0px` or
//!   `scale == 0`.
//! - Input strings strip embedded NULs and truncate on a valid UTF-8 boundary at
//!   `MAX_LABEL_INPUT_BYTES = 256` before hashing, measuring, or rasterizing.

mod atlas;
mod bitmap_fallback;
mod pango_cairo;

#[cfg(test)]
mod tests;

use std::borrow::Cow;

pub use atlas::{AtlasUploadRect, TextAtlas, TextAtlasEntry, TextAtlasKey, fnv1a_64};
pub use pango_cairo::probe_text_rasterizer;

/// Fixed atlas texture width in physical pixels (`512 × 512 × 4 = 1.0 MiB`).
pub const ATLAS_WIDTH: u32 = 512;
/// Fixed atlas texture height in physical pixels.
pub const ATLAS_HEIGHT: u32 = 512;
/// Default bounded LRU label slot cap.
pub const DEFAULT_MAX_ATLAS_ENTRIES: usize = 128;
/// Padding (in pixels) separating packed atlas glyphs to prevent bilinear bleed.
pub(super) const ATLAS_PAD_PX: u32 = 2;
/// Hard per-label rasterization cap (physical pixels) so hostile long strings stay bounded.
pub(super) const MAX_GLYPH_W: u32 = 240;
pub(super) const MAX_GLYPH_H: u32 = 96;
/// Hard UTF-8 byte cap per rasterized label passed into Pango/FNV/fallback.
pub(super) const MAX_LABEL_INPUT_BYTES: usize = 256;

#[derive(Debug, Clone)]
pub(super) struct RasterizedLabel {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) rgba: Vec<u8>,
}

/// Clamp `value` into `[lo, hi]`, substituting `fallback` when `value` is `NaN` or infinite.
pub(super) fn clamp_finite_f32(value: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(lo, hi)
    } else {
        fallback
    }
}

/// Return `true` for Unicode invisible/format, BOM, and Bidi controls that can spoof visual order.
pub(super) const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Trim whitespace, strip control characters and Unicode invisible/BOM/Bidi formatting controls,
/// and truncate cleanly on a UTF-8 char boundary at `MAX_LABEL_INPUT_BYTES` so callers never pass
/// unbounded lengths, NULs, or Bidi overrides to C/Pango.
pub(super) fn sanitize_label_text(raw: &str) -> Cow<'_, str> {
    let trimmed = raw.trim();
    let needs_scrub = trimmed
        .chars()
        .any(|ch| ch.is_control() || is_bidi_format_char(ch));
    if !needs_scrub {
        if trimmed.len() <= MAX_LABEL_INPUT_BYTES {
            return Cow::Borrowed(trimmed);
        }
        let mut end = MAX_LABEL_INPUT_BYTES;
        while end > 0 && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        return Cow::Borrowed(&trimmed[..end]);
    }
    let mut out = String::with_capacity(trimmed.len().min(MAX_LABEL_INPUT_BYTES));
    for ch in trimmed.chars() {
        if ch.is_control() || is_bidi_format_char(ch) {
            continue;
        }
        if out.len() + ch.len_utf8() > MAX_LABEL_INPUT_BYTES {
            break;
        }
        out.push(ch);
    }
    Cow::Owned(out.trim().to_string())
}
