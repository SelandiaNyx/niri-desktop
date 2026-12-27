//! Focused unit tests for daemon runtime sanitization and startup/showcase bounds.
//!
//! ## Coverage
//! - Whitespace-first Unicode Bidi (17), C0+C1 control (65), and non-control Unicode whitespace
//!   (18) handling, UTF-8-safe byte truncation, saturation, and idempotence in `sanitize.rs`.
//! - Safe `extract_panic_message` downcasting, fallback handling, and `MAX_PANIC_MSG_BYTES` cap.
//! - Boundary clamping, monotonicity, and idempotence of prewarm timeouts and showcase bounds.

use std::any::Any;
use std::borrow::Cow;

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

/// All 18 non-ASCII, non-control Unicode `White_Space` code points (excludes ASCII `' '`).
const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

#[test]
fn sanitize_panic_message_collapses_whitespace_strips_bidi_and_bounds_utf8() {
    const {
        assert!(MAX_PANIC_MSG_BYTES >= 64 && MAX_PANIC_MSG_BYTES <= 4096);
        assert!(MAX_PANIC_MSG_BYTES == 512);
    }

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
fn sanitize_panic_message_strips_all_17_bidi_and_preserves_neighbors() {
    let mut joined = String::from("left");
    for ch in ALL_17_BIDI {
        let wrapped = format!("a{ch}b");
        assert_eq!(sanitize_panic_message(&wrapped, 16), "ab", "wrap {ch:?}");
        assert_eq!(sanitize_panic_message(&ch.to_string(), 16), "", "alone {ch:?}");
        assert_eq!(sanitize_panic_message(&format!("{ch}ok{ch}"), 16), "ok", "edge {ch:?}");
        joined.push(ch);
    }
    joined.push_str("right");
    assert_eq!(sanitize_panic_message(&joined, 64), "leftright");
    assert_eq!(
        sanitize_panic_message("\u{202E}  alpha\u{200B}  \u{FEFF}", 32),
        "alpha"
    );

    // Adjacent non-Bidi, non-control, non-whitespace scalars must survive intact.
    for safe in [
        '\u{061B}', '\u{061D}', '\u{2010}', '\u{2061}', '\u{2065}', '\u{206A}', '\u{FEFE}',
        '\u{FFFD}',
    ] {
        let expected = format!("a{safe}b");
        assert_eq!(sanitize_panic_message(&expected, 16), expected, "safe {safe:?}");
    }

    // ZWJ (`U+200D`) is stripped from emoji sequences while constituent emoji scalars remain.
    assert_eq!(
        sanitize_panic_message("👨\u{200D}👩\u{200D}👧", 32),
        "👨👩👧"
    );
}

#[test]
fn sanitize_panic_message_handles_all_65_c0_c1_controls_exhaustively() {
    let mut seen = 0_usize;
    let mut ws_controls = 0_usize;
    for ch in all_65_controls() {
        seen += 1;
        assert!(ch.is_control(), "expected control for {ch:?}");
        let is_ws = matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}');
        if is_ws {
            ws_controls += 1;
        }
        let expected = if is_ws { "a b" } else { "ab" };
        assert_eq!(
            sanitize_panic_message(&format!("a{ch}b"), 16),
            expected,
            "control {ch:?}"
        );
        assert_eq!(
            sanitize_panic_message(&ch.to_string(), 16),
            "",
            "alone control {ch:?}"
        );
        assert_eq!(
            sanitize_panic_message(&format!("{ch}ok{ch}"), 16),
            "ok",
            "edge control {ch:?}"
        );
    }
    assert_eq!(seen, 65);
    assert_eq!(ws_controls, 6);

    assert_eq!(sanitize_panic_message("a\u{0000} \u{202E}b", 16), "a b");
    assert_eq!(sanitize_panic_message("a \u{0000} b", 3), "a b");
    // Only single control scalars (`\x1b`, `\x07`, `\x7f`, `\u{009F}`) are stripped; CSI/OSC
    // printable payload text intentionally remains because `sanitize.rs` is not an ANSI parser.
    assert_eq!(sanitize_panic_message("\x1b[2J\x07ok\x7f\u{009F}", 32), "[2Jok");
    assert_eq!(
        sanitize_panic_message("\x1b]0;title\x07done", 32),
        "]0;titledone"
    );
    assert_eq!(
        sanitize_panic_message("é…中🦀\u{061B}\u{2010}\u{FFFD}", 64),
        "é…中🦀\u{061B}\u{2010}\u{FFFD}"
    );
}

