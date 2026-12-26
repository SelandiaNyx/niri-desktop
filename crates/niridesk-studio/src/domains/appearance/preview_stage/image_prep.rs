//! Wallpaper path resolution, bounded BGRA Pixbuf decoding/blurring, and lock-screen clock
//! formatters for the Domain 1 miniature preview stage.

use std::path::{Path, PathBuf};

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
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
        {
            return Some(preview.to_path_buf());
        }
        if p.is_file() && is_static_image_ext(p) {
            return Some(p.to_path_buf());
        }
    }

    library
        .items
        .iter()
        .find_map(|it| it.effective_preview_image().map(Path::to_path_buf))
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

/// Hard pre-decode regular-file ceiling (`64 MiB`) guarding `Pixbuf::from_file_at_scale`.
const MAX_WALLPAPER_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

/// Decode and downscale a static wallpaper image into a crisp desktop buffer (`<= 440×248`) and a
/// softly frosted lock-screen buffer (`<= 240×150`) with zero `unsafe`.
pub(super) fn decode_preview_images(path: &Path) -> Option<DecodedPreviewImages> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_WALLPAPER_IMAGE_BYTES {
        return None;
    }
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(path, 440, 248, true).ok()?;
    let (desktop_w, desktop_h, desktop_bgra) = pixbuf_to_premul_bgra(&pb)?;

    let lock_pb = gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(path, 220, 140, true).ok()?;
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

fn pixbuf_to_premul_bgra(pb: &gtk4::gdk_pixbuf::Pixbuf) -> Option<(i32, i32, Vec<u8>)> {
    let w = pb.width();
    let h = pb.height();
    let channels = pb.n_channels();
    let rowstride = pb.rowstride();
    if w <= 0 || h <= 0 || channels < 3 || rowstride <= 0 {
        return None;
    }
    let bytes = pb.read_pixel_bytes();
    let raw = bytes.as_ref();
    let uw = w as usize;
    let uh = h as usize;
    let uc = channels as usize;
    let urs = rowstride as usize;
    if raw.len() < urs.saturating_mul(uh.saturating_sub(1)).saturating_add(uw * uc) {
        return None;
    }

    let mut out = vec![0_u8; uw * uh * 4];
    for y in 0..uh {
        let src_row = &raw[y * urs..];
        let dst_row = &mut out[y * uw * 4..];
        for x in 0..uw {
            let s = x * uc;
            let r = src_row[s];
            let g = src_row[s + 1];
            let b = src_row[s + 2];
            let a = if uc >= 4 { src_row[s + 3] } else { 255 };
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
