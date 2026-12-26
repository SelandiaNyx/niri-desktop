//! Irreversible pixel-level privacy redaction kernels (Mosaic Pixelate & 3-Pass Separable Box
//! Blur) applied directly to Cairo `ImageSurface` pixel buffers.
//!
//! - **What this file owns**: Logical-to-physical coordinate mapping plus in-place pixelation and
//!   separable box blur kernels.
//! - **Explicitly does NOT touch**: Vector shapes (`model.rs`) or PangoCairo rendering (`render.rs`).

use cairo::ImageSurface;

use crate::error::CaptureError;
use crate::niri_snap::RectF;

/// Clamp a floating logical rect mapped into physical pixel coordinates to `(x, y, w, h)`.
pub(super) fn map_rect_to_physical(
    rect: RectF,
    logical_w: f64,
    logical_h: f64,
    surf_w: i32,
    surf_h: i32,
) -> Option<(usize, usize, usize, usize, f64)> {
    if surf_w <= 0
        || surf_h <= 0
        || !logical_w.is_finite()
        || !logical_h.is_finite()
        || logical_w <= 0.0
        || logical_h <= 0.0
        || !rect.x.is_finite()
        || !rect.y.is_finite()
        || !rect.width.is_finite()
        || !rect.height.is_finite()
        || !rect.right().is_finite()
        || !rect.bottom().is_finite()
    {
        return None;
    }
    let sx = f64::from(surf_w) / logical_w;
    let sy = f64::from(surf_h) / logical_h;

    let x0 = (rect.x * sx).floor().clamp(0.0, f64::from(surf_w)) as usize;
    let y0 = (rect.y * sy).floor().clamp(0.0, f64::from(surf_h)) as usize;
    let x1 = (rect.right() * sx).ceil().clamp(0.0, f64::from(surf_w)) as usize;
    let y1 = (rect.bottom() * sy).ceil().clamp(0.0, f64::from(surf_h)) as usize;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((x0, y0, x1 - x0, y1 - y0, (sx + sy) * 0.5))
}

/// Apply irreversible mosaic pixelation directly onto an `ARgb32`/`Rgb24` Cairo `ImageSurface`.
pub fn apply_pixelate_region(
    surface: &mut ImageSurface,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    block_size: usize,
) -> Result<(), CaptureError> {
    let surf_w = surface.width().max(0) as usize;
    let surf_h = surface.height().max(0) as usize;
    let stride = surface.stride().max(0) as usize;
    if x >= surf_w || y >= surf_h || width == 0 || height == 0 {
        return Ok(());
    }
    let end_x = x.saturating_add(width).min(surf_w);
    let end_y = y.saturating_add(height).min(surf_h);
    if end_x <= x || end_y <= y {
        return Ok(());
    }
    let blk = block_size.max(2);

    surface.flush();
    {
        let mut data = surface.data()?;
        let mut by = y;
        while by < end_y {
            let tile_y1 = by.saturating_add(blk).min(end_y);
            let mut bx = x;
            while bx < end_x {
                let tile_x1 = bx.saturating_add(blk).min(end_x);
                let mut sum_b: u64 = 0;
                let mut sum_g: u64 = 0;
                let mut sum_r: u64 = 0;
                let mut sum_a: u64 = 0;
                let mut count: u64 = 0;

                for py in by..tile_y1 {
                    let row_off = py * stride;
                    for px in bx..tile_x1 {
                        let idx = row_off + px * 4;
                        sum_b += u64::from(data[idx]);
                        sum_g += u64::from(data[idx + 1]);
                        sum_r += u64::from(data[idx + 2]);
                        sum_a += u64::from(data[idx + 3]);
                        count += 1;
                    }
                }

                if let (Some(b), Some(g), Some(r), Some(a)) = (
                    sum_b.checked_div(count),
                    sum_g.checked_div(count),
                    sum_r.checked_div(count),
                    sum_a.checked_div(count),
                ) {
                    let avg = [b as u8, g as u8, r as u8, a as u8];
                    for py in by..tile_y1 {
                        let row_off = py * stride;
                        for px in bx..tile_x1 {
                            let idx = row_off + px * 4;
                            data[idx..idx + 4].copy_from_slice(&avg);
                        }
                    }
                }
                bx = tile_x1;
            }
            by = tile_y1;
        }
    }
    surface.mark_dirty();
    Ok(())
}

