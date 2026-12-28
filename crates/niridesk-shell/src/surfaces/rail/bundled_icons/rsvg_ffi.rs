//! Runtime-`dlopen` `librsvg-2.so.2` loader and zero-subprocess in-process Cairo SVG rasterizer.
//!
//! ## What This File Owns
//! - Minimal `#[repr(C)]` FFI bindings for `rsvg_handle_new_from_data` and
//!   `rsvg_handle_render_document` (`librsvg >= 2.46`).
//! - Process-lifetime `OnceLock` loading of `librsvg-2.so.2` via `dlopen(RTLD_LAZY | RTLD_LOCAL)`,
//!   avoiding Arch `gdk-pixbuf 2.44`'s `bwrap` + `glycin-svg` sandbox subprocess overhead (~200ms per
//!   SVG) and rapid multi-SVG prewarm deadlocks.
//! - Premultiplied Cairo little-endian `ARGB32` (`[B, G, R, A]`) to straight `RGBA8` conversion with
//!   optional monochrome symbolic `tint`.
//!
//! ## Safety & Fallback Boundaries
//! - If `librsvg-2.so.2` or either symbol is unavailable, [`try_rasterize_svg_in_process`] returns
//!   `None` so callers fall back cleanly to `gdk_pixbuf::Pixbuf::from_stream_at_scale`.
//! - Handle and non-null `GError` pointers are unconditionally freed before returning.

use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;

use niridesk_design::Rgb;

#[repr(C)]
struct RsvgRectangle {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

type RsvgNewFromDataFn = unsafe extern "C" fn(
    data: *const u8,
    data_len: usize,
    error: *mut *mut glib::ffi::GError,
) -> *mut c_void;

type RsvgRenderDocumentFn = unsafe extern "C" fn(
    handle: *mut c_void,
    cr: *mut cairo::ffi::cairo_t,
    viewport: *const RsvgRectangle,
    error: *mut *mut glib::ffi::GError,
) -> glib::ffi::gboolean;

/// Runtime-`dlopen` handle for `librsvg-2.so.2` (`rsvg_handle_new_from_data` +
/// `rsvg_handle_render_document`), avoiding Arch `gdk-pixbuf 2.44`'s `bwrap` + `glycin-svg`
/// sandbox subprocesses (which add ~200ms per SVG and can deadlock on rapid multi-SVG prewarm).
struct RsvgFfi {
    _lib: *mut c_void,
    new_from_data: RsvgNewFromDataFn,
    render_document: RsvgRenderDocumentFn,
}

// SAFETY: `RsvgFfi` stores process-lifetime immutable function pointers from `dlopen(RTLD_LOCAL)`.
unsafe impl Send for RsvgFfi {}
unsafe impl Sync for RsvgFfi {}

fn load_rsvg_ffi() -> Option<&'static RsvgFfi> {
    static LIB: OnceLock<Option<RsvgFfi>> = OnceLock::new();
    LIB.get_or_init(|| {
        // SAFETY: Opening immutable system shared library `librsvg-2.so.2` and resolving two
        // stable `>= 2.46` C ABI symbols verified against `/usr/include/librsvg-2.0/librsvg/`.
        unsafe {
            let handle = libc::dlopen(
                c"librsvg-2.so.2".as_ptr(),
                libc::RTLD_LAZY | libc::RTLD_LOCAL,
            );
            if handle.is_null() {
                return None;
            }
            let new_sym = libc::dlsym(handle, c"rsvg_handle_new_from_data".as_ptr());
            let render_sym = libc::dlsym(handle, c"rsvg_handle_render_document".as_ptr());
            if new_sym.is_null() || render_sym.is_null() {
                libc::dlclose(handle);
                return None;
            }
            Some(RsvgFfi {
                _lib: handle,
                new_from_data: std::mem::transmute::<*mut c_void, RsvgNewFromDataFn>(new_sym),
                render_document: std::mem::transmute::<*mut c_void, RsvgRenderDocumentFn>(
                    render_sym,
                ),
            })
        }
    })
    .as_ref()
}

pub(super) fn renderer_available() -> bool {
    load_rsvg_ffi().is_some()
}

/// Fast, zero-subprocess in-process SVG rasterizer via `dlopen("librsvg-2.so.2")` + Cairo.
pub(super) fn try_rasterize_svg_in_process(
    svg_bytes: &[u8],
    w: u16,
    h: u16,
    tint: Option<Rgb>,
) -> Option<(u16, u16, Vec<u8>)> {
    if svg_bytes.is_empty() {
        return None;
    }
    let rsvg = load_rsvg_ffi()?;
    let mut surface =
        cairo::ImageSurface::create(cairo::Format::ARgb32, i32::from(w), i32::from(h)).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        let viewport = RsvgRectangle {
            x: 0.0,
            y: 0.0,
            width: f64::from(w),
            height: f64::from(h),
        };
        // SAFETY: `svg_bytes`, `cr.to_raw_none()`, and `viewport` remain valid for the duration
        // of the FFI calls; `handle` and any non-null `GError` are unconditionally freed.
        let rendered = unsafe {
            let mut err: *mut glib::ffi::GError = ptr::null_mut();
            let handle = (rsvg.new_from_data)(svg_bytes.as_ptr(), svg_bytes.len(), &raw mut err);
            if !err.is_null() {
                glib::ffi::g_error_free(err);
                err = ptr::null_mut();
            }
            if handle.is_null() {
                return None;
            }
            let ok =
                (rsvg.render_document)(handle, cr.to_raw_none(), &raw const viewport, &raw mut err);
            if !err.is_null() {
                glib::ffi::g_error_free(err);
            }
            glib::gobject_ffi::g_object_unref(handle.cast());
            ok != 0
        };
        if !rendered {
            return None;
        }
    }
    surface.flush();
    let stride = surface.stride().max(0) as usize;
    let dw = usize::from(w);
    let dh = usize::from(h);
    let data = surface.data().ok()?;
    if data.len() < stride.saturating_mul(dh.saturating_sub(1)).saturating_add(dw * 4) {
        return None;
    }

    let mut out = vec![0_u8; dw * dh * 4];
    for y in 0..dh {
        let src_row = &data[y * stride..y * stride + dw * 4];
        let dst_row = &mut out[y * dw * 4..(y + 1) * dw * 4];
        for (src_px, dst_px) in src_row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst_row.as_chunks_mut::<4>().0)
        {
            // Little-endian Cairo ARGB32 stores premultiplied [B, G, R, A].
            let a = src_px[3];
            if a == 0 {
                continue;
            }
            if let Some(rgb) = tint {
                dst_px[0] = rgb.r;
                dst_px[1] = rgb.g;
                dst_px[2] = rgb.b;
                dst_px[3] = a;
            } else if a == 255 {
                dst_px[0] = src_px[2];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[0];
                dst_px[3] = 255;
            } else {
                let a16 = u16::from(a);
                let unpremul = |c: u8| -> u8 { ((u16::from(c) * 255 + a16 / 2) / a16).min(255) as u8 };
                dst_px[0] = unpremul(src_px[2]);
                dst_px[1] = unpremul(src_px[1]);
                dst_px[2] = unpremul(src_px[0]);
                dst_px[3] = a;
            }
        }
    }
    if out.as_chunks::<4>().0.iter().any(|px| px[3] > 8) {
        Some((w, h, out))
    } else {
        None
    }
}
