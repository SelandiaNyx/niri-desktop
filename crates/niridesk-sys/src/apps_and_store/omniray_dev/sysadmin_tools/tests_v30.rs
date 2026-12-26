//! Unit tests for Omni-Ray Offline Toolkit v30 (`wire_geo_tools.rs`):
//! Consistent Overhead Byte Stuffing (`cobs`), base32 Geohash (`geohash`), basE91 (`b91`),
//! bare-word anti-hijack invariants, zero raw-text echo, Bidi/control rejection, and Unicode
//! whitespace split safety.

use super::wire_geo_tools::{
    b91_decode, b91_encode, cobs_decode, cobs_encode, eval_b91, eval_cobs, eval_geohash,
    geohash_decode, geohash_encode,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn cobs_matches_canonical_cheshire_baker_vectors() {
    let vectors: &[(&[u8], &[u8])] = &[
        (&[0x00], &[0x01, 0x01]),
        (&[0x00, 0x00], &[0x01, 0x01, 0x01]),
        (&[0x11, 0x22, 0x00, 0x33], &[0x03, 0x11, 0x22, 0x02, 0x33]),
        (&[0x11, 0x22, 0x33, 0x44], &[0x05, 0x11, 0x22, 0x33, 0x44]),
    ];
    for &(raw, expected) in vectors {
        let enc = cobs_encode(raw).expect("cobs_encode");
        assert_eq!(enc.as_slice(), expected, "encode mismatch for {raw:?}");
        assert_eq!(cobs_decode(&enc).as_deref(), Some(raw));
    }

    // 254 non-zero bytes encode to 255 bytes (no redundant trailing 0x01).
    let run_254: Vec<u8> = (1u8..=254).collect();
    let enc_254 = cobs_encode(&run_254).expect("enc 254");
    assert_eq!(enc_254.len(), 255);
    assert_eq!(enc_254[0], 0xFF);
    assert_eq!(&enc_254[1..], run_254.as_slice());
    assert_eq!(cobs_decode(&enc_254), Some(run_254.clone()));

    // 255 bytes ending in 0x00 emit [0xFF, 254B, 0x01, 0x01] (257 bytes).
    let mut run_254_zero = run_254.clone();
    run_254_zero.push(0x00);
    let enc_254_zero = cobs_encode(&run_254_zero).expect("enc 254+0");
    assert_eq!(enc_254_zero.len(), 257);
    assert_eq!(enc_254_zero[255], 0x01);
    assert_eq!(enc_254_zero[256], 0x01);
    assert_eq!(cobs_decode(&enc_254_zero), Some(run_254_zero));

    // Max boundary: 512 bytes roundtrip; 513 bytes rejected.
    let raw_512 = vec![0xAAu8; 512];
    let enc_512 = cobs_encode(&raw_512).expect("enc 512");
    assert_eq!(enc_512.len(), 515);
    assert_eq!(cobs_decode(&enc_512), Some(raw_512));
    assert_eq!(cobs_encode(&vec![0xAAu8; 513]), None);

    // Reject empty, embedded 0x00, truncated runs, and decoded length > 512.
    assert_eq!(cobs_decode(&[]), None);
    assert_eq!(cobs_decode(&[0x00]), None);
    assert_eq!(cobs_decode(&[0x01, 0x00]), None);
    assert_eq!(cobs_decode(&[0x03, 0x11, 0x00]), None);
    assert_eq!(cobs_decode(&[0x03, 0x11]), None);
    assert_eq!(cobs_decode(&[0x05, 0x11, 0x22, 0x33]), None);
    assert_eq!(cobs_decode(&[0x02, 0x11, 0x22]), None);
    let mut excess = vec![0xFFu8; 255];
    excess.extend_from_slice(&vec![0xFFu8; 255]);
    excess.extend_from_slice(&[0x06, 1, 2, 3, 4, 5]);
    assert_eq!(cobs_decode(&excess), None);
}

#[test]
fn cobs_cli_handles_hex_text_and_zero_raw_echo() {
    for (q, want_out, want_sub, forbidden) in [
        (
            "cobs enc 0x00",
            "0x0101",
            "COBS · enc · 1 B -> 2 B · hex",
            "0x00",
        ),
        (
            "cobs enc 0x0000",
            "0x010101",
            "COBS · enc · 2 B -> 3 B · hex",
            "0x0000",
        ),
        (
            "COBS ENC 0x11220033",
            "0x0311220233",
            "COBS · enc · 4 B -> 5 B · hex",
            "11220033",
        ),
        (
            "cobs enc 0X11223344",
            "0x0511223344",
            "COBS · enc · 4 B -> 5 B · hex",
            "11223344",
        ),
        (
            "cobs enc hello",
            "0x0668656C6C6F",
            "COBS · enc · 5 B -> 6 B · utf8",
            "hello",
        ),
        (
            "cobs dec 0x0311220233",
            "0x11220033",
            "COBS · dec · 5 B -> 4 B · bin",
            "031122",
        ),
        (
            "COBS DEC 0x0668656C6C6F",
            "0x68656C6C6F",
            "COBS · dec · 6 B -> 5 B · utf8",
            "hello",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!(
            (r.primary_output.as_str(), r.subtitle.as_str()),
            (want_out, want_sub)
        );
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
        "dec 0101",
        "dec 0x",
        "dec 0x1",
        "dec 0x00",
        "dec 0x01",
        "dec 0x0311",
        "dec 0x031100",
        "dec 0x0101 0x01",
        "raw 0x0101",
    ] {
        assert!(eval_cobs(bad).is_none(), "expected None for cobs({bad:?})");
    }
    assert!(eval_cobs(&format!("enc {}", "a".repeat(513))).is_none());
    assert!(eval_cobs(&format!("enc 0x{}", "aa".repeat(513))).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_cobs(&format!("enc a{ch}b")).is_none());
        assert!(eval_cobs(&format!("dec 0x0311{ch}22")).is_none());
    }
}

#[test]
fn geohash_matches_canonical_vector_and_roundtrips_bounds() {
    assert_eq!(
        geohash_encode(57.64911, 10.40744, 11).as_deref(),
        Some("u4pruydqqvj")
    );
    assert_eq!(
        geohash_encode(57.64911, 10.40744, 7).as_deref(),
        Some("u4pruyd")
    );
    assert_eq!(geohash_encode(0.0, 0.0, 7).as_deref(), Some("s000000"));
    assert_eq!(
        geohash_encode(-90.0, -180.0, 6).as_deref(),
        Some("000000")
    );
    assert_eq!(geohash_encode(90.0, 180.0, 6).as_deref(), Some("zzzzzz"));

    let b = geohash_decode("u4pruydqqvj").expect("decode");
    assert_eq!(b.precision, 11);
    assert!((b.lat - 57.64911).abs() < 1e-5);
    assert!((b.lon - 10.40744).abs() < 1e-5);
    assert!(b.lat_min <= b.lat && b.lat <= b.lat_max);
    assert!(b.lon_min <= b.lon && b.lon <= b.lon_max);
    assert_eq!(geohash_decode("U4PRUYDQQVJ"), Some(b));

    for bad_coord in [
        (90.0001, 0.0, 7),
        (-90.0001, 0.0, 7),
        (0.0, 180.0001, 7),
        (0.0, -180.0001, 7),
        (f64::NAN, 0.0, 7),
        (0.0, f64::INFINITY, 7),
        (0.0, 0.0, 0),
        (0.0, 0.0, 13),
    ] {
        assert_eq!(geohash_encode(bad_coord.0, bad_coord.1, bad_coord.2), None);
    }

    for bad_hash in ["", "a", "i", "l", "o", "u4pruydqqvj12", "u4p!"] {
        assert_eq!(geohash_decode(bad_hash), None, "hash={bad_hash:?}");
    }
}

#[test]
fn geohash_cli_encodes_decodes_and_rejects_bad_inputs() {
    let enc_default = try_eval_dev_tool("geohash 57.64911,10.40744").expect("default p7");
    assert_eq!(enc_default.primary_output, "u4pruyd");
    assert_eq!(
        enc_default.subtitle,
        "Geohash · enc · p7 · 57.64911,10.40744"
    );

    for q in [
        "geohash 57.64911,10.40744 11",
        "geohash 57.64911, 10.40744 prec=11",
        "GEOHASH 57.64911,10.40744 PREC=11",
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!(r.primary_output, "u4pruydqqvj");
        assert_eq!(r.subtitle, "Geohash · enc · p11 · 57.64911,10.40744");
        assert!(r.color.is_none());
    }

    let dec = try_eval_dev_tool("geohash dec u4pruydqqvj").expect("dec");
    assert_eq!(dec.primary_output, "57.649111,10.407440");
    assert!(dec.subtitle.starts_with("Geohash · dec · p11 · lat ["));
    assert!(dec.subtitle.contains("] · lon ["));
    assert!(dec.color.is_none());

    for bad in [
        "",
        "   ",
        "57.64911",
        "57.64911,",
        ",10.40744",
        "57.64911,10.40744,1",
        "57.64911,10.40744 0",
        "57.64911,10.40744 13",
        "57.64911,10.40744 -1",
        "57.64911,10.40744 11 12",
        "57.64911,10.40744 prec=0",
        "57.64911,10.40744 prec=abc",
        "91,0",
        "-91,0",
        "0,181",
        "0,-181",
        "nan,0",
        "inf,0",
        "1e2,0",
        "dec",
        "dec   ",
        "dec a",
        "dec u4p u4p",
        "dec u4pruydqqvj12",
    ] {
        assert!(
            eval_geohash(bad).is_none(),
            "expected None for geohash({bad:?})"
        );
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_geohash(&format!("57.6{ch}4,10.4")).is_none());
        assert!(eval_geohash(&format!("dec u4p{ch}ruyd")).is_none());
    }
}