/// Apply irreversible 3-pass separable box blur directly onto an `ARgb32`/`Rgb24` Cairo `ImageSurface`.
pub fn apply_blur_region(
    surface: &mut ImageSurface,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    radius: usize,
) -> Result<(), CaptureError> {
    let surf_w = surface.width().max(0) as usize;
    let surf_h = surface.height().max(0) as usize;
    let stride = surface.stride().max(0) as usize;
    if x >= surf_w || y >= surf_h || width == 0 || height == 0 {
        return Ok(());
    }
    let end_x = x.saturating_add(width).min(surf_w);
    let end_y = y.saturating_add(height).min(surf_h);
    let rw = end_x.saturating_sub(x);
    let rh = end_y.saturating_sub(y);
    if rw == 0 || rh == 0 {
        return Ok(());
    }
    let max_x = rw - 1;
    let max_y = rh - 1;
    let rad = radius.clamp(1, 64);

    surface.flush();
    {
        let mut data = surface.data()?;
        let mut buf = vec![0_u8; rw * rh * 4];
        let mut tmp = vec![0_u8; rw * rh * 4];

        for py in 0..rh {
            let src_start = (y + py) * stride + x * 4;
            let dst_start = py * rw * 4;
            buf[dst_start..dst_start + rw * 4]
                .copy_from_slice(&data[src_start..src_start + rw * 4]);
        }

        // 3 separable horizontal + vertical box passes closely approximate a Gaussian blur.
        let win = (rad * 2 + 1) as u32;
        for _ in 0..3 {
            // Horizontal pass: buf -> tmp
            for row in 0..rh {
                let row_base = row * rw * 4;
                let mut acc = [0_u32; 4];
                for dx in -(rad as isize)..=(rad as isize) {
                    let sx = dx.clamp(0, max_x as isize) as usize;
                    let off = row_base + sx * 4;
                    for c in 0..4 {
                        acc[c] += u32::from(buf[off + c]);
                    }
                }
                for col in 0..rw {
                    let dst = row_base + col * 4;
                    for c in 0..4 {
                        tmp[dst + c] = (acc[c] / win) as u8;
                    }
                    let add_x = col.saturating_add(rad).saturating_add(1).min(max_x);
                    let sub_x = col.saturating_sub(rad);
                    let add_off = row_base + add_x * 4;
                    let sub_off = row_base + sub_x * 4;
                    for c in 0..4 {
                        acc[c] = acc[c] + u32::from(buf[add_off + c]) - u32::from(buf[sub_off + c]);
                    }
                }
            }

            // Vertical pass: tmp -> buf
            for col in 0..rw {
                let mut acc = [0_u32; 4];
                for dy in -(rad as isize)..=(rad as isize) {
                    let sy = dy.clamp(0, max_y as isize) as usize;
                    let off = (sy * rw + col) * 4;
                    for c in 0..4 {
                        acc[c] += u32::from(tmp[off + c]);
                    }
                }
                for row in 0..rh {
                    let dst = (row * rw + col) * 4;
                    for c in 0..4 {
                        buf[dst + c] = (acc[c] / win) as u8;
                    }
                    let add_y = row.saturating_add(rad).saturating_add(1).min(max_y);
                    let sub_y = row.saturating_sub(rad);
                    let add_off = (add_y * rw + col) * 4;
                    let sub_off = (sub_y * rw + col) * 4;
                    for c in 0..4 {
                        acc[c] = acc[c] + u32::from(tmp[add_off + c]) - u32::from(tmp[sub_off + c]);
                    }
                }
            }
        }

        for py in 0..rh {
            let src_start = py * rw * 4;
            let dst_start = (y + py) * stride + x * 4;
            data[dst_start..dst_start + rw * 4]
                .copy_from_slice(&buf[src_start..src_start + rw * 4]);
        }
    }
    surface.mark_dirty();
    Ok(())
}
