//! Runtime-`dlopen` Pango/Cairo LRU glyph & label texture atlas for `niridesk-stage`.
//!
//! # Responsibilities
//! - Dynamically loads `libcairo.so.2`, `libpangocairo-1.0.so.0`, `libpango-1.0.so.0`, and
//!   `libgobject-2.0.so.0` via [`super::DynLib`] (`RTLD_LAZY | RTLD_LOCAL`) with zero hard linkage
//!   to `libgtk-4`, `libgdk-4`, `libadwaita`, `libmpv`, `gdk-pixbuf`, `libglycin`, or `tiny-skia`.
//! - Rasterizes short dynamic rail labels (workspace indices, clock digits, telemetry percentages,
//!   notification badges, compact app monograms) into a bounded shelf-packed `512×512` premultiplied
//!   RGBA8 texture atlas (`1.0 MiB`) keyed by `(text_hash, font_px_10, bold, scale_120, color_rgba)`.
//! - Maintains a strict LRU entry cap (`DEFAULT_MAX_ATLAS_ENTRIES = 96`) so stationary text never
//!   re-rasterizes on subsequent frames, and automatically invalidates/rebuilds on fractional DPI
//!   scale changes (`set_scale_120`).
//! - Gracefully degrades to a zero-dependency 5×7 bitmap ASCII fallback rasterizer when Pango/Cairo
//!   libraries are absent or explicitly disabled in headless tests.
//!
//! # Non-Responsibilities
//! - Does NOT call OpenGL directly (emits [`AtlasUploadRect`] batches consumed by `gpu_pipeline.rs`
//!   via `glTexSubImage2D`), and does NOT link or initialize GTK4.
//!
//! # Safety & Invariants
//! - Every Cairo/Pango handle is freed unconditionally before returning (including on early-exit
//!   measurement paths).
//! - All shelf coordinates are checked strictly against `ATLAS_WIDTH × ATLAS_HEIGHT` before
//!   writing into the CPU backing buffer.

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_double, c_int, c_void};

use super::DynLib;

/// Fixed atlas texture width in physical pixels (`512 × 512 × 4 = 1.0 MiB`).
pub const ATLAS_WIDTH: u32 = 512;
/// Fixed atlas texture height in physical pixels.
pub const ATLAS_HEIGHT: u32 = 512;
/// Default bounded LRU label slot cap.
pub const DEFAULT_MAX_ATLAS_ENTRIES: usize = 128;
/// Padding (in pixels) separating packed atlas glyphs to prevent bilinear bleed.
const ATLAS_PAD_PX: u32 = 2;
/// Hard per-label rasterization cap (physical pixels) so hostile long strings stay bounded.
const MAX_GLYPH_W: u32 = 240;
const MAX_GLYPH_H: u32 = 96;

const CAIRO_FORMAT_ARGB32: c_int = 0;
const CAIRO_OPERATOR_CLEAR: c_int = 0;
const CAIRO_OPERATOR_OVER: c_int = 2;

type CairoSurfaceCreateFn = unsafe extern "C" fn(c_int, c_int, c_int) -> *mut c_void;
type CairoSurfaceDestroyFn = unsafe extern "C" fn(*mut c_void);
type CairoSurfaceFlushFn = unsafe extern "C" fn(*mut c_void);
type CairoSurfaceGetDataFn = unsafe extern "C" fn(*mut c_void) -> *mut u8;
type CairoSurfaceGetStrideFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type CairoCreateFn = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type CairoDestroyFn = unsafe extern "C" fn(*mut c_void);
type CairoSetOperatorFn = unsafe extern "C" fn(*mut c_void, c_int);
type CairoSetSourceRgbaFn =
    unsafe extern "C" fn(*mut c_void, c_double, c_double, c_double, c_double);
type CairoPaintFn = unsafe extern "C" fn(*mut c_void);
type CairoMoveToFn = unsafe extern "C" fn(*mut c_void, c_double, c_double);

type PangoCairoCreateLayoutFn = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type PangoCairoShowLayoutFn = unsafe extern "C" fn(*mut c_void, *mut c_void);

type PangoFontDescFromStringFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type PangoFontDescFreeFn = unsafe extern "C" fn(*mut c_void);
type PangoLayoutSetFontDescFn = unsafe extern "C" fn(*mut c_void, *const c_void);
type PangoLayoutSetTextFn = unsafe extern "C" fn(*mut c_void, *const c_char, c_int);
type PangoLayoutGetPixelSizeFn = unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int);
type GObjectUnrefFn = unsafe extern "C" fn(*mut c_void);

