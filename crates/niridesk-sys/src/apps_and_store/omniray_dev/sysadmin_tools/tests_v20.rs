//! Unit tests for Omni-Ray Offline Toolkit v20 (`binary_proto_tools.rs`) and Unicode whitespace
//! command splitting safety in `omniray_dev/mod.rs`:
//! RFC 9562 UUID v7 codec/CSPRNG generator (`uuid7`), simultaneous CRC-16 digests (`crc16`),
//! fixed-width hex endianness & IEEE-754 float inspector (`endian`), bare-word anti-hijack
//! invariants, zero raw-text echo, Bidi/control rejection, and multi-byte whitespace non-panic.

use super::binary_proto_tools::{
    crc16_modbus, crc16_msb, eval_crc16, eval_endian, eval_uuid7, eval_uuid7_new,
};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn uuid7_decodes_rfc9562_appendix_a6_vector_and_case_folds() {
    let dec = try_eval_dev_tool("uuid7 017f22e2-79b0-7cc3-98c4-dc0c0c07398f").expect("uuid7 a.6");
    assert_eq!(dec.primary_output, "2022-02-22T19:22:22.000Z");
    assert!(dec.subtitle.contains("UUID v7 decoded"));
    assert!(dec.subtitle.contains("ms 1645557742000"));
    assert!(dec.subtitle.contains("rand_a 0xcc3"));
    assert!(dec.subtitle.contains("rand_b 0x18c4dc0c0c07398f"));
    assert!(dec.subtitle.contains("017f22e2-79b0-7cc3-98c4-dc0c0c07398f"));
    assert!(dec.color.is_none());

    let upper = eval_uuid7("017F22E2-79B0-7CC3-98C4-DC0C0C07398F").expect("uuid7 upper");
    assert_eq!(upper.primary_output, "2022-02-22T19:22:22.000Z");
    assert!(upper.subtitle.contains("017f22e2-79b0-7cc3-98c4-dc0c0c07398f"));
}

#[test]
fn uuid7_generates_bare_and_new_and_roundtrips() {
    let bare = try_eval_dev_tool("uuid7").expect("bare uuid7");
    let bare_upper = try_eval_dev_tool("UUID7").expect("bare UUID7");
    let explicit = try_eval_dev_tool("uuid7 new").expect("uuid7 new");
    let direct = eval_uuid7_new().expect("eval_uuid7_new");

    for res in [&bare, &bare_upper, &explicit, &direct] {
        let u = &res.primary_output;
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "7");
        assert!(matches!(&u[19..20], "8" | "9" | "a" | "b"));
        assert!(res.subtitle.contains("UUID v7 generated"));
        assert!(res.color.is_none());

        let decoded = eval_uuid7(u).expect("decode generated uuid7");
        assert!(decoded.subtitle.contains("UUID v7 decoded"));
        assert!(decoded.subtitle.contains(u));
    }
    assert_ne!(bare.primary_output, explicit.primary_output);
}

