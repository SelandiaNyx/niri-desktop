//! Focused unit tests for daemon runtime sanitization and startup/showcase bounds.
//!
//! ## Coverage
//! - Whitespace-first Unicode Bidi/control stripping and UTF-8-safe byte truncation in `sanitize.rs`.
//! - Safe `extract_panic_message` downcasting, fallback handling, and `MAX_PANIC_MSG_BYTES` cap.
//! - Boundary clamping of prewarm `after-paint` wait timeouts and showcase render dimensions.

use std::any::Any;

use super::prewarm::{MAX_PREWARM_WAIT_MS, MIN_PREWARM_WAIT_MS, clamp_prewarm_timeout_ms};
use super::sanitize::{MAX_PANIC_MSG_BYTES, extract_panic_message, sanitize_panic_message};
use super::showcase::{
    MAX_SHOWCASE_DIM, MIN_SHOWCASE_HEIGHT, MIN_SHOWCASE_WIDTH, clamp_showcase_dimensions,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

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
fn sanitize_panic_message_strips_all_17_bidi_and_invisible_format_chars() {
    let mut joined = String::from("left");
    for ch in ALL_17_BIDI {
        let wrapped = format!("a{ch}b");
        assert_eq!(sanitize_panic_message(&wrapped, 16), "ab", "wrap {ch:?}");
        let alone = ch.to_string();
        assert_eq!(sanitize_panic_message(&alone, 16), "", "alone {ch:?}");
        joined.push(ch);
    }
    joined.push_str("right");
    assert_eq!(sanitize_panic_message(&joined, 64), "leftright");
    assert_eq!(
        sanitize_panic_message("\u{202E}  alpha\u{200B}  \u{FEFF}", 32),
        "alpha"
    );
}

#[test]
fn sanitize_panic_message_collapses_unicode_and_control_whitespace_before_stripping() {
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut seen = 0_usize;
    for ch in controls {
        seen += 1;
        let sample = format!("a{ch}b");
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_panic_message(&sample, 16),
            expected,
            "control {ch:?}"
        );
    }
    assert_eq!(seen, 65);

    assert_eq!(
        sanitize_panic_message("\u{00A0}\u{2003}a\u{2028}b\u{2029}c\u{3000}", 32),
        "a b c"
    );
    assert_eq!(sanitize_panic_message("a\u{0000} \u{202E}b", 16), "a b");
    assert_eq!(sanitize_panic_message("a \u{0000} b", 3), "a b");
    assert_eq!(sanitize_panic_message("\x1b[2J\x07ok\x7f\u{009F}", 32), "[2Jok");
    assert_eq!(
        sanitize_panic_message("é…中🦀\u{061B}\u{2010}\u{FFFD}", 64),
        "é…中🦀\u{061B}\u{2010}\u{FFFD}"
    );
}

#[test]
fn sanitize_panic_message_truncates_on_utf8_boundaries_and_pending_space() {
    assert_eq!(sanitize_panic_message("", 10), "");
    assert_eq!(sanitize_panic_message("abc", 0), "");
    assert_eq!(sanitize_panic_message("ab", 1), "a");
    assert_eq!(sanitize_panic_message("éé", 3), "é");
    assert_eq!(sanitize_panic_message("éé", 4), "éé");
    assert_eq!(sanitize_panic_message("你好世界", 6), "你好");
    assert_eq!(sanitize_panic_message("你好世界", 8), "你好");
    assert_eq!(sanitize_panic_message("你好世界", 9), "你好世");
    assert_eq!(sanitize_panic_message("🦀", 1), "");
    assert_eq!(sanitize_panic_message("🦀", 3), "");
    assert_eq!(sanitize_panic_message("🦀", 4), "🦀");
    assert_eq!(sanitize_panic_message("🦀a", 4), "🦀");
    assert_eq!(sanitize_panic_message("🦀a", 5), "🦀a");
    assert_eq!(sanitize_panic_message("a🦀", 4), "a");
    assert_eq!(sanitize_panic_message("a🦀", 5), "a🦀");
    assert_eq!(sanitize_panic_message("🦀é你", 5), "🦀");
    assert_eq!(sanitize_panic_message("🦀é你", 6), "🦀é");
    assert_eq!(sanitize_panic_message("🦀é你", 8), "🦀é");
    assert_eq!(sanitize_panic_message("🦀é你", 9), "🦀é你");

    // Pending word separator must count toward `max_bytes` and must not leave a trailing space.
    assert_eq!(sanitize_panic_message("a b", 2), "a");
    assert_eq!(sanitize_panic_message("a b", 3), "a b");
    assert_eq!(sanitize_panic_message("a 🦀", 5), "a");
    assert_eq!(sanitize_panic_message("a 🦀", 6), "a 🦀");
    assert_eq!(sanitize_panic_message("hi é", 4), "hi");
    assert_eq!(sanitize_panic_message("hi é", 5), "hi é");
    assert_eq!(sanitize_panic_message("a\u{202E}\u{0000}🦀", 4), "a");
    assert_eq!(sanitize_panic_message("\u{202E}\u{0000}🦀", 4), "🦀");
    assert_eq!(sanitize_panic_message("a b\u{202E}c", 3), "a b");
    assert_eq!(sanitize_panic_message("a\u{0000}b", 2), "ab");
    assert_eq!(sanitize_panic_message("alpha\nbeta", usize::MAX), "alpha beta");
}

