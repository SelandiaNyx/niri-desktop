//! Wallpaper fit-mode math, layer configuration, hardware decoding policy, and
//! viewport transform calculations matching `selandia-sys::wallpaper_engine`.

use serde::{Deserialize, Serialize};

/// Wayland `zwlr_layer_shell_v1` namespace for all wallpaper surfaces.
pub const LAYER_SHELL_NAMESPACE: &str = "selandia-wallpaper";

/// Maximum aspect-ratio mismatch ratio before `WallpaperFitMode::Auto` switches
/// from `Cover` (full-bleed) to `Contain` (letterboxed/pillarboxed).
pub const AUTO_FIT_ASPECT_THRESHOLD: f64 = 1.25;

/// Default solid background hex color (matches `WallpaperDisplayPrefs::default()`).
pub const DEFAULT_BG_HEX: &str = "#0b0f14";

/// Target `zwlr_layer_shell_v1` layer for wallpaper surfaces.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperLayer {
    /// Compositor background layer (`Niri` `place-within-backdrop` / behind overview).
    #[default]
    Background,
    /// Bottom shell layer (just above background, below tiled windows).
    Bottom,
}

impl WallpaperLayer {
    /// Parse a layer name, matching `WallpaperEnginePrefs::sanitized_layer()` semantics.
    /// Defaults to `Background` for `"background"` and `Bottom` for `"bottom"`;
    /// returns `None` for unrecognized values.
    pub fn parse_strict(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "background" | "bg" => Some(Self::Background),
            "bottom" => Some(Self::Bottom),
            _ => None,
        }
    }

    /// Sanitize an arbitrary string to a valid layer (defaults to `Background`).
    pub fn parse_lossy(raw: &str) -> Self {
        Self::parse_strict(raw).unwrap_or(Self::Background)
    }

    /// Canonical wire/CLI string (`"background"` or `"bottom"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Bottom => "bottom",
        }
    }

    /// Convert to `zwlr_layer_shell_v1::Layer`.
    pub const fn to_wlr_layer(
        self,
    ) -> selandia_wayland::wlr::zwlr_layer_shell_v1::zwlr_layer_shell_v1::Layer {
        use selandia_wayland::wlr::zwlr_layer_shell_v1::zwlr_layer_shell_v1::Layer;
        match self {
            Self::Background => Layer::Background,
            Self::Bottom => Layer::Bottom,
        }
    }
}

/// Supported wallpaper display/aspect-ratio adaptation modes across resolutions.
///
/// Variant names and parsing aliases match `selandia_sys::wallpaper_engine::WallpaperFitMode`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallpaperFitMode {
    /// Automatically choose `Cover` when aspect ratios are close (`<= 1.25x` mismatch)
    /// and `Contain` when wildly different (e.g. portrait/square on 16:9).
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

    /// Parse a fit mode string (matching `selandia-sys` aliases).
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
}

/// Display geometry & background options applied to both video and static image wallpapers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FitDisplayOptions {
    #[serde(default)]
    pub fit_mode: WallpaperFitMode,
    /// Horizontal alignment in `[-1.0, 1.0]` (`-1.0` left, `0.0` center, `+1.0` right).
    #[serde(default)]
    pub align_x: f64,
    /// Vertical alignment in `[-1.0, 1.0]` (`-1.0` top, `0.0` center, `+1.0` bottom).
    #[serde(default)]
    pub align_y: f64,
    /// Linear zoom factor in `[0.5, 2.5]` (`1.0` = unzoomed).
    #[serde(default = "default_zoom")]
    pub zoom: f64,
    /// Solid `#RRGGBB` letterbox/pillarbox fill color.
    #[serde(default = "default_bg_color")]
    pub bg_color: String,
    /// Whether to paint a softened ambient backdrop behind `Contain`/`Center` margins.
    #[serde(default = "default_true")]
    pub blur_backdrop: bool,
}

fn default_zoom() -> f64 {
    1.0
}

fn default_bg_color() -> String {
    DEFAULT_BG_HEX.to_string()
}

fn default_true() -> bool {
    true
}

impl Default for FitDisplayOptions {
    fn default() -> Self {
        Self {
            fit_mode: WallpaperFitMode::Auto,
            align_x: 0.0,
            align_y: 0.0,
            zoom: 1.0,
            bg_color: default_bg_color(),
            blur_backdrop: true,
        }
    }
}

impl FitDisplayOptions {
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

    /// Return sanitized `#rrggbb` color string.
    pub fn sanitized_bg_hex(&self) -> String {
        sanitize_bg_hex(&self.bg_color)
    }

    /// Return normalized `(r, g, b)` floats in `0.0..=1.0`.
    pub fn bg_rgb_f32(&self) -> (f32, f32, f32) {
        parse_bg_hex_rgb(&self.bg_color)
    }
}

