//! Center-crop scaling, 3-pass separable box blur, and checked Pixbuf-to-Cairo `Rgb24` conversion.
//!
//! - **What this file owns**: `soften_wallpaper_pixbuf_to_surface`, `extract_rgb_tight`,
//!   `box_blur_rgb_3pass`, `pixbuf_rows_to_cairo_bgrx`, and `pixbuf_to_cairo_rgb24`.
//! - **Safety invariants**: Rejects non-positive target dimensions, validates 8-bit depth and
//!   overflow-checked RGB buffer lengths before indexing, and supports 1/2/3/4-channel Pixbufs.

use cairo::{Format, ImageSurface};
use gdk_pixbuf::{Colorspace, InterpType, Pixbuf};

use super::cache::is_valid_pixel_count;

pub fn soften_wallpaper_pixbuf_to_surface(
    src: &Pixbuf,
    target_w: i32,
    target_h: i32,
    blur_enabled: bool,
) -> Result<ImageSurface, String> {
    if !is_valid_pixel_count(target_w, target_h) {
        return Err(format!("Invalid target dimensions: {target_w}x{target_h}"));
    }
    let sw = src.width();
    let sh = src.height();
    if sw <= 0 || sh <= 0 {
        return Err(format!("Invalid source Pixbuf dimensions: {sw}x{sh}"));
    }

    let scale = (f64::from(target_w) / f64::from(sw)).max(f64::from(target_h) / f64::from(sh));
    if !scale.is_finite() || scale <= 0.0 {
        return Err(format!("Invalid crop scale for {sw}x{sh} -> {target_w}x{target_h}"));
    }
    let crop_w = ((f64::from(target_w) / scale).round() as i32).clamp(1, sw);
    let crop_h = ((f64::from(target_h) / scale).round() as i32).clamp(1, sh);
    let crop_x = ((sw - crop_w) / 2).clamp(0, sw - crop_w);
    let crop_y = ((sh - crop_h) / 2).clamp(0, sh - crop_h);

    let cropped = src.new_subpixbuf(crop_x, crop_y, crop_w, crop_h);

    if !blur_enabled {
        let scaled = cropped
            .scale_simple(target_w, target_h, InterpType::Bilinear)
            .ok_or_else(|| "Pixbuf crisp scale failed".to_string())?;
        return pixbuf_to_cairo_rgb24(&scaled);
    }

    let blur_w = (target_w / 4).clamp(160, 1280);
    let blur_h = (target_h / 4).clamp(90, 720);
    let blur_w_u = usize::try_from(blur_w).map_err(|_| "Invalid blur width".to_string())?;
    let blur_h_u = usize::try_from(blur_h).map_err(|_| "Invalid blur height".to_string())?;
    let small = cropped
        .scale_simple(blur_w, blur_h, InterpType::Bilinear)
        .ok_or_else(|| "Pixbuf downscale failed".to_string())?;
    if small.bits_per_sample() != 8 {
        return Err(format!(
            "Unsupported downscaled Pixbuf bits_per_sample: {}",
            small.bits_per_sample()
        ));
    }

    let mut rgb_planar = extract_rgb_tight(&small);
    let expected_len = blur_w_u
        .checked_mul(blur_h_u)
        .and_then(|n| n.checked_mul(3))
        .ok_or_else(|| "Blur buffer size overflow".to_string())?;
    if rgb_planar.len() != expected_len {
        return Err("Extracted RGB buffer length mismatch".to_string());
    }
    box_blur_rgb_3pass(&mut rgb_planar, blur_w_u, blur_h_u, 7);

    let blurred_pb = Pixbuf::from_mut_slice(
        rgb_planar,
        Colorspace::Rgb,
        false,
        8,
        blur_w,
        blur_h,
        blur_w * 3,
    );
    let upscaled = blurred_pb
        .scale_simple(target_w, target_h, InterpType::Bilinear)
        .ok_or_else(|| "Pixbuf upscale failed".to_string())?;

    pixbuf_to_cairo_rgb24(&upscaled)
}

