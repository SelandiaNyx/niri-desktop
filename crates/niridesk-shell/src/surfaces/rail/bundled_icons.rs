//! Bundled vector SVG assets and aspect-preserving HiDPI rasterizers for `niridesk-shell` and
//! `niridesk-stage` (`AGENTS.md` Rule 1 & Rule 3).
//!
//! ## What This Module Owns
//! - Embedded fallback SVG byte slices (`include_bytes!`) for:
//!   - Brand `01 | 39` vector lockups (horizontal 40×20 dark/light + vertical stacked 28×28 dark/light)
//!     rendered purely via stroke/fill paths with ZERO host font dependencies.
//!   - Pure-fill symbolic AI Assistant robot icon (`niridesk-ai-assistant-symbolic.svg`, 16×16).
//!   - Pure-fill symbolic Quick Control Deck dual-slider icon (`niridesk-deck-symbolic.svg`, 16×16).
//!   - Pure-fill symbolic Instrument Strip hardware telemetry icons (`niridesk-telem-cpu-symbolic.svg`,
//!     `niridesk-telem-gpu-symbolic.svg`, `niridesk-telem-mem-symbolic.svg`, 16×16).
//! - Disk-first lookup (`resolve_bundled_asset_path`) honoring user-customized overrides under
//!   `niri/assets/` or `$XDG_CONFIG_HOME/niri/assets/`, falling back unconditionally to the
//!   embedded bytes on any minimal Arch Linux installation.
//! - Non-square aspect-preserving RGBA8 rasterizer (`rasterize_svg_rgba8`) for `niridesk-stage`
//!   and `gdk4::MemoryTexture` builder (`texture_from_svg_rgba8`) for GTK4 fallback rail widgets.
//!
//! ## What This Module Does NOT Own
//! - Freedesktop icon theme lookups or SNI tray pixmaps (`stage_rail_bridge.rs` / `sni_tray_ui.rs`).

use std::env;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::sync::OnceLock;

use niridesk_design::Rgb;
use niridesk_ipc::stage::{MAX_STAGE_ICON_PIXELS, MAX_STAGE_TRAY_ICON_PX};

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

/// Fast, zero-subprocess in-process SVG rasterizer via `dlopen("librsvg-2.so.2")` + Cairo.
fn try_rasterize_svg_in_process(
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
            let ok = (rsvg.render_document)(handle, cr.to_raw_none(), &raw const viewport, &raw mut err);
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
        for (src_px, dst_px) in src_row.as_chunks::<4>().0.iter().zip(dst_row.as_chunks_mut::<4>().0)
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

pub(crate) const BRAND_HORIZ_DARK_SVG: &[u8] =
    include_bytes!("../../../../../niri/assets/miku/miku-01-mark.svg");
pub(crate) const BRAND_HORIZ_LIGHT_SVG: &[u8] =
    include_bytes!("../../../../../niri/assets/miku/miku-01-mark-light.svg");
pub(crate) const BRAND_VERT_DARK_SVG: &[u8] =
    include_bytes!("../../../../../niri/assets/miku/miku-01-mark-vertical.svg");
pub(crate) const BRAND_VERT_LIGHT_SVG: &[u8] =
    include_bytes!("../../../../../niri/assets/miku/miku-01-mark-vertical-light.svg");
pub(crate) const AI_ROBOT_SYMBOLIC_SVG: &[u8] =
    include_bytes!("../../../../../niri/assets/icons/niridesk-ai-assistant-symbolic.svg");
pub(crate) const DECK_SLIDERS_SYMBOLIC_SVG: &[u8] =
    include_bytes!("../../../../../niri/assets/icons/niridesk-deck-symbolic.svg");
pub(crate) const TELEM_CPU_SYMBOLIC_SVG: &[u8] =
    include_bytes!("../../../../../niri/assets/icons/niridesk-telem-cpu-symbolic.svg");
pub(crate) const TELEM_GPU_SYMBOLIC_SVG: &[u8] =
    include_bytes!("../../../../../niri/assets/icons/niridesk-telem-gpu-symbolic.svg");
pub(crate) const TELEM_MEM_SYMBOLIC_SVG: &[u8] =
    include_bytes!("../../../../../niri/assets/icons/niridesk-telem-mem-symbolic.svg");

/// Hardware telemetry domain glyph variants for the Instrument Strip (`CPU` / `GPU` / `MEM`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TelemGlyph {
    Cpu = 0,
    Gpu = 1,
    Mem = 2,
}

