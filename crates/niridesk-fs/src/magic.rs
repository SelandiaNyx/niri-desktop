//! Raster image magic-byte header verification (`PNG`, `JPEG`, `WebP`).
//!
//! - **What this file owns**: Pure in-memory prefix inspection (`has_valid_image_magic`) to
//!   reject spoofed non-image files before passing buffers to decoders or persisting wallpapers.
//! - **Explicitly does NOT touch**: Filesystem I/O (`io.rs`), image decoding, or thumbnailing.
//! - **Safety & fault-isolation invariants**: Pure slice bounds-checked function; never panics
//!   on empty or truncated buffers.

/// Verify leading magic bytes correspond to a supported raster image (`PNG`, `JPEG`, or `WebP`).
pub fn has_valid_image_magic(bytes: &[u8]) -> bool {
    const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
    const JPEG_MAGIC: &[u8] = b"\xFF\xD8\xFF";

    if bytes.len() >= PNG_MAGIC.len() && bytes[..PNG_MAGIC.len()] == *PNG_MAGIC {
        return true;
    }
    if bytes.len() >= JPEG_MAGIC.len() && bytes[..JPEG_MAGIC.len()] == *JPEG_MAGIC {
        return true;
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return true;
    }
    false
}
