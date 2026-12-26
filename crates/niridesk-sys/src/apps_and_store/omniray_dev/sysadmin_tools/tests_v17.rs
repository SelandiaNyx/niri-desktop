//! Unit tests for Omni-Ray Offline Toolkit v17 (`math_crypto_tools.rs`):
//! Deterministic RFC 4122/9562 UUID v5 (`uuid5`) with pure stdlib FIPS 180-4 SHA-1 vectors,
//! Bitcoin/IPFS Base58 (`b58`) encode/decode with leading-zero preservation and strict rejection
//! of `0`/`O`/`I`/`l`/non-UTF8/controls/17-char Bidi, exact checked `u128` combinatorics (`comb`),
//! bare-word anti-hijack invariants, and oversized input rejection.

use super::math_crypto_tools::{b58_decode, b58_encode, eval_b58, eval_comb, eval_uuid5, sha1_digest};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}',
];

#[test]
fn sha1_matches_fips_180_4_known_vectors() {
    let empty = sha1_digest(b"").expect("sha1 empty");
    assert_eq!(
        empty,
        [
            0xda, 0x39, 0xa3, 0xee, 0x5e, 0x6b, 0x4b, 0x0d, 0x32, 0x55,
            0xbf, 0xef, 0x95, 0x60, 0x18, 0x90, 0xaf, 0xd8, 0x07, 0x09,
        ]
    );

    let abc = sha1_digest(b"abc").expect("sha1 abc");
    assert_eq!(
        abc,
        [
            0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e,
            0x25, 0x71, 0x78, 0x50, 0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d,
        ]
    );

    // 56-byte boundary triggers the extra padding block (56 + 1 + 7 = 64 + 56 + 8).
    let fifty_six = sha1_digest(&[b'a'; 56]).expect("sha1 56 bytes");
    let expected_56 = [
        0xc2, 0xdb, 0x33, 0x0f, 0x60, 0x83, 0x85, 0x4c, 0x99, 0xd4,
        0xb5, 0xbf, 0xb6, 0xe8, 0xf2, 0x9f, 0x20, 0x1b, 0xe6, 0x99,
    ];
    assert_eq!(fifty_six, expected_56);
}

#[test]
fn uuid5_matches_rfc4122_and_custom_namespace_vectors() {
    let widgets = try_eval_dev_tool("uuid5 dns www.widgets.com").expect("widgets uuid5");
    assert_eq!(widgets.primary_output, "21f7f8de-8051-5b89-8680-0195ef798b6a");
    assert!(widgets.subtitle.contains("DNS"));
    assert!(widgets.color.is_none());

    let python = try_eval_dev_tool("UUID5 DNS python.org").expect("python uuid5");
    assert_eq!(python.primary_output, "886313e1-3b8a-5372-9b90-0c9aee199e5d");

    let url = eval_uuid5("url https://example.com").expect("url uuid5");
    assert_eq!(url.primary_output, "4fd35a71-71ef-5a55-a9d9-aa75c889a6d0");
    assert!(url.subtitle.contains("URL"));

    let oid = eval_uuid5("oid 1.2.3.4").expect("oid uuid5");
    assert_eq!(oid.primary_output, "67448b45-6d15-536b-bef7-8a78c3d10ac6");
    assert!(oid.subtitle.contains("OID"));

    let x500 = eval_uuid5("x500 CN=Test").expect("x500 uuid5");
    assert_eq!(x500.primary_output, "5e2003ce-30b7-5e3b-8c3a-a164acc5b21e");
    assert!(x500.subtitle.contains("X.500"));

    let custom = eval_uuid5("12345678-1234-5678-1234-567812345678 hello").expect("custom ns");
    assert_eq!(custom.primary_output, "3040a977-0bc7-53c9-9b25-a7f6d4b28885");
    assert!(custom.subtitle.contains("custom"));

    // Uppercase custom namespace UUID normalizes identically to lowercase.
    let lower_ns = eval_uuid5("abcdef01-2345-6789-abcd-ef0123456789 hello").expect("lower custom");
    let upper_ns = eval_uuid5("ABCDEF01-2345-6789-ABCD-EF0123456789 hello").expect("upper custom");
    assert_eq!(lower_ns.primary_output, upper_ns.primary_output);
}

