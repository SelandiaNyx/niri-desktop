//! Native 4K (`3840x2160` @ `1.25x` fractional-scale aware) Spatial Glass v2 triangular-dithered
//! frosted-glass Cairo + Pango greeter renderer sharing `selandia-lock`'s Swiss/Editorial visual
//! language and `selandia-design`'s 18 WCAG AAA presets.
//!
//! Owns offscreen/SHM greeter frame painting, physical-pixel pointer hit maps (`GreeterHitMap`),
//! `theme.geometry`-aligned radii, `theme.font_scale` typographic scaling, `theme.elevation`
//! opacity/blur responsiveness, Liquid Glass 1px top specular rims (`0.14` dark / `0.55` light),
//! polarity-aware text halos, and WCAG contrast enforcement (`Rgb::enforce_contrast`). Does NOT
//! own Wayland layer-shell/event loop (`wayland_greeter.rs`) or `greetd` IPC (`ipc.rs`).

use std::f64::consts::{PI, TAU};
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use cairo::{Context, Format, ImageSurface, LinearGradient, Operator, RadialGradient};
use glib::translate::{FromGlibPtrFull, ToGlibPtr};
use gtk4::gdk_pixbuf::{Colorspace, InterpType, Pixbuf};
use pango::{Alignment, AttrFontFeatures, AttrInt, AttrList, EllipsizeMode, FontDescription, Weight};
use selandia_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL, tr};
use selandia_ipc::UiLocale;
use selandia_lock::renderer::{
    RenderError, error_shake_offset_px, load_wallpaper_pixbuf, verifying_pulse_factor,
};
use selandia_lock::state_loader::ClockSnapshot;

use crate::ipc::AuthMessageType;
use crate::power::PowerAction;
use crate::power_badge::BatteryStatus;
use crate::session::SessionKind;

// Direct FFI to installed `/usr/lib/libpangocairo-1.0.so` (zero extra Rust crates needed).
unsafe extern "C" {
    fn pango_cairo_create_layout(cr: *mut cairo::ffi::cairo_t) -> *mut pango::ffi::PangoLayout;
    fn pango_cairo_update_layout(cr: *mut cairo::ffi::cairo_t, layout: *mut pango::ffi::PangoLayout);
    fn pango_cairo_show_layout(cr: *mut cairo::ffi::cairo_t, layout: *mut pango::ffi::PangoLayout);
}

/// Active keyboard input focus inside the greeter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GreeterFocus {
    /// Typing into the password / PAM response capsule.
    Password,
    /// Inline editing or cycling the username selector pill.
    Username,
}

/// Pointer hover target for cursor-shape and frosted-glass highlight feedback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoveredTarget {
    UserPill,
    SessionPill,
    InputCapsule,
    SubmitButton,
    RebootPill,
    PowerOffPill,
}

/// Physical-pixel hit-test rectangle produced directly by [`paint_greeter_frame`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HitRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl HitRect {
    pub fn contains(self, px: f64, py: f64) -> bool {
        self.w > 0.0
            && self.h > 0.0
            && px >= self.x
            && px <= self.x + self.w
            && py >= self.y
            && py <= self.y + self.h
    }
}

/// Exact physical-pixel interactive regions for pointer hover and click dispatch.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GreeterHitMap {
    pub user_pill: HitRect,
    pub session_pill: HitRect,
    pub input_capsule: HitRect,
    pub submit_button: HitRect,
    pub reboot_pill: HitRect,
    pub poweroff_pill: HitRect,
}

impl GreeterHitMap {
    pub fn hit_test(&self, px: f64, py: f64) -> Option<HoveredTarget> {
        if self.submit_button.contains(px, py) {
            Some(HoveredTarget::SubmitButton)
        } else if self.user_pill.contains(px, py) {
            Some(HoveredTarget::UserPill)
        } else if self.session_pill.contains(px, py) {
            Some(HoveredTarget::SessionPill)
        } else if self.input_capsule.contains(px, py) {
            Some(HoveredTarget::InputCapsule)
        } else if self.reboot_pill.contains(px, py) {
            Some(HoveredTarget::RebootPill)
        } else if self.poweroff_pill.contains(px, py) {
            Some(HoveredTarget::PowerOffPill)
        } else {
            None
        }
    }
}

/// PAM / `greetd` visual banner displayed above the input capsule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PamBanner<'a> {
    pub kind: AuthMessageType,
    pub message: &'a str,
}

/// Interactive visual state of the greeter authentication capsule.
#[derive(Debug, Clone, PartialEq)]
pub enum GreeterAuthVisualState<'a> {
    /// Waiting for password input (`breath_phase` in `0.0..1.0` modulates ring luminescence).
    Idle { breath_phase: f64 },
    /// User has typed `char_count` masked secret characters.
    TypingSecret { char_count: usize },
    /// PAM requested a visible response (e.g., OTP/2FA code) showing typed `text`.
    TypingVisible {
        prompt: &'a str,
        text: &'a str,
    },
    /// Async `greetd` / PAM verification in flight.
    Verifying {
        char_count: usize,
        spinner_phase: f64,
    },
    /// Authentication succeeded and `start_session` is launching the desktop compositor.
    StartingSession { spinner_phase: f64 },
    /// Authentication failed (`shake_offset_px` applies damped horizontal shake).
    Error {
        failed_attempts: u32,
        shake_offset_px: f64,
        detail: Option<&'a str>,
    },
}

/// Complete immutable snapshot of parameters needed to paint one greeter frame.
#[derive(Debug, Clone)]
pub struct GreeterFrameParams<'a> {
    pub theme: &'a ResolvedTheme,
    pub username: &'a str,
    pub multiple_users: bool,
    pub session_name: &'a str,
    pub session_kind: SessionKind,
    pub multiple_sessions: bool,
    pub clock: &'a ClockSnapshot,
    pub focus: GreeterFocus,
    pub auth_state: GreeterAuthVisualState<'a>,
    pub pam_banner: Option<PamBanner<'a>>,
    pub pending_power_confirm: Option<PowerAction>,
    pub hovered: Option<HoveredTarget>,
    pub caps_lock_active: bool,
    pub layout_short_name: Option<&'a str>,
    pub battery: Option<BatteryStatus>,
    pub scale_factor: f64,
    pub locale: UiLocale,
}

/// Pre-rendered full-bleed diffused, vignetted, and triangular-dithered 4K backdrop cached per
/// physical output resolution so interactive keypresses render in `<2ms`.
pub struct GreeterBackdropCache {
    phys_width: i32,
    phys_height: i32,
    surface: ImageSurface,
}

impl GreeterBackdropCache {
    pub const fn dimensions(&self) -> (i32, i32) {
        (self.phys_width, self.phys_height)
    }

    /// Build the cached physical-pixel backdrop for `(phys_width, phys_height)`.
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

    /// Build the cached physical-pixel backdrop using a pre-decoded shared `Pixbuf`.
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
            let c1 = r.background.mix(r.accent, if dark { 0.09 } else { 0.05 });
            let c2 = r.surface_low.mix(r.secondary, if dark { 0.07 } else { 0.04 });
            add_stop_rgb(&bg_grad, 0.0, c0, 1.0);
            add_stop_rgb(&bg_grad, 0.52, c1, 1.0);
            add_stop_rgb(&bg_grad, 1.0, c2, 1.0);
            cr.set_source(&bg_grad)?;
            cr.rectangle(0.0, 0.0, w, h);
            cr.fill()?;
        }

        // Upper-center accent bloom matching `selandia-lock`.
        let bloom = RadialGradient::new(w * 0.5, h * 0.24, w * 0.02, w * 0.5, h * 0.24, w * 0.44);
        add_stop_rgb(&bloom, 0.0, r.accent, if dark { 0.11 } else { 0.07 });
        add_stop_rgb(&bloom, 0.55, r.secondary, if dark { 0.03 } else { 0.02 });
        add_stop_rgb(&bloom, 1.0, r.background, 0.0);
        cr.set_source(&bloom)?;
        cr.rectangle(0.0, 0.0, w, h);
        cr.fill()?;

        // Soft edge vignette framing the 4K canvas.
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

fn status_badge_label(
    locale: UiLocale,
    focus: GreeterFocus,
    auth_state: &GreeterAuthVisualState<'_>,
) -> &'static str {
    match auth_state {
        GreeterAuthVisualState::Verifying { .. } => tr(locale, "正在核验身份", "Verifying Credentials"),
        GreeterAuthVisualState::StartingSession { .. } => {
            tr(locale, "正在启动桌面", "Starting Session")
        }
        GreeterAuthVisualState::Error { .. } => tr(locale, "凭据验证未通过", "Authentication Failed"),
        GreeterAuthVisualState::TypingVisible { .. } => {
            tr(locale, "身份核验提示", "Authentication Prompt")
        }
        GreeterAuthVisualState::TypingSecret { .. } => {
            tr(locale, "按 Enter 登录", "Press Enter to Sign In")
        }
        GreeterAuthVisualState::Idle { .. } => match focus {
            GreeterFocus::Username => tr(locale, "切换登录账户", "Switch Account"),
            GreeterFocus::Password => tr(locale, "等待身份验证", "Ready to Sign In"),
        },
    }
}

