//! Unit tests for Omni-Ray Offline Toolkit v25 (`sip_bcd_luhn_tools.rs`):
//! canonical SipHash-2-4 / SipHash-1-3 digests (`siphash`), packed 8421 BCD converter (`bcd`),
//! ISO/IEC 7812 Luhn validator / check-digit calculator (`luhn`), bare-word anti-hijack
//! invariants, zero raw-text echo, Bidi/control rejection, and Unicode whitespace safety.

use super::sip_bcd_luhn_tools::{
    bcd_decode, bcd_encode, eval_bcd, eval_luhn, eval_siphash, luhn_check_digit, luhn_is_valid,
    siphash_1_3, siphash_2_4,
};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

const AUB_KEY: [u8; 16] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F,
];
const ZERO_KEY: [u8; 16] = [0u8; 16];

#[test]
fn siphash_matches_aumasson_spec_vectors() {
    let msg15: [u8; 15] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14];
    let mut msg63 = [0u8; 63];
    for (idx, b) in msg63.iter_mut().enumerate() {
        *b = idx as u8;
    }

    // Canonical Aumasson & Bernstein / `veorq/SipHash` `vectors_sip64` values as `u64` integers
    // (LE byte order in `vectors.h`: e.g. index 1 is `fd 67 dc 93 c5 39 f8 74`).
    assert_eq!(siphash_2_4(b"", &AUB_KEY), 0x726F_DB47_DD0E_0E31);
    assert_eq!(siphash_2_4(&[0x00], &AUB_KEY), 0x74F8_39C5_93DC_67FD);
    assert_eq!(siphash_2_4(&msg15, &AUB_KEY), 0xA129_CA61_49BE_45E5);
    assert_eq!(siphash_2_4(&msg63, &AUB_KEY), 0x958A_324C_EB06_4572);

    // Distinct inputs & round configurations must produce distinct 64-bit tags.
    assert_ne!(siphash_1_3(&msg15, &AUB_KEY), siphash_2_4(&msg15, &AUB_KEY));
    assert_ne!(siphash_1_3(b"", &ZERO_KEY), siphash_2_4(b"", &ZERO_KEY));
    assert_ne!(siphash_2_4(b"abc", &ZERO_KEY), siphash_2_4(b"abd", &ZERO_KEY));
}

