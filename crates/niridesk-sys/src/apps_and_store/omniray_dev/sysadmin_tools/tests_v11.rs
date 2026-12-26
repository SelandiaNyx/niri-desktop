//! Unit tests for Omni-Ray Offline Toolkit v11 (`dev_formats.rs`):
//! ASCII lowercase `slug` generator, non-backtracking iterative `O(n*m)` `glob` matcher,
//! bidirectional IEEE-754 `f32` inspector (`ieee`), canonical 17 Bidi/BOM/ZWSP & control
//! sanitization, bare-word anti-hijack invariants, and oversized input rejection.

use super::dev_formats::{eval_glob, eval_ieee, eval_slug};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

fn is_bidi_or_invisible(c: char) -> bool {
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

#[test]
fn slug_generates_ascii_lowercase_and_strips_controls_and_bidi() {
    let basic = try_eval_dev_tool("slug Hello, World!  -- 2026").expect("basic slug");
    assert_eq!(basic.primary_output, "hello-world-2026");
    assert_eq!(basic.subtitle, "Slug · 16 chars · ASCII [a-z0-9-]");
    assert!(basic.color.is_none());

    let trimmed = try_eval_dev_tool("SLUG ___Foo/Bar::Baz___").expect("trimmed slug");
    assert_eq!(trimmed.primary_output, "foo-bar-baz");
    assert_eq!(trimmed.subtitle, "Slug · 11 chars · ASCII [a-z0-9-]");

    let dirty = "Alpha\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\u{0000}\u{0007}\u{001B}\u{007F}\u{009B}Beta";
    let cleaned = eval_slug(dirty).expect("dirty slug");
    assert_eq!(cleaned.primary_output, "alphabeta");
    assert_eq!(cleaned.subtitle, "Slug · 9 chars · ASCII [a-z0-9-]");
    for text in [&cleaned.primary_output, &cleaned.subtitle] {
        assert!(!text.chars().any(char::is_control));
        assert!(!text.chars().any(is_bidi_or_invisible));
    }

    let only_dirty = "\u{061C}\u{200B}\u{202E}\u{2066}\u{2069}\u{FEFF}\u{0000}\u{001B}\u{007F}---___!!!";
    assert!(eval_slug(only_dirty).is_none());
}

#[test]
fn glob_matches_wildcards_classes_escapes_and_spaces() {
    let cases = [
        ("*.rs src/main.rs", "match"),
        ("*.rs src/main.toml", "no match"),
        ("hello* hello world with spaces", "match"),
        ("file_?.txt file_1.txt", "match"),
        ("file_?.txt file_12.txt", "no match"),
        ("[a-z]*.log app.log", "match"),
        ("[a-z]*.log 9app.log", "no match"),
        ("[!0-9]* foo", "match"),
        ("[!0-9]* 7foo", "no match"),
        ("[^0-9]* foo", "match"),
        ("[^0-9]* 7foo", "no match"),
        ("[]a] ]", "match"),
        ("[]a] a", "match"),
        ("[]a] b", "no match"),
        ("[!]a] ]", "no match"),
        ("[!]a] b", "match"),
        (r"a\*b a*b", "match"),
        (r"a\*b axb", "no match"),
        (r"a\?b a?b", "match"),
        (r"a\?b axb", "no match"),
        (r"a\\b a\b", "match"),
        ("[unclosed [unclosed", "match"),
        ("a*b*c axbxxbxc", "match"),
        ("*a aba", "match"),
    ];

    for (query, expected) in cases {
        let res = try_eval_dev_tool(&format!("glob {query}")).expect(query);
        assert_eq!(res.primary_output, expected, "query={query}");
        assert!(res.color.is_none());
    }
}

#[test]
fn glob_handles_long_star_patterns_without_redos_and_sanitizes_subtitle() {
    let pattern = format!("{}b", "*a".repeat(24));
    let text = "a".repeat(1024);
    let res = eval_glob(&format!("{pattern} {text}")).expect("long star glob");
    assert_eq!(res.primary_output, "no match");

    let dirty_text = "ok\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\u{0000}\u{001B}\u{007F}\u{009B}end";
    let dirty_res = eval_glob(&format!("ok*end {dirty_text}")).expect("dirty glob");
    assert_eq!(dirty_res.primary_output, "match");
    assert!(!dirty_res.subtitle.chars().any(char::is_control));
    assert!(!dirty_res.subtitle.chars().any(is_bidi_or_invisible));
    assert!(dirty_res.subtitle.contains("okend"));
}

#[test]
fn glob_enforces_pattern_and_text_char_limits() {
    let pat_ok = "a".repeat(256);
    let pat_over = "a".repeat(257);
    let txt_ok = "a".repeat(1024);
    let txt_over = "a".repeat(1025);

    assert!(eval_glob(&format!("{pat_ok} {txt_ok}")).is_some());
    assert!(eval_glob(&format!("{pat_over} abc")).is_none());
    assert!(eval_glob(&format!("* {txt_over}")).is_none());
    assert!(eval_glob("onlypattern").is_none());
    assert!(eval_glob("onlypattern   ").is_none());
}

#[test]
fn ieee_inspects_decimal_and_hex_f32_roundtrip_and_specials() {
    let one = try_eval_dev_tool("ieee 0x3f800000").expect("ieee 0x3f800000");
    assert_eq!(one.primary_output, "1.0");
    assert_eq!(
        one.subtitle,
        "IEEE-754 f32 · normal · sign 0 · exp 127 (unbiased 0) · mant 0x000000 · 0x3f800000"
    );
    assert!(one.color.is_none());

    let pi = try_eval_dev_tool("IEEE 0X40490FDB").expect("ieee 0X40490FDB");
    assert_eq!(pi.primary_output, "3.1415927");
    assert_eq!(
        pi.subtitle,
        "IEEE-754 f32 · normal · sign 0 · exp 128 (unbiased 1) · mant 0x490fdb · 0x40490fdb"
    );

    let dec = try_eval_dev_tool("ieee 3.14").expect("ieee 3.14");
    assert_eq!(dec.primary_output, "0x4048f5c3");
    assert_eq!(
        dec.subtitle,
        "IEEE-754 f32 · normal · sign 0 · exp 128 (unbiased 1) · mant 0x48f5c3 · 0x4048f5c3"
    );

    let neg_zero = try_eval_dev_tool("ieee -0.0").expect("ieee -0.0");
    assert_eq!(neg_zero.primary_output, "0x80000000");
    assert_eq!(
        neg_zero.subtitle,
        "IEEE-754 f32 · zero · sign 1 · exp 0 (unbiased n/a) · mant 0x000000 · 0x80000000"
    );
    assert_eq!(
        eval_ieee("0x80000000").expect("hex -0.0").primary_output,
        "-0.0"
    );

    let pos_inf = eval_ieee("inf").expect("ieee inf");
    assert_eq!(pos_inf.primary_output, "0x7f800000");
    assert_eq!(
        pos_inf.subtitle,
        "IEEE-754 f32 · infinity · sign 0 · exp 255 (unbiased n/a) · mant 0x000000 · 0x7f800000"
    );
    assert_eq!(eval_ieee("0x7f800000").expect("hex inf").primary_output, "inf");

    let neg_inf = eval_ieee("-inf").expect("ieee -inf");
    assert_eq!(neg_inf.primary_output, "0xff800000");
    assert_eq!(
        neg_inf.subtitle,
        "IEEE-754 f32 · infinity · sign 1 · exp 255 (unbiased n/a) · mant 0x000000 · 0xff800000"
    );
    assert_eq!(
        eval_ieee("0xff800000").expect("hex -inf").primary_output,
        "-inf"
    );

    let nan = eval_ieee("nan").expect("ieee nan");
    assert!(nan.subtitle.contains("· NaN ·"));
    assert!(nan.subtitle.contains("exp 255 (unbiased n/a)"));
    assert_eq!(eval_ieee("0x7fc00000").expect("hex nan").primary_output, "NaN");

    let sub = eval_ieee("0x00000001").expect("ieee subnormal");
    assert_eq!(
        sub.primary_output.parse::<f32>().map(f32::to_bits),
        Ok(0x0000_0001)
    );
    assert_eq!(
        sub.subtitle,
        "IEEE-754 f32 · subnormal · sign 0 · exp 0 (unbiased -126) · mant 0x000001 · 0x00000001"
    );

    let bad_hex = [
        "0x3f80000",
        "0x3f8000000",
        "0x+0000001",
        "0xzzzzzzzz",
        "notanumber",
    ];
    for bad in bad_hex {
        assert!(eval_ieee(bad).is_none(), "bad ieee input {bad:?} must fail");
    }
}

#[test]
fn v11_commands_reject_empty_bare_words_and_oversized_inputs() {
    for bare in [
        "slug",
        "glob",
        "ieee",
        "SLUG",
        "GLOB",
        "IEEE",
        "slug   ",
        "glob   ",
        "ieee   ",
        "slug ___---",
        "glob *.rs",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare/empty query {bare:?} must return None"
        );
    }

    assert!(eval_slug("").is_none());
    assert!(eval_glob("").is_none());
    assert!(eval_ieee("").is_none());

    let at_limit = "a".repeat(MAX_DEV_INPUT_BYTES);
    assert!(eval_slug(&at_limit).is_some());

    let over_limit = "a".repeat(MAX_DEV_INPUT_BYTES + 1);
    assert!(eval_slug(&over_limit).is_none());
    assert!(eval_glob(&over_limit).is_none());
    assert!(eval_ieee(&over_limit).is_none());
    assert!(try_eval_dev_tool(&format!("slug {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("glob {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("ieee {over_limit}")).is_none());
}