#[test]
fn sanitize_panic_message_collapses_all_18_non_control_unicode_whitespace_chars() {
    let mut seen = 0_usize;
    let mut all_ws = String::new();
    for ch in ALL_18_UNICODE_WS {
        seen += 1;
        assert!(ch.is_whitespace(), "expected whitespace for {ch:?}");
        assert!(!ch.is_control(), "expected non-control for {ch:?}");
        assert_eq!(
            sanitize_panic_message(&ch.to_string(), 16),
            "",
            "alone ws {ch:?}"
        );
        assert_eq!(
            sanitize_panic_message(&format!("a{ch}b"), 16),
            "a b",
            "wrap ws {ch:?}"
        );
        assert_eq!(
            sanitize_panic_message(&format!("a{ch}{ch}b"), 16),
            "a b",
            "repeat ws {ch:?}"
        );
        assert_eq!(
            sanitize_panic_message(&format!("{ch}ok{ch}"), 16),
            "ok",
            "edge ws {ch:?}"
        );
        assert_eq!(
            sanitize_panic_message(&format!("{ch}\x00\u{202E}x{ch}\x07y{ch}"), 16),
            "x y",
            "mixed ws {ch:?}"
        );
        all_ws.push(ch);
    }
    assert_eq!(seen, 18);
    assert_eq!(sanitize_panic_message(&all_ws, 64), "");
    assert_eq!(
        sanitize_panic_message(&format!("{all_ws}hi{all_ws}there{all_ws}"), 64),
        "hi there"
    );
}

#[test]
fn sanitize_panic_message_truncates_on_utf8_boundaries_and_pending_space() {
    assert_eq!(sanitize_panic_message("", 10), "");
    assert_eq!(sanitize_panic_message("", 0), "");
    assert_eq!(sanitize_panic_message("abc", 0), "");
    assert_eq!(sanitize_panic_message("ab", 1), "a");
    assert_eq!(sanitize_panic_message("éé", 1), "");
    assert_eq!(sanitize_panic_message("éé", 2), "é");
    assert_eq!(sanitize_panic_message("éé", 3), "é");
    assert_eq!(sanitize_panic_message("éé", 4), "éé");
    assert_eq!(sanitize_panic_message("你好世界", 2), "");
    assert_eq!(sanitize_panic_message("你好世界", 3), "你");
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
    assert_eq!(sanitize_panic_message("a 你", 4), "a");
    assert_eq!(sanitize_panic_message("a 你", 5), "a 你");
    assert_eq!(sanitize_panic_message("a 🦀", 5), "a");
    assert_eq!(sanitize_panic_message("a 🦀", 6), "a 🦀");
    assert_eq!(sanitize_panic_message("hi é", 4), "hi");
    assert_eq!(sanitize_panic_message("hi é", 5), "hi é");
    assert_eq!(sanitize_panic_message("a \u{202E}b", 2), "a");
    assert_eq!(sanitize_panic_message("a \u{202E}b", 3), "a b");
    assert_eq!(sanitize_panic_message("a\u{202E}\u{0000}🦀", 4), "a");
    assert_eq!(sanitize_panic_message("\u{202E}\u{0000}🦀", 4), "🦀");
    assert_eq!(sanitize_panic_message("a b\u{202E}c", 3), "a b");
    assert_eq!(sanitize_panic_message("a b\x00c", 4), "a bc");
    assert_eq!(sanitize_panic_message("a\u{0000}b", 2), "ab");
    assert_eq!(sanitize_panic_message("ab\u{202E}\x00   ", 2), "ab");
    assert_eq!(sanitize_panic_message("a \u{202E}\x00", 1), "a");

    // Saturation safety with huge `max_bytes`.
    assert_eq!(
        sanitize_panic_message("alpha\nbeta 🦀", usize::MAX - 1),
        "alpha beta 🦀"
    );
    assert_eq!(
        sanitize_panic_message("alpha\nbeta 🦀", usize::MAX),
        "alpha beta 🦀"
    );
}

