//! Wallpaper path resolution, bounded BGRA Pixbuf decoding/blurring, and lock-screen clock
//! formatters for the Domain 1 miniature preview stage.

use std::path::{Component, Path, PathBuf};

use gtk4::gdk_pixbuf::{InterpType, Pixbuf, PixbufLoader, prelude::PixbufLoaderExt};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::fs_safe::read_bytes_bounded_strict;
use niridesk_sys::{WallpaperLibrarySnapshot, WallpaperStateFile};

use crate::runtime::ActiveThemeConfig;

/// Decoded bounded BGRA premultiplied wallpaper thumbnails (`desktop` crisp + `lock` frosted).
#[derive(Clone)]
pub(super) struct DecodedPreviewImages {
    pub(super) desktop_w: i32,
    pub(super) desktop_h: i32,
    pub(super) desktop_bgra: Vec<u8>,
    pub(super) lock_w: i32,
    pub(super) lock_h: i32,
    pub(super) lock_bgra: Vec<u8>,
}

fn is_safe_preview_path(path: &Path) -> bool {
    path.is_absolute() && !path.components().any(|c| matches!(c, Component::ParentDir))
}

fn is_safe_preview_regular_file(path: &Path) -> bool {
    is_safe_preview_path(path)
        && std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

/// Resolve the best static preview image path for the active wallpaper (zero hardcoded paths).
pub(super) fn resolve_preview_wallpaper_path(
    state: &WallpaperStateFile,
    library: &WallpaperLibrarySnapshot,
    primary_output: Option<&str>,
) -> Option<PathBuf> {
    let selected_path: Option<&str> = primary_output
        .and_then(|out| state.outputs.get(out))
        .and_then(|ov| ov.selection.as_ref())
        .map(|sel| sel.path.as_str())
        .filter(|p| !p.trim().is_empty())
        .or_else(|| {
            state
                .selection
                .as_ref()
                .map(|sel| sel.path.as_str())
                .filter(|p| !p.trim().is_empty())
        });

    if let Some(raw) = selected_path {
        let p = Path::new(raw);
        if let Some(item) = library.items.iter().find(|it| {
            it.media_path == p
                || it.project_dir.as_deref() == Some(p)
                || it.canonical_key == raw
        }) && let Some(preview) = item.effective_preview_image()
            && is_safe_preview_regular_file(preview)
        {
            return Some(preview.to_path_buf());
        }
        if is_safe_preview_regular_file(p) && is_static_image_ext(p) {
            return Some(p.to_path_buf());
        }
    }

    library.items.iter().find_map(|it| {
        it.effective_preview_image()
            .filter(|preview| is_safe_preview_regular_file(preview))
            .map(Path::to_path_buf)
    })
}

fn is_static_image_ext(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "avif"
    )
}

/// Hard pre-decode regular-file ceiling (`64 MiB`) guarding `read_bytes_bounded_strict`.
const MAX_WALLPAPER_IMAGE_BYTES: usize = 64 * 1024 * 1024;
const PREVIEW_DESKTOP_MAX_W: i32 = 440;
const PREVIEW_DESKTOP_MAX_H: i32 = 248;
const PREVIEW_LOCK_MAX_W: i32 = 220;
const PREVIEW_LOCK_MAX_H: i32 = 140;

fn fit_dimensions_preserving_aspect(
    src_w: i32,
    src_h: i32,
    max_w: i32,
    max_h: i32,
) -> Option<(i32, i32)> {
    if src_w <= 0 || src_h <= 0 || max_w <= 0 || max_h <= 0 {
        return None;
    }
    let scale = (f64::from(max_w) / f64::from(src_w)).min(f64::from(max_h) / f64::from(src_h));
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let target_w = ((f64::from(src_w) * scale).round() as i32).clamp(1, max_w);
    let target_h = ((f64::from(src_h) * scale).round() as i32).clamp(1, max_h);
    Some((target_w, target_h))
}

