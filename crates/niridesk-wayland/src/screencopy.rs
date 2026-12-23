//! Pure-Rust Wayland `zwlr_screencopy_manager_v1` screen capture engine using `memfd_create` +
//! `wl_shm` + `zxdg_output_manager_v1` / `wl_output` logical geometry & fractional-scale metadata.
//!
//! Replaces external `grim` subprocesses with direct zero-helper compositor framebuffer capture
//! supporting `XRGB8888`, `ARGB8888`, `XBGR8888`, and `ABGR8888` pixel formats, `y_invert`
//! vertical flip, output transforms, and exact fractional DPI crop math (e.g., 4K `3840×2160` @ `1.25×`).

use std::collections::BTreeMap;
use std::ffi::CStr;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::ptr;
use std::time::{Duration, Instant};

use thiserror::Error;
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};

use crate::official::zxdg_output_v1::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};
use crate::wlr::zwlr_screencopy_v1::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

/// Upper safety bound for a single captured shm buffer (256 MiB, ample for 8K RGBA).
pub const MAX_SCREENCOPY_BYTES: usize = 256 * 1024 * 1024;

/// Maximum wall-clock wait for compositor `buffer_done` or `ready` frame events before aborting.
const SCREENCOPY_FRAME_TIMEOUT: Duration = Duration::from_secs(5);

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
    const fn preference_rank(self) -> u8 {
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
        let scale = if self.scale > 0.0 { self.scale } else { 1.0 };
        let logical_x = self.logical_x + (f64::from(x) / scale).round() as i32;
        let logical_y = self.logical_y + (f64::from(y) / scale).round() as i32;
        let logical_width = (f64::from(width) / scale).round().max(1.0) as u32;
        let logical_height = (f64::from(height) / scale).round().max(1.0) as u32;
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

// ============================================================================
// Pure Pixel Conversion, Y-Invert, Output Transform & Fractional DPI Math
// ============================================================================

/// Validate shm buffer dimensions and stride against `raw.len()`.
fn validate_shm_layout(
    raw_len: usize,
    width: u32,
    height: u32,
    stride: u32,
) -> Result<(usize, usize, usize), ScreencopyError> {
    if width == 0 || height == 0 {
        return Err(ScreencopyError::InvalidGeometry(
            "buffer width and height must be > 0".into(),
        ));
    }
    let w = width as usize;
    let h = height as usize;
    let s = stride as usize;
    let min_stride = w
        .checked_mul(4)
        .ok_or_else(|| ScreencopyError::InvalidGeometry("width overflow".into()))?;
    if s < min_stride {
        return Err(ScreencopyError::InvalidGeometry(format!(
            "stride {s} < width * 4 ({min_stride})"
        )));
    }
    let needed = s
        .checked_mul(h)
        .ok_or_else(|| ScreencopyError::InvalidGeometry("buffer byte size overflow".into()))?;
    if needed > MAX_SCREENCOPY_BYTES {
        return Err(ScreencopyError::InvalidGeometry(format!(
            "buffer size {needed} exceeds limit {MAX_SCREENCOPY_BYTES}"
        )));
    }
    if raw_len < needed {
        return Err(ScreencopyError::InvalidGeometry(format!(
            "buffer too small: got {raw_len} bytes, need {needed}"
        )));
    }
    Ok((w, h, s))
}

/// Convert raw `wl_shm` pixel bytes (`XRGB8888`, `ARGB8888`, `XBGR8888`, or `ABGR8888`) into a
/// tight top-down RGBA8888 buffer (`width * height * 4`), honoring padded `stride` and `y_invert`.
pub fn convert_shm_to_rgba(
    raw: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    format: ShmPixelFormat,
    y_invert: bool,
) -> Result<Vec<u8>, ScreencopyError> {
    let (w, h, s) = validate_shm_layout(raw.len(), width, height, stride)?;
    let out_len = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| ScreencopyError::InvalidGeometry("RGBA allocation overflow".into()))?;
    let mut out = vec![0_u8; out_len];

    for dst_y in 0..h {
        let src_y = if y_invert { h - 1 - dst_y } else { dst_y };
        let src_row = &raw[src_y * s..src_y * s + w * 4];
        let dst_row = &mut out[dst_y * w * 4..(dst_y + 1) * w * 4];

        match format {
            ShmPixelFormat::Xrgb8888 => {
                for (src_px, dst_px) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    *dst_px = [src_px[2], src_px[1], src_px[0], 0xFF];
                }
            }
            ShmPixelFormat::Argb8888 => {
                for (src_px, dst_px) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    *dst_px = [src_px[2], src_px[1], src_px[0], src_px[3]];
                }
            }
            ShmPixelFormat::Xbgr8888 => {
                for (src_px, dst_px) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    *dst_px = [src_px[0], src_px[1], src_px[2], 0xFF];
                }
            }
            ShmPixelFormat::Abgr8888 => {
                dst_row.copy_from_slice(src_row);
            }
        }
    }

    Ok(out)
}

