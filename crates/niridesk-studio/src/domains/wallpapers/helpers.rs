//! Domain 2 UI builders, fit-mode copy, output rotation resolution, and bounded thumbnail loader.
//!
//! What this file owns:
//! - Reusable switch row & recessed slider cell builders (zero `.expect()` panics, finite slider
//!   bounds clamping, and canonical 17-char Bidi/BOM/ZWSP + control-char label sanitization).
//! - Single-language fit-mode labels/tooltips and wallpaper backend status badges.
//! - Rotation-aware primary output dimension lookup ([`resolve_primary_output_info`]) with finite
//!   positive scale fallback.
//! - Semaphore-bounded async thumbnail decoding with `64 MiB` file pre-check and checked 1/2-channel
//!   grayscale expansion so grayscale wallpapers render cleanly instead of being dropped.
//!
//! What this file does NOT own: shared cross-tab state (`shared.rs`) or sub-tab card assembly.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NiriOutput, WallpaperBackendsInstalled, WallpaperFitMode};

use super::shared::ThumbCache;
use crate::domains::{BadgeKind, build_list_row, set_pointer};
use crate::runtime::StudioRuntime;

const MAX_THUMB_SOURCE_BYTES: u64 = 64 * 1024 * 1024;
const SLIDER_LABEL_MAX_CHARS: usize = 160;

/// Returns `true` for the canonical 17 Unicode Bidi, zero-width, and BOM format characters.
const fn is_bidi_or_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Collapse whitespace before stripping controls/Bidi/BOM/ZWSP formatters, bounded to `max_chars`.
fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_chars = 0usize;
    let mut pending_space = false;
    let mut truncated = false;
    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            if out_chars > 0 {
                pending_space = true;
            }
            continue;
        }
        if is_bidi_or_invisible_format(c) || c.is_control() {
            continue;
        }
        let needed = 1 + usize::from(pending_space);
        if out_chars.saturating_add(needed) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_chars += 1;
            pending_space = false;
        }
        out.push(c);
        out_chars += 1;
    }
    if !truncated {
        return out;
    }
    let keep = max_chars.saturating_sub(1);
    while out_chars > keep && out.pop().is_some() {
        out_chars -= 1;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

/// Ensure slider bounds and initial value are finite with `safe_min <= safe_max` and `safe_step > 0`.
fn sanitize_slider_params(min: f64, max: f64, step: f64, initial: f64) -> (f64, f64, f64, f64) {
    let safe_min = if min.is_finite() { min } else { 0.0 };
    let safe_step = if step.is_finite() && step > 0.0 {
        step
    } else {
        0.01
    };
    let min_span = safe_min + safe_step;
    let floor = if min_span.is_finite() {
        min_span
    } else {
        safe_min
    };
    let safe_max = if max.is_finite() {
        max.max(floor)
    } else {
        floor
    };
    let safe_initial = if initial.is_finite() {
        initial.clamp(safe_min, safe_max)
    } else {
        safe_min
    };
    (safe_min, safe_max, safe_step, safe_initial)
}

enum DecodedThumb {
    Pixels {
        bytes: Vec<u8>,
        width: i32,
        height: i32,
        rowstride: usize,
        has_alpha: bool,
    },
    Encoded(Vec<u8>),
}

/// Expand 1-channel grayscale or 2-channel gray+alpha 8-bit rows into tightly packed RGBA8.
pub(super) fn expand_grayscale_thumb_to_rgba(
    raw: &[u8],
    w: usize,
    h: usize,
    channels: usize,
    rowstride: usize,
) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || !matches!(channels, 1 | 2) {
        return None;
    }
    let row_bytes = w.checked_mul(channels)?;
    if rowstride < row_bytes {
        return None;
    }
    let required = rowstride.checked_mul(h - 1)?.checked_add(row_bytes)?;
    if raw.len() < required {
        return None;
    }
    let cap = w.checked_mul(h)?.checked_mul(4)?;
    let mut out = Vec::with_capacity(cap);
    for y in 0..h {
        let row = &raw[y * rowstride..y * rowstride + row_bytes];
        if channels == 1 {
            for &luma in row {
                out.extend_from_slice(&[luma, luma, luma, 255]);
            }
        } else {
            for chunk in row.as_chunks::<2>().0 {
                let luma = chunk[0];
                out.extend_from_slice(&[luma, luma, luma, chunk[1]]);
            }
        }
    }
    Some(out)
}