#[test]
fn uuid7_rejects_non_v7_bad_variant_bad_hex_and_bidi() {
    for bad in [
        "",
        "   ",
        "017f22e2-79b0-4cc3-98c4-dc0c0c07398f", // version 4
        "017f22e2-79b0-6cc3-98c4-dc0c0c07398f", // version 6
        "00000000-0000-0000-0000-000000000000", // nil UUID
        "017f22e2-79b0-7cc3-78c4-dc0c0c07398f", // variant 0xxx
        "017f22e2-79b0-7cc3-c8c4-dc0c0c07398f", // variant 110x
        "017f22e2-79b0-7cc3-e8c4-dc0c0c07398f", // variant 111x
        "017f22e279b07cc398c4dc0c0c07398f",     // missing hyphens
        "017f22e2-79b0-7cc3-98c4-dc0c0c07398g", // invalid hex
        "017f22e2-79b0-7cc3-98c4-dc0c0c07398",  // short
        "not-a-uuid",
    ] {
        assert!(eval_uuid7(bad).is_none(), "expected None for uuid7({bad:?})");
    }

    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_uuid7(&format!("017f22e2-79b0-7cc3-98c4-{ch}c0c0c07398")).is_none(),
            "uuid7 must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn crc16_matches_standard_vectors_without_echoing_raw_text() {
    assert_eq!(crc16_msb(b"", 0xFFFF, 0x1021), 0xFFFF);
    assert_eq!(crc16_modbus(b""), 0xFFFF);
    assert_eq!(crc16_msb(b"", 0x0000, 0x1021), 0x0000);

    assert_eq!(crc16_msb(b"123456789", 0xFFFF, 0x1021), 0x29B1);
    assert_eq!(crc16_modbus(b"123456789"), 0x4B37);
    assert_eq!(crc16_msb(b"123456789", 0x0000, 0x1021), 0x31C3);

    let res = try_eval_dev_tool("crc16 123456789").expect("crc16 123456789");
    assert_eq!(res.primary_output, "0x29B1");
    assert!(res.subtitle.contains("CCITT-FALSE 0x29B1"));
    assert!(res.subtitle.contains("MODBUS 0x4B37"));
    assert!(res.subtitle.contains("XMODEM 0x31C3"));
    assert!(res.subtitle.contains("9 B"));
    assert!(!res.subtitle.contains("123456789"));
    assert!(res.color.is_none());

    let secret = try_eval_dev_tool("CRC16 secret-token").expect("crc16 secret-token");
    assert_eq!(secret.primary_output, "0x0568");
    assert!(secret.subtitle.contains("MODBUS 0xB5C3"));
    assert!(secret.subtitle.contains("XMODEM 0x8191"));
    assert!(secret.subtitle.contains("12 B"));
    assert!(!secret.subtitle.contains("secret"));
    assert!(!secret.primary_output.contains("secret"));

    let utf8 = try_eval_dev_tool("crc16 你好").expect("crc16 utf8");
    assert_eq!(utf8.primary_output, "0xB987");
    assert!(utf8.subtitle.contains("MODBUS 0x32F3"));
    assert!(utf8.subtitle.contains("XMODEM 0xB797"));
    assert!(utf8.subtitle.contains("6 B"));
    assert!(!utf8.subtitle.contains("你好"));
}

#[test]
fn crc16_rejects_empty_whitespace_controls_and_bidi() {
    for bad in ["", "   ", "\t  "] {
        assert!(eval_crc16(bad).is_none(), "expected None for crc16({bad:?})");
    }

    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_crc16(&format!("ok{ch}text")).is_none(),
            "crc16 must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn endian_swaps_all_widths_and_interprets_floats() {
    let u16_res = try_eval_dev_tool("endian 0x1234").expect("endian u16");
    assert_eq!(u16_res.primary_output, "0x3412");
    assert!(u16_res.subtitle.contains("u16"));
    assert!(u16_res.subtitle.contains("BE 4660 (i16 4660)"));
    assert!(u16_res.subtitle.contains("LE 13330 (i16 13330)"));
    assert!(u16_res.color.is_none());

    let u16_neg = eval_endian("0X8000").expect("endian u16 signed");
    assert_eq!(u16_neg.primary_output, "0x0080");
    assert!(u16_neg.subtitle.contains("BE 32768 (i16 -32768)"));

    let u32_res = try_eval_dev_tool("endian 0x1234_5678").expect("endian u32");
    assert_eq!(u32_res.primary_output, "0x78563412");
    assert!(u32_res.subtitle.contains("u32"));
    assert!(u32_res.subtitle.contains("BE 305419896 (i32 305419896)"));
    assert!(u32_res.subtitle.contains("LE 2018915346 (i32 2018915346)"));
    assert!(u32_res.subtitle.contains("f32 BE "));

    let f32_one = try_eval_dev_tool("endian 0x3F800000").expect("endian 1.0f32");
    assert_eq!(f32_one.primary_output, "0x0000803F");
    assert!(f32_one.subtitle.contains("f32 BE 1.0 / LE "));

    let f32_neg0 = eval_endian("0x80000000").expect("endian -0.0f32");
    assert!(f32_neg0.subtitle.contains("f32 BE -0.0 / LE "));

    let f32_pinf = eval_endian("0x7F800000").expect("endian +Inf f32");
    assert!(f32_pinf.subtitle.contains("f32 BE +Inf / LE "));

    let f32_ninf = eval_endian("0xFF800000").expect("endian -Inf f32");
    assert!(f32_ninf.subtitle.contains("f32 BE -Inf / LE "));

    let f32_nan = eval_endian("0x7FC00000").expect("endian NaN f32");
    assert!(f32_nan.subtitle.contains("f32 BE NaN / LE "));

    let u64_one = eval_endian("0x3FF0_0000_0000_0000").expect("endian 1.0f64");
    assert_eq!(u64_one.primary_output, "0x000000000000F03F");
    assert!(u64_one.subtitle.contains("u64"));
    assert!(u64_one.subtitle.contains("f64 BE 1.0 / LE "));

    let u128_res =
        eval_endian("0x00112233445566778899AABBCCDDEEFF").expect("endian u128");
    assert_eq!(u128_res.primary_output, "0xFFEEDDCCBBAA99887766554433221100");
    assert!(u128_res.subtitle.contains("u128"));
    assert!(u128_res.subtitle.contains("i128 -88962710306127702866241727433142016"));
}