struct PangoCairoLib {
    _cairo: DynLib,
    _pangocairo: DynLib,
    _pango: DynLib,
    _gobject: DynLib,
    surface_create: CairoSurfaceCreateFn,
    surface_destroy: CairoSurfaceDestroyFn,
    surface_flush: CairoSurfaceFlushFn,
    surface_get_data: CairoSurfaceGetDataFn,
    surface_get_stride: CairoSurfaceGetStrideFn,
    cairo_create: CairoCreateFn,
    cairo_destroy: CairoDestroyFn,
    cairo_set_operator: CairoSetOperatorFn,
    cairo_set_source_rgba: CairoSetSourceRgbaFn,
    cairo_paint: CairoPaintFn,
    cairo_move_to: CairoMoveToFn,
    pc_create_layout: PangoCairoCreateLayoutFn,
    pc_show_layout: PangoCairoShowLayoutFn,
    font_desc_from_string: PangoFontDescFromStringFn,
    font_desc_free: PangoFontDescFreeFn,
    layout_set_font_desc: PangoLayoutSetFontDescFn,
    layout_set_text: PangoLayoutSetTextFn,
    layout_get_pixel_size: PangoLayoutGetPixelSizeFn,
    g_object_unref: GObjectUnrefFn,
}

impl PangoCairoLib {
    fn try_load() -> Result<Self, String> {
        let cairo = DynLib::open("libcairo.so.2")?;
        let pangocairo = DynLib::open("libpangocairo-1.0.so.0")?;
        let pango = DynLib::open("libpango-1.0.so.0")?;
        let gobject = DynLib::open("libgobject-2.0.so.0")?;

        // SAFETY: All function pointer signatures match Arch `/usr/include/cairo/cairo.h`,
        // `/usr/include/pango-1.0/pango/{pangocairo,pango-layout,pango-font}.h`, and GLib `gobject.h`.
        unsafe {
            Ok(Self {
                surface_create: cairo.symbol_fn("cairo_image_surface_create")?,
                surface_destroy: cairo.symbol_fn("cairo_surface_destroy")?,
                surface_flush: cairo.symbol_fn("cairo_surface_flush")?,
                surface_get_data: cairo.symbol_fn("cairo_image_surface_get_data")?,
                surface_get_stride: cairo.symbol_fn("cairo_image_surface_get_stride")?,
                cairo_create: cairo.symbol_fn("cairo_create")?,
                cairo_destroy: cairo.symbol_fn("cairo_destroy")?,
                cairo_set_operator: cairo.symbol_fn("cairo_set_operator")?,
                cairo_set_source_rgba: cairo.symbol_fn("cairo_set_source_rgba")?,
                cairo_paint: cairo.symbol_fn("cairo_paint")?,
                cairo_move_to: cairo.symbol_fn("cairo_move_to")?,
                pc_create_layout: pangocairo.symbol_fn("pango_cairo_create_layout")?,
                pc_show_layout: pangocairo.symbol_fn("pango_cairo_show_layout")?,
                font_desc_from_string: pango.symbol_fn("pango_font_description_from_string")?,
                font_desc_free: pango.symbol_fn("pango_font_description_free")?,
                layout_set_font_desc: pango.symbol_fn("pango_layout_set_font_description")?,
                layout_set_text: pango.symbol_fn("pango_layout_set_text")?,
                layout_get_pixel_size: pango.symbol_fn("pango_layout_get_pixel_size")?,
                g_object_unref: gobject.symbol_fn("g_object_unref")?,
                _cairo: cairo,
                _pangocairo: pangocairo,
                _pango: pango,
                _gobject: gobject,
            })
        }
    }

