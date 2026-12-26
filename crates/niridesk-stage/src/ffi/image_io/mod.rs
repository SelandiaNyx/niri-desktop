//! Zero-`gdk-pixbuf` / zero-`libglycin` static image decoder and procedural fallback generator.
//!
//! # Responsibilities
//! - Sniffs image format strictly via magic bytes ([`ImageFormat`]) with extension fallback for
//!   [`load_static_image_rgba`].
//! - Reads static wallpaper files via a single non-blocking open (`O_NONBLOCK` + `fstat` regular
//!   file check + [`MAX_COMPRESSED_FILE_BYTES`] cap) so magic sniffing and decoding share one FD
//!   with zero TOCTOU race and unknown formats bail out after reading at most 16 header bytes.
//! - Dispatches to in-memory runtime `dlopen` decoders in [`png_codec`] (`libpng16.so.16`),
//!   [`jpeg_webp`] (`libturbojpeg.so.0` / `libwebp.so.7`), and procedural fallback synthesis in
//!   [`procedural`].
//!
//! # Non-Responsibilities
//! - Does NOT initialize GTK4, GDK4, `gdk-pixbuf`, `libglycin`, or `libmpv`.
//! - Does NOT decode animated/vector/next-gen formats (SVG/GIF/AVIF/JXL) — returns explicit errors
//!   so `niridesk-shell` can gracefully fall back to GTK4.
//!
//! # Safety & Invariants
//! - Enforces [`MAX_DECODED_PIXELS`] (64 MP) and [`MAX_COMPRESSED_FILE_BYTES`] (128 MiB) before
//!   allocating decoded pixel buffers.
//! - Always releases codec allocations (`png_image_free` / `tjDestroy` / `WebPFree`) via RAII
//!   drop guards on every return path.

// C ABI libpng/libturbojpeg/libwebp structs and constants mirror system headers for runtime `dlopen`.
#![allow(non_camel_case_types, dead_code)]

mod jpeg_webp;
mod png_codec;
mod procedural;

#[cfg(test)]
mod tests;

use std::io::{ErrorKind, Read};
use std::path::Path;

use super::DynLib;

pub use jpeg_webp::decode_jpeg_rgba_via_turbojpeg;
pub use procedural::generate_procedural_wallpaper_rgba;

/// Hard safety cap against malformed huge dimensions / decompression bombs (64 megapixels).
pub const MAX_DECODED_PIXELS: usize = 64 * 1024 * 1024;

/// Hard cap on compressed PNG/JPEG/WebP file bytes read into memory (128 MiB).
pub const MAX_COMPRESSED_FILE_BYTES: u64 = 128 * 1024 * 1024;

/// Decoded tightly packed sRGB `RGBA8` pixel buffer (top-down row order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedRgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Detected container format from file magic bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Webp,
    Jpeg,
    Unknown,
}

/// Sniff image format from leading magic bytes.
pub fn sniff_image_format(bytes: &[u8]) -> ImageFormat {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        ImageFormat::Png
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        ImageFormat::Webp
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ImageFormat::Jpeg
    } else {
        ImageFormat::Unknown
    }
}

/// Returns `true` when `path`'s extension is one of the static formats decoded natively by
/// `niridesk-stage` (`.png`, `.jpg`, `.jpeg`, `.webp`).
pub fn is_supported_static_image_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp")
    )
}

/// Probe runtime availability of `libpng16.so.16`, `libturbojpeg.so.0`, and `libwebp.so.7`.
pub fn probe_image_codecs() -> Vec<(&'static str, Result<(), String>)> {
    ["libpng16.so.16", "libturbojpeg.so.0", "libwebp.so.7"]
        .into_iter()
        .map(|soname| (soname, DynLib::open(soname).map(|_| ())))
        .collect()
}

