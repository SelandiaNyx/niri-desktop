//! Unit tests for Omni-Ray Offline Toolkit v24 (`hash_bit_tools.rs`):
//! simultaneous CRC-8 digests (`crc8`), bidirectional reflected binary Gray code converter
//! (`gray`), canonical xxHash32 + Murmur3-x86-32 (`xxh32`), bare-word anti-hijack invariants,
//! zero raw-text echo, Bidi/control rejection, and Unicode whitespace safety.

use super::hash_bit_tools::{
    crc8_autosar, crc8_maxim, crc8_smbus, eval_crc8, eval_gray, eval_xxh32, gray_decode,
    gray_encode, murmur3_32, xxh32,
};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn crc8_matches_reveng_catalogue_vectors_without_raw_echo() {
    assert_eq!((crc8_smbus(b""), crc8_maxim(b""), crc8_autosar(b"")), (0x00, 0x00, 0x00));

    for (input, exp_smbus, exp_maxim, exp_autosar) in [
        (b"a".as_slice(), 0x20, 0x3B, 0x07),
        (b"abc".as_slice(), 0x5F, 0x42, 0x41),
        (b"hello".as_slice(), 0x92, 0x13, 0xCD),
        (b"123456789".as_slice(), 0xF4, 0xA1, 0xDF),
        ("你好".as_bytes(), 0xA2, 0xD3, 0xBF),
        (b"0123456789abcdef".as_slice(), 0x77, 0x2B, 0x78),
    ] {
        assert_eq!(
            (crc8_smbus(input), crc8_maxim(input), crc8_autosar(input)),
            (exp_smbus, exp_maxim, exp_autosar),
            "CRC-8 mismatch for {input:?}"
        );
    }

    for (q, want_out, want_sub, forbidden) in [
        (
            "crc8 123456789",
            "0xF4",
            "CRC-8 · SMBus 0xF4 · MAXIM 0xA1 · AUTOSAR 0xDF · 9 B",
            "123456789",
        ),
        (
            "CRC8 你好",
            "0xA2",
            "CRC-8 · SMBus 0xA2 · MAXIM 0xD3 · AUTOSAR 0xBF · 6 B",
            "你好",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (want_out, want_sub));
        assert!(!r.subtitle.contains(forbidden) && r.color.is_none());
    }
}