#[test]
fn sanitize_panic_message_enforces_invariants_and_idempotence_across_limits() {
    assert_eq!(
        sanitize_panic_message("\t\n\r\u{0085}\u{3000}\u{202E}ok", 16),
        "ok"
    );
    assert_eq!(sanitize_panic_message("hi \u{202E}\u{0000}\t\n", 16), "hi");
    assert_eq!(sanitize_panic_message("a   ", 1), "a");
    assert_eq!(sanitize_panic_message("a   ", 10), "a");

    let mut hostile = String::from("  \u{202E}panic:\r\n\t你好\u{2066}🦀 e\u{0301}  مرحبا שלום");
    hostile.extend(ALL_17_BIDI);
    hostile.extend(ALL_18_UNICODE_WS);
    hostile.extend(all_65_controls());
    hostile.push_str("  end\x00\x1b!  ");

    let samples = [
        hostile.as_str(),
        "👨\u{200D}👩\u{200D}👧\u{200D}👦 \u{202E}a\u{0085}b\u{3000}c",
        "   \u{202E}\x00\t\u{00A0}\u{3000}   ",
    ];
    for sample in samples {
        for limit in [0, 1, 2, 3, 4, 5, 7, 8, 15, 16, 31, 32, 64, 128, MAX_PANIC_MSG_BYTES] {
            let once = sanitize_panic_message(sample, limit);
            assert!(once.len() <= limit, "len > {limit} for {once:?}");
            assert!(!once.starts_with(' ') && !once.ends_with(' '), "edge space {once:?}");
            assert!(!once.contains("  "), "double space {once:?}");
            assert!(
                once.chars().all(|c| !c.is_control()
                    && !ALL_17_BIDI.contains(&c)
                    && (!c.is_whitespace() || c == ' ')),
                "dirty char in {once:?}"
            );
            assert_eq!(sanitize_panic_message(&once, limit), once, "not idempotent at {limit}");
            assert_eq!(sanitize_panic_message(&once, usize::MAX), once);
        }
    }
}

