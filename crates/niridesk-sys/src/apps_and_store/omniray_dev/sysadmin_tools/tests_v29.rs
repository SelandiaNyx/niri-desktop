//! Unit tests for Omni-Ray Offline Toolkit v29 (`hash_radix_tools.rs`):
//! CRC-64/XZ (`crc64`), unsigned 7-bit big-endian MIDI VLQ (`vlq`), Base36 `u128` codec (`b36`),
//! bare-word anti-hijack invariants, zero raw-text echo, Bidi/control rejection, and Unicode
//! whitespace split safety.

use super::hash_radix_tools::{
    b36_decode_u128, b36_encode_u128, crc64_xz, eval_b36, eval_crc64, eval_vlq, vlq_decode_u128,
    vlq_encode_u128,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn crc64_xz_matches_canonical_vectors() {
    assert_eq!(crc64_xz(b""), 0x0000_0000_0000_0000);
    assert_eq!(crc64_xz(b"123456789"), 0x995D_C9BB_DF19_39FA);
    assert_eq!(crc64_xz(b"a"), 0x3302_8477_2E65_2B05);
}

#[test]
fn crc64_cli_handles_utf8_and_hex_without_raw_echo() {
    for (q, want_out, want_sub, forbidden) in [
        (
            "crc64 123456789",
            "0x995DC9BBDF1939FA",
            "CRC-64/XZ · dec 11051210869376104954 · utf8 · 9 B",
            "123456789",
        ),
        (
            "CRC64 0x313233343536373839",
            "0x995DC9BBDF1939FA",
            "CRC-64/XZ · dec 11051210869376104954 · hex · 9 B",
            "313233",
        ),
        (
            "crc64 0X61",
            "0x330284772E652B05",
            "CRC-64/XZ · dec 3675645893302102789 · hex · 1 B",
            "0X61",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!(
            (r.primary_output.as_str(), r.subtitle.as_str()),
            (want_out, want_sub)
        );
        assert!(!r.subtitle.contains(forbidden) && !r.primary_output.contains(forbidden));
        assert!(r.color.is_none());
    }

    // Boundary: exactly 1024 bytes accepted for both UTF-8 and hex.
    assert!(eval_crc64(&"a".repeat(1024)).is_some());
    assert!(eval_crc64(&format!("0x{}", "0a".repeat(1024))).is_some());
}

#[test]
fn crc64_rejects_empty_bad_hex_oversized_and_bidi_controls() {
    for bad in [
        "",
        "   ",
        "0x",
        "0X",
        "0x1",
        "0x123",
        "0xGG",
        "0x12 34",
        "0x12_34",
    ] {
        assert!(
            eval_crc64(bad).is_none(),
            "expected None for crc64({bad:?})"
        );
    }
    assert!(eval_crc64(&"a".repeat(1025)).is_none());
    assert!(eval_crc64(&format!("0x{}", "ab".repeat(1025))).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_crc64(&format!("abc{ch}def")).is_none(),
            "reject U+{:04X}",
            ch as u32
        );
        assert!(
            eval_crc64(&format!("0x12{ch}34")).is_none(),
            "reject hex U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn vlq_matches_canonical_midi_vectors_and_u128_max() {
    let vectors: &[(u128, &[u8])] = &[
        (0, &[0x00]),
        (127, &[0x7F]),
        (128, &[0x81, 0x00]),
        (16_383, &[0xFF, 0x7F]),
        (16_384, &[0x81, 0x80, 0x00]),
        (0x0FFF_FFFF, &[0xFF, 0xFF, 0xFF, 0x7F]),
    ];
    for &(val, expected) in vectors {
        assert_eq!(vlq_encode_u128(val), expected, "encode mismatch for {val}");
        assert_eq!(
            vlq_decode_u128(expected),
            Some(val),
            "decode mismatch for {val}"
        );
    }

    // u128::MAX occupies exactly 19 bytes (top byte holds 2 bits: 0x83).
    let max_bytes = vlq_encode_u128(u128::MAX);
    assert_eq!(max_bytes.len(), 19);
    assert_eq!(max_bytes[0], 0x83);
    assert_eq!(max_bytes[18], 0x7F);
    assert_eq!(vlq_decode_u128(&max_bytes), Some(u128::MAX));

    // Reject invalid sequences: empty, truncated, premature end, non-minimal, u128 overflow.
    assert_eq!(vlq_decode_u128(&[]), None);
    assert_eq!(vlq_decode_u128(&[0x80]), None);
    assert_eq!(vlq_decode_u128(&[0x81, 0x80]), None);
    assert_eq!(vlq_decode_u128(&[0x00, 0x00]), None);
    assert_eq!(vlq_decode_u128(&[0x7F, 0x00]), None);
    assert_eq!(vlq_decode_u128(&[0x01, 0x80, 0x00]), None);
    assert_eq!(vlq_decode_u128(&[0x80, 0x00]), None);
    assert_eq!(vlq_decode_u128(&[0x80, 0x7F]), None);

    // 1 << 128 overflows u128 (top byte 0x84 followed by 17x 0x80 and 0x00).
    let mut overflow_19 = [0x80u8; 19];
    overflow_19[0] = 0x84;
    overflow_19[18] = 0x00;
    assert_eq!(vlq_decode_u128(&overflow_19), None);

    // 20 bytes exceeds MAX_VLQ_BYTES.
    let mut too_long = [0x81u8; 20];
    too_long[19] = 0x00;
    assert_eq!(vlq_decode_u128(&too_long), None);
}

#[test]
fn vlq_cli_encodes_decodes_and_rejects_bad_inputs() {
    for (q, want_out, want_sub) in [
        ("vlq 0", "0x00", "VLQ · enc · dec 0 · 1 B"),
        ("vlq 127", "0x7F", "VLQ · enc · dec 127 · 1 B"),
        ("vlq 128", "0x8100", "VLQ · enc · dec 128 · 2 B"),
        ("vlq 16383", "0xFF7F", "VLQ · enc · dec 16383 · 2 B"),
        ("vlq 16384", "0x818000", "VLQ · enc · dec 16384 · 3 B"),
        (
            "VLQ 0x0FFFFFFF",
            "0xFFFFFF7F",
            "VLQ · enc · dec 268435455 · 4 B",
        ),
        ("vlq dec 0x00", "0", "VLQ · dec · 0x0 · 1 B"),
        ("vlq dec 0x7f", "127", "VLQ · dec · 0x7F · 1 B"),
        ("vlq dec 0x8100", "128", "VLQ · dec · 0x80 · 2 B"),
        ("vlq dec 0xFF7F", "16383", "VLQ · dec · 0x3FFF · 2 B"),
        ("VLQ DEC 0X818000", "16384", "VLQ · dec · 0x4000 · 3 B"),
        (
            "vlq dec 0xFFFFFF7F",
            "268435455",
            "VLQ · dec · 0xFFFFFFF · 4 B",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!(
            (r.primary_output.as_str(), r.subtitle.as_str()),
            (want_out, want_sub)
        );
        assert!(r.color.is_none());
    }

    for bad in [
        "",
        "   ",
        "0x",
        "0xGG",
        "-1",
        "+128",
        "1_000",
        "enc 128",
        "dec",
        "dec   ",
        "dec 128",
        "dec 0x",
        "dec 0x1",
        "dec 0xGG",
        "dec 0x80",
        "dec 0x8180",
        "dec 0x8000",
        "dec 0x0000",
        "dec 0x7F00",
        "dec 0x8100 0x00",
        "dec 0x84808080808080808080808080808080808000",
        "340282366920938463463374607431768211456",
    ] {
        assert!(eval_vlq(bad).is_none(), "expected None for vlq({bad:?})");
    }
    assert!(eval_vlq(&"9".repeat(129)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_vlq(&format!("1{ch}2")).is_none());
        assert!(eval_vlq(&format!("dec 0x81{ch}00")).is_none());
    }
}

#[test]
fn b36_roundtrips_zero_boundaries_case_insensitive_and_u128_max() {
    assert_eq!(b36_encode_u128(0), "0");
    assert_eq!(b36_decode_u128("0"), Some(0));
    assert_eq!(b36_encode_u128(9), "9");
    assert_eq!(b36_encode_u128(10), "a");
    assert_eq!(b36_encode_u128(35), "z");
    assert_eq!(b36_encode_u128(36), "10");
    assert_eq!(b36_decode_u128("A"), Some(10));
    assert_eq!(b36_decode_u128("Z"), Some(35));
    assert_eq!(b36_decode_u128("10"), Some(36));

    let max_b36 = b36_encode_u128(u128::MAX);
    assert_eq!(max_b36, "f5lxx1zz5pnorynqglhzmsp33");
    assert_eq!(b36_decode_u128(&max_b36), Some(u128::MAX));
    assert_eq!(
        b36_decode_u128(&max_b36.to_ascii_uppercase()),
        Some(u128::MAX)
    );

    for v in [
        0u128,
        1,
        35,
        36,
        1296,
        u32::MAX as u128,
        u64::MAX as u128,
        u128::MAX - 1,
        u128::MAX,
    ] {
        let enc = b36_encode_u128(v);
        assert_eq!(b36_decode_u128(&enc), Some(v), "roundtrip failed for {v}");
    }

    // Overflow immediately above u128::MAX must be rejected cleanly.
    assert_eq!(b36_decode_u128("f5lxx1zz5pnorynqglhzmsp34"), None);
    assert_eq!(b36_decode_u128("zzzzzzzzzzzzzzzzzzzzzzzzzz"), None);
}

#[test]
fn b36_cli_encodes_decodes_and_rejects_bad_inputs() {
    for (q, want_out, want_sub) in [
        ("b36 0", "0", "Base36 · enc · dec 0 · 0x0 · 1 char"),
        ("b36 10", "a", "Base36 · enc · dec 10 · 0xA · 1 char"),
        ("b36 35", "z", "Base36 · enc · dec 35 · 0x23 · 1 char"),
        ("b36 36", "10", "Base36 · enc · dec 36 · 0x24 · 2 chars"),
        ("B36 0x24", "10", "Base36 · enc · dec 36 · 0x24 · 2 chars"),
        ("b36 dec 10", "36", "Base36 · dec · 0x24 · 2 chars"),
        ("B36 DEC Z", "35", "Base36 · dec · 0x23 · 1 char"),
        (
            "b36 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF",
            "f5lxx1zz5pnorynqglhzmsp33",
            "Base36 · enc · dec 340282366920938463463374607431768211455 · 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF · 25 chars",
        ),
        (
            "b36 dec F5LXX1ZZ5PNORYNQGLHZMSP33",
            "340282366920938463463374607431768211455",
            "Base36 · dec · 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF · 25 chars",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!(
            (r.primary_output.as_str(), r.subtitle.as_str()),
            (want_out, want_sub)
        );
        assert!(r.color.is_none());
    }

    for bad in [
        "",
        "   ",
        "0x",
        "0xGG",
        "-1",
        "+10",
        "12_34",
        "dec",
        "dec   ",
        "dec 10 20",
        "dec 10-20",
        "dec 10_20",
        "enc 10",
        "10 20",
        "340282366920938463463374607431768211456",
        "dec f5lxx1zz5pnorynqglhzmsp34",
    ] {
        assert!(eval_b36(bad).is_none(), "expected None for b36({bad:?})");
    }
    assert!(eval_b36(&"9".repeat(129)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_b36(&format!("1{ch}2")).is_none());
        assert!(eval_b36(&format!("dec 1{ch}0")).is_none());
    }
}

#[test]
fn v29_anti_hijack_and_unicode_whitespace_never_panic() {
    for bare in [
        "crc64",
        "vlq",
        "b36",
        "CRC64",
        "VLQ",
        "B36",
        "crc64   ",
        "vlq   ",
        "b36   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    assert_eq!(
        try_eval_dev_tool("crc64\u{3000}123456789")
            .expect("crc64 ws")
            .primary_output,
        "0x995DC9BBDF1939FA"
    );
    assert_eq!(
        try_eval_dev_tool("vlq\u{00A0}dec\u{3000}0x818000")
            .expect("vlq ws")
            .primary_output,
        "16384"
    );
    assert_eq!(
        try_eval_dev_tool("b36\u{3000}dec\u{00A0}Z")
            .expect("b36 ws")
            .primary_output,
        "35"
    );
}