pub(super) fn set_flow_children_unfocusable(flow: &gtk4::FlowBox) {
    let mut idx = 0;
    while let Some(child) = flow.child_at_index(idx) {
        child.set_focusable(false);
        idx += 1;
    }
}

/// Build a borderless `.nd-row` switch row for inclusion inside a [`crate::domains::build_list`].
pub(super) fn build_toggle_subcard(
    title: &str,
    subtitle: &str,
    active: bool,
) -> (gtk4::Box, gtk4::Switch) {
    let row = build_list_row(None, title, Some(subtitle), false);
    let sw = gtk4::Switch::builder()
        .active(active)
        .valign(gtk4::Align::Center)
        .build();
    sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        row.title.upcast_ref(),
    ])]);
    sw.set_tooltip_text(Some(subtitle));
    set_pointer(&sw);
    row.trailing.append(&sw);
    let root_box = row.root.downcast::<gtk4::Box>().unwrap_or_else(|w| {
        let wrap = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        wrap.append(&w);
        wrap
    });
    (root_box, sw)
}

/// Build a borderless recessed `.nd-inset` slider cell for 2/3-column slider grids.
pub(super) fn build_fit_slider_card(
    title: &str,
    min: f64,
    max: f64,
    step: f64,
    initial: f64,
    initial_badge: String,
) -> (gtk4::Box, gtk4::Scale, gtk4::Label) {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.add_css_class("nd-inset");
    card.set_hexpand(true);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let safe_title = sanitize_display_text(title, SLIDER_LABEL_MAX_CHARS);
    let safe_badge = sanitize_display_text(&initial_badge, SLIDER_LABEL_MAX_CHARS);
    let lbl = gtk4::Label::new(Some(&safe_title));
    lbl.add_css_class("nd-caption");
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_hexpand(true);
    let val = gtk4::Label::new(Some(&safe_badge));
    val.add_css_class("nd-badge");
    val.add_css_class("nd-tabular");
    top.append(&lbl);
    top.append(&val);

    let (safe_min, safe_max, safe_step, safe_initial) =
        sanitize_slider_params(min, max, step, initial);
    let scale =
        gtk4::Scale::with_range(gtk4::Orientation::Horizontal, safe_min, safe_max, safe_step);
    scale.add_css_class("nd-tactile-slider");
    scale.set_draw_value(false);
    scale.set_value(safe_initial);
    scale.set_hexpand(true);
    scale.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        lbl.upcast_ref(),
    ])]);
    set_pointer(&scale);

    card.append(&top);
    card.append(&scale);
    (card, scale, val)
}

pub(super) fn fit_mode_label(mode: WallpaperFitMode, locale: UiLocale) -> &'static str {
    match (mode, locale) {
        (WallpaperFitMode::Auto, UiLocale::ZhCn) => "智能适配",
        (WallpaperFitMode::Contain, UiLocale::ZhCn) => "完整显示",
        (WallpaperFitMode::Cover, UiLocale::ZhCn) => "等比填充",
        (WallpaperFitMode::Stretch, UiLocale::ZhCn) => "拉伸铺满",
        (WallpaperFitMode::Center, UiLocale::ZhCn) => "原始居中",
        (WallpaperFitMode::Auto, UiLocale::EnUs) => "Smart Auto",
        (WallpaperFitMode::Contain, UiLocale::EnUs) => "Fit Complete",
        (WallpaperFitMode::Cover, UiLocale::EnUs) => "Fill Crop",
        (WallpaperFitMode::Stretch, UiLocale::EnUs) => "Stretch",
        (WallpaperFitMode::Center, UiLocale::EnUs) => "Center",
    }
}