/// Sanitize an arbitrary color string to `#rrggbb` (fallback `#0b0f14`).
pub fn sanitize_bg_hex(raw: &str) -> String {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("#{}", hex.to_ascii_lowercase())
    } else if hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("#{}", hex[2..].to_ascii_lowercase())
    } else {
        DEFAULT_BG_HEX.to_string()
    }
}

/// Parse `#RRGGBB` into normalized `(r, g, b)` in `0.0..=1.0`.
pub fn parse_bg_hex_rgb(raw: &str) -> (f32, f32, f32) {
    let hex = sanitize_bg_hex(raw);
    let bytes = &hex.as_bytes()[1..];
    let parse_pair = |lo: usize| -> f32 {
        let s = std::str::from_utf8(&bytes[lo..lo + 2]).unwrap_or("0b");
        f32::from(u8::from_str_radix(s, 16).unwrap_or(11)) / 255.0
    };
    (parse_pair(0), parse_pair(2), parse_pair(4))
}

/// Resolve `WallpaperFitMode::Auto` against known `(media_w, media_h)` and `(output_w, output_h)`.
///
/// Matches `selandia_sys::wallpaper_engine::resolve_effective_fit_mode` verbatim:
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
        let vw = viewport_w.max(1.0);
        let vh = viewport_h.max(1.0);
        [
            (self.x / vw) as f32,
            (self.y / vh) as f32,
            (self.width / vw).max(1e-6) as f32,
            (self.height / vh).max(1e-6) as f32,
        ]
    }
}

/// Compute destination draw rectangle inside `(viewport_w, viewport_h)` matching
/// `selandia_sys::wallpaper_engine::compute_wallpaper_draw_rect`.
pub fn compute_draw_rect(
    viewport_w: f64,
    viewport_h: f64,
    media_w: f64,
    media_h: f64,
    display: &FitDisplayOptions,
) -> DrawRect {
    let vw = viewport_w.max(1.0);
    let vh = viewport_h.max(1.0);
    let mw = media_w.max(1.0);
    let mh = media_h.max(1.0);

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

/// Exact `libmpv` scaling property values for an effective fit mode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MpvScaleProperties {
    pub panscan: f64,
    pub keepaspect: bool,
    pub video_unscaled: &'static str,
}

/// Map an effective `WallpaperFitMode` to libmpv's `panscan`, `keepaspect`, and `video-unscaled`.
pub const fn mpv_scale_properties(mode: WallpaperFitMode) -> MpvScaleProperties {
    match mode {
        WallpaperFitMode::Cover => MpvScaleProperties {
            panscan: 1.0,
            keepaspect: true,
            video_unscaled: "no",
        },
        WallpaperFitMode::Contain | WallpaperFitMode::Auto => MpvScaleProperties {
            panscan: 0.0,
            keepaspect: true,
            video_unscaled: "no",
        },
        WallpaperFitMode::Stretch => MpvScaleProperties {
            panscan: 0.0,
            keepaspect: false,
            video_unscaled: "no",
        },
        WallpaperFitMode::Center => MpvScaleProperties {
            panscan: 0.0,
            keepaspect: true,
            video_unscaled: "downscale-big",
        },
    }
}