/// Convert raw `wl_shm` pixel bytes directly into tight top-down BGRA8888 (`[B, G, R, A]`),
/// honoring padded `stride` and `y_invert`.
pub fn convert_shm_to_bgra(
    raw: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    format: ShmPixelFormat,
    y_invert: bool,
) -> Result<Vec<u8>, ScreencopyError> {
    let (w, h, s) = validate_shm_layout(raw.len(), width, height, stride)?;
    let out_len = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| ScreencopyError::InvalidGeometry("BGRA allocation overflow".into()))?;
    let mut out = vec![0_u8; out_len];

    for dst_y in 0..h {
        let src_y = if y_invert { h - 1 - dst_y } else { dst_y };
        let src_row = &raw[src_y * s..src_y * s + w * 4];
        let dst_row = &mut out[dst_y * w * 4..(dst_y + 1) * w * 4];

        match format {
            ShmPixelFormat::Xrgb8888 => {
                for (src_px, dst_px) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    *dst_px = [src_px[0], src_px[1], src_px[2], 0xFF];
                }
            }
            ShmPixelFormat::Argb8888 => {
                dst_row.copy_from_slice(src_row);
            }
            ShmPixelFormat::Xbgr8888 => {
                for (src_px, dst_px) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    *dst_px = [src_px[2], src_px[1], src_px[0], 0xFF];
                }
            }
            ShmPixelFormat::Abgr8888 => {
                for (src_px, dst_px) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    *dst_px = [src_px[2], src_px[1], src_px[0], src_px[3]];
                }
            }
        }
    }

    Ok(out)
}

/// Convert tight RGBA8888 bytes to tight straight BGRA8888 bytes.
pub fn rgba_to_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut out = vec![0_u8; rgba.len()];
    for (src, dst) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        *dst = [src[2], src[1], src[0], src[3]];
    }
    out
}

/// Convert tight straight RGBA8888 bytes into Cairo `Format::ARgb32` (native-endian premultiplied `0xAARRGGBB`).
pub fn rgba_to_cairo_argb32(rgba: &[u8]) -> Vec<u8> {
    let mut out = vec![0_u8; rgba.len()];
    for (src, dst) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        let a = src[3];
        let (r, g, b) = if a == 255 {
            (src[0], src[1], src[2])
        } else if a == 0 {
            (0, 0, 0)
        } else {
            let a16 = u16::from(a);
            (
                ((u16::from(src[0]) * a16 + 127) / 255) as u8,
                ((u16::from(src[1]) * a16 + 127) / 255) as u8,
                ((u16::from(src[2]) * a16 + 127) / 255) as u8,
            )
        };
        let pixel = (u32::from(a) << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
        *dst = pixel.to_ne_bytes();
    }
    out
}

/// Convert Cairo `Format::ARgb32` (native-endian premultiplied `0xAARRGGBB`) into straight RGBA8888.
pub fn cairo_argb32_to_rgba(argb32: &[u8]) -> Vec<u8> {
    let mut out = vec![0_u8; argb32.len()];
    for (src, dst) in argb32
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        let pixel = u32::from_ne_bytes(*src);
        let a = ((pixel >> 24) & 0xFF) as u8;
        let r_p = ((pixel >> 16) & 0xFF) as u8;
        let g_p = ((pixel >> 8) & 0xFF) as u8;
        let b_p = (pixel & 0xFF) as u8;
        let (r, g, b) = if a == 255 {
            (r_p, g_p, b_p)
        } else if a == 0 {
            (0, 0, 0)
        } else {
            let a16 = u16::from(a);
            (
                ((u16::from(r_p) * 255 + a16 / 2) / a16).min(255) as u8,
                ((u16::from(g_p) * 255 + a16 / 2) / a16).min(255) as u8,
                ((u16::from(b_p) * 255 + a16 / 2) / a16).min(255) as u8,
            )
        };
        *dst = [r, g, b, a];
    }
    out
}

/// Apply an [`OutputTransform`] (rotation/flip) to an RGBA8888 image buffer, returning
/// `(transformed_rgba, out_width, out_height)`.
pub fn apply_output_transform_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    transform: OutputTransform,
) -> Result<(Vec<u8>, u32, u32), ScreencopyError> {
    let w = width as usize;
    let h = height as usize;
    let expected = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| ScreencopyError::InvalidGeometry("transform size overflow".into()))?;
    if rgba.len() < expected || w == 0 || h == 0 {
        return Err(ScreencopyError::InvalidGeometry(format!(
            "invalid RGBA buffer len {} for {}x{}",
            rgba.len(),
            width,
            height
        )));
    }
    if transform == OutputTransform::Normal {
        return Ok((rgba[..expected].to_vec(), width, height));
    }

    let (out_w, out_h) = if transform.swaps_dimensions() {
        (h, w)
    } else {
        (w, h)
    };
    let mut out = vec![0_u8; expected];

    for sy in 0..h {
        for sx in 0..w {
            let (dx, dy) = match transform {
                OutputTransform::Normal => (sx, sy),
                OutputTransform::Rotated90 => (h - 1 - sy, sx),
                OutputTransform::Rotated180 => (w - 1 - sx, h - 1 - sy),
                OutputTransform::Rotated270 => (sy, w - 1 - sx),
                OutputTransform::Flipped => (w - 1 - sx, sy),
                OutputTransform::Flipped90 => (h - 1 - sy, w - 1 - sx),
                OutputTransform::Flipped180 => (sx, h - 1 - sy),
                OutputTransform::Flipped270 => (sy, sx),
            };
            let src_idx = (sy * w + sx) * 4;
            let dst_idx = (dy * out_w + dx) * 4;
            out[dst_idx..dst_idx + 4].copy_from_slice(&rgba[src_idx..src_idx + 4]);
        }
    }

    Ok((out, out_w as u32, out_h as u32))
}

