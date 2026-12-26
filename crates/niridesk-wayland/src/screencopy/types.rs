//! Shared screencopy data types, pixel formats, output transforms, regions, frames, and errors.
//!
//! - **Owns**: `MAX_SCREENCOPY_BYTES`, `SCREENCOPY_FRAME_TIMEOUT`, `ScreencopyError`,
//!   `ShmPixelFormat`, `OutputTransform`, `CaptureRegion`, `OutputInfo`, and `CapturedFrame`.
//! - **Does NOT own**: Pixel conversion math (`pixel_ops`), SHM/Wayland dispatch
//!   (`shm_and_dispatch`), or live client lifecycle (`client`).

use std::io;
use std::time::Duration;

use thiserror::Error;
use wayland_client::WEnum;
use wayland_client::protocol::{wl_output, wl_shm};

use super::pixel_ops::{
    crop_rgba, logical_rect_to_physical_crop, rgba_to_bgra, rgba_to_cairo_argb32,
};

/// Upper safety bound for a single captured shm buffer (256 MiB, ample for 8K RGBA).
pub const MAX_SCREENCOPY_BYTES: usize = 256 * 1024 * 1024;

/// Maximum wall-clock wait for compositor `buffer_done` or `ready` frame events before aborting.
pub(super) const SCREENCOPY_FRAME_TIMEOUT: Duration = Duration::from_secs(5);

