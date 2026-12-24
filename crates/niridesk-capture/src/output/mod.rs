//! Image surface codec, atomic PNG persistence (`~/Pictures/Screenshots/Screenshot_<ts>.png`),
//! Wayland clipboard integration (`wl-copy`), and offline Tesseract OCR (`chi_sim+eng` -> `eng`).
//!
//! # Submodules
//! - [`paths_and_io`]: `PATH` lookup, `getpwuid_r` home discovery, `0o700` private temp dir,
//!   atomic `O_CREAT | O_EXCL | O_NOFOLLOW | 0o600` writes, and zero-TOCTOU bounded reads.
//! - [`image_codec`]: Cairo `ImageSurface` / PNG codec with `IHDR` bomb pre-checks and single-read
//!   `PixbufLoader` `size-prepared` bomb-safe decoding for non-PNG formats (including 1/2-channel
//!   grayscale images).
//! - [`clipboard_ocr`]: bounded subprocess execution, `wl-copy` clipboard helpers, and Tesseract
//!   OCR with strict language-token validation.

mod clipboard_ocr;
mod image_codec;
mod paths_and_io;

#[cfg(test)]
mod tests;

pub use clipboard_ocr::{
    OcrResult, copy_bytes_to_wl_clipboard, copy_png_to_clipboard, copy_text_to_clipboard,
    list_installed_tesseract_langs, parse_tesseract_list_langs, resolve_ocr_language_spec,
    run_ocr_on_png_bytes,
};
pub use image_codec::{
    MAX_CAPTURE_IMAGE_PIXELS, captured_frame_to_surface, load_image_file_to_surface,
    png_bytes_to_surface, surface_to_png_bytes,
};
pub use paths_and_io::{
    command_in_path, default_screenshots_dir, find_command_in_path, format_local_timestamp,
    resolve_save_path, unique_screenshot_path, write_bytes_atomic,
};
pub(crate) use paths_and_io::{
    current_unix_home_dir, private_runtime_or_temp_dir, read_bytes_bounded,
};
