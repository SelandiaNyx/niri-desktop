//! Wallpaper aspect-ratio fit modes, alignment/zoom draw-rect solver, and [`WallpaperDisplayPrefs`].
//!
//! - **What this file owns**: `WallpaperFitMode`, `resolve_effective_fit_mode`,
//!   `compute_wallpaper_draw_rect`, and `WallpaperDisplayPrefs`.
//! - **Explicitly does NOT own**: Playlist/engine structs (`models.rs`) or `wallpaper.json` I/O
//!   (`state_file.rs`).

use serde::{Deserialize, Serialize};

use super::models::default_bool_true;

/// Supported wallpaper display/aspect-ratio adaptation modes across resolutions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperFitMode {
    /// Automatically choose `Cover` when aspect ratios are close (`<= 1.25x` mismatch)
    /// and `Contain` when wildly different (e.g. portrait/square on 16:9) so subjects are never cut off.
    #[default]
    Auto,
    /// Proportional fill covering the entire display edge-to-edge (may crop excess margins).
    Cover,
    /// Proportional fit showing 100% of the wallpaper with no cropping.
    Contain,
    /// Non-proportional stretch filling the exact display bounds.
    Stretch,
    /// Native 1:1 centered size (scaled down proportionally if larger than the display).
    Center,
}

impl WallpaperFitMode {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::Cover,
        Self::Contain,
        Self::Stretch,
        Self::Center,
    ];

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" | "smart" | "adaptive" | "" => Self::Auto,
            "cover" | "fill" | "crop" => Self::Cover,
            "contain" | "fit" | "letterbox" | "inside" => Self::Contain,
            "stretch" | "fill-stretch" | "fill_stretch" | "distort" => Self::Stretch,
            "center" | "original" | "original_center" | "none" | "unscaled" => Self::Center,
            _ => Self::Auto,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cover => "cover",
            Self::Contain => "contain",
            Self::Stretch => "stretch",
            Self::Center => "center",
        }
    }

    /// Corresponding `--scaling` argument for `linux-wallpaperengine`.
    pub const fn as_lwe_scaling(self) -> &'static str {
        match self {
            Self::Auto | Self::Cover => "fill",
            Self::Contain | Self::Center => "fit",
            Self::Stretch => "stretch",
        }
    }
}

/// Resolve `WallpaperFitMode::Auto` against known `(media_w, media_h)` and `(output_w, output_h)`.
///
/// Aspect mismatch threshold `1.25` keeps `16:10` (`1.60`) and `16:9` (`1.78`, mismatch `1.11`)
/// full-bleed `Cover`, while switching portrait (`9:16`, `747x1200`), square (`1:1`), `4:3` (`1.33`),
/// and super-ultrawide (`32:9`) on a `16:9` monitor cleanly to `Contain` so nothing gets chopped off.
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
        if mismatch <= 1.25 {
            WallpaperFitMode::Cover
        } else {
            WallpaperFitMode::Contain
        }
    } else {
        // Safe default when media dimensions are not yet decoded (live video refines via mpv IPC).
        WallpaperFitMode::Contain
    }
}

const MAX_DRAW_DIM: f64 = 1_000_000.0;

fn sanitize_draw_dim(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(1.0, MAX_DRAW_DIM)
    } else {
        1.0
    }
}

