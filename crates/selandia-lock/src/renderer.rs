//! Native Cairo + Pango + GdkPixbuf 4K (`3840x2160` @ `1.25x` fractional-scale aware)
//! Spatial Glass v2 Swiss/Editorial lockscreen renderer with cached atmospheric wallpaper backdrop
//! and strict single-language (`UiLocale::ZhCn` / `UiLocale::EnUs`) typography.
//!
//! Owns offscreen/SHM lockscreen frame painting, `theme.geometry`-aligned radii, `theme.font_scale`
//! typographic scaling, `theme.elevation` opacity/blur responsiveness, Liquid Glass 1px top
//! specular rims (`0.14` dark / `0.55` light), polarity-aware text halos, and WCAG contrast
//! enforcement (`Rgb::enforce_contrast`) over glass pills. Does NOT own Wayland surface locking
//! (`wayland_locker.rs`), PAM auth (`security.rs`), or state JSON loading (`state_loader.rs`).

use std::f64::consts::{PI, TAU};
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use cairo::{Context, Format, ImageSurface, LinearGradient, Operator, RadialGradient};
use glib::translate::{FromGlibPtrFull, ToGlibPtr};
use gtk4::gdk_pixbuf::{Colorspace, InterpType, Pixbuf};
use pango::{Alignment, AttrFontFeatures, AttrInt, AttrList, FontDescription, Weight};
use selandia_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL, tr};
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
    pub layout_short_name: Option<&'a str>,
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