/// Crop a tight RGBA8888 buffer to physical bounds `(x, y, crop_w, crop_h)`.
pub fn crop_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    crop_w: u32,
    crop_h: u32,
) -> Result<Vec<u8>, ScreencopyError> {
    if crop_w == 0 || crop_h == 0 {
        return Err(ScreencopyError::InvalidGeometry(
            "crop width and height must be > 0".into(),
        ));
    }
    let end_x = x
        .checked_add(crop_w)
        .ok_or_else(|| ScreencopyError::InvalidGeometry("crop_x overflow".into()))?;
    let end_y = y
        .checked_add(crop_h)
        .ok_or_else(|| ScreencopyError::InvalidGeometry("crop_y overflow".into()))?;
    if end_x > width || end_y > height {
        return Err(ScreencopyError::InvalidGeometry(format!(
            "crop ({x},{y} {crop_w}x{crop_h}) exceeds frame {width}x{height}"
        )));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| ScreencopyError::InvalidGeometry("frame size overflow".into()))?;
    if rgba.len() < expected {
        return Err(ScreencopyError::InvalidGeometry(format!(
            "RGBA buffer len {} < expected {expected}",
            rgba.len()
        )));
    }

    let cw = crop_w as usize;
    let ch = crop_h as usize;
    let fw = width as usize;
    let mut out = vec![0_u8; cw * ch * 4];
    for row in 0..ch {
        let src_start = ((y as usize + row) * fw + x as usize) * 4;
        let dst_start = row * cw * 4;
        out[dst_start..dst_start + cw * 4].copy_from_slice(&rgba[src_start..src_start + cw * 4]);
    }
    Ok(out)
}

/// Map a global logical `region` onto physical pixel crop bounds `(px, py, pw, ph)` within a frame
/// covering `frame_logical` with physical dimensions `(frame_w, frame_h)`.
///
/// Handles fractional scales such as `1.25×` (`3072×1728` logical -> `3840×2160` physical) cleanly.
pub fn logical_rect_to_physical_crop(
    region: CaptureRegion,
    frame_logical: CaptureRegion,
    frame_w: u32,
    frame_h: u32,
) -> Option<(u32, u32, u32, u32)> {
    if frame_w == 0 || frame_h == 0 || frame_logical.width == 0 || frame_logical.height == 0 {
        return None;
    }
    let clipped = region.intersect(frame_logical)?;
    let sx = f64::from(frame_w) / f64::from(frame_logical.width);
    let sy = f64::from(frame_h) / f64::from(frame_logical.height);

    let local_x0 = f64::from(clipped.x - frame_logical.x);
    let local_y0 = f64::from(clipped.y - frame_logical.y);
    let local_x1 = local_x0 + f64::from(clipped.width);
    let local_y1 = local_y0 + f64::from(clipped.height);

    let px0 = (local_x0 * sx).round().clamp(0.0, f64::from(frame_w - 1)) as u32;
    let py0 = (local_y0 * sy).round().clamp(0.0, f64::from(frame_h - 1)) as u32;
    let px1 = (local_x1 * sx)
        .round()
        .clamp(f64::from(px0 + 1), f64::from(frame_w)) as u32;
    let py1 = (local_y1 * sy)
        .round()
        .clamp(f64::from(py0 + 1), f64::from(frame_h)) as u32;

    Some((px0, py0, px1 - px0, py1 - py0))
}

// ============================================================================
// Safe RAII `memfd_create` + `mmap` Shared Memory Buffer
// ============================================================================

struct ShmBufferMem {
    fd: OwnedFd,
    ptr: *mut libc::c_void,
    len: usize,
}

impl ShmBufferMem {
    fn allocate(name: &CStr, len: usize) -> io::Result<Self> {
        if len == 0 || len > MAX_SCREENCOPY_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid shm allocation length {len}"),
            ));
        }

        // SAFETY: `name` is a valid NUL-terminated C string; `MFD_CLOEXEC | MFD_ALLOW_SEALING`
        // prevents FD leaks and lets us seal buffer dimensions against `SIGBUS`.
        let raw_fd = unsafe {
            libc::memfd_create(
                name.as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        };
        if raw_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `memfd_create` returned a fresh valid file descriptor owned by `fd`.
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

        // SAFETY: `fd` is a valid writable memfd and `len` fits in `off_t`.
        let rc = unsafe { libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        // Seal against shrink/grow (never `F_SEAL_WRITE` because the compositor writes the
        // captured framebuffer into this SHM pool during `zwlr_screencopy_frame_v1.copy`).
        // SAFETY: `fd` was created with `MFD_ALLOW_SEALING`.
        let seal_rc = unsafe {
            libc::fcntl(
                fd.as_raw_fd(),
                libc::F_ADD_SEALS,
                libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL,
            )
        };
        if seal_rc < 0 {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: Mapping `len` bytes of our freshly sized `memfd` with `MAP_SHARED`.
        let mapped = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if mapped == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }

        Ok(Self {
            fd,
            ptr: mapped,
            len,
        })
    }

    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.fd.as_fd()
    }

    fn as_slice(&self) -> &[u8] {
        // SAFETY: `self.ptr` points to `self.len` valid readable bytes owned by this `MAP_SHARED` mapping.
        unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) }
    }
}

impl Drop for ShmBufferMem {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            // SAFETY: `self.ptr` and `self.len` came directly from `libc::mmap` in `allocate`.
            unsafe {
                let _ = libc::munmap(self.ptr, self.len);
            }
        }
    }
}

// ============================================================================
// Live Wayland `zwlr_screencopy_manager_v1` Client
// ============================================================================

struct OutputRecord {
    global_name: u32,
    wl_output: wl_output::WlOutput,
    xdg_output: Option<ZxdgOutputV1>,
    name: Option<String>,
    description: Option<String>,
    wl_x: i32,
    wl_y: i32,
    logical_x: Option<i32>,
    logical_y: Option<i32>,
    logical_w: Option<u32>,
    logical_h: Option<u32>,
    physical_w: u32,
    physical_h: u32,
    integer_scale: i32,
    transform: OutputTransform,
}

