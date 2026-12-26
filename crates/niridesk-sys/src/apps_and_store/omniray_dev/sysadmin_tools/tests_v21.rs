//! Unit tests for Omni-Ray Offline Toolkit v21 (`wire_codec_tools.rs`):
//! RFC 4648 §5 Base64url (`b64u`), LEB128 / Protobuf ZigZag Varint (`varint`), IPv4 <-> `u32`
//! integer (`ipint`), bare-word anti-hijack invariants, zero raw-text echo, Bidi/control rejection,
//! and multi-byte Unicode whitespace non-panic.

use super::wire_codec_tools::{
    decode_b64u_strict, decode_uleb128, encode_b64u_unpadded, encode_uleb128, eval_b64u, eval_ipint,
    eval_varint, zigzag_decode_u64, zigzag_encode_i64,
};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn b64u_encodes_and_decodes_rfc4648_sec5_without_subtitle_echo() {
    for (plain, expected) in [
        ("f", "Zg"), ("fo", "Zm8"), ("foo", "Zm9v"), ("foob", "Zm9vYg"), ("fooba", "Zm9vYmE"),
        ("foobar", "Zm9vYmFy"), (">?>", "Pj8-"), (">??", "Pj8_"), (">?>?", "Pj8-Pw"),
        ("hello", "aGVsbG8"), ("你好", "5L2g5aW9"),
    ] {
        assert_eq!(encode_b64u_unpadded(plain.as_bytes()), expected);
        let (dec, padded) = decode_b64u_strict(expected).expect("decode unpadded");
        assert_eq!((dec.as_slice(), padded), (plain.as_bytes(), false));
    }

    let enc = try_eval_dev_tool("b64u enc secret-token").expect("b64u enc secret");
    assert_eq!(enc.primary_output, "c2VjcmV0LXRva2Vu");
    assert_eq!(enc.subtitle, "RFC 4648 §5 unpadded · 12 B · 12 chars");
    assert!(!enc.subtitle.contains("secret") && enc.color.is_none());

    let enc_u = try_eval_dev_tool("B64U enc 你好").expect("b64u enc utf8");
    assert_eq!(enc_u.primary_output, "5L2g5aW9");
    assert_eq!(enc_u.subtitle, "RFC 4648 §5 unpadded · 6 B · 2 chars");
    assert!(!enc_u.subtitle.contains("你好"));

    let dec_unpad = try_eval_dev_tool("b64u dec aGVsbG8").expect("b64u dec unpadded");
    assert_eq!(dec_unpad.primary_output, "hello");
    assert_eq!(dec_unpad.subtitle, "Base64url decoded · RFC 4648 §5 unpadded · 5 B");
    assert!(!dec_unpad.subtitle.contains("hello") && !dec_unpad.subtitle.contains("aGVsbG8"));

    for (inp, exp_out, exp_sub) in [
        ("dec aGVsbG8=", "hello", "Base64url decoded · RFC 4648 §5 padded · 5 B"),
        ("dec Zg==", "f", "Base64url decoded · RFC 4648 §5 padded · 1 B"),
        ("dec Pj8-Pw==", ">?>?", "Base64url decoded · RFC 4648 §5 padded · 4 B"),
    ] {
        let r = eval_b64u(inp).expect(inp);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (exp_out, exp_sub));
    }
}