pub fn extract_rgb_tight(pb: &Pixbuf) -> Vec<u8> {
    if pb.bits_per_sample() != 8 {
        return Vec::new();
    }
    let w = pb.width().max(0) as usize;
    let h = pb.height().max(0) as usize;
    let stride = pb.rowstride().max(0) as usize;
    let n_chan = pb.n_channels().max(0) as usize;
    let Some(row_bytes) = w.checked_mul(3) else {
        return Vec::new();
    };
    let Some(total_bytes) = row_bytes.checked_mul(h) else {
        return Vec::new();
    };
    if w == 0 || h == 0 || n_chan == 0 {
        return Vec::new();
    }
    let mut out = vec![0_u8; total_bytes];

    let bytes = pb.read_pixel_bytes();
    let src = bytes.as_ref();
    for (y, dst_row) in out.chunks_exact_mut(row_bytes).enumerate() {
        let Some(row_off) = y.checked_mul(stride) else {
            break;
        };
        let Some(row) = src.get(row_off..) else {
            break;
        };
        if n_chan < 3 {
            for (x, dst_px) in dst_row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                let Some(p) = x.checked_mul(n_chan) else {
                    break;
                };
                let Some(&gray) = row.get(p) else {
                    break;
                };
                *dst_px = [gray, gray, gray];
            }
        } else {
            for (x, dst_px) in dst_row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                let Some(p) = x.checked_mul(n_chan) else {
                    break;
                };
                let Some(end) = p.checked_add(3) else {
                    break;
                };
                let Some(src_px) = row.get(p..end) else {
                    break;
                };
                *dst_px = [src_px[0], src_px[1], src_px[2]];
            }
        }
    }
    out
}

pub fn box_blur_rgb_3pass(buf: &mut [u8], w: usize, h: usize, radius: usize) {
    if w < 3 || h < 3 || radius == 0 {
        return;
    }
    let Some(required) = w.checked_mul(h).and_then(|n| n.checked_mul(3)) else {
        return;
    };
    if buf.len() < required {
        return;
    }
    let r = radius.min(w / 2).min(h / 2);
    if r == 0 {
        return;
    }
    let Some(kernel_usize) = r.checked_mul(2).and_then(|v| v.checked_add(1)) else {
        return;
    };
    // Strict `<` guarantees `(kernel + 1) * 255 <= u32::MAX` during the add-before-subtract step.
    if kernel_usize >= (u32::MAX / 255) as usize {
        return;
    }
    let Ok(kernel) = u32::try_from(kernel_usize) else {
        return;
    };
    let mut scratch = vec![0_u8; required];

    for _ in 0..3 {
        for y in 0..h {
            let row_off = y * w * 3;
            let mut sum_r = 0_u32;
            let mut sum_g = 0_u32;
            let mut sum_b = 0_u32;
            for ix in 0..=(2 * r) {
                let cx = ix.saturating_sub(r).min(w - 1);
                let p = row_off + cx * 3;
                sum_r += u32::from(buf[p]);
                sum_g += u32::from(buf[p + 1]);
                sum_b += u32::from(buf[p + 2]);
            }
            for x in 0..w {
                let d = row_off + x * 3;
                scratch[d] = (sum_r / kernel) as u8;
                scratch[d + 1] = (sum_g / kernel) as u8;
                scratch[d + 2] = (sum_b / kernel) as u8;

                let remove_x = x.saturating_sub(r);
                let add_x = x.saturating_add(r).saturating_add(1).min(w - 1);
                let pr = row_off + remove_x * 3;
                let pa = row_off + add_x * 3;
                sum_r = sum_r + u32::from(buf[pa]) - u32::from(buf[pr]);
                sum_g = sum_g + u32::from(buf[pa + 1]) - u32::from(buf[pr + 1]);
                sum_b = sum_b + u32::from(buf[pa + 2]) - u32::from(buf[pr + 2]);
            }
        }

        for x in 0..w {
            let mut sum_r = 0_u32;
            let mut sum_g = 0_u32;
            let mut sum_b = 0_u32;
            for iy in 0..=(2 * r) {
                let cy = iy.saturating_sub(r).min(h - 1);
                let p = (cy * w + x) * 3;
                sum_r += u32::from(scratch[p]);
                sum_g += u32::from(scratch[p + 1]);
                sum_b += u32::from(scratch[p + 2]);
            }
            for y in 0..h {
                let d = (y * w + x) * 3;
                buf[d] = (sum_r / kernel) as u8;
                buf[d + 1] = (sum_g / kernel) as u8;
                buf[d + 2] = (sum_b / kernel) as u8;

                let remove_y = y.saturating_sub(r);
                let add_y = y.saturating_add(r).saturating_add(1).min(h - 1);
                let pr = (remove_y * w + x) * 3;
                let pa = (add_y * w + x) * 3;
                sum_r = sum_r + u32::from(scratch[pa]) - u32::from(scratch[pr]);
                sum_g = sum_g + u32::from(scratch[pa + 1]) - u32::from(scratch[pr + 1]);
                sum_b = sum_b + u32::from(scratch[pa + 2]) - u32::from(scratch[pr + 2]);
            }
        }
    }
}

