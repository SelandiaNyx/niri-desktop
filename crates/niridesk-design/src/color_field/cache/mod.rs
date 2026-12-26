//! Shared SHA-256 disk-cached color-field extraction helper used identically by BOTH
//! `niridesk-shell` (static wallpapers) and `niridesk-wallpaperd` (static images).
//!
//! ## What This Module Owns
//! - Pure-Rust streaming FIPS 180-4 SHA-256 ([`sha256_bytes`], [`sha256_file`]) via [`sha256`]
//!   with zero external crypto crate dependencies.
//! - [`default_color_cache_dir`] resolving `$XDG_CACHE_HOME/niridesk/color-cache`.
//! - [`extract_or_load_cached_color_field`]: single shared entry point performing content-addressed
//!   cache lookup (`<sha256>_v1.json`), invoking the caller's lightweight RGBA decoder ONLY on
//!   cache miss, running [`extract_color_field_from_rgba`], and atomically persisting `0600` JSON
//!   via [`codec`] and [`storage`].
//!
//! ## What This Module Does NOT Own
//! - Image decoding (callers inject `gdk_pixbuf` or `decode_static_image` via closure so
//!   `niridesk-design` remains 100% free of GTK/image-crate runtime dependencies).
//! - Race-guard generation counters (owned by `niridesk-shell` wallpaper pipeline).
//!
//! ## Security & Fault-Isolation Boundaries
//! - Rejects symlinks on cache directory/files and refuses input files larger than 128 MiB so a
//!   corrupt/malicious cache entry or huge blob can never cause OOM or arbitrary file overwrite.
//! - Cache write errors are non-fatal: extraction still succeeds and returns the computed frame.

mod codec;
mod sha256;
mod storage;

#[cfg(test)]
mod tests;

use std::env;
use std::path::{Path, PathBuf};

use super::quantize::{ColorFieldFrame, extract_color_field_from_rgba};
pub use sha256::{sha256_bytes, sha256_file};
use storage::{read_cached_frame, write_cached_frame_atomic};

/// On-disk schema tag appended to SHA-256 cache filenames so algorithm upgrades auto-invalidate.
pub const COLOR_CACHE_SCHEMA_VERSION: &str = "v1";

/// Resolve `$XDG_CACHE_HOME/niridesk/color-cache` (falling back to `$HOME/.cache/...`),
/// enforcing the Freedesktop XDG requirement that both environment values are absolute paths.
pub fn default_color_cache_dir() -> Option<PathBuf> {
    let base = env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|h| h.join(".cache"))
        })?;
    Some(base.join("niridesk").join("color-cache"))
}

/// Shared color-field extraction + content-addressed SHA-256 disk cache.
///
/// On a cache hit (`<cache_dir>/<sha256>_v1.json`), returns the cached [`ColorFieldFrame`] in
/// `<0.1 ms` without calling `decode_rgba`. On a cache miss, calls `decode_rgba(image_path)` ->
/// [`extract_color_field_from_rgba`] and atomically persists `0600` JSON for future switches.
pub fn extract_or_load_cached_color_field<F>(
    cache_dir: Option<&Path>,
    image_path: &Path,
    decode_rgba: F,
) -> Option<ColorFieldFrame>
where
    F: FnOnce(&Path) -> Option<(Vec<u8>, u32, u32)>,
{
    let digest = sha256_file(image_path);

    if let (Some(dir), Some(hash)) = (cache_dir, digest.as_deref()) {
        let cache_file = dir.join(format!("{hash}_{COLOR_CACHE_SCHEMA_VERSION}.json"));
        if let Some(cached) = read_cached_frame(&cache_file) {
            return Some(cached);
        }
    }

    let (rgba, width, height) = decode_rgba(image_path)?;
    let frame = extract_color_field_from_rgba(&rgba, width, height);

    if let (Some(dir), Some(hash)) = (cache_dir, digest.as_deref()) {
        let cache_file = dir.join(format!("{hash}_{COLOR_CACHE_SCHEMA_VERSION}.json"));
        let _ = write_cached_frame_atomic(dir, &cache_file, &frame);
    }

    Some(frame)
}
