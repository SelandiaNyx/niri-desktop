//! Whitespace-first Bidi/control text sanitization, bounded image header dimension sniffing,
//! and resolution/aspect ratio classification for `wallpaper_engine::scanner::library_scan`.
//!
//! - **What this file owns**: `sanitize_wallpaper_text`, length/count bounds constants,
//!   `sniff_file_dimensions_fast`, and `classify_resolution_and_aspect`.
//! - **Explicitly does NOT touch**: Filesystem traversal (`scan_roots.rs`), `project.json`
//!   loading (`project_parser.rs`), or Steam VDF/SHA-256 helpers (`dedup_and_import.rs`).
//! - **Safety & performance boundaries**:
//!   - Collapses whitespace BEFORE `is_control()` so `\t`/`\r`/`\n` become word-separating spaces
//!     rather than gluing adjacent tokens together.
//!   - Strips Unicode Bidi override/isolate marks and invisible zero-width format characters.
//!   - Caps JPEG header reads at 64 KiB (EXIF blocks often push SOF0/SOF2 past 4 KiB) and other
//!     image headers at 4 KiB.

use std::fs;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::db::sniff_image_dimensions;
use crate::wallpaper_engine::scanner::models::{AspectCategory, WallpaperResolution};

pub(super) const MAX_TITLE_CHARS: usize = 256;
pub(super) const MAX_TAG_CHARS: usize = 64;
pub(super) const MAX_TAGS: usize = 64;
pub(super) const MAX_CONTENT_RATING_CHARS: usize = 32;

/// Return `true` for Unicode Bidi override/isolate marks and invisible zero-width format chars.
pub(in crate::wallpaper_engine::scanner) fn is_bidi_or_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip Bidi/format and control characters, collapse whitespace runs into single spaces
/// (checked BEFORE `is_control()` so `\t`/`\n`/`\r` do not glue tokens), trim, and cap length.
/// Returns `None` if nothing visible remains.
pub(super) fn sanitize_wallpaper_text(raw: &str, max_chars: usize) -> Option<String> {
    if max_chars == 0 {
        return None;
    }
    let mut out = String::new();
    let mut char_count = 0usize;
    let mut pending_space = false;

    for ch in raw.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            pending_space = char_count > 0;
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            if char_count >= max_chars {
                break;
            }
            out.push(' ');
            char_count += 1;
            pending_space = false;
        }
        if char_count >= max_chars {
            break;
        }
        out.push(ch);
        char_count += 1;
        if char_count >= max_chars {
            break;
        }
    }

    let trimmed = out.trim_end();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Read a bounded prefix of an image file to sniff its `(width, height)` without full decoding.
pub(super) fn sniff_file_dimensions_fast(path: &Path) -> Option<(u32, u32)> {
    // Reject symlinks and non-regular files atomically via `O_NOFOLLOW | O_NONBLOCK` + `fstat`
    // so a swapped FIFO or symlink cannot block or escape the library root.
    let mut f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    // EXIF-rich JPEGs often place SOF0/SOF2 past 4 KiB; read up to 64 KiB for JPEG headers.
    let cap = if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"))
    {
        65_536
    } else {
        4096
    };
    let mut header = vec![0_u8; cap];
    let n = f.read(&mut header).ok()?;
    if n < 24 {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        _ => "",
    };
    sniff_image_dimensions(mime, &header[..n])
}

/// Classify a wallpaper's resolution tier and aspect category using Workshop tags and optional
/// sniffed pixel dimensions (pixel dimensions always override tag-derived aspect ratios).
pub(super) fn classify_resolution_and_aspect(
    tags: &[String],
    dims: Option<(u32, u32)>,
) -> (WallpaperResolution, AspectCategory) {
    let joined = tags.join(" ").to_ascii_lowercase();

    let mut aspect = if joined.contains("ultrawide")
        || joined.contains("3440 x 1440")
        || joined.contains("2560 x 1080")
        || joined.contains("21:9")
        || joined.contains("32:9")
    {
        AspectCategory::Ultrawide21x9
    } else if joined.contains("portrait") || joined.contains("mobile") {
        AspectCategory::Portrait
    } else {
        AspectCategory::Standard16x9
    };

    let mut res =
        if joined.contains("3840 x 2160") || joined.contains("4k") || joined.contains("wuhd") {
            WallpaperResolution::Uhd4K
        } else if joined.contains("2560 x 1440") || joined.contains("2k") {
            WallpaperResolution::Qhd2K
        } else if joined.contains("1920 x 1080") || joined.contains("1080") {
            WallpaperResolution::Fhd1080p
        } else if aspect == AspectCategory::Ultrawide21x9 {
            WallpaperResolution::Ultrawide
        } else if aspect == AspectCategory::Portrait {
            WallpaperResolution::Portrait
        } else {
            WallpaperResolution::Unknown
        };

    if let Some((w, h)) = dims
        && w > 0
        && h > 0
    {
        let ratio = (w as f64) / (h as f64);
        if ratio < 0.9 {
            aspect = AspectCategory::Portrait;
        } else if ratio >= 2.1 {
            aspect = AspectCategory::Ultrawide21x9;
        } else if (1.5..2.1).contains(&ratio) {
            aspect = AspectCategory::Standard16x9;
        } else {
            aspect = AspectCategory::Other;
        }

        if res == WallpaperResolution::Unknown {
            res = if aspect == AspectCategory::Portrait {
                WallpaperResolution::Portrait
            } else if aspect == AspectCategory::Ultrawide21x9 {
                WallpaperResolution::Ultrawide
            } else if w >= 3840 || h >= 2160 {
                WallpaperResolution::Uhd4K
            } else if w >= 2560 || h >= 1440 {
                WallpaperResolution::Qhd2K
            } else if w >= 1920 || h >= 1080 {
                WallpaperResolution::Fhd1080p
            } else {
                WallpaperResolution::Unknown
            };
        }
    }

    (res, aspect)
}
