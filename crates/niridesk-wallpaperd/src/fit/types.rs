//! Wallpaper layer target, fit-mode enum, display options, and background color sanitization.
//!
//! Owns parsing/serialization types shared between IPC, daemon state, and rendering passes,
//! ensuring malformed strings, non-finite floats, and invalid hex colors fall back to safe
//! defaults (`Background`, `Auto`, `0.0`/`1.0`, [`super::DEFAULT_BG_HEX`]). Does not compute
//! draw rectangles or configure `libmpv`.

use serde::{Deserialize, Serialize};

use super::DEFAULT_BG_HEX;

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
    ) -> niridesk_wayland::wlr::zwlr_layer_shell_v1::zwlr_layer_shell_v1::Layer {
        use niridesk_wayland::wlr::zwlr_layer_shell_v1::zwlr_layer_shell_v1::Layer;
        match self {
            Self::Background => Layer::Background,
            Self::Bottom => Layer::Bottom,
        }
    }
}

/// Supported wallpaper display/aspect-ratio adaptation modes across resolutions.
///
/// Variant names and parsing aliases match `niridesk_sys::wallpaper_engine::WallpaperFitMode`.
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

    /// Parse a fit mode string (matching `niridesk-sys` aliases).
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