/// Resolve a bundled asset relative to `niri/assets/` (dev tree or `$XDG_CONFIG_HOME/niri/assets/`).
pub(crate) fn resolve_bundled_asset_path(rel_under_assets: &str) -> Option<PathBuf> {
    let mut candidates = Vec::with_capacity(3);
    if let Ok(cwd) = env::current_dir() {
        candidates.push(cwd.join("niri/assets").join(rel_under_assets));
    }
    if let Some(cfg) = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from) {
        candidates.push(cfg.join("niri/assets").join(rel_under_assets));
    } else if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        candidates.push(home.join(".config/niri/assets").join(rel_under_assets));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Select the appropriate `01 | 39` brand SVG bytes (disk override if present, else embedded)
/// matching horizontal vs vertical rail geometry and dark vs light color polarity.
///
/// Bytes are cached once per process via `OnceLock` so theme/edge hot-swaps incur zero disk I/O.
pub(crate) fn load_brand_svg_bytes(vertical: bool, dark: bool) -> &'static [u8] {
    static HORIZ_DARK: OnceLock<Vec<u8>> = OnceLock::new();
    static HORIZ_LIGHT: OnceLock<Vec<u8>> = OnceLock::new();
    static VERT_DARK: OnceLock<Vec<u8>> = OnceLock::new();
    static VERT_LIGHT: OnceLock<Vec<u8>> = OnceLock::new();

    let (slot, rel, embedded): (&OnceLock<Vec<u8>>, &str, &[u8]) = match (vertical, dark) {
        (false, true) => (&HORIZ_DARK, "miku/miku-01-mark.svg", BRAND_HORIZ_DARK_SVG),
        (false, false) => (
            &HORIZ_LIGHT,
            "miku/miku-01-mark-light.svg",
            BRAND_HORIZ_LIGHT_SVG,
        ),
        (true, true) => (
            &VERT_DARK,
            "miku/miku-01-mark-vertical.svg",
            BRAND_VERT_DARK_SVG,
        ),
        (true, false) => (
            &VERT_LIGHT,
            "miku/miku-01-mark-vertical-light.svg",
            BRAND_VERT_LIGHT_SVG,
        ),
    };
    slot.get_or_init(|| {
        if let Some(path) = resolve_bundled_asset_path(rel)
            && let Ok(bytes) =
                niridesk_sys::fs_safe::read_bytes_bounded_strict(&path, 512 * 1024, false)
            && !bytes.is_empty()
        {
            return bytes;
        }
        embedded.to_vec()
    })
}

/// Load the bundled pure-fill symbolic AI robot SVG (disk override if present, else embedded).
pub(crate) fn load_ai_robot_svg_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        if let Some(path) = resolve_bundled_asset_path("icons/niridesk-ai-assistant-symbolic.svg")
            && let Ok(bytes) =
                niridesk_sys::fs_safe::read_bytes_bounded_strict(&path, 512 * 1024, false)
            && !bytes.is_empty()
        {
            return bytes;
        }
        AI_ROBOT_SYMBOLIC_SVG.to_vec()
    })
}

/// Load the bundled pure-fill symbolic Quick Deck dual-slider SVG (disk override if present, else embedded).
pub(crate) fn load_deck_sliders_svg_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        if let Some(path) = resolve_bundled_asset_path("icons/niridesk-deck-symbolic.svg")
            && let Ok(bytes) =
                niridesk_sys::fs_safe::read_bytes_bounded_strict(&path, 512 * 1024, false)
            && !bytes.is_empty()
        {
            return bytes;
        }
        DECK_SLIDERS_SYMBOLIC_SVG.to_vec()
    })
}

