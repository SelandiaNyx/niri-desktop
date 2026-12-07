//! Native Cairo + Pango + GdkPixbuf 4K (`3840x2160` @ `1.25x` fractional-scale aware)
//! Swiss/Editorial lockscreen renderer with cached atmospheric wallpaper backdrop and
//! strict single-language (`UiLocale::ZhCn` / `UiLocale::EnUs`) typography.

use std::f64::consts::{PI, TAU};
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use cairo::{Context, Format, ImageSurface, LinearGradient, Operator, RadialGradient};
use glib::translate::{FromGlibPtrFull, ToGlibPtr};
use gtk4::gdk_pixbuf::{Colorspace, InterpType, Pixbuf};
use pango::{Alignment, AttrFontFeatures, AttrInt, AttrList, FontDescription, Weight};
use selandia_design::{CornerProfile, ResolvedTheme, Rgb, tr};
use selandia_ipc::UiLocale;
use thiserror::Error;

use crate::state_loader::ClockSnapshot;

// Direct FFI to installed `/usr/lib/libpangocairo-1.0.so` (zero extra Rust crates needed).
unsafe extern "C" {
    fn pango_cairo_create_layout(cr: *mut cairo::ffi::cairo_t) -> *mut pango::ffi::PangoLayout;
    fn pango_cairo_update_layout(cr: *mut cairo::ffi::cairo_t, layout: *mut pango::ffi::PangoLayout);
    fn pango_cairo_show_layout(cr: *mut cairo::ffi::cairo_t, layout: *mut pango::ffi::PangoLayout);
}

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("Cairo surface/context error: {0}")]
    Cairo(#[from] cairo::Error),

    #[error("Cairo borrow error: {0}")]
    Borrow(#[from] cairo::BorrowError),

    #[error("PNG output I/O error: {0}")]
    PngIo(#[from] cairo::IoError),

    #[error("file I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid output dimensions {width}x{height}")]
    InvalidDimensions { width: i32, height: i32 },
}

/// Interactive state of the lower-third tactile password ring.
#[derive(Debug, Clone, PartialEq)]
pub enum AuthVisualState {
    /// Waiting for input (`breath_phase` in `0.0..1.0` modulates subtle ring luminescence).
    Idle { breath_phase: f64 },
    /// User has typed `char_count` masked Unicode characters.
    Typing { char_count: usize },
    /// Async PAM check in flight (`spinner_phase` in `0.0..1.0` rotates emerald arc).
    Verifying {
        char_count: usize,
        spinner_phase: f64,
    },
    /// PAM rejected the password (`shake_offset_px` applies damped horizontal shake).
    Error {
        failed_attempts: u32,
        shake_offset_px: f64,
    },
}

/// Complete immutable snapshot of parameters needed to paint a lockscreen frame.
#[derive(Debug, Clone)]
pub struct LockFrameParams<'a> {
    pub theme: &'a ResolvedTheme,
    pub username: &'a str,
    pub clock: &'a ClockSnapshot,
    pub auth_state: AuthVisualState,
    pub caps_lock_active: bool,
    pub scale_factor: f64,
    pub locale: UiLocale,
}

fn status_badge_label(locale: UiLocale, auth_state: &AuthVisualState) -> &'static str {
    match auth_state {
        AuthVisualState::Verifying { .. } => tr(locale, "正在核验身份", "Verifying Credentials"),
        AuthVisualState::Error { .. } => tr(locale, "凭据验证未通过", "Authentication Failed"),
        AuthVisualState::Typing { .. } => tr(locale, "按 Enter 解锁", "Press Enter to Unlock"),
        AuthVisualState::Idle { .. } => tr(locale, "已安全锁定", "Session Locked"),
    }
}

fn capslock_badge_label(locale: UiLocale) -> &'static str {
    tr(locale, "⇪  大写锁定已开启", "⇪  Caps Lock On")
}

fn capsule_idle_placeholder(locale: UiLocale) -> &'static str {
    tr(locale, "输入密码解锁", "Enter password to unlock")
}

fn capsule_verifying_label(locale: UiLocale) -> &'static str {
    tr(locale, "正在验证身份…", "Verifying identity…")
}

fn capsule_error_label(locale: UiLocale) -> &'static str {
    tr(locale, "密码错误，请重新输入", "Incorrect password, try again")
}

fn error_feedback_message(locale: UiLocale, failed_attempts: u32) -> String {
    let attempts = failed_attempts.max(1);
    match locale {
        UiLocale::ZhCn => format!("密码验证未通过，请重试（第 {attempts} 次）"),
        UiLocale::EnUs => format!("Authentication failed, please try again (attempt {attempts})"),
    }
}

fn footer_hint_label(locale: UiLocale, username: &str) -> String {
    match locale {
        UiLocale::ZhCn => format!("@{username}   ·   Esc 清空   ·   Enter 解锁"),
        UiLocale::EnUs => format!("@{username}   ·   Esc Clear   ·   Enter Unlock"),
    }
}

fn top_right_theme_caption(locale: UiLocale, theme: &ResolvedTheme) -> String {
    format!("{}  ·  {}", theme.label(locale), theme.mode.label(locale))
}