#[test]
fn sanitize_panic_message_handles_leading_trailing_noise_and_idempotence() {
    assert_eq!(
        sanitize_panic_message("\t\n\r\u{0085}\u{3000}\u{202E}ok", 16),
        "ok"
    );
    assert_eq!(sanitize_panic_message("hi \u{202E}\u{0000}\t\n", 16), "hi");
    assert_eq!(sanitize_panic_message("a   ", 1), "a");
    assert_eq!(sanitize_panic_message("a   ", 10), "a");

    let dirty = "  \u{202E}panic:\r\n\t你好\u{2066}🦀  world\x00\x1b!  ";
    for limit in [0, 1, 5, 10, 15, 24, 64] {
        let once = sanitize_panic_message(dirty, limit);
        assert!(once.len() <= limit);
        assert!(!once.ends_with(' '));
        assert_eq!(sanitize_panic_message(&once, limit), once);
    }
}

#[test]
fn extract_panic_message_enforces_max_panic_msg_bytes_and_payload_types() {
    let long_ascii = "x".repeat(MAX_PANIC_MSG_BYTES + 128);
    let from_long = extract_panic_message(&long_ascii, "fallback");
    assert_eq!(from_long.len(), MAX_PANIC_MSG_BYTES);
    assert!(from_long.bytes().all(|b| b == b'x'));

    let mut offset_emoji = String::from("a");
    offset_emoji.push_str(&"🦀".repeat((MAX_PANIC_MSG_BYTES / 4) + 2));
    let boxed_string: Box<dyn Any + Send> = Box::new(offset_emoji);
    let from_owned = extract_panic_message(boxed_string.as_ref(), "fallback");
    // 1 byte for 'a' + 127 * 4 bytes for crabs = 509 bytes (128th crab would exceed 512).
    assert_eq!(from_owned.len(), 509);
    assert!(from_owned.starts_with('a'));
    assert_eq!(from_owned.chars().count(), 128);

    let full_emoji = "🦀".repeat((MAX_PANIC_MSG_BYTES / 4) + 2);
    assert_eq!(
        extract_panic_message(&full_emoji, "fallback").len(),
        MAX_PANIC_MSG_BYTES
    );

    let trailing_space_cut = format!("{} b", "a".repeat(MAX_PANIC_MSG_BYTES - 1));
    let cut = extract_panic_message(&trailing_space_cut, "fallback");
    assert_eq!(cut.len(), MAX_PANIC_MSG_BYTES - 1);
    assert!(!cut.ends_with(' '));

    let ansi_bidi = "\x1b[38;5;196merr\r\n\u{202E}code\x07";
    assert_eq!(
        extract_panic_message(&ansi_bidi, "fallback"),
        "[38;5;196merr code"
    );

    assert_eq!(extract_panic_message(&"", "fb"), "fb");
    assert_eq!(extract_panic_message(&String::new(), "fb"), "fb");
    assert_eq!(extract_panic_message(&"   \t\r\n\u{202E}\x00", "fb"), "fb");
    let boxed_opaque: Box<dyn Any + Send> = Box::new(Vec::<u8>::new());
    assert_eq!(extract_panic_message(boxed_opaque.as_ref(), "fb"), "fb");
    assert_eq!(extract_panic_message(&(), ""), "");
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

#[test]
fn clamp_prewarm_timeout_ms_enforces_boundary_transitions() {
    const { assert!(MIN_PREWARM_WAIT_MS > 0 && MIN_PREWARM_WAIT_MS < MAX_PREWARM_WAIT_MS) };
    assert_eq!(clamp_prewarm_timeout_ms(1), MIN_PREWARM_WAIT_MS);
    assert_eq!(
        clamp_prewarm_timeout_ms(MIN_PREWARM_WAIT_MS - 1),
        MIN_PREWARM_WAIT_MS
    );
    assert_eq!(
        clamp_prewarm_timeout_ms(MIN_PREWARM_WAIT_MS),
        MIN_PREWARM_WAIT_MS
    );
    assert_eq!(
        clamp_prewarm_timeout_ms(MIN_PREWARM_WAIT_MS + 1),
        MIN_PREWARM_WAIT_MS + 1
    );
    for timeout in [300_u64, 350, 500, 2000] {
        assert_eq!(clamp_prewarm_timeout_ms(timeout), timeout);
    }
    assert_eq!(
        clamp_prewarm_timeout_ms(MAX_PREWARM_WAIT_MS - 1),
        MAX_PREWARM_WAIT_MS - 1
    );
    assert_eq!(
        clamp_prewarm_timeout_ms(MAX_PREWARM_WAIT_MS),
        MAX_PREWARM_WAIT_MS
    );
    assert_eq!(
        clamp_prewarm_timeout_ms(MAX_PREWARM_WAIT_MS + 1),
        MAX_PREWARM_WAIT_MS
    );
    assert_eq!(clamp_prewarm_timeout_ms(u64::MAX / 2), MAX_PREWARM_WAIT_MS);
}

#[test]
fn clamp_showcase_dimensions_handles_asymmetric_and_extreme_bounds() {
    const { assert!(MIN_SHOWCASE_WIDTH > 0 && MIN_SHOWCASE_WIDTH <= MAX_SHOWCASE_DIM) };
    const { assert!(MIN_SHOWCASE_HEIGHT > 0 && MIN_SHOWCASE_HEIGHT <= MAX_SHOWCASE_DIM) };

    assert_eq!(
        clamp_showcase_dimensions(i32::MIN, i32::MIN),
        (MIN_SHOWCASE_WIDTH, MIN_SHOWCASE_HEIGHT)
    );
    assert_eq!(
        clamp_showcase_dimensions(MIN_SHOWCASE_WIDTH - 1, MIN_SHOWCASE_HEIGHT - 1),
        (MIN_SHOWCASE_WIDTH, MIN_SHOWCASE_HEIGHT)
    );
    assert_eq!(
        clamp_showcase_dimensions(MIN_SHOWCASE_WIDTH, MIN_SHOWCASE_HEIGHT),
        (MIN_SHOWCASE_WIDTH, MIN_SHOWCASE_HEIGHT)
    );
    assert_eq!(
        clamp_showcase_dimensions(MIN_SHOWCASE_WIDTH + 1, MIN_SHOWCASE_HEIGHT + 1),
        (MIN_SHOWCASE_WIDTH + 1, MIN_SHOWCASE_HEIGHT + 1)
    );
    assert_eq!(
        clamp_showcase_dimensions(MIN_SHOWCASE_HEIGHT, MIN_SHOWCASE_WIDTH),
        (MIN_SHOWCASE_HEIGHT, MIN_SHOWCASE_HEIGHT)
    );
    assert_eq!(
        clamp_showcase_dimensions(1, 900),
        (MIN_SHOWCASE_WIDTH, 900)
    );
    assert_eq!(
        clamp_showcase_dimensions(900, 1),
        (900, MIN_SHOWCASE_HEIGHT)
    );
    assert_eq!(
        clamp_showcase_dimensions(1, 10_000),
        (MIN_SHOWCASE_WIDTH, MAX_SHOWCASE_DIM)
    );
    assert_eq!(
        clamp_showcase_dimensions(10_000, 1),
        (MAX_SHOWCASE_DIM, MIN_SHOWCASE_HEIGHT)
    );
    assert_eq!(
        clamp_showcase_dimensions(MAX_SHOWCASE_DIM - 1, MAX_SHOWCASE_DIM - 1),
        (MAX_SHOWCASE_DIM - 1, MAX_SHOWCASE_DIM - 1)
    );
    assert_eq!(
        clamp_showcase_dimensions(MAX_SHOWCASE_DIM, MAX_SHOWCASE_DIM),
        (MAX_SHOWCASE_DIM, MAX_SHOWCASE_DIM)
    );
    assert_eq!(
        clamp_showcase_dimensions(MAX_SHOWCASE_DIM + 1, MAX_SHOWCASE_DIM + 1),
        (MAX_SHOWCASE_DIM, MAX_SHOWCASE_DIM)
    );
    assert_eq!(
        clamp_showcase_dimensions(i32::MAX, 0),
        (MAX_SHOWCASE_DIM, MIN_SHOWCASE_HEIGHT)
    );
    assert_eq!(
        clamp_showcase_dimensions(0, i32::MAX),
        (MIN_SHOWCASE_WIDTH, MAX_SHOWCASE_DIM)
    );
}