#[test]
fn siphash_cli_formats_without_raw_echo_and_rejects_bad_inputs() {
    for input in ["a", "abc", "hello", "123456789", "你好"] {
        let h24 = siphash_2_4(input.as_bytes(), &ZERO_KEY);
        let h13 = siphash_1_3(input.as_bytes(), &ZERO_KEY);
        let q = format!("siphash {input}");
        let r = try_eval_dev_tool(&q).expect("valid siphash");
        assert_eq!(r.primary_output, format!("0x{h24:016X}"));
        assert_eq!(
            r.subtitle,
            format!(
                "SipHash-2-4 0x{h24:016X} · SipHash-1-3 0x{h13:016X} · key 0 · {} B",
                input.len()
            )
        );
        if input.len() >= 2 {
            assert!(!r.subtitle.contains(input), "raw echo leaked for {input:?}");
        }
        assert!(r.color.is_none());
    }

    let upper = try_eval_dev_tool("SIPHASH abc").expect("case insensitive");
    assert_eq!(
        upper.primary_output,
        format!("0x{:016X}", siphash_2_4(b"abc", &ZERO_KEY))
    );

    for bad in ["", "   ", "\t", "\u{3000}"] {
        assert!(eval_siphash(bad).is_none(), "expected None for {bad:?}");
    }
    assert!(eval_siphash(&"a".repeat(MAX_DEV_INPUT_BYTES + 1)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_siphash(&format!("ok{ch}secret")).is_none(),
            "reject U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn bcd_roundtrips_and_formats_dec_and_hex_inputs() {
    for (dec, packed) in [
        (0u64, 0x00u64),
        (5, 0x05),
        (9, 0x09),
        (42, 0x42),
        (123, 0x0123),
        (1234, 0x1234),
        (987_654_321, 0x09_8765_4321),
        (9_999_999_999_999_999, 0x9999_9999_9999_9999),
    ] {
        assert_eq!(bcd_encode(dec), Some(packed), "encode({dec})");
        assert_eq!(bcd_decode(packed), Some(dec), "decode({packed:#x})");
    }
    assert_eq!(bcd_encode(10_000_000_000_000_000), None);
    for invalid_nibble in [0x0Au64, 0x0F, 0x1A, 0xB0, 0x123E, 0xF000_0000_0000_0000] {
        assert_eq!(bcd_decode(invalid_nibble), None, "invalid {invalid_nibble:#x}");
    }

    for (q, want_out, want_sub) in [
        ("bcd 0", "0x00", "BCD enc · dec 0 · hex 0x00 · 1 B"),
        ("bcd 5", "0x05", "BCD enc · dec 5 · hex 0x05 · 1 B"),
        ("bcd 42", "0x42", "BCD enc · dec 42 · hex 0x42 · 1 B"),
        ("bcd 123", "0x0123", "BCD enc · dec 123 · hex 0x0123 · 2 B"),
        ("BCD 1_234", "0x1234", "BCD enc · dec 1234 · hex 0x1234 · 2 B"),
        (
            "bcd 9_999_999_999_999_999",
            "0x9999999999999999",
            "BCD enc · dec 9999999999999999 · hex 0x9999999999999999 · 8 B",
        ),
        ("bcd 0x00", "0", "BCD dec · dec 0 · hex 0x00 · 1 B"),
        ("bcd 0x05", "5", "BCD dec · dec 5 · hex 0x05 · 1 B"),
        ("bcd 0X01_23", "123", "BCD dec · dec 123 · hex 0x0123 · 2 B"),
        ("bcd 0x001234", "1234", "BCD dec · dec 1234 · hex 0x1234 · 2 B"),
        (
            "bcd 0x9999_9999_9999_9999",
            "9999999999999999",
            "BCD dec · dec 9999999999999999 · hex 0x9999999999999999 · 8 B",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (want_out, want_sub));
        assert!(r.color.is_none());
    }
}

#[test]
fn bcd_rejects_invalid_nibbles_overflow_and_bidi_controls() {
    for bad in [
        "",
        "   ",
        "_",
        "0x",
        "0x____",
        "0xA",
        "0x1A",
        "0x12F4",
        "0x12345678901234567",
        "12345678901234567",
        "00000000000000001",
        "-1",
        "+1",
        "12 34",
        "abc",
        "0xG0",
    ] {
        assert!(eval_bcd(bad).is_none(), "expected None for bcd({bad:?})");
    }
    assert!(eval_bcd(&"1".repeat(65)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_bcd(&format!("1{ch}2")).is_none(), "reject U+{:04X}", ch as u32);
    }
}

#[test]
fn luhn_validates_computes_check_digits_and_never_echoes_raw_digits() {
    let valid_sample = [7u8, 9, 9, 2, 7, 3, 9, 8, 7, 1, 3];
    assert!(luhn_is_valid(&valid_sample));
    assert_eq!(luhn_check_digit(&valid_sample[..10]), 3);
    assert!(!luhn_is_valid(&[7, 9, 9, 2, 7, 3, 9, 8, 7, 1, 4]));
    assert!(luhn_is_valid(&[0]));
    assert!(!luhn_is_valid(&[5]));
    assert_eq!(luhn_check_digit(&[]), 0);
    assert_eq!(luhn_check_digit(&[0]), 0);

    // Every payload appended with its computed check digit must validate.
    for payload in [
        b"".as_slice(),
        &[0],
        &[4],
        &[4, 9, 9, 2, 7, 3, 9, 8, 7, 1],
        &[7, 9, 9, 2, 7, 3, 9, 8, 7, 1],
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 0, 1, 2, 3, 4, 5],
    ] {
        let cd = luhn_check_digit(payload);
        let mut full = payload.to_vec();
        full.push(cd);
        assert!(luhn_is_valid(&full), "payload {payload:?} + {cd} must be valid");
    }

    for (q, want_out, want_sub, forbidden) in [
        (
            "luhn 79927398713",
            "VALID",
            "Luhn · VALID · 11 digits · next 8 · expected 3",
            "79927398713",
        ),
        (
            "LUHN 7992-7398-713",
            "VALID",
            "Luhn · VALID · 11 digits · next 8 · expected 3",
            "7992",
        ),
        (
            "luhn 7992 7398 714",
            "INVALID",
            "Luhn · INVALID · 11 digits · next 6 · expected 3",
            "7992",
        ),
        (
            "luhn 7992739871",
            "INVALID",
            "Luhn · INVALID · 10 digits · next 3 · expected 5",
            "7992739871",
        ),
        (
            "luhn 0",
            "VALID",
            "Luhn · VALID · 1 digits · next 0 · expected 0",
            "00",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (want_out, want_sub));
        assert!(!r.subtitle.contains(forbidden) && r.color.is_none());
    }
}

#[test]
fn luhn_rejects_empty_non_digits_oversized_and_bidi_controls() {
    for bad in ["", "   ", "---", " - - ", "12a34", "12_34", "+123", "-123a", "12\u{00A0}34"] {
        assert!(eval_luhn(bad).is_none(), "expected None for luhn({bad:?})");
    }
    assert!(eval_luhn(&"1".repeat(65)).is_none());
    assert!(eval_luhn(&"1 ".repeat(65)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_luhn(&format!("7992{ch}7398713")).is_none(),
            "reject U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn v25_anti_hijack_and_unicode_whitespace_never_panic() {
    for bare in [
        "siphash",
        "bcd",
        "luhn",
        "SIPHASH",
        "BCD",
        "LUHN",
        "siphash   ",
        "bcd   ",
        "luhn   ",
    ] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare query {bare:?} must return None");
    }
    assert_eq!(
        try_eval_dev_tool("siphash\u{3000}abc")
            .expect("siphash ws")
            .primary_output,
        format!("0x{:016X}", siphash_2_4(b"abc", &ZERO_KEY))
    );
    assert_eq!(
        try_eval_dev_tool("bcd\u{00A0}0x1234")
            .expect("bcd ws")
            .primary_output,
        "1234"
    );
    assert_eq!(
        try_eval_dev_tool("luhn\u{3000}79927398713")
            .expect("luhn ws")
            .primary_output,
        "VALID"
    );
}