fn decode_pixbuf_from_bytes_at_scale(bytes: &[u8], max_w: i32, max_h: i32) -> Option<Pixbuf> {
    let loader = PixbufLoader::new();
    loader.connect_size_prepared(move |ldr, src_w, src_h| {
        if let Some((tw, th)) = fit_dimensions_preserving_aspect(src_w, src_h, max_w, max_h) {
            ldr.set_size(tw, th);
        }
    });
    let write_res = loader.write(bytes);
    let close_res = loader.close();
    write_res.ok()?;
    close_res.ok()?;
    let pb = loader.pixbuf()?;
    if pb.width() <= 0 || pb.height() <= 0 {
        return None;
    }
    if pb.width() > max_w || pb.height() > max_h {
        let (tw, th) = fit_dimensions_preserving_aspect(pb.width(), pb.height(), max_w, max_h)?;
        return pb.scale_simple(tw, th, InterpType::Bilinear);
    }
    Some(pb)
}

/// Decode and downscale a static wallpaper image from a single `O_NOFOLLOW | O_NONBLOCK` bounded
/// read into a crisp desktop buffer (`<= 440×248`) and a softly frosted lock-screen buffer
/// (`<= 220×140`) with zero TOCTOU and zero `unsafe`.
pub(super) fn decode_preview_images(path: &Path) -> Option<DecodedPreviewImages> {
    if !is_safe_preview_path(path) {
        return None;
    }
    let bytes = read_bytes_bounded_strict(path, MAX_WALLPAPER_IMAGE_BYTES, true).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let pb = decode_pixbuf_from_bytes_at_scale(&bytes, PREVIEW_DESKTOP_MAX_W, PREVIEW_DESKTOP_MAX_H)?;
    let (desktop_w, desktop_h, desktop_bgra) = pixbuf_to_premul_bgra(&pb)?;

    let (lock_target_w, lock_target_h) = fit_dimensions_preserving_aspect(
        pb.width(),
        pb.height(),
        PREVIEW_LOCK_MAX_W,
        PREVIEW_LOCK_MAX_H,
    )?;
    let lock_pb = pb.scale_simple(lock_target_w, lock_target_h, InterpType::Bilinear)?;
    let (lock_w, lock_h, mut lock_bgra) = pixbuf_to_premul_bgra(&lock_pb)?;
    box_blur_bgra_in_place(&mut lock_bgra, lock_w as usize, lock_h as usize, 4);
    box_blur_bgra_in_place(&mut lock_bgra, lock_w as usize, lock_h as usize, 3);

    Some(DecodedPreviewImages {
        desktop_w,
        desktop_h,
        desktop_bgra,
        lock_w,
        lock_h,
        lock_bgra,
    })
}

/// Convert packed 8-bpc pixel bytes (1=luma, 2=luma+alpha, 3=RGB, 4=RGBA) into native-endian
/// premultiplied Cairo `ARgb32` bytes without `unsafe` or unchecked geometry arithmetic.
fn pixels_to_premul_bgra(
    raw: &[u8],
    w: i32,
    h: i32,
    channels: i32,
    rowstride: i32,
) -> Option<(i32, i32, Vec<u8>)> {
    if w <= 0 || h <= 0 || !matches!(channels, 1..=4) || rowstride <= 0 {
        return None;
    }
    let uw = usize::try_from(w).ok()?;
    let uh = usize::try_from(h).ok()?;
    let uc = usize::try_from(channels).ok()?;
    let urs = usize::try_from(rowstride).ok()?;
    let row_bytes = uw.checked_mul(uc)?;
    if urs < row_bytes {
        return None;
    }
    let min_len = urs.checked_mul(uh - 1)?.checked_add(row_bytes)?;
    if raw.len() < min_len {
        return None;
    }
    let out_len = uw.checked_mul(uh)?.checked_mul(4)?;
    let mut out = vec![0_u8; out_len];
    for y in 0..uh {
        let src_row = &raw[y * urs..y * urs + row_bytes];
        let dst_row = &mut out[y * uw * 4..(y + 1) * uw * 4];
        for x in 0..uw {
            let s = x * uc;
            let (r, g, b, a) = match uc {
                1 => {
                    let luma = src_row[s];
                    (luma, luma, luma, 255)
                }
                2 => {
                    let luma = src_row[s];
                    (luma, luma, luma, src_row[s + 1])
                }
                3 => (src_row[s], src_row[s + 1], src_row[s + 2], 255),
                4 => (src_row[s], src_row[s + 1], src_row[s + 2], src_row[s + 3]),
                _ => return None,
            };
            let af = u16::from(a);
            let pr = ((u16::from(r) * af + 127) / 255) as u8;
            let pg = ((u16::from(g) * af + 127) / 255) as u8;
            let pb_c = ((u16::from(b) * af + 127) / 255) as u8;
            let px = ((u32::from(a) << 24)
                | (u32::from(pr) << 16)
                | (u32::from(pg) << 8)
                | u32::from(pb_c))
            .to_ne_bytes();
            let d = x * 4;
            dst_row[d..d + 4].copy_from_slice(&px);
        }
    }
    Some((w, h, out))
}