/// Enumerate every user-visible UI string rendered by `selandia-lock` for automated
/// single-language & zero-meta-copy verification.
pub fn collect_lockscreen_copy(
    locale: UiLocale,
    theme: &ResolvedTheme,
    clock: &ClockSnapshot,
    username: &str,
    failed_attempts: u32,
) -> Vec<String> {
    vec![
        "Selandia Nyx".to_string(),
        top_right_theme_caption(locale, theme),
        clock.date_subtitle.clone(),
        status_badge_label(locale, &AuthVisualState::Idle { breath_phase: 0.0 }).to_string(),
        status_badge_label(locale, &AuthVisualState::Typing { char_count: 4 }).to_string(),
        status_badge_label(
            locale,
            &AuthVisualState::Verifying {
                char_count: 4,
                spinner_phase: 0.2,
            },
        )
        .to_string(),
        status_badge_label(
            locale,
            &AuthVisualState::Error {
                failed_attempts,
                shake_offset_px: 0.0,
            },
        )
        .to_string(),
        capslock_badge_label(locale).to_string(),
        capsule_idle_placeholder(locale).to_string(),
        capsule_verifying_label(locale).to_string(),
        capsule_error_label(locale).to_string(),
        error_feedback_message(locale, failed_attempts),
        footer_hint_label(locale, username),
    ]
}

/// Pre-rendered full-bleed dimmed, softly diffused, and vignetted backdrop surface cached per
/// physical output resolution so interactive keypresses render in `<2ms` even at `3840x2160`!
pub struct BackdropCache {
    phys_width: i32,
    phys_height: i32,
    surface: ImageSurface,
}

impl BackdropCache {
    pub const fn dimensions(&self) -> (i32, i32) {
        (self.phys_width, self.phys_height)
    }

    /// Build or rebuild the cached physical-pixel backdrop for `(phys_width, phys_height)`.
    pub fn build(
        phys_width: i32,
        phys_height: i32,
        scale_factor: f64,
        theme: &ResolvedTheme,
        wallpaper_path: Option<&Path>,
    ) -> Result<Self, RenderError> {
        if phys_width <= 0 || phys_height <= 0 {
            return Err(RenderError::InvalidDimensions {
                width: phys_width,
                height: phys_height,
            });
        }

        let surface = ImageSurface::create(Format::Rgb24, phys_width, phys_height)?;
        let cr = Context::new(&surface)?;
        let w = f64::from(phys_width);
        let h = f64::from(phys_height);
        let r = &theme.roles;
        let dark = theme.mode.is_dark();

        let loaded_wallpaper = wallpaper_path
            .and_then(|p| load_and_soften_wallpaper_surface(p, phys_width, phys_height).ok());

        if let Some(wp_surf) = loaded_wallpaper {
            cr.set_source_surface(&wp_surf, 0.0, 0.0)?;
            cr.paint()?;

            let veil_alpha = if dark { 0.56 } else { 0.64 };
            set_rgb_alpha(&cr, r.surface_sunken, veil_alpha);
            cr.rectangle(0.0, 0.0, w, h);
            cr.fill()?;
        } else {
            let bg_grad = LinearGradient::new(0.0, 0.0, w * 0.85, h);
            let c0 = r.surface_sunken;
            let c1 = r.background.mix(r.accent, if dark { 0.08 } else { 0.05 });
            let c2 = r.surface_low.mix(r.secondary, if dark { 0.06 } else { 0.04 });
            add_stop_rgb(&bg_grad, 0.0, c0, 1.0);
            add_stop_rgb(&bg_grad, 0.52, c1, 1.0);
            add_stop_rgb(&bg_grad, 1.0, c2, 1.0);
            cr.set_source(&bg_grad)?;
            cr.rectangle(0.0, 0.0, w, h);
            cr.fill()?;
        }

        let bloom = RadialGradient::new(w * 0.5, h * 0.24, w * 0.02, w * 0.5, h * 0.24, w * 0.44);
        add_stop_rgb(&bloom, 0.0, r.accent, if dark { 0.11 } else { 0.07 });
        add_stop_rgb(&bloom, 0.55, r.secondary, if dark { 0.03 } else { 0.02 });
        add_stop_rgb(&bloom, 1.0, r.background, 0.0);
        cr.set_source(&bloom)?;
        cr.rectangle(0.0, 0.0, w, h);
        cr.fill()?;

        let vig = RadialGradient::new(w * 0.5, h * 0.48, h * 0.22, w * 0.5, h * 0.50, w * 0.72);
        let edge_pole = if dark {
            Rgb::BLACK.mix(r.surface_sunken, 0.35)
        } else {
            r.surface_sunken.mix(r.ink, 0.12)
        };
        add_stop_rgb(&vig, 0.0, edge_pole, 0.0);
        add_stop_rgb(&vig, 0.65, edge_pole, if dark { 0.34 } else { 0.16 });
        add_stop_rgb(&vig, 1.0, edge_pole, if dark { 0.74 } else { 0.36 });
        cr.set_source(&vig)?;
        cr.rectangle(0.0, 0.0, w, h);
        cr.fill()?;

        let s = scale_factor.clamp(0.75, 4.0);
        draw_architectural_corner_ticks(&cr, w, h, s, theme);

        surface.flush();
        Ok(Self {
            phys_width,
            phys_height,
            surface,
        })
    }
}

