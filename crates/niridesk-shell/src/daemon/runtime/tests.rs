//! Focused unit tests for daemon runtime sanitization and startup/showcase bounds.
//!
//! ## Coverage
//! - Whitespace-first Unicode Bidi/control stripping and UTF-8-safe truncation in `sanitize.rs`.
//! - Safe clamping of prewarm `after-paint` wait timeouts and showcase render dimensions.

use super::prewarm::{MAX_PREWARM_WAIT_MS, MIN_PREWARM_WAIT_MS, clamp_prewarm_timeout_ms};
use super::sanitize::{extract_panic_message, sanitize_panic_message};
use super::showcase::{
    MAX_SHOWCASE_DIM, MIN_SHOWCASE_HEIGHT, MIN_SHOWCASE_WIDTH, clamp_showcase_dimensions,
};

#[test]
fn sanitize_panic_message_collapses_whitespace_strips_bidi_and_bounds_utf8() {
    let dirty = "  \t\nalpha\u{202E}beta\u{0000}gamma\t\n\u{061C}\u{200E}\u{200F}\u{202A}\u{2066}\u{2069}\x1b[31m delta  ";
    assert_eq!(sanitize_panic_message(dirty, 80), "alphabetagamma [31m delta");

    let pure_bidi = "\u{202E}\u{2066}\u{0000}\n\t";
    assert_eq!(sanitize_panic_message(pure_bidi, 80), "");
    assert_eq!(extract_panic_message(&pure_bidi, "fallback"), "fallback");

    let owned = String::from("  boom\nnow  ");
    assert_eq!(extract_panic_message(&owned, "fallback"), "boom now");
    assert_eq!(extract_panic_message(&42_u32, "fallback"), "fallback");

    let multibyte = "你好世界";
    assert_eq!(sanitize_panic_message(multibyte, 7), "你好");
    assert_eq!(sanitize_panic_message("anything", 0), "");
}

#[test]
fn prewarm_and_showcase_bounds_clamp_degenerate_values() {
    assert_eq!(clamp_prewarm_timeout_ms(0), MIN_PREWARM_WAIT_MS);
    assert_eq!(clamp_prewarm_timeout_ms(350), 350);
    assert_eq!(clamp_prewarm_timeout_ms(u64::MAX), MAX_PREWARM_WAIT_MS);

    assert_eq!(
        clamp_showcase_dimensions(-50, 0),
        (MIN_SHOWCASE_WIDTH, MIN_SHOWCASE_HEIGHT)
    );
    assert_eq!(clamp_showcase_dimensions(720, 900), (720, 900));
    assert_eq!(
        clamp_showcase_dimensions(100_000, i32::MAX),
        (MAX_SHOWCASE_DIM, MAX_SHOWCASE_DIM)
    );
}