fn capslock_badge_label(locale: UiLocale) -> &'static str {
    tr(locale, "⇪  大写锁定已开启", "⇪  Caps Lock On")
}

fn capsule_idle_placeholder(locale: UiLocale, focus: GreeterFocus) -> &'static str {
    match focus {
        GreeterFocus::Username => tr(locale, "按 Enter 确认用户名", "Press Enter to confirm user"),
        GreeterFocus::Password => tr(locale, "输入密码登录", "Enter password to sign in"),
    }
}

fn capsule_verifying_label(locale: UiLocale) -> &'static str {
    tr(locale, "正在验证身份…", "Verifying identity…")
}

fn capsule_starting_label(locale: UiLocale) -> &'static str {
    tr(locale, "正在启动桌面…", "Launching desktop…")
}

fn capsule_error_label(locale: UiLocale) -> &'static str {
    tr(locale, "密码错误，请重新输入", "Incorrect password, try again")
}

fn error_feedback_message(locale: UiLocale, failed_attempts: u32, detail: Option<&str>) -> String {
    if let Some(raw) = detail.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = raw.to_ascii_lowercase();
        let is_generic = lower == "authentication failure"
            || lower == "authentication error"
            || lower == "auth_error";
        if !is_generic {
            return raw.to_string();
        }
    }
    let attempts = failed_attempts.max(1);
    match locale {
        UiLocale::ZhCn => format!("密码验证未通过，请重试（第 {attempts} 次）"),
        UiLocale::EnUs => format!("Authentication failed, please try again (attempt {attempts})"),
    }
}

fn power_confirm_banner_label(locale: UiLocale, action: PowerAction) -> &'static str {
    match action {
        PowerAction::Reboot => tr(
            locale,
            "按 Enter 或再次点击确认重启   ·   Esc 取消",
            "Press Enter or click again to reboot   ·   Esc Cancel",
        ),
        PowerAction::PowerOff => tr(
            locale,
            "按 Enter 或再次点击确认关机   ·   Esc 取消",
            "Press Enter or click again to power off   ·   Esc Cancel",
        ),
    }
}

fn footer_hint_label(locale: UiLocale) -> &'static str {
    tr(
        locale,
        "Tab 切换用户   ·   F2 切换桌面   ·   Esc 清空   ·   Enter 登录",
        "Tab User   ·   F2 Session   ·   Esc Clear   ·   Enter Sign In",
    )
}

fn reboot_button_label(locale: UiLocale) -> &'static str {
    tr(locale, "重启", "Reboot")
}

fn poweroff_button_label(locale: UiLocale) -> &'static str {
    tr(locale, "关机", "Power Off")
}

fn top_right_theme_caption(locale: UiLocale, theme: &ResolvedTheme) -> String {
    format!("{}  ·  {}", theme.label(locale), theme.mode.label(locale))
}

/// Enumerate every user-visible UI string rendered by `selandia-greeter` for automated
/// strict single-language & zero-meta-copy validation.
pub fn collect_greeter_copy(
    locale: UiLocale,
    theme: &ResolvedTheme,
    clock: &ClockSnapshot,
    username: &str,
    session_name: &str,
    failed_attempts: u32,
) -> Vec<String> {
    vec![
        "Selandia Nyx".to_string(),
        top_right_theme_caption(locale, theme),
        clock.date_subtitle.clone(),
        if username.trim().is_empty() {
            tr(locale, "输入用户名", "Enter Username").to_string()
        } else {
            format!("@{username}")
        },
        session_name.to_string(),
        status_badge_label(
            locale,
            GreeterFocus::Password,
            &GreeterAuthVisualState::Idle { breath_phase: 0.0 },
        )
        .to_string(),
        status_badge_label(
            locale,
            GreeterFocus::Username,
            &GreeterAuthVisualState::Idle { breath_phase: 0.0 },
        )
        .to_string(),
        status_badge_label(
            locale,
            GreeterFocus::Password,
            &GreeterAuthVisualState::TypingSecret { char_count: 4 },
        )
        .to_string(),
        status_badge_label(
            locale,
            GreeterFocus::Password,
            &GreeterAuthVisualState::TypingVisible {
                prompt: "",
                text: "",
            },
        )
        .to_string(),
        status_badge_label(
            locale,
            GreeterFocus::Password,
            &GreeterAuthVisualState::Verifying {
                char_count: 4,
                spinner_phase: 0.2,
            },
        )
        .to_string(),
        status_badge_label(
            locale,
            GreeterFocus::Password,
            &GreeterAuthVisualState::StartingSession { spinner_phase: 0.2 },
        )
        .to_string(),
        status_badge_label(
            locale,
            GreeterFocus::Password,
            &GreeterAuthVisualState::Error {
                failed_attempts,
                shake_offset_px: 0.0,
                detail: None,
            },
        )
        .to_string(),
        capslock_badge_label(locale).to_string(),
        capsule_idle_placeholder(locale, GreeterFocus::Password).to_string(),
        capsule_idle_placeholder(locale, GreeterFocus::Username).to_string(),
        capsule_verifying_label(locale).to_string(),
        capsule_starting_label(locale).to_string(),
        capsule_error_label(locale).to_string(),
        error_feedback_message(locale, failed_attempts, None),
        power_confirm_banner_label(locale, PowerAction::Reboot).to_string(),
        power_confirm_banner_label(locale, PowerAction::PowerOff).to_string(),
        footer_hint_label(locale).to_string(),
        reboot_button_label(locale).to_string(),
        poweroff_button_label(locale).to_string(),
        BatteryStatus::from_percent(42, true).percent_label(),
        BatteryStatus::from_percent(42, true)
            .status_label(locale)
            .to_string(),
        BatteryStatus::from_percent(100, false)
            .status_label(locale)
            .to_string(),
        BatteryStatus::from_percent(15, false)
            .status_label(locale)
            .to_string(),
        BatteryStatus::from_percent(68, false)
            .status_label(locale)
            .to_string(),
    ]
}

