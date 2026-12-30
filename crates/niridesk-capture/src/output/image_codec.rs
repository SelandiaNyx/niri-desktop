//! Cairo `ImageSurface` <-> `CapturedFrame` conversion, PNG codec, and bomb-safe image loading.
//!
//! # Responsibilities
//! - Pre-validates PNG `IHDR` dimensions against [`MAX_CAPTURE_IMAGE_PIXELS`] (64 MP) before Cairo
//!   allocates decoded buffers.
//! - Decodes non-PNG images strictly from already-read bounded bytes via `PixbufLoader` with
//!   `size-prepared` interception (zero path-reopen TOCTOU race and zero decompression-bomb OOM).
//! - Safely converts 1-, 2-, 3-, and >=4-channel `8-bit` `Pixbuf` buffers to premultiplied Cairo
//!   `Format::ARgb32` with checked stride/length validation.
//!
//! # Non-Responsibilities
//! - Does NOT spawn external tools or touch the clipboard.

use std::cell::Cell;
use std::io::Cursor;
use std::path::Path;
use std::rc::Rc;

use cairo::{Format, ImageSurface};
use gtk4::gdk_pixbuf::prelude::PixbufLoaderExt;
use niridesk_wayland::CapturedFrame;

use crate::error::CaptureError;

use super::paths_and_io::read_bytes_bounded;

/// Maximum decoded pixel count accepted by PNG and `PixbufLoader` decoders (64 MP).
pub const MAX_CAPTURE_IMAGE_PIXELS: usize = 64 * 1024 * 1024;

const MAX_COMPRESSED_IMAGE_BYTES: usize = 128 * 1024 * 1024;
const PIXBUF_CHUNK_BYTES: usize = 64 * 1024;

/// Reject PNG streams advertising empty or oversized `IHDR` dimensions before Cairo allocates.
fn validate_png_ihdr_dimensions(bytes: &[u8]) -> Result<(), CaptureError> {
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        let within_cap = w > 0
            && h > 0
            && (w as usize)
                .checked_mul(h as usize)
                .is_some_and(|px| px <= MAX_CAPTURE_IMAGE_PIXELS);
        if !within_cap {
            return Err(CaptureError::Image(format!(
                "PNG dimensions {w}x{h} exceed safety limit ({MAX_CAPTURE_IMAGE_PIXELS} pixels)"
            )));
        }
    }
    Ok(())
}

/// Scanner commands also accept document lists or arbitrary image formats.
/// Admit only a PNG header and the same pixel budget as the capture decoder.
/// The selected decoder remains responsible for validating the full stream.
pub(crate) fn validate_scan_png(bytes: &[u8]) -> Result<(), CaptureError> {
    if bytes.len() < 33 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        return Err(CaptureError::Image("scanner requires PNG image data".into()));
    }
    validate_png_ihdr_dimensions(bytes)
}

/// Convert a [`CapturedFrame`] into a Cairo `Format::ARgb32` [`ImageSurface`].
pub fn captured_frame_to_surface(frame: &CapturedFrame) -> Result<ImageSurface, CaptureError> {
    let w = i32::try_from(frame.width)
        .map_err(|_| CaptureError::Image("frame width exceeds i32".into()))?;
    let h = i32::try_from(frame.height)
        .map_err(|_| CaptureError::Image("frame height exceeds i32".into()))?;
    let stride = Format::ARgb32.stride_for_width(frame.width)?;
    let argb32 = frame.to_cairo_argb32();

    let packed = if stride as usize == (frame.width as usize) * 4 {
        argb32
    } else {
        let row_bytes = (frame.width as usize) * 4;
        let mut padded = vec![0_u8; (stride as usize) * (frame.height as usize)];
        for row in 0..frame.height as usize {
            let src = &argb32[row * row_bytes..(row + 1) * row_bytes];
            let dst = &mut padded[row * (stride as usize)..row * (stride as usize) + row_bytes];
            dst.copy_from_slice(src);
        }
        padded
    };

    Ok(ImageSurface::create_for_data(packed, Format::ARgb32, w, h, stride)?)
}

/// Encode a Cairo [`ImageSurface`] into in-memory PNG bytes.
pub fn surface_to_png_bytes(surface: &ImageSurface) -> Result<Vec<u8>, CaptureError> {
    surface.flush();
    let mut bytes = Vec::with_capacity((surface.width().max(1) * surface.height().max(1)) as usize);
    surface.write_to_png(&mut bytes)?;
    Ok(bytes)
}

/// Decode in-memory PNG bytes into a Cairo `ImageSurface` (100% headless).
pub fn png_bytes_to_surface(bytes: &[u8]) -> Result<ImageSurface, CaptureError> {
    validate_png_ihdr_dimensions(bytes)?;
    let mut cursor = Cursor::new(bytes);
    Ok(ImageSurface::create_from_png(&mut cursor)?)
}

