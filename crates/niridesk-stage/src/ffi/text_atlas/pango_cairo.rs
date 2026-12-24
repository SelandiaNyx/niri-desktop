//! Runtime-`dlopen` Pango/Cairo rasterization backend for `text_atlas`.
//!
//! # Responsibilities
//! - Loads `libcairo.so.2`, `libpangocairo-1.0.so.0`, `libpango-1.0.so.0`, and
//!   `libgobject-2.0.so.0` via [`DynLib`] (`RTLD_LAZY | RTLD_LOCAL`).
//! - Rasterizes sanitized UTF-8 labels into premultiplied RGBA8 pixels bounded by
//!   `MAX_GLYPH_W × MAX_GLYPH_H`.
//!
//! # Safety & Invariants
//! - Every Cairo/Pango handle is freed unconditionally before returning (including on early-exit
//!   measurement paths).
//! - Function pointer signatures match Arch system headers.
//! - Zero static linkage to GTK4, GDK4, `libadwaita`, or `tokio`.

use std::ffi::{CString, c_char, c_double, c_int, c_void};

use super::super::DynLib;
use super::{
    MAX_GLYPH_H, MAX_GLYPH_W, MAX_LABEL_INPUT_BYTES, RasterizedLabel, clamp_finite_f32,
    sanitize_label_text,
};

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

pub(super) struct PangoCairoLib {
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
    pub(super) fn try_load() -> Result<Self, String> {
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
    pub(super) fn rasterize(
        &self,
        text: &str,
        phys_px: f32,
        bold: bool,
        mono: bool,
        color_rgba: [u8; 4],
    ) -> Option<RasterizedLabel> {
        let safe_text = sanitize_label_text(text);
        if safe_text.is_empty() {
            return None;
        }
        let safe_len = c_int::try_from(safe_text.len()).unwrap_or(MAX_LABEL_INPUT_BYTES as c_int);
        let family = if mono {
            "JetBrains Mono, JetBrainsMono Nerd Font, Noto Sans CJK SC, monospace"
        } else {
            "Inter, Noto Sans CJK SC, sans-serif"
        };
        let weight = if bold { "Bold " } else { "" };
        let px_clamped = clamp_finite_f32(phys_px, 8.0, 48.0, 12.0).round() as u32;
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
            (self.layout_set_text)(layout, safe_text.as_ptr().cast::<c_char>(), safe_len);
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
                (self.layout_set_text)(draw_layout, safe_text.as_ptr().cast::<c_char>(), safe_len);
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
                    let dst_row =
                        &mut rgba[row * width as usize * 4..(row + 1) * width as usize * 4];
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
