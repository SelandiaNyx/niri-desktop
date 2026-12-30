//! Bounded shelf-packed LRU text atlas (`512×512` premultiplied RGBA8) and lookup keys.
//!
//! # Responsibilities
//! - Caches rasterized labels keyed by sanitized UTF-8 FNV-1a hash, clamped font size, weight,
//!   mono flag, DPI scale, and RGBA color.
//! - Emits incremental [`AtlasUploadRect`] batches for `glTexSubImage2D` and resets cleanly on
//!   fractional DPI changes or full shelf exhaustion.
//!
//! # Safety & Invariants
//! - All shelf allocations stay strictly within `ATLAS_WIDTH × ATLAS_HEIGHT` with `ATLAS_PAD_PX`
//!   bilinear bleed protection.
//! - `logical_px` is validated via [`clamp_finite_f32`] before key quantization and rasterization.

use std::collections::HashMap;

use super::bitmap_fallback::rasterize_fallback_bitmap;
use super::pango_cairo::PangoCairoLib;
use super::{ATLAS_HEIGHT, ATLAS_PAD_PX, ATLAS_WIDTH, clamp_finite_f32, sanitize_label_text};

/// Lookup key for a rasterized text label in [`TextAtlas`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TextAtlasKey {
    pub text_hash: u64,
    pub font_px_10: u16,
    pub bold: bool,
    pub mono: bool,
    pub scale_120: u32,
    pub color_rgba: [u8; 4],
}

impl TextAtlasKey {
    pub fn new(
        text: &str,
        logical_px: f32,
        bold: bool,
        mono: bool,
        scale_120: u32,
        color_rgba: [u8; 4],
    ) -> Self {
        let clean = sanitize_label_text(text);
        let safe_px = clamp_finite_f32(logical_px, 6.0, 48.0, 12.0);
        Self {
            text_hash: fnv1a_64(clean.as_bytes()),
            font_px_10: (safe_px * 10.0).round() as u16,
            bold,
            mono,
            scale_120: scale_120.max(60),
            color_rgba,
        }
    }
}

/// UV + physical pixel metrics of a cached label inside the `512×512` atlas texture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextAtlasEntry {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub u0: f32,
    pub v0: f32,
    pub u1: f32,
    pub v1: f32,
    last_used: u64,
}

/// Dirty sub-rectangle queued for incremental `glTexSubImage2D` upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtlasUploadRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Bounded shelf-packed LRU text atlas (`512×512` premultiplied RGBA8).
pub struct TextAtlas {
    backend: Option<PangoCairoLib>,
    scale_120: u32,
    max_entries: usize,
    entries: HashMap<TextAtlasKey, TextAtlasEntry>,
    clock: u64,
    cursor_x: u32,
    cursor_y: u32,
    shelf_h: u32,
    full_clear_pending: bool,
    pending_uploads: Vec<AtlasUploadRect>,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub resets: u64,
}

impl TextAtlas {
    /// Construct a `TextAtlas`, dynamically loading Pango/Cairo when available and gracefully
    /// falling back to the built-in bitmap rasterizer otherwise.
    pub fn new(scale_120: u32, max_entries: usize) -> Self {
        let backend = PangoCairoLib::try_load().ok();
        let cap = max_entries.clamp(16, 128);
        Self {
            backend,
            scale_120: scale_120.max(60),
            max_entries: cap,
            entries: HashMap::with_capacity(cap),
            clock: 0,
            cursor_x: ATLAS_PAD_PX,
            cursor_y: ATLAS_PAD_PX,
            shelf_h: 0,
            full_clear_pending: true,
            pending_uploads: Vec::new(),
            cache_hits: 0,
            cache_misses: 0,
            resets: 0,
        }
    }

    /// Construct a strictly headless fallback-bitmap atlas (used to verify zero-`dlopen` degradation).
    pub fn new_fallback_only(scale_120: u32, max_entries: usize) -> Self {
        let cap = max_entries.clamp(16, 128);
        Self {
            backend: None,
            scale_120: scale_120.max(60),
            max_entries: cap,
            entries: HashMap::with_capacity(cap),
            clock: 0,
            cursor_x: ATLAS_PAD_PX,
            cursor_y: ATLAS_PAD_PX,
            shelf_h: 0,
            full_clear_pending: true,
            pending_uploads: Vec::new(),
            cache_hits: 0,
            cache_misses: 0,
            resets: 0,
        }
    }

    pub fn uses_pango_cairo(&self) -> bool {
        self.backend.is_some()
    }