pub(super) fn fit_mode_tooltip(mode: WallpaperFitMode, locale: UiLocale) -> &'static str {
    match (mode, locale) {
        (WallpaperFitMode::Auto, UiLocale::ZhCn) => {
            "比例接近当前屏幕时自动等比铺满；竖屏、方图或超宽比例差异较大时自动完整显示，避免裁切主体。"
        }
        (WallpaperFitMode::Contain, UiLocale::ZhCn) => {
            "始终完整显示整张壁纸，绝不裁切任何画面边缘。"
        }
        (WallpaperFitMode::Cover, UiLocale::ZhCn) => {
            "按比例放大铺满整块屏幕无黑边，可配合水平/垂直位置滑块保留人物或主体焦点。"
        }
        (WallpaperFitMode::Stretch, UiLocale::ZhCn) => {
            "强制拉伸至显示器分辨率，铺满全屏但可能改变画面比例。"
        }
        (WallpaperFitMode::Center, UiLocale::ZhCn) => {
            "保持原始像素比例居中显示，超出屏幕分辨率时自动等比缩小。"
        }
        (WallpaperFitMode::Auto, UiLocale::EnUs) => {
            "Uses proportional Fill when aspect ratio matches the display, and Fit Complete for portrait/square/ultrawide assets to prevent cropping."
        }
        (WallpaperFitMode::Contain, UiLocale::EnUs) => {
            "Always displays 100% of the wallpaper with zero edge cropping."
        }
        (WallpaperFitMode::Cover, UiLocale::EnUs) => {
            "Fills the entire display edge-to-edge; combine with alignment sliders to keep faces centered."
        }
        (WallpaperFitMode::Stretch, UiLocale::EnUs) => {
            "Stretches wallpaper to exact display bounds without preserving aspect ratio."
        }
        (WallpaperFitMode::Center, UiLocale::EnUs) => {
            "Centers at native pixel size and proportionally downscales oversized media."
        }
    }
}

pub(super) fn resolve_primary_output_info<'a>(
    outputs: &'a [NiriOutput],
    preferred_name: Option<&str>,
) -> Option<(&'a str, u32, u32, f64)> {
    let out = crate::runtime::primary_niri_output(outputs, preferred_name)?;
    let scale = out.logical.as_ref().map_or(1.0, |l| {
        if l.scale.is_finite() && l.scale > 0.0 {
            l.scale
        } else {
            1.0
        }
    });
    let rotated = out.logical.as_ref().is_some_and(|l| {
        let t = l.transform.to_ascii_lowercase();
        t.contains("90") || t.contains("270")
    });
    if let Some(idx) = out.current_mode
        && let Some(m) = out.modes.get(idx)
        && m.width > 0
        && m.height > 0
    {
        let (w, h) = (u32::from(m.width), u32::from(m.height));
        return Some((
            out.name.as_str(),
            if rotated { h } else { w },
            if rotated { w } else { h },
            scale,
        ));
    }
    let log = out.logical.as_ref()?;
    if log.width > 0 && log.height > 0 {
        Some((out.name.as_str(), log.width, log.height, scale))
    } else {
        None
    }
}