#[test]
fn endian_rejects_missing_prefix_bad_widths_bad_chars_and_bidi() {
    for bad in [
        "",
        "   ",
        "1234",
        "12345678",
        "0x",
        "0x____",
        "0x12",
        "0x123",
        "0x12345",
        "0x123456",
        "0x1234567",
        "0x1234567890",
        "0x1234567890ABCDEF12",
        "0xGGGG",
        "0x+1234",
        "0x-1234",
    ] {
        assert!(eval_endian(bad).is_none(), "expected None for endian({bad:?})");
    }

    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_endian(&format!("0x12{ch}34")).is_none(),
            "endian must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn v20_anti_hijack_bounds_and_unicode_whitespace_never_panic() {
    // Bare `crc16` and `endian` must NOT hijack desktop app search; `uuid7` intentionally generates.
    for bare in ["crc16", "endian", "CRC16", "ENDIAN", "crc16   ", "endian   "] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    let over_limit = "a".repeat(MAX_DEV_INPUT_BYTES + 1);
    assert!(eval_uuid7(&over_limit).is_none());
    assert!(eval_crc16(&over_limit).is_none());
    assert!(eval_endian(&over_limit).is_none());
    assert!(try_eval_dev_tool(&format!("crc16 {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("endian {over_limit}")).is_none());

    // Regression: multi-byte Unicode whitespace (`\u{00A0}`, `\u{3000}`) must never panic.
    let cjk_crc = try_eval_dev_tool("crc16\u{3000}123456789").expect("crc16 CJK space");
    assert_eq!(cjk_crc.primary_output, "0x29B1");
    let nbsp_crc = try_eval_dev_tool("crc16\u{00A0}123456789").expect("crc16 NBSP");
    assert_eq!(nbsp_crc.primary_output, "0x29B1");
    let cjk_endian = try_eval_dev_tool("endian\u{3000}0x1234").expect("endian CJK space");
    assert_eq!(cjk_endian.primary_output, "0x3412");
    let nbsp_uuid = try_eval_dev_tool("uuid7\u{00A0}new").expect("uuid7 NBSP");
    assert_eq!(nbsp_uuid.primary_output.len(), 36);
    assert!(try_eval_dev_tool("你好\u{3000}世界").is_none());
    assert!(try_eval_dev_tool("测试\u{00A0}参数").is_none());
    assert!(try_eval_dev_tool("\u{3000}crc16").is_none());
}
