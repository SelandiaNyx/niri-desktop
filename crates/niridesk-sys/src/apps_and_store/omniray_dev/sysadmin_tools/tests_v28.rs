//! Unit tests for Omni-Ray Offline Toolkit v28 (`fs_codec_tools.rs`):
//! Castagnoli CRC-32C (`crc32c`), Base62 `u128` codec (`b62`), ZeroMQ RFC 32 Z85 codec (`z85`),
//! bare-word anti-hijack invariants, zero raw-text echo, Bidi/control rejection, and Unicode
//! whitespace split safety.

use super::fs_codec_tools::{
    b62_decode_u128, b62_encode_u128, crc32c, eval_b62, eval_crc32c, eval_z85, z85_decode,
    z85_encode,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn crc32c_matches_rfc3720_iscsi_canonical_vectors() {
    assert_eq!(crc32c(b""), 0x0000_0000);
    assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    assert_eq!(crc32c(&[0x00; 32]), 0x8A91_36AA);
    assert_eq!(crc32c(&[0xFF; 32]), 0x62A8_AB43);

    let asc: Vec<u8> = (0u8..=31).collect();
    let desc: Vec<u8> = (0u8..=31).rev().collect();
    assert_eq!(crc32c(&asc), 0x46DD_794E);
    assert_eq!(crc32c(&desc), 0x113F_DB5C);
}

#[test]
fn crc32c_cli_handles_utf8_and_hex_without_raw_echo() {
    for (q, want_out, want_sub, forbidden) in [
        (
            "crc32c 123456789",
            "0xE3069283",
            "CRC-32C · Castagnoli · dec 3808858755 · utf8 · 9 B",
            "123456789",
        ),
        (
            "CRC32C 0x313233343536373839",
            "0xE3069283",
            "CRC-32C · Castagnoli · dec 3808858755 · hex · 9 B",
            "313233",
        ),
        (
            "crc32c 0X0000000000000000000000000000000000000000000000000000000000000000",
            "0x8A9136AA",
            "CRC-32C · Castagnoli · dec 2324772522 · hex · 32 B",
            "000000",
        ),
        (
            "crc32c 0xffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
            "0x62A8AB43",
            "CRC-32C · Castagnoli · dec 1655221059 · hex · 32 B",
            "ffffff",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!(
            (r.primary_output.as_str(), r.subtitle.as_str()),
            (want_out, want_sub)
        );
        assert!(!r.subtitle.contains(forbidden) && r.color.is_none());
    }

    // Boundary: exactly 1024 bytes accepted for both UTF-8 and hex.
    let ok_text = "a".repeat(1024);
    assert!(eval_crc32c(&ok_text).is_some());
    let ok_hex = format!("0x{}", "0a".repeat(1024));
    assert!(eval_crc32c(&ok_hex).is_some());
}

#[test]
fn crc32c_rejects_empty_bad_hex_oversized_and_bidi_controls() {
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
            eval_crc32c(bad).is_none(),
            "expected None for crc32c({bad:?})"
        );
    }
    assert!(eval_crc32c(&"a".repeat(1025)).is_none());
    assert!(eval_crc32c(&format!("0x{}", "ab".repeat(1025))).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_crc32c(&format!("abc{ch}def")).is_none(),
            "reject U+{:04X}",
            ch as u32
        );
        assert!(
            eval_crc32c(&format!("0x12{ch}34")).is_none(),
            "reject hex U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn b62_roundtrips_zero_boundaries_and_u128_max() {
    assert_eq!(b62_encode_u128(0), "0");
    assert_eq!(b62_decode_u128("0"), Some(0));
    assert_eq!(b62_encode_u128(9), "9");
    assert_eq!(b62_encode_u128(10), "A");
    assert_eq!(b62_encode_u128(35), "Z");
    assert_eq!(b62_encode_u128(36), "a");
    assert_eq!(b62_encode_u128(61), "z");
    assert_eq!(b62_encode_u128(62), "10");
    assert_eq!(b62_decode_u128("10"), Some(62));

    let max_b62 = b62_encode_u128(u128::MAX);
    assert_eq!(b62_decode_u128(&max_b62), Some(u128::MAX));

    for v in [
        0u128,
        1,
        61,
        62,
        3844,
        u32::MAX as u128,
        u64::MAX as u128,
        u128::MAX - 1,
        u128::MAX,
    ] {
        let enc = b62_encode_u128(v);
        assert_eq!(b62_decode_u128(&enc), Some(v), "roundtrip failed for {v}");
    }

    // Overflow immediately above u128::MAX must be rejected cleanly.
    assert_eq!(b62_decode_u128("7n42DGM5Tflk9n8mt7Fhc8"), None);
    assert_eq!(b62_decode_u128("zzzzzzzzzzzzzzzzzzzzzzz"), None);
}

#[test]
fn b62_cli_encodes_decodes_and_rejects_bad_inputs() {
    let max_enc = b62_encode_u128(u128::MAX);
    for (q, want_out, want_sub) in [
        ("b62 0", "0", "Base62 · enc · dec 0 · 0x0 · 1 char"),
        ("b62 10", "A", "Base62 · enc · dec 10 · 0xA · 1 char"),
        ("b62 61", "z", "Base62 · enc · dec 61 · 0x3D · 1 char"),
        ("b62 62", "10", "Base62 · enc · dec 62 · 0x3E · 2 chars"),
        ("B62 0x3e", "10", "Base62 · enc · dec 62 · 0x3E · 2 chars"),
        ("b62 dec 10", "62", "Base62 · dec · 0x3E · 2 chars"),
        ("B62 DEC 0", "0", "Base62 · dec · 0x0 · 1 char"),
        (
            "b62 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF",
            max_enc.as_str(),
            "Base62 · enc · dec 340282366920938463463374607431768211455 · 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF · 22 chars",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!(
            (r.primary_output.as_str(), r.subtitle.as_str()),
            (want_out, want_sub)
        );
        assert!(r.color.is_none());
    }

    let r_max_dec = eval_b62(&format!("dec {max_enc}")).expect("u128::MAX dec");
    assert_eq!(
        r_max_dec.primary_output,
        "340282366920938463463374607431768211455"
    );
    assert_eq!(
        r_max_dec.subtitle,
        "Base62 · dec · 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF · 22 chars"
    );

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
        "dec 7n42DGM5Tflk9n8mt7Fhc8",
    ] {
        assert!(eval_b62(bad).is_none(), "expected None for b62({bad:?})");
    }
    assert!(eval_b62(&"9".repeat(129)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_b62(&format!("1{ch}2")).is_none());
        assert!(eval_b62(&format!("dec 1{ch}0")).is_none());
    }
}

#[test]
fn z85_matches_rfc32_canonical_vector_and_boundaries() {
    let rfc_bytes: [u8; 8] = [0x86, 0x4F, 0xD2, 0x6F, 0xB5, 0x59, 0xF7, 0x5B];
    assert_eq!(z85_encode(&rfc_bytes).as_deref(), Some("HelloWorld"));
    assert_eq!(z85_decode("HelloWorld").as_deref(), Some(&rfc_bytes[..]));

    // Zero block and u32::MAX block roundtrip cleanly.
    assert_eq!(z85_encode(&[0, 0, 0, 0]).as_deref(), Some("00000"));
    assert_eq!(z85_decode("00000").as_deref(), Some(&[0u8; 4][..]));
    assert_eq!(z85_encode(&[0xFF; 4]).as_deref(), Some("%nSc0"));
    assert_eq!(z85_decode("%nSc0").as_deref(), Some(&[0xFFu8; 4][..]));

    // u32::MAX + 1 (`%nSc1`) and `#####` (85^5 - 1) must be rejected cleanly.
    assert_eq!(z85_decode("%nSc1"), None);
    assert_eq!(z85_decode("#####"), None);

    // Exact max boundary (1024 bytes <-> 1280 chars) accepted; +4 bytes / +5 chars rejected.
    let ok_raw = vec![0x42u8; 1024];
    let ok_enc = z85_encode(&ok_raw).expect("1024 bytes ok");
    assert_eq!(ok_enc.len(), 1280);
    assert_eq!(z85_decode(&ok_enc), Some(ok_raw));
    assert!(z85_encode(&vec![0x42u8; 1028]).is_none());
    assert!(z85_decode(&"0".repeat(1285)).is_none());
}

#[test]
fn z85_cli_encodes_decodes_and_rejects_bad_inputs() {
    let r_enc = try_eval_dev_tool("z85 enc 0x864FD26FB559F75B").expect("z85 enc hex");
    assert_eq!(r_enc.primary_output, "HelloWorld");
    assert_eq!(r_enc.subtitle, "Z85 · enc · 8 B -> 10 chars · hex");
    assert!(r_enc.color.is_none());

    let r_dec = try_eval_dev_tool("Z85 DEC HelloWorld").expect("z85 dec");
    assert_eq!(r_dec.primary_output, "0x864FD26FB559F75B");
    assert_eq!(r_dec.subtitle, "Z85 · dec · 10 chars -> 8 B · bin");
    assert!(r_dec.color.is_none());

    let r_text = try_eval_dev_tool("z85 enc test").expect("z85 enc text");
    assert_eq!(r_text.subtitle, "Z85 · enc · 4 B -> 5 chars · utf8");
    let r_back = try_eval_dev_tool(&format!("z85 dec {}", r_text.primary_output))
        .expect("z85 dec roundtrip");
    assert_eq!(r_back.primary_output, "0x74657374");
    assert_eq!(r_back.subtitle, "Z85 · dec · 5 chars -> 4 B · utf8");

    // Preserve intentional spaces in text mode (`"a b "` is 4 bytes).
    assert!(try_eval_dev_tool("z85 enc a b ").is_some());

    for bad in [
        "",
        "   ",
        "enc",
        "dec",
        "enc abc",          // 3 bytes (not % 4)
        "enc abcde",        // 5 bytes (not % 4)
        "enc 0x",           // empty hex
        "enc 0x123",        // odd hex
        "enc 0x123456",     // 3 bytes (not % 4)
        "enc 0xGGGGGGGG",   // invalid hex
        "dec Hell",         // 4 chars (not % 5)
        "dec HelloW",       // 6 chars (not % 5)
        "dec Hello World",  // internal whitespace
        "dec \"~`\\",       // chars not in RFC 32 Z85 alphabet
        "dec %nSc1",        // u32 overflow
        "dec #####",        // u32 overflow
        "raw 0x864FD26F",   // unknown subcommand
    ] {
        assert!(eval_z85(bad).is_none(), "expected None for z85({bad:?})");
    }
    assert!(eval_z85(&format!("enc {}", "a".repeat(1028))).is_none());
    assert!(eval_z85(&format!("dec {}", "0".repeat(1285))).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_z85(&format!("enc ab{ch}cd")).is_none());
        assert!(eval_z85(&format!("dec He{ch}lo")).is_none());
    }
}

#[test]
fn v28_anti_hijack_and_unicode_whitespace_never_panic() {
    for bare in [
        "crc32c",
        "b62",
        "z85",
        "CRC32C",
        "B62",
        "Z85",
        "crc32c   ",
        "b62   ",
        "z85   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    assert_eq!(
        try_eval_dev_tool("crc32c\u{3000}123456789")
            .expect("crc32c ws")
            .primary_output,
        "0xE3069283"
    );
    assert_eq!(
        try_eval_dev_tool("b62\u{00A0}dec\u{3000}10")
            .expect("b62 ws")
            .primary_output,
        "62"
    );
    assert_eq!(
        try_eval_dev_tool("z85\u{3000}dec\u{00A0}HelloWorld")
            .expect("z85 ws")
            .primary_output,
        "0x864FD26FB559F75B"
    );
}
