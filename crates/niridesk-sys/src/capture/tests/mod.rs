//! Unit tests for `niridesk_sys::capture`.
//!
//! Covers recorder CLI args, Tesseract fallback resolution, 24-color swatch ring + JSON mirror,
//! collision-free atomic capture writes, `niridesk-capture` JSON contracts, recorder config
//! symlink/oversize rejection, and OCR language-spec/input-size safety guards.
//!
//! Split by responsibility:
//! - [`history_and_paths`]: Swatch ring buffer, atomic capture paths, and JSON/path validation.
//! - [`ocr_and_record`]: Tesseract OCR language/size guards and screen recorder tests.

use std::env;
use std::path::{Path, PathBuf};

use super::CaptureError;

mod history_and_paths;
mod ocr_and_record;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

fn unique_test_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    env::temp_dir().join(format!("niridesk-cap-{tag}-{}-{nanos}", std::process::id()))
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), CaptureError> {
    // Use `O_CREAT|O_EXCL|O_NOFOLLOW` with `0o600` before writing so screenshots/swatches are
    // never briefly world-readable under the process umask.
    crate::fs_safe::atomic_write_bytes_strict(path, bytes, 0o600, true)?;
    Ok(())
}