#[test]
fn crc8_rejects_empty_whitespace_oversized_and_bidi_controls() {
    for bad in ["", "   ", "\t", "\u{3000}"] {
        assert!(eval_crc8(bad).is_none(), "expected None for crc8({bad:?})");
    }
    assert!(eval_crc8(&"a".repeat(MAX_DEV_INPUT_BYTES + 1)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_crc8(&format!("ok{ch}secret")).is_none(),
            "reject U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn gray_roundtrips_and_formats_dec_hex_bin_inputs() {
    for n in [
        0u64,
        1,
        2,
        3,
        7,
        8,
        10,
        0xFF,
        0x1234_5678_9ABC_DEF0,
        u64::MAX - 1,
        u64::MAX,
    ] {
        assert_eq!(gray_decode(gray_encode(n)), n, "decode(encode({n:#x}))");
        assert_eq!(gray_encode(gray_decode(n)), n, "encode(decode({n:#x}))");
    }
    // Adjacent integers must differ by exactly one bit in Gray code.
    for n in 0u64..1024 {
        assert_eq!((gray_encode(n) ^ gray_encode(n + 1)).count_ones(), 1);
    }

    for (q, want_out, want_sub) in [
        ("gray 0", "0", "Gray · enc 0 (0x0 / 0b0) · dec 0 (0x0 / 0b0)"),
        ("gray 1", "1", "Gray · enc 1 (0x1 / 0b1) · dec 1 (0x1 / 0b1)"),
        ("gray 10", "15", "Gray · enc 15 (0xF / 0b1111) · dec 12 (0xC / 0b1100)"),
        ("GRAY 1_0", "15", "Gray · enc 15 (0xF / 0b1111) · dec 12 (0xC / 0b1100)"),
        ("gray 0010", "15", "Gray · enc 15 (0xF / 0b1111) · dec 12 (0xC / 0b1100)"),
        (
            "gray 0xFF",
            "0x80",
            "Gray · enc 128 (0x80 / 0b10000000) · dec 170 (0xAA / 0b10101010)",
        ),
        (
            "gray 0X00_ff",
            "0x80",
            "Gray · enc 128 (0x80 / 0b10000000) · dec 170 (0xAA / 0b10101010)",
        ),
        ("gray 0b1010", "0b1111", "Gray · enc 15 (0xF / 0b1111) · dec 12 (0xC / 0b1100)"),
        ("gray 0B10_10", "0b1111", "Gray · enc 15 (0xF / 0b1111) · dec 12 (0xC / 0b1100)"),
        (
            "gray 18446744073709551615",
            "9223372036854775808",
            "Gray · enc 9223372036854775808 (0x8000000000000000 / 0b1000000000000000000000000000000000000000000000000000000000000000) · dec 12297829382473034410 (0xAAAAAAAAAAAAAAAA / 0b1010101010101010101010101010101010101010101010101010101010101010)",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (want_out, want_sub));
        assert!(r.color.is_none());
    }
}

#[test]
fn gray_rejects_invalid_radices_overflow_and_bidi_controls() {
    for bad in [
        "",
        "   ",
        "_",
        "___",
        "0x",
        "0x____",
        "0b",
        "0b____",
        "0b102",
        "0xG0",
        "-1",
        "+1",
        "10 20",
        "18446744073709551616",
        "0x1_0000_0000_0000_0000",
        "abc",
    ] {
        assert!(eval_gray(bad).is_none(), "expected None for gray({bad:?})");
    }
    assert!(eval_gray(&"1".repeat(130)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_gray(&format!("1{ch}0")).is_none(), "reject U+{:04X}", ch as u32);
    }
}

#[test]
fn xxh32_and_murmur3_match_official_vectors_without_raw_echo() {
    assert_eq!((xxh32(b"", 0), murmur3_32(b"", 0)), (0x02CC_5D05, 0x0000_0000));

    for (input, exp_xxh, exp_murmur) in [
        (b"a".as_slice(), 0x550D_7456, 0x3C25_69B2),
        (b"abc".as_slice(), 0x32D1_53FF, 0xB3DD_93FA),
        (b"hello".as_slice(), 0xFB00_77F9, 0x248B_FA47),
        (b"123456789".as_slice(), 0x937B_AD67, 0xB4FE_F382),
        ("你好".as_bytes(), 0x6C96_A25E, 0x141B_AA24),
        (b"0123456789abcdef".as_slice(), 0xC2C4_5B69, 0x36C7_E0DF),
        (b"0123456789abcdefg".as_slice(), 0xCC79_B217, 0xE2AD_6669),
        (
            b"The quick brown fox jumps over the lazy dog".as_slice(),
            0xE85E_A4DE,
            0x2E4F_F723,
        ),
    ] {
        assert_eq!(
            (xxh32(input, 0), murmur3_32(input, 0)),
            (exp_xxh, exp_murmur),
            "hash mismatch for {input:?}"
        );
    }

    for (q, want_out, want_sub, forbidden) in [
        (
            "xxh32 a",
            "0x550D7456",
            "XXH32 0x550D7456 · Murmur3-32 0x3C2569B2 · seed 0 · 1 B",
            " a ",
        ),
        (
            "xxh32 abc",
            "0x32D153FF",
            "XXH32 0x32D153FF · Murmur3-32 0xB3DD93FA · seed 0 · 3 B",
            "abc",
        ),
        (
            "xxh32 123456789",
            "0x937BAD67",
            "XXH32 0x937BAD67 · Murmur3-32 0xB4FEF382 · seed 0 · 9 B",
            "123456789",
        ),
        (
            "XXH32 你好",
            "0x6C96A25E",
            "XXH32 0x6C96A25E · Murmur3-32 0x141BAA24 · seed 0 · 6 B",
            "你好",
        ),
        (
            "xxh32 0123456789abcdef",
            "0xC2C45B69",
            "XXH32 0xC2C45B69 · Murmur3-32 0x36C7E0DF · seed 0 · 16 B",
            "0123456789abcdef",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (want_out, want_sub));
        assert!(!r.subtitle.contains(forbidden) && r.color.is_none());
    }
}

#[test]
fn xxh32_rejects_empty_whitespace_oversized_and_bidi_controls() {
    for bad in ["", "   ", "\t", "\u{3000}"] {
        assert!(eval_xxh32(bad).is_none(), "expected None for xxh32({bad:?})");
    }
    assert!(eval_xxh32(&"a".repeat(MAX_DEV_INPUT_BYTES + 1)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_xxh32(&format!("ok{ch}secret")).is_none(),
            "reject U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn v24_anti_hijack_and_unicode_whitespace_never_panic() {
    for bare in [
        "crc8", "gray", "xxh32", "CRC8", "GRAY", "XXH32", "crc8   ", "gray   ", "xxh32   ",
    ] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare query {bare:?} must return None");
    }
    assert_eq!(try_eval_dev_tool("crc8\u{3000}123456789").expect("crc8 ws").primary_output, "0xF4");
    assert_eq!(try_eval_dev_tool("gray\u{00A0}0xFF").expect("gray ws").primary_output, "0x80");
    assert_eq!(try_eval_dev_tool("xxh32\u{3000}abc").expect("xxh32 ws").primary_output, "0x32D153FF");
}