#[test]
fn extract_panic_message_enforces_max_panic_msg_bytes_and_payload_types() {
    const EXACT_512_BYTES: [u8; MAX_PANIC_MSG_BYTES] = [b'x'; MAX_PANIC_MSG_BYTES];
    const LONG_640_BYTES: [u8; MAX_PANIC_MSG_BYTES + 128] = [b'x'; MAX_PANIC_MSG_BYTES + 128];
    let exact_static: &'static str = std::str::from_utf8(&EXACT_512_BYTES).unwrap_or("");
    let long_static: &'static str = std::str::from_utf8(&LONG_640_BYTES).unwrap_or("");

    let exact_ascii = "x".repeat(MAX_PANIC_MSG_BYTES);
    assert_eq!(extract_panic_message(&exact_ascii, "fallback"), exact_ascii);
    assert_eq!(extract_panic_message(&exact_static, "fallback"), exact_ascii);

    let long_ascii = "x".repeat(MAX_PANIC_MSG_BYTES + 128);
    let from_long = extract_panic_message(&long_ascii, "fallback");
    assert_eq!(from_long.len(), MAX_PANIC_MSG_BYTES);
    assert!(from_long.bytes().all(|b| b == b'x'));
    assert_eq!(extract_panic_message(&long_static, "fallback").len(), MAX_PANIC_MSG_BYTES);

    let mut offset_emoji = String::from("a");
    offset_emoji.push_str(&"🦀".repeat((MAX_PANIC_MSG_BYTES / 4) + 2));
    let boxed_string: Box<dyn Any + Send> = Box::new(offset_emoji);
    let from_owned = extract_panic_message(boxed_string.as_ref(), "fallback");
    // 1 byte for 'a' + 127 * 4 bytes for crabs = 509 bytes (128th crab would exceed 512).
    assert_eq!(from_owned.len(), 509);
    assert!(from_owned.starts_with('a'));
    assert_eq!(from_owned.chars().count(), 128);

    // Exact 512-byte multibyte and pending-space cutoffs.
    let full_emoji = "🦀".repeat((MAX_PANIC_MSG_BYTES / 4) + 2);
    assert_eq!(
        extract_panic_message(&full_emoji, "fallback").len(),
        MAX_PANIC_MSG_BYTES
    );
    let space_cut_511 = format!("{} b", "a".repeat(MAX_PANIC_MSG_BYTES - 1));
    let cut_511 = extract_panic_message(&space_cut_511, "fallback");
    assert_eq!(cut_511.len(), MAX_PANIC_MSG_BYTES - 1);
    assert!(!cut_511.ends_with(' '));

    let space_fit_512 = format!("{} b", "a".repeat(MAX_PANIC_MSG_BYTES - 2));
    let fit_512 = extract_panic_message(&space_fit_512, "fallback");
    assert_eq!(fit_512.len(), MAX_PANIC_MSG_BYTES);
    assert!(fit_512.ends_with(" b"));

    let cjk_fit_512 = format!("{} 你", "a".repeat(MAX_PANIC_MSG_BYTES - 4));
    assert_eq!(extract_panic_message(&cjk_fit_512, "fallback").len(), MAX_PANIC_MSG_BYTES);
    let cjk_cut_509 = format!("{} 你", "a".repeat(MAX_PANIC_MSG_BYTES - 3));
    assert_eq!(extract_panic_message(&cjk_cut_509, "fallback").len(), MAX_PANIC_MSG_BYTES - 3);
    let emoji_cut_508 = format!("{} 🦀", "a".repeat(MAX_PANIC_MSG_BYTES - 4));
    assert_eq!(extract_panic_message(&emoji_cut_508, "fallback").len(), MAX_PANIC_MSG_BYTES - 4);
    let emoji_fit_512 = format!("{} 🦀", "a".repeat(MAX_PANIC_MSG_BYTES - 5));
    assert_eq!(extract_panic_message(&emoji_fit_512, "fallback").len(), MAX_PANIC_MSG_BYTES);

    let trailing_noise = format!("{}\u{202E}\x00   \t\n", "z".repeat(MAX_PANIC_MSG_BYTES));
    assert_eq!(extract_panic_message(&trailing_noise, "fallback").len(), MAX_PANIC_MSG_BYTES);

    let ansi_bidi = "\x1b[38;5;196merr\r\n\u{202E}code\x07";
    assert_eq!(
        extract_panic_message(&ansi_bidi, "fallback"),
        "[38;5;196merr code"
    );

    // Empty / whitespace / control / Bidi payloads fall back.
    assert_eq!(extract_panic_message(&"", "fb"), "fb");
    assert_eq!(extract_panic_message(&String::new(), "fb"), "fb");
    assert_eq!(extract_panic_message(&"   \t\r\n\u{202E}\u{3000}\x00", "fb"), "fb");

    // Non-`&str` / non-`String` payload types (including double-indirection, `Box<str>`, `Cow`) fall back.
    let double_ref: &&str = &"not matched";
    let boxed_str: Box<str> = "not matched".into();
    let cow_str: Cow<'static, str> = Cow::Borrowed("not matched");
    let boxed_opaque: Box<dyn Any + Send> = Box::new(Vec::<u8>::new());
    assert_eq!(extract_panic_message(&double_ref, "fb"), "fb");
    assert_eq!(extract_panic_message(&boxed_str, "fb"), "fb");
    assert_eq!(extract_panic_message(&cow_str, "fb"), "fb");
    assert_eq!(extract_panic_message(boxed_opaque.as_ref(), "fb"), "fb");
    assert_eq!(extract_panic_message(&(), ""), "");

    // `fallback` is also routed through `sanitize_panic_message` so opaque or empty-after-sanitize
    // payloads can never bypass control/Bidi stripping or `MAX_PANIC_MSG_BYTES`.
    let raw_fb = "fb\u{202E}\x07";
    assert_eq!(extract_panic_message(&(), raw_fb), "fb");
    assert_eq!(extract_panic_message(&"\u{202E}\x07", raw_fb), "fb");
    assert_eq!(
        extract_panic_message(&(), &"f".repeat(MAX_PANIC_MSG_BYTES + 32)).len(),
        MAX_PANIC_MSG_BYTES
    );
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
fn clamp_prewarm_timeout_ms_enforces_boundaries_monotonicity_and_idempotence() {
    const { assert!(MIN_PREWARM_WAIT_MS > 0 && MIN_PREWARM_WAIT_MS < MAX_PREWARM_WAIT_MS) };
    let samples = [
        0_u64,
        1,
        MIN_PREWARM_WAIT_MS - 1,
        MIN_PREWARM_WAIT_MS,
        MIN_PREWARM_WAIT_MS + 1,
        300,
        350,
        500,
        2000,
        MAX_PREWARM_WAIT_MS - 1,
        MAX_PREWARM_WAIT_MS,
        MAX_PREWARM_WAIT_MS + 1,
        u64::MAX / 2,
        u64::MAX - 1,
        u64::MAX,
    ];
    let mut prev = 0_u64;
    for t in samples {
        let clamped = clamp_prewarm_timeout_ms(t);
        assert!((MIN_PREWARM_WAIT_MS..=MAX_PREWARM_WAIT_MS).contains(&clamped));
        assert_eq!(clamp_prewarm_timeout_ms(clamped), clamped, "idempotence {t}");
        assert!(clamped >= prev, "non-monotonic at {t}");
        prev = clamped;
    }
    assert_eq!(clamp_prewarm_timeout_ms(MIN_PREWARM_WAIT_MS - 1), MIN_PREWARM_WAIT_MS);
    assert_eq!(clamp_prewarm_timeout_ms(MIN_PREWARM_WAIT_MS), MIN_PREWARM_WAIT_MS);
    assert_eq!(clamp_prewarm_timeout_ms(MIN_PREWARM_WAIT_MS + 1), MIN_PREWARM_WAIT_MS + 1);
    assert_eq!(clamp_prewarm_timeout_ms(MAX_PREWARM_WAIT_MS - 1), MAX_PREWARM_WAIT_MS - 1);
    assert_eq!(clamp_prewarm_timeout_ms(MAX_PREWARM_WAIT_MS), MAX_PREWARM_WAIT_MS);
    assert_eq!(clamp_prewarm_timeout_ms(MAX_PREWARM_WAIT_MS + 1), MAX_PREWARM_WAIT_MS);
}

#[test]
fn clamp_showcase_dimensions_handles_asymmetric_extremes_and_axis_independence() {
    const { assert!(MIN_SHOWCASE_WIDTH > 0 && MIN_SHOWCASE_WIDTH <= MAX_SHOWCASE_DIM) };
    const { assert!(MIN_SHOWCASE_HEIGHT > 0 && MIN_SHOWCASE_HEIGHT <= MAX_SHOWCASE_DIM) };

    let w_cases = [
        (i32::MIN, MIN_SHOWCASE_WIDTH),
        (i32::MIN + 1, MIN_SHOWCASE_WIDTH),
        (-1, MIN_SHOWCASE_WIDTH),
        (0, MIN_SHOWCASE_WIDTH),
        (1, MIN_SHOWCASE_WIDTH),
        (MIN_SHOWCASE_WIDTH - 1, MIN_SHOWCASE_WIDTH),
        (MIN_SHOWCASE_WIDTH, MIN_SHOWCASE_WIDTH),
        (MIN_SHOWCASE_WIDTH + 1, MIN_SHOWCASE_WIDTH + 1),
        (900, 900),
        (MAX_SHOWCASE_DIM - 1, MAX_SHOWCASE_DIM - 1),
        (MAX_SHOWCASE_DIM, MAX_SHOWCASE_DIM),
        (MAX_SHOWCASE_DIM + 1, MAX_SHOWCASE_DIM),
        (i32::MAX - 1, MAX_SHOWCASE_DIM),
        (i32::MAX, MAX_SHOWCASE_DIM),
    ];
    let h_cases = [
        (i32::MIN, MIN_SHOWCASE_HEIGHT),
        (i32::MIN + 1, MIN_SHOWCASE_HEIGHT),
        (-1, MIN_SHOWCASE_HEIGHT),
        (0, MIN_SHOWCASE_HEIGHT),
        (1, MIN_SHOWCASE_HEIGHT),
        (MIN_SHOWCASE_HEIGHT - 1, MIN_SHOWCASE_HEIGHT),
        (MIN_SHOWCASE_HEIGHT, MIN_SHOWCASE_HEIGHT),
        (MIN_SHOWCASE_HEIGHT + 1, MIN_SHOWCASE_HEIGHT + 1),
        (900, 900),
        (MAX_SHOWCASE_DIM - 1, MAX_SHOWCASE_DIM - 1),
        (MAX_SHOWCASE_DIM, MAX_SHOWCASE_DIM),
        (MAX_SHOWCASE_DIM + 1, MAX_SHOWCASE_DIM),
        (i32::MAX - 1, MAX_SHOWCASE_DIM),
        (i32::MAX, MAX_SHOWCASE_DIM),
    ];

    for (w, exp_w) in w_cases {
        for (h, exp_h) in h_cases {
            let out = clamp_showcase_dimensions(w, h);
            assert_eq!(out, (exp_w, exp_h), "({w}, {h})");
            assert_eq!(clamp_showcase_dimensions(out.0, out.1), out);
        }
    }

    assert_eq!(
        clamp_showcase_dimensions(MIN_SHOWCASE_HEIGHT, MIN_SHOWCASE_WIDTH),
        (MIN_SHOWCASE_HEIGHT, MIN_SHOWCASE_HEIGHT)
    );
}
