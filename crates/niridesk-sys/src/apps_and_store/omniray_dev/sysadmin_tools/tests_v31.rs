//! Unit tests for Omni-Ray Offline Toolkit v31 (`rfc_codec_tools.rs`):
//! OpenPGP RFC 4880 §6.1 CRC-24 (`crc24`), RFC 9285 Base45 (`b45`), Crockford Base32 (`b32c`),
//! bare-word anti-hijack invariants, zero raw-text echo, Bidi/control rejection, and Unicode
//! whitespace split safety.

use super::rfc_codec_tools::{
    b32c_decode, b32c_encode, b45_decode, b45_encode, crc24_openpgp, eval_b32c, eval_b45,
    eval_crc24,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn crc24_matches_rfc4880_and_reveng_canonical_vectors() {
    assert_eq!(crc24_openpgp(b""), 0xB704CE);
    assert_eq!(crc24_openpgp(b"123456789"), 0x21CF02);
    assert_eq!(crc24_openpgp(&[0x00]), 0x6169D3);
    assert_eq!(crc24_openpgp(b"123456789") & 0xFF00_0000, 0);

    for (q, want_out, want_sub, forbidden) in [
        ("crc24 123456789", "0x21CF02", "CRC-24/OpenPGP · 9 B · utf8", "123456789"),
        (
            "CRC24 0x313233343536373839",
            "0x21CF02",
            "CRC-24/OpenPGP · 9 B · hex",
            "313233",
        ),
        ("crc24 0X00", "0x6169D3", "CRC-24/OpenPGP · 1 B · hex", "0X00"),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (want_out, want_sub));
        assert!(!r.subtitle.contains(forbidden));
        assert!(r.color.is_none());
    }

    // 512 B boundary accepted; 513 B rejected.
    assert!(eval_crc24(&"a".repeat(512)).is_some());
    assert!(eval_crc24(&"a".repeat(513)).is_none());
    assert!(eval_crc24(&format!("0x{}", "aa".repeat(512))).is_some());
    assert!(eval_crc24(&format!("0x{}", "aa".repeat(513))).is_none());

    for bad in ["", "   ", "0x", "0X", "0x1", "0xGG", "0x12 34"] {
        assert!(eval_crc24(bad).is_none(), "expected None for crc24({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_crc24(&format!("ab{ch}cd")).is_none());
        assert!(eval_crc24(&format!("0x12{ch}34")).is_none());
    }
}

#[test]
fn b45_matches_rfc9285_canonical_vectors_and_space_edge_cases() {
    let vectors: &[(&[u8], &str)] = &[
        (b"AB", "BB8"),
        (b"Hello!!", "%69 VD92EX0"),
        (b"base-45", "UJCLQE7W581"),
        (b"ietf!", "QED8WEX0"),
        (&[0x00, 0x00], "000"),
        (&[0xFF, 0xFF], "FGW"),
        (&[0x00], "00"),
        (&[0xFF], "U5"),
        (&[0x00, 0x24], " 00"), // leading ASCII space (value 36)
        (&[0x24], " 0"),        // leading ASCII space in 2-char tail
    ];
    for &(raw, expected) in vectors {
        assert_eq!(b45_encode(raw).as_deref(), Some(expected), "enc {raw:?}");
        assert_eq!(b45_decode(expected).as_deref(), Some(raw), "dec {expected:?}");
    }

    // Max boundary: 512 B <-> 768 chars; 513 B and 769 chars rejected.
    let buf_512 = vec![0xA5u8; 512];
    let enc_512 = b45_encode(&buf_512).expect("enc 512");
    assert_eq!(enc_512.len(), 768);
    assert_eq!(b45_decode(&enc_512), Some(buf_512));
    assert_eq!(b45_encode(&vec![0xA5u8; 513]), None);
    assert_eq!(b45_decode(&"0".repeat(769)), None);

    // Full byte-value sweep roundtrip (256 bytes).
    let all_bytes: Vec<u8> = (0u8..=255).collect();
    let enc_all = b45_encode(&all_bytes).expect("enc 256");
    assert_eq!(b45_decode(&enc_all), Some(all_bytes));

    // Reject empty, len % 3 == 1, lowercase, invalid chars, triplet > 65535, pair > 255.
    for bad in [
        "", "0", "0000", "bb8", "GGW", "00:", "::", "00 ", "!", "_", "a b",
    ] {
        assert_eq!(b45_decode(bad), None, "b45_decode({bad:?})");
    }
    // Triplet 65536 = 746 * 45^0? Wait: 65535 = F(15)+G(16)*45+W(32)*2025.
    // Increment c by 1 -> GGW = 16 + 16*45 + 32*2025 = 65536 > 65535 (already tested above).
    // Pair 256 = 31 + 5*45 -> V5 = 256 > 255.
    assert_eq!(b45_decode("V5"), None);
}

#[test]
fn b45_cli_preserves_internal_and_leading_spaces_and_no_echo() {
    for (q, want_out, want_sub, forbidden) in [
        ("b45 enc AB", "BB8", "Base45 · enc · 2 B -> 3 chars · utf8", "AB"),
        (
            "b45 enc Hello!!",
            "%69 VD92EX0",
            "Base45 · enc · 7 B -> 11 chars · utf8",
            "Hello",
        ),
        ("B45 ENC 0x0024", " 00", "Base45 · enc · 2 B -> 3 chars · hex", "0024"),
        (
            "b45 dec %69 VD92EX0",
            "0x48656C6C6F2121",
            "Base45 · dec · 11 chars -> 7 B · utf8",
            "Hello",
        ),
        ("b45 dec  00", "0x0024", "Base45 · dec · 3 chars -> 2 B · bin", " 00"),
        ("b45 dec QED8WEX0", "0x6965746621", "Base45 · dec · 8 chars -> 5 B · utf8", "ietf"),
        ("b45 dec U5", "0xFF", "Base45 · dec · 2 chars -> 1 B · bin", "U5"),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (want_out, want_sub));
        assert!(!r.subtitle.contains(forbidden));
        assert!(r.color.is_none());
    }

    for bad in [
        "",
        "   ",
        "enc",
        "enc   ",
        "enc 0x",
        "enc 0x1",
        "enc 0xGG",
        "dec",
        "dec   ",
        "dec 0",
        "dec 0000",
        "dec GGW",
        "dec bb8",
        "dec V5",
        "dec 00 ",
        "dec  000",
        "raw AB",
    ] {
        assert!(eval_b45(bad).is_none(), "expected None for b45({bad:?})");
    }
    assert!(eval_b45(&format!("enc {}", "a".repeat(513))).is_none());
    assert!(eval_b45(&format!("dec {}", "0".repeat(769))).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_b45(&format!("enc A{ch}B")).is_none());
        assert!(eval_b45(&format!("dec BB{ch}8")).is_none());
    }
}

