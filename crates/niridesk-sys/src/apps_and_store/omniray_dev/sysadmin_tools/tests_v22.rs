//! Unit tests for Omni-Ray Offline Toolkit v22 (`checksum_float_tools.rs`):
//! RFC 1950 Adler-32 / DJB2 / SDBM 32-bit checksums (`adler`), bidirectional IEEE-754 binary64
//! inspector (`ieee64`), IPv6 prefix-length mask & hostmask calculator (`mask6`), bare-word
//! anti-hijack invariants, zero raw-text echo, Bidi/control rejection, and Unicode whitespace.

use super::checksum_float_tools::{
    adler32, djb2_32, eval_adler, eval_ieee64, eval_mask6, sdbm_32,
};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn adler_matches_rfc1950_djb2_and_sdbm_without_raw_echo() {
    assert_eq!(adler32(b""), 0x0000_0001);
    assert_eq!(djb2_32(b""), 5_381);
    assert_eq!(sdbm_32(b""), 0);

    for (input, exp_adler, exp_djb2, exp_sdbm) in [
        (b"Wikipedia".as_slice(), 0x11E6_0398, 0x9910_22FC, 0x8068_20D7),
        (b"hello".as_slice(), 0x062C_0215, 0x0F92_3099, 0x28D1_9932),
        (b"a".as_slice(), 0x0062_0062, 0x0002_B606, 0x0000_0061),
        (b"123456789".as_slice(), 0x091E_01DE, 0x35CD_BB82, 0x68A0_7035),
        (b"hello world".as_slice(), 0x1A0B_045D, 0x3551_C8C1, 0x19AE_84C4),
        ("你好".as_bytes(), 0x1045_0489, 0x296E_EC2D, 0x6AB4_3EF6),
    ] {
        assert_eq!(adler32(input), exp_adler);
        assert_eq!(djb2_32(input), exp_djb2);
        assert_eq!(sdbm_32(input), exp_sdbm);
    }

    let wiki = try_eval_dev_tool("adler Wikipedia").expect("adler Wikipedia");
    assert_eq!(wiki.primary_output, "0x11E60398");
    assert_eq!(
        wiki.subtitle,
        "Adler-32 0x11E60398 · DJB2 0x991022FC · SDBM 0x806820D7 · 9 B"
    );
    assert!(!wiki.subtitle.contains("Wikipedia") && wiki.color.is_none());

    let utf8 = try_eval_dev_tool("ADLER 你好").expect("adler utf8");
    assert_eq!(utf8.primary_output, "0x10450489");
    assert_eq!(
        utf8.subtitle,
        "Adler-32 0x10450489 · DJB2 0x296EEC2D · SDBM 0x6AB43EF6 · 6 B"
    );
    assert!(!utf8.subtitle.contains("你好") && utf8.color.is_none());
}

#[test]
fn adler_rejects_empty_whitespace_oversized_and_bidi_controls() {
    for bad in ["", "   ", "\t", "\u{3000}"] {
        assert!(eval_adler(bad).is_none(), "expected None for adler({bad:?})");
    }
    let over = "a".repeat(MAX_DEV_INPUT_BYTES + 1);
    assert!(eval_adler(&over).is_none());

    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_adler(&format!("ok{ch}secret")).is_none(),
            "adler must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn ieee64_inspects_floats_and_hex_bidirectionally() {
    for (q, exp_out, exp_sub) in [
        (
            "ieee64 0.0",
            "0x0000000000000000",
            "IEEE-754 f64 · zero · sign + · exp 0 (unbiased n/a) · mant 0x0000000000000 · 0x0000000000000000",
        ),
        (
            "ieee64 -0.0",
            "0x8000000000000000",
            "IEEE-754 f64 · zero · sign - · exp 0 (unbiased n/a) · mant 0x0000000000000 · 0x8000000000000000",
        ),
        (
            "ieee64 1.0",
            "0x3FF0000000000000",
            "IEEE-754 f64 · normal · sign + · exp 1023 (unbiased 0) · mant 0x0000000000000 · 0x3FF0000000000000",
        ),
        (
            "ieee64 -2.5",
            "0xC004000000000000",
            "IEEE-754 f64 · normal · sign - · exp 1024 (unbiased 1) · mant 0x4000000000000 · 0xC004000000000000",
        ),
        (
            "ieee64 inf",
            "0x7FF0000000000000",
            "IEEE-754 f64 · +Inf · sign + · exp 2047 (unbiased n/a) · mant 0x0000000000000 · 0x7FF0000000000000",
        ),
        (
            "ieee64 -inf",
            "0xFFF0000000000000",
            "IEEE-754 f64 · -Inf · sign - · exp 2047 (unbiased n/a) · mant 0x0000000000000 · 0xFFF0000000000000",
        ),
        (
            "ieee64 0x3FF0_0000_0000_0000",
            "1.0",
            "IEEE-754 f64 · normal · sign + · exp 1023 (unbiased 0) · mant 0x0000000000000 · 0x3FF0000000000000",
        ),
        (
            "IEEE64 0Xc004_0000_0000_0000",
            "-2.5",
            "IEEE-754 f64 · normal · sign - · exp 1024 (unbiased 1) · mant 0x4000000000000 · 0xC004000000000000",
        ),
        (
            "ieee64 0x8000000000000000",
            "-0.0",
            "IEEE-754 f64 · zero · sign - · exp 0 (unbiased n/a) · mant 0x0000000000000 · 0x8000000000000000",
        ),
        (
            "ieee64 0x0000000000000001",
            "4.940656e-324",
            "IEEE-754 f64 · subnormal · sign + · exp 0 (unbiased -1022) · mant 0x0000000000001 · 0x0000000000000001",
        ),
        (
            "ieee64 0x0010000000000000",
            "2.225074e-308",
            "IEEE-754 f64 · normal · sign + · exp 1 (unbiased -1022) · mant 0x0000000000000 · 0x0010000000000000",
        ),
        (
            "ieee64 0x7FEFFFFFFFFFFFFF",
            "1.797693e308",
            "IEEE-754 f64 · normal · sign + · exp 2046 (unbiased 1023) · mant 0xFFFFFFFFFFFFF · 0x7FEFFFFFFFFFFFFF",
        ),
        (
            "ieee64 0x7FF0000000000000",
            "+Inf",
            "IEEE-754 f64 · +Inf · sign + · exp 2047 (unbiased n/a) · mant 0x0000000000000 · 0x7FF0000000000000",
        ),
        (
            "ieee64 0xFFF0000000000000",
            "-Inf",
            "IEEE-754 f64 · -Inf · sign - · exp 2047 (unbiased n/a) · mant 0x0000000000000 · 0xFFF0000000000000",
        ),
        (
            "ieee64 0x7FF8000000000001",
            "NaN",
            "IEEE-754 f64 · NaN · sign + · exp 2047 (unbiased n/a) · mant 0x8000000000001 · 0x7FF8000000000001",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (exp_out, exp_sub));
        assert!(r.color.is_none());
    }

    let nan_res = try_eval_dev_tool("ieee64 nan").expect("ieee64 nan");
    assert!(nan_res.primary_output.starts_with("0x7FF8"));
    assert!(nan_res.subtitle.contains("· NaN · sign + · exp 2047 (unbiased n/a)"));
}