    pub fn scale_120(&self) -> u32 {
        self.scale_120
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Update fractional DPI scale; invalidates cached physical rasters if scale changed.
    pub fn set_scale_120(&mut self, scale_120: u32) {
        let clamped = scale_120.max(60);
        if clamped != self.scale_120 {
            self.scale_120 = clamped;
            self.reset_storage();
        }
    }

    /// A secondary output temporarily selects its own raster scale. Every
    /// key already includes it. Sharing the bounded shelves avoids two
    /// transparent 1 MiB uploads per draw on a mixed-DPI desktop. Keep
    /// set_scale_120 for permanent, primary-display DPI changes.
    pub(crate) fn with_draw_scale(&mut self, scale_120: u32, draw: impl FnOnce(&mut Self)) {
        let previous = std::mem::replace(&mut self.scale_120, scale_120.max(60));
        draw(self);
        self.scale_120 = previous;
    }

    /// Clear all packed shelf slots and queue a GPU texture clear on next upload.
    pub fn reset_storage(&mut self) {
        self.entries.clear();
        self.cursor_x = ATLAS_PAD_PX;
        self.cursor_y = ATLAS_PAD_PX;
        self.shelf_h = 0;
        self.pending_uploads.clear();
        self.full_clear_pending = true;
        self.resets = self.resets.saturating_add(1);
    }

    /// Take whether the GPU texture needs a full transparent clear before applying sub-uploads.
    pub fn take_full_clear_pending(&mut self) -> bool {
        let v = self.full_clear_pending;
        self.full_clear_pending = false;
        v
    }

    /// Drain pending incremental sub-rectangle uploads for `glTexSubImage2D`.
    pub fn drain_uploads(&mut self) -> Vec<AtlasUploadRect> {
        std::mem::take(&mut self.pending_uploads)
    }

    /// Look up or rasterize `text`, returning normalized atlas UVs and physical pixel size.
    pub fn get_or_rasterize(
        &mut self,
        text: &str,
        logical_px: f32,
        bold: bool,
        mono: bool,
        color_rgba: [u8; 4],
    ) -> Option<TextAtlasEntry> {
        self.resolve_label(text, logical_px, bold, mono, color_rgba, |_| {})
    }

    /// A full shelf invalidates all earlier UV coordinates. Renderers submit
    /// queued sprites and pending uploads here, before storage is reused.
    pub(crate) fn resolve_label(
        &mut self,
        text: &str,
        logical_px: f32,
        bold: bool,
        mono: bool,
        color_rgba: [u8; 4],
        flush: impl FnOnce(&mut Self),
    ) -> Option<TextAtlasEntry> {
        let clean = sanitize_label_text(text);
        if clean.is_empty() {
            return None;
        }
        let safe_logical = clamp_finite_f32(logical_px, 6.0, 48.0, 12.0);
        let key = TextAtlasKey::new(&clean, safe_logical, bold, mono, self.scale_120, color_rgba);
        self.clock = self.clock.saturating_add(1);
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_used = self.clock;
            self.cache_hits = self.cache_hits.saturating_add(1);
            return Some(*entry);
        }

        self.cache_misses = self.cache_misses.saturating_add(1);
        let phys_px = safe_logical * (self.scale_120 as f32 / 120.0);
        let raster = self
            .backend
            .as_ref()
            .and_then(|lib| lib.rasterize(&clean, phys_px, bold, mono, color_rgba))
            .unwrap_or_else(|| rasterize_fallback_bitmap(&clean, phys_px, color_rgba));

        if raster.width == 0
            || raster.height == 0
            || raster.width + ATLAS_PAD_PX * 2 > ATLAS_WIDTH
            || raster.height + ATLAS_PAD_PX * 2 > ATLAS_HEIGHT
        {
            return None;
        }

        // Enforce strict LRU capacity bound before allocating a new shelf slot.
        if self.entries.len() >= self.max_entries {
            self.evict_lru_or_reset();
        }

        let (x, y) = match self.alloc_shelf(raster.width, raster.height) {
            Some(pos) => pos,
            None => {
                flush(self);
                self.reset_storage();
                self.alloc_shelf(raster.width, raster.height)?
            }
        };

        let entry = TextAtlasEntry {
            x,
            y,
            width: raster.width,
            height: raster.height,
            u0: x as f32 / ATLAS_WIDTH as f32,
            v0: y as f32 / ATLAS_HEIGHT as f32,
            u1: (x + raster.width) as f32 / ATLAS_WIDTH as f32,
            v1: (y + raster.height) as f32 / ATLAS_HEIGHT as f32,
            last_used: self.clock,
        };
        self.entries.insert(key, entry);
        self.pending_uploads.push(AtlasUploadRect {
            x,
            y,
            width: raster.width,
            height: raster.height,
            rgba: raster.rgba,
        });
        Some(entry)
    }

    fn alloc_shelf(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        if self.cursor_x + w + ATLAS_PAD_PX > ATLAS_WIDTH {
            self.cursor_x = ATLAS_PAD_PX;
            self.cursor_y = self
                .cursor_y
                .saturating_add(self.shelf_h)
                .saturating_add(ATLAS_PAD_PX);
            self.shelf_h = 0;
        }
        if self.cursor_y + h + ATLAS_PAD_PX > ATLAS_HEIGHT {
            return None;
        }
        let x = self.cursor_x;
        let y = self.cursor_y;
        self.cursor_x = self.cursor_x.saturating_add(w).saturating_add(ATLAS_PAD_PX);
        self.shelf_h = self.shelf_h.max(h);
        Some((x, y))
    }

    fn evict_lru_or_reset(&mut self) {
        if let Some((&oldest_key, _)) = self.entries.iter().min_by_key(|(_, v)| v.last_used) {
            self.entries.remove(&oldest_key);
        } else {
            self.reset_storage();
        }
    }
}

/// Deterministic FNV-1a 64-bit hash for fast zero-allocation label cache lookup.
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}