    /// Rasterize UTF-8 `text` into premultiplied RGBA8 pixels at physical font size `phys_px`.
    fn rasterize(
        &self,
        text: &str,
        phys_px: f32,
        bold: bool,
        mono: bool,
        color_rgba: [u8; 4],
    ) -> Option<RasterizedLabel> {
        if text.is_empty() {
            return None;
        }
        let family = if mono {
            "JetBrains Mono, JetBrainsMono Nerd Font, Noto Sans CJK SC, monospace"
        } else {
            "Inter, Noto Sans CJK SC, sans-serif"
        };
        let weight = if bold { "Bold " } else { "" };
        let px_clamped = phys_px.clamp(8.0, 48.0).round() as u32;
        let desc_str = CString::new(format!("{family} {weight}{px_clamped}px")).ok()?;

        // SAFETY: All pointers checked for non-null and explicitly destroyed on every path.
        unsafe {
            let probe_surf = (self.surface_create)(CAIRO_FORMAT_ARGB32, 1, 1);
            if probe_surf.is_null() {
                return None;
            }
            let probe_cr = (self.cairo_create)(probe_surf);
            if probe_cr.is_null() {
                (self.surface_destroy)(probe_surf);
                return None;
            }
            let layout = (self.pc_create_layout)(probe_cr);
            if layout.is_null() {
                (self.cairo_destroy)(probe_cr);
                (self.surface_destroy)(probe_surf);
                return None;
            }
            let desc = (self.font_desc_from_string)(desc_str.as_ptr());
            if !desc.is_null() {
                (self.layout_set_font_desc)(layout, desc);
            }
            (self.layout_set_text)(layout, text.as_ptr().cast::<c_char>(), text.len() as c_int);
            let mut raw_w: c_int = 0;
            let mut raw_h: c_int = 0;
            (self.layout_get_pixel_size)(layout, &raw mut raw_w, &raw mut raw_h);
            (self.g_object_unref)(layout);
            (self.cairo_destroy)(probe_cr);
            (self.surface_destroy)(probe_surf);

            let width = (raw_w.max(1) as u32 + 2).min(MAX_GLYPH_W);
            let height = (raw_h.max(1) as u32 + 2).min(MAX_GLYPH_H);

            let surf = (self.surface_create)(CAIRO_FORMAT_ARGB32, width as c_int, height as c_int);
            if surf.is_null() {
                if !desc.is_null() {
                    (self.font_desc_free)(desc);
                }
                return None;
            }
            let cr = (self.cairo_create)(surf);
            if cr.is_null() {
                (self.surface_destroy)(surf);
                if !desc.is_null() {
                    (self.font_desc_free)(desc);
                }
                return None;
            }
            (self.cairo_set_operator)(cr, CAIRO_OPERATOR_CLEAR);
            (self.cairo_paint)(cr);
            (self.cairo_set_operator)(cr, CAIRO_OPERATOR_OVER);
            (self.cairo_set_source_rgba)(
                cr,
                f64::from(color_rgba[0]) / 255.0,
                f64::from(color_rgba[1]) / 255.0,
                f64::from(color_rgba[2]) / 255.0,
                f64::from(color_rgba[3]) / 255.0,
            );

            let draw_layout = (self.pc_create_layout)(cr);
            if !draw_layout.is_null() {
                if !desc.is_null() {
                    (self.layout_set_font_desc)(draw_layout, desc);
                }
                (self.layout_set_text)(
                    draw_layout,
                    text.as_ptr().cast::<c_char>(),
                    text.len() as c_int,
                );
                (self.cairo_move_to)(cr, 1.0, 1.0);
                (self.pc_show_layout)(cr, draw_layout);
                (self.g_object_unref)(draw_layout);
            }
            (self.surface_flush)(surf);

            let stride = (self.surface_get_stride)(surf).max(0) as usize;
            let data_ptr = (self.surface_get_data)(surf);
            let mut rgba = vec![0_u8; (width * height * 4) as usize];
            if !data_ptr.is_null() && stride >= (width as usize * 4) {
                for row in 0..(height as usize) {
                    let src_row =
                        std::slice::from_raw_parts(data_ptr.add(row * stride), width as usize * 4);
                    let dst_row = &mut rgba[row * width as usize * 4..(row + 1) * width as usize * 4];
                    let (src_chunks, _) = src_row.as_chunks::<4>();
                    let (dst_chunks, _) = dst_row.as_chunks_mut::<4>();
                    for (src_px, dst_px) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
                        // Little-endian Cairo ARGB32 stores premultiplied [B, G, R, A].
                        dst_px[0] = src_px[2];
                        dst_px[1] = src_px[1];
                        dst_px[2] = src_px[0];
                        dst_px[3] = src_px[3];
                    }
                }
            }

            (self.cairo_destroy)(cr);
            (self.surface_destroy)(surf);
            if !desc.is_null() {
                (self.font_desc_free)(desc);
            }
            Some(RasterizedLabel {
                width,
                height,
                rgba,
            })
        }
    }
}

/// Probe runtime availability of `libcairo` + `libpangocairo` + `libpango` + `libgobject`.
pub fn probe_text_rasterizer() -> Result<&'static str, String> {
    let _lib = PangoCairoLib::try_load()?;
    Ok("libcairo.so.2+libpangocairo-1.0.so.0=ok")
}