#[inline]
fn greeter_optical_scale(phys_height: f64, scale_factor: f64) -> f64 {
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
                let Some(&gray) = row.get(x * n_chan) else {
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
/// `niri_blur_enabled`, sharing exact optical DNA with `selandia-lock`.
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

/// Pill/selector/power-action corner radius derived directly from `theme.geometry.pill_radius_px`.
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

/// Draw a Liquid Glass v2 1px inset top specular highlight arc inside a rounded surface
/// (`alpha 0.14` in Dark mode / `0.55` in Light mode), matching `selandia-lock` & Shell glass.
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

/// Compute polarity-aware text separation shadow `(color, alpha, dy_px)`: grounded black drop
/// shadow in Dark mode vs soft luminous white halo in Light mode (never dark ghosting under dark ink).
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

fn create_pango_layout(cr: &Context) -> pango::Layout {
    // SAFETY: `cr.to_raw_none()` is a live `cairo_t*`; ownership transfers cleanly to `pango::Layout`.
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
    if colon_rise_ratio > 0.0
        && let Some(colon_idx) = text.find(':')
    {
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
        0.0,
        dark,
    )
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
    sans_stack: &str,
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
    desc.set_family(sans_stack);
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
    let (rw, _) = layout.pixel_size();
    let right_x = w - margin - (12.0 * s).round() - f64::from(rw);
    set_rgb_alpha(cr, shadow_rgb, shadow_alpha);
    cr.move_to(right_x, top_y + shadow_dy);
    show_pango_layout(cr, &layout);
    set_rgb_alpha(cr, r.ink, 0.88);
    cr.move_to(right_x, top_y);
    show_pango_layout(cr, &layout);
}

/// Draw the top-right frosted Cairo vector battery badge matching `selandia-lock`'s visual craft
/// (`tnum=1, zero=1`, proportional fill, charging bolt, and low-battery warning border/tint).
/// Returns `(left_x, center_y)` so any adjacent keyboard layout micro-pill aligns cleanly without overlap.
fn draw_battery_badge(
    cr: &Context,
    w: f64,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    battery: BatteryStatus,
) -> Result<(f64, f64), RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let margin = (32.0 * s).round();
    let label = battery.percent_label();

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Semibold);
    desc.set_absolute_size((11.5 * s * fs).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    let attrs = AttrList::new();
    attrs.insert(AttrFontFeatures::new("tnum=1, zero=1"));
    layout.set_attributes(Some(&attrs));
    layout.set_text(&label);

    let (tw, th) = layout.pixel_size();
    let icon_w = (20.0 * s).round();
    let icon_h = (10.5 * s).round();
    let nub_w = (2.0 * s).round().max(1.5);
    let gap = (7.0 * s).round();
    let pad_x = (10.5 * s).round();
    let pad_y = (4.5 * s).round();

    let bw = pad_x * 2.0 + icon_w + nub_w + gap + f64::from(tw);
    let bh = f64::from(th).max(icon_h + 2.0 * s) + pad_y * 2.0;
    let bx = (w - margin - (12.0 * s).round() - bw).round();
    let by = (margin + (32.0 * s * fs.clamp(0.95, 1.2)).round()).round();

    let accent_rgb = if battery.low {
        r.warning
    } else if battery.charging || battery.full {
        r.success
    } else {
        r.ink_secondary
    };

    let radius = pill_corner_radius(theme, bh, s);
    rounded_rect(cr, bx, by, bw, bh, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.86, false));
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, bx, by, bw, bh, radius, s, dark)?;

    rounded_rect(cr, bx, by, bw, bh, radius);
    cr.set_line_width((f64::from(theme.geometry.border_width_px.max(1)) * s).max(1.0));
    set_rgb_alpha(
        cr,
        if battery.low {
            r.warning
        } else {
            r.hairline_strong
        },
        if battery.low { 0.78 } else { 0.62 },
    );
    cr.stroke()?;

    // Pure Cairo vector battery shell + proportional fill + optional charging bolt.
    let ix = bx + pad_x;
    let iy = (by + (bh - icon_h) * 0.5).round();
    let shell_r = (2.2 * s).min(icon_h * 0.35);
    rounded_rect(cr, ix, iy, icon_w, icon_h, shell_r);
    cr.set_line_width((1.2 * s).max(1.0));
    set_rgb_alpha(cr, accent_rgb, 0.88);
    cr.stroke()?;

    // Positive terminal nub on the right side of the shell.
    let nub_h = (icon_h * 0.44).round().max(3.0 * s);
    rounded_rect(
        cr,
        ix + icon_w + (0.8 * s),
        iy + (icon_h - nub_h) * 0.5,
        nub_w,
        nub_h,
        (0.8 * s).max(0.5),
    );
    set_rgb_alpha(cr, accent_rgb, 0.78);
    cr.fill()?;

    let inset = (1.8 * s).max(1.5);
    let inner_w = (icon_w - inset * 2.0).max(2.0);
    let fill_frac = f64::from(battery.percent.min(100)) / 100.0;
    let fill_w = (inner_w * fill_frac).clamp(
        if battery.percent > 0 { 1.5 * s } else { 0.0 },
        inner_w,
    );
    if fill_w > 0.1 {
        rounded_rect(
            cr,
            ix + inset,
            iy + inset,
            fill_w,
            (icon_h - inset * 2.0).max(2.0),
            (1.1 * s).min(2.0),
        );
        set_rgb_alpha(cr, accent_rgb, 0.92);
        cr.fill()?;
    }

    if battery.charging {
        let pole_fg = if dark { Rgb::BLACK } else { Rgb::WHITE };
        let b_cx = ix + icon_w * 0.5;
        let b_cy = iy + icon_h * 0.5;
        cr.new_sub_path();
        cr.move_to(b_cx + 0.8 * s, b_cy - 3.6 * s);
        cr.line_to(b_cx - 2.2 * s, b_cy + 0.4 * s);
        cr.line_to(b_cx + 0.1 * s, b_cy + 0.4 * s);
        cr.line_to(b_cx - 0.8 * s, b_cy + 3.6 * s);
        cr.line_to(b_cx + 2.2 * s, b_cy - 0.4 * s);
        cr.line_to(b_cx - 0.1 * s, b_cy - 0.4 * s);
        cr.close_path();
        set_rgb_alpha(cr, pole_fg, 0.92);
        cr.fill()?;
    }

    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_rgb = if battery.low {
        r.warning.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
    } else {
        r.ink_secondary
            .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
    };
    set_rgb_alpha(cr, text_rgb, 0.95);
    cr.move_to(ix + icon_w + nub_w + gap, by + (bh - f64::from(th)) * 0.5);
    show_pango_layout(cr, &layout);
    Ok((bx, by + bh * 0.5))
}

