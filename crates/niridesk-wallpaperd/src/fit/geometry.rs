//! Viewport fit resolution, destination rectangle math, UV mapping, and fractional scale rounding.
//!
//! Pure geometric helpers matching `niridesk_sys::wallpaper_engine` semantics. Guards against
//! zero/negative viewport, media, or scale values by clamping denominators to `>= 1` / `1e-6`,
//! and falls back to `Contain` when media or output dimensions are unknown under `Auto`.
//! Does not perform color parsing, Wayland calls, or `libmpv` configuration.

use super::{AUTO_FIT_ASPECT_THRESHOLD, FitDisplayOptions, WallpaperFitMode};

/// Resolve `WallpaperFitMode::Auto` against known `(media_w, media_h)` and `(output_w, output_h)`.
///
/// Matches `niridesk_sys::wallpaper_engine::resolve_effective_fit_mode` verbatim:
/// aspect mismatch `<= 1.25` selects `Cover`, larger mismatches select `Contain`.
/// When dimensions are unknown, falls back safely to `Contain`.
pub fn resolve_effective_fit_mode(
    requested: WallpaperFitMode,
    media_dims: Option<(u32, u32)>,
    output_dims: Option<(u32, u32)>,
) -> WallpaperFitMode {
    if requested != WallpaperFitMode::Auto {
        return requested;
    }
    if let (Some((mw, mh)), Some((ow, oh))) = (media_dims, output_dims)
        && mw > 0
        && mh > 0
        && ow > 0
        && oh > 0
    {
        let media_ar = f64::from(mw) / f64::from(mh);
        let out_ar = f64::from(ow) / f64::from(oh);
        let mismatch = (media_ar / out_ar).max(out_ar / media_ar);
        if mismatch <= AUTO_FIT_ASPECT_THRESHOLD {
            WallpaperFitMode::Cover
        } else {
            WallpaperFitMode::Contain
        }
    } else {
        WallpaperFitMode::Contain
    }
}

/// Computed destination rectangle inside a viewport (top-left origin pixel coordinates).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub effective_mode: WallpaperFitMode,
}

impl DrawRect {
    /// Convert this pixel-space draw rectangle inside `(viewport_w, viewport_h)` into
    /// normalized OpenGL ES rectangle parameters `(offset_x, offset_y, scale_x, scale_y)`
    /// suitable for transforming fullscreen UV `[0, 1]^2` into media UV coordinates:
    ///
    /// `media_uv = (screen_uv - offset) / scale`
    /// where `screen_uv` has `(0, 0)` at top-left and `(1, 1)` at bottom-right.
    pub fn to_uv_rect(self, viewport_w: f64, viewport_h: f64) -> [f32; 4] {
        let vw = if viewport_w.is_finite() {
            viewport_w.max(1.0)
        } else {
            1.0
        };
        let vh = if viewport_h.is_finite() {
            viewport_h.max(1.0)
        } else {
            1.0
        };
        [
            (self.x / vw) as f32,
            (self.y / vh) as f32,
            (self.width / vw).max(1e-6) as f32,
            (self.height / vh).max(1e-6) as f32,
        ]
    }
}

/// Compute destination draw rectangle inside `(viewport_w, viewport_h)` matching
/// `niridesk_sys::wallpaper_engine::compute_wallpaper_draw_rect`.
pub fn compute_draw_rect(
    viewport_w: f64,
    viewport_h: f64,
    media_w: f64,
    media_h: f64,
    display: &FitDisplayOptions,
) -> DrawRect {
    let finite_pos = |v: f64| if v.is_finite() { v.max(1.0) } else { 1.0 };
    let vw = finite_pos(viewport_w);
    let vh = finite_pos(viewport_h);
    let mw = finite_pos(media_w);
    let mh = finite_pos(media_h);

    let effective = resolve_effective_fit_mode(
        display.fit_mode,
        Some((mw.round() as u32, mh.round() as u32)),
        Some((vw.round() as u32, vh.round() as u32)),
    );

    let (base_w, base_h) = match effective {
        WallpaperFitMode::Stretch => (vw, vh),
        WallpaperFitMode::Cover | WallpaperFitMode::Auto => {
            let scale = (vw / mw).max(vh / mh);
            (mw * scale, mh * scale)
        }
        WallpaperFitMode::Contain => {
            let scale = (vw / mw).min(vh / mh);
            (mw * scale, mh * scale)
        }
        WallpaperFitMode::Center => {
            let scale = (vw / mw).min(vh / mh).min(1.0);
            (mw * scale, mh * scale)
        }
    };

    let zoom = display.clamped_zoom();
    let draw_w = base_w * zoom;
    let draw_h = base_h * zoom;
    let ax = display.clamped_align_x();
    let ay = display.clamped_align_y();
    let x = (vw - draw_w) * (0.5 + 0.5 * ax);
    let y = (vh - draw_h) * (0.5 + 0.5 * ay);

    DrawRect {
        x,
        y,
        width: draw_w,
        height: draw_h,
        effective_mode: effective,
    }
}

/// Compute physical pixel buffer dimensions from Wayland logical size and fractional scale (`120` = `1.0x`).
///
/// For Niri 4K @ 1.25x (`logical 3072x1728`, `scale_120 = 150`), yields exact `(3840, 2160)`.
pub fn physical_size_from_scale_120(logical_w: u32, logical_h: u32, scale_120: u32) -> (u32, u32) {
    let lw = logical_w.max(1);
    let lh = logical_h.max(1);
    let s = scale_120.max(1);
    let pw = ((u64::from(lw) * u64::from(s) + 60) / 120).max(1) as u32;
    let ph = ((u64::from(lh) * u64::from(s) + 60) / 120).max(1) as u32;
    (pw, ph)
}
