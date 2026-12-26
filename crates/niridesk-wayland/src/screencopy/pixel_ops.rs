//! Pure pixel format conversion, `y_invert` flip, output transform rotation/reflection,
//! physical crop, and fractional-DPI logical-to-physical mapping helpers for screencopy frames.
//!
//! - **Owns**: `validate_shm_layout`, `convert_shm_to_rgba`, `convert_shm_to_bgra`,
//!   `rgba_to_bgra`, `rgba_to_cairo_argb32`, `cairo_argb32_to_rgba`, `apply_output_transform_rgba`,
//!   `crop_rgba`, and `logical_rect_to_physical_crop`.
//! - **Does NOT own**: Wayland objects, `memfd` allocations, or client IPC loops.

use super::types::{
    CaptureRegion, MAX_SCREENCOPY_BYTES, OutputTransform, ScreencopyError, ShmPixelFormat,
};

/// Validate shm buffer dimensions and stride (including Wayland wire `i32` bounds and
/// `MAX_SCREENCOPY_BYTES` ceiling), returning the required byte size.
pub(super) fn validate_shm_buffer_dims(
    width: u32,
    height: u32,
    stride: u32,
) -> Result<(usize, usize, usize, usize), ScreencopyError> {
    if width == 0 || height == 0 {
        return Err(ScreencopyError::InvalidGeometry(
            "buffer width and height must be > 0".into(),
        ));
    }
    if i32::try_from(width).is_err()
        || i32::try_from(height).is_err()
        || i32::try_from(stride).is_err()
    {
        return Err(ScreencopyError::InvalidGeometry(
            "buffer dimensions or stride exceed i32".into(),
        ));
    }
    let w = width as usize;
    let h = height as usize;
    let s = stride as usize;
    let min_stride = w
        .checked_mul(4)
        .ok_or_else(|| ScreencopyError::InvalidGeometry("width overflow".into()))?;
    if s < min_stride {
        return Err(ScreencopyError::InvalidGeometry(format!(
            "stride {s} < width * 4 ({min_stride})"
        )));
    }
    let needed = s
        .checked_mul(h)
        .ok_or_else(|| ScreencopyError::InvalidGeometry("buffer byte size overflow".into()))?;
    if needed > MAX_SCREENCOPY_BYTES {
        return Err(ScreencopyError::InvalidGeometry(format!(
            "buffer size {needed} exceeds limit {MAX_SCREENCOPY_BYTES}"
        )));
    }
    Ok((w, h, s, needed))
}

/// Validate shm buffer dimensions and stride against `raw.len()`.
fn validate_shm_layout(
    raw_len: usize,
    width: u32,
    height: u32,
    stride: u32,
) -> Result<(usize, usize, usize), ScreencopyError> {
    let (w, h, s, needed) = validate_shm_buffer_dims(width, height, stride)?;
    if raw_len < needed {
        return Err(ScreencopyError::InvalidGeometry(format!(
            "buffer too small: got {raw_len} bytes, need {needed}"
        )));
    }
    Ok((w, h, s))
}

/// Convert raw `wl_shm` pixel bytes (`XRGB8888`, `ARGB8888`, `XBGR8888`, or `ABGR8888`) into a
/// tight top-down RGBA8888 buffer (`width * height * 4`), honoring padded `stride` and `y_invert`.
pub fn convert_shm_to_rgba(
    raw: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    format: ShmPixelFormat,
    y_invert: bool,
) -> Result<Vec<u8>, ScreencopyError> {
    let (w, h, s) = validate_shm_layout(raw.len(), width, height, stride)?;
    let out_len = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| ScreencopyError::InvalidGeometry("RGBA allocation overflow".into()))?;
    let mut out = vec![0_u8; out_len];

    for dst_y in 0..h {
        let src_y = if y_invert { h - 1 - dst_y } else { dst_y };
        let src_row = &raw[src_y * s..src_y * s + w * 4];
        let dst_row = &mut out[dst_y * w * 4..(dst_y + 1) * w * 4];

        match format {
            ShmPixelFormat::Xrgb8888 => {
                for (src_px, dst_px) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    *dst_px = [src_px[2], src_px[1], src_px[0], 0xFF];
                }
            }
            ShmPixelFormat::Argb8888 => {
                for (src_px, dst_px) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    *dst_px = [src_px[2], src_px[1], src_px[0], src_px[3]];
                }
            }
            ShmPixelFormat::Xbgr8888 => {
                for (src_px, dst_px) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    *dst_px = [src_px[0], src_px[1], src_px[2], 0xFF];
                }
            }
            ShmPixelFormat::Abgr8888 => {
                dst_row.copy_from_slice(src_row);
            }
        }
    }

    Ok(out)
}