#[test]
fn b91_matches_canonical_vector_and_roundtrips_binary_boundaries() {
    assert_eq!(b91_encode(b"test").as_deref(), Some("fPNKd"));
    assert_eq!(b91_decode("fPNKd").as_deref(), Some(b"test".as_slice()));
    assert_eq!(b91_encode(b"A").as_deref(), Some("%A"));
    assert_eq!(b91_decode("%A").as_deref(), Some(b"A".as_slice()));
    assert_eq!(b91_encode(b"hello").as_deref(), Some("TPwJh>A"));
    assert_eq!(b91_decode("TPwJh>A").as_deref(), Some(b"hello".as_slice()));

    // Exhaustive roundtrip across zero, 0xFF, 0x59 (v > 88 stress), and all byte values up to 512 B.
    let all_bytes: Vec<u8> = (0u8..=255).collect();
    let enc_all = b91_encode(&all_bytes).expect("enc 256");
    assert_eq!(b91_decode(&enc_all), Some(all_bytes));

    for fill in [0x00u8, 0x59u8, 0xFFu8] {
        let buf = vec![fill; 512];
        let enc = b91_encode(&buf).expect("enc 512");
        assert!(enc.len() <= 640);
        assert_eq!(b91_decode(&enc), Some(buf));
    }
    assert_eq!(b91_encode(&vec![0x42u8; 513]), None);

    // Reject empty, oversized, and excluded ASCII chars (`-`, `'`, `\`, space).
    for bad in ["", "-", "'", "\\", "a b", "fPNK\n"] {
        assert_eq!(b91_decode(bad), None, "b91_decode({bad:?})");
    }
    assert_eq!(b91_decode(&"A".repeat(641)), None);
    // Decodes to 513 bytes (exceeds MAX_B91_RAW_BYTES).
    assert_eq!(b91_decode(&"A".repeat(587)), None);
}