#[derive(Debug, Clone)]
struct RasterizedLabel {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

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
        Self {
            text_hash: fnv1a_64(text.as_bytes()),
            font_px_10: (logical_px.clamp(6.0, 48.0) * 10.0).round() as u16,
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
        Self {
            backend,
            scale_120: scale_120.max(60),
            max_entries: max_entries.clamp(16, 128),
            entries: HashMap::with_capacity(max_entries.clamp(16, 128)),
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
        Self {
            backend: None,
            scale_120: scale_120.max(60),
            max_entries: max_entries.clamp(16, 128),
            entries: HashMap::with_capacity(max_entries.clamp(16, 128)),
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
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        let key = TextAtlasKey::new(trimmed, logical_px, bold, mono, self.scale_120, color_rgba);
        self.clock = self.clock.saturating_add(1);
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_used = self.clock;
            self.cache_hits = self.cache_hits.saturating_add(1);
            return Some(*entry);
        }

        self.cache_misses = self.cache_misses.saturating_add(1);
        let phys_px = logical_px * (self.scale_120 as f32 / 120.0);
        let raster = self
            .backend
            .as_ref()
            .and_then(|lib| lib.rasterize(trimmed, phys_px, bold, mono, color_rgba))
            .unwrap_or_else(|| rasterize_fallback_bitmap(trimmed, phys_px, color_rgba));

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
                // Atlas full: reset shelves cleanly and allocate fresh slot.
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

/// Compact 5×7 ASCII bitmap fallback rasterizer ensuring graceful degradation when Pango/Cairo
/// libraries are absent in minimal or headless environments.
fn rasterize_fallback_bitmap(text: &str, phys_px: f32, color_rgba: [u8; 4]) -> RasterizedLabel {
    let scale = (phys_px / 7.0).round().clamp(1.0, 4.0) as u32;
    let chars: Vec<char> = text.chars().take(24).collect();
    let char_w = 5 * scale;
    let gap = scale;
    let width = ((chars.len() as u32) * (char_w + gap) + 2).clamp(2, MAX_GLYPH_W);
    let height = (7 * scale + 2).min(MAX_GLYPH_H);
    let mut rgba = vec![0_u8; (width * height * 4) as usize];

    let a = f32::from(color_rgba[3]) / 255.0;
    let premul = [
        (f32::from(color_rgba[0]) * a).round() as u8,
        (f32::from(color_rgba[1]) * a).round() as u8,
        (f32::from(color_rgba[2]) * a).round() as u8,
        color_rgba[3],
    ];

    for (ci, ch) in chars.iter().enumerate() {
        let glyph = bitmap_5x7(*ch);
        let ox = 1 + (ci as u32) * (char_w + gap);
        for (row, &bits) in glyph.iter().enumerate() {
            for col in 0..5_u32 {
                if ((bits >> (4 - col)) & 1) == 0 {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let px = ox + col * scale + dx;
                        let py = 1 + (row as u32) * scale + dy;
                        if px < width && py < height {
                            let idx = ((py * width + px) * 4) as usize;
                            rgba[idx..idx + 4].copy_from_slice(&premul);
                        }
                    }
                }
            }
        }
    }
    RasterizedLabel {
        width,
        height,
        rgba,
    }
}

fn bitmap_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        ' ' => [0x00; 7],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        _ => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_atlas_caches_stationary_labels_and_evicts_cleanly_at_lru_cap() {
        let mut atlas = TextAtlas::new(150, 16);
        let color = [237, 248, 248, 255];
        let e1 = atlas
            .get_or_rasterize("05:42", 13.0, true, true, color)
            .expect("rasterize clock");
        assert!(e1.width > 0 && e1.height > 0);
        assert!(e1.x + e1.width <= ATLAS_WIDTH && e1.y + e1.height <= ATLAS_HEIGHT);
        assert_eq!(atlas.cache_misses, 1);
        assert_eq!(atlas.cache_hits, 0);

        // Second lookup hits LRU cache with zero new uploads.
        let _ = atlas.drain_uploads();
        let e1_again = atlas
            .get_or_rasterize("05:42", 13.0, true, true, color)
            .expect("cached clock");
        assert_eq!(e1_again.x, e1.x);
        assert_eq!(e1_again.y, e1.y);
        assert_eq!(atlas.cache_hits, 1);
        assert!(atlas.drain_uploads().is_empty());

        // Fill beyond 16 entries and verify strict cap & zero OOB.
        for i in 0..40 {
            let label = format!("{i:02}%");
            let entry = atlas
                .get_or_rasterize(&label, 11.0, false, true, color)
                .expect("rasterize pct");
            assert!(entry.x + entry.width <= ATLAS_WIDTH);
            assert!(entry.y + entry.height <= ATLAS_HEIGHT);
        }
        assert!(atlas.entry_count() <= 16);

        // Fractional DPI scale change invalidates cleanly.
        atlas.set_scale_120(240);
        assert_eq!(atlas.entry_count(), 0);
        assert!(atlas.take_full_clear_pending());
    }

    #[test]
    fn fallback_bitmap_atlas_degrades_gracefully_without_pango() {
        let mut atlas = TextAtlas::new_fallback_only(120, 32);
        assert!(!atlas.uses_pango_cairo());
        let entry = atlas
            .get_or_rasterize("12:30", 14.0, true, true, [255, 255, 255, 255])
            .expect("fallback bitmap rasterization");
        assert!(entry.width >= 20 && entry.height >= 8);
        let uploads = atlas.drain_uploads();
        assert_eq!(uploads.len(), 1);
        assert!(uploads[0].rgba.iter().any(|&b| b > 0));
    }
}