impl OutputRecord {
    fn new(global_name: u32, wl_output: wl_output::WlOutput) -> Self {
        Self {
            global_name,
            wl_output,
            xdg_output: None,
            name: None,
            description: None,
            wl_x: 0,
            wl_y: 0,
            logical_x: None,
            logical_y: None,
            logical_w: None,
            logical_h: None,
            physical_w: 0,
            physical_h: 0,
            integer_scale: 1,
            transform: OutputTransform::Normal,
        }
    }

    fn to_info(&self) -> OutputInfo {
        let int_scale = self.integer_scale.max(1);
        let (oriented_phys_w, oriented_phys_h) = if self.transform.swaps_dimensions() {
            (self.physical_h, self.physical_w)
        } else {
            (self.physical_w, self.physical_h)
        };
        let logical_w = self
            .logical_w
            .filter(|&w| w > 0)
            .unwrap_or_else(|| (oriented_phys_w / int_scale as u32).max(1));
        let logical_h = self
            .logical_h
            .filter(|&h| h > 0)
            .unwrap_or_else(|| (oriented_phys_h / int_scale as u32).max(1));

        let scale = if oriented_phys_w > 0 && logical_w > 0 {
            f64::from(oriented_phys_w) / f64::from(logical_w)
        } else {
            f64::from(int_scale)
        };

        OutputInfo {
            global_name: self.global_name,
            name: self
                .name
                .clone()
                .unwrap_or_else(|| format!("wl_output-{}", self.global_name)),
            description: self.description.clone().unwrap_or_default(),
            logical_x: self.logical_x.unwrap_or(self.wl_x),
            logical_y: self.logical_y.unwrap_or(self.wl_y),
            logical_width: logical_w,
            logical_height: logical_h,
            physical_width: self.physical_w,
            physical_height: self.physical_h,
            scale,
            integer_scale: int_scale,
            transform: self.transform,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ShmBufferOffer {
    format: ShmPixelFormat,
    width: u32,
    height: u32,
    stride: u32,
}

#[derive(Debug, Default)]
struct ActiveFrameState {
    best_offer: Option<ShmBufferOffer>,
    buffer_done: bool,
    y_invert: bool,
    ready: bool,
    failed: bool,
}

struct ScreencopyState {
    shm: Option<wl_shm::WlShm>,
    shm_global_name: Option<u32>,
    screencopy_manager: Option<ZwlrScreencopyManagerV1>,
    screencopy_global_name: Option<u32>,
    screencopy_version: u32,
    xdg_output_manager: Option<ZxdgOutputManagerV1>,
    xdg_output_global_name: Option<u32>,
    outputs: BTreeMap<u32, OutputRecord>,
    active_capture_output_global: Option<u32>,
    frame: ActiveFrameState,
}

impl ScreencopyState {
    fn new() -> Self {
        Self {
            shm: None,
            shm_global_name: None,
            screencopy_manager: None,
            screencopy_global_name: None,
            screencopy_version: 0,
            xdg_output_manager: None,
            xdg_output_global_name: None,
            outputs: BTreeMap::new(),
            active_capture_output_global: None,
            frame: ActiveFrameState::default(),
        }
    }

    fn handle_global_remove(&mut self, name: u32) {
        if let Some(rec) = self.outputs.remove(&name) {
            if let Some(xdg) = rec.xdg_output {
                xdg.destroy();
            }
            if rec.wl_output.version() >= 3 {
                rec.wl_output.release();
            }
            if self.active_capture_output_global == Some(name) {
                self.frame.failed = true;
            }
        }
        if self.shm_global_name == Some(name) {
            self.shm_global_name = None;
            self.shm = None;
            self.frame.failed = true;
        }
        if self.screencopy_global_name == Some(name) {
            self.screencopy_global_name = None;
            self.screencopy_version = 0;
            if let Some(mgr) = self.screencopy_manager.take() {
                mgr.destroy();
            }
            self.frame.failed = true;
        }
        if self.xdg_output_global_name == Some(name) {
            self.xdg_output_global_name = None;
            if let Some(mgr) = self.xdg_output_manager.take() {
                mgr.destroy();
            }
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for ScreencopyState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_shm" if state.shm.is_none() => {
                    state.shm_global_name = Some(name);
                    state.shm = Some(registry.bind::<wl_shm::WlShm, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "zwlr_screencopy_manager_v1" if state.screencopy_manager.is_none() => {
                    let bound_ver = version.min(3);
                    state.screencopy_global_name = Some(name);
                    state.screencopy_version = bound_ver;
                    state.screencopy_manager =
                        Some(registry.bind::<ZwlrScreencopyManagerV1, _, _>(
                            name,
                            bound_ver,
                            qh,
                            (),
                        ));
                }
                "zxdg_output_manager_v1" if state.xdg_output_manager.is_none() => {
                    state.xdg_output_global_name = Some(name);
                    state.xdg_output_manager = Some(registry.bind::<ZxdgOutputManagerV1, _, _>(
                        name,
                        version.min(3),
                        qh,
                        (),
                    ));
                }
                "wl_output" => {
                    let output = registry.bind::<wl_output::WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        name,
                    );
                    state.outputs.insert(name, OutputRecord::new(name, output));
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                state.handle_global_remove(name);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for ScreencopyState {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        &global_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(rec) = state.outputs.get_mut(&global_name) else {
            return;
        };
        match event {
            wl_output::Event::Geometry {
                x, y, transform, ..
            } => {
                rec.wl_x = x;
                rec.wl_y = y;
                rec.transform = OutputTransform::from_wl_transform(transform);
            }
            wl_output::Event::Mode {
                flags,
                width,
                height,
                ..
            } => {
                let is_current = matches!(flags, WEnum::Value(f) if f.contains(wl_output::Mode::Current));
                if is_current || (rec.physical_w == 0 && rec.physical_h == 0) {
                    rec.physical_w = width.max(0) as u32;
                    rec.physical_h = height.max(0) as u32;
                }
            }
            wl_output::Event::Scale { factor } => {
                rec.integer_scale = factor.max(1);
            }
            wl_output::Event::Name { name } => {
                rec.name = Some(name);
            }
            wl_output::Event::Description { description } => {
                rec.description = Some(description);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, u32> for ScreencopyState {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        &global_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(rec) = state.outputs.get_mut(&global_name) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                rec.logical_x = Some(x);
                rec.logical_y = Some(y);
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                if width > 0 && height > 0 {
                    rec.logical_w = Some(width as u32);
                    rec.logical_h = Some(height as u32);
                }
            }
            zxdg_output_v1::Event::Name { name } if rec.name.is_none() => {
                rec.name = Some(name);
            }
            zxdg_output_v1::Event::Description { description } if rec.description.is_none() => {
                rec.description = Some(description);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for ScreencopyState {
    fn event(
        state: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                if let Some(parsed) = ShmPixelFormat::from_wl_shm(format) {
                    let offer = ShmBufferOffer {
                        format: parsed,
                        width,
                        height,
                        stride,
                    };
                    let replace = state
                        .frame
                        .best_offer
                        .is_none_or(|prev| offer.format.preference_rank() > prev.format.preference_rank());
                    if replace {
                        state.frame.best_offer = Some(offer);
                    }
                }
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => {
                state.frame.buffer_done = true;
            }
            zwlr_screencopy_frame_v1::Event::Flags { flags } => {
                state.frame.y_invert = match flags {
                    WEnum::Value(f) => f.contains(zwlr_screencopy_frame_v1::Flags::YInvert),
                    WEnum::Unknown(raw) => (raw & 1) != 0,
                };
            }
            zwlr_screencopy_frame_v1::Event::Ready { .. } => {
                state.frame.ready = true;
            }
            zwlr_screencopy_frame_v1::Event::Failed => {
                state.frame.failed = true;
            }
            _ => {}
        }
    }
}

delegate_noop!(ScreencopyState: ignore wl_shm::WlShm);
delegate_noop!(ScreencopyState: wl_shm_pool::WlShmPool);
delegate_noop!(ScreencopyState: ignore wl_buffer::WlBuffer);
delegate_noop!(ScreencopyState: ZwlrScreencopyManagerV1);
delegate_noop!(ScreencopyState: ZxdgOutputManagerV1);

/// Pure-Rust Wayland `zwlr_screencopy_manager_v1` client with automatic `zxdg_output_v1`
/// logical geometry discovery and `memfd_create` + `wl_shm` zero-copy buffer reading.
pub struct ScreencopyClient {
    conn: Connection,
    event_queue: EventQueue<ScreencopyState>,
    state: ScreencopyState,
}

impl ScreencopyClient {
    /// Connect to `$WAYLAND_DISPLAY` and bind `wl_shm`, `zwlr_screencopy_manager_v1`,
    /// `zxdg_output_manager_v1` (when present), and all active `wl_output` globals.
    pub fn connect() -> Result<Self, ScreencopyError> {
        let conn = Connection::connect_to_env()?;
        Self::from_connection(conn)
    }

    /// Initialize over an existing Wayland [`Connection`].
    pub fn from_connection(conn: Connection) -> Result<Self, ScreencopyError> {
        let mut event_queue = conn.new_event_queue();
        let qh = event_queue.handle();
        let mut state = ScreencopyState::new();

        let _registry = conn.display().get_registry(&qh, ());
        event_queue.roundtrip(&mut state)?;

        if state.shm.is_none() {
            return Err(ScreencopyError::MissingGlobal("wl_shm"));
        }
        if state.screencopy_manager.is_none() {
            return Err(ScreencopyError::MissingGlobal("zwlr_screencopy_manager_v1"));
        }

        // Attach zxdg_output_v1 to every discovered wl_output to obtain exact fractional logical geometry.
        if let Some(ref xdg_mgr) = state.xdg_output_manager {
            for (&global_name, rec) in &mut state.outputs {
                let xdg_out = xdg_mgr.get_xdg_output(&rec.wl_output, &qh, global_name);
                rec.xdg_output = Some(xdg_out);
            }
        }
        event_queue.roundtrip(&mut state)?;

        if state.outputs.is_empty() {
            return Err(ScreencopyError::NoOutputs);
        }

        Ok(Self {
            conn,
            event_queue,
            state,
        })
    }

    /// Return metadata for all discovered Wayland outputs.
    pub fn outputs(&self) -> Vec<OutputInfo> {
        self.state.outputs.values().map(OutputRecord::to_info).collect()
    }

    /// Resolve an output by connector name (e.g., `"HDMI-A-1"`), or deterministically pick the
    /// primary output (closest to logical origin `(0, 0)`, then lexicographical name) when `None`.
    fn resolve_output_key(&self, output_name: Option<&str>) -> Result<u32, ScreencopyError> {
        if let Some(target) = output_name {
            for (&key, rec) in &self.state.outputs {
                if rec.name.as_deref() == Some(target) {
                    return Ok(key);
                }
            }
            return Err(ScreencopyError::OutputNotFound(target.to_string()));
        }
        self.state
            .outputs
            .iter()
            .min_by_key(|(key, rec)| {
                let info = rec.to_info();
                (
                    info.logical_x != 0 || info.logical_y != 0,
                    info.logical_x.unsigned_abs().saturating_add(info.logical_y.unsigned_abs()),
                    info.name,
                    **key,
                )
            })
            .map(|(&key, _)| key)
            .ok_or(ScreencopyError::NoOutputs)
    }

    fn dispatch_step_with_deadline(&mut self, deadline: Instant) -> Result<(), ScreencopyError> {
        let now = Instant::now();
        if now >= deadline {
            return Err(ScreencopyError::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out waiting for Wayland screencopy frame event",
            )));
        }
        self.conn.flush()?;
        if let Some(guard) = self.event_queue.prepare_read() {
            let remain_ms = deadline
                .saturating_duration_since(now)
                .as_millis()
                .clamp(1, i32::MAX as u128) as i32;
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` references the live Wayland display socket FD for this single poll call.
            let prc = unsafe { libc::poll(&raw mut pfd, 1, remain_ms) };
            if prc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    drop(guard);
                    return Ok(());
                }
                return Err(ScreencopyError::Io(err));
            }
            if prc == 0 {
                drop(guard);
                return Err(ScreencopyError::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for Wayland screencopy socket readiness",
                )));
            }
            if (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
                match guard.read() {
                    Ok(_) => {}
                    Err(wayland_client::backend::WaylandError::Io(err))
                        if err.kind() == io::ErrorKind::WouldBlock => {}
                    Err(err) => return Err(ScreencopyError::Backend(err)),
                }
            }
        }
        self.event_queue.dispatch_pending(&mut self.state)?;
        Ok(())
    }

    /// Capture an entire Wayland output (by connector name, or the primary output if `None`).
    pub fn capture_output(
        &mut self,
        output_name: Option<&str>,
        overlay_cursor: bool,
    ) -> Result<CapturedFrame, ScreencopyError> {
        let key = self.resolve_output_key(output_name)?;
        let info = self.state.outputs[&key].to_info();
        let wl_out = self.state.outputs[&key].wl_output.clone();
        let manager = self
            .state
            .screencopy_manager
            .clone()
            .ok_or(ScreencopyError::MissingGlobal("zwlr_screencopy_manager_v1"))?;
        let qh = self.event_queue.handle();

        self.state.frame = ActiveFrameState::default();
        self.state.active_capture_output_global = Some(key);
        let frame = manager.capture_output(i32::from(overlay_cursor), &wl_out, &qh, ());
        let res = self.finish_frame_capture(frame, &info, info.logical_region());
        self.state.active_capture_output_global = None;
        res
    }

    /// Capture a logical sub-region on a specific Wayland output (or the first output intersecting `region`).
    ///
    /// `region` is in global compositor logical coordinates; it is translated into output-local
    /// logical coordinates and clipped to the output's extents automatically.
    pub fn capture_output_region(
        &mut self,
        output_name: Option<&str>,
        region: CaptureRegion,
        overlay_cursor: bool,
    ) -> Result<CapturedFrame, ScreencopyError> {
        let key = if let Some(name) = output_name {
            self.resolve_output_key(Some(name))?
        } else {
            self.state
                .outputs
                .iter()
                .find(|(_, rec)| rec.to_info().logical_region().intersect(region).is_some())
                .map(|(&k, _)| k)
                .ok_or_else(|| {
                    ScreencopyError::InvalidGeometry(format!(
                        "region ({},{} {}x{}) does not intersect any output",
                        region.x, region.y, region.width, region.height
                    ))
                })?
        };
        let info = self.state.outputs[&key].to_info();
        let clipped = info.logical_region().intersect(region).ok_or_else(|| {
            ScreencopyError::InvalidGeometry(format!(
                "region ({},{} {}x{}) outside output '{}'",
                region.x, region.y, region.width, region.height, info.name
            ))
        })?;

        let local_x = clipped.x - info.logical_x;
        let local_y = clipped.y - info.logical_y;
        let local_w = i32::try_from(clipped.width)
            .map_err(|_| ScreencopyError::InvalidGeometry("region width exceeds i32".into()))?;
        let local_h = i32::try_from(clipped.height)
            .map_err(|_| ScreencopyError::InvalidGeometry("region height exceeds i32".into()))?;

        let wl_out = self.state.outputs[&key].wl_output.clone();
        let manager = self
            .state
            .screencopy_manager
            .clone()
            .ok_or(ScreencopyError::MissingGlobal("zwlr_screencopy_manager_v1"))?;
        let qh = self.event_queue.handle();

        self.state.frame = ActiveFrameState::default();
        self.state.active_capture_output_global = Some(key);
        let frame = manager.capture_output_region(
            i32::from(overlay_cursor),
            &wl_out,
            local_x,
            local_y,
            local_w,
            local_h,
            &qh,
            (),
        );
        let res = self.finish_frame_capture(frame, &info, clipped);
        self.state.active_capture_output_global = None;
        res
    }

    /// Capture every connected Wayland output in sequence.
    pub fn capture_all_outputs(
        &mut self,
        overlay_cursor: bool,
    ) -> Result<Vec<CapturedFrame>, ScreencopyError> {
        let names: Vec<String> = self.outputs().into_iter().map(|o| o.name).collect();
        let mut frames = Vec::with_capacity(names.len());
        for name in names {
            frames.push(self.capture_output(Some(&name), overlay_cursor)?);
        }
        Ok(frames)
    }

    fn finish_frame_capture(
        &mut self,
        frame: ZwlrScreencopyFrameV1,
        output: &OutputInfo,
        logical_bounds: CaptureRegion,
    ) -> Result<CapturedFrame, ScreencopyError> {
        // Wait for buffer parameters (`buffer_done` on v3+, or first `buffer` event on v1/v2)
        // with a strict wall-clock deadline so a stalled compositor or unplugged output never hangs.
        let deadline = Instant::now() + SCREENCOPY_FRAME_TIMEOUT;
        let needs_buffer_done = self.state.screencopy_version >= 3;
        while !self.state.frame.failed {
            let ready_to_copy = if needs_buffer_done {
                self.state.frame.buffer_done
            } else {
                self.state.frame.best_offer.is_some()
            };
            if ready_to_copy {
                break;
            }
            if let Err(err) = self.dispatch_step_with_deadline(deadline) {
                frame.destroy();
                let _ = self.conn.flush();
                return Err(err);
            }
        }

        if self.state.frame.failed {
            frame.destroy();
            let _ = self.conn.flush();
            return Err(ScreencopyError::FrameFailed);
        }

        let Some(offer) = self.state.frame.best_offer else {
            frame.destroy();
            let _ = self.conn.flush();
            return Err(ScreencopyError::NoSupportedFormat);
        };

        let byte_size = match (offer.stride as usize).checked_mul(offer.height as usize) {
            Some(sz) => sz,
            None => {
                frame.destroy();
                let _ = self.conn.flush();
                return Err(ScreencopyError::InvalidGeometry("shm buffer size overflow".into()));
            }
        };
        let shm_mem = match ShmBufferMem::allocate(c"niridesk-screencopy", byte_size) {
            Ok(mem) => mem,
            Err(err) => {
                frame.destroy();
                let _ = self.conn.flush();
                return Err(ScreencopyError::Io(err));
            }
        };

        let shm = match self.state.shm.clone() {
            Some(s) => s,
            None => {
                frame.destroy();
                let _ = self.conn.flush();
                return Err(ScreencopyError::MissingGlobal("wl_shm"));
            }
        };
        let qh = self.event_queue.handle();

        let pool = shm.create_pool(shm_mem.as_fd(), byte_size as i32, &qh, ());
        let buffer = pool.create_buffer(
            0,
            offer.width as i32,
            offer.height as i32,
            offer.stride as i32,
            offer.format.to_wl_shm(),
            &qh,
            (),
        );
        frame.copy(&buffer);
        self.conn.flush()?;

        while !self.state.frame.ready && !self.state.frame.failed {
            if let Err(err) = self.dispatch_step_with_deadline(deadline) {
                frame.destroy();
                buffer.destroy();
                pool.destroy();
                let _ = self.conn.flush();
                return Err(err);
            }
        }

        let failed = self.state.frame.failed;
        let y_invert = self.state.frame.y_invert;

        frame.destroy();
        buffer.destroy();
        pool.destroy();
        let _ = self.conn.flush();

        if failed {
            return Err(ScreencopyError::FrameFailed);
        }

        let raw_rgba = convert_shm_to_rgba(
            shm_mem.as_slice(),
            offer.width,
            offer.height,
            offer.stride,
            offer.format,
            y_invert,
        )?;

        // Normalize rotated/flipped raw buffers only if compositor returned pre-transform axes.
        // For square 90°/270° buffers (`width == height`), orientation cannot be inferred from
        // aspect ratio alone so we trust the compositor's pre-transformed layout.
        let is_square = offer.width == offer.height && logical_bounds.width == logical_bounds.height;
        let needs_transform = output.transform != OutputTransform::Normal
            && (!output.transform.swaps_dimensions()
                || (!is_square
                    && (offer.width > offer.height) != (logical_bounds.width > logical_bounds.height)));

        let (rgba, width, height) = if needs_transform {
            apply_output_transform_rgba(&raw_rgba, offer.width, offer.height, output.transform)?
        } else {
            (raw_rgba, offer.width, offer.height)
        };

        let effective_scale = if logical_bounds.width > 0 {
            f64::from(width) / f64::from(logical_bounds.width)
        } else {
            output.scale
        };

        Ok(CapturedFrame {
            width,
            height,
            rgba,
            logical_x: logical_bounds.x,
            logical_y: logical_bounds.y,
            logical_width: logical_bounds.width,
            logical_height: logical_bounds.height,
            scale: effective_scale,
            output_name: Some(output.name.clone()),
            source_format: offer.format,
            y_inverted: y_invert,
            transform: output.transform,
        })
    }
}

impl Drop for ScreencopyClient {
    fn drop(&mut self) {
        for rec in self.state.outputs.values() {
            if let Some(ref xdg) = rec.xdg_output {
                xdg.destroy();
            }
            if rec.wl_output.version() >= 3 {
                rec.wl_output.release();
            }
        }
        if let Some(ref mgr) = self.state.xdg_output_manager {
            mgr.destroy();
        }
        if let Some(ref mgr) = self.state.screencopy_manager {
            mgr.destroy();
        }
        let _ = self.conn.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_all_four_shm_formats_with_padded_stride_and_y_invert() {
        // 2x2 image with stride = 12 bytes (4 bytes trailing padding per row).
        // Row 0: pixel (0,0), pixel (1,0)
        // Row 1: pixel (0,1), pixel (1,1)
        let width = 2_u32;
        let height = 2_u32;
        let stride = 12_u32;

        // XRGB8888: [B, G, R, X] -> RGBA [R, G, B, 255]
        let raw_xrgb = [
            10, 20, 30, 0, 40, 50, 60, 0, 99, 99, 99, 99, // row 0
            70, 80, 90, 0, 100, 110, 120, 0, 88, 88, 88, 88, // row 1
        ];
        let rgba =
            convert_shm_to_rgba(&raw_xrgb, width, height, stride, ShmPixelFormat::Xrgb8888, false)
                .unwrap();
        assert_eq!(
            rgba,
            vec![
                30, 20, 10, 255, 60, 50, 40, 255, // row 0
                90, 80, 70, 255, 120, 110, 100, 255, // row 1
            ]
        );

        let rgba_inv =
            convert_shm_to_rgba(&raw_xrgb, width, height, stride, ShmPixelFormat::Xrgb8888, true)
                .unwrap();
        assert_eq!(
            rgba_inv,
            vec![
                90, 80, 70, 255, 120, 110, 100, 255, // row 1 -> top
                30, 20, 10, 255, 60, 50, 40, 255, // row 0 -> bottom
            ]
        );

        // ARGB8888 preserves alpha channel.
        let raw_argb = [
            10, 20, 30, 128, 40, 50, 60, 200, 0, 0, 0, 0, // row 0
            70, 80, 90, 64, 100, 110, 120, 255, 0, 0, 0, 0, // row 1
        ];
        let rgba_argb =
            convert_shm_to_rgba(&raw_argb, width, height, stride, ShmPixelFormat::Argb8888, false)
                .unwrap();
        assert_eq!(&rgba_argb[0..4], &[30, 20, 10, 128]);
        assert_eq!(&rgba_argb[8..12], &[90, 80, 70, 64]);

        // XBGR8888: [R, G, B, X] -> RGBA [R, G, B, 255]
        let raw_xbgr = [
            11, 22, 33, 5, 44, 55, 66, 7, 0, 0, 0, 0, // row 0
            77, 88, 99, 9, 111, 122, 133, 1, 0, 0, 0, 0, // row 1
        ];
        let rgba_xbgr =
            convert_shm_to_rgba(&raw_xbgr, width, height, stride, ShmPixelFormat::Xbgr8888, false)
                .unwrap();
        assert_eq!(&rgba_xbgr[0..4], &[11, 22, 33, 255]);
        assert_eq!(&rgba_xbgr[12..16], &[111, 122, 133, 255]);

        // ABGR8888: [R, G, B, A] -> identical RGBA + BGRA swizzle check
        let raw_abgr = [
            11, 22, 33, 44, 55, 66, 77, 88, 0, 0, 0, 0, // row 0
            99, 110, 121, 132, 143, 154, 165, 176, 0, 0, 0, 0, // row 1
        ];
        let rgba_abgr =
            convert_shm_to_rgba(&raw_abgr, width, height, stride, ShmPixelFormat::Abgr8888, true)
                .unwrap();
        assert_eq!(&rgba_abgr[0..4], &[99, 110, 121, 132]);
        assert_eq!(&rgba_abgr[8..12], &[11, 22, 33, 44]);

        let bgra_abgr =
            convert_shm_to_bgra(&raw_abgr, width, height, stride, ShmPixelFormat::Abgr8888, true)
                .unwrap();
        assert_eq!(&bgra_abgr[0..4], &[121, 110, 99, 132]);
    }

    #[test]
    fn cairo_argb32_round_trip_and_output_transforms() {
        let rgba = vec![
            255, 0, 0, 255, // (0,0) red
            0, 255, 0, 255, // (1,0) green
            0, 0, 255, 255, // (2,0) blue
            200, 100, 50, 128, // (0,1) semi-transparent
            255, 255, 255, 255, // (1,1) white
            0, 0, 0, 255, // (2,1) black
        ];
        let cairo_buf = rgba_to_cairo_argb32(&rgba);
        let back = cairo_argb32_to_rgba(&cairo_buf);
        // Opaque pixels round-trip bit-exact; semi-transparent stays within +-1 rounding tolerance.
        assert_eq!(&back[0..12], &rgba[0..12]);
        assert!((i16::from(back[12]) - 200).abs() <= 1);
        assert_eq!(back[15], 128);

        // Rotated90 turns 3x2 into 2x3; Rotated90 applied 4 times is identity!
        let (r1, w1, h1) =
            apply_output_transform_rgba(&rgba, 3, 2, OutputTransform::Rotated90).unwrap();
        assert_eq!((w1, h1), (2, 3));
        let (r2, w2, h2) =
            apply_output_transform_rgba(&r1, w1, h1, OutputTransform::Rotated90).unwrap();
        assert_eq!((w2, h2), (3, 2));
        let (r3, w3, h3) =
            apply_output_transform_rgba(&r2, w2, h2, OutputTransform::Rotated90).unwrap();
        let (r4, w4, h4) =
            apply_output_transform_rgba(&r3, w3, h3, OutputTransform::Rotated90).unwrap();
        assert_eq!((w4, h4), (3, 2));
        assert_eq!(r4, rgba);
    }

    #[test]
    fn fractional_125x_logical_crop_maps_cleanly_to_4k_physical_pixels() {
        let output_logical = CaptureRegion::new(0, 0, 3072, 1728);
        let sel = CaptureRegion::new(100, 200, 800, 600);
        let (px, py, pw, ph) =
            logical_rect_to_physical_crop(sel, output_logical, 3840, 2160).unwrap();
        assert_eq!((px, py, pw, ph), (125, 250, 1000, 750));

        // Full-output region maps to exact 3840x2160.
        let full =
            logical_rect_to_physical_crop(output_logical, output_logical, 3840, 2160).unwrap();
        assert_eq!(full, (0, 0, 3840, 2160));
    }

    #[test]
    fn memfd_shm_buffer_allocation_and_readback() {
        let shm = ShmBufferMem::allocate(c"test-screencopy-shm", 4096).unwrap();
        assert_eq!(shm.as_slice().len(), 4096);
        assert!(shm.as_slice().iter().all(|&b| b == 0));
    }
}