/// Errors returned by the pure-Rust `zwlr_screencopy_manager_v1` capture engine.
#[derive(Debug, Error)]
pub enum ScreencopyError {
    #[error("Wayland connection failed: {0}")]
    Connect(#[from] wayland_client::ConnectError),

    #[error("Wayland dispatch failed: {0}")]
    Dispatch(#[from] wayland_client::DispatchError),

    #[error("Wayland backend error: {0}")]
    Backend(#[from] wayland_client::backend::WaylandError),

    #[error("compositor missing required global '{0}'")]
    MissingGlobal(&'static str),

    #[error("no Wayland outputs available")]
    NoOutputs,

    #[error("Wayland output '{0}' not found")]
    OutputNotFound(String),

    #[error("compositor reported no supported wl_shm pixel format for screencopy frame")]
    NoSupportedFormat,

    #[error("unsupported wl_shm pixel format: {0:#x}")]
    UnsupportedFormat(u32),

    #[error("compositor failed the screencopy frame copy")]
    FrameFailed,

    #[error("invalid capture geometry or pixel buffer dimensions: {0}")]
    InvalidGeometry(String),

    #[error("system I/O or shm allocation error: {0}")]
    Io(#[from] io::Error),
}

/// Supported 32-bit `wl_shm` pixel formats for `zwlr_screencopy_v1` capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShmPixelFormat {
    /// 32-bit little-endian `0xXXRRGGBB` (`[B, G, R, X]` in memory; alpha forced to `0xFF`).
    Xrgb8888,
    /// 32-bit little-endian `0xAARRGGBB` (`[B, G, R, A]` in memory).
    Argb8888,
    /// 32-bit little-endian `0xXXBBGGRR` (`[R, G, B, X]` in memory; alpha forced to `0xFF`).
    Xbgr8888,
    /// 32-bit little-endian `0xAABBGGRR` (`[R, G, B, A]` in memory).
    Abgr8888,
}

impl ShmPixelFormat {
    /// DRM FourCC code for `XBGR8888` (`'XB24'`).
    pub const DRM_FORMAT_XBGR8888: u32 = 0x3432_4258;
    /// DRM FourCC code for `ABGR8888` (`'AB24'`).
    pub const DRM_FORMAT_ABGR8888: u32 = 0x3432_4241;

    /// Convert a Wayland `WEnum<wl_shm::Format>` into a supported [`ShmPixelFormat`].
    pub fn from_wl_shm(fmt: WEnum<wl_shm::Format>) -> Option<Self> {
        match fmt {
            WEnum::Value(wl_shm::Format::Xrgb8888) => Some(Self::Xrgb8888),
            WEnum::Value(wl_shm::Format::Argb8888) => Some(Self::Argb8888),
            WEnum::Value(wl_shm::Format::Xbgr8888) => Some(Self::Xbgr8888),
            WEnum::Value(wl_shm::Format::Abgr8888) => Some(Self::Abgr8888),
            WEnum::Unknown(raw) if raw == Self::DRM_FORMAT_XBGR8888 => Some(Self::Xbgr8888),
            WEnum::Unknown(raw) if raw == Self::DRM_FORMAT_ABGR8888 => Some(Self::Abgr8888),
            _ => None,
        }
    }

    /// Convert back to the wire `wl_shm::Format` passed to `wl_shm_pool.create_buffer`.
    pub const fn to_wl_shm(self) -> wl_shm::Format {
        match self {
            Self::Xrgb8888 => wl_shm::Format::Xrgb8888,
            Self::Argb8888 => wl_shm::Format::Argb8888,
            Self::Xbgr8888 => wl_shm::Format::Xbgr8888,
            Self::Abgr8888 => wl_shm::Format::Abgr8888,
        }
    }

    /// Preference score when a compositor advertises multiple `wl_shm` buffer formats.
    pub(super) const fn preference_rank(self) -> u8 {
        match self {
            Self::Xrgb8888 => 4,
            Self::Argb8888 => 3,
            Self::Xbgr8888 => 2,
            Self::Abgr8888 => 1,
        }
    }
}

/// Output rotation / reflection reported by `wl_output.geometry` or Niri IPC.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum OutputTransform {
    #[default]
    Normal,
    Rotated90,
    Rotated180,
    Rotated270,
    Flipped,
    Flipped90,
    Flipped180,
    Flipped270,
}

impl OutputTransform {
    /// Convert a Wayland `WEnum<wl_output::Transform>` to [`OutputTransform`].
    pub fn from_wl_transform(raw: WEnum<wl_output::Transform>) -> Self {
        match raw {
            WEnum::Value(wl_output::Transform::Normal) => Self::Normal,
            WEnum::Value(wl_output::Transform::_90) => Self::Rotated90,
            WEnum::Value(wl_output::Transform::_180) => Self::Rotated180,
            WEnum::Value(wl_output::Transform::_270) => Self::Rotated270,
            WEnum::Value(wl_output::Transform::Flipped) => Self::Flipped,
            WEnum::Value(wl_output::Transform::Flipped90) => Self::Flipped90,
            WEnum::Value(wl_output::Transform::Flipped180) => Self::Flipped180,
            WEnum::Value(wl_output::Transform::Flipped270) => Self::Flipped270,
            _ => Self::Normal,
        }
    }

    /// Parse a Niri/Wayland transform string (`"Normal"`, `"90"`, `"180"`, `"270"`, `"Flipped"`, ...).
    pub fn from_slug(slug: &str) -> Self {
        match slug.trim().to_ascii_lowercase().as_str() {
            "90" | "rotated90" | "rotated_90" => Self::Rotated90,
            "180" | "rotated180" | "rotated_180" => Self::Rotated180,
            "270" | "rotated270" | "rotated_270" => Self::Rotated270,
            "flipped" => Self::Flipped,
            "flipped90" | "flipped_90" => Self::Flipped90,
            "flipped180" | "flipped_180" => Self::Flipped180,
            "flipped270" | "flipped_270" => Self::Flipped270,
            _ => Self::Normal,
        }
    }

    /// Returns `true` when this transform swaps horizontal and vertical dimensions.
    pub const fn swaps_dimensions(self) -> bool {
        matches!(
            self,
            Self::Rotated90 | Self::Rotated270 | Self::Flipped90 | Self::Flipped270
        )
    }
}

/// Logical rectangular region in global compositor space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CaptureRegion {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl CaptureRegion {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(self) -> i64 {
        self.x as i64 + self.width as i64
    }

    pub const fn bottom(self) -> i64 {
        self.y as i64 + self.height as i64
    }

    /// Compute the intersection of two regions, returning `None` if disjoint or empty.
    pub fn intersect(self, other: Self) -> Option<Self> {
        let x0 = (self.x as i64).max(other.x as i64);
        let y0 = (self.y as i64).max(other.y as i64);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some(Self {
            x: i32::try_from(x0).ok()?,
            y: i32::try_from(y0).ok()?,
            width: u32::try_from(x1 - x0).ok()?,
            height: u32::try_from(y1 - y0).ok()?,
        })
    }
}

/// Discovered Wayland output metadata merging `wl_output` and `zxdg_output_v1`.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputInfo {
    pub global_name: u32,
    pub name: String,
    pub description: String,
    pub logical_x: i32,
    pub logical_y: i32,
    pub logical_width: u32,
    pub logical_height: u32,
    pub physical_width: u32,
    pub physical_height: u32,
    /// Exact fractional scale factor (`physical / logical`, e.g., `1.25` on 4K @ 125%).
    pub scale: f64,
    /// Integer scale reported by `wl_output.scale`.
    pub integer_scale: i32,
    pub transform: OutputTransform,
}

