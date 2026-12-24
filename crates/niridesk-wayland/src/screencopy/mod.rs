//! Pure-Rust Wayland `zwlr_screencopy_manager_v1` screen capture engine using `memfd_create` +
//! `wl_shm` + `zxdg_output_manager_v1` / `wl_output` logical geometry & fractional-scale metadata.
//!
//! Replaces external `grim` subprocesses with direct zero-helper compositor framebuffer capture
//! supporting `XRGB8888`, `ARGB8888`, `XBGR8888`, and `ABGR8888` pixel formats, `y_invert`
//! vertical flip, output transforms, and exact fractional DPI crop math (e.g., 4K `3840×2160` @ `1.25×`).
//!
//! - **Owns**: Thin module facade exporting `screencopy/{types,pixel_ops,shm_and_dispatch,client}`.

mod client;
mod pixel_ops;
mod shm_and_dispatch;
mod types;

#[cfg(test)]
mod tests;

pub use client::ScreencopyClient;
pub use pixel_ops::{
    apply_output_transform_rgba, cairo_argb32_to_rgba, convert_shm_to_bgra, convert_shm_to_rgba,
    crop_rgba, logical_rect_to_physical_crop, rgba_to_bgra, rgba_to_cairo_argb32,
};
pub use types::{
    CaptureRegion, CapturedFrame, MAX_SCREENCOPY_BYTES, OutputInfo, OutputTransform,
    ScreencopyError, ShmPixelFormat,
};