/// Convert raw `wl_shm` pixel bytes directly into tight top-down BGRA8888 (`[B, G, R, A]`),
/// honoring padded `stride` and `y_invert`.
pub fn convert_shm_to_bgra(
    raw: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    format: ShmPixelFormat,
    y_invert: bool,
) -> Result<Vec<u8>, ScreencopyError> {
    let (w, h, s) = validate_shm_layout(raw.len(), width, height, stride)?;
    let out_len = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| ScreencopyError::InvalidGeometry("BGRA allocation overflow".into()))?;
    let mut out = vec![0_u8; out_len];

    for dst_y in 0..h {
        let src_y = if y_invert { h - 1 - dst_y } else { dst_y };
        let src_row = &raw[src_y * s..src_y * s + w * 4];
        let dst_row = &mut out[dst_y * w * 4..(dst_y + 1) * w * 4];

        match format {
            ShmPixelFormat::Xrgb8888 => {
                for (src_px, dst_px) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    *dst_px = [src_px[0], src_px[1], src_px[2], 0xFF];
                }
            }
            ShmPixelFormat::Argb8888 => {
                dst_row.copy_from_slice(src_row);
            }
            ShmPixelFormat::Xbgr8888 => {
                for (src_px, dst_px) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    *dst_px = [src_px[2], src_px[1], src_px[0], 0xFF];
                }
            }
            ShmPixelFormat::Abgr8888 => {
                for (src_px, dst_px) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    *dst_px = [src_px[2], src_px[1], src_px[0], src_px[3]];
                }
            }
        }
    }

    Ok(out)
}

/// Convert tight RGBA8888 bytes to tight straight BGRA8888 bytes.
pub fn rgba_to_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut out = vec![0_u8; rgba.len()];
    for (src, dst) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        *dst = [src[2], src[1], src[0], src[3]];
    }
    out
}

/// Convert tight straight RGBA8888 bytes into Cairo `Format::ARgb32` (native-endian premultiplied `0xAARRGGBB`).
pub fn rgba_to_cairo_argb32(rgba: &[u8]) -> Vec<u8> {
    let mut out = vec![0_u8; rgba.len()];
    for (src, dst) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        let a = src[3];
        let (r, g, b) = if a == 255 {
            (src[0], src[1], src[2])
        } else if a == 0 {
            (0, 0, 0)
        } else {
            let a16 = u16::from(a);
            (
                ((u16::from(src[0]) * a16 + 127) / 255) as u8,
                ((u16::from(src[1]) * a16 + 127) / 255) as u8,
                ((u16::from(src[2]) * a16 + 127) / 255) as u8,
            )
        };
        let pixel = (u32::from(a) << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
        *dst = pixel.to_ne_bytes();
    }
    out
}

/// Convert Cairo `Format::ARgb32` (native-endian premultiplied `0xAARRGGBB`) into straight RGBA8888.
pub fn cairo_argb32_to_rgba(argb32: &[u8]) -> Vec<u8> {
    let mut out = vec![0_u8; argb32.len()];
    for (src, dst) in argb32
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        let pixel = u32::from_ne_bytes(*src);
        let a = ((pixel >> 24) & 0xFF) as u8;
        let r_p = ((pixel >> 16) & 0xFF) as u8;
        let g_p = ((pixel >> 8) & 0xFF) as u8;
        let b_p = (pixel & 0xFF) as u8;
        let (r, g, b) = if a == 255 {
            (r_p, g_p, b_p)
        } else if a == 0 {
            (0, 0, 0)
        } else {
            let a16 = u16::from(a);
            (
                ((u16::from(r_p) * 255 + a16 / 2) / a16).min(255) as u8,
                ((u16::from(g_p) * 255 + a16 / 2) / a16).min(255) as u8,
                ((u16::from(b_p) * 255 + a16 / 2) / a16).min(255) as u8,
            )
        };
        *dst = [r, g, b, a];
    }
    out
}

/// Apply an [`OutputTransform`] (rotation/flip) to an RGBA8888 image buffer, returning
/// `(transformed_rgba, out_width, out_height)`.
pub fn apply_output_transform_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    transform: OutputTransform,
) -> Result<(Vec<u8>, u32, u32), ScreencopyError> {
    let w = width as usize;
    let h = height as usize;
    let expected = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| ScreencopyError::InvalidGeometry("transform size overflow".into()))?;
    if rgba.len() < expected || w == 0 || h == 0 {
        return Err(ScreencopyError::InvalidGeometry(format!(
            "invalid RGBA buffer len {} for {}x{}",
            rgba.len(),
            width,
            height
        )));
    }
    if transform == OutputTransform::Normal {
        return Ok((rgba[..expected].to_vec(), width, height));
    }

    let (out_w, out_h) = if transform.swaps_dimensions() {
        (h, w)
    } else {
        (w, h)
    };
    let mut out = vec![0_u8; expected];

    for sy in 0..h {
        for sx in 0..w {
            let (dx, dy) = match transform {
                OutputTransform::Normal => (sx, sy),
                OutputTransform::Rotated90 => (h - 1 - sy, sx),
                OutputTransform::Rotated180 => (w - 1 - sx, h - 1 - sy),
                OutputTransform::Rotated270 => (sy, w - 1 - sx),
                OutputTransform::Flipped => (w - 1 - sx, sy),
                OutputTransform::Flipped90 => (h - 1 - sy, w - 1 - sx),
                OutputTransform::Flipped180 => (sx, h - 1 - sy),
                OutputTransform::Flipped270 => (sy, sx),
            };
            let src_idx = (sy * w + sx) * 4;
            let dst_idx = (dy * out_w + dx) * 4;
            out[dst_idx..dst_idx + 4].copy_from_slice(&rgba[src_idx..src_idx + 4]);
        }
    }

    Ok((out, out_w as u32, out_h as u32))
}

