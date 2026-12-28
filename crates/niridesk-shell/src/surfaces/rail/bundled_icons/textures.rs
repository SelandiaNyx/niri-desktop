//! Aspect-preserving RGBA8 SVG rasterization, cached brand textures, and 32×32 tinted symbolic
//! alpha mask builders for `niridesk-shell` and `niridesk-stage`.
//!
//! ## What This File Owns
//! - [`rasterize_svg_rgba8`]: dimension clamping against Stage IPC limits, fast in-process
//!   `librsvg` path via [`super::rsvg_ffi::try_rasterize_svg_in_process`], and `gdk_pixbuf`
//!   fallback centering the decoded bitmap into exact `dst_w × dst_h` straight RGBA8.
//! - Cached `01 | 39` brand `gdk4::MemoryTexture` construction (`< 2 µs` hot path).
//! - Compact 1-byte-per-pixel 32×32 symbolic alpha mask extraction and fast tinting (`~1 µs`) for
//!   the AI robot, Quick Deck, and telemetry glyphs.
//! - Startup [`prewarm_bundled_icons`] so polarity/edge flips never stall the GTK4 main loop.
//!
//! ## What This File Does NOT Own
//! - SVG byte storage / disk lookup (`assets.rs`) or `librsvg` `dlopen` FFI (`rsvg_ffi.rs`).

use std::sync::OnceLock;

use niridesk_design::Rgb;
use niridesk_ipc::stage::{MAX_STAGE_ICON_PIXELS, MAX_STAGE_TRAY_ICON_PX};

use super::assets::{
    TelemGlyph, load_ai_robot_svg_bytes, load_brand_svg_bytes, load_deck_sliders_svg_bytes,
    load_telem_svg_bytes,
};
use super::rsvg_ffi::try_rasterize_svg_in_process;

/// Rasterize SVG bytes into a straight RGBA8 bitmap of exact dimensions `dst_w × dst_h`
/// (clamped within Stage IPC limits) with optional monochrome symbolic `tint`.
pub(crate) fn rasterize_svg_rgba8(
    svg_bytes: &[u8],
    dst_w: u16,
    dst_h: u16,
    tint: Option<Rgb>,
) -> Option<(u16, u16, Vec<u8>)> {
    let mut w = dst_w.clamp(8, MAX_STAGE_TRAY_ICON_PX);
    let mut h = dst_h.clamp(8, MAX_STAGE_TRAY_ICON_PX);
    while usize::from(w) * usize::from(h) > MAX_STAGE_ICON_PIXELS {
        w = (w * 3 / 4).max(8);
        h = (h * 3 / 4).max(8);
    }

    if svg_bytes.is_empty() || svg_bytes.contains(&0) {
        return None;
    }
    // Invalid or entirely transparent documents are final rejections. Retrying
    // them through GdkPixbuf can trigger its intrinsic-size assertion (0 × 0).
    // The optional loader is only a substitute for an absent renderer.
    if super::rsvg_ffi::renderer_available() {
        return try_rasterize_svg_in_process(svg_bytes, w, h, tint);
    }

    let gbytes = glib::Bytes::from(svg_bytes);
    let stream = gio::MemoryInputStream::from_bytes(&gbytes);
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_stream_at_scale(
        &stream,
        i32::from(w),
        i32::from(h),
        true,
        gio::Cancellable::NONE,
    )
    .ok()?;

    let (rgba, pw, ph) = crate::surfaces::pixbuf_to_rgba_checked(&pb)?;

    let dw = usize::from(w);
    let dh = usize::from(h);
    let copy_w = pw.min(dw);
    let copy_h = ph.min(dh);
    let ox = (dw - copy_w) / 2;
    let oy = (dh - copy_h) / 2;
    let mut out = vec![0_u8; dw * dh * 4];
    for y in 0..copy_h {
        let src_row = &rgba[y * pw * 4..];
        for x in 0..copy_w {
            let soff = x * 4;
            let doff = ((oy + y) * dw + (ox + x)) * 4;
            let alpha = src_row[soff + 3];
            if let Some(rgb) = tint {
                if alpha > 0 {
                    out[doff] = rgb.r;
                    out[doff + 1] = rgb.g;
                    out[doff + 2] = rgb.b;
                    out[doff + 3] = alpha;
                }
            } else {
                out[doff..doff + 4].copy_from_slice(&src_row[soff..soff + 4]);
            }
        }
    }
    if out.as_chunks::<4>().0.iter().any(|px| px[3] > 8) {
        Some((w, h, out))
    } else {
        None
    }
}