#[test]
fn b32c_matches_crockford_rfc4648_order_aliases_and_rejections() {
    let vectors: &[(&[u8], &str)] = &[
        (b"f", "CR"),
        (b"fo", "CSQG"),
        (b"foo", "CSQPY"),
        (b"foob", "CSQPYRG"),
        (b"fooba", "CSQPYRK1"),
        (b"foobar", "CSQPYRK1E8"),
        (b"Hello", "91JPRV3F"),
        (&[0x00], "00"),
        (&[0xFF], "ZW"),
    ];
    for &(raw, expected) in vectors {
        assert_eq!(b32c_encode(raw).as_deref(), Some(expected), "enc {raw:?}");
        assert_eq!(b32c_decode(expected), Some((raw.to_vec(), expected.len())));
    }

    // Optional hyphens ignored and I/L -> 1, O -> 0 case-insensitively.
    assert_eq!(b32c_decode("csqp-yrk1-e8"), Some((b"foobar".to_vec(), 10)));
    assert_eq!(b32c_decode("csqp-yrkl-e8"), Some((b"foobar".to_vec(), 10)));
    assert_eq!(b32c_decode("CSQP-YRKi-E8"), Some((b"foobar".to_vec(), 10)));
    assert_eq!(b32c_decode("oO-iI-lL-00"), Some((vec![0x00, 0x02, 0x10, 0x84, 0x00], 8)));

    // Max boundary: 512 B <-> 820 chars; 513 B and 821 chars rejected.
    let buf_512 = vec![0x5Au8; 512];
    let enc_512 = b32c_encode(&buf_512).expect("enc 512");
    assert_eq!(enc_512.len(), 820);
    assert_eq!(b32c_decode(&enc_512), Some((buf_512, 820)));
    assert_eq!(b32c_encode(&vec![0x5Au8; 513]), None);
    assert_eq!(b32c_decode(&"0".repeat(821)), None);

    // Reject empty, hyphen-only, U/u, '=', impossible lengths (mod 8 in 1,3,6), nonzero tail bits.
    for bad in [
        "", "---", "U", "0U", "0u", "CSQPYRK1=", "0", "000", "000000", "CS", // 'S'=25 (low 2 bits 01)
        "ZX", // 'X'=29 (nonzero tail bits for 1 byte)
        "0!", "0 0",
    ] {
        assert_eq!(b32c_decode(bad), None, "b32c_decode({bad:?})");
    }
}