fn pixbuf_to_premul_bgra(pb: &gtk4::gdk_pixbuf::Pixbuf) -> Option<(i32, i32, Vec<u8>)> {
    if pb.bits_per_sample() != 8 {
        return None;
    }
    let bytes = pb.read_pixel_bytes();
    pixels_to_premul_bgra(
        bytes.as_ref(),
        pb.width(),
        pb.height(),
        pb.n_channels(),
        pb.rowstride(),
    )
}

/// Fast separable 2D box blur on a small BGRA thumbnail to simulate `niridesk-lock` frosted glass.
fn box_blur_bgra_in_place(buf: &mut [u8], w: usize, h: usize, radius: usize) {
    if w == 0 || h == 0 || radius == 0 || buf.len() < w * h * 4 {
        return;
    }
    let mut tmp = vec![0_u8; w * h * 4];
    let r = radius as isize;
    // Horizontal pass
    for y in 0..h {
        let row_off = y * w * 4;
        for x in 0..w {
            let x0 = (x as isize - r).max(0) as usize;
            let x1 = (x as isize + r).min(w as isize - 1) as usize;
            let count = (x1 - x0 + 1) as u32;
            let mut sum = [0_u32; 4];
            for sx in x0..=x1 {
                let off = row_off + sx * 4;
                sum[0] += u32::from(buf[off]);
                sum[1] += u32::from(buf[off + 1]);
                sum[2] += u32::from(buf[off + 2]);
                sum[3] += u32::from(buf[off + 3]);
            }
            let doff = row_off + x * 4;
            tmp[doff] = (sum[0] / count) as u8;
            tmp[doff + 1] = (sum[1] / count) as u8;
            tmp[doff + 2] = (sum[2] / count) as u8;
            tmp[doff + 3] = (sum[3] / count) as u8;
        }
    }
    // Vertical pass
    for y in 0..h {
        let y0 = (y as isize - r).max(0) as usize;
        let y1 = (y as isize + r).min(h as isize - 1) as usize;
        let count = (y1 - y0 + 1) as u32;
        for x in 0..w {
            let mut sum = [0_u32; 4];
            for sy in y0..=y1 {
                let off = (sy * w + x) * 4;
                sum[0] += u32::from(tmp[off]);
                sum[1] += u32::from(tmp[off + 1]);
                sum[2] += u32::from(tmp[off + 2]);
                sum[3] += u32::from(tmp[off + 3]);
            }
            let doff = (y * w + x) * 4;
            buf[doff] = (sum[0] / count) as u8;
            buf[doff + 1] = (sum[1] / count) as u8;
            buf[doff + 2] = (sum[2] / count) as u8;
            buf[doff + 3] = (sum[3] / count) as u8;
        }
    }
}

/// Format `(HH:MM, localized_date)` for the miniature lock-screen preview clock.
pub(super) fn format_lock_preview_clock(
    sync_system_tz: bool,
    clock_tz: &str,
    loc: UiLocale,
) -> (String, String) {
    let dt = if !sync_system_tz && !clock_tz.trim().is_empty() {
        let tz = gtk4::glib::TimeZone::new(Some(clock_tz.trim()));
        gtk4::glib::DateTime::now(&tz).ok()
    } else {
        gtk4::glib::DateTime::now_local().ok()
    };

    let Some(dt) = dt else {
        return (
            "12:00".to_string(),
            tr(loc, "实时锁屏预览", "Live Lock Preview").to_string(),
        );
    };

    let (_, month, day) = dt.ymd();
    let dow = dt.day_of_week(); // ISO 1 = Mon .. 7 = Sun
    let time_str = format!("{:02}:{:02}", dt.hour(), dt.minute());
    let date_str = match loc {
        UiLocale::ZhCn => {
            let wd = match dow {
                1 => "周一",
                2 => "周二",
                3 => "周三",
                4 => "周四",
                5 => "周五",
                6 => "周六",
                _ => "周日",
            };
            format!("{month}月{day}日 · {wd}")
        }
        UiLocale::EnUs => {
            let wd = match dow {
                1 => "Mon",
                2 => "Tue",
                3 => "Wed",
                4 => "Thu",
                5 => "Fri",
                6 => "Sat",
                _ => "Sun",
            };
            let mon = match month {
                1 => "Jan",
                2 => "Feb",
                3 => "Mar",
                4 => "Apr",
                5 => "May",
                6 => "Jun",
                7 => "Jul",
                8 => "Aug",
                9 => "Sep",
                10 => "Oct",
                11 => "Nov",
                _ => "Dec",
            };
            format!("{wd}, {mon} {day:02}")
        }
    };
    (time_str, date_str)
}

