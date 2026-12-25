//! Clipboard 2.0 pure-Rust local paste transforms, strict `http(s)` URL launcher, and
//! hardened offline Tesseract inline image OCR runner for Omni-Ray.
//!
//! ## Submodules
//! - `transforms`: HTML-to-plain-text stripping (delimiter-checked `<script>`/`<style>` blocks,
//!   literal `<` preservation for math/code, numeric entity decoding), JSON pretty-printing, and
//!   detached `gio open --` / `xdg-open` fallback URL launcher.
//! - `ocr_runner`: `env_clear()`, `process_group(0)`, single shared wall-clock budget, named
//!   pipe helper threads, `SIGKILL`+`wait()` reaping, and `64 KiB` stdout/stderr cap.
//! - `tests`: unit tests covering transforms, entity decoding, timeouts, output caps, and env isolation.
//!
//! ## What This Module Does NOT Own
//! - SQLite storage or category definitions (`niridesk_sys::db`).
//! - Screen-region selection OCR (`niridesk-capture` / `niridesk_sys::capture`).
//! - GTK4 widget construction (`list_rendering.rs`) or event wiring (`mod.rs`).

mod ocr_runner;
#[cfg(test)]
mod tests;
mod transforms;

pub use niridesk_sys::db::extract_safe_http_url;
pub(crate) use ocr_runner::{
    INLINE_OCR_TIMEOUT, InlineOcrError, MAX_OCR_IMAGE_BYTES, run_inline_tesseract_ocr,
};
pub(crate) use transforms::{format_json_pretty, open_http_url_detached, transform_to_plain_text};
