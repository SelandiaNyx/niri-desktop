//! Bounded zero-TOCTOU icon decoding, canonical symlink validation, bilinear RGBA8 resizing,
//! traversal-safe directory search, and symbolic tinting helpers for `icon_raster`.
//!
//! # Safety & Invariants
//! - Local icon files are validated by `resolve_safe_icon_file` (absolute, no `..`, no NUL,
//!   recognized image extension, and symlinks must canonicalize to a regular image file) and opened
//!   with `O_NOFOLLOW` via `fs_safe::read_bytes_bounded_strict` (zero TOCTOU, rejects FIFOs/dirs).
//! - SVG/SVGZ files are strictly capped at `2 MiB` and never fall through to the `4 MiB` raster
//!   loader; non-local (`resource://`) files use `query_info` + capped stream read (`max_bytes + 1`).
//! - Square icon dimensions are clamped via `clamp_square_icon_dim` to stay within
//!   `MAX_STAGE_ICON_PIXELS` (`8_192` px).
//! - `find_icon_file_in_dir` enforces `is_safe_icon_lookup_name` and rejects relative/`..` theme dirs.

use std::path::{Component, Path, PathBuf};

use gio::prelude::{FileExt, InputStreamExtManual};
use niridesk_design::Rgb;
use niridesk_ipc::stage::{MAX_STAGE_ICON_PIXELS, MAX_STAGE_TRAY_ICON_PX};
use niridesk_sys::fs_safe::read_bytes_bounded_strict;

use crate::daemon::stage_rail_bridge::state_projection::sni_pixmap_has_visible_pixels;
use crate::surfaces::rail::bundled_icons::rasterize_svg_rgba8;
use crate::surfaces::rail::is_safe_icon_lookup_name;

const MAX_ICON_SVG_BYTES: usize = 2 * 1024 * 1024;
const MAX_ICON_RASTER_BYTES: usize = 4 * 1024 * 1024;

/// Clamp a requested square icon edge to `16..=MAX_STAGE_TRAY_ICON_PX` and iteratively scale down
/// by `3/4` so `dim × dim <= MAX_STAGE_ICON_PIXELS` (matching `rasterize_svg_rgba8`).
pub(super) fn clamp_square_icon_dim(target_px: u16) -> u16 {
    let mut dim = target_px.clamp(16, MAX_STAGE_TRAY_ICON_PX);
    while usize::from(dim) * usize::from(dim) > MAX_STAGE_ICON_PIXELS {
        dim = (dim * 3 / 4).max(16);
    }
    dim
}

fn has_recognized_icon_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("svg")
                || ext.eq_ignore_ascii_case("svgz")
                || ext.eq_ignore_ascii_case("png")
                || ext.eq_ignore_ascii_case("xpm")
                || ext.eq_ignore_ascii_case("ico")
                || ext.eq_ignore_ascii_case("webp")
                || ext.eq_ignore_ascii_case("jpg")
                || ext.eq_ignore_ascii_case("jpeg")
        })
}

fn is_svg_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("svg") || e.eq_ignore_ascii_case("svgz"))
}

/// Validate that `path` is an absolute regular image file or a symlink chain resolving to a
/// regular image file with no NUL bytes (matching `sni_tray_ui::icon_resolve::is_safe_absolute_icon_file`,
/// plus `.svgz`). Returns the final regular-file path for `O_NOFOLLOW` reading.
fn resolve_safe_icon_file(path: &Path) -> Option<PathBuf> {
    if path.as_os_str().as_encoded_bytes().contains(&0)
        || !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        || !has_recognized_icon_extension(path)
    {
        return None;
    }
    let meta = std::fs::symlink_metadata(path).ok()?;
    let ft = meta.file_type();
    if ft.is_file() {
        return Some(path.to_path_buf());
    }
    if ft.is_symlink() {
        let target = std::fs::canonicalize(path).ok()?;
        if target.as_os_str().as_encoded_bytes().contains(&0)
            || !has_recognized_icon_extension(&target)
        {
            return None;
        }
        let target_meta = std::fs::symlink_metadata(&target).ok()?;
        return target_meta.file_type().is_file().then_some(target);
    }
    None
}