#[test]
fn ieee64_rejects_bad_hex_invalid_floats_and_bidi_controls() {
    for bad in [
        "",
        "   ",
        "0x",
        "0x________________",
        "0x3FF000000000000",   // 15 hex digits
        "0x3FF00000000000000", // 17 hex digits
        "0xGGGG000000000000",
        "0x+3FF000000000000",
        "not-a-float",
        "1.0 2.0",
    ] {
        assert!(eval_ieee64(bad).is_none(), "expected None for ieee64({bad:?})");
    }
    let over = "1".repeat(200);
    assert!(eval_ieee64(&over).is_none());

    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_ieee64(&format!("1.{ch}0")).is_none(),
            "ieee64 must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn mask6_computes_canonical_masks_hostmasks_and_counts() {
    for (q, exp_out, exp_sub) in [
        (
            "mask6 /0",
            "::",
            "IPv6 /0 · hostmask ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff · /64 subnets: 2^64 · hosts: 2^128",
        ),
        (
            "mask6 32",
            "ffff:ffff::",
            "IPv6 /32 · hostmask ::ffff:ffff:ffff:ffff:ffff:ffff · /64 subnets: 4294967296 (2^32) · hosts: 2^96",
        ),
        (
            "mask6 /48",
            "ffff:ffff:ffff::",
            "IPv6 /48 · hostmask ::ffff:ffff:ffff:ffff:ffff · /64 subnets: 65536 (2^16) · hosts: 2^80",
        ),
        (
            "mask6 /64",
            "ffff:ffff:ffff:ffff::",
            "IPv6 /64 · hostmask ::ffff:ffff:ffff:ffff · /64 subnets: 1 · hosts: 2^64",
        ),
        (
            "mask6 80",
            "ffff:ffff:ffff:ffff:ffff::",
            "IPv6 /80 · hostmask ::ffff:ffff:ffff · /64 subnets: < 1 (/64) · hosts: 2^48",
        ),
        (
            "mask6 /96",
            "ffff:ffff:ffff:ffff:ffff:ffff::",
            "IPv6 /96 · hostmask ::ffff:ffff · /64 subnets: < 1 (/64) · hosts: 4294967296 (2^32)",
        ),
        (
            "mask6 /120",
            "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ff00",
            "IPv6 /120 · hostmask ::ff · /64 subnets: < 1 (/64) · hosts: 256 (2^8)",
        ),
        (
            "mask6 127",
            "ffff:ffff:ffff:ffff:ffff:ffff:ffff:fffe",
            "IPv6 /127 · hostmask ::1 · /64 subnets: < 1 (/64) · hosts: 2 (2^1)",
        ),
        (
            "MASK6 /128",
            "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "IPv6 /128 · hostmask :: · /64 subnets: < 1 (/64) · hosts: 1",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (exp_out, exp_sub));
        assert!(r.color.is_none());
    }

    for bad in ["", "   ", "/", "//64", "129", "/129", "-1", "+64", "64.0", "0x40", "64 64", "abc"] {
        assert!(eval_mask6(bad).is_none(), "expected None for mask6({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_mask6(&format!("/6{ch}4")).is_none(),
            "mask6 must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn v22_anti_hijack_and_unicode_whitespace_never_panic() {
    for bare in [
        "adler", "ieee64", "mask6", "ADLER", "IEEE64", "MASK6", "adler   ", "ieee64   ",
        "mask6   ",
    ] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare query {bare:?} must return None");
    }
    assert_eq!(
        try_eval_dev_tool("adler\u{3000}Wikipedia").expect("adler ws").primary_output,
        "0x11E60398"
    );
    assert_eq!(
        try_eval_dev_tool("ieee64\u{00A0}1.0").expect("ieee64 ws").primary_output,
        "0x3FF0000000000000"
    );
    assert_eq!(
        try_eval_dev_tool("mask6\u{3000}/64").expect("mask6 ws").primary_output,
        "ffff:ffff:ffff:ffff::"
    );
}