/// Build a crisp `gdk4::MemoryTexture` from a cached `01 | 39` brand RGBA8 bitmap without
/// re-invoking `librsvg` on subsequent polarity or dock-edge flips (`< 2 µs` hot path).
pub(crate) fn build_brand_texture(vertical: bool, dark: bool) -> Option<gdk4::MemoryTexture> {
    static HORIZ_DARK_PX: OnceLock<Option<(u16, u16, Vec<u8>)>> = OnceLock::new();
    static HORIZ_LIGHT_PX: OnceLock<Option<(u16, u16, Vec<u8>)>> = OnceLock::new();
    static VERT_DARK_PX: OnceLock<Option<(u16, u16, Vec<u8>)>> = OnceLock::new();
    static VERT_LIGHT_PX: OnceLock<Option<(u16, u16, Vec<u8>)>> = OnceLock::new();

    let (slot, dst_w, dst_h) = match (vertical, dark) {
        (false, true) => (&HORIZ_DARK_PX, 80, 40),
        (false, false) => (&HORIZ_LIGHT_PX, 80, 40),
        (true, true) => (&VERT_DARK_PX, 56, 56),
        (true, false) => (&VERT_LIGHT_PX, 56, 56),
    };
    let (w, h, rgba) = slot
        .get_or_init(|| {
            rasterize_svg_rgba8(load_brand_svg_bytes(vertical, dark), dst_w, dst_h, None)
        })
        .as_ref()?;
    let bytes = glib::Bytes::from(rgba.as_slice());
    Some(gdk4::MemoryTexture::new(
        i32::from(*w),
        i32::from(*h),
        gdk4::MemoryFormat::R8g8b8a8,
        &bytes,
        usize::from(*w) * 4,
    ))
}

/// Extract a compact 1-byte-per-pixel alpha mask from a 32×32 symbolic SVG once per process.
pub(super) fn extract_symbolic_alpha_mask_32(svg_bytes: &[u8]) -> Option<Vec<u8>> {
    let (w, h, rgba) = rasterize_svg_rgba8(svg_bytes, 32, 32, None)?;
    if (w, h) != (32, 32) {
        return None;
    }
    let mut alpha = Vec::with_capacity(32 * 32);
    for px in rgba.as_chunks::<4>().0 {
        alpha.push(px[3]);
    }
    Some(alpha)
}

/// Tint a cached 32×32 symbolic alpha mask into a `gdk4::MemoryTexture` in `~1 µs` (zero `librsvg`).
pub(super) fn texture_from_alpha_mask_32(mask: &[u8], tint: Rgb) -> gdk4::MemoryTexture {
    let mut out = vec![0_u8; 32 * 32 * 4];
    for (idx, &a) in mask.iter().enumerate() {
        if a > 0 {
            let off = idx * 4;
            out[off] = tint.r;
            out[off + 1] = tint.g;
            out[off + 2] = tint.b;
            out[off + 3] = a;
        }
    }
    let bytes = glib::Bytes::from_owned(out);
    gdk4::MemoryTexture::new(32, 32, gdk4::MemoryFormat::R8g8b8a8, &bytes, 32 * 4)
}

/// Build a tinted 32×32 `MemoryTexture` for the bundled AI Robot icon from its cached alpha mask.
pub(crate) fn build_tinted_ai_robot_texture(tint: Rgb) -> Option<gdk4::MemoryTexture> {
    static MASK: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    let mask = MASK
        .get_or_init(|| extract_symbolic_alpha_mask_32(load_ai_robot_svg_bytes()))
        .as_ref()?;
    Some(texture_from_alpha_mask_32(mask, tint))
}

/// Build a tinted 32×32 `MemoryTexture` for the bundled Quick Deck icon from its cached alpha mask.
pub(crate) fn build_tinted_deck_sliders_texture(tint: Rgb) -> Option<gdk4::MemoryTexture> {
    static MASK: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    let mask = MASK
        .get_or_init(|| extract_symbolic_alpha_mask_32(load_deck_sliders_svg_bytes()))
        .as_ref()?;
    Some(texture_from_alpha_mask_32(mask, tint))
}

/// Build a tinted 32×32 `MemoryTexture` for a bundled telemetry glyph from its cached alpha mask.
pub(crate) fn build_tinted_telem_texture(
    glyph: TelemGlyph,
    tint: Rgb,
) -> Option<gdk4::MemoryTexture> {
    static CPU_MASK: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    static GPU_MASK: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    static MEM_MASK: OnceLock<Option<Vec<u8>>> = OnceLock::new();

    let slot = match glyph {
        TelemGlyph::Cpu => &CPU_MASK,
        TelemGlyph::Gpu => &GPU_MASK,
        TelemGlyph::Mem => &MEM_MASK,
    };
    let mask = slot
        .get_or_init(|| extract_symbolic_alpha_mask_32(load_telem_svg_bytes(glyph)))
        .as_ref()?;
    Some(texture_from_alpha_mask_32(mask, tint))
}

/// Pre-populate all 4 `01 | 39` brand RGBA8 bitmaps and all 5 32×32 symbolic alpha masks once
/// during rail startup (`~65 KiB` total) so subsequent Dark/Light or DockEdge flips never spawn
/// an external `glycin` SVG loader subprocess on the GTK4 main loop.
pub(crate) fn prewarm_bundled_icons() {
    for vertical in [false, true] {
        for dark in [true, false] {
            let _ = build_brand_texture(vertical, dark);
        }
    }
    let _ = build_tinted_ai_robot_texture(Rgb::WHITE);
    let _ = build_tinted_deck_sliders_texture(Rgb::WHITE);
    for glyph in [TelemGlyph::Cpu, TelemGlyph::Gpu, TelemGlyph::Mem] {
        let _ = build_tinted_telem_texture(glyph, Rgb::WHITE);
    }
}