#[allow(clippy::too_many_arguments)]
fn draw_layout_short_pill(
    cr: &Context,
    right_edge: f64,
    align_center_y: Option<f64>,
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
    let bx = (right_edge - bw).round();
    let by = match align_center_y {
        Some(cy) => (cy - bh * 0.5).round(),
        None => (margin + (30.0 * s * fs.clamp(0.95, 1.2)).round()).round(),
    };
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

#[allow(clippy::too_many_arguments)]
fn draw_status_overline_badge(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    focus: GreeterFocus,
    auth_state: &GreeterAuthVisualState<'_>,
    sans_stack: &str,
) {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let dot_color = match auth_state {
        GreeterAuthVisualState::Verifying { .. }
        | GreeterAuthVisualState::StartingSession { .. } => r.success,
        GreeterAuthVisualState::Error { .. } => r.error,
        GreeterAuthVisualState::TypingVisible { .. } => r.secondary,
        GreeterAuthVisualState::TypingSecret { .. } | GreeterAuthVisualState::Idle { .. } => {
            r.accent
        }
    };
    let label = status_badge_label(locale, focus, auth_state);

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
    let box_w = dot_r * 2.0 + gap + f64::from(tw) + pad_x * 2.0;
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
) -> Result<f64, RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(weight);
    desc.set_absolute_size(font_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_width((560.0 * s * f64::from(pango::SCALE)).round() as i32);
    layout.set_ellipsize(EllipsizeMode::End);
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
    Ok(bh)
}

#[allow(clippy::too_many_arguments)]
fn draw_selector_pill(
    cr: &Context,
    rect: HitRect,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    mono_stack: &str,
    label: &str,
    keycap: Option<&str>,
    is_focused: bool,
    is_hovered: bool,
    is_user_icon: bool,
) -> Result<(), RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let radius = pill_corner_radius(theme, rect.h, s);

    // Subtle elevation shadow calibrated to `theme.elevation.shadow_alpha`.
    let shadow_a = if dark {
        (f64::from(theme.elevation.shadow_alpha) * 0.40).clamp(0.10, 0.22)
    } else {
        (f64::from(theme.elevation.shadow_alpha) * 0.16).clamp(0.04, 0.10)
    };
    rounded_rect(
        cr,
        rect.x - 1.5 * s,
        rect.y + 3.0 * s,
        rect.w + 3.0 * s,
        rect.h + 2.0 * s,
        radius + 1.5 * s,
    );
    set_rgb_alpha(cr, Rgb::BLACK, shadow_a);
    cr.fill()?;

    // Spatial Glass frosted card surface + 1px Liquid Glass specular top rim.
    rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, radius);
    let tier = if is_focused || is_hovered { 0.96 } else { 0.84 };
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, tier, true));
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, rect.x, rect.y, rect.w, rect.h, radius, s, dark)?;

    let (border_rgb, border_alpha, border_w) = if is_focused {
        (r.accent, 0.96, 1.8 * s)
    } else if is_hovered {
        (r.accent.mix(r.hairline_strong, 0.35), 0.88, 1.4 * s)
    } else {
        (r.hairline_strong, 0.58, f64::from(theme.geometry.border_width_px.max(1)) * s)
    };
    rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, radius);
    cr.set_line_width(border_w.max(1.0));
    set_rgb_alpha(cr, border_rgb, border_alpha);
    cr.stroke()?;

    // Left vector glyph
    let icon_cx = rect.x + (20.0 * s).round();
    let icon_cy = rect.y + rect.h * 0.5;
    let icon_rgb = if is_focused || is_hovered {
        r.accent.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
    } else {
        r.ink_secondary.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
    };
    if is_user_icon {
        draw_vector_user_icon(cr, icon_cx, icon_cy, s, icon_rgb, 0.94)?;
    } else {
        draw_vector_desktop_icon(cr, icon_cx, icon_cy, s, icon_rgb, 0.94)?;
    }

    // Optional right-side miniature keycap (`F2` / `Tab` / `F3`) aligned to `control_radius_px`.
    let mut right_reserve = (14.0 * s).round();
    if let Some(kc) = keycap {
        let kc_w = (26.0 * s * fs.clamp(0.95, 1.15)).round();
        let kc_h = (20.0 * s * fs.clamp(0.95, 1.15)).round();
        let kc_x = rect.x + rect.w - kc_w - (10.0 * s).round();
        let kc_y = (icon_cy - kc_h * 0.5).round();
        let kc_r = control_corner_radius(theme, kc_h, s);
        rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, kc_r);
        set_rgb_alpha(cr, r.surface_high, 0.84);
        cr.fill()?;
        draw_liquid_glass_specular_rim(cr, kc_x, kc_y, kc_w, kc_h, kc_r, s, dark)?;

        rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, kc_r);
        cr.set_line_width((0.9 * s).max(1.0));
        set_rgb_alpha(cr, r.hairline_strong, 0.55);
        cr.stroke()?;

        let kc_fg = r
            .ink_secondary
            .enforce_contrast(pole, r.surface_high, WCAG_AA_NORMAL);
        draw_vertically_centered_text(
            cr,
            kc_x + kc_w * 0.5,
            kc_y,
            kc_h,
            kc,
            mono_stack,
            (10.0 * s * fs.clamp(0.90, 1.15)).round(),
            Weight::Bold,
            true,
            0.0,
            kc_fg,
            0.92,
            dark,
        );
        right_reserve = kc_w + (18.0 * s).round();
    }

    // Main label text (ellipsized cleanly inside remaining width)
    let text_x = rect.x + (36.0 * s).round();
    let max_text_w = (rect.w - (36.0 * s).round() - right_reserve).max(24.0 * s);
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(if is_focused {
        Weight::Semibold
    } else {
        Weight::Medium
    });
    desc.set_absolute_size((13.0 * s * fs).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_width((max_text_w * f64::from(pango::SCALE)).round() as i32);
    layout.set_ellipsize(EllipsizeMode::End);
    layout.set_text(label);

    let (tw, th) = layout.pixel_size();
    let ty = (rect.y + (rect.h - f64::from(th)) * 0.5).round();
    let label_rgb = r.ink.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    set_rgb_alpha(cr, label_rgb, if is_focused { 1.0 } else { 0.94 });
    cr.move_to(text_x, ty);
    show_pango_layout(cr, &layout);

    if is_focused {
        let caret_x = (text_x + f64::from(tw) + 2.0 * s).min(rect.x + rect.w - right_reserve);
        let caret_h = (15.0 * s * fs.clamp(0.95, 1.15)).round();
        let caret_y = (icon_cy - caret_h * 0.5).round();
        set_rgb_alpha(cr, r.accent, 0.95);
        cr.rectangle(caret_x, caret_y, (1.8 * s).max(1.5), caret_h);
        cr.fill()?;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_password_capsule(
    cr: &Context,
    rect: HitRect,
    s: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    focus: GreeterFocus,
    hovered: Option<HoveredTarget>,
    auth_state: &GreeterAuthVisualState<'_>,
    sans_stack: &str,
    mono_stack: &str,
) -> Result<HitRect, RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let x = rect.x;
    let y = rect.y;
    let w = rect.w;
    let h = rect.h;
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
            GreeterAuthVisualState::Verifying { .. }
            | GreeterAuthVisualState::StartingSession { .. } => r.success,
            GreeterAuthVisualState::Error { .. } => r.error,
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

    let capsule_hovered = matches!(
        hovered,
        Some(HoveredTarget::InputCapsule | HoveredTarget::SubmitButton)
    );
    let (ring_color, ring_alpha, ring_width) = match auth_state {
        GreeterAuthVisualState::Idle { breath_phase } => {
            if focus == GreeterFocus::Username {
                (r.hairline_strong, 0.52, 1.1 * s)
            } else {
                let pulse = 0.5 + 0.5 * (breath_phase * TAU).sin();
                let base_mix = if capsule_hovered { 0.45 } else { 0.22 };
                let mixed = r.hairline_strong.mix(r.accent, base_mix + 0.25 * pulse);
                (mixed, 0.72 + 0.18 * pulse, 1.3 * s)
            }
        }
        GreeterAuthVisualState::TypingSecret { .. }
        | GreeterAuthVisualState::TypingVisible { .. } => (r.accent, 0.95, 1.8 * s),
        GreeterAuthVisualState::Verifying { spinner_phase, .. }
        | GreeterAuthVisualState::StartingSession { spinner_phase } => {
            let v_pulse = verifying_pulse_factor(*spinner_phase, theme.reduced_motion);
            let col = r.accent.mix(r.success, 0.50 + 0.50 * v_pulse);
            (col, 0.80 + 0.20 * v_pulse, (1.8 + 0.5 * v_pulse) * s)
        }
        GreeterAuthVisualState::Error { .. } => (r.error, 0.98, 2.0 * s),
    };

    if let GreeterAuthVisualState::Verifying { spinner_phase, .. }
    | GreeterAuthVisualState::StartingSession { spinner_phase } = auth_state
    {
        let v_pulse = verifying_pulse_factor(*spinner_phase, theme.reduced_motion);
        rounded_rect(cr, x, y, w, h, radius);
        cr.set_line_width((4.5 + 2.5 * v_pulse) * s);
        set_rgb_alpha(cr, r.success, 0.08 + 0.16 * v_pulse);
        cr.stroke()?;
    } else if matches!(auth_state, GreeterAuthVisualState::Error { .. }) {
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
        GreeterAuthVisualState::Verifying { spinner_phase, .. }
        | GreeterAuthVisualState::StartingSession { spinner_phase } => {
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
        GreeterAuthVisualState::Error { .. } => {
            cr.arc(icon_cx, icon_cy, (12.0 * s).round(), 0.0, TAU);
            set_rgb_alpha(cr, r.error, 0.16);
            cr.fill()?;
            draw_vector_padlock(cr, icon_cx, icon_cy, s, r.error, 0.96)?;
        }
        GreeterAuthVisualState::TypingSecret { .. } => {
            draw_vector_padlock(cr, icon_cx, icon_cy, s, r.accent, 0.95)?;
        }
        GreeterAuthVisualState::TypingVisible { .. } => {
            draw_vector_key_prompt_icon(cr, icon_cx, icon_cy, s, r.accent, 0.95)?;
        }
        GreeterAuthVisualState::Idle { .. } => {
            draw_vector_padlock(cr, icon_cx, icon_cy, s, r.ink_muted, 0.78)?;
        }
    }

    let mut submit_rect = HitRect::default();

    match auth_state {
        GreeterAuthVisualState::Idle { .. } => {
            let fg = r.ink_muted.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                x + w * 0.5 + (6.0 * s),
                y,
                h,
                capsule_idle_placeholder(locale, focus),
                sans_stack,
                (14.0 * s * fs).round(),
                Weight::Medium,
                false,
                0.2 * s,
                fg,
                0.90,
                dark,
            );
        }
        GreeterAuthVisualState::Verifying { .. } => {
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
                dark,
            );
        }
        GreeterAuthVisualState::StartingSession { .. } => {
            let fg = r.success.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                x + w * 0.5 + (8.0 * s),
                y,
                h,
                capsule_starting_label(locale),
                sans_stack,
                (14.0 * s * fs).round(),
                Weight::Semibold,
                false,
                0.2 * s,
                fg,
                0.96,
                dark,
            );
        }
        GreeterAuthVisualState::Error { .. } => {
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
                dark,
            );
        }
        GreeterAuthVisualState::TypingVisible { prompt, text } => {
            let show_text = if text.is_empty() {
                if !prompt.trim().is_empty() {
                    prompt.trim()
                } else {
                    tr(locale, "输入验证信息", "Enter verification response")
                }
            } else {
                text
            };
            let is_placeholder = text.is_empty();
            let usable_left = x + (52.0 * s);
            let usable_w = (w - (108.0 * s)).max(40.0 * s);

            let layout = create_pango_layout(cr);
            let mut desc = FontDescription::new();
            desc.set_family(if is_placeholder {
                sans_stack
            } else {
                mono_stack
            });
            desc.set_weight(Weight::Medium);
            desc.set_absolute_size((14.5 * s * fs).round() * f64::from(pango::SCALE));
            layout.set_font_description(Some(&desc));
            layout.set_width((usable_w * f64::from(pango::SCALE)).round() as i32);
            layout.set_ellipsize(EllipsizeMode::Start);
            layout.set_text(show_text);

            let (tw, th) = layout.pixel_size();
            let ty = (y + (h - f64::from(th)) * 0.5).round();
            let text_rgb = if is_placeholder {
                r.ink_muted.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
            } else {
                r.ink.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
            };
            set_rgb_alpha(cr, text_rgb, if is_placeholder { 0.88 } else { 0.98 });
            cr.move_to(usable_left, ty);
            show_pango_layout(cr, &layout);

            if !is_placeholder {
                let caret_x = (usable_left + f64::from(tw) + 2.0 * s).min(usable_left + usable_w);
                let caret_h = (18.0 * s * fs.clamp(0.95, 1.15)).round();
                set_rgb_alpha(cr, r.accent, 0.95);
                cr.rectangle(caret_x, (icon_cy - caret_h * 0.5).round(), (2.0 * s).max(1.5), caret_h);
                cr.fill()?;
            }

            submit_rect = draw_submit_keycap(
                cr,
                x,
                w,
                icon_cy,
                s,
                theme,
                mono_stack,
                hovered == Some(HoveredTarget::SubmitButton),
            )?;
        }
        GreeterAuthVisualState::TypingSecret { char_count } => {
            let visible_dots = (*char_count).clamp(1, 14);
            let dot_r = 4.0 * s;
            let usable_left = x + (52.0 * s);
            let usable_right = x + w - (88.0 * s);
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
                    x + w - (64.0 * s),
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
                    dark,
                );
            }

            submit_rect = draw_submit_keycap(
                cr,
                x,
                w,
                icon_cy,
                s,
                theme,
                mono_stack,
                hovered == Some(HoveredTarget::SubmitButton),
            )?;
        }
    }

    Ok(submit_rect)
}