pub(super) fn format_stage_theme_pill(cfg: &ActiveThemeConfig) -> String {
    let name = cfg.resolved.label(cfg.locale);
    let mode = cfg.mode.label(cfg.locale);
    format!("{name} · {mode}")
}

#[cfg(test)]
mod tests {
    use super::pixels_to_premul_bgra;

    fn argb32(a: u8, r: u8, g: u8, b: u8) -> [u8; 4] {
        ((u32::from(a) << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
            .to_ne_bytes()
    }

    #[test]
    fn expands_grayscale_luma_1ch_with_padded_rowstride() {
        let raw = [0x20, 0x80, 0xFF, 0xAA, 0x10];
        let (w, h, out) = pixels_to_premul_bgra(&raw, 2, 2, 1, 3).expect("1ch luma");
        assert_eq!((w, h), (2, 2));
        let expected: Vec<u8> = [
            argb32(255, 0x20, 0x20, 0x20),
            argb32(255, 0x80, 0x80, 0x80),
            argb32(255, 0xAA, 0xAA, 0xAA),
            argb32(255, 0x10, 0x10, 0x10),
        ]
        .concat();
        assert_eq!(out, expected);
    }

    #[test]
    fn expands_grayscale_luma_alpha_2ch_premultiplied_with_padded_rowstride() {
        let raw = [
            200, 0, 200, 128, 0xEE, 0xFF, // row 0 (stride 6, 2 padding bytes)
            200, 255, 51, 128, // row 1 (exact row_bytes = 4)
        ];
        let (w, h, out) = pixels_to_premul_bgra(&raw, 2, 2, 2, 6).expect("2ch luma+alpha");
        assert_eq!((w, h), (2, 2));
        let p200 = ((200_u16 * 128 + 127) / 255) as u8;
        let p51 = ((51_u16 * 128 + 127) / 255) as u8;
        let expected: Vec<u8> = [
            argb32(0, 0, 0, 0),
            argb32(128, p200, p200, p200),
            argb32(255, 200, 200, 200),
            argb32(128, p51, p51, p51),
        ]
        .concat();
        assert_eq!(out, expected);
    }

    #[test]
    fn converts_rgb_3ch_and_premul_rgba_4ch_and_rejects_invalid_geometry() {
        let (_, _, rgb_out) = pixels_to_premul_bgra(&[10, 20, 30], 1, 1, 3, 3).expect("3ch rgb");
        assert_eq!(rgb_out, argb32(255, 10, 20, 30));

        let (_, _, rgba_out) =
            pixels_to_premul_bgra(&[255, 128, 0, 128], 1, 1, 4, 4).expect("4ch rgba");
        let pr = ((255_u16 * 128 + 127) / 255) as u8;
        let pg = ((128_u16 * 128 + 127) / 255) as u8;
        assert_eq!(rgba_out, argb32(128, pr, pg, 0));

        assert!(pixels_to_premul_bgra(&[0; 4], 1, 1, 0, 4).is_none());
        assert!(pixels_to_premul_bgra(&[0; 8], 1, 1, 5, 8).is_none());
        assert!(pixels_to_premul_bgra(&[0; 4], 0, 1, 1, 1).is_none());
        assert!(pixels_to_premul_bgra(&[0; 4], 1, 0, 1, 1).is_none());
        assert!(pixels_to_premul_bgra(&[0; 4], 2, 1, 2, 3).is_none());
        assert!(pixels_to_premul_bgra(&[0; 3], 2, 2, 1, 3).is_none());
    }
}