pub(crate) fn pixbuf_rows_to_cairo_bgrx(
    src: &[u8],
    w: usize,
    h: usize,
    n_chan: usize,
    src_stride: usize,
    dst_stride: usize,
) -> Result<Vec<u8>, String> {
    if w == 0 || h == 0 || !matches!(n_chan, 1..=4) {
        return Err(format!("Unsupported Pixbuf layout: {w}x{h} ch={n_chan}"));
    }
    let src_row_bytes = w
        .checked_mul(n_chan)
        .ok_or_else(|| "Pixbuf row width overflow".to_string())?;
    let dst_row_bytes = w
        .checked_mul(4)
        .ok_or_else(|| "Cairo row width overflow".to_string())?;
    if src_stride < src_row_bytes || dst_stride < dst_row_bytes {
        return Err("Pixbuf/Cairo rowstride smaller than pixel row".to_string());
    }
    let src_required = src_stride
        .checked_mul(h - 1)
        .and_then(|v| v.checked_add(src_row_bytes))
        .ok_or_else(|| "Pixbuf buffer size overflow".to_string())?;
    if src.len() < src_required {
        return Err("Pixbuf buffer shorter than expected layout".to_string());
    }
    let dst_len = dst_stride
        .checked_mul(h)
        .ok_or_else(|| "Cairo surface size overflow".to_string())?;
    let mut dst_data = vec![0_u8; dst_len];

    for y in 0..h {
        let srow = &src[y * src_stride..y * src_stride + src_row_bytes];
        let drow = &mut dst_data[y * dst_stride..y * dst_stride + dst_row_bytes];
        match n_chan {
            1 => {
                for (x, &luma) in srow.iter().enumerate() {
                    let dp = x * 4;
                    drow[dp..dp + 4].copy_from_slice(&[luma, luma, luma, 0xFF]);
                }
            }
            2 => {
                for (x, chunk) in srow.as_chunks::<2>().0.iter().enumerate() {
                    let luma = chunk[0];
                    let dp = x * 4;
                    drow[dp..dp + 4].copy_from_slice(&[luma, luma, luma, 0xFF]);
                }
            }
            3 => {
                for (x, chunk) in srow.as_chunks::<3>().0.iter().enumerate() {
                    let dp = x * 4;
                    drow[dp..dp + 4].copy_from_slice(&[chunk[2], chunk[1], chunk[0], 0xFF]);
                }
            }
            4 => {
                for (x, chunk) in srow.as_chunks::<4>().0.iter().enumerate() {
                    let dp = x * 4;
                    drow[dp..dp + 4].copy_from_slice(&[chunk[2], chunk[1], chunk[0], 0xFF]);
                }
            }
            _ => return Err(format!("Unsupported Pixbuf channel count: {n_chan}")),
        }
    }
    Ok(dst_data)
}

pub fn pixbuf_to_cairo_rgb24(pb: &Pixbuf) -> Result<ImageSurface, String> {
    if pb.bits_per_sample() != 8 {
        return Err(format!(
            "Unsupported Pixbuf bits_per_sample: {}",
            pb.bits_per_sample()
        ));
    }
    let w = pb.width();
    let h = pb.height();
    let w_u = usize::try_from(w).map_err(|_| "Invalid negative Pixbuf width".to_string())?;
    let h_u = usize::try_from(h).map_err(|_| "Invalid negative Pixbuf height".to_string())?;
    let src_stride =
        usize::try_from(pb.rowstride()).map_err(|_| "Invalid negative rowstride".to_string())?;
    let n_chan =
        usize::try_from(pb.n_channels()).map_err(|_| "Invalid negative channels".to_string())?;
    let dst_stride = Format::Rgb24
        .stride_for_width(u32::try_from(w).map_err(|_| "Invalid width".to_string())?)
        .map_err(|e| e.to_string())?;
    let dst_stride_u =
        usize::try_from(dst_stride).map_err(|_| "Invalid negative Cairo stride".to_string())?;

    let pixel_bytes = pb.read_pixel_bytes();
    let dst_data =
        pixbuf_rows_to_cairo_bgrx(pixel_bytes.as_ref(), w_u, h_u, n_chan, src_stride, dst_stride_u)?;

    ImageSurface::create_for_data(dst_data, Format::Rgb24, w, h, dst_stride)
        .map_err(|e| e.to_string())
}