#[test]
fn uuid5_rejects_invalid_namespace_empty_name_and_bidi() {
    for bad in [
        "",
        "   ",
        "dns",
        "dns   ",
        "sha1 foo",
        "not-a-uuid foo",
        "12345678-1234-5678-1234-56781234567 foo",
        "12345678123456781234567812345678 foo",
        "12345678-1234-5678-1234-56781234567g foo",
    ] {
        assert!(eval_uuid5(bad).is_none(), "expected None for uuid5({bad:?})");
    }

    for &ch in BIDI_AND_CONTROLS {
        let dirty = format!("dns bad{ch}name");
        assert!(
            eval_uuid5(&dirty).is_none(),
            "uuid5 must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn b58_encodes_decodes_and_preserves_leading_zeros() {
    let enc = try_eval_dev_tool("b58 enc Hello World!").expect("b58 enc");
    assert_eq!(enc.primary_output, "2NEpo7TZRRrLZSi2U");
    assert!(enc.subtitle.contains("encoded"));
    assert!(enc.color.is_none());

    let auto = try_eval_dev_tool("b58 Hello World!").expect("b58 auto-encode");
    assert_eq!(auto.primary_output, "2NEpo7TZRRrLZSi2U");

    let dec = try_eval_dev_tool("B58 dec 2NEpo7TZRRrLZSi2U").expect("b58 dec");
    assert_eq!(dec.primary_output, "Hello World!");
    assert!(dec.subtitle.contains("decoded"));

    // Additional vectors verified via Python.
    for (plain, expected) in [
        ("a", "2g"),
        ("abc", "ZiCa"),
        ("1234598760", "3mJr7AoUXx2Wqd"),
        ("你好", "2xuZUfBKa"),
    ] {
        let e = eval_b58(&format!("enc {plain}")).expect("enc vector");
        assert_eq!(e.primary_output, expected);
        let d = eval_b58(&format!("dec {expected}")).expect("dec vector");
        assert_eq!(d.primary_output, plain);
    }

    // Raw byte codec preserves leading zero bytes as `'1'`.
    assert_eq!(b58_encode(b"\x00\x00Hello"), "119Ajdvzr");
    assert_eq!(b58_decode("119Ajdvzr"), Some(b"\x00\x00Hello".to_vec()));
    assert_eq!(b58_encode(b"\x00"), "1");
    assert_eq!(b58_decode("1"), Some(vec![0]));
    assert_eq!(b58_encode(b"\x00\x00\x00"), "111");
    assert_eq!(b58_decode("111"), Some(vec![0, 0, 0]));

    // `eval_b58` auto/enc also preserves leading NUL bytes as `'1'`.
    assert_eq!(eval_b58("\x00\x00Hello").expect("nul auto").primary_output, "119Ajdvzr");
}

#[test]
fn b58_rejects_ambiguous_chars_non_utf8_controls_and_bidi() {
    // Reject `0`, `O`, `I`, `l`, empty subcommands, and whitespace inside Base58.
    for bad in [
        "",
        "   ",
        "enc",
        "enc   ",
        "dec",
        "dec   ",
        "dec 0abc",
        "dec Oabc",
        "dec Iabc",
        "dec labc",
        "dec 2NEp o7TZ",
        "dec 2NEp=o7TZ",
        "dec 111", // decoded bytes are NUL controls
    ] {
        assert!(eval_b58(bad).is_none(), "expected None for b58({bad:?})");
    }

    // Non-UTF-8 raw bytes round-trip in raw codec but are rejected by `eval_b58("dec ...")`.
    let bad_utf8_b58 = b58_encode(&[0xFF, 0xFE]);
    assert_eq!(b58_decode(&bad_utf8_b58), Some(vec![0xFF, 0xFE]));
    assert!(eval_b58(&format!("dec {bad_utf8_b58}")).is_none());

    // All 17 canonical Bidi/BOM/ZWSP chars and controls rejected on decode.
    for &ch in BIDI_AND_CONTROLS {
        let dirty_encoded = b58_encode(format!("ok{ch}!").as_bytes());
        assert!(
            eval_b58(&format!("dec {dirty_encoded}")).is_none(),
            "b58 dec must reject control/bidi U+{:04X}",
            ch as u32
        );
        let dirty_raw = format!("dec 2NEp{ch}o7TZ");
        assert!(
            eval_b58(&dirty_raw).is_none(),
            "b58 dec must reject raw control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn comb_computes_exact_u128_combinations_and_permutations() {
    let basic = try_eval_dev_tool("comb 5 2").expect("comb 5 2");
    assert_eq!(basic.primary_output, "10");
    assert_eq!(basic.subtitle, "C(5,2) = 10 · P(5,2) = 20");
    assert!(basic.color.is_none());

    let cases = [
        ("0 0", "1", "C(0,0) = 1 · P(0,0) = 1"),
        ("10 3", "120", "C(10,3) = 120 · P(10,3) = 720"),
        ("52 5", "2598960", "C(52,5) = 2598960 · P(52,5) = 311875200"),
        ("128 0", "1", "C(128,0) = 1 · P(128,0) = 1"),
        ("128 1", "128", "C(128,1) = 128 · P(128,1) = 128"),
        (
            "34 34",
            "1",
            "C(34,34) = 1 · P(34,34) = 295232799039604140847618609643520000000",
        ),
        ("35 35", "1", "C(35,35) = 1 · P(35,35) = overflow"),
        (
            "128 64",
            "23951146041928082866135587776380551750",
            "C(128,64) = 23951146041928082866135587776380551750 · P(128,64) = overflow",
        ),
        ("128 128", "1", "C(128,128) = 1 · P(128,128) = overflow"),
        (
            "60 30",
            "118264581564861424",
            "C(60,30) = 118264581564861424 · P(60,30) = overflow",
        ),
    ];
    for (args, expected_c, expected_sub) in cases {
        let res = eval_comb(args).expect("valid comb");
        assert_eq!(res.primary_output, expected_c, "comb({args})");
        assert_eq!(res.subtitle, expected_sub, "comb({args}) subtitle");
    }
}

#[test]
fn comb_rejects_bounds_syntax_and_bidi_inputs() {
    for bad in [
        "",
        "   ",
        "5",
        "5 2 1",
        "2 5",
        "129 1",
        "129 0",
        "-5 2",
        "5 -2",
        "+5 2",
        "5_0 2",
        "5.0 2",
        "abc 2",
    ] {
        assert!(eval_comb(bad).is_none(), "expected None for comb({bad:?})");
    }

    for &ch in BIDI_AND_CONTROLS {
        let dirty = format!("5 {ch}2");
        assert!(
            eval_comb(&dirty).is_none(),
            "comb must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn v17_commands_reject_empty_bare_words_and_oversized_inputs() {
    for bare in [
        "uuid5", "b58", "comb", "UUID5", "B58", "COMB", "uuid5   ", "b58   ", "comb   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    let over_limit = "a".repeat(MAX_DEV_INPUT_BYTES + 1);
    assert!(eval_uuid5(&format!("dns {over_limit}")).is_none());
    assert!(eval_b58(&format!("enc {over_limit}")).is_none());
    assert!(eval_b58(&format!("dec {over_limit}")).is_none());
    assert!(eval_comb(&format!("{over_limit} 1")).is_none());
    assert!(try_eval_dev_tool(&format!("uuid5 dns {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("b58 enc {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("comb {over_limit} 1")).is_none());
}