/// Open `path` once with `O_NONBLOCK` and verify via `fstat` that it is a regular file within
/// [`MAX_COMPRESSED_FILE_BYTES`].
fn open_regular_nonblocking(path: &Path) -> Result<(std::fs::File, u64), String> {
    use std::os::unix::fs::OpenOptionsExt;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|err| format!("failed to open '{}': {err}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|err| format!("failed to stat '{}': {err}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "refusing non-regular image file '{}'",
            path.display()
        ));
    }
    if meta.len() > MAX_COMPRESSED_FILE_BYTES {
        return Err(format!(
            "image file '{}' ({} bytes) exceeds safety limit ({MAX_COMPRESSED_FILE_BYTES} bytes)",
            path.display(),
            meta.len()
        ));
    }
    Ok((file, meta.len()))
}

fn read_up_to(file: &mut std::fs::File, len: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = vec![0u8; len];
    let mut filled = 0usize;
    while filled < len {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    buf.truncate(filled);
    Ok(buf)
}

fn read_remainder_bounded(
    file: std::fs::File,
    mut buf: Vec<u8>,
    hint_len: u64,
    path: &Path,
) -> Result<Vec<u8>, String> {
    let remaining_cap = MAX_COMPRESSED_FILE_BYTES.saturating_sub(buf.len() as u64);
    let target_cap = usize::try_from(hint_len)
        .unwrap_or(64 * 1024)
        .min(MAX_COMPRESSED_FILE_BYTES as usize);
    if target_cap > buf.capacity() {
        buf.reserve(target_cap - buf.capacity());
    }
    file.take(remaining_cap.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|err| format!("failed to read '{}': {err}", path.display()))?;
    if buf.len() as u64 > MAX_COMPRESSED_FILE_BYTES {
        return Err(format!(
            "image file '{}' exceeds safety limit ({MAX_COMPRESSED_FILE_BYTES} bytes)",
            path.display()
        ));
    }
    Ok(buf)
}

/// Decode a static PNG, JPEG, or WebP wallpaper file into tightly packed `RGBA8` pixels.
///
/// Opens `path` once, sniffs format from the first 16 bytes (with lowercase extension fallback),
/// rejects unsupported formats immediately before reading the file body, and decodes directly from
/// the bounded in-memory buffer with zero TOCTOU race.
pub fn load_static_image_rgba(path: &Path) -> Result<DecodedRgbaImage, String> {
    let (mut file, file_len) = open_regular_nonblocking(path)?;
    let header = read_up_to(&mut file, 16)
        .map_err(|err| format!("failed to read header of '{}': {err}", path.display()))?;
    let fmt = match sniff_image_format(&header) {
        ImageFormat::Unknown => match path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("png") => ImageFormat::Png,
            Some("jpg" | "jpeg") => ImageFormat::Jpeg,
            Some("webp") => ImageFormat::Webp,
            _ => ImageFormat::Unknown,
        },
        detected => detected,
    };

    if fmt == ImageFormat::Unknown {
        return Err(format!(
            "unsupported static image format for '{}' (niridesk-stage supports PNG, JPEG, WebP)",
            path.display()
        ));
    }

    let data = read_remainder_bounded(file, header, file_len, path)?;
    match fmt {
        ImageFormat::Png => png_codec::decode_png_bytes(&data, path),
        ImageFormat::Jpeg => jpeg_webp::decode_jpeg_bytes(&data, path),
        ImageFormat::Webp => jpeg_webp::decode_webp_bytes(&data, path),
        ImageFormat::Unknown => Err(format!(
            "unsupported static image format for '{}' (niridesk-stage supports PNG, JPEG, WebP)",
            path.display()
        )),
    }
}

/// Backward-compatible alias for [`load_static_image_rgba`].
pub fn decode_image_file(path: &Path) -> Result<DecodedRgbaImage, String> {
    load_static_image_rgba(path)
}

pub(super) fn read_bounded_file(path: &Path) -> Result<Vec<u8>, String> {
    let (file, file_len) = open_regular_nonblocking(path)?;
    read_remainder_bounded(file, Vec::new(), file_len, path)
}

#[cfg(test)]
pub(super) fn read_header(path: &Path, len: usize) -> Result<Vec<u8>, String> {
    let (mut file, _file_len) = open_regular_nonblocking(path)?;
    read_up_to(&mut file, len)
        .map_err(|err| format!("failed to read header of '{}': {err}", path.display()))
}