#[allow(clippy::too_many_arguments)]
fn draw_submit_keycap(
    cr: &Context,
    capsule_x: f64,
    capsule_w: f64,
    icon_cy: f64,
    s: f64,
    theme: &ResolvedTheme,
    mono_stack: &str,
    is_hovered: bool,
) -> Result<HitRect, RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let kc_w = (28.0 * s * fs.clamp(0.95, 1.15)).round();
    let kc_h = (26.0 * s * fs.clamp(0.95, 1.15)).round();
    let kc_x = capsule_x + capsule_w - kc_w - (15.0 * s).round();
    let kc_y = (icon_cy - kc_h * 0.5).round();
    let kc_r = control_corner_radius(theme, kc_h, s);
    let bg_rgb = if is_hovered {
        r.accent
    } else {
        r.accent_container
    };
    rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, kc_r);
    set_rgb_alpha(cr, bg_rgb, 0.94);
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, kc_x, kc_y, kc_w, kc_h, kc_r, s, dark)?;

    rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, kc_r);
    cr.set_line_width((1.0 * s).max(1.0));
    set_rgb_alpha(cr, r.accent, if is_hovered { 0.95 } else { 0.55 });
    cr.stroke()?;

    let fg_seed = if is_hovered {
        r.on_accent
    } else {
        r.on_accent_container
    };
    let fg_rgb = fg_seed.enforce_contrast(pole, bg_rgb, WCAG_AA_NORMAL);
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
        fg_rgb,
        0.96,
        dark,
    );

    Ok(HitRect {
        x: kc_x,
        y: kc_y,
        w: kc_w,
        h: kc_h,
    })
}

#[allow(clippy::too_many_arguments)]
fn draw_footer_hint_pill(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    vs: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    text: &str,
) -> Result<f64, RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Medium);
    desc.set_absolute_size((13.0 * vs * fs).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    let attrs = AttrList::new();
    attrs.insert(AttrFontFeatures::new("tnum=1, zero=1"));
    attrs.insert(AttrInt::new_letter_spacing(
        (0.35 * s * f64::from(pango::SCALE)) as i32,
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
    Ok(box_h)
}

#[allow(clippy::too_many_arguments)]
fn draw_power_action_pill(
    cr: &Context,
    right_edge: f64,
    top_y: f64,
    box_h: f64,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    label: &str,
    action: PowerAction,
    is_hovered: bool,
    is_armed: bool,
) -> Result<HitRect, RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(if is_armed {
        Weight::Semibold
    } else {
        Weight::Medium
    });
    desc.set_absolute_size((12.5 * s * fs).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_text(label);

    let (tw, th) = layout.pixel_size();
    let pad_x = (13.0 * s).round();
    let icon_w = (14.0 * s).round();
    let gap = (7.0 * s).round();
    let bw = pad_x * 2.0 + icon_w + gap + f64::from(tw);
    let bx = (right_edge - bw).round();

    let tint = match action {
        PowerAction::Reboot => r.warning,
        PowerAction::PowerOff => r.error,
    };

    let radius = pill_corner_radius(theme, box_h, s);
    let base_tier = if is_armed || is_hovered { 0.96 } else { 0.68 };
    let armed_tint_alpha = if dark { 0.22 } else { 0.14 };
    rounded_rect(cr, bx, top_y, bw, box_h, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, base_tier, true));
    cr.fill_preserve()?;
    if is_armed {
        set_rgb_alpha(cr, tint, armed_tint_alpha);
        cr.fill()?;
    } else {
        cr.new_path();
    }
    draw_liquid_glass_specular_rim(cr, bx, top_y, bw, box_h, radius, s, dark)?;

    rounded_rect(cr, bx, top_y, bw, box_h, radius);
    cr.set_line_width(
        if is_armed {
            1.5 * s
        } else {
            f64::from(theme.geometry.border_width_px.max(1)) * s
        }
        .max(1.0),
    );
    if is_armed {
        set_rgb_alpha(cr, tint, 0.95);
    } else if is_hovered {
        set_rgb_alpha(cr, tint, 0.72);
    } else {
        set_rgb_alpha(cr, r.hairline_strong, 0.55);
    }
    cr.stroke()?;

    let surface_ref = if is_armed {
        r.surface_card.mix(tint, armed_tint_alpha)
    } else {
        r.surface_card
    };
    let icon_cx = bx + pad_x + icon_w * 0.5;
    let icon_cy = top_y + box_h * 0.5;
    let fg = if is_armed || is_hovered {
        tint.enforce_contrast(pole, surface_ref, WCAG_AA_NORMAL)
    } else {
        r.ink_secondary.enforce_contrast(pole, surface_ref, WCAG_AA_NORMAL)
    };
    match action {
        PowerAction::Reboot => draw_vector_reboot_icon(cr, icon_cx, icon_cy, s, fg, 0.94)?,
        PowerAction::PowerOff => draw_vector_power_icon(cr, icon_cx, icon_cy, s, fg, 0.94)?,
    }

    let text_color = if is_armed || is_hovered {
        r.ink.enforce_contrast(pole, surface_ref, WCAG_AA_NORMAL)
    } else {
        r.ink_secondary.enforce_contrast(pole, surface_ref, WCAG_AA_NORMAL)
    };
    set_rgb_alpha(cr, text_color, 0.95);
    cr.move_to(
        bx + pad_x + icon_w + gap,
        (top_y + (box_h - f64::from(th)) * 0.5).round(),
    );
    show_pango_layout(cr, &layout);

    Ok(HitRect {
        x: bx,
        y: top_y,
        w: bw,
        h: box_h,
    })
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

fn draw_vector_key_prompt_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    cr.set_line_width((1.7 * s).max(1.2));
    set_rgb_alpha(cr, color, alpha);
    let r = 4.2 * s;
    cr.new_sub_path();
    cr.arc(cx - 3.2 * s, cy, r, 0.0, TAU);
    cr.stroke()?;
    cr.move_to(cx + 1.0 * s, cy);
    cr.line_to(cx + 8.0 * s, cy);
    cr.move_to(cx + 5.0 * s, cy);
    cr.line_to(cx + 5.0 * s, cy + 3.2 * s);
    cr.move_to(cx + 8.0 * s, cy);
    cr.line_to(cx + 8.0 * s, cy + 3.2 * s);
    cr.stroke()?;
    Ok(())
}

fn draw_vector_user_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    cr.set_line_width((1.5 * s).max(1.1));
    set_rgb_alpha(cr, color, alpha);
    let head_r = 3.2 * s;
    cr.new_sub_path();
    cr.arc(cx, cy - 3.0 * s, head_r, 0.0, TAU);
    cr.stroke()?;
    cr.new_sub_path();
    cr.arc(cx, cy + 6.5 * s, 6.2 * s, 1.15 * PI, 1.85 * PI);
    cr.stroke()?;
    Ok(())
}

fn draw_vector_desktop_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    cr.set_line_width((1.45 * s).max(1.1));
    set_rgb_alpha(cr, color, alpha);
    let mw = (13.0 * s).round();
    let mh = (9.5 * s).round();
    let mx = (cx - mw * 0.5).round();
    let my = (cy - mh * 0.5 - 1.5 * s).round();
    rounded_rect(cr, mx, my, mw, mh, (1.8 * s).round());
    cr.stroke()?;
    cr.move_to(cx, my + mh);
    cr.line_to(cx, my + mh + 2.8 * s);
    cr.move_to(cx - 4.0 * s, my + mh + 2.8 * s);
    cr.line_to(cx + 4.0 * s, my + mh + 2.8 * s);
    cr.stroke()?;
    Ok(())
}