/// Load an image file from disk into a Cairo `ImageSurface`.
/// Reads the file once with strict bounds, decodes PNG directly via Cairo (with `IHDR` pre-check),
/// and decodes JPEG/WebP/BMP/GIF/PNM directly from the in-memory bytes via `PixbufLoader` with
/// `size-prepared` interception to prevent decompression-bomb allocations.
pub fn load_image_file_to_surface(path: &Path) -> Result<ImageSurface, CaptureError> {
    let bytes = read_bytes_bounded(path, MAX_COMPRESSED_IMAGE_BYTES, false)?;
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return png_bytes_to_surface(&bytes);
    }

    let loader = gtk4::gdk_pixbuf::PixbufLoader::new();
    let oversized: Rc<Cell<Option<(i32, i32)>>> = Rc::new(Cell::new(None));
    let oversized_cb = Rc::clone(&oversized);
    loader.connect_size_prepared(move |ldr, w, h| {
        let too_large = w <= 0
            || h <= 0
            || (w as usize)
                .checked_mul(h as usize)
                .is_none_or(|px| px > MAX_CAPTURE_IMAGE_PIXELS);
        if too_large {
            oversized_cb.set(Some((w, h)));
            // Shrink requested target to 1x1 so gdk-pixbuf never allocates a giant buffer.
            ldr.set_size(1, 1);
        }
    });

    let mut write_err: Option<CaptureError> = None;
    for chunk in bytes.chunks(PIXBUF_CHUNK_BYTES) {
        if oversized.get().is_some() {
            break;
        }
        if let Err(err) = loader.write(chunk) {
            write_err = Some(CaptureError::Image(format!(
                "failed to decode '{}': {err}",
                path.display()
            )));
            break;
        }
    }

    let close_res = loader.close();
    if let Some((w, h)) = oversized.get() {
        return Err(CaptureError::Image(format!(
            "image dimensions {w}x{h} exceed safety limit ({MAX_CAPTURE_IMAGE_PIXELS} pixels)"
        )));
    }
    if let Some(err) = write_err {
        return Err(err);
    }
    close_res
        .map_err(|e| CaptureError::Image(format!("failed to decode '{}': {e}", path.display())))?;

    let pb = loader.pixbuf().ok_or_else(|| {
        CaptureError::Image(format!(
            "failed to decode '{}': no image frame produced",
            path.display()
        ))
    })?;
    pixbuf_to_argb32_surface(&pb)
}

fn pixbuf_to_argb32_surface(pb: &gtk4::gdk_pixbuf::Pixbuf) -> Result<ImageSurface, CaptureError> {
    let w = pb.width();
    let h = pb.height();
    let n_chan = pb.n_channels();
    let bps = pb.bits_per_sample();
    if w <= 0 || h <= 0 {
        return Err(CaptureError::Image(format!(
            "invalid decoded image dimensions {w}x{h}"
        )));
    }
    if bps != 8 || n_chan < 1 {
        return Err(CaptureError::Image(format!(
            "unsupported decoded pixbuf format (channels={n_chan}, bps={bps})"
        )));
    }
    let w_usize = w as usize;
    let h_usize = h as usize;
    let pixels = w_usize
        .checked_mul(h_usize)
        .ok_or_else(|| CaptureError::Image("decoded image dimensions overflow".into()))?;
    if pixels > MAX_CAPTURE_IMAGE_PIXELS {
        return Err(CaptureError::Image(format!(
            "image dimensions {w}x{h} exceed safety limit ({MAX_CAPTURE_IMAGE_PIXELS} pixels)"
        )));
    }

    let n_chan_usize = n_chan as usize;
    let src_stride = usize::try_from(pb.rowstride())
        .map_err(|_| CaptureError::Image("negative pixbuf rowstride".into()))?;
    let row_bytes = w_usize
        .checked_mul(n_chan_usize)
        .ok_or_else(|| CaptureError::Image("pixbuf row byte width overflow".into()))?;
    if src_stride < row_bytes {
        return Err(CaptureError::Image(
            "pixbuf rowstride smaller than row width".into(),
        ));
    }
    let min_src_len = (h_usize - 1)
        .checked_mul(src_stride)
        .and_then(|off| off.checked_add(row_bytes))
        .ok_or_else(|| CaptureError::Image("pixbuf buffer size overflow".into()))?;

    let pixel_bytes = pb.read_pixel_bytes();
    let src = pixel_bytes.as_ref();
    if src.len() < min_src_len {
        return Err(CaptureError::Image(
            "pixbuf buffer shorter than declared dimensions".into(),
        ));
    }

    let dst_stride = Format::ARgb32.stride_for_width(w as u32)?;
    let dst_len = (dst_stride as usize)
        .checked_mul(h_usize)
        .ok_or_else(|| CaptureError::Image("Cairo surface size overflow".into()))?;
    let mut dst_data = vec![0_u8; dst_len];

    for y in 0..h_usize {
        let srow = &src[y * src_stride..];
        let drow = &mut dst_data[y * (dst_stride as usize)..];
        for x in 0..w_usize {
            let sp = x * n_chan_usize;
            let dp = x * 4;
            let (r, g, b, a) = match n_chan_usize {
                1 => {
                    let v = srow[sp];
                    (v, v, v, 0xFF)
                }
                2 => {
                    let v = srow[sp];
                    (v, v, v, srow[sp + 1])
                }
                3 => (srow[sp], srow[sp + 1], srow[sp + 2], 0xFF),
                _ => (srow[sp], srow[sp + 1], srow[sp + 2], srow[sp + 3]),
            };
            let (rp, gp, bp) = if a == 255 {
                (r, g, b)
            } else {
                let a16 = u16::from(a);
                (
                    ((u16::from(r) * a16 + 127) / 255) as u8,
                    ((u16::from(g) * a16 + 127) / 255) as u8,
                    ((u16::from(b) * a16 + 127) / 255) as u8,
                )
            };
            let px = (u32::from(a) << 24)
                | (u32::from(rp) << 16)
                | (u32::from(gp) << 8)
                | u32::from(bp);
            drow[dp..dp + 4].copy_from_slice(&px.to_ne_bytes());
        }
    }

    Ok(ImageSurface::create_for_data(
        dst_data,
        Format::ARgb32,
        w,
        h,
        dst_stride,
    )?)
}