/// Compute destination `(x, y, width, height, resolved_mode)` inside `(viewport_w, viewport_h)`
/// matching mpv's `video-align-x` / `video-align-y` (`-1.0` top/left .. `0.0` center .. `+1.0` bottom/right)
/// and linear `zoom` (`0.5..=2.5`).
pub fn compute_wallpaper_draw_rect(
    viewport_w: f64,
    viewport_h: f64,
    media_w: f64,
    media_h: f64,
    display: &WallpaperDisplayPrefs,
) -> (f64, f64, f64, f64, WallpaperFitMode) {
    let vw = sanitize_draw_dim(viewport_w);
    let vh = sanitize_draw_dim(viewport_h);
    let mw = sanitize_draw_dim(media_w);
    let mh = sanitize_draw_dim(media_h);

    let requested = display.fit_mode();
    let effective = resolve_effective_fit_mode(
        requested,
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
    (x, y, draw_w, draw_h, effective)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WallpaperDisplayPrefs {
    #[serde(default = "default_fill_mode")]
    pub mode: String,
    #[serde(default)]
    pub align_x: f64,
    #[serde(default)]
    pub align_y: f64,
    #[serde(default = "default_zoom_1")]
    pub zoom: f64,
    #[serde(default = "default_bool_true")]
    pub blur_backdrop: bool,
    #[serde(default = "default_bg_color")]
    pub bg_color: String,
    #[serde(default = "default_crossfade")]
    pub transition: String,
    /// Crossfade duration in seconds (e.g. `0.6`).
    #[serde(default = "default_duration_0_6")]
    pub duration: f64,
}

fn default_fill_mode() -> String {
    "auto".to_string()
}
fn default_zoom_1() -> f64 {
    1.0
}
fn default_bg_color() -> String {
    "#0b0f14".to_string()
}
fn default_crossfade() -> String {
    "fade".to_string()
}
fn default_duration_0_6() -> f64 {
    0.6
}

impl WallpaperDisplayPrefs {
    pub fn fit_mode(&self) -> WallpaperFitMode {
        WallpaperFitMode::parse(&self.mode)
    }

    pub fn clamped_align_x(&self) -> f64 {
        if self.align_x.is_finite() {
            self.align_x.clamp(-1.0, 1.0)
        } else {
            0.0
        }
    }

    pub fn clamped_align_y(&self) -> f64 {
        if self.align_y.is_finite() {
            self.align_y.clamp(-1.0, 1.0)
        } else {
            0.0
        }
    }

    pub fn clamped_zoom(&self) -> f64 {
        if self.zoom.is_finite() && self.zoom > 0.0 {
            self.zoom.clamp(0.5, 2.5)
        } else {
            1.0
        }
    }

    /// Return sanitized crossfade duration in seconds (`0.0..=5.0`), defaulting non-finite or
    /// negative values to `0.6`.
    pub fn clamped_duration(&self) -> f64 {
        if self.duration.is_finite() && self.duration >= 0.0 {
            self.duration.clamp(0.0, 5.0)
        } else {
            default_duration_0_6()
        }
    }

    /// Return sanitized `#RRGGBB` color string safe for mpv `--background-color` and GTK4 RGBA.
    pub fn sanitized_bg_hex(&self) -> String {
        let trimmed = self.bg_color.trim();
        let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
        if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            format!("#{}", hex.to_ascii_lowercase())
        } else if hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            format!("#{}", hex[2..].to_ascii_lowercase())
        } else {
            default_bg_color()
        }
    }

    /// Parse `sanitized_bg_hex` into `(r, g, b)` normalized `0.0..=1.0`.
    pub fn bg_rgb_f32(&self) -> (f32, f32, f32) {
        let hex = self.sanitized_bg_hex();
        let bytes = &hex.as_bytes()[1..];
        let parse_pair = |lo: usize| -> f32 {
            let s = std::str::from_utf8(&bytes[lo..lo + 2]).unwrap_or("0b");
            f32::from(u8::from_str_radix(s, 16).unwrap_or(11)) / 255.0
        };
        (parse_pair(0), parse_pair(2), parse_pair(4))
    }
}

impl Default for WallpaperDisplayPrefs {
    fn default() -> Self {
        Self {
            mode: default_fill_mode(),
            align_x: 0.0,
            align_y: 0.0,
            zoom: 1.0,
            blur_backdrop: true,
            bg_color: default_bg_color(),
            transition: default_crossfade(),
            duration: 0.6,
        }
    }
}