/// Crop a tight RGBA8888 buffer to physical bounds `(x, y, crop_w, crop_h)`.
pub fn crop_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    crop_w: u32,
    crop_h: u32,
) -> Result<Vec<u8>, ScreencopyError> {
    if crop_w == 0 || crop_h == 0 {
        return Err(ScreencopyError::InvalidGeometry(
            "crop width and height must be > 0".into(),
        ));
    }
    let end_x = x
        .checked_add(crop_w)
        .ok_or_else(|| ScreencopyError::InvalidGeometry("crop_x overflow".into()))?;
    let end_y = y
        .checked_add(crop_h)
        .ok_or_else(|| ScreencopyError::InvalidGeometry("crop_y overflow".into()))?;
    if end_x > width || end_y > height {
        return Err(ScreencopyError::InvalidGeometry(format!(
            "crop ({x},{y} {crop_w}x{crop_h}) exceeds frame {width}x{height}"
        )));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| ScreencopyError::InvalidGeometry("frame size overflow".into()))?;
    if rgba.len() < expected {
        return Err(ScreencopyError::InvalidGeometry(format!(
            "RGBA buffer len {} < expected {expected}",
            rgba.len()
        )));
    }

    let cw = crop_w as usize;
    let ch = crop_h as usize;
    let fw = width as usize;
    let mut out = vec![0_u8; cw * ch * 4];
    for row in 0..ch {
        let src_start = ((y as usize + row) * fw + x as usize) * 4;
        let dst_start = row * cw * 4;
        out[dst_start..dst_start + cw * 4].copy_from_slice(&rgba[src_start..src_start + cw * 4]);
    }
    Ok(out)
}

/// Map a global logical `region` onto physical pixel crop bounds `(px, py, pw, ph)` within a frame
/// covering `frame_logical` with physical dimensions `(frame_w, frame_h)`.
///
/// Handles fractional scales such as `1.25×` (`3072×1728` logical -> `3840×2160` physical) cleanly.
pub fn logical_rect_to_physical_crop(
    region: CaptureRegion,
    frame_logical: CaptureRegion,
    frame_w: u32,
    frame_h: u32,
) -> Option<(u32, u32, u32, u32)> {
    if frame_w == 0 || frame_h == 0 || frame_logical.width == 0 || frame_logical.height == 0 {
        return None;
    }
    let clipped = region.intersect(frame_logical)?;
    let sx = f64::from(frame_w) / f64::from(frame_logical.width);
    let sy = f64::from(frame_h) / f64::from(frame_logical.height);

    let local_x0 = (i64::from(clipped.x) - i64::from(frame_logical.x)) as f64;
    let local_y0 = (i64::from(clipped.y) - i64::from(frame_logical.y)) as f64;
    let local_x1 = local_x0 + f64::from(clipped.width);
    let local_y1 = local_y0 + f64::from(clipped.height);

    let px0_max = frame_w.saturating_sub(1);
    let py0_max = frame_h.saturating_sub(1);
    let x0_scaled = (local_x0 * sx).round();
    let y0_scaled = (local_y0 * sy).round();
    let x1_scaled = (local_x1 * sx).round();
    let y1_scaled = (local_y1 * sy).round();
    if !x0_scaled.is_finite()
        || !y0_scaled.is_finite()
        || !x1_scaled.is_finite()
        || !y1_scaled.is_finite()
    {
        return None;
    }

    let px0 = x0_scaled.clamp(0.0, f64::from(px0_max)) as u32;
    let py0 = y0_scaled.clamp(0.0, f64::from(py0_max)) as u32;
    let px1_min = px0.saturating_add(1).min(frame_w);
    let py1_min = py0.saturating_add(1).min(frame_h);
    let px1 = x1_scaled.clamp(f64::from(px1_min), f64::from(frame_w)) as u32;
    let py1 = y1_scaled.clamp(f64::from(py1_min), f64::from(frame_h)) as u32;

    Some((px0, py0, px1.saturating_sub(px0), py1.saturating_sub(py0)))
}