pub(super) fn load_thumbnail_async(
    runtime: &StudioRuntime,
    pic: &gtk4::Picture,
    path: PathBuf,
    max_w: i32,
    max_h: i32,
    seq_guard: Option<(Rc<Cell<u64>>, u64)>,
    thumb_cache: Option<&Rc<RefCell<ThumbCache>>>,
) {
    let cache_key = (path.clone(), max_w, max_h);
    if let Some(cache_rc) = thumb_cache
        && let Some(cached_tex) = cache_rc.borrow_mut().get(&cache_key)
    {
        pic.set_paintable(Some(&cached_tex));
        return;
    }

    // Bound concurrent thumbnail decodes so loading 72+ tiles never floods Tokio's blocking pool.
    static THUMB_DECODE_SEM: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    let sem = std::sync::Arc::clone(
        THUMB_DECODE_SEM.get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(4))),
    );

    let pic_weak = pic.downgrade();
    let cache_weak = thumb_cache.map(Rc::downgrade);
    runtime.spawn_on_main(
        async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return None;
            };
            tokio::task::spawn_blocking(move || {
                let meta = std::fs::metadata(&path).ok()?;
                if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_THUMB_SOURCE_BYTES {
                    return None;
                }
                if let Ok(pb) =
                    gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(&path, max_w, max_h, true)
                {
                    let w = pb.width();
                    let h = pb.height();
                    let rowstride = usize::try_from(pb.rowstride()).ok();
                    let n_chan = pb.n_channels();
                    if w > 0 && h > 0 && pb.bits_per_sample() == 8
                        && let Some(stride) = rowstride
                    {
                        if n_chan == 3 || n_chan == 4 {
                            let bytes = pb.read_pixel_bytes().to_vec();
                            return Some(DecodedThumb::Pixels {
                                bytes,
                                width: w,
                                height: h,
                                rowstride: stride,
                                has_alpha: pb.has_alpha() && n_chan == 4,
                            });
                        } else if (n_chan == 1 || n_chan == 2)
                            && let (Ok(w_u), Ok(h_u), Ok(ch_u)) =
                                (usize::try_from(w), usize::try_from(h), usize::try_from(n_chan))
                        {
                            let raw = pb.read_pixel_bytes();
                            if let Some(rgba) =
                                expand_grayscale_thumb_to_rgba(raw.as_ref(), w_u, h_u, ch_u, stride)
                            {
                                return Some(DecodedThumb::Pixels {
                                    bytes: rgba,
                                    width: w,
                                    height: h,
                                    rowstride: w_u * 4,
                                    has_alpha: true,
                                });
                            }
                        }
                    }
                }
                if let Ok(raw) =
                    niridesk_sys::fs_safe::read_bytes_bounded_strict(&path, 2 * 1024 * 1024, false)
                    && !raw.is_empty()
                {
                    return Some(DecodedThumb::Encoded(raw));
                }
                None
            })
            .await
            .ok()
            .flatten()
        },
        move |thumb_opt| {
            if let Some((ref seq_ref, expected)) = seq_guard
                && seq_ref.get() != expected
            {
                return;
            }
            let Some(pic_strong) = pic_weak.upgrade() else {
                return;
            };
            let Some(thumb) = thumb_opt else {
                return;
            };
            let tex_opt: Option<gdk4::Texture> = match thumb {
                DecodedThumb::Pixels {
                    bytes,
                    width,
                    height,
                    rowstride,
                    has_alpha,
                } => {
                    let format = if has_alpha {
                        gdk4::MemoryFormat::R8g8b8a8
                    } else {
                        gdk4::MemoryFormat::R8g8b8
                    };
                    let gbytes = glib::Bytes::from_owned(bytes);
                    Some(
                        gdk4::MemoryTexture::new(width, height, format, &gbytes, rowstride)
                            .upcast::<gdk4::Texture>(),
                    )
                }
                DecodedThumb::Encoded(bytes) => {
                    let gbytes = glib::Bytes::from_owned(bytes);
                    gdk4::Texture::from_bytes(&gbytes).ok()
                }
            };
            if let Some(tex) = tex_opt {
                if let Some(cache_rc) = cache_weak.and_then(|w| w.upgrade()) {
                    cache_rc.borrow_mut().insert(cache_key, tex.clone());
                }
                pic_strong.set_paintable(Some(&tex));
            }
        },
    );
}

pub(super) fn format_wallpaper_backend_badge(
    backends: WallpaperBackendsInstalled,
    locale: UiLocale,
) -> (BadgeKind, &'static str, &'static str) {
    if backends.niridesk_wallpaperd {
        (
            BadgeKind::Ok,
            tr(
                locale,
                "原生壁纸引擎就绪",
                "Native Wallpaper Engine Ready",
            ),
            tr(
                locale,
                "原生 niridesk-wallpaperd GPU 视频引擎已就绪；创意工坊动态场景自动以高清静态预览图展示（零 AUR 后端）。",
                "Native niridesk-wallpaperd GPU video daemon ready; Workshop scene items render via static preview backdrop (zero AUR backend).",
            ),
        )
    } else {
        (
            BadgeKind::Warn,
            tr(locale, "视频引擎：静态预览", "Video Engine: Preview Only"),
            tr(
                locale,
                "未检测到 niridesk-wallpaperd GPU 守护进程，视频与动态场景将自动展示高清静态预览图。",
                "niridesk-wallpaperd GPU daemon not detected; video and scene items use static preview fallback.",
            ),
        )
    }
}

pub(super) fn sync_audio_mute_visual(scale: &gtk4::Scale, lbl: &gtk4::Label, muted: bool) {
    scale.set_opacity(if muted { 0.45 } else { 1.0 });
    if muted {
        lbl.add_css_class("dim");
    } else {
        lbl.remove_css_class("dim");
    }
}