/// Build an ordered libmpv `hwdec` preference chain with graceful fallback to `auto`/`no`.
///
/// Defaults to `"vaapi"` (common for Intel/AMD Linux GPUs) with graceful fallback to `"auto"` and
/// `"no"`; pass `"nvdec"` or `"nvdec-copy"` explicitly on proprietary NVIDIA systems.
pub fn build_hwdec_fallback_chain(requested: &str) -> Vec<&'static str> {
    match requested.trim().to_ascii_lowercase().as_str() {
        "no" | "off" | "false" | "none" => vec!["no"],
        "auto" | "auto-safe" => vec!["auto", "no"],
        "auto-copy" => vec!["auto-copy", "auto", "no"],
        "vaapi-copy" => vec!["vaapi-copy", "vaapi", "auto", "no"],
        "nvdec" => vec!["nvdec", "auto", "no"],
        "nvdec-copy" => vec!["nvdec-copy", "auto", "no"],
        "vulkan" => vec!["vulkan", "vaapi", "auto", "no"],
        "" | "vaapi" => vec!["vaapi", "auto", "no"],
        _ => vec!["vaapi", "auto", "no"],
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_fit_mode_respects_1_25_aspect_threshold() {
        // 16:9 on 16:9 -> Cover
        assert_eq!(
            resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((3840, 2160)), Some((3840, 2160))),
            WallpaperFitMode::Cover
        );
        // 16:10 (1.6) on 16:9 (1.778) -> mismatch 1.111 <= 1.25 -> Cover
        assert_eq!(
            resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((2560, 1600)), Some((3840, 2160))),
            WallpaperFitMode::Cover
        );
        // 9:16 portrait on 16:9 -> Contain
        assert_eq!(
            resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1080, 1920)), Some((3840, 2160))),
            WallpaperFitMode::Contain
        );
        // 1:1 square on 16:9 -> mismatch 1.778 > 1.25 -> Contain
        assert_eq!(
            resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((2000, 2000)), Some((3840, 2160))),
            WallpaperFitMode::Contain
        );
        // Unknown media dims -> safe Contain
        assert_eq!(
            resolve_effective_fit_mode(WallpaperFitMode::Auto, None, Some((3840, 2160))),
            WallpaperFitMode::Contain
        );
    }

    #[test]
    fn compute_draw_rect_handles_all_five_modes_and_alignment() {
        // Cover: 16:10 on 3840x2160 -> width fills 3840, height overflows 2400, centered y = -120
        let mut opts = FitDisplayOptions {
            fit_mode: WallpaperFitMode::Cover,
            ..FitDisplayOptions::default()
        };
        let cover = compute_draw_rect(3840.0, 2160.0, 2560.0, 1600.0, &opts);
        assert_eq!(cover.effective_mode, WallpaperFitMode::Cover);
        assert!((cover.width - 3840.0).abs() < 1e-6);
        assert!((cover.height - 2400.0).abs() < 1e-6);
        assert!((cover.x - 0.0).abs() < 1e-6);
        assert!((cover.y - (-120.0)).abs() < 1e-6);

        // Contain: 1080x1920 on 3840x2160 -> height = 2160, width = 1215, centered x = 1312.5
        opts.fit_mode = WallpaperFitMode::Contain;
        let contain = compute_draw_rect(3840.0, 2160.0, 1080.0, 1920.0, &opts);
        assert_eq!(contain.effective_mode, WallpaperFitMode::Contain);
        assert!((contain.width - 1215.0).abs() < 1e-6);
        assert!((contain.height - 2160.0).abs() < 1e-6);
        assert!((contain.x - 1312.5).abs() < 1e-6);

        // Stretch: fills exact viewport
        opts.fit_mode = WallpaperFitMode::Stretch;
        let stretch = compute_draw_rect(3840.0, 2160.0, 1000.0, 1000.0, &opts);
        assert!((stretch.width - 3840.0).abs() < 1e-6);
        assert!((stretch.height - 2160.0).abs() < 1e-6);

        // Center: small image stays 1:1, large image scales down
        opts.fit_mode = WallpaperFitMode::Center;
        let center_small = compute_draw_rect(3840.0, 2160.0, 800.0, 600.0, &opts);
        assert!((center_small.width - 800.0).abs() < 1e-6);
        assert!((center_small.height - 600.0).abs() < 1e-6);
        assert!((center_small.x - 1520.0).abs() < 1e-6);
        assert!((center_small.y - 780.0).abs() < 1e-6);

        let center_big = compute_draw_rect(1920.0, 1080.0, 3840.0, 2160.0, &opts);
        assert!((center_big.width - 1920.0).abs() < 1e-6);
        assert!((center_big.height - 1080.0).abs() < 1e-6);

        // Alignment + zoom
        opts.fit_mode = WallpaperFitMode::Contain;
        opts.align_x = -1.0;
        opts.align_y = 1.0;
        opts.zoom = 1.5;
        let aligned = compute_draw_rect(1920.0, 1080.0, 1000.0, 1000.0, &opts);
        assert!((aligned.x - 0.0).abs() < 1e-6);
        assert!((aligned.width - 1620.0).abs() < 1e-6);
        assert!((aligned.y - (1080.0 - 1620.0)).abs() < 1e-6);
    }

    #[test]
    fn fractional_scale_4k_at_1_25x_is_pixel_exact() {
        // 3072 * 1.25 = 3840, 1728 * 1.25 = 2160
        assert_eq!(physical_size_from_scale_120(3072, 1728, 150), (3840, 2160));
        assert_eq!(physical_size_from_scale_120(1920, 1080, 120), (1920, 1080));
    }

    #[test]
    fn hwdec_fallback_chain_defaults_to_vaapi_auto_no() {
        assert_eq!(build_hwdec_fallback_chain("vaapi"), vec!["vaapi", "auto", "no"]);
        assert_eq!(build_hwdec_fallback_chain(""), vec!["vaapi", "auto", "no"]);
        assert_eq!(build_hwdec_fallback_chain("auto"), vec!["auto", "no"]);
        assert_eq!(build_hwdec_fallback_chain("no"), vec!["no"]);
    }

    #[test]
    fn layer_and_bg_hex_sanitization() {
        assert_eq!(WallpaperLayer::parse_strict("background"), Some(WallpaperLayer::Background));
        assert_eq!(WallpaperLayer::parse_strict("bottom"), Some(WallpaperLayer::Bottom));
        assert_eq!(WallpaperLayer::parse_strict("overlay"), None);
        assert_eq!(sanitize_bg_hex("#112233"), "#112233");
        assert_eq!(sanitize_bg_hex("FF112233"), "#112233");
        assert_eq!(sanitize_bg_hex("invalid"), DEFAULT_BG_HEX);
    }
}