fn load_and_soften_wallpaper_surface(
    path: &Path,
    target_w: i32,
    target_h: i32,
) -> Result<ImageSurface, String> {
    let src = Pixbuf::from_file(path).map_err(|e| e.to_string())?;
    let sw = src.width().max(1);
    let sh = src.height().max(1);

    let scale = (f64::from(target_w) / f64::from(sw)).max(f64::from(target_h) / f64::from(sh));
    let crop_w = ((f64::from(target_w) / scale).round() as i32).clamp(1, sw);
    let crop_h = ((f64::from(target_h) / scale).round() as i32).clamp(1, sh);
    let crop_x = ((sw - crop_w) / 2).max(0);
    let crop_y = ((sh - crop_h) / 2).max(0);

    let cropped = src.new_subpixbuf(crop_x, crop_y, crop_w, crop_h);

    let blur_w = (target_w / 4).clamp(160, 1280);
    let blur_h = (target_h / 4).clamp(90, 720);
    let small = cropped
        .scale_simple(blur_w, blur_h, InterpType::Bilinear)
        .ok_or_else(|| "Pixbuf downscale failed".to_string())?;

    let mut rgb_planar = extract_rgb_tight(&small);
    box_blur_rgb_3pass(&mut rgb_planar, blur_w as usize, blur_h as usize, 7);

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

fn extract_rgb_tight(pb: &Pixbuf) -> Vec<u8> {
    let w = pb.width() as usize;
    let h = pb.height() as usize;
    let stride = pb.rowstride() as usize;
    let n_chan = pb.n_channels() as usize;
    let bytes = pb.read_pixel_bytes();
    let src = bytes.as_ref();

    let mut out = vec![0_u8; w * h * 3];
    for y in 0..h {
        let row = &src[y * stride..];
        let dst_row = &mut out[y * w * 3..(y + 1) * w * 3];
        for x in 0..w {
            let p = x * n_chan;
            let d = x * 3;
            dst_row[d] = row[p];
            dst_row[d + 1] = row[p + 1];
            dst_row[d + 2] = row[p + 2];
        }
    }
    out
}

fn box_blur_rgb_3pass(buf: &mut [u8], w: usize, h: usize, radius: usize) {
    if w < 3 || h < 3 || radius == 0 {
        return;
    }
    let r = radius.min(w / 2).min(h / 2);
    if r == 0 {
        return;
    }
    let mut scratch = vec![0_u8; buf.len()];
    let kernel = (2 * r + 1) as u32;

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
                let add_x = (x + r + 1).min(w - 1);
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
                let add_y = (y + r + 1).min(h - 1);
                let pr = (remove_y * w + x) * 3;
                let pa = (add_y * w + x) * 3;
                sum_r = sum_r + u32::from(scratch[pa]) - u32::from(scratch[pr]);
                sum_g = sum_g + u32::from(scratch[pa + 1]) - u32::from(scratch[pr + 1]);
                sum_b = sum_b + u32::from(scratch[pa + 2]) - u32::from(scratch[pr + 2]);
            }
        }
    }
}

fn pixbuf_to_cairo_rgb24(pb: &Pixbuf) -> Result<ImageSurface, String> {
    let w = pb.width();
    let h = pb.height();
    let dst_stride = Format::Rgb24
        .stride_for_width(w as u32)
        .map_err(|e| e.to_string())?;
    let mut dst_data = vec![0_u8; (dst_stride as usize) * (h as usize)];

    let src_stride = pb.rowstride() as usize;
    let n_chan = pb.n_channels() as usize;
    let pixel_bytes = pb.read_pixel_bytes();
    let src = pixel_bytes.as_ref();

    for y in 0..(h as usize) {
        let srow = &src[y * src_stride..];
        let drow = &mut dst_data[y * (dst_stride as usize)..];
        for x in 0..(w as usize) {
            let sp = x * n_chan;
            let dp = x * 4;
            drow[dp] = srow[sp + 2];
            drow[dp + 1] = srow[sp + 1];
            drow[dp + 2] = srow[sp];
            drow[dp + 3] = 0xFF;
        }
    }

    ImageSurface::create_for_data(dst_data, Format::Rgb24, w, h, dst_stride)
        .map_err(|e| e.to_string())
}

fn set_rgb_alpha(cr: &Context, color: Rgb, alpha: f64) {
    cr.set_source_rgba(
        f64::from(color.r) / 255.0,
        f64::from(color.g) / 255.0,
        f64::from(color.b) / 255.0,
        alpha.clamp(0.0, 1.0),
    );
}

fn add_stop_rgb(grad: &cairo::Gradient, offset: f64, color: Rgb, alpha: f64) {
    grad.add_color_stop_rgba(
        offset,
        f64::from(color.r) / 255.0,
        f64::from(color.g) / 255.0,
        f64::from(color.b) / 255.0,
        alpha.clamp(0.0, 1.0),
    );
}

