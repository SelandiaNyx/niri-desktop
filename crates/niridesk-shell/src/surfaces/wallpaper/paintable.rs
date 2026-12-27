//! `AdaptedWallpaperPaintable` GSK renderer, procedural backdrop generator, and geometry math.
//!
//! # Responsibilities
//! - Renders `auto`, `cover`, `contain`, `stretch`, and `center` wallpaper framing with optional
//!   GPU-blurred ambient fill underneath letterboxed/pillarboxed media.
//! - Synthesizes a `160×90` architectural theme gradient when no image file is available.
//!
//! # Safety & Invariants
//! - Rejects non-finite and non-positive viewport/media dimensions in both
//!   [`sanitize_wallpaper_rect`] and [`compute_ambient_blur_rect`].

use std::cell::{Cell, RefCell};

use gdk4::subclass::prelude::*;
use gtk4::prelude::*;
use niridesk_design::ResolvedTheme;
use niridesk_sys::{WallpaperDisplayPrefs, WallpaperFitMode, compute_wallpaper_draw_rect};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct AdaptedWallpaperPaintable {
        pub texture: RefCell<Option<gdk4::Texture>>,
        pub display: RefCell<WallpaperDisplayPrefs>,
        pub fallback_bg: RefCell<(f32, f32, f32)>,
        pub is_procedural: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for AdaptedWallpaperPaintable {
        const NAME: &'static str = "NiriDeskAdaptedWallpaperPaintable";
        type Type = super::AdaptedWallpaperPaintable;
        type Interfaces = (gdk4::Paintable,);
    }

    impl ObjectImpl for AdaptedWallpaperPaintable {}

    impl PaintableImpl for AdaptedWallpaperPaintable {
        fn flags(&self) -> gdk4::PaintableFlags {
            gdk4::PaintableFlags::empty()
        }

        fn snapshot(&self, gdk_snapshot: &gdk4::Snapshot, width: f64, height: f64) {
            let vw = if width.is_finite() && width > 1.0 {
                width
            } else {
                1.0
            };
            let vh = if height.is_finite() && height > 1.0 {
                height
            } else {
                1.0
            };
            let Ok(snapshot) = gdk_snapshot.clone().downcast::<gtk4::Snapshot>() else {
                return;
            };
            let full_rect = gtk4::graphene::Rect::new(0.0, 0.0, vw as f32, vh as f32);

            let display = self.display.borrow().clone();
            let tex_opt = self.texture.borrow().clone();
            let Some(tex) = tex_opt else {
                let (r, g, b) = *self.fallback_bg.borrow();
                snapshot.append_color(&gdk4::RGBA::new(r, g, b, 1.0), &full_rect);
                return;
            };

            if self.is_procedural.get() {
                snapshot.append_texture(&tex, &full_rect);
                return;
            }

            let mw = f64::from(tex.width().max(1));
            let mh = f64::from(tex.height().max(1));
            let (dx, dy, dw, dh, effective_mode) =
                compute_wallpaper_draw_rect(vw, vh, mw, mh, &display);

            snapshot.push_clip(&full_rect);

            let has_exposed_bars =
                dx > 0.5 || dy > 0.5 || (dx + dw) < (vw - 0.5) || (dy + dh) < (vh - 0.5);
            let (bg_r, bg_g, bg_b) = display.bg_rgb_f32();
            snapshot.append_color(&gdk4::RGBA::new(bg_r, bg_g, bg_b, 1.0), &full_rect);

            // Render a soft GPU-blurred ambient fill underneath letterboxed/pillarboxed wallpapers
            // (zero harsh black bars while keeping 100% of the foreground subject uncropped).
            if display.blur_backdrop
                && has_exposed_bars
                && matches!(effective_mode, WallpaperFitMode::Contain | WallpaperFitMode::Center)
                && let Some((bx, by, bw, bh)) = compute_ambient_blur_rect(vw, vh, mw, mh)
            {
                let blur_rect = gtk4::graphene::Rect::new(bx, by, bw, bh);
                snapshot.push_blur(36.0);
                snapshot.append_texture(&tex, &blur_rect);
                snapshot.pop();
                snapshot.append_color(&gdk4::RGBA::new(bg_r, bg_g, bg_b, 0.36), &full_rect);
            }

            if let Some((rx, ry, rw, rh)) = sanitize_wallpaper_rect(dx, dy, dw, dh) {
                let dst_rect = gtk4::graphene::Rect::new(rx, ry, rw, rh);
                snapshot.append_texture(&tex, &dst_rect);
            }
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct AdaptedWallpaperPaintable(ObjectSubclass<imp::AdaptedWallpaperPaintable>)
        @implements gdk4::Paintable;
}

impl AdaptedWallpaperPaintable {
    pub(super) fn new(
        texture: gdk4::Texture,
        display: WallpaperDisplayPrefs,
        fallback_bg: (f32, f32, f32),
        is_procedural: bool,
    ) -> Self {
        let obj: Self = glib::Object::new();
        let inner = obj.imp();
        *inner.texture.borrow_mut() = Some(texture);
        *inner.display.borrow_mut() = display;
        *inner.fallback_bg.borrow_mut() = fallback_bg;
        inner.is_procedural.set(is_procedural);
        obj
    }

    pub(super) fn set_display(&self, display: WallpaperDisplayPrefs) {
        *self.imp().display.borrow_mut() = display;
        self.invalidate_contents();
    }
}

pub(super) fn theme_fallback_rgb(theme: &ResolvedTheme) -> (f32, f32, f32) {
    let c = theme.roles.surface_sunken;
    (
        f32::from(c.r) / 255.0,
        f32::from(c.g) / 255.0,
        f32::from(c.b) / 255.0,
    )
}

/// Generate a crisp architectural gradient texture (`160×90` bilinearly upscaled by GSK)
/// matching `ResolvedTheme` when running in isolated environments without image files.
pub(super) fn build_procedural_backdrop_texture(theme: &ResolvedTheme) -> gdk4::MemoryTexture {
    let w = 160usize;
    let h = 90usize;
    let stride = w * 4;
    let mut buf = vec![0u8; stride * h];

    let bg = theme.roles.background;
    let sunken = theme.roles.surface_sunken;
    let accent = theme.roles.accent;

    for y in 0..h {
        let ty = (y as f64) / (h as f64);
        for x in 0..w {
            let tx = (x as f64) / (w as f64);
            let glow = ((1.0 - tx) * (1.0 - ty)).powi(2) * 0.16;
            let base = sunken.mix(bg, ty * 0.85).mix(accent, glow);
            let off = y * stride + x * 4;
            // RGBA8
            buf[off] = base.r;
            buf[off + 1] = base.g;
            buf[off + 2] = base.b;
            buf[off + 3] = 255;
        }
    }

    let bytes = glib::Bytes::from_owned(buf);
    gdk4::MemoryTexture::new(
        w as i32,
        h as i32,
        gdk4::MemoryFormat::R8g8b8a8,
        &bytes,
        stride,
    )
}

pub(crate) fn sanitize_wallpaper_rect(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Option<(f32, f32, f32, f32)> {
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return None;
    }
    let rx = x as f32;
    let ry = y as f32;
    let rw = (w as f32).max(1.0);
    let rh = (h as f32).max(1.0);
    // Guard against finite `f64` values exceeding `f32::MAX` overflowing to `±inf` on cast.
    if !rx.is_finite() || !ry.is_finite() || !rw.is_finite() || !rh.is_finite() {
        return None;
    }
    Some((rx, ry, rw, rh))
}

pub(crate) fn compute_ambient_blur_rect(
    vw: f64,
    vh: f64,
    mw: f64,
    mh: f64,
) -> Option<(f32, f32, f32, f32)> {
    if !vw.is_finite()
        || !vh.is_finite()
        || !mw.is_finite()
        || !mh.is_finite()
        || vw <= 0.0
        || vh <= 0.0
        || mw <= 0.0
        || mh <= 0.0
    {
        return None;
    }
    let bg_scale = ((vw / mw).max(vh / mh) * 1.12).clamp(0.01, 256.0);
    let bw = mw * bg_scale;
    let bh = mh * bg_scale;
    let bx = (vw - bw) * 0.5;
    let by = (vh - bh) * 0.5;
    sanitize_wallpaper_rect(bx, by, bw, bh)
}

/// Resolve crossfade duration in milliseconds, delegating sanitization to
/// [`WallpaperDisplayPrefs::clamped_duration`] (`0.0` disables crossfade immediately; negative or
/// non-finite values fall back to `0.6` s / `600` ms; positive values clamp to `120..=1500` ms).
pub(crate) fn resolve_crossfade_duration_ms(
    prefs: &WallpaperDisplayPrefs,
    animate: bool,
    reduced_motion: bool,
) -> u32 {
    if !animate || reduced_motion {
        return 0;
    }
    if prefs.transition.trim().eq_ignore_ascii_case("none") {
        return 0;
    }
    // Delegate to `clamped_duration` so negative/non-finite inputs fall back to 0.6 s and `0.0`
    // (including `-0.0`) returns `0` ms instead of forcing a 120 ms crossfade.
    let seconds = prefs.clamped_duration();
    if seconds == 0.0 {
        return 0;
    }
    (seconds * 1000.0).round().clamp(120.0, 1500.0) as u32
}