/// Load a bundled pure-fill symbolic telemetry glyph SVG (disk override if present, else embedded).
pub(crate) fn load_telem_svg_bytes(glyph: TelemGlyph) -> &'static [u8] {
    static CPU_BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    static GPU_BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    static MEM_BYTES: OnceLock<Vec<u8>> = OnceLock::new();

    let (slot, rel, embedded): (&OnceLock<Vec<u8>>, &str, &[u8]) = match glyph {
        TelemGlyph::Cpu => (
            &CPU_BYTES,
            "icons/niridesk-telem-cpu-symbolic.svg",
            TELEM_CPU_SYMBOLIC_SVG,
        ),
        TelemGlyph::Gpu => (
            &GPU_BYTES,
            "icons/niridesk-telem-gpu-symbolic.svg",
            TELEM_GPU_SYMBOLIC_SVG,
        ),
        TelemGlyph::Mem => (
            &MEM_BYTES,
            "icons/niridesk-telem-mem-symbolic.svg",
            TELEM_MEM_SYMBOLIC_SVG,
        ),
    };
    slot.get_or_init(|| {
        if let Some(path) = resolve_bundled_asset_path(rel)
            && let Ok(bytes) =
                niridesk_sys::fs_safe::read_bytes_bounded_strict(&path, 512 * 1024, false)
            && !bytes.is_empty()
        {
            return bytes;
        }
        embedded.to_vec()
    })
}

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

    if let Some(img) = try_rasterize_svg_in_process(svg_bytes, w, h, tint) {
        return Some(img);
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

    let pw = pb.width().max(1) as usize;
    let ph = pb.height().max(1) as usize;
    let channels = pb.n_channels().max(3) as usize;
    let rowstride = pb.rowstride().max(0) as usize;
    // SAFETY: Reading immutable pixel slice owned by `pb` while `pb` stays alive.
    let raw = unsafe { pb.pixels() };
    if raw.len()
        < rowstride
            .saturating_mul(ph.saturating_sub(1))
            .saturating_add(pw * channels)
    {
        return None;
    }

    let dw = usize::from(w);
    let dh = usize::from(h);
    let copy_w = pw.min(dw);
    let copy_h = ph.min(dh);
    let ox = (dw - copy_w) / 2;
    let oy = (dh - copy_h) / 2;
    let mut out = vec![0_u8; dw * dh * 4];
    for y in 0..copy_h {
        let src_row = &raw[y * rowstride..];
        for x in 0..copy_w {
            let soff = x * channels;
            let doff = ((oy + y) * dw + (ox + x)) * 4;
            let alpha = if channels >= 4 {
                src_row[soff + 3]
            } else {
                255
            };
            if let Some(rgb) = tint {
                if alpha > 0 {
                    out[doff] = rgb.r;
                    out[doff + 1] = rgb.g;
                    out[doff + 2] = rgb.b;
                    out[doff + 3] = alpha;
                }
            } else {
                out[doff] = src_row[soff];
                out[doff + 1] = src_row[soff + 1];
                out[doff + 2] = src_row[soff + 2];
                out[doff + 3] = alpha;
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
fn extract_symbolic_alpha_mask_32(svg_bytes: &[u8]) -> Option<Vec<u8>> {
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
fn texture_from_alpha_mask_32(mask: &[u8], tint: Rgb) -> gdk4::MemoryTexture {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_brand_and_symbolic_svgs_rasterize_cleanly_at_hidpi() {
        let (bw, bh, brgba) = rasterize_svg_rgba8(BRAND_HORIZ_DARK_SVG, 80, 40, None)
            .expect("horizontal dark brand svg");
        assert_eq!((bw, bh), (80, 40));
        assert_eq!(brgba.len(), 80 * 40 * 4);

        let (vw, vh, _) = rasterize_svg_rgba8(BRAND_VERT_LIGHT_SVG, 56, 56, None)
            .expect("vertical light brand svg");
        assert_eq!((vw, vh), (56, 56));

        let tint = Rgb::hex("#39c5bb");
        let (aw, ah, argba) =
            rasterize_svg_rgba8(AI_ROBOT_SYMBOLIC_SVG, 32, 32, Some(tint)).expect("ai robot svg");
        assert_eq!((aw, ah), (32, 32));
        // Every opaque pixel must be strictly tinted to `tint`.
        for px in argba.as_chunks::<4>().0 {
            if px[3] > 0 {
                assert_eq!((px[0], px[1], px[2]), (tint.r, tint.g, tint.b));
            }
        }

        let (dw, dh, _) = rasterize_svg_rgba8(DECK_SLIDERS_SYMBOLIC_SVG, 32, 32, Some(tint))
            .expect("deck sliders svg");
        assert_eq!((dw, dh), (32, 32));

        for (name, svg) in [
            ("cpu", TELEM_CPU_SYMBOLIC_SVG),
            ("gpu", TELEM_GPU_SYMBOLIC_SVG),
            ("mem", TELEM_MEM_SYMBOLIC_SVG),
        ] {
            let (tw, th, trgba) = rasterize_svg_rgba8(svg, 32, 32, Some(tint))
                .unwrap_or_else(|| panic!("{name} svg"));
            assert_eq!((tw, th), (32, 32));
            let mut visible = 0usize;
            for px in trgba.as_chunks::<4>().0 {
                if px[3] > 0 {
                    assert_eq!((px[0], px[1], px[2]), (tint.r, tint.g, tint.b));
                }
                if px[3] > 8 {
                    visible += 1;
                }
            }
            assert!(
                visible * 100 >= 15 * (32 * 32),
                "{name} svg coverage too sparse: {visible}/1024"
            );
        }
    }
}
