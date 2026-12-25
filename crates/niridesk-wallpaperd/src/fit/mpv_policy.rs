//! `libmpv` scaling property mapping and hardware-decoding (`hwdec`) fallback chain policy.
//!
//! Translates [`WallpaperFitMode`] into `panscan` / `keepaspect` / `video-unscaled` options and
//! produces ordered `hwdec` preference lists ending in `"no"` so decoding degrades gracefully
//! across Intel, AMD, and NVIDIA systems without requiring a specific GPU vendor. Does not touch
//! `libmpv` FFI handles or runtime state.

use super::WallpaperFitMode;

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
