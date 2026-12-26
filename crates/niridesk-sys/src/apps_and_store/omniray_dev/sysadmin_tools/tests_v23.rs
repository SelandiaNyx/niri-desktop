//! Unit tests for Omni-Ray Offline Toolkit v23 (`net_port_fixed_tools.rs`):
//! Fletcher-16 / Fletcher-32 / BSD-16 checksums (`fletcher`), bidirectional IEEE-754 binary16
//! inspector (`ieee16`), signed Q16.16 fixed-point converter (`q16`), bare-word anti-hijack
//! invariants, zero raw-text echo, Bidi/control rejection, and Unicode whitespace safety.

use super::net_port_fixed_tools::{
    bsd16, eval_fletcher, eval_ieee16, eval_q16, f16_bits_to_f64, f64_to_f16_bits, fletcher16,
    fletcher32,
};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn fletcher_matches_canonical_f16_f32_and_bsd16_without_raw_echo() {
    assert_eq!((fletcher16(b""), fletcher32(b""), bsd16(b"")), (0, 0, 0));

    for (input, exp_f16, exp_f32, exp_bsd) in [
        (b"a".as_slice(), 0x6161, 0x0061_0061, 0x0061),
        (b"abcde".as_slice(), 0xC8F0, 0xF04F_C729, 0x10C2),
        (b"abcdef".as_slice(), 0x2057, 0x5650_2D2A, 0x08C7),
        (b"abcdefgh".as_slice(), 0x0627, 0xEBE1_9591, 0x42CD),
        (b"Wikipedia".as_slice(), 0xEE9A, 0xB7DD_A1F8, 0x3DC8),
        (b"hello".as_slice(), 0x2D16, 0x0981_D243, 0x20D3),
        (b"hello world".as_slice(), 0x1A60, 0x27FC_CE91, 0x1D50),
        (b"123456789".as_slice(), 0x1EDE, 0xDF09_D509, 0xD16F),
        ("你好".as_bytes(), 0x4F8C, 0xC295_612B, 0xB16F),
    ] {
        assert_eq!((fletcher16(input), fletcher32(input), bsd16(input)), (exp_f16, exp_f32, exp_bsd));
    }

    for (q, want_out, want_sub, forbidden) in [
        (
            "fletcher abcde",
            "0xC8F0",
            "Fletcher-16 0xC8F0 · Fletcher-32 0xF04FC729 · BSD-16 0x10C2 · 5 B",
            "abcde",
        ),
        (
            "FLETCHER 你好",
            "0x4F8C",
            "Fletcher-16 0x4F8C · Fletcher-32 0xC295612B · BSD-16 0xB16F · 6 B",
            "你好",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (want_out, want_sub));
        assert!(!r.subtitle.contains(forbidden) && r.color.is_none());
    }
}

#[test]
fn fletcher_rejects_empty_whitespace_oversized_and_bidi_controls() {
    for bad in ["", "   ", "\t", "\u{3000}"] {
        assert!(eval_fletcher(bad).is_none(), "expected None for fletcher({bad:?})");
    }
    assert!(eval_fletcher(&"a".repeat(MAX_DEV_INPUT_BYTES + 1)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_fletcher(&format!("ok{ch}secret")).is_none(), "reject U+{:04X}", ch as u32);
    }
}

#[test]
fn ieee16_roundtrips_all_non_nan_bit_patterns_and_handles_rounding() {
    for bits in 0u16..=u16::MAX {
        let exp_raw = (bits >> 10) & 0x1F;
        let mant = bits & 0x03FF;
        if exp_raw == 0x1F && mant != 0 {
            assert!(f16_bits_to_f64(bits).is_nan());
            continue;
        }
        assert_eq!(f64_to_f16_bits(f16_bits_to_f64(bits)), bits, "roundtrip 0x{bits:04X}");
    }
    for (val, want) in [
        (65_519.0, 0x7BFF),
        (65_520.0, 0x7C00),
        (-65_520.0, 0xFC00),
        (1.0 + 0.5 / 1024.0, 0x3C00),
        (1.0 + 1.5 / 1024.0, 0x3C02),
        (1.0 + 1023.5 / 1024.0, 0x4000),
        (2.0_f64.powi(-25), 0x0000),
        (3.0 * 2.0_f64.powi(-25), 0x0002),
    ] {
        assert_eq!(f64_to_f16_bits(val), want, "rounding for {val}");
    }
}

