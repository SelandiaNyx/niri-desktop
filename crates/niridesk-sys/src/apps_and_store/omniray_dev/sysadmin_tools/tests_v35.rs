//! Unit tests for Omni-Ray Offline Toolkit v35 (`transposition_cipher_tools.rs`):
//! 5x5 Playfair digraph cipher (`playfair`), lossless UTF-8 Rail Fence cipher (`railfence`),
//! 5x5 Tap Code (`tapcode`), bare-word anti-hijack invariants, zero raw key/text echo,
//! 512-char caps, and Bidi/control/`\u{00A0}` rejection.

use super::transposition_cipher_tools::{
    eval_playfair, eval_railfence, eval_tapcode, playfair_transform, railfence_transform,
    tapcode_decode, tapcode_encode,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\u{00A0}', '\n', '\r',
    '\t',
];

#[test]
fn playfair_matches_textbook_vectors_fillers_and_rejects_invalid() {
    let enc = try_eval_dev_tool("playfair MONARCHY INSTRUMENTS").expect("playfair implicit enc");
    assert_eq!(enc.primary_output, "GA TL MZ CL RQ XA");
    assert_eq!(enc.subtitle, "Playfair · enc · 6 pairs");
    assert!(!enc.subtitle.contains("MONARCHY"));
    assert!(!enc.subtitle.contains("INSTRUMENTS"));
    assert!(enc.color.is_none());

    let enc_alias =
        try_eval_dev_tool("PLAYFAIR ENCODE mon-arch!y instruments").expect("playfair encode alias");
    assert_eq!(enc_alias.primary_output, "GA TL MZ CL RQ XA");
    assert_eq!(enc_alias.subtitle, "Playfair · enc · 6 pairs");

    let dec =
        try_eval_dev_tool("playfair dec monarchy GA TL MZ CL RQ XA").expect("playfair dec");
    assert_eq!(dec.primary_output, "IN ST RU ME NT SX");
    assert_eq!(dec.subtitle, "Playfair · dec · 6 pairs");
    assert!(!dec.subtitle.contains("monarchy"));
    assert!(!dec.subtitle.contains("GA"));

    let dec_alias =
        try_eval_dev_tool("playfair decode monarchy GATLMZCLRQXA").expect("playfair decode alias");
    assert_eq!(dec_alias.primary_output, "IN ST RU ME NT SX");

    // Duplicate letter filler 'X', duplicate 'X' / trailing 'X' filler 'Q', and J->I mapping.
    let single = try_eval_dev_tool("playfair key A").expect("single char");
    assert_eq!(single.subtitle, "Playfair · enc · 1 pair");
    let (enc_x, n_x) = playfair_transform("MONARCHY", "X", false).expect("enc X");
    assert_eq!(n_x, 1);
    let (dec_x, _) = playfair_transform("MONARCHY", &enc_x, true).expect("dec X");
    assert_eq!(dec_x, "XQ");

    let (enc_xx, n_xx) = playfair_transform("MONARCHY", "XX", false).expect("enc XX");
    assert_eq!(n_xx, 2);
    let (dec_xx, _) = playfair_transform("MONARCHY", &enc_xx, true).expect("dec XX");
    assert_eq!(dec_xx, "XQ XQ");

    let (enc_j, _) = playfair_transform("JUMP", "JELLY", false).expect("enc JELLY");
    let (enc_i, _) = playfair_transform("IUMP", "IELLY", false).expect("enc IELLY");
    assert_eq!(enc_j, enc_i);
    let (dec_j, _) = playfair_transform("JUMP", &enc_j, true).expect("dec JELLY");
    assert_eq!(dec_j, "IE LX LY");

    // Exact 512-char boundary accepted; 513 rejected.
    assert!(playfair_transform(&"k".repeat(512), &"a".repeat(512), false).is_some());
    assert!(playfair_transform(&"k".repeat(513), "ab", false).is_none());
    assert!(playfair_transform("key", &"a".repeat(513), false).is_none());

    for bad in [
        "",
        "   ",
        "enc",
        "enc key",
        "dec key",
        "1234 hello",
        "key hello1",
        "key café",
        "key hello!",
        "dec key ABC",
        "dec key A",
        "key a\u{00A0}b",
    ] {
        assert!(eval_playfair(bad).is_none(), "expected None for playfair({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_playfair(&format!("k{ch}ey hello")).is_none());
        assert!(eval_playfair(&format!("key he{ch}llo")).is_none());
    }
}

#[test]
fn railfence_round_trips_utf8_and_validates_rails() {
    let enc =
        try_eval_dev_tool("railfence 3 WEAREDISCOVEREDFLEEATONCE").expect("railfence implicit enc");
    assert_eq!(enc.primary_output, "WECRLTEERDSOEEFEAOCAIVDEN");
    assert_eq!(enc.subtitle, "RailFence · enc · 3 rails · 25 chars");
    assert!(!enc.subtitle.contains("WEAREDISCOVEREDFLEEATONCE"));
    assert!(enc.color.is_none());

    let enc_alias = try_eval_dev_tool("RAILFENCE ENCODE 3 WEAREDISCOVEREDFLEEATONCE")
        .expect("railfence encode alias");
    assert_eq!(enc_alias.primary_output, "WECRLTEERDSOEEFEAOCAIVDEN");

    let dec = try_eval_dev_tool("railfence dec 3 WECRLTEERDSOEEFEAOCAIVDEN").expect("railfence dec");
    assert_eq!(dec.primary_output, "WEAREDISCOVEREDFLEEATONCE");
    assert_eq!(dec.subtitle, "RailFence · dec · 3 rails · 25 chars");
    assert!(!dec.subtitle.contains("WECRLTE"));

    let dec_alias =
        try_eval_dev_tool("railfence decode 3 WECRLTEERDSOEEFEAOCAIVDEN").expect("decode alias");
    assert_eq!(dec_alias.primary_output, "WEAREDISCOVEREDFLEEATONCE");

    // Singular char count and rails boundary 2..=16.
    let one = try_eval_dev_tool("railfence 4 Z").expect("single char");
    assert_eq!(one.primary_output, "Z");
    assert_eq!(one.subtitle, "RailFence · enc · 4 rails · 1 char");

    // Lossless UTF-8 round-trip (CJK + emoji + ASCII spaces) across rails 2..=16.
    let sample = "你好 Rust 世界 🦀 ok!";
    for rails in 2..=16 {
        let (cipher, n1) = railfence_transform(rails, sample, false).expect("rf enc utf8");
        let (plain, n2) = railfence_transform(rails, &cipher, true).expect("rf dec utf8");
        assert_eq!(plain, sample, "rails={rails}");
        assert_eq!(n1, n2);
        assert_eq!(n1, sample.chars().count());
    }

    // Exact 512-char boundary (including 4-byte emoji) accepted; 513 rejected.
    let emoji_512 = "🚀".repeat(512);
    let (e_enc, e_len) = railfence_transform(5, &emoji_512, false).expect("512 emoji enc");
    assert_eq!(e_len, 512);
    assert_eq!(railfence_transform(5, &e_enc, true).expect("512 emoji dec").0, emoji_512);
    assert!(railfence_transform(5, &"a".repeat(513), false).is_none());

    for bad in [
        "",
        "   ",
        "3",
        "3   ",
        "enc 3",
        "dec 3",
        "0 hello",
        "1 hello",
        "17 hello",
        "+3 hello",
        "-3 hello",
        "abc hello",
        "3\u{00A0}hello",
        "enc 3 hi\u{00A0}ok",
    ] {
        assert!(eval_railfence(bad).is_none(), "expected None for railfence({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_railfence(&format!("3 he{ch}llo")).is_none());
    }
}

#[test]
fn tapcode_enc_dec_supports_c_equals_k_words_and_compact_tokens() {
    let enc = try_eval_dev_tool("tapcode HI CK").expect("tapcode implicit enc");
    assert_eq!(enc.primary_output, "2,3 2,4 / 1,3 1,3");
    assert_eq!(enc.subtitle, "TapCode · enc · 4 taps");
    assert!(!enc.subtitle.contains("HI"));
    assert!(!enc.subtitle.contains("CK"));
    assert!(enc.color.is_none());

    let enc_alias = try_eval_dev_tool("TAPCODE ENCODE water").expect("tapcode encode alias");
    assert_eq!(enc_alias.primary_output, "5,2 1,1 4,4 1,5 4,2");
    assert_eq!(enc_alias.subtitle, "TapCode · enc · 5 taps");

    let one_enc = try_eval_dev_tool("tapcode k").expect("single tap");
    assert_eq!(one_enc.primary_output, "1,3");
    assert_eq!(one_enc.subtitle, "TapCode · enc · 1 tap");

    let dec = try_eval_dev_tool("tapcode dec 2,3 2,4 / 1,3 1,3").expect("tapcode dec");
    assert_eq!(dec.primary_output, "HI CC");
    assert_eq!(dec.subtitle, "TapCode · dec · 4 letters");
    assert!(!dec.subtitle.contains("2,3"));

    let dec_compact =
        try_eval_dev_tool("tapcode decode 23 24 / 13 1,3").expect("tapcode compact decode");
    assert_eq!(dec_compact.primary_output, "HI CC");
    assert_eq!(dec_compact.subtitle, "TapCode · dec · 4 letters");

    let one_dec = try_eval_dev_tool("tapcode dec 1,3").expect("single letter dec");
    assert_eq!(one_dec.primary_output, "C");
    assert_eq!(one_dec.subtitle, "TapCode · dec · 1 letter");

    // Full alphabet round-trip verifies K merges into C (1,3) and L starts row 3 (3,1).
    let alpha = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let (encoded, taps) = tapcode_encode(alpha).expect("enc alpha");
    assert_eq!(taps, 26);
    let (decoded, letters) = tapcode_decode(&encoded).expect("dec alpha");
    assert_eq!(letters, 26);
    assert_eq!(decoded, "ABCDEFGHIJCLMNOPQRSTUVWXYZ");

    // Exact 512-char boundaries.
    assert!(tapcode_encode(&"a".repeat(512)).is_some());
    assert!(tapcode_encode(&"a".repeat(513)).is_none());
    let dec_512 = "11 ".repeat(170) + "11"; // 512 chars
    assert_eq!(dec_512.chars().count(), 512);
    assert_eq!(tapcode_decode(&dec_512).expect("512 dec").1, 171);
    assert!(tapcode_decode(&format!("{dec_512} ")).is_none());

    for bad in [
        "",
        "   ",
        "enc",
        "encode",
        "dec",
        "decode",
        "enc hi1",
        "enc hi!",
        "enc café",
        "dec /",
        "dec 0,1",
        "dec 6,1",
        "dec 1,0",
        "dec 1,6",
        "dec 1",
        "dec 1,2,3",
        "dec 123",
        "dec ab",
        "enc a\u{00A0}b",
        "dec 1,1\u{00A0}1,2",
    ] {
        assert!(eval_tapcode(bad).is_none(), "expected None for tapcode({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_tapcode(&format!("enc he{ch}llo")).is_none());
        assert!(eval_tapcode(&format!("dec 1,1{ch}1,2")).is_none());
    }
}

#[test]
fn v35_anti_hijack_and_unicode_whitespace_safety() {
    for bare in [
        "playfair",
        "railfence",
        "tapcode",
        "PLAYFAIR",
        "RAILFENCE",
        "TAPCODE",
        "playfair   ",
        "railfence   ",
        "tapcode   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    assert_eq!(
        try_eval_dev_tool("playfair\u{3000}MONARCHY\u{3000}INSTRUMENTS")
            .expect("playfair ideographic ws")
            .primary_output,
        "GA TL MZ CL RQ XA"
    );
    assert_eq!(
        try_eval_dev_tool("railfence\u{3000}3\u{3000}HELLO")
            .expect("railfence ideographic ws")
            .primary_output,
        "HOELL"
    );
    assert_eq!(
        try_eval_dev_tool("tapcode\u{3000}enc\u{3000}AC")
            .expect("tapcode ideographic ws")
            .primary_output,
        "1,1 1,3"
    );
}