fn draw_vector_reboot_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    cr.set_line_width((1.55 * s).max(1.1));
    set_rgb_alpha(cr, color, alpha);
    let rad = 5.2 * s;
    cr.new_sub_path();
    cr.arc(cx, cy, rad, -0.35 * PI, 1.35 * PI);
    cr.stroke()?;
    let tip_x = cx + rad * (-0.35 * PI).cos();
    let tip_y = cy + rad * (-0.35 * PI).sin();
    cr.move_to(tip_x - 3.5 * s, tip_y - 0.5 * s);
    cr.line_to(tip_x, tip_y);
    cr.line_to(tip_x - 0.5 * s, tip_y - 3.6 * s);
    cr.stroke()?;
    Ok(())
}

fn draw_vector_power_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    cr.set_line_width((1.55 * s).max(1.1));
    set_rgb_alpha(cr, color, alpha);
    let rad = 5.2 * s;
    cr.new_sub_path();
    cr.arc(cx, cy, rad, -0.30 * PI, 1.30 * PI);
    cr.stroke()?;
    cr.move_to(cx, cy - rad - 1.2 * s);
    cr.line_to(cx, cy - 0.6 * s);
    cr.stroke()?;
    Ok(())
}

/// Paint a complete 4K frosted-glass greeter frame onto `cr` using pre-built `backdrop`,
/// returning exact physical-pixel hit regions for pointer interaction.
pub fn paint_greeter_frame(
    cr: &Context,
    backdrop: &GreeterBackdropCache,
    params: &GreeterFrameParams<'_>,
) -> Result<GreeterHitMap, RenderError> {
    let (pw, ph) = backdrop.dimensions();
    let w = f64::from(pw);
    let h = f64::from(ph);
    let s = params.scale_factor.clamp(0.75, 4.0);
    let theme = params.theme;
    let locale = params.locale;
    let r = &theme.roles;
    let dark = theme.mode.is_dark();

    // 1. O(1) blit of pre-blurred & triangular-dithered backdrop.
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

    let vs = greeter_optical_scale(h, s);
    draw_top_corner_captions(cr, w, s, vs, theme, locale, &sans_stack);
    let default_right_edge = w - (32.0 * s).round() - (12.0 * s).round();
    let (layout_right_edge, layout_center_y) = if let Some(battery) = params.battery {
        let (bat_left_x, bat_cy) = draw_battery_badge(cr, w, s, theme, &sans_stack, battery)?;
        (bat_left_x - (8.0 * s).round(), Some(bat_cy))
    } else {
        (default_right_edge, None)
    };
    if let Some(layout_tag) = params.layout_short_name
        && !layout_tag.trim().is_empty()
    {
        draw_layout_short_pill(
            cr,
            layout_right_edge,
            layout_center_y,
            s,
            theme,
            &sans_stack,
            layout_tag.trim(),
        )?;
    }

    // Soft readability scrim halos over bright wallpapers.
    let scrim_rgb = if dark {
        r.surface_sunken
    } else {
        r.surface_card
    };
    draw_contrast_scrim_halo(
        cr,
        center_x,
        (h * 0.255).round(),
        (320.0 * s).round(),
        scrim_rgb,
        if dark { 0.40 } else { 0.34 },
    )?;
    draw_contrast_scrim_halo(
        cr,
        center_x,
        (h * 0.67).round(),
        (330.0 * s).round(),
        scrim_rgb,
        if dark { 0.40 } else { 0.32 },
    )?;

    // 2. Upper-Center Hero Clock & Strict Single-Language Date Block.
    let fs = theme_font_scale(theme);
    let fs_hero = hero_font_scale(theme);
    let overline_y = (h * 0.145).round();
    draw_status_overline_badge(
        cr,
        center_x,
        overline_y,
        s,
        theme,
        locale,
        params.focus,
        &params.auth_state,
        &sans_stack,
    );

    let clock_px = (124.0 * vs * fs_hero).round();
    let clock_y = overline_y + (36.0 * s * fs.clamp(0.95, 1.2)).round();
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
    let (_, date_h) = draw_centered_text_inner(
        cr,
        center_x,
        date_y,
        None,
        &params.clock.date_subtitle,
        &sans_stack,
        (19.0 * vs * fs).round(),
        Weight::Medium,
        true,
        true,
        0.8 * s,
        0.0,
        r.ink_secondary,
        0.94,
        if dark { 0.30 } else { 0.20 },
        dark,
    );

    let rule_w = (56.0 * s).round();
    let rule_h = (2.0 * s).round().max(2.0);
    let rule_y = date_y + date_h + (16.0 * s).round();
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

    // 3. Lower-Center Identity / Session Selector Row + Input Capsule.
    let capsule_w = (456.0 * s).round().min(w - (64.0 * s).round());
    let capsule_h = (58.0 * s * fs.clamp(0.95, 1.18)).round();
    let shake_dx = match params.auth_state {
        GreeterAuthVisualState::Error {
            shake_offset_px, ..
        } => (shake_offset_px * s).round(),
        _ => 0.0,
    };
    let capsule_y = (h * 0.675).round();
    let capsule_x = (center_x - capsule_w * 0.5 + shake_dx).round();
    let capsule_rect = HitRect {
        x: capsule_x,
        y: capsule_y,
        w: capsule_w,
        h: capsule_h,
    };

    // Place selector row cleanly above the banner/capsule zone.
    let selector_gap = (12.0 * s).round();
    let selector_h = (42.0 * s * fs.clamp(0.95, 1.18)).round();
    let half_w = ((capsule_w - selector_gap) * 0.5).floor();
    let base_selector_y =
        (capsule_y - selector_h - (54.0 * s).round()).max(rule_y + (16.0 * s).round());
    let selector_left = (center_x - capsule_w * 0.5).round();

    let user_rect = HitRect {
        x: selector_left,
        y: base_selector_y,
        w: half_w,
        h: selector_h,
    };
    let session_rect = HitRect {
        x: selector_left + half_w + selector_gap,
        y: base_selector_y,
        w: capsule_w - half_w - selector_gap,
        h: selector_h,
    };

    let user_label = if params.focus == GreeterFocus::Username {
        params.username.to_string()
    } else if params.username.trim().is_empty() {
        tr(locale, "输入用户名", "Enter Username").to_string()
    } else {
        format!("@{}", params.username)
    };
    let user_keycap = if params.multiple_users {
        Some("F3")
    } else {
        Some("Tab")
    };
    draw_selector_pill(
        cr,
        user_rect,
        s,
        theme,
        &sans_stack,
        &mono_stack,
        &user_label,
        user_keycap,
        params.focus == GreeterFocus::Username,
        params.hovered == Some(HoveredTarget::UserPill),
        true,
    )?;

    let session_display = match params.session_kind {
        SessionKind::X11 => format!("{} (X11)", params.session_name),
        SessionKind::Wayland | SessionKind::Custom => params.session_name.to_string(),
    };
    let session_keycap = Some("F2");
    let _ = params.multiple_sessions;
    draw_selector_pill(
        cr,
        session_rect,
        s,
        theme,
        &sans_stack,
        &mono_stack,
        &session_display,
        session_keycap,
        false,
        params.hovered == Some(HoveredTarget::SessionPill),
        false,
    )?;

    // Optional banner directly above the input capsule (PAM challenge/info/error or CapsLock).
    let mut banner_bottom = capsule_y - (10.0 * s).round();
    if params.caps_lock_active {
        let est_h = (30.0 * s * fs.clamp(0.95, 1.18)).round();
        let bh = draw_frosted_status_badge(
            cr,
            center_x,
            banner_bottom - est_h,
            s,
            theme,
            &sans_stack,
            capslock_badge_label(locale),
            (12.0 * s * fs).round(),
            Weight::Bold,
            r.warning,
            if dark { 0.24 } else { 0.12 },
            1.25 * s,
            if dark { 0.94 } else { 0.82 },
        )?;
        banner_bottom -= bh + (8.0 * s).round();
    }

    if let Some(banner) = &params.pam_banner
        && !banner.message.trim().is_empty()
    {
        let tint = match banner.kind {
            AuthMessageType::Error => r.error,
            AuthMessageType::Info => r.accent,
            AuthMessageType::Visible | AuthMessageType::Secret => r.secondary,
        };
        let est_h = (30.0 * s * fs.clamp(0.95, 1.18)).round();
        let top_y = (banner_bottom - est_h).max(base_selector_y + selector_h + (6.0 * s).round());
        draw_frosted_status_badge(
            cr,
            center_x,
            top_y,
            s,
            theme,
            &sans_stack,
            banner.message.trim(),
            (12.5 * s * fs).round(),
            Weight::Semibold,
            tint,
            if dark { 0.18 } else { 0.12 },
            1.1 * s,
            if dark { 0.88 } else { 0.80 },
        )?;
    }

    let submit_rect = draw_password_capsule(
        cr,
        capsule_rect,
        s,
        theme,
        locale,
        params.focus,
        params.hovered,
        &params.auth_state,
        &sans_stack,
        &mono_stack,
    )?;

    // Feedback pill directly beneath the capsule (power confirm takes visual precedence over error).
    let feedback_y = capsule_y + capsule_h + (14.0 * s).round();
    if let Some(action) = params.pending_power_confirm {
        let tint = match action {
            PowerAction::Reboot => r.warning,
            PowerAction::PowerOff => r.error,
        };
        draw_frosted_status_badge(
            cr,
            center_x,
            feedback_y,
            s,
            theme,
            &sans_stack,
            power_confirm_banner_label(locale, action),
            (12.5 * s * fs).round(),
            Weight::Semibold,
            tint,
            if dark { 0.20 } else { 0.12 },
            1.2 * s,
            if dark { 0.92 } else { 0.84 },
        )?;
    } else if let GreeterAuthVisualState::Error {
        failed_attempts,
        detail,
        ..
    } = params.auth_state
    {
        let err_msg = error_feedback_message(locale, failed_attempts, detail);
        draw_frosted_status_badge(
            cr,
            center_x,
            feedback_y,
            s,
            theme,
            &sans_stack,
            &err_msg,
            (13.0 * s * fs).round(),
            Weight::Semibold,
            r.error,
            0.12,
            1.0 * s,
            if dark { 0.90 } else { 0.82 },
        )?;
    }

    // 4. Bottom Frosted Hint Pill + Right-Aligned Reboot / Power Off Action Pills.
    let footer_y = (h * 0.875).round();
    let footer_h = draw_footer_hint_pill(
        cr,
        center_x,
        footer_y,
        s,
        vs,
        theme,
        &sans_stack,
        footer_hint_label(locale),
    )?;

    let margin = (32.0 * s).round();
    let power_right_edge = w - margin - (12.0 * s).round();
    let poweroff_rect = draw_power_action_pill(
        cr,
        power_right_edge,
        footer_y,
        footer_h,
        s,
        theme,
        &sans_stack,
        poweroff_button_label(locale),
        PowerAction::PowerOff,
        params.hovered == Some(HoveredTarget::PowerOffPill),
        params.pending_power_confirm == Some(PowerAction::PowerOff),
    )?;
    let reboot_rect = draw_power_action_pill(
        cr,
        poweroff_rect.x - (10.0 * s).round(),
        footer_y,
        footer_h,
        s,
        theme,
        &sans_stack,
        reboot_button_label(locale),
        PowerAction::Reboot,
        params.hovered == Some(HoveredTarget::RebootPill),
        params.pending_power_confirm == Some(PowerAction::Reboot),
    )?;

    Ok(GreeterHitMap {
        user_pill: user_rect,
        session_pill: session_rect,
        input_capsule: capsule_rect,
        submit_button: submit_rect,
        reboot_pill: reboot_rect,
        poweroff_pill: poweroff_rect,
    })
}