#[test]
fn ieee16_inspects_floats_and_hex_bidirectionally() {
    for (q, exp_out, exp_sub) in [
        ("ieee16 0.0", "0x0000", "IEEE-754 f16 · zero · sign + · exp 0 (unbiased n/a) · mant 0x000 · 0x0000"),
        ("ieee16 -0.0", "0x8000", "IEEE-754 f16 · zero · sign - · exp 0 (unbiased n/a) · mant 0x000 · 0x8000"),
        ("ieee16 1.0", "0x3C00", "IEEE-754 f16 · normal · sign + · exp 15 (unbiased 0) · mant 0x000 · 0x3C00"),
        ("ieee16 -2.5", "0xC100", "IEEE-754 f16 · normal · sign - · exp 16 (unbiased 1) · mant 0x100 · 0xC100"),
        ("ieee16 65504", "0x7BFF", "IEEE-754 f16 · normal · sign + · exp 30 (unbiased 15) · mant 0x3FF · 0x7BFF"),
        ("ieee16 inf", "0x7C00", "IEEE-754 f16 · +Inf · sign + · exp 31 (unbiased n/a) · mant 0x000 · 0x7C00"),
        ("ieee16 -inf", "0xFC00", "IEEE-754 f16 · -Inf · sign - · exp 31 (unbiased n/a) · mant 0x000 · 0xFC00"),
        ("ieee16 nan", "0x7E00", "IEEE-754 f16 · NaN · sign + · exp 31 (unbiased n/a) · mant 0x200 · 0x7E00"),
        ("IEEE16 0X3c_00", "1.0", "IEEE-754 f16 · normal · sign + · exp 15 (unbiased 0) · mant 0x000 · 0x3C00"),
        ("ieee16 0x0001", "5.960464e-8", "IEEE-754 f16 · subnormal · sign + · exp 0 (unbiased -14) · mant 0x001 · 0x0001"),
        ("ieee16 0x0400", "6.103516e-5", "IEEE-754 f16 · normal · sign + · exp 1 (unbiased -14) · mant 0x000 · 0x0400"),
        ("ieee16 0x7E00", "NaN", "IEEE-754 f16 · NaN · sign + · exp 31 (unbiased n/a) · mant 0x200 · 0x7E00"),
        ("ieee16 0xFC00", "-Inf", "IEEE-754 f16 · -Inf · sign - · exp 31 (unbiased n/a) · mant 0x000 · 0xFC00"),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (exp_out, exp_sub));
        assert!(r.color.is_none());
    }
}

#[test]
fn ieee16_rejects_bad_hex_invalid_floats_and_bidi_controls() {
    for bad in ["", "   ", "0x", "0x____", "0x3C0", "0x3C000", "0xZZZZ", "0x+3C0", "not-a-float", "1.0 2.0"] {
        assert!(eval_ieee16(bad).is_none(), "expected None for ieee16({bad:?})");
    }
    assert!(eval_ieee16(&"1".repeat(80)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_ieee16(&format!("1.{ch}0")).is_none(), "reject U+{:04X}", ch as u32);
    }
}

#[test]
fn q16_converts_floats_and_hex_bidirectionally_with_exact_errors() {
    for (q, exp_out, exp_sub) in [
        ("q16 0.0", "0x00000000", "Q16.16 · dec 0.0 · raw 0 · hex 0x00000000 · err 0"),
        ("q16 -0.0", "0x00000000", "Q16.16 · dec 0.0 · raw 0 · hex 0x00000000 · err 0"),
        ("q16 1.5", "0x00018000", "Q16.16 · dec 1.5 · raw 98304 · hex 0x00018000 · err 0"),
        ("q16 -2.25", "0xFFFDC000", "Q16.16 · dec -2.25 · raw -147456 · hex 0xFFFDC000 · err 0"),
        ("q16 3.14159", "0x0003243F", "Q16.16 · dec 3.1415863037109375 · raw 205887 · hex 0x0003243F · err -3.70e-6"),
        ("q16 0.1", "0x0000199A", "Q16.16 · dec 0.100006103515625 · raw 6554 · hex 0x0000199A · err +6.10e-6"),
        ("q16 32767.9999847", "0x7FFFFFFF", "Q16.16 · dec 32767.99998474121 · raw 2147483647 · hex 0x7FFFFFFF · err +4.12e-8"),
        ("q16 -32768.0", "0x80000000", "Q16.16 · dec -32768.0 · raw -2147483648 · hex 0x80000000 · err 0"),
        ("Q16 0X0001_8000", "1.5", "Q16.16 · dec 1.5 · raw 98304 · hex 0x00018000 · err 0"),
        ("q16 0xFFFF_0000", "-1.0", "Q16.16 · dec -1.0 · raw -65536 · hex 0xFFFF0000 · err 0"),
        ("q16 0x7FFF_FFFF", "32767.99998474121", "Q16.16 · dec 32767.99998474121 · raw 2147483647 · hex 0x7FFFFFFF · err 0"),
        ("q16 0x8000_0000", "-32768.0", "Q16.16 · dec -32768.0 · raw -2147483648 · hex 0x80000000 · err 0"),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (exp_out, exp_sub));
        assert!(r.color.is_none());
    }

    for bad in [
        "", "   ", "nan", "inf", "-inf", "32768.0", "32767.99999", "-32768.0001", "0x",
        "0x________", "0x0001800", "0x000180000", "0xZZZZ0000", "0x+0018000", "1.0 2.0", "abc",
    ] {
        assert!(eval_q16(bad).is_none(), "expected None for q16({bad:?})");
    }
    assert!(eval_q16(&"1".repeat(80)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_q16(&format!("1.{ch}5")).is_none(), "reject U+{:04X}", ch as u32);
    }
}

#[test]
fn v23_anti_hijack_and_unicode_whitespace_never_panic() {
    for bare in [
        "fletcher", "ieee16", "q16", "FLETCHER", "IEEE16", "Q16", "fletcher   ", "ieee16   ", "q16   ",
    ] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare query {bare:?} must return None");
    }
    assert_eq!(try_eval_dev_tool("fletcher\u{3000}abcde").expect("fletcher ws").primary_output, "0xC8F0");
    assert_eq!(try_eval_dev_tool("ieee16\u{00A0}1.0").expect("ieee16 ws").primary_output, "0x3C00");
    assert_eq!(try_eval_dev_tool("q16\u{3000}1.5").expect("q16 ws").primary_output, "0x00018000");
}