#[test]
fn b64u_rejects_standard_alphabet_bad_padding_trailing_bits_and_bidi() {
    for bad in [
        "", "   ", "enc", "dec", "enc   ", "dec   ", "foo bar",
        "dec Pj8+", "dec Pj8/",       // standard '+' and '/'
        "dec =", "dec =Zg", "dec Zg=", "dec Zg===", "dec Zm9v=", "dec A",
        "dec Zh", "dec Zm9",           // non-zero trailing bits
        "dec __8",                     // invalid UTF-8 ([0xFF, 0xFF])
        "dec aGVs bG8",                // internal whitespace
        "dec AA", "dec 4oCL",          // decoded NUL and U+200B ZWSP
    ] {
        assert!(eval_b64u(bad).is_none(), "expected None for b64u({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_b64u(&format!("enc ok{ch}text")).is_none(), "enc U+{:04X}", ch as u32);
        assert!(eval_b64u(&format!("dec aGVs{ch}bG8")).is_none(), "dec U+{:04X}", ch as u32);
    }
}

#[test]
fn varint_encodes_and_decodes_uleb128_and_zigzag_boundaries() {
    for (s, z) in [
        (0i64, 0u64), (-1, 1), (1, 2), (-2, 3), (63, 126), (-64, 127), (64, 128), (-65, 129),
        (150, 300), (i64::MAX, u64::MAX - 1), (i64::MIN, u64::MAX),
    ] {
        assert_eq!(zigzag_encode_i64(s), z);
        assert_eq!(zigzag_decode_u64(z), s);
    }
    assert_eq!(encode_uleb128(0), [0x00]);
    assert_eq!(encode_uleb128(150), [0x96, 0x01]);
    assert_eq!(encode_uleb128(300), [0xAC, 0x02]);
    assert_eq!(encode_uleb128(u64::MAX), [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01]);

    for (q, exp_out, exp_sub) in [
        ("varint 0", "0x00", "ULEB128 · 0 · 1 B · ZigZag 0x00 (1 B)"),
        ("varint 150", "0x96 01", "ULEB128 · 150 · 2 B · ZigZag 0xAC 02 (2 B)"),
        ("varint -1", "0x01", "ZigZag LEB128 · i64 -1 · u64 1 · 1 B"),
        (
            "varint -9223372036854775808",
            "0xFF FF FF FF FF FF FF FF FF 01",
            "ZigZag LEB128 · i64 -9223372036854775808 · u64 18446744073709551615 · 10 B",
        ),
        (
            "varint 9223372036854775807",
            "0xFF FF FF FF FF FF FF FF 7F",
            "ULEB128 · 9223372036854775807 · 9 B · ZigZag 0xFE FF FF FF FF FF FF FF FF 01 (10 B)",
        ),
        (
            "varint 18446744073709551615",
            "0xFF FF FF FF FF FF FF FF FF 01",
            "ULEB128 · 18446744073709551615 · 10 B · ZigZag out of i64 range",
        ),
        ("varint 0x96 01", "150", "ULEB128 decoded · ZigZag i64 75 · 2 B · 0x96 01"),
        ("varint 0Xac_02", "300", "ULEB128 decoded · ZigZag i64 150 · 2 B · 0xAC 02"),
        (
            "varint 0xFF FF FF FF FF FF FF FF FF 01",
            "18446744073709551615",
            "ULEB128 decoded · ZigZag i64 -9223372036854775808 · 10 B · 0xFF FF FF FF FF FF FF FF FF 01",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (exp_out, exp_sub));
    }
    assert_eq!(eval_varint("-0").expect("-0").primary_output, "0x00");
    assert_eq!(eval_varint("1_000").expect("1_000").primary_output, "0xE8 07");
}

#[test]
fn varint_rejects_truncation_trailing_overflow_and_bidi() {
    assert!(decode_uleb128(&[]).is_none());
    assert!(decode_uleb128(&[0x80]).is_none());
    assert!(decode_uleb128(&[0x01, 0x02]).is_none());
    assert!(decode_uleb128(&[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x02]).is_none());
    assert!(decode_uleb128(&[0xFF; 11]).is_none());

    for bad in [
        "", "   ", "0x", "0x___", "0x9", "0x80", "0x01 02",
        "0xFFFFFFFFFFFFFFFFFF02", "0xFFFFFFFFFFFFFFFFFF81", "0xFFFFFFFFFFFFFFFFFFFF01",
        "0xGG", "18446744073709551616", "-9223372036854775809", "+1", "12 34",
    ] {
        assert!(eval_varint(bad).is_none(), "expected None for varint({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_varint(&format!("15{ch}0")).is_none(), "varint U+{:04X}", ch as u32);
        assert!(eval_varint(&format!("0x96{ch}01")).is_none(), "varint hex U+{:04X}", ch as u32);
    }
}

#[test]
fn ipint_converts_roundtrip_and_rejects_invalid_inputs() {
    let lo = try_eval_dev_tool("ipint 127.0.0.1").expect("ipint 127.0.0.1");
    assert_eq!(lo.primary_output, "2130706433");
    assert_eq!(
        lo.subtitle,
        "IPv4 127.0.0.1 · 0x7F000001 · 01111111.00000000.00000000.00000001 · ::ffff:127.0.0.1"
    );
    assert!(lo.color.is_none());

    let dec = try_eval_dev_tool("ipint 2130706433").expect("ipint dec");
    assert_eq!(dec.primary_output, "127.0.0.1");
    assert_eq!(
        dec.subtitle,
        "u32 2130706433 · 0x7F000001 · 01111111.00000000.00000000.00000001 · ::ffff:127.0.0.1"
    );
    let hex = try_eval_dev_tool("IPINT 0x7F_00_00_01").expect("ipint hex");
    assert_eq!((hex.primary_output.as_str(), hex.subtitle.as_str()), ("127.0.0.1", dec.subtitle.as_str()));

    let priv_ip = eval_ipint("192.168.1.1").expect("ipint 192.168.1.1");
    assert_eq!(priv_ip.primary_output, "3232235777");
    assert!(priv_ip.subtitle.contains("0xC0A80101"));
    assert!(priv_ip.subtitle.contains("11000000.10101000.00000001.00000001"));
    assert!(priv_ip.subtitle.contains("::ffff:192.168.1.1"));

    assert_eq!(eval_ipint("0.0.0.0").expect("0.0.0.0").primary_output, "0");
    assert_eq!(eval_ipint("0x0").expect("0x0").primary_output, "0.0.0.0");
    assert_eq!(eval_ipint("255.255.255.255").expect("bcast").primary_output, "4294967295");
    assert_eq!(eval_ipint("0xFFFFFFFF").expect("max hex").primary_output, "255.255.255.255");

    for bad in [
        "", "   ", "256.0.0.1", "1.2.3", "01.02.03.04", "4294967296",
        "-1", "0x", "0x____", "0x100000000", "0xGGGG", "::1",
    ] {
        assert!(eval_ipint(bad).is_none(), "expected None for ipint({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_ipint(&format!("127.0.{ch}0.1")).is_none(), "ipint U+{:04X}", ch as u32);
    }
}

#[test]
fn v21_anti_hijack_bounds_and_unicode_whitespace_never_panic() {
    for bare in ["b64u", "varint", "ipint", "B64U", "VARINT", "IPINT", "b64u   ", "varint   ", "ipint   "] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare query {bare:?} must return None");
    }
    let over = "a".repeat(MAX_DEV_INPUT_BYTES + 1);
    assert!(eval_b64u(&format!("enc {over}")).is_none());
    assert!(eval_varint(&over).is_none());
    assert!(eval_ipint(&over).is_none());

    assert_eq!(try_eval_dev_tool("b64u\u{3000}enc\u{00A0}hello").expect("b64u ws").primary_output, "aGVsbG8");
    assert_eq!(try_eval_dev_tool("varint\u{3000}150").expect("varint ws").primary_output, "0x96 01");
    assert_eq!(try_eval_dev_tool("ipint\u{00A0}127.0.0.1").expect("ipint ws").primary_output, "2130706433");
}