#[test]
fn b91_cli_handles_text_hex_and_zero_raw_echo() {
    for (q, want_out, want_sub, forbidden) in [
        (
            "b91 enc test",
            "fPNKd",
            "basE91 · enc · 4 B -> 5 chars · utf8",
            "test",
        ),
        (
            "B91 ENC 0x74657374",
            "fPNKd",
            "basE91 · enc · 4 B -> 5 chars · hex",
            "74657374",
        ),
        (
            "b91 dec fPNKd",
            "0x74657374",
            "basE91 · dec · 5 chars -> 4 B · utf8",
            "test",
        ),
        (
            "b91 dec AA",
            "0x00",
            "basE91 · dec · 2 chars -> 1 B · bin",
            "AA",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!(
            (r.primary_output.as_str(), r.subtitle.as_str()),
            (want_out, want_sub)
        );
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
        "enc 0xZZ",
        "dec",
        "dec   ",
        "dec -abc",
        "dec fP NKd",
        "raw test",
    ] {
        assert!(eval_b91(bad).is_none(), "expected None for b91({bad:?})");
    }
    assert!(eval_b91(&format!("enc {}", "a".repeat(513))).is_none());
    assert!(eval_b91(&format!("enc 0x{}", "61".repeat(513))).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_b91(&format!("enc te{ch}st")).is_none());
        assert!(eval_b91(&format!("dec fP{ch}NKd")).is_none());
    }
}

#[test]
fn v30_anti_hijack_and_unicode_whitespace_never_panic() {
    for bare in [
        "cobs",
        "geohash",
        "b91",
        "COBS",
        "GEOHASH",
        "B91",
        "cobs   ",
        "geohash   ",
        "b91   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    assert_eq!(
        try_eval_dev_tool("cobs\u{3000}dec\u{00A0}0x0311220233")
            .expect("cobs ws")
            .primary_output,
        "0x11220033"
    );
    assert_eq!(
        try_eval_dev_tool("geohash\u{3000}57.64911,10.40744\u{00A0}11")
            .expect("geohash ws")
            .primary_output,
        "u4pruydqqvj"
    );
    assert_eq!(
        try_eval_dev_tool("b91\u{00A0}enc\u{3000}test")
            .expect("b91 ws")
            .primary_output,
        "fPNKd"
    );
}