/// Map a raw `LockAuthError` / PAM status string into a clean, single-language, non-sensitive
/// user-facing message explaining actionable failure causes (lockout, expiry, missing user,
/// worker spawn failure) without ever echoing unexpected raw text that could leak sensitive state.
pub fn sanitize_pam_error_message(locale: UiLocale, raw: &str) -> Option<String> {
    let clean: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(240)
        .collect::<String>()
        .to_ascii_lowercase();
    if clean.trim().is_empty() {
        return None;
    }

    if clean.contains("faillock")
        || clean.contains("account locked")
        || clean.contains("locked out")
        || clean.contains("too many failed")
        || clean.contains("temporarily locked")
    {
        return Some(
            tr(
                locale,
                "账户已被临时锁定，请稍后再试或切换终端检查",
                "Account temporarily locked; wait and retry or check from a TTY",
            )
            .to_string(),
        );
    }
    if clean.contains("expired") || clean.contains("must change") || clean.contains("new_authtok") {
        return Some(
            tr(
                locale,
                "密码或账户已过期，请切换终端更新凭据",
                "Password or account expired; update credentials from a TTY",
            )
            .to_string(),
        );
    }
    if clean.contains("maxtries") || clean.contains("maximum number of tries") {
        return Some(
            tr(
                locale,
                "已达到最大验证次数，请稍后再试",
                "Maximum verification attempts reached; try again later",
            )
            .to_string(),
        );
    }
    if clean.contains("unable to resolve current posix username")
        || clean.contains("missingusername")
    {
        return Some(
            tr(
                locale,
                "无法解析当前系统用户名，无法启动认证",
                "Unable to resolve current Unix username for authentication",
            )
            .to_string(),
        );
    }
    if clean.contains("failed to spawn") || clean.contains("thread") {
        return Some(
            tr(
                locale,
                "无法创建认证线程，请检查系统资源后重试",
                "Could not start authentication worker; check system resources and retry",
            )
            .to_string(),
        );
    }
    if clean.contains("pam service") || clean.contains("module is unknown") {
        return Some(
            tr(
                locale,
                "系统认证服务配置异常，请检查认证模块",
                "Authentication service error; verify system PAM configuration",
            )
            .to_string(),
        );
    }
    None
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

/// Decode a wallpaper image once so multi-monitor lockscreen surfaces share the source `Pixbuf`.
pub fn load_wallpaper_pixbuf(path: &Path) -> Result<Pixbuf, String> {
    Pixbuf::from_file(path).map_err(|e| e.to_string())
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
        let decoded = wallpaper_path.and_then(|p| load_wallpaper_pixbuf(p).ok());
        Self::build_with_pixbuf(phys_width, phys_height, scale_factor, theme, decoded.as_ref())
    }

    /// Build or rebuild the cached physical-pixel backdrop using a pre-decoded shared `Pixbuf`.
    pub fn build_with_pixbuf(
        phys_width: i32,
        phys_height: i32,
        scale_factor: f64,
        theme: &ResolvedTheme,
        source_pixbuf: Option<&Pixbuf>,
    ) -> Result<Self, RenderError> {
        if phys_width <= 0 || phys_height <= 0 {
            return Err(RenderError::InvalidDimensions {
                width: phys_width,
                height: phys_height,
            });
        }

        let mut surface = ImageSurface::create(Format::Rgb24, phys_width, phys_height)?;
        let cr = Context::new(&surface)?;
        let w = f64::from(phys_width);
        let h = f64::from(phys_height);
        let r = &theme.roles;
        let dark = theme.mode.is_dark();

        let loaded_wallpaper = source_pixbuf.and_then(|pb| {
            soften_wallpaper_pixbuf_to_surface(
                pb,
                phys_width,
                phys_height,
                theme.elevation.niri_blur_enabled,
            )
            .ok()
        });

        if let Some(wp_surf) = loaded_wallpaper {
            cr.set_source_surface(&wp_surf, 0.0, 0.0)?;
            cr.paint()?;

            // When wallpaper blur is disabled via `theme.elevation.niri_blur_enabled = false`,
            // deepen the readability veil slightly so typography over crisp photos stays legible.
            let unblurred_lift: f64 = if theme.elevation.niri_blur_enabled {
                0.0
            } else {
                0.10
            };
            let (veil_rgb, veil_alpha) = if dark {
                (r.surface_sunken, (0.56 + unblurred_lift).min(0.76))
            } else {
                (r.surface_card, (0.46 + unblurred_lift).min(0.66))
            };
            set_rgb_alpha(&cr, veil_rgb, veil_alpha);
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
        add_stop_rgb(&vig, 0.65, edge_pole, if dark { 0.34 } else { 0.10 });
        add_stop_rgb(&vig, 1.0, edge_pole, if dark { 0.74 } else { 0.22 });
        cr.set_source(&vig)?;
        cr.rectangle(0.0, 0.0, w, h);
        cr.fill()?;

        let s = scale_factor.clamp(0.75, 4.0);
        draw_architectural_corner_ticks(&cr, w, h, s, theme);

        drop(cr);
        surface.flush();
        let stride = surface.stride() as usize;
        if let Ok(mut data) = surface.data() {
            apply_triangular_dither_rgb24(
                &mut data,
                phys_width as usize,
                phys_height as usize,
                stride,
            );
        }
        Ok(Self {
            phys_width,
            phys_height,
            surface,
        })
    }
}

#[inline]
fn lockscreen_optical_scale(phys_height: f64, scale_factor: f64) -> f64 {
    let s = scale_factor.clamp(0.75, 4.0);
    s * (phys_height / (1080.0 * s)).clamp(1.0, 1.18)
}

#[inline]
fn hero_clock_colon_rise_ratio(theme: &ResolvedTheme) -> f64 {
    let is_mono_display = theme.display_family.eq_ignore_ascii_case(&theme.mono_family)
        || theme.display_family.to_ascii_lowercase().contains("mono");
    if is_mono_display { 0.035 } else { 0.06 }
}

#[inline]
fn hash_dither_seed(x: usize, y: usize, channel: usize) -> u64 {
    let mut z = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ ((channel as u64).wrapping_add(1)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Zero-mean deterministic triangular-PDF dither delta in `[-1.5, +1.5]` 8-bit LSB units
/// (`±1.5 / 255` normalized) to eliminate smooth 8-bit radial/linear gradient banding.
#[inline]
fn triangular_dither_delta(x: usize, y: usize, channel: usize) -> f64 {
    let h = hash_dither_seed(x, y, channel);
    const INV_24: f64 = 1.0 / ((1_u64 << 24) as f64);
    let u1 = ((h & 0x00FF_FFFF) as f64) * INV_24;
    let u2 = (((h >> 24) & 0x00FF_FFFF) as f64) * INV_24;
    ((u1 + u2) - 1.0) * 1.5
}

fn apply_triangular_dither_rgb24(data: &mut [u8], width: usize, height: usize, stride: usize) {
    for y in 0..height {
        let row_start = y * stride;
        let Some(row) = data.get_mut(row_start..row_start + width * 4) else {
            break;
        };
        for (x, px_bytes) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let px = u32::from_ne_bytes([px_bytes[0], px_bytes[1], px_bytes[2], px_bytes[3]]);
            let r = f64::from((px >> 16) & 0xFF);
            let g = f64::from((px >> 8) & 0xFF);
            let b = f64::from(px & 0xFF);
            let nr = (r + triangular_dither_delta(x, y, 0))
                .round()
                .clamp(0.0, 255.0) as u32;
            let ng = (g + triangular_dither_delta(x, y, 1))
                .round()
                .clamp(0.0, 255.0) as u32;
            let nb = (b + triangular_dither_delta(x, y, 2))
                .round()
                .clamp(0.0, 255.0) as u32;
            let out = (px & 0xFF00_0000) | (nr << 16) | (ng << 8) | nb;
            px_bytes.copy_from_slice(&out.to_ne_bytes());
        }
    }
}

fn soften_wallpaper_pixbuf_to_surface(
    src: &Pixbuf,
    target_w: i32,
    target_h: i32,
    blur_enabled: bool,
) -> Result<ImageSurface, String> {
    let sw = src.width().max(1);
    let sh = src.height().max(1);

    let scale = (f64::from(target_w) / f64::from(sw)).max(f64::from(target_h) / f64::from(sh));
    let crop_w = ((f64::from(target_w) / scale).round() as i32).clamp(1, sw);
    let crop_h = ((f64::from(target_h) / scale).round() as i32).clamp(1, sh);
    let crop_x = ((sw - crop_w) / 2).max(0);
    let crop_y = ((sh - crop_h) / 2).max(0);

    let cropped = src.new_subpixbuf(crop_x, crop_y, crop_w, crop_h);

    if !blur_enabled {
        let scaled = cropped
            .scale_simple(target_w, target_h, InterpType::Bilinear)
            .ok_or_else(|| "Pixbuf crisp scale failed".to_string())?;
        return pixbuf_to_cairo_rgb24(&scaled);
    }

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
    let w = pb.width().max(0) as usize;
    let h = pb.height().max(0) as usize;
    let stride = pb.rowstride().max(0) as usize;
    let n_chan = pb.n_channels().max(0) as usize;
    let bytes = pb.read_pixel_bytes();
    let src = bytes.as_ref();

    let mut out = vec![0_u8; w * h * 3];
    if w == 0 || h == 0 || n_chan == 0 {
        return out;
    }
    for y in 0..h {
        let Some(row) = src.get(y * stride..) else {
            break;
        };
        let dst_row = &mut out[y * w * 3..(y + 1) * w * 3];
        if n_chan < 3 {
            for x in 0..w {
                let p = x * n_chan;
                let Some(&gray) = row.get(p) else {
                    break;
                };
                let d = x * 3;
                dst_row[d] = gray;
                dst_row[d + 1] = gray;
                dst_row[d + 2] = gray;
            }
        } else {
            for x in 0..w {
                let p = x * n_chan;
                if p + 2 >= row.len() {
                    break;
                }
                let d = x * 3;
                dst_row[d] = row[p];
                dst_row[d + 1] = row[p + 1];
                dst_row[d + 2] = row[p + 2];
            }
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

/// Smooth normalized `[0.0, 1.0]` pulse factor for PAM verifying halo & ring animation.
pub fn verifying_pulse_factor(phase: f64, reduced_motion: bool) -> f64 {
    if reduced_motion || !phase.is_finite() {
        return 0.5;
    }
    0.5 - 0.5 * (phase.rem_euclid(1.0) * TAU).cos()
}

/// Damped sinusoidal horizontal shake offset (in logical px) after a failed PAM attempt.
pub fn error_shake_offset_px(
    elapsed_secs: f64,
    shake_duration_secs: f64,
    reduced_motion: bool,
) -> f64 {
    if reduced_motion
        || !elapsed_secs.is_finite()
        || elapsed_secs < 0.0
        || shake_duration_secs <= 0.0
        || elapsed_secs >= shake_duration_secs
    {
        return 0.0;
    }
    let u = elapsed_secs / shake_duration_secs;
    16.0 * (-4.2 * u).exp() * (u * 4.0 * PI).sin()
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

#[inline]
fn theme_font_scale(theme: &ResolvedTheme) -> f64 {
    let raw = f64::from(theme.font_scale);
    if raw.is_finite() {
        raw.clamp(0.85, 1.35)
    } else {
        1.0
    }
}

#[inline]
fn hero_font_scale(theme: &ResolvedTheme) -> f64 {
    theme_font_scale(theme).clamp(0.88, 1.18)
}

/// Resolve Spatial Glass v2 translucent surface alpha honoring `theme.elevation` opacity and
/// `niri_blur_enabled` (raising floor slightly when backdrop blur is disabled).
#[inline]
fn glass_surface_alpha(theme: &ResolvedTheme, tier_scale: f64, use_osd: bool) -> f64 {
    let base = if use_osd {
        f64::from(theme.elevation.osd_opacity)
    } else {
        f64::from(theme.elevation.deck_opacity)
    }
    .clamp(0.65, 1.0);
    let blur_lift = if theme.elevation.niri_blur_enabled {
        0.0
    } else {
        0.08
    };
    let polarity_lift = if theme.mode.is_dark() { 0.0 } else { 0.06 };
    (base * tier_scale + blur_lift + polarity_lift).clamp(0.42, 0.97)
}

/// Draw a Liquid Glass v2 1px inset top specular highlight arc inside a rounded surface
/// (`alpha 0.14` in Dark mode / `0.55` in Light mode), matching `selandia-greeter` & Shell glass.
#[allow(clippy::too_many_arguments)]
fn draw_liquid_glass_specular_rim(
    cr: &Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radius: f64,
    s: f64,
    dark: bool,
) -> Result<(), RenderError> {
    cr.save()?;
    rounded_rect(cr, x, y, w, h, radius);
    cr.clip();
    let spec_grad = LinearGradient::new(0.0, y, 0.0, y + h);
    spec_grad.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, if dark { 0.14 } else { 0.55 });
    spec_grad.add_color_stop_rgba(0.36, 1.0, 1.0, 1.0, if dark { 0.02 } else { 0.12 });
    spec_grad.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
    let inset = 0.5 * s;
    rounded_rect(
        cr,
        x + inset,
        y + inset,
        (w - inset * 2.0).max(1.0),
        (h - inset * 2.0).max(1.0),
        (radius - inset).max(0.0),
    );
    cr.set_line_width((1.0 * s).max(1.0));
    cr.set_source(&spec_grad)?;
    cr.stroke()?;
    cr.restore()?;
    Ok(())
}

/// Compute polarity-aware text separation shadow `(color, alpha, dy_px)`.
///
/// Why polarity-aware: casting a dark drop shadow under dark ink in Light mode produces muddy
/// ghosting around numerals and dates. Dark mode casts a grounded black drop shadow, whereas
/// Light mode casts a subtle luminous white halo so dark ink lifts cleanly over bright wallpapers.
#[inline]
fn text_shadow_style(dark: bool, shadow_alpha: f64, px_size: f64) -> Option<(Rgb, f64, f64)> {
    if shadow_alpha <= 0.001 {
        return None;
    }
    if dark {
        Some((
            Rgb::BLACK,
            shadow_alpha.clamp(0.0, 0.70),
            (px_size * 0.045).clamp(1.0, 5.0),
        ))
    } else {
        Some((
            Rgb::WHITE,
            (shadow_alpha * 1.15).clamp(0.12, 0.42),
            (px_size * 0.022).clamp(1.0, 2.5),
        ))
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
    dark: bool,
) -> (f64, f64) {
    draw_centered_text_inner(
        cr,
        center_x,
        top_y,
        None,
        text,
        families,
        px_size,
        weight,
        tabular_nums,
        tabular_nums,
        letter_spacing_px,
        0.0,
        color,
        alpha,
        shadow_alpha,
        dark,
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_vertically_centered_text(
    cr: &Context,
    center_x: f64,
    box_top: f64,
    box_h: f64,
    text: &str,
    families: &str,
    px_size: f64,
    weight: Weight,
    tabular_nums: bool,
    letter_spacing_px: f64,
    color: Rgb,
    alpha: f64,
    shadow_alpha: f64,
    dark: bool,
) -> (f64, f64) {
    draw_centered_text_inner(
        cr,
        center_x,
        box_top,
        Some(box_h),
        text,
        families,
        px_size,
        weight,
        tabular_nums,
        tabular_nums,
        letter_spacing_px,
        0.0,
        color,
        alpha,
        shadow_alpha,
        dark,
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_centered_text_inner(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    box_h_opt: Option<f64>,
    text: &str,
    families: &str,
    px_size: f64,
    weight: Weight,
    tabular_nums: bool,
    slashed_zero: bool,
    letter_spacing_px: f64,
    colon_rise_ratio: f64,
    color: Rgb,
    alpha: f64,
    shadow_alpha: f64,
    dark: bool,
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
        attrs.insert(AttrFontFeatures::new(if slashed_zero {
            "tnum=1, zero=1"
        } else {
            "tnum=1"
        }));
    }
    if letter_spacing_px.abs() > 0.05 {
        attrs.insert(AttrInt::new_letter_spacing(
            (letter_spacing_px * f64::from(pango::SCALE)).round() as i32,
        ));
    }
    if colon_rise_ratio > 0.0 && let Some(colon_idx) = text.find(':') {
        let mut rise =
            AttrInt::new_rise((px_size * colon_rise_ratio * f64::from(pango::SCALE)).round() as i32);
        rise.set_start_index(colon_idx as u32);
        rise.set_end_index((colon_idx + 1) as u32);
        attrs.insert(rise);
    }
    layout.set_attributes(Some(&attrs));

    let (px_w, px_h) = layout.pixel_size();
    let x = (center_x - f64::from(px_w) * 0.5).round();
    let y = match box_h_opt {
        Some(bh) => (top_y + (bh - f64::from(px_h)) * 0.5).round(),
        None => top_y.round(),
    };

    if let Some((shadow_rgb, eff_alpha, dy)) = text_shadow_style(dark, shadow_alpha, px_size) {
        set_rgb_alpha(cr, shadow_rgb, eff_alpha);
        cr.move_to(x, y + dy);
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
    vs: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    cjk_sans_stack: &str,
) {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let margin = (32.0 * s).round();
    let header_px = (12.5 * vs * fs).round();
    let shadow_rgb = if dark { Rgb::BLACK } else { Rgb::WHITE };
    let shadow_alpha = if dark { 0.38 } else { 0.40 };
    let shadow_dy = (1.0 * s).round().max(1.0);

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

    let left_x = margin + (12.0 * s).round();
    let top_y = margin + (8.0 * s).round();
    layout.set_text("Selandia Nyx");
    set_rgb_alpha(cr, shadow_rgb, shadow_alpha);
    cr.move_to(left_x, top_y + shadow_dy);
    show_pango_layout(cr, &layout);
    set_rgb_alpha(cr, r.ink, 0.88);
    cr.move_to(left_x, top_y);
    show_pango_layout(cr, &layout);

    let right_text = top_right_theme_caption(locale, theme);
    layout.set_text(&right_text);
    let (rw, rh) = layout.pixel_size();
    let right_x = w - margin - (12.0 * s).round() - f64::from(rw);
    let right_y = top_y;
    set_rgb_alpha(cr, shadow_rgb, shadow_alpha);
    cr.move_to(right_x, right_y + shadow_dy);
    show_pango_layout(cr, &layout);
    set_rgb_alpha(cr, r.ink, 0.88);
    cr.move_to(right_x, right_y);
    show_pango_layout(cr, &layout);
    let _ = rh;
}

fn draw_layout_short_pill(
    cr: &Context,
    w: f64,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    tag: &str,
) -> Result<(), RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let margin = (32.0 * s).round();
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Semibold);
    desc.set_absolute_size((11.0 * s * fs).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_text(tag);

    let (tw, th) = layout.pixel_size();
    let pad_x = (10.0 * s).round();
    let pad_y = (3.5 * s).round();
    let bw = f64::from(tw) + pad_x * 2.0;
    let bh = f64::from(th) + pad_y * 2.0;
    let bx = (w - margin - (12.0 * s).round() - bw).round();
    let by = (margin + (30.0 * s * fs.clamp(0.95, 1.2)).round()).round();

    let radius = pill_corner_radius(theme, bh, s);
    rounded_rect(cr, bx, by, bw, bh, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.88, false));
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, bx, by, bw, bh, radius, s, dark)?;

    rounded_rect(cr, bx, by, bw, bh, radius);
    cr.set_line_width((f64::from(theme.geometry.border_width_px.max(1)) * s).max(1.0));
    set_rgb_alpha(cr, r.hairline_strong, 0.65);
    cr.stroke()?;

    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_rgb = r.ink_secondary.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    set_rgb_alpha(cr, text_rgb, 0.94);
    cr.move_to(bx + pad_x, by + pad_y);
    show_pango_layout(cr, &layout);
    Ok(())
}

fn draw_contrast_scrim_halo(
    cr: &Context,
    cx: f64,
    cy: f64,
    radius: f64,
    scrim_rgb: Rgb,
    peak_alpha: f64,
) -> Result<(), RenderError> {
    let grad = RadialGradient::new(cx, cy, radius * 0.12, cx, cy, radius);
    add_stop_rgb(&grad, 0.0, scrim_rgb, peak_alpha);
    add_stop_rgb(&grad, 0.58, scrim_rgb, peak_alpha * 0.45);
    add_stop_rgb(&grad, 1.0, scrim_rgb, 0.0);
    cr.set_source(&grad)?;
    cr.rectangle(cx - radius, cy - radius, radius * 2.0, radius * 2.0);
    cr.fill()?;
    Ok(())
}

/// Paint a complete lockscreen frame onto `cr` using pre-built `backdrop` (`phys_width x phys_height`).
pub fn paint_lockscreen_frame(
    cr: &Context,
    backdrop: &BackdropCache,
    params: &LockFrameParams<'_>,
) -> Result<(), RenderError> {
    paint_lockscreen_frame_with_detail(cr, backdrop, params, None)
}

/// Paint a lockscreen frame with an optional sanitized, single-language PAM error detail string
/// (e.g., lockout or expiry guidance) while preserving the existing `LockFrameParams` signature.
pub fn paint_lockscreen_frame_with_detail(
    cr: &Context,
    backdrop: &BackdropCache,
    params: &LockFrameParams<'_>,
    error_detail: Option<&str>,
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
    let display_stack = format!(
        "{}, {}, {}",
        theme.display_family, theme.mono_family, theme.cjk_fallback_family
    );
    let sans_stack = match locale {
        UiLocale::ZhCn => format!("{}, {}", theme.cjk_fallback_family, theme.ui_sans_family),
        UiLocale::EnUs => format!("{}, {}", theme.ui_sans_family, theme.cjk_fallback_family),
    };

    let vs = lockscreen_optical_scale(h, s);
    draw_top_corner_captions(cr, w, s, vs, theme, locale, &sans_stack);
    if let Some(layout_tag) = params.layout_short_name
        && !layout_tag.trim().is_empty()
    {
        draw_layout_short_pill(cr, w, s, theme, &sans_stack, layout_tag.trim())?;
    }

    // Subtle soft readability halos behind the clock/date & password capsule over bright wallpapers.
    let scrim_rgb = if dark {
        r.surface_sunken
    } else {
        r.surface_card
    };
    draw_contrast_scrim_halo(
        cr,
        center_x,
        (h * 0.275).round(),
        (320.0 * s).round(),
        scrim_rgb,
        if dark { 0.40 } else { 0.34 },
    )?;
    draw_contrast_scrim_halo(
        cr,
        center_x,
        (h * 0.74).round(),
        (290.0 * s).round(),
        scrim_rgb,
        if dark { 0.38 } else { 0.30 },
    )?;

    // 2. Upper-Center Swiss Architectural Clock & Single-Language Date Block (`y ≈ 19%..36%`).
    let fs = theme_font_scale(theme);
    let fs_hero = hero_font_scale(theme);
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

    let clock_px = (124.0 * vs * fs_hero).round();
    let clock_y = overline_y + (38.0 * s * fs.clamp(0.95, 1.2)).round();
    let (_, clock_h) = draw_centered_text_inner(
        cr,
        center_x,
        clock_y,
        None,
        &params.clock.hh_mm,
        &display_stack,
        clock_px,
        pango_weight_from_u16(theme.headline_weight.max(700)),
        true,
        false,
        -1.5 * s,
        hero_clock_colon_rise_ratio(theme),
        r.ink,
        1.0,
        if dark { 0.42 } else { 0.24 },
        dark,
    );

    let date_y = clock_y + clock_h + (8.0 * s).round();
    let (_, date_h) = draw_centered_text(
        cr,
        center_x,
        date_y,
        &params.clock.date_subtitle,
        &sans_stack,
        (19.0 * vs * fs).round(),
        Weight::Medium,
        true,
        0.8 * s,
        r.ink_secondary,
        0.94,
        if dark { 0.30 } else { 0.20 },
        dark,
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

    // 3. Lower-Third Tactile Password Capsule (`416 x 58` base logical @ `y = 68%`, font-scale aware).
    let pill_w = (416.0 * s).round();
    let pill_h = (58.0 * s * fs.clamp(0.95, 1.18)).round();
    let shake_dx = match params.auth_state {
        AuthVisualState::Error {
            shake_offset_px, ..
        } => (shake_offset_px * s).round(),
        _ => 0.0,
    };
    let pill_x = (center_x - pill_w * 0.5 + shake_dx).round();
    let pill_y = (h * 0.68).round();

    if params.caps_lock_active {
        draw_capslock_amber_badge(
            cr,
            center_x,
            pill_y - (46.0 * s).round(),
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
        let err_msg = match error_detail.map(str::trim).filter(|s| !s.is_empty()) {
            Some(detail) => detail.to_string(),
            None => error_feedback_message(locale, failed_attempts),
        };
        draw_error_feedback_pill(
            cr,
            center_x,
            pill_y + pill_h + (14.0 * s).round(),
            s,
            theme,
            &sans_stack,
            &err_msg,
        )?;
    }

    // 4. Bottom Session Identity & Keyboard Hint Frosted Footer Pill (`y ≈ 88%`).
    let footer_y = (h * 0.875).round();
    let identity_text = footer_hint_label(locale, params.username);
    draw_footer_pill(
        cr,
        center_x,
        footer_y,
        s,
        vs,
        theme,
        &sans_stack,
        &identity_text,
    )?;

    Ok(())
}

/// Pill/badge corner radius derived directly from `theme.geometry.pill_radius_px`.
fn pill_corner_radius(theme: &ResolvedTheme, box_h: f64, s: f64) -> f64 {
    (f64::from(theme.geometry.pill_radius_px) * s)
        .round()
        .min(box_h * 0.5)
}

/// Password capsule corner radius honoring `theme.geometry` (`pill_radius_px` for `SoftTactile`
/// full capsules, `card_radius_px` for `ArchitecturalCrisp` and `TechnicalChamfer`).
fn capsule_corner_radius(theme: &ResolvedTheme, box_h: f64, s: f64) -> f64 {
    let base_px = if theme.geometry.pill_radius_px >= 999 {
        f64::from(theme.geometry.pill_radius_px)
    } else {
        f64::from(theme.geometry.card_radius_px)
    };
    (base_px * s).round().min(box_h * 0.5)
}

/// Interactive keycap/control corner radius derived directly from `theme.geometry.control_radius_px`.
fn control_corner_radius(theme: &ResolvedTheme, box_h: f64, s: f64) -> f64 {
    (f64::from(theme.geometry.control_radius_px) * s)
        .round()
        .min(box_h * 0.5)
}

#[allow(clippy::too_many_arguments)]
fn draw_footer_pill(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    vs: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    text: &str,
) -> Result<(), RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Medium);
    desc.set_absolute_size((13.5 * vs * fs).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    let attrs = AttrList::new();
    attrs.insert(AttrFontFeatures::new("tnum=1, zero=1"));
    attrs.insert(AttrInt::new_letter_spacing(
        (0.4 * s * f64::from(pango::SCALE)) as i32,
    ));
    layout.set_attributes(Some(&attrs));
    layout.set_text(text);

    let (tw, th) = layout.pixel_size();
    let pad_x = (16.0 * s).round();
    let pad_y = (6.0 * s).round();
    let box_w = f64::from(tw) + pad_x * 2.0;
    let box_h = f64::from(th) + pad_y * 2.0;
    let bx = (center_x - box_w * 0.5).round();
    let radius = pill_corner_radius(theme, box_h, s);

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.58, false));
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, bx, top_y, box_w, box_h, radius, s, dark)?;

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    cr.set_line_width((f64::from(theme.geometry.border_width_px.max(1)) * s).max(1.0));
    set_rgb_alpha(cr, r.hairline, if dark { 0.55 } else { 0.65 });
    cr.stroke()?;

    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_rgb = r.ink_secondary.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    set_rgb_alpha(cr, text_rgb, 0.92);
    cr.move_to(bx + pad_x, top_y + pad_y);
    show_pango_layout(cr, &layout);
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
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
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
    desc.set_absolute_size((12.0 * s * fs).round() * f64::from(pango::SCALE));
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

    let radius = pill_corner_radius(theme, box_h, s);

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.82, false));
    let _ = cr.fill();
    let _ = draw_liquid_glass_specular_rim(cr, bx, top_y, box_w, box_h, radius, s, dark);

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    cr.set_line_width((f64::from(theme.geometry.border_width_px.max(1)) * s).max(1.0));
    set_rgb_alpha(cr, r.hairline_strong, 0.58);
    let _ = cr.stroke();

    let dot_cx = bx + pad_x + dot_r;
    let dot_cy = top_y + box_h * 0.5;
    cr.arc(dot_cx, dot_cy, dot_r, 0.0, TAU);
    set_rgb_alpha(cr, dot_color, 0.95);
    let _ = cr.fill();

    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_rgb = r.ink_secondary.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    set_rgb_alpha(cr, text_rgb, 0.94);
    cr.move_to(dot_cx + dot_r + gap, top_y + pad_y);
    show_pango_layout(cr, &layout);
}

#[allow(clippy::too_many_arguments)]
fn draw_frosted_status_badge(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    text: &str,
    font_px: f64,
    weight: Weight,
    tint_rgb: Rgb,
    tint_alpha: f64,
    border_width_px: f64,
    border_alpha: f64,
) -> Result<(), RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(weight);
    desc.set_absolute_size(font_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_text(text);

    let (tw, th) = layout.pixel_size();
    let pad_x = (14.0 * s).round();
    let pad_y = (5.0 * s).round();
    let bw = f64::from(tw) + pad_x * 2.0;
    let bh = f64::from(th) + pad_y * 2.0;
    let bx = (center_x - bw * 0.5).round();

    let radius = pill_corner_radius(theme, bh, s);

    let base_fill = r.surface_card.mix(tint_rgb, tint_alpha);
    let target_pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_color = tint_rgb.enforce_contrast(target_pole, base_fill, WCAG_AA_NORMAL);

    rounded_rect(cr, bx, top_y, bw, bh, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.96, true));
    cr.fill_preserve()?;
    set_rgb_alpha(cr, tint_rgb, tint_alpha);
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, bx, top_y, bw, bh, radius, s, dark)?;

    rounded_rect(cr, bx, top_y, bw, bh, radius);
    cr.set_line_width(border_width_px.max(1.0));
    set_rgb_alpha(cr, tint_rgb, border_alpha);
    cr.stroke()?;

    set_rgb_alpha(cr, text_color, 1.0);
    cr.move_to(bx + pad_x, top_y + pad_y);
    show_pango_layout(cr, &layout);
    Ok(())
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
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    draw_frosted_status_badge(
        cr,
        center_x,
        top_y,
        s,
        theme,
        sans_stack,
        capslock_badge_label(locale),
        (12.0 * s * fs).round(),
        Weight::Bold,
        theme.roles.warning,
        if dark { 0.24 } else { 0.12 },
        1.25 * s,
        if dark { 0.94 } else { 0.82 },
    )
}

fn draw_error_feedback_pill(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    message: &str,
) -> Result<(), RenderError> {
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    draw_frosted_status_badge(
        cr,
        center_x,
        top_y,
        s,
        theme,
        sans_stack,
        message,
        (13.0 * s * fs).round(),
        Weight::Semibold,
        theme.roles.error,
        0.12,
        1.0 * s,
        if dark { 0.90 } else { 0.82 },
    )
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
    let fs = theme_font_scale(theme);
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };

    let radius = capsule_corner_radius(theme, h, s);
    let shadow_layer_alpha = if dark {
        (f64::from(theme.elevation.shadow_alpha) * 0.30).clamp(0.08, 0.16)
    } else {
        (f64::from(theme.elevation.shadow_alpha) * 0.14).clamp(0.03, 0.08)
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
        set_rgb_alpha(cr, Rgb::BLACK, shadow_layer_alpha);
        cr.fill()?;
    }

    rounded_rect(cr, x, y, w, h, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.96, true));
    cr.fill()?;

    // Liquid Glass inset 1px top specular highlight arc (`0.14` dark / `0.55` light).
    draw_liquid_glass_specular_rim(cr, x, y, w, h, radius, s, dark)?;

    if theme.geometry.accent_spine_px > 0 {
        cr.save()?;
        rounded_rect(cr, x, y, w, h, radius);
        cr.clip();
        let spine_color = match auth_state {
            AuthVisualState::Verifying { .. } => r.success,
            AuthVisualState::Error { .. } => r.error,
            _ => r.accent,
        };
        set_rgb_alpha(cr, spine_color, 0.92);
        let spine_w = (f64::from(theme.geometry.accent_spine_px) * s).clamp(2.0 * s, 3.5 * s);
        rounded_rect(
            cr,
            x + (5.0 * s),
            y + (13.0 * s),
            spine_w,
            (h - (26.0 * s)).max(2.0 * s),
            spine_w * 0.5,
        );
        cr.fill()?;
        cr.restore()?;
    }

    let (ring_color, ring_alpha, ring_width) = match auth_state {
        AuthVisualState::Idle { breath_phase } => {
            let pulse = 0.5 + 0.5 * (breath_phase * TAU).sin();
            let mixed = r.hairline_strong.mix(r.accent, 0.20 + 0.25 * pulse);
            (mixed, 0.72 + 0.18 * pulse, 1.25 * s)
        }
        AuthVisualState::Typing { .. } => (r.accent, 0.95, 1.8 * s),
        AuthVisualState::Verifying { spinner_phase, .. } => {
            let v_pulse = verifying_pulse_factor(*spinner_phase, theme.reduced_motion);
            let col = r.accent.mix(r.success, 0.50 + 0.50 * v_pulse);
            (col, 0.80 + 0.20 * v_pulse, (1.8 + 0.5 * v_pulse) * s)
        }
        AuthVisualState::Error { .. } => (r.error, 0.98, 2.0 * s),
    };

    if let AuthVisualState::Verifying { spinner_phase, .. } = auth_state {
        let v_pulse = verifying_pulse_factor(*spinner_phase, theme.reduced_motion);
        rounded_rect(cr, x, y, w, h, radius);
        cr.set_line_width((4.5 + 2.5 * v_pulse) * s);
        set_rgb_alpha(cr, r.success, 0.08 + 0.16 * v_pulse);
        cr.stroke()?;
    } else if matches!(auth_state, AuthVisualState::Error { .. }) {
        rounded_rect(cr, x, y, w, h, radius);
        cr.set_line_width(4.0 * s);
        set_rgb_alpha(cr, r.error, 0.14);
        cr.stroke()?;
    }

    rounded_rect(cr, x, y, w, h, radius);
    cr.set_line_width(ring_width.max(1.0));
    set_rgb_alpha(cr, ring_color, ring_alpha);
    cr.stroke()?;

    let icon_cx = x + (28.0 * s).round();
    let icon_cy = y + h * 0.5;
    match auth_state {
        AuthVisualState::Verifying { spinner_phase, .. } => {
            let v_pulse = verifying_pulse_factor(*spinner_phase, theme.reduced_motion);
            let spin_r = (8.5 * s).round();
            cr.arc(icon_cx, icon_cy, spin_r + (3.5 * s), 0.0, TAU);
            set_rgb_alpha(cr, r.success, 0.08 + 0.12 * v_pulse);
            cr.fill()?;

            cr.set_line_width((2.0 * s).max(1.5));
            set_rgb_alpha(cr, r.success, 0.24);
            cr.arc(icon_cx, icon_cy, spin_r, 0.0, TAU);
            cr.stroke()?;

            let a0 = spinner_phase * TAU;
            set_rgb_alpha(cr, r.success, 0.92 + 0.08 * v_pulse);
            cr.arc(icon_cx, icon_cy, spin_r, a0, a0 + 1.35 * PI);
            cr.stroke()?;
        }
        AuthVisualState::Error { .. } => {
            cr.arc(icon_cx, icon_cy, (12.0 * s).round(), 0.0, TAU);
            set_rgb_alpha(cr, r.error, 0.16);
            cr.fill()?;
            draw_vector_padlock(cr, icon_cx, icon_cy, s, r.error, 0.96)?;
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
            let fg = r.ink_muted.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                x + w * 0.5 + (6.0 * s),
                y,
                h,
                capsule_idle_placeholder(locale),
                sans_stack,
                (14.0 * s * fs).round(),
                Weight::Medium,
                false,
                0.2 * s,
                fg,
                0.90,
                0.0,
                dark,
            );
        }
        AuthVisualState::Verifying { .. } => {
            let fg = r.success.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                x + w * 0.5 + (8.0 * s),
                y,
                h,
                capsule_verifying_label(locale),
                sans_stack,
                (14.0 * s * fs).round(),
                Weight::Semibold,
                false,
                0.2 * s,
                fg,
                0.96,
                0.0,
                dark,
            );
        }
        AuthVisualState::Error { .. } => {
            let fg = r.error.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                x + w * 0.5 + (6.0 * s),
                y,
                h,
                capsule_error_label(locale),
                sans_stack,
                (14.0 * s * fs).round(),
                Weight::Semibold,
                false,
                0.2 * s,
                fg,
                0.96,
                0.0,
                dark,
            );
        }
        AuthVisualState::Typing { char_count } => {
            let visible_dots = (*char_count).clamp(1, 14);
            let dot_r = 4.0 * s;
            let usable_left = x + (52.0 * s);
            let usable_right = x + w - (84.0 * s);
            let usable_w = (usable_right - usable_left).max(40.0 * s);
            let base_step = 16.5 * s;
            let step = if visible_dots > 1 {
                base_step.min(usable_w / (visible_dots - 1) as f64)
            } else {
                base_step
            };
            let total_dots_w = (visible_dots.saturating_sub(1) as f64) * step;
            let center_track = (usable_left + usable_right) * 0.5;
            let start_x = center_track - total_dots_w * 0.5;

            cr.save()?;
            cr.set_antialias(cairo::Antialias::Best);
            for i in 0..visible_dots {
                let dx = start_x + (i as f64) * step;
                let is_latest = i + 1 == visible_dots;
                if is_latest {
                    cr.arc(dx, icon_cy, dot_r * 1.85, 0.0, TAU);
                    set_rgb_alpha(cr, r.accent, 0.20);
                    cr.fill()?;
                }
                let col = if is_latest { r.accent } else { r.ink };
                let rad = if is_latest { dot_r * 1.15 } else { dot_r };
                cr.arc(dx, icon_cy, rad, 0.0, TAU);
                set_rgb_alpha(cr, col, if is_latest { 1.0 } else { 0.90 });
                cr.fill()?;
            }
            cr.restore()?;

            if *char_count > 14 {
                let extra = format!("+{}", char_count - 14);
                let extra_fg = r
                    .ink_secondary
                    .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
                draw_vertically_centered_text(
                    cr,
                    x + w - (62.0 * s),
                    y,
                    h,
                    &extra,
                    mono_stack,
                    (11.5 * s * fs).round(),
                    Weight::Bold,
                    true,
                    0.0,
                    extra_fg,
                    0.92,
                    0.0,
                    dark,
                );
            }

            let kc_w = (26.0 * s * fs.clamp(0.95, 1.15)).round();
            let kc_h = (24.0 * s * fs.clamp(0.95, 1.15)).round();
            let kc_x = x + w - kc_w - (16.0 * s).round();
            let kc_y = (icon_cy - kc_h * 0.5).round();
            let kc_r = control_corner_radius(theme, kc_h, s);
            rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, kc_r);
            set_rgb_alpha(cr, r.accent_container, 0.92);
            cr.fill()?;
            draw_liquid_glass_specular_rim(cr, kc_x, kc_y, kc_w, kc_h, kc_r, s, dark)?;

            rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, kc_r);
            cr.set_line_width((1.0 * s).max(1.0));
            set_rgb_alpha(cr, r.accent, 0.55);
            cr.stroke()?;

            let kc_fg = r
                .on_accent_container
                .enforce_contrast(pole, r.accent_container, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                kc_x + kc_w * 0.5,
                kc_y,
                kc_h,
                "↵",
                mono_stack,
                (15.0 * s * fs.clamp(0.92, 1.15)).round(),
                Weight::Bold,
                false,
                0.0,
                kc_fg,
                0.96,
                0.0,
                dark,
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
    render_into_shm_buffer_with_detail(shm_slice, backdrop, params, None)
}