/// Render a greeter frame directly into a pre-allocated Wayland `ARGB8888` byte slice
/// (`stride = phys_width * 4`) and return exact physical-pixel hit regions.
pub fn render_greeter_into_shm_buffer(
    shm_slice: &mut [u8],
    backdrop: &GreeterBackdropCache,
    params: &GreeterFrameParams<'_>,
) -> Result<GreeterHitMap, RenderError> {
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
    // SAFETY: `cairo_image_surface_create_for_data` returns an owned `cairo_surface_t*`.
    let surf = unsafe { ImageSurface::from_raw_full(raw_surf) }?;
    let hit_map = {
        let cr = Context::new(&surf)?;
        paint_greeter_frame(&cr, backdrop, params)?
    };
    surf.flush();
    Ok(hit_map)
}

/// Render an offscreen 4K PNG preview (`--preview-png <path>`) without connecting to Wayland or `greetd`.
pub fn render_greeter_preview_png(
    output_path: &Path,
    phys_width: i32,
    phys_height: i32,
    wallpaper_path: Option<&Path>,
    params: &GreeterFrameParams<'_>,
) -> Result<GreeterHitMap, RenderError> {
    let backdrop = GreeterBackdropCache::build(
        phys_width,
        phys_height,
        params.scale_factor,
        params.theme,
        wallpaper_path,
    )?;
    let surface = ImageSurface::create(Format::ARgb32, phys_width, phys_height)?;
    let hit_map = {
        let cr = Context::new(&surface)?;
        paint_greeter_frame(&cr, &backdrop, params)?
    };
    surface.flush();

    if let Some(parent) = output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let file = File::create(output_path)?;
    let mut writer = BufWriter::new(file);
    surface.write_to_png(&mut writer)?;
    Ok(hit_map)
}