/// Aspect-preserving bilinear resize of straight RGBA8 pixels centered into a `dst_w × dst_h`
/// transparent canvas. Returns `None` on invalid source dimensions or length mismatch.
pub(crate) fn resize_rgba8_bilinear(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u16,
    dst_h: u16,
) -> Option<Vec<u8>> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return None;
    }
    let expected = (src_w as usize)
        .checked_mul(src_h as usize)?
        .checked_mul(4)?;
    if src.len() < expected {
        return None;
    }
    let dw = usize::from(dst_w);
    let dh = usize::from(dst_h);
    let sw = src_w as f32;
    let sh = src_h as f32;
    let scale = (dw as f32 / sw).min(dh as f32 / sh);
    let fit_w = ((sw * scale).round() as usize).clamp(1, dw);
    let fit_h = ((sh * scale).round() as usize).clamp(1, dh);
    let ox = (dw - fit_w) / 2;
    let oy = (dh - fit_h) / 2;

    let max_x = src_w as usize - 1;
    let max_y = src_h as usize - 1;
    let mut out = vec![0_u8; dw * dh * 4];
    for dy in 0..fit_h {
        let sy_f = ((dy as f32 + 0.5) * sh / fit_h as f32 - 0.5).clamp(0.0, (sh - 1.0).max(0.0));
        // Guard against f32 rounding overshoot for src_h > 2^24 before slicing `src`.
        let y0 = (sy_f.floor() as usize).min(max_y);
        let y1 = (y0 + 1).min(max_y);
        let fy = (sy_f - y0 as f32).clamp(0.0, 1.0);

        for dx in 0..fit_w {
            let sx_f =
                ((dx as f32 + 0.5) * sw / fit_w as f32 - 0.5).clamp(0.0, (sw - 1.0).max(0.0));
            let x0 = (sx_f.floor() as usize).min(max_x);
            let x1 = (x0 + 1).min(max_x);
            let fx = (sx_f - x0 as f32).clamp(0.0, 1.0);

            let idx = |x: usize, y: usize| -> usize { (y * src_w as usize + x) * 4 };
            let p00 = &src[idx(x0, y0)..idx(x0, y0) + 4];
            let p10 = &src[idx(x1, y0)..idx(x1, y0) + 4];
            let p01 = &src[idx(x0, y1)..idx(x0, y1) + 4];
            let p11 = &src[idx(x1, y1)..idx(x1, y1) + 4];

            let w00 = (1.0 - fx) * (1.0 - fy);
            let w10 = fx * (1.0 - fy);
            let w01 = (1.0 - fx) * fy;
            let w11 = fx * fy;

            let dst_off = ((oy + dy) * dw + (ox + dx)) * 4;
            for c in 0..4 {
                let v = f32::from(p00[c]) * w00
                    + f32::from(p10[c]) * w10
                    + f32::from(p01[c]) * w01
                    + f32::from(p11[c]) * w11;
                out[dst_off + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Some(out)
}

fn pixbuf_to_centered_rgba8(
    pb: &gtk4::gdk_pixbuf::Pixbuf,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    let (rgba, w, h) = crate::surfaces::pixbuf_to_rgba_checked(pb)?;

    let dim = clamp_square_icon_dim(target_px);
    let dim_u = usize::from(dim);
    let copy_w = w.min(dim_u);
    let copy_h = h.min(dim_u);
    let ox = (dim_u - copy_w) / 2;
    let oy = (dim_u - copy_h) / 2;
    let mut out = vec![0_u8; dim_u * dim_u * 4];
    for y in 0..copy_h {
        let src_start = y * w * 4;
        let dst_start = ((oy + y) * dim_u + ox) * 4;
        let row_len = copy_w * 4;
        out[dst_start..dst_start + row_len].copy_from_slice(&rgba[src_start..src_start + row_len]);
    }
    if sni_pixmap_has_visible_pixels(&out) {
        Some((dim, dim, out))
    } else {
        None
    }
}

fn decode_bytes_with_pixbuf(bytes: Vec<u8>, target_px: u16) -> Option<(u16, u16, Vec<u8>)> {
    let dim = clamp_square_icon_dim(target_px);
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
    let px = i32::from(dim);
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_stream_at_scale(
        &stream,
        px,
        px,
        true,
        gtk4::gio::Cancellable::NONE,
    )
    .ok()?;
    pixbuf_to_centered_rgba8(&pb, target_px)
}

/// Reads a non-local `gio::File` (such as `resource://`) strictly bounded to `max_bytes`
/// before buffering the full payload: pre-checks `standard::size` when available and reads
/// chunks capped at `max_bytes + 1`, rejecting empty or oversized streams.
fn read_gio_file_bounded(file: &gtk4::gio::File, max_bytes: usize) -> Option<Vec<u8>> {
    let mut prealloc = 0_usize;
    let size_attr = gio::FILE_ATTRIBUTE_STANDARD_SIZE.as_str();
    if let Ok(info) = file.query_info(
        size_attr,
        gio::FileQueryInfoFlags::NONE,
        gtk4::gio::Cancellable::NONE,
    ) && info.has_attribute(size_attr)
    {
        let sz = info.size();
        if sz < 0 {
            return None;
        }
        let sz_u = usize::try_from(sz).ok()?;
        if sz_u > max_bytes {
            return None;
        }
        prealloc = sz_u;
    }
    let stream = file.read(gtk4::gio::Cancellable::NONE).ok()?;
    let limit_plus_one = max_bytes.checked_add(1)?;
    let mut out = Vec::with_capacity(prealloc.min(64 * 1024));
    let mut chunk = [0_u8; 8192];
    loop {
        let remaining = limit_plus_one - out.len();
        let to_read = remaining.min(chunk.len());
        let n = stream
            .read(&mut chunk[..to_read], gtk4::gio::Cancellable::NONE)
            .ok()?;
        if n == 0 {
            break;
        }
        if n > to_read {
            return None;
        }
        let slice = chunk.get(..n)?;
        out.extend_from_slice(slice);
        if out.len() > max_bytes {
            return None;
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

pub(super) fn load_pixbuf_as_centered_rgba8(
    path: &Path,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    let read_path = resolve_safe_icon_file(path)?;
    let dim = clamp_square_icon_dim(target_px);
    if is_svg_extension(path) || is_svg_extension(&read_path) {
        let bytes = read_bytes_bounded_strict(&read_path, MAX_ICON_SVG_BYTES, true).ok()?;
        return rasterize_svg_rgba8(&bytes, dim, dim, None);
    }
    let bytes = read_bytes_bounded_strict(&read_path, MAX_ICON_RASTER_BYTES, true).ok()?;
    decode_bytes_with_pixbuf(bytes, dim)
}

fn load_gio_file_as_centered_rgba8(
    file: &gtk4::gio::File,
    target_px: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    if let Some(path) = file.path() {
        return load_pixbuf_as_centered_rgba8(&path, target_px);
    }
    // Supports embedded `resource://` Adwaita symbolic icons on minimal Arch installs.
    let dim = clamp_square_icon_dim(target_px);
    let uri_low = file.uri().to_ascii_lowercase();
    if uri_low.ends_with(".svg") || uri_low.ends_with(".svgz") {
        let bytes = read_gio_file_bounded(file, MAX_ICON_SVG_BYTES)?;
        return rasterize_svg_rgba8(&bytes, dim, dim, None);
    }
    let bytes = read_gio_file_bounded(file, MAX_ICON_RASTER_BYTES)?;
    decode_bytes_with_pixbuf(bytes, dim)
}

pub(super) fn find_icon_file_in_dir(theme_dir: &Path, icon_name: &str) -> Option<PathBuf> {
    if !is_safe_icon_lookup_name(icon_name)
        || !theme_dir.is_absolute()
        || theme_dir
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        || !theme_dir.is_dir()
    {
        return None;
    }
    for ext in ["svg", "png", "xpm"] {
        let direct = theme_dir.join(format!("{icon_name}.{ext}"));
        if resolve_safe_icon_file(&direct).is_some() {
            return Some(direct);
        }
    }
    if let Ok(entries) = std::fs::read_dir(theme_dir) {
        for entry in entries.flatten().take(12) {
            let sub = entry.path();
            if !sub.is_dir() {
                continue;
            }
            for ext in ["svg", "png"] {
                let cand = sub.join(format!("{icon_name}.{ext}"));
                if resolve_safe_icon_file(&cand).is_some() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn tint_symbolic_rgba8(rgba: &mut [u8], tint: Rgb) {
    for px in rgba.as_chunks_mut::<4>().0 {
        if px[3] > 0 {
            px[0] = tint.r;
            px[1] = tint.g;
            px[2] = tint.b;
        }
    }
}

pub(super) fn load_icon_theme_as_rgba8(
    icon_name: &str,
    target_px: u16,
    tint: Option<Rgb>,
) -> Option<(u16, u16, Vec<u8>)> {
    if !is_safe_icon_lookup_name(icon_name) {
        return None;
    }
    // Gate on `is_initialized_main_thread()` so concurrent test threads or background callers
    // never touch GTK `Display`/`IconTheme` off the GTK main thread (which panics).
    if !gtk4::is_initialized_main_thread() {
        return None;
    }
    let dim = clamp_square_icon_dim(target_px);
    let display = gdk4::Display::default()?;
    let theme = gtk4::IconTheme::for_display(&display);
    if !theme.has_icon(icon_name) {
        return None;
    }
    let paintable = theme.lookup_icon(
        icon_name,
        &[],
        i32::from(dim),
        1,
        gtk4::TextDirection::None,
        gtk4::IconLookupFlags::empty(),
    );
    let file = paintable.file()?;
    let (w, h, mut rgba) = load_gio_file_as_centered_rgba8(&file, dim)?;
    if let Some(rgb) = tint {
        tint_symbolic_rgba8(&mut rgba, rgb);
    }
    Some((w, h, rgba))
}

pub(super) fn load_gio_icon_from_theme(
    icon_theme: &gtk4::IconTheme,
    cand: &str,
    dim: u16,
) -> Option<(u16, u16, Vec<u8>)> {
    if !is_safe_icon_lookup_name(cand) || !icon_theme.has_icon(cand) {
        return None;
    }
    let paintable = icon_theme.lookup_icon(
        cand,
        &[],
        i32::from(dim),
        1,
        gtk4::TextDirection::None,
        gtk4::IconLookupFlags::empty(),
    );
    let file = paintable.file()?;
    load_gio_file_as_centered_rgba8(&file, dim)
}