#[test]
fn b32c_cli_handles_text_hex_hyphens_and_zero_raw_echo() {
    for (q, want_out, want_sub, forbidden) in [
        (
            "b32c enc foobar",
            "CSQPYRK1E8",
            "Crockford-B32 · enc · 6 B -> 10 chars · utf8",
            "foobar",
        ),
        (
            "B32C ENC 0x666F6F626172",
            "CSQPYRK1E8",
            "Crockford-B32 · enc · 6 B -> 10 chars · hex",
            "666F6F",
        ),
        (
            "b32c dec csqp-yrkl-e8",
            "0x666F6F626172",
            "Crockford-B32 · dec · 10 chars -> 6 B · utf8",
            "foobar",
        ),
        (
            "b32c dec ZW",
            "0xFF",
            "Crockford-B32 · dec · 2 chars -> 1 B · bin",
            "ZW",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (want_out, want_sub));
        assert!(!r.subtitle.contains(forbidden));
        assert!(r.color.is_none());
    }

    for bad in [
        "", "   ", "enc", "enc   ", "enc 0x", "enc 0x1", "enc 0xGG", "dec", "dec   ", "dec ---",
        "dec 0U", "dec 0=", "dec CS", "dec 00 00", "raw foo",
    ] {
        assert!(eval_b32c(bad).is_none(), "expected None for b32c({bad:?})");
    }
    assert!(eval_b32c(&format!("enc {}", "a".repeat(513))).is_none());
    assert!(eval_b32c(&format!("dec {}", "0".repeat(821))).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_b32c(&format!("enc fo{ch}o")).is_none());
        assert!(eval_b32c(&format!("dec CS{ch}PY")).is_none());
    }
}

#[test]
fn v31_anti_hijack_and_unicode_whitespace_never_panic() {
    for bare in [
        "crc24", "b45", "b32c", "CRC24", "B45", "B32C", "crc24   ", "b45   ", "b32c   ",
    ] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare query {bare:?} must return None");
    }

    assert_eq!(
        try_eval_dev_tool("crc24\u{3000}123456789").expect("crc24 ws").primary_output,
        "0x21CF02"
    );
    assert_eq!(
        try_eval_dev_tool("b45\u{3000}dec\u{00A0}%69 VD92EX0").expect("b45 ws").primary_output,
        "0x48656C6C6F2121"
    );
    assert_eq!(
        try_eval_dev_tool("b32c\u{00A0}enc\u{3000}foobar").expect("b32c ws").primary_output,
        "CSQPYRK1E8"
    );
}