impl OutputInfo {
    /// Return the output's bounding box in global compositor logical coordinates.
    pub const fn logical_region(&self) -> CaptureRegion {
        CaptureRegion {
            x: self.logical_x,
            y: self.logical_y,
            width: self.logical_width,
            height: self.logical_height,
        }
    }
}

/// Captured pixel frame normalized to tight top-down RGBA8888 (`width * height * 4` bytes).
#[derive(Debug, Clone, PartialEq)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    /// Tight top-down RGBA8888 pixel buffer (`[R, G, B, A]` per pixel).
    pub rgba: Vec<u8>,
    pub logical_x: i32,
    pub logical_y: i32,
    pub logical_width: u32,
    pub logical_height: u32,
    pub scale: f64,
    pub output_name: Option<String>,
    pub source_format: ShmPixelFormat,
    pub y_inverted: bool,
    pub transform: OutputTransform,
}

impl CapturedFrame {
    /// Convert pixel data to tight top-down straight BGRA8888 (`[B, G, R, A]`).
    pub fn to_bgra(&self) -> Vec<u8> {
        rgba_to_bgra(&self.rgba)
    }

    /// Convert pixel data to Cairo `Format::ARgb32` (native-endian premultiplied `0xAARRGGBB`,
    /// which on little-endian architectures is `[B_premul, G_premul, R_premul, A]`).
    pub fn to_cairo_argb32(&self) -> Vec<u8> {
        rgba_to_cairo_argb32(&self.rgba)
    }

    /// Crop this frame using physical pixel coordinates `(x, y, width, height)`.
    pub fn crop_physical(
        &self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> Result<Self, ScreencopyError> {
        let cropped = crop_rgba(&self.rgba, self.width, self.height, x, y, width, height)?;
        let scale = if self.scale.is_finite() && self.scale > 0.0 {
            self.scale
        } else {
            1.0
        };
        let dx = (f64::from(x) / scale)
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
        let dy = (f64::from(y) / scale)
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
        let logical_x = self.logical_x.saturating_add(dx);
        let logical_y = self.logical_y.saturating_add(dy);
        let logical_width = (f64::from(width) / scale)
            .round()
            .clamp(1.0, f64::from(u32::MAX)) as u32;
        let logical_height = (f64::from(height) / scale)
            .round()
            .clamp(1.0, f64::from(u32::MAX)) as u32;
        Ok(Self {
            width,
            height,
            rgba: cropped,
            logical_x,
            logical_y,
            logical_width,
            logical_height,
            scale,
            output_name: self.output_name.clone(),
            source_format: self.source_format,
            y_inverted: false,
            transform: OutputTransform::Normal,
        })
    }

    /// Crop this frame using global logical compositor coordinates, accounting for fractional DPI.
    pub fn crop_logical(&self, region: CaptureRegion) -> Result<Self, ScreencopyError> {
        let frame_logical = CaptureRegion::new(
            self.logical_x,
            self.logical_y,
            self.logical_width,
            self.logical_height,
        );
        let Some((px, py, pw, ph)) =
            logical_rect_to_physical_crop(region, frame_logical, self.width, self.height)
        else {
            return Err(ScreencopyError::InvalidGeometry(format!(
                "logical region ({},{} {}x{}) does not intersect frame ({},{} {}x{})",
                region.x,
                region.y,
                region.width,
                region.height,
                self.logical_x,
                self.logical_y,
                self.logical_width,
                self.logical_height
            )));
        };
        let cropped = crop_rgba(&self.rgba, self.width, self.height, px, py, pw, ph)?;
        let clipped = region
            .intersect(frame_logical)
            .unwrap_or(CaptureRegion::new(
                self.logical_x,
                self.logical_y,
                region.width.max(1),
                region.height.max(1),
            ));
        Ok(Self {
            width: pw,
            height: ph,
            rgba: cropped,
            logical_x: clipped.x,
            logical_y: clipped.y,
            logical_width: clipped.width,
            logical_height: clipped.height,
            scale: self.scale,
            output_name: self.output_name.clone(),
            source_format: self.source_format,
            y_inverted: false,
            transform: OutputTransform::Normal,
        })
    }
}