/// Re-export `selandia-lock`'s damped shake helper for the Wayland animation loop.
pub fn compute_error_shake_px(
    elapsed_secs: f64,
    duration_secs: f64,
    reduced_motion: bool,
) -> f64 {
    error_shake_offset_px(elapsed_secs, duration_secs, reduced_motion)
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use selandia_design::{
        ColorMode, EyeCareMode, all_presets, default_preset, validate_single_language_copy,
    };

    use super::*;

    #[test]
    fn every_greeter_copy_string_passes_strict_single_language_validator_across_18_presets() {
        for locale in UiLocale::ALL {
            let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, locale);
            for preset in all_presets() {
                for mode in [ColorMode::Dark, ColorMode::Light] {
                    let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
                    let strings =
                        collect_greeter_copy(locale, &theme, &clock, "alice", "Niri", 2);
                    for s in &strings {
                        assert_eq!(
                            validate_single_language_copy(locale, s),
                            Ok(()),
                            "greeter copy {s:?} violated {locale:?} single-language rule (preset={})",
                            preset.id
                        );
                    }
                    let empty_user_strings =
                        collect_greeter_copy(locale, &theme, &clock, "", "Niri", 0);
                    for s in &empty_user_strings {
                        assert_eq!(
                            validate_single_language_copy(locale, s),
                            Ok(()),
                            "empty-user greeter copy {s:?} violated {locale:?} single-language rule"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn renders_all_greeter_states_and_writes_valid_png_preview_with_hit_regions() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::ZhCn);
        let backdrop = GreeterBackdropCache::build(960, 540, 1.25, &theme, None).unwrap();
        let mut shm = vec![0_u8; 960 * 540 * 4];

        for (focus, state, banner, power) in [
            (
                GreeterFocus::Password,
                GreeterAuthVisualState::Idle { breath_phase: 0.25 },
                None,
                None,
            ),
            (
                GreeterFocus::Username,
                GreeterAuthVisualState::Idle { breath_phase: 0.1 },
                None,
                None,
            ),
            (
                GreeterFocus::Password,
                GreeterAuthVisualState::TypingSecret { char_count: 8 },
                None,
                None,
            ),
            (
                GreeterFocus::Password,
                GreeterAuthVisualState::TypingVisible {
                    prompt: "Verification code:",
                    text: "424242",
                },
                Some(PamBanner {
                    kind: AuthMessageType::Info,
                    message: "Welcome to Selandia Nyx",
                }),
                None,
            ),
            (
                GreeterFocus::Password,
                GreeterAuthVisualState::Verifying {
                    char_count: 8,
                    spinner_phase: 0.4,
                },
                None,
                None,
            ),
            (
                GreeterFocus::Password,
                GreeterAuthVisualState::StartingSession { spinner_phase: 0.7 },
                None,
                None,
            ),
            (
                GreeterFocus::Password,
                GreeterAuthVisualState::Error {
                    failed_attempts: 2,
                    shake_offset_px: -8.0,
                    detail: Some("Authentication failure"),
                },
                None,
                Some(PowerAction::Reboot),
            ),
        ] {
            let params = GreeterFrameParams {
                theme: &theme,
                username: "alice",
                multiple_users: true,
                session_name: "Niri",
                session_kind: SessionKind::Wayland,
                multiple_sessions: true,
                clock: &clock,
                focus,
                auth_state: state,
                pam_banner: banner,
                pending_power_confirm: power,
                hovered: Some(HoveredTarget::SessionPill),
                caps_lock_active: true,
                layout_short_name: Some("EN"),
                battery: Some(BatteryStatus::from_percent(82, false)),
                scale_factor: 1.25,
                locale: UiLocale::ZhCn,
            };
            let hit = render_greeter_into_shm_buffer(&mut shm, &backdrop, &params).unwrap();
            assert_eq!(shm[3], 0xFF);
            assert!(hit.user_pill.w > 40.0 && hit.session_pill.w > 40.0);
            assert!(hit.reboot_pill.w > 30.0 && hit.poweroff_pill.w > 30.0);
            assert_eq!(
                hit.hit_test(
                    hit.session_pill.x + hit.session_pill.w * 0.5,
                    hit.session_pill.y + hit.session_pill.h * 0.5
                ),
                Some(HoveredTarget::SessionPill)
            );
            assert_eq!(
                hit.hit_test(
                    hit.reboot_pill.x + hit.reboot_pill.w * 0.5,
                    hit.reboot_pill.y + hit.reboot_pill.h * 0.5
                ),
                Some(HoveredTarget::RebootPill)
            );
        }

        // Verify PNG preview roundtrip on disk (PNG magic header `\x89PNG\r\n\x1a\n`).
        let png_path = std::env::temp_dir().join(format!(
            "selandia-greeter-preview-{}-{}.png",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let params = GreeterFrameParams {
            theme: &theme,
            username: "alice",
            multiple_users: false,
            session_name: "Niri",
            session_kind: SessionKind::Wayland,
            multiple_sessions: false,
            clock: &clock,
            focus: GreeterFocus::Password,
            auth_state: GreeterAuthVisualState::TypingSecret { char_count: 6 },
            pam_banner: None,
            pending_power_confirm: None,
            hovered: None,
            caps_lock_active: false,
            layout_short_name: None,
            battery: None,
            scale_factor: 1.25,
            locale: UiLocale::EnUs,
        };
        render_greeter_preview_png(&png_path, 960, 540, None, &params).unwrap();
        let bytes = std::fs::read(&png_path).unwrap();
        assert!(bytes.len() > 1024);
        assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n");
        let _ = std::fs::remove_file(&png_path);

        // Prompt-only fallback (`username = ""`) renders cleanly without panics.
        let empty_user_params = GreeterFrameParams {
            username: "",
            focus: GreeterFocus::Username,
            auth_state: GreeterAuthVisualState::Idle { breath_phase: 0.0 },
            ..params
        };
        let empty_hit =
            render_greeter_into_shm_buffer(&mut shm, &backdrop, &empty_user_params).unwrap();
        assert!(empty_hit.user_pill.w > 40.0);
    }

    #[test]
    fn spatial_glass_geometry_font_scale_elevation_and_light_shadow_polarity_match_lockscreen() {
        use selandia_design::CornerProfile;

        for profile in CornerProfile::ALL {
            let theme = default_preset()
                .resolve_with_overrides(
                    ColorMode::Light,
                    EyeCareMode::Comfort,
                    false,
                    Some(0.76),
                    Some(1.25),
                )
                .with_corner_profile(profile);

            let pill_r = pill_corner_radius(&theme, 42.0, 1.0);
            let cap_r = capsule_corner_radius(&theme, 58.0, 1.0);
            let ctrl_r = control_corner_radius(&theme, 26.0, 1.0);
            assert!(
                (ctrl_r - f64::from(theme.geometry.control_radius_px)).abs() < 1e-6,
                "greeter keycap radius must follow theme.geometry.control_radius_px for {profile:?}"
            );
            if profile == CornerProfile::SoftTactile {
                assert!((pill_r - 21.0).abs() < 1e-6);
                assert!((cap_r - 29.0).abs() < 1e-6);
            } else {
                assert!((pill_r - f64::from(theme.geometry.pill_radius_px)).abs() < 1e-6);
                assert!((cap_r - f64::from(theme.geometry.card_radius_px)).abs() < 1e-6);
            }

            // Verify Light-mode rendering with unblurred wallpaper + armed power action + hover.
            let mut unblurred = theme;
            unblurred.elevation.niri_blur_enabled = false;
            let wp = Pixbuf::new(Colorspace::Rgb, false, 8, 64, 64).unwrap();
            wp.fill(0xEEF2_F7FF);
            let backdrop =
                GreeterBackdropCache::build_with_pixbuf(960, 540, 1.0, &unblurred, Some(&wp))
                    .unwrap();
            let clock =
                ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::ZhCn);
            let mut shm = vec![0_u8; 960 * 540 * 4];
            let params = GreeterFrameParams {
                theme: &unblurred,
                username: "alice",
                multiple_users: true,
                session_name: "Niri",
                session_kind: SessionKind::Wayland,
                multiple_sessions: true,
                clock: &clock,
                focus: GreeterFocus::Password,
                auth_state: GreeterAuthVisualState::TypingSecret { char_count: 16 },
                pam_banner: Some(PamBanner {
                    kind: AuthMessageType::Info,
                    message: "Selandia Nyx",
                }),
                pending_power_confirm: Some(PowerAction::PowerOff),
                hovered: Some(HoveredTarget::SubmitButton),
                caps_lock_active: true,
                layout_short_name: Some("US"),
                battery: Some(BatteryStatus::from_percent(18, false)),
                scale_factor: 1.0,
                locale: UiLocale::ZhCn,
            };
            let hit = render_greeter_into_shm_buffer(&mut shm, &backdrop, &params).unwrap();
            assert_eq!(shm[3], 0xFF);
            assert!(hit.user_pill.w > 40.0 && hit.submit_button.w > 20.0);
        }

        // Light mode shadow must cast a luminous white halo, never heavy black shadow.
        let (dark_rgb, _, _) = text_shadow_style(true, 0.42, 124.0).unwrap();
        let (light_rgb, light_alpha, _) = text_shadow_style(false, 0.24, 124.0).unwrap();
        assert_eq!(dark_rgb, Rgb::BLACK);
        assert_eq!(light_rgb, Rgb::WHITE);
        assert!(light_alpha <= 0.42);
    }

    #[test]
    fn renders_with_and_without_battery_badge_and_avoids_layout_pill_overlap() {
        let clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::ZhCn);
        for (mode, battery) in [
            (ColorMode::Dark, BatteryStatus::from_percent(64, true)),
            (ColorMode::Dark, BatteryStatus::from_percent(15, false)),
            (ColorMode::Dark, BatteryStatus::from_percent(100, false)),
            (ColorMode::Light, BatteryStatus::from_percent(48, false)),
        ] {
            let theme = default_preset().resolve(mode, EyeCareMode::Comfort, false);
            let backdrop = GreeterBackdropCache::build(1280, 720, 1.0, &theme, None).unwrap();
            let mut shm_none = vec![0_u8; 1280 * 720 * 4];
            let mut shm_bat = vec![0_u8; 1280 * 720 * 4];

            let base_params = GreeterFrameParams {
                theme: &theme,
                username: "alice",
                multiple_users: false,
                session_name: "Niri",
                session_kind: SessionKind::Wayland,
                multiple_sessions: false,
                clock: &clock,
                focus: GreeterFocus::Password,
                auth_state: GreeterAuthVisualState::Idle { breath_phase: 0.25 },
                pam_banner: None,
                pending_power_confirm: None,
                hovered: None,
                caps_lock_active: false,
                layout_short_name: Some("EN"),
                battery: None,
                scale_factor: 1.0,
                locale: UiLocale::ZhCn,
            };
            render_greeter_into_shm_buffer(&mut shm_none, &backdrop, &base_params).unwrap();

            let bat_params = GreeterFrameParams {
                battery: Some(battery),
                ..base_params
            };
            render_greeter_into_shm_buffer(&mut shm_bat, &backdrop, &bat_params).unwrap();

            assert_ne!(
                shm_none, shm_bat,
                "battery badge ({battery:?}, {mode:?}) must visibly render in top-right corner"
            );
        }

        // Verify the Cairo geometry helper directly: layout pill shifts strictly left of battery badge.
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let surf = ImageSurface::create(Format::ARgb32, 1280, 720).unwrap();
        let cr = Context::new(&surf).unwrap();
        let (bat_left_x, bat_cy) = draw_battery_badge(
            &cr,
            1280.0,
            1.0,
            &theme,
            "sans-serif",
            BatteryStatus::from_percent(88, true),
        )
        .unwrap();
        assert!(bat_left_x > 900.0 && bat_left_x < 1260.0);
        assert!(bat_cy > 32.0 && bat_cy < 120.0);
        draw_layout_short_pill(
            &cr,
            bat_left_x - 8.0,
            Some(bat_cy),
            1.0,
            &theme,
            "sans-serif",
            "ZH",
        )
        .unwrap();
    }
}