fn rounded_rect(cr: &Context, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    let r = radius.clamp(0.0, (w.min(h)) * 0.5);
    cr.new_sub_path();
    if r <= 0.1 {
        cr.rectangle(x, y, w, h);
        return;
    }
    cr.arc(x + w - r, y + r, r, -0.5 * PI, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, 0.5 * PI);
    cr.arc(x + r, y + h - r, r, 0.5 * PI, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

fn create_pango_layout(cr: &Context) -> pango::Layout {
    // SAFETY: `cr.to_raw_none()` is a valid live `cairo_t*`; `pango_cairo_create_layout` returns
    // a newly allocated `PangoLayout*` with full ownership transferred to caller.
    unsafe { pango::Layout::from_glib_full(pango_cairo_create_layout(cr.to_raw_none())) }
}

fn show_pango_layout(cr: &Context, layout: &pango::Layout) {
    // SAFETY: Both `cr` and `layout` are valid live GLib/Cairo objects.
    unsafe {
        pango_cairo_update_layout(cr.to_raw_none(), layout.to_glib_none().0);
        pango_cairo_show_layout(cr.to_raw_none(), layout.to_glib_none().0);
    }
}

fn pango_weight_from_u16(w: u16) -> Weight {
    match w {
        0..=349 => Weight::Light,
        350..=449 => Weight::Normal,
        450..=549 => Weight::Medium,
        550..=649 => Weight::Semibold,
        _ => Weight::Bold,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_centered_text(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    text: &str,
    families: &str,
    px_size: f64,
    weight: Weight,
    tabular_nums: bool,
    letter_spacing_px: f64,
    color: Rgb,
    alpha: f64,
    shadow_alpha: f64,
) -> (f64, f64) {
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(families);
    desc.set_weight(weight);
    desc.set_absolute_size(px_size * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_alignment(Alignment::Center);
    layout.set_text(text);

    let attrs = AttrList::new();
    if tabular_nums {
        attrs.insert(AttrFontFeatures::new("tnum=1, zero=1"));
    }
    if letter_spacing_px.abs() > 0.05 {
        attrs.insert(AttrInt::new_letter_spacing(
            (letter_spacing_px * f64::from(pango::SCALE)).round() as i32,
        ));
    }
    layout.set_attributes(Some(&attrs));

    let (px_w, px_h) = layout.pixel_size();
    let x = (center_x - f64::from(px_w) * 0.5).round();
    let y = top_y.round();

    if shadow_alpha > 0.001 {
        set_rgb_alpha(cr, Rgb::BLACK, shadow_alpha);
        cr.move_to(x, y + (px_size * 0.045).clamp(1.0, 5.0));
        show_pango_layout(cr, &layout);
    }

    set_rgb_alpha(cr, color, alpha);
    cr.move_to(x, y);
    show_pango_layout(cr, &layout);

    (f64::from(px_w), f64::from(px_h))
}

fn draw_architectural_corner_ticks(
    cr: &Context,
    w: f64,
    h: f64,
    s: f64,
    theme: &ResolvedTheme,
) {
    let r = &theme.roles;
    let margin = (32.0 * s).round();
    let tick = (18.0 * s).round();
    let line_w = (1.0 * s).max(1.0);

    cr.set_line_width(line_w);
    set_rgb_alpha(cr, r.ink_muted, 0.22);

    // Four precision L-shaped corner registration marks (zero engineering protocol text!).
    for &(cx, cy, dx, dy) in &[
        (margin, margin, 1.0, 1.0),
        (w - margin, margin, -1.0, 1.0),
        (margin, h - margin, 1.0, -1.0),
        (w - margin, h - margin, -1.0, -1.0),
    ] {
        cr.move_to(cx, cy + dy * tick);
        cr.line_to(cx, cy);
        cr.line_to(cx + dx * tick, cy);
        let _ = cr.stroke();
    }
}

fn draw_top_corner_captions(
    cr: &Context,
    w: f64,
    s: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    cjk_sans_stack: &str,
) {
    let r = &theme.roles;
    let margin = (32.0 * s).round();
    let header_px = (11.5 * s).round();

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(cjk_sans_stack);
    desc.set_weight(Weight::Semibold);
    desc.set_absolute_size(header_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));

    let attrs = AttrList::new();
    attrs.insert(AttrInt::new_letter_spacing(
        (0.7 * s * f64::from(pango::SCALE)) as i32,
    ));
    layout.set_attributes(Some(&attrs));

    layout.set_text("Selandia Nyx");
    set_rgb_alpha(cr, r.ink_muted, 0.56);
    cr.move_to(margin + (12.0 * s).round(), margin + (8.0 * s).round());
    show_pango_layout(cr, &layout);

    let right_text = top_right_theme_caption(locale, theme);
    layout.set_text(&right_text);
    let (rw, _) = layout.pixel_size();
    cr.move_to(
        w - margin - (12.0 * s).round() - f64::from(rw),
        margin + (8.0 * s).round(),
    );
    show_pango_layout(cr, &layout);
}

/// Paint a complete lockscreen frame onto `cr` using pre-built `backdrop` (`phys_width x phys_height`).
pub fn paint_lockscreen_frame(
    cr: &Context,
    backdrop: &BackdropCache,
    params: &LockFrameParams<'_>,
) -> Result<(), RenderError> {
    let (pw, ph) = backdrop.dimensions();
    let w = f64::from(pw);
    let h = f64::from(ph);
    let s = params.scale_factor.clamp(0.75, 4.0);
    let theme = params.theme;
    let locale = params.locale;
    let r = &theme.roles;
    let dark = theme.mode.is_dark();

    // 1. Blit pre-composited full-bleed wallpaper + vignette backdrop in O(1).
    cr.set_operator(Operator::Source);
    cr.set_source_surface(&backdrop.surface, 0.0, 0.0)?;
    cr.paint()?;
    cr.set_operator(Operator::Over);

    let center_x = (w * 0.5).round();
    let mono_stack = format!("{}, {}", theme.mono_family, theme.cjk_fallback_family);
    let sans_stack = match locale {
        UiLocale::ZhCn => format!("{}, {}", theme.cjk_fallback_family, theme.ui_sans_family),
        UiLocale::EnUs => format!("{}, {}", theme.ui_sans_family, theme.cjk_fallback_family),
    };

    draw_top_corner_captions(cr, w, s, theme, locale, &sans_stack);

    // 2. Upper-Center Swiss Architectural Clock & Single-Language Date Block (`y ≈ 19%..36%`).
    let overline_y = (h * 0.175).round();
    draw_status_overline_badge(
        cr,
        center_x,
        overline_y,
        s,
        theme,
        locale,
        &params.auth_state,
        &sans_stack,
    );

    let clock_px = (116.0 * s).round();
    let clock_y = overline_y + (38.0 * s).round();
    let (_, clock_h) = draw_centered_text(
        cr,
        center_x,
        clock_y,
        &params.clock.hh_mm,
        &mono_stack,
        clock_px,
        pango_weight_from_u16(theme.headline_weight.max(700)),
        true,
        -1.5 * s,
        r.ink,
        1.0,
        if dark { 0.42 } else { 0.14 },
    );

    let date_y = clock_y + clock_h + (8.0 * s).round();
    let (_, date_h) = draw_centered_text(
        cr,
        center_x,
        date_y,
        &params.clock.date_subtitle,
        &sans_stack,
        (18.0 * s).round(),
        Weight::Medium,
        true,
        0.8 * s,
        r.ink_secondary,
        0.94,
        if dark { 0.30 } else { 0.08 },
    );

    // Precision 2px architectural accent rule beneath the date subtitle.
    let rule_w = (56.0 * s).round();
    let rule_h = (2.0 * s).round().max(2.0);
    let rule_y = date_y + date_h + (18.0 * s).round();
    rounded_rect(
        cr,
        center_x - rule_w * 0.5,
        rule_y,
        rule_w,
        rule_h,
        rule_h * 0.5,
    );
    set_rgb_alpha(cr, r.accent, 0.88);
    cr.fill()?;

    // 3. Lower-Third Tactile Password Capsule (`384 x 56` logical = `480 x 70` exact physical @ 1.25x).
    let pill_w = (384.0 * s).round();
    let pill_h = (56.0 * s).round();
    let shake_dx = match params.auth_state {
        AuthVisualState::Error {
            shake_offset_px, ..
        } => (shake_offset_px * s).round(),
        _ => 0.0,
    };
    let pill_x = (center_x - pill_w * 0.5 + shake_dx).round();
    let pill_y = (h * 0.695).round();

    if params.caps_lock_active {
        draw_capslock_amber_badge(
            cr,
            center_x,
            pill_y - (42.0 * s).round(),
            s,
            theme,
            locale,
            &sans_stack,
        )?;
    }

    draw_password_capsule(
        cr,
        pill_x,
        pill_y,
        pill_w,
        pill_h,
        s,
        theme,
        locale,
        &params.auth_state,
        &sans_stack,
        &mono_stack,
    )?;

    if let AuthVisualState::Error {
        failed_attempts, ..
    } = params.auth_state
    {
        let err_msg = error_feedback_message(locale, failed_attempts);
        draw_centered_text(
            cr,
            center_x,
            pill_y + pill_h + (16.0 * s).round(),
            &err_msg,
            &sans_stack,
            (13.0 * s).round(),
            Weight::Semibold,
            true,
            0.2 * s,
            r.error,
            0.96,
            if dark { 0.35 } else { 0.0 },
        );
    }

    // 4. Bottom Session Identity & Keyboard Hint Footer (`y ≈ 88%`).
    let footer_y = (h * 0.875).round();
    let identity_text = footer_hint_label(locale, params.username);
    draw_centered_text(
        cr,
        center_x,
        footer_y,
        &identity_text,
        &sans_stack,
        (12.5 * s).round(),
        Weight::Medium,
        true,
        0.4 * s,
        r.ink_muted,
        0.78,
        0.0,
    );

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_status_overline_badge(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    auth_state: &AuthVisualState,
    sans_stack: &str,
) {
    let r = &theme.roles;
    let dot_color = match auth_state {
        AuthVisualState::Verifying { .. } => r.success,
        AuthVisualState::Error { .. } => r.error,
        AuthVisualState::Typing { .. } | AuthVisualState::Idle { .. } => r.accent,
    };
    let label = status_badge_label(locale, auth_state);

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Semibold);
    desc.set_absolute_size((12.0 * s).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    let attrs = AttrList::new();
    attrs.insert(AttrInt::new_letter_spacing(
        (0.8 * s * f64::from(pango::SCALE)) as i32,
    ));
    layout.set_attributes(Some(&attrs));
    layout.set_text(label);

    let (tw, th) = layout.pixel_size();
    let dot_r = (3.5 * s).round();
    let gap = (8.0 * s).round();
    let pad_x = (14.0 * s).round();
    let pad_y = (5.0 * s).round();
    let content_w = dot_r * 2.0 + gap + f64::from(tw);
    let box_w = content_w + pad_x * 2.0;
    let box_h = f64::from(th) + pad_y * 2.0;
    let bx = (center_x - box_w * 0.5).round();

    let radius = match theme.corner_profile {
        CornerProfile::SoftTactile => box_h * 0.5,
        CornerProfile::ArchitecturalCrisp => (6.0 * s).round(),
        CornerProfile::TechnicalChamfer => (2.0 * s).round(),
    };

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    set_rgb_alpha(cr, r.surface_card, 0.72);
    let _ = cr.fill_preserve();
    cr.set_line_width((1.0 * s).max(1.0));
    set_rgb_alpha(cr, r.hairline_strong, 0.55);
    let _ = cr.stroke();

    let dot_cx = bx + pad_x + dot_r;
    let dot_cy = top_y + box_h * 0.5;
    cr.arc(dot_cx, dot_cy, dot_r, 0.0, TAU);
    set_rgb_alpha(cr, dot_color, 0.95);
    let _ = cr.fill();

    set_rgb_alpha(cr, r.ink_secondary, 0.90);
    cr.move_to(dot_cx + dot_r + gap, top_y + pad_y);
    show_pango_layout(cr, &layout);
}

fn draw_capslock_amber_badge(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    sans_stack: &str,
) -> Result<(), RenderError> {
    let r = &theme.roles;
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Bold);
    desc.set_absolute_size((12.0 * s).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_text(capslock_badge_label(locale));

    let (tw, th) = layout.pixel_size();
    let pad_x = (14.0 * s).round();
    let pad_y = (5.0 * s).round();
    let bw = f64::from(tw) + pad_x * 2.0;
    let bh = f64::from(th) + pad_y * 2.0;
    let bx = (center_x - bw * 0.5).round();

    let radius = match theme.corner_profile {
        CornerProfile::SoftTactile => bh * 0.5,
        CornerProfile::ArchitecturalCrisp => (6.0 * s).round(),
        CornerProfile::TechnicalChamfer => (2.0 * s).round(),
    };

    rounded_rect(cr, bx, top_y, bw, bh, radius);
    set_rgb_alpha(cr, r.warning, 0.18);
    cr.fill_preserve()?;
    cr.set_line_width((1.25 * s).max(1.0));
    set_rgb_alpha(cr, r.warning, 0.88);
    cr.stroke()?;

    set_rgb_alpha(cr, r.warning, 1.0);
    cr.move_to(bx + pad_x, top_y + pad_y);
    show_pango_layout(cr, &layout);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_password_capsule(
    cr: &Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    s: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    auth_state: &AuthVisualState,
    sans_stack: &str,
    mono_stack: &str,
) -> Result<(), RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();

    let radius = match theme.corner_profile {
        CornerProfile::SoftTactile => h * 0.5,
        CornerProfile::ArchitecturalCrisp => (12.0 * s).round(),
        CornerProfile::TechnicalChamfer => (4.0 * s).round(),
    };

    for i in 0..3 {
        let spread = f64::from(i + 1) * 3.5 * s;
        let dy = (6.0 + f64::from(i) * 3.0) * s;
        rounded_rect(
            cr,
            x - spread,
            y - spread * 0.4 + dy,
            w + spread * 2.0,
            h + spread * 1.4,
            radius + spread,
        );
        set_rgb_alpha(cr, Rgb::BLACK, if dark { 0.13 } else { 0.05 });
        cr.fill()?;
    }

    rounded_rect(cr, x, y, w, h, radius);
    set_rgb_alpha(cr, r.surface_card, if dark { 0.88 } else { 0.94 });
    cr.fill()?;

    cr.save()?;
    rounded_rect(cr, x, y, w, h, radius);
    cr.clip();
    cr.set_line_width((1.0 * s).max(1.0));
    set_rgb_alpha(
        cr,
        if dark { Rgb::WHITE } else { r.ink },
        if dark { 0.10 } else { 0.05 },
    );
    cr.move_to(x + radius, y + 0.5 * s);
    cr.line_to(x + w - radius, y + 0.5 * s);
    cr.stroke()?;

    let spine_px = f64::from(theme.geometry.accent_spine_px) * s;
    if spine_px >= 1.0 {
        let spine_color = match auth_state {
            AuthVisualState::Verifying { .. } => r.success,
            AuthVisualState::Error { .. } => r.error,
            _ => r.accent,
        };
        set_rgb_alpha(cr, spine_color, 0.92);
        cr.rectangle(x, y + (10.0 * s), spine_px, h - (20.0 * s));
        cr.fill()?;
    }
    cr.restore()?;

    let (ring_color, ring_alpha, ring_width) = match auth_state {
        AuthVisualState::Idle { breath_phase } => {
            let pulse = 0.5 + 0.5 * (breath_phase * TAU).sin();
            let mixed = r.hairline_strong.mix(r.accent, 0.20 + 0.25 * pulse);
            (mixed, 0.72 + 0.18 * pulse, 1.25 * s)
        }
        AuthVisualState::Typing { .. } => (r.accent, 0.95, 1.8 * s),
        AuthVisualState::Verifying { .. } => (r.success, 0.98, 2.0 * s),
        AuthVisualState::Error { .. } => (r.error, 0.98, 2.0 * s),
    };

    rounded_rect(cr, x, y, w, h, radius);
    cr.set_line_width(ring_width.max(1.0));
    set_rgb_alpha(cr, ring_color, ring_alpha);
    cr.stroke()?;

    let icon_cx = x + (28.0 * s).round();
    let icon_cy = y + h * 0.5;
    match auth_state {
        AuthVisualState::Verifying { spinner_phase, .. } => {
            let spin_r = (8.5 * s).round();
            cr.set_line_width((2.0 * s).max(1.5));
            set_rgb_alpha(cr, r.success, 0.24);
            cr.arc(icon_cx, icon_cy, spin_r, 0.0, TAU);
            cr.stroke()?;

            let a0 = spinner_phase * TAU;
            set_rgb_alpha(cr, r.success, 1.0);
            cr.arc(icon_cx, icon_cy, spin_r, a0, a0 + 1.35 * PI);
            cr.stroke()?;
        }
        AuthVisualState::Error { .. } => {
            draw_vector_padlock(cr, icon_cx, icon_cy, s, r.error, 0.95)?;
        }
        AuthVisualState::Typing { .. } => {
            draw_vector_padlock(cr, icon_cx, icon_cy, s, r.accent, 0.95)?;
        }
        AuthVisualState::Idle { .. } => {
            draw_vector_padlock(cr, icon_cx, icon_cy, s, r.ink_muted, 0.78)?;
        }
    }

    match auth_state {
        AuthVisualState::Idle { .. } => {
            draw_centered_text(
                cr,
                x + w * 0.5 + (6.0 * s),
                y + (h - 19.0 * s) * 0.5,
                capsule_idle_placeholder(locale),
                sans_stack,
                (14.0 * s).round(),
                Weight::Medium,
                false,
                0.2 * s,
                r.ink_muted,
                0.86,
                0.0,
            );
        }
        AuthVisualState::Verifying { .. } => {
            draw_centered_text(
                cr,
                x + w * 0.5 + (8.0 * s),
                y + (h - 19.0 * s) * 0.5,
                capsule_verifying_label(locale),
                sans_stack,
                (14.0 * s).round(),
                Weight::Semibold,
                false,
                0.2 * s,
                r.success,
                0.96,
                0.0,
            );
        }
        AuthVisualState::Error { .. } => {
            draw_centered_text(
                cr,
                x + w * 0.5 + (6.0 * s),
                y + (h - 19.0 * s) * 0.5,
                capsule_error_label(locale),
                sans_stack,
                (14.0 * s).round(),
                Weight::Semibold,
                false,
                0.2 * s,
                r.error,
                0.96,
                0.0,
            );
        }
        AuthVisualState::Typing { char_count } => {
            let visible_dots = (*char_count).clamp(1, 14);
            let dot_r = (4.2 * s).round();
            let step = (16.0 * s).round();
            let total_dots_w = (visible_dots.saturating_sub(1) as f64) * step;
            let start_x = x + w * 0.5 - total_dots_w * 0.5;

            for i in 0..visible_dots {
                let dx = start_x + (i as f64) * step;
                let is_latest = i + 1 == visible_dots;
                let col = if is_latest { r.accent } else { r.ink };
                let rad = if is_latest { dot_r * 1.12 } else { dot_r };
                cr.arc(dx, icon_cy, rad, 0.0, TAU);
                set_rgb_alpha(cr, col, if is_latest { 1.0 } else { 0.90 });
                cr.fill()?;
            }

            if *char_count > 14 {
                let extra = format!("+{}", char_count - 14);
                draw_centered_text(
                    cr,
                    x + w - (54.0 * s),
                    y + (h - 15.0 * s) * 0.5,
                    &extra,
                    mono_stack,
                    (11.5 * s).round(),
                    Weight::Bold,
                    true,
                    0.0,
                    r.ink_secondary,
                    0.85,
                    0.0,
                );
            }

            let kc_w = (26.0 * s).round();
            let kc_h = (24.0 * s).round();
            let kc_x = x + w - kc_w - (16.0 * s).round();
            let kc_y = (icon_cy - kc_h * 0.5).round();
            rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, (5.0 * s).round());
            set_rgb_alpha(cr, r.accent_container, 0.90);
            cr.fill_preserve()?;
            cr.set_line_width((1.0 * s).max(1.0));
            set_rgb_alpha(cr, r.accent, 0.55);
            cr.stroke()?;

            draw_centered_text(
                cr,
                kc_x + kc_w * 0.5,
                kc_y + (3.0 * s),
                "↵",
                mono_stack,
                (13.0 * s).round(),
                Weight::Bold,
                false,
                0.0,
                r.on_accent_container,
                0.95,
                0.0,
            );
        }
    }

    Ok(())
}

fn draw_vector_padlock(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    let bw = (13.0 * s).round();
    let bh = (10.5 * s).round();
    let bx = (cx - bw * 0.5).round();
    let by = (cy - bh * 0.25).round();

    cr.set_line_width((1.65 * s).max(1.2));
    set_rgb_alpha(cr, color, alpha);

    let shackle_r = (4.0 * s).round();
    cr.new_sub_path();
    cr.move_to(cx - shackle_r, by);
    cr.line_to(cx - shackle_r, by - (3.2 * s));
    cr.arc(cx, by - (3.2 * s), shackle_r, PI, TAU);
    cr.line_to(cx + shackle_r, by);
    cr.stroke()?;

    rounded_rect(cr, bx, by, bw, bh, (2.5 * s).round());
    cr.stroke()?;

    cr.arc(cx, by + bh * 0.52, (1.3 * s).max(1.0), 0.0, TAU);
    cr.fill()?;
    Ok(())
}

/// Render a lockscreen frame directly into a pre-allocated Wayland `ARGB8888` byte slice
/// (`stride = phys_width * 4`).
pub fn render_into_shm_buffer(
    shm_slice: &mut [u8],
    backdrop: &BackdropCache,
    params: &LockFrameParams<'_>,
) -> Result<(), RenderError> {
    let (pw, ph) = backdrop.dimensions();
    let stride = Format::ARgb32
        .stride_for_width(pw as u32)
        .map_err(RenderError::Cairo)?;
    let expected = (stride as usize) * (ph as usize);
    if shm_slice.len() < expected {
        return Err(RenderError::InvalidDimensions {
            width: pw,
            height: ph,
        });
    }

    // SAFETY: `shm_slice` has at least `stride * ph` writable bytes and outlives `surf` + `flush()`.
    let raw_surf = unsafe {
        cairo::ffi::cairo_image_surface_create_for_data(
            shm_slice.as_mut_ptr(),
            Format::ARgb32.into(),
            pw,
            ph,
            stride,
        )
    };
    // SAFETY: `cairo_image_surface_create_for_data` always returns a valid surface pointer.
    let surf = unsafe { ImageSurface::from_raw_full(raw_surf) }?;
    {
        let cr = Context::new(&surf)?;
        paint_lockscreen_frame(&cr, backdrop, params)?;
    }
    surf.flush();
    Ok(())
}

/// Render an offscreen PNG preview (`--render-preview <output.png>`) at exact `(phys_width, phys_height)`
/// without touching or locking the host Wayland session.
pub fn render_offscreen_preview_png(
    output_path: &Path,
    phys_width: i32,
    phys_height: i32,
    wallpaper_path: Option<&Path>,
    params: &LockFrameParams<'_>,
) -> Result<(), RenderError> {
    let backdrop = BackdropCache::build(
        phys_width,
        phys_height,
        params.scale_factor,
        params.theme,
        wallpaper_path,
    )?;
    let surface = ImageSurface::create(Format::ARgb32, phys_width, phys_height)?;
    {
        let cr = Context::new(&surface)?;
        paint_lockscreen_frame(&cr, &backdrop, params)?;
    }
    surface.flush();

    if let Some(parent) = output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let file = File::create(output_path)?;
    let mut writer = BufWriter::new(file);
    surface.write_to_png(&mut writer)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use selandia_design::{
        ColorMode, EyeCareMode, all_presets, default_preset, validate_single_language_copy,
    };

    use super::*;

    #[test]
    fn every_lockscreen_string_passes_strict_single_language_copy_validator() {
        for locale in UiLocale::ALL {
            let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, locale);
            for preset in all_presets() {
                for mode in [ColorMode::Dark, ColorMode::Light] {
                    let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
                    let strings = collect_lockscreen_copy(locale, &theme, &clock, "SelandiaNyx", 2);
                    for s in &strings {
                        assert!(!s.contains("EXT-SESSION-LOCK"));
                        assert_eq!(
                            validate_single_language_copy(locale, s),
                            Ok(()),
                            "lockscreen string {s:?} violated {locale:?} single-language rule (preset={})",
                            preset.id
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn renders_crisp_offscreen_frames_across_locales_and_auth_states() {
        let preset = default_preset();
        for locale in UiLocale::ALL {
            let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, locale);
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
                let backdrop = BackdropCache::build(640, 360, 1.25, &theme, None).unwrap();
                let mut shm = vec![0_u8; 640 * 360 * 4];

                for state in [
                    AuthVisualState::Idle { breath_phase: 0.25 },
                    AuthVisualState::Typing { char_count: 8 },
                    AuthVisualState::Verifying {
                        char_count: 8,
                        spinner_phase: 0.4,
                    },
                    AuthVisualState::Error {
                        failed_attempts: 2,
                        shake_offset_px: -10.0,
                    },
                ] {
                    let params = LockFrameParams {
                        theme: &theme,
                        username: "SelandiaNyx",
                        clock: &clock,
                        auth_state: state,
                        caps_lock_active: true,
                        scale_factor: 1.25,
                        locale,
                    };
                    render_into_shm_buffer(&mut shm, &backdrop, &params).unwrap();
                    assert_eq!(shm[3], 0xFF);
                    assert!(
                        shm.as_chunks::<4>()
                            .0
                            .iter()
                            .any(|px| px[0] > 0 || px[1] > 0 || px[2] > 0)
                    );
                }
            }
        }
    }
}