/// Render a lockscreen frame into an `ARGB8888` SHM buffer with an optional sanitized PAM status
/// message shown inside the error feedback pill.
pub fn render_into_shm_buffer_with_detail(
    shm_slice: &mut [u8],
    backdrop: &BackdropCache,
    params: &LockFrameParams<'_>,
    error_detail: Option<&str>,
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
        paint_lockscreen_frame_with_detail(&cr, backdrop, params, error_detail)?;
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
        ColorMode, EyeCareMode, all_presets, default_preset, find_preset,
        validate_single_language_copy,
    };

    use super::*;

    #[test]
    fn every_lockscreen_string_passes_strict_single_language_copy_validator() {
        for locale in UiLocale::ALL {
            let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, locale);
            for preset in all_presets() {
                for mode in [ColorMode::Dark, ColorMode::Light] {
                    let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
                    let strings = collect_lockscreen_copy(locale, &theme, &clock, "alice", 2);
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
                    AuthVisualState::Typing { char_count: 18 },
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
                        username: "alice",
                        clock: &clock,
                        auth_state: state,
                        caps_lock_active: true,
                        layout_short_name: Some("EN"),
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

    #[test]
    fn extract_rgb_tight_handles_1_and_3_and_4_channel_pixbufs_without_panicking() {
        let pb_rgb = Pixbuf::new(Colorspace::Rgb, false, 8, 4, 3).unwrap();
        pb_rgb.fill(0xAA55_22FF);
        let rgb3 = extract_rgb_tight(&pb_rgb);
        assert_eq!(rgb3.len(), 4 * 3 * 3);
        assert_eq!(&rgb3[0..3], &[0xAA, 0x55, 0x22]);

        let pb_rgba = Pixbuf::new(Colorspace::Rgb, true, 8, 4, 3).unwrap();
        pb_rgba.fill(0x1122_33FF);
        let rgb4 = extract_rgb_tight(&pb_rgba);
        assert_eq!(rgb4.len(), 4 * 3 * 3);
        assert_eq!(&rgb4[0..3], &[0x11, 0x22, 0x33]);

        // Construct a true 1-channel PGM in memory and load via PixbufLoader.
        use gtk4::gdk_pixbuf::PixbufLoader;
        use gtk4::gdk_pixbuf::prelude::PixbufLoaderExt;
        let loader = PixbufLoader::new();
        loader.write(b"P5\n2 2\n255\n\x10\x80\xc0\xff").unwrap();
        loader.close().unwrap();
        let pgm_pb = loader.pixbuf().unwrap();
        let rgb = extract_rgb_tight(&pgm_pb);
        assert_eq!(rgb.len(), 2 * 2 * 3);
        assert_eq!(&rgb[0..6], &[0x10, 0x10, 0x10, 0x80, 0x80, 0x80]);
    }

    #[test]
    fn bright_wallpaper_scrim_and_layout_badge_preserve_contrast() {
        let preset = default_preset();
        let theme = preset.resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::EnUs);

        // Synthetic solid pure-white 64x64 wallpaper pixbuf
        let white_pb = Pixbuf::new(Colorspace::Rgb, false, 8, 64, 64).unwrap();
        white_pb.fill(0xFFFF_FFFF);
        let backdrop =
            BackdropCache::build_with_pixbuf(640, 360, 1.0, &theme, Some(&white_pb)).unwrap();

        let mut shm = vec![0_u8; 640 * 360 * 4];
        let params = LockFrameParams {
            theme: &theme,
            username: "alice",
            clock: &clock,
            auth_state: AuthVisualState::Idle { breath_phase: 0.0 },
            caps_lock_active: true,
            layout_short_name: Some("DE"),
            scale_factor: 1.0,
            locale: UiLocale::EnUs,
        };
        render_into_shm_buffer(&mut shm, &backdrop, &params).unwrap();
        assert_eq!(shm[3], 0xFF);
        // Verify central clock scrim dimmed pure white luminance cleanly below 255
        let center_idx = (99 * 640 + 320) * 4;
        assert!(shm[center_idx] < 200);
    }

    #[test]
    fn verifying_pulse_and_error_shake_math_clamp_and_respect_reduced_motion() {
        assert!((verifying_pulse_factor(0.0, false) - 0.0).abs() < 1e-6);
        assert!((verifying_pulse_factor(0.5, false) - 1.0).abs() < 1e-6);
        assert!((verifying_pulse_factor(0.25, true) - 0.5).abs() < 1e-6);
        assert!((verifying_pulse_factor(f64::NAN, false) - 0.5).abs() < 1e-6);

        assert_eq!(error_shake_offset_px(0.1, 0.42, true), 0.0);
        assert_eq!(error_shake_offset_px(0.5, 0.42, false), 0.0);
        let peak = error_shake_offset_px(0.42 / 8.0, 0.42, false);
        assert!(peak > 5.0 && peak <= 16.0);
    }

    #[test]
    fn optical_scale_dither_and_colon_rise_helpers_stay_bounded() {
        // Viewport optical scaling matches 1.0x at 1080p and clamps cleanly to 1.18x at 4K @ 1.25x
        assert!((lockscreen_optical_scale(1080.0, 1.0) - 1.0).abs() < 1e-6);
        assert!((lockscreen_optical_scale(360.0, 1.0) - 1.0).abs() < 1e-6);
        assert!((lockscreen_optical_scale(2160.0, 1.25) - 1.25 * 1.18).abs() < 1e-6);

        // Triangular-PDF dither stays strictly within [-1.5, +1.5] LSB and breaks uniform gradient bands
        let mut sum = 0.0;
        let mut n = 0;
        for y in 0..32 {
            for x in 0..32 {
                for ch in 0..3 {
                    let d = triangular_dither_delta(x, y, ch);
                    assert!((-1.5..=1.5).contains(&d));
                    sum += d;
                    n += 1;
                }
            }
        }
        assert!((sum / f64::from(n)).abs() < 0.08);

        let miku = find_preset("miku_blueprint").unwrap().resolve(
            ColorMode::Dark,
            EyeCareMode::Comfort,
            false,
        );
        let nyx = find_preset("nyx_architectural").unwrap().resolve(
            ColorMode::Dark,
            EyeCareMode::Comfort,
            false,
        );
        let miku_is_mono = miku.display_family.eq_ignore_ascii_case(&miku.mono_family)
            || miku.display_family.to_ascii_lowercase().contains("mono");
        let expected_miku = if miku_is_mono { 0.035 } else { 0.06 };
        assert!((hero_clock_colon_rise_ratio(&miku) - expected_miku).abs() < 1e-6);
        let _ = hero_clock_colon_rise_ratio(&nyx);
    }

    #[test]
    fn light_mode_corner_caption_and_frosted_footer_pill_render_cleanly() {
        let preset = find_preset("miku_snow").unwrap();
        let light_theme = preset.resolve(ColorMode::Light, EyeCareMode::Standard, false);
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::EnUs);
        let white_pb = Pixbuf::new(Colorspace::Rgb, false, 8, 64, 64).unwrap();
        white_pb.fill(0xF5F5_F5FF);
        let backdrop =
            BackdropCache::build_with_pixbuf(640, 360, 1.0, &light_theme, Some(&white_pb)).unwrap();

        let mut shm = vec![0_u8; 640 * 360 * 4];
        let params = LockFrameParams {
            theme: &light_theme,
            username: "alice",
            clock: &clock,
            auth_state: AuthVisualState::Idle { breath_phase: 0.0 },
            caps_lock_active: false,
            layout_short_name: Some("US"),
            scale_factor: 1.0,
            locale: UiLocale::ZhCn,
        };
        render_into_shm_buffer(&mut shm, &backdrop, &params).unwrap();
        assert_eq!(shm[3], 0xFF);
        assert!(pill_corner_radius(&light_theme, 32.0, 1.0) > 0.0);
    }

    #[test]
    fn geometry_radii_elevation_font_scale_and_light_shadow_polarity_align_to_design_tokens() {
        use selandia_design::CornerProfile;

        for profile in CornerProfile::ALL {
            let theme = default_preset()
                .resolve_with_overrides(
                    ColorMode::Dark,
                    EyeCareMode::Comfort,
                    false,
                    Some(0.75),
                    Some(1.25),
                )
                .with_corner_profile(profile);
            let pill_r = pill_corner_radius(&theme, 36.0, 1.0);
            let cap_r = capsule_corner_radius(&theme, 58.0, 1.0);
            let ctrl_r = control_corner_radius(&theme, 24.0, 1.0);
            assert!(
                (ctrl_r - f64::from(theme.geometry.control_radius_px)).abs() < 1e-6,
                "control radius must equal theme.geometry.control_radius_px for {profile:?}"
            );
            if profile == CornerProfile::SoftTactile {
                assert!((pill_r - 18.0).abs() < 1e-6);
                assert!((cap_r - 29.0).abs() < 1e-6);
            } else {
                assert!((pill_r - f64::from(theme.geometry.pill_radius_px)).abs() < 1e-6);
                assert!((cap_r - f64::from(theme.geometry.card_radius_px)).abs() < 1e-6);
            }
            assert!((theme_font_scale(&theme) - 1.25).abs() < 1e-5);
        }

        // Light mode drop shadow MUST cast a soft luminous white halo, never harsh black.
        let (dark_rgb, _, _) = text_shadow_style(true, 0.40, 120.0).unwrap();
        let (light_rgb, light_alpha, _) = text_shadow_style(false, 0.24, 120.0).unwrap();
        assert_eq!(dark_rgb, Rgb::BLACK);
        assert_eq!(light_rgb, Rgb::WHITE);
        assert!(light_alpha <= 0.42);
        assert!(text_shadow_style(false, 0.0, 120.0).is_none());

        // Disabling `niri_blur_enabled` still builds crisp backdrops and raises glass fill floor.
        let mut unblurred = default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);
        let blurred_alpha = glass_surface_alpha(&unblurred, 0.85, false);
        unblurred.elevation.niri_blur_enabled = false;
        let unblurred_alpha = glass_surface_alpha(&unblurred, 0.85, false);
        assert!(unblurred_alpha >= blurred_alpha);

        let wp = Pixbuf::new(Colorspace::Rgb, false, 8, 64, 64).unwrap();
        wp.fill(0x3366_99FF);
        let backdrop =
            BackdropCache::build_with_pixbuf(640, 360, 1.0, &unblurred, Some(&wp)).unwrap();
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::ZhCn);
        let mut shm = vec![0_u8; 640 * 360 * 4];
        let params = LockFrameParams {
            theme: &unblurred,
            username: "alice",
            clock: &clock,
            auth_state: AuthVisualState::Typing { char_count: 16 },
            caps_lock_active: true,
            layout_short_name: Some("ZH"),
            scale_factor: 1.0,
            locale: UiLocale::ZhCn,
        };
        render_into_shm_buffer(&mut shm, &backdrop, &params).unwrap();
        assert_eq!(shm[3], 0xFF);
    }

    #[test]
    fn sanitize_pam_error_message_maps_actionable_statuses_without_leaking_raw_text() {
        let locked_zh =
            sanitize_pam_error_message(UiLocale::ZhCn, "Account locked by pam_faillock").unwrap();
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &locked_zh),
            Ok(())
        );
        let locked_en =
            sanitize_pam_error_message(UiLocale::EnUs, "Account locked by pam_faillock").unwrap();
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &locked_en),
            Ok(())
        );

        let expired_en =
            sanitize_pam_error_message(UiLocale::EnUs, "Authentication token expired").unwrap();
        assert!(expired_en.to_ascii_lowercase().contains("expired"));

        let spawn_zh = sanitize_pam_error_message(
            UiLocale::ZhCn,
            "failed to spawn selandia-lock-pam thread: EAGAIN",
        )
        .unwrap();
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &spawn_zh),
            Ok(())
        );

        // Arbitrary unexpected text must NOT be echoed back verbatim (secret-leak guard).
        assert_eq!(
            sanitize_pam_error_message(UiLocale::EnUs, "unexpected-secret-token-xyz"),
            None
        );
        assert_eq!(sanitize_pam_error_message(UiLocale::ZhCn, "   \n\t  "), None);
    }
}
