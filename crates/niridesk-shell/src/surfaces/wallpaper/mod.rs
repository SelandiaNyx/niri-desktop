//! Surface 6: Native GPU Crossfade & Multi-Resolution `Wallpaper Layer`
//! (`namespace = "niridesk-wallpaper"`, `Layer::Background`).
//!
//! # Responsibilities
//! - `paintable`: Vulkan/NGL GSK `AdaptedWallpaperPaintable`, procedural theme gradient fallback,
//!   and aspect-ratio/blur-rect/crossfade duration math.
//! - `surface`: `WallpaperSurface` dual-slot crossfade `gtk4::Stack`, bounded zero-TOCTOU image
//!   decoding, and weak-referenced frame-safe lifecycle hooks.
//!
//! # Safety & Invariants
//! - Image decoding reads via `niridesk_sys::fs_safe::read_bytes_bounded_strict` (`64 MiB` cap)
//!   before decoding from bytes so FIFOs, directories, and oversized files never stall or OOM.
//! - Idle/async/timeout closures hold `glib::WeakRef` handles so suspended or destroyed windows
//!   never leak.

mod decode;
mod paintable;
mod surface;

#[cfg(test)]
mod tests;

pub(crate) use decode::decode_wallpaper_texture_bounded;
pub use paintable::AdaptedWallpaperPaintable;
pub use surface::WallpaperSurface;
