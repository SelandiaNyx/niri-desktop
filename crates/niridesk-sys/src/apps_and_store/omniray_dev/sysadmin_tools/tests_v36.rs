//! Unit tests for Omni-Ray Offline Toolkit v36 (`mono_poly_cipher_tools.rs`):
//! involutive ASCII ROT47 (`rot47`), Affine mod-26 cipher (`affine`), reciprocal Beaufort cipher
//! (`beaufort`), bare-word anti-hijack invariants, zero raw key/text echo, exact length caps,
//! and Bidi/control/`\u{00A0}` rejection.

use super::mono_poly_cipher_tools::{
    affine_transform, beaufort_transform, eval_affine, eval_beaufort, eval_rot47, rot47_transform,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\u{00A0}', '\n', '\r',
    '\t',
];

const COPRIME_26: &[u8] = &[1, 3, 5, 7, 9, 11, 15, 17, 19, 21, 23, 25];

#[test]
fn rot47_is_involutive_preserves_space_and_rejects_disallowed_input() {
    let sample = "The Quick Brown Fox Jumps Over The Lazy Dog.";
    let enc = try_eval_dev_tool(&format!("rot47 {sample}")).expect("rot47 enc");
    assert_eq!(
        enc.primary_output,
        "%96 \"F:4< qC@H? u@I yF>AD ~G6C %96 {2KJ s@8]"
    );
    assert_eq!(enc.subtitle, "ROT47 · 44 chars");
    assert!(!enc.subtitle.contains("Quick"));
    assert!(!enc.subtitle.contains("Dog"));
    assert!(enc.color.is_none());

    let dec =
        try_eval_dev_tool(&format!("ROT47 {}", enc.primary_output)).expect("rot47 involutive dec");
    assert_eq!(dec.primary_output, sample);
    assert_eq!(dec.subtitle, "ROT47 · 44 chars");

    // Full printable ASCII range 33..=126 round-trips exactly with space preserved.
    let all_ascii: String = (32u8..=126u8).map(char::from).collect();
    let (r1, n1) = rot47_transform(&all_ascii).expect("all printable ascii enc");
    assert_eq!(n1, 95);
    assert_eq!(r1.as_bytes()[0], b' ');
    assert_eq!(r1.as_bytes()[1], b'P'); // '!' (33) -> 'P' (80)
    let (r2, n2) = rot47_transform(&r1).expect("all printable ascii dec");
    assert_eq!(n2, 95);
    assert_eq!(r2, all_ascii);

    // Singular char count.
    let one = try_eval_dev_tool("rot47 !").expect("rot47 single");
    assert_eq!(one.primary_output, "P");
    assert_eq!(one.subtitle, "ROT47 · 1 char");

    // Exact 512-char boundary accepted; 513 rejected.
    let exact_512 = "a!".repeat(256);
    assert_eq!(exact_512.len(), 512);
    assert_eq!(rot47_transform(&exact_512).expect("512 ok").1, 512);
    assert!(rot47_transform(&format!("{exact_512}x")).is_none());

    for bad in ["", "   ", "café", "你好", "a\u{00A0}b", "a\u{3000}b", "hello\u{00A0}"] {
        assert!(eval_rot47(bad).is_none(), "expected None for eval_rot47({bad:?})");
    }
    assert!(try_eval_dev_tool("rot47 hello\u{00A0}").is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_rot47(&format!("ab{ch}cd")).is_none());
        assert!(eval_rot47(&format!("abcd{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("rot47 ab{ch}cd")).is_none());
    }
}

#[test]
fn affine_matches_vectors_validates_coprime_keys_and_round_trips() {
    let enc = try_eval_dev_tool("affine 5:8 AFFINE CIPHER").expect("affine implicit enc");
    assert_eq!(enc.primary_output, "IHHWVC SWFRCP");
    assert_eq!(enc.subtitle, "Affine · enc · a=5 b=8 · 12 letters");
    assert!(!enc.subtitle.contains("AFFINE"));
    assert!(!enc.subtitle.contains("CIPHER"));
    assert!(enc.color.is_none());

    let enc_alias =
        try_eval_dev_tool("AFFINE ENCODE 5:8 Affine Cipher! #42").expect("affine encode alias");
    assert_eq!(enc_alias.primary_output, "Ihhwvc Swfrcp! #42");
    assert_eq!(enc_alias.subtitle, "Affine · enc · a=5 b=8 · 12 letters");

    let enc_short = try_eval_dev_tool("affine enc 5:8 A").expect("affine single enc");
    assert_eq!(enc_short.primary_output, "I");
    assert_eq!(enc_short.subtitle, "Affine · enc · a=5 b=8 · 1 letter");

    let dec = try_eval_dev_tool("affine dec 5:8 IHHWVC SWFRCP").expect("affine dec");
    assert_eq!(dec.primary_output, "AFFINE CIPHER");
    assert_eq!(dec.subtitle, "Affine · dec · a=5 b=8 · 12 letters");
    assert!(!dec.subtitle.contains("IHHWVC"));

    let dec_alias =
        try_eval_dev_tool("affine decode 5:8 Ihhwvc Swfrcp! #42").expect("affine decode alias");
    assert_eq!(dec_alias.primary_output, "Affine Cipher! #42");
    assert_eq!(dec_alias.subtitle, "Affine · dec · a=5 b=8 · 12 letters");

    // Exhaustive round-trip across every valid coprime a and b in 0..=25.
    let mixed = "Az By Cx! 09 — café";
    for &a in COPRIME_26 {
        for b in 0u8..=25u8 {
            let (ct, n1) = affine_transform(a, b, mixed, false).expect("affine enc");
            let (pt, n2) = affine_transform(a, b, &ct, true).expect("affine dec");
            assert_eq!(pt, mixed, "a={a} b={b}");
            assert_eq!(n1, n2);
            assert_eq!(n1, 9);
        }
    }

    // Exact 512-char boundary (including multi-byte UTF-8) accepted; 513 rejected.
    let text_512 = format!("a{}", "é".repeat(511));
    assert_eq!(text_512.chars().count(), 512);
    assert_eq!(affine_transform(5, 8, &text_512, false).expect("512 ok").1, 1);
    assert!(affine_transform(5, 8, &format!("{text_512}b"), false).is_none());

    for bad in [
        "",
        "   ",
        "5:8",
        "5:8   ",
        "enc 5:8",
        "dec 5:8",
        "0:8 hello",
        "2:8 hello",
        "4:8 hello",
        "13:8 hello",
        "26:8 hello",
        "27:8 hello",
        "+5:8 hello",
        "5:+8 hello",
        "-5:8 hello",
        "5:-1 hello",
        "5:26 hello",
        "5:8:1 hello",
        "5 hello",
        ":8 hello",
        "5: hello",
        "5:8 12345!!!",
        "5:8 你好",
        "5:8 éé",
        "5:8 he\u{00A0}llo",
        "5:8 hello\u{00A0}",
    ] {
        assert!(eval_affine(bad).is_none(), "expected None for eval_affine({bad:?})");
    }
    assert!(try_eval_dev_tool("affine 5:8 hello\u{00A0}").is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_affine(&format!("5:8 he{ch}llo")).is_none());
        assert!(eval_affine(&format!("5:8 hello{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("affine 5:8 he{ch}llo")).is_none());
    }
}

#[test]
fn beaufort_is_reciprocal_preserves_case_and_enforces_bounds() {
    let enc = try_eval_dev_tool("beaufort LEMON ATTACKATDAWN").expect("beaufort enc");
    assert_eq!(enc.primary_output, "LLTOLBETLNPR");
    assert_eq!(enc.subtitle, "Beaufort · 12 letters · key 5 letters");
    assert!(!enc.subtitle.contains("LEMON"));
    assert!(!enc.subtitle.contains("ATTACK"));
    assert!(enc.color.is_none());

    let dec = try_eval_dev_tool("BEAUFORT lemon LLTOLBETLNPR").expect("beaufort reciprocal dec");
    assert_eq!(dec.primary_output, "ATTACKATDAWN");
    assert_eq!(dec.subtitle, "Beaufort · 12 letters · key 5 letters");

    // Case preservation, non-alpha passthrough, and key index advances only on ASCII letters.
    let mixed = "Attack at Dawn! #1";
    let (ct, n1) = beaufort_transform("LEMON", mixed).expect("beaufort mixed enc");
    let (pt, n2) = beaufort_transform("lemon", &ct).expect("beaufort mixed dec");
    assert_eq!(ct, "Lltolb et Lnpr! #1");
    assert_eq!(pt, mixed);
    assert_eq!(n1, 12);
    assert_eq!(n2, 12);

    // Singular letter counts for text and key.
    let one = try_eval_dev_tool("beaufort A a").expect("beaufort singular");
    assert_eq!(one.primary_output, "a");
    assert_eq!(one.subtitle, "Beaufort · 1 letter · key 1 letter");

    // Exact key cap (64) and text cap (512); 65 and 513 rejected.
    let key_64 = "K".repeat(64);
    let key_65 = "K".repeat(65);
    assert!(beaufort_transform(&key_64, "Hello").is_some());
    assert!(beaufort_transform(&key_65, "Hello").is_none());
    let text_512 = "z".repeat(512);
    assert_eq!(beaufort_transform("KEY", &text_512).expect("512 ok").1, 512);
    assert!(beaufort_transform("KEY", &format!("{text_512}z")).is_none());

    for bad in [
        "",
        "   ",
        "LEMON",
        "LEMON   ",
        "123 hello",
        "key1 hello",
        "k-y hello",
        "LEMON 12345!!!",
        "LEMON 你好",
        "LEMON éé",
        "LEMON he\u{00A0}llo",
        "LE\u{00A0}MON hello",
        "LEMON hello\u{00A0}",
    ] {
        assert!(eval_beaufort(bad).is_none(), "expected None for eval_beaufort({bad:?})");
    }
    assert!(try_eval_dev_tool("beaufort LEMON hello\u{00A0}").is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_beaufort(&format!("L{ch}EMON hello")).is_none());
        assert!(eval_beaufort(&format!("LEMON he{ch}llo")).is_none());
        assert!(eval_beaufort(&format!("LEMON hello{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("beaufort LEMON he{ch}llo")).is_none());
    }
}

#[test]
fn v36_anti_hijack_and_unicode_whitespace_safety() {
    for bare in [
        "rot47",
        "affine",
        "beaufort",
        "ROT47",
        "AFFINE",
        "BEAUFORT",
        "rot47   ",
        "affine   ",
        "beaufort   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    assert_eq!(
        try_eval_dev_tool("rot47\u{3000}!")
            .expect("rot47 ideographic ws")
            .primary_output,
        "P"
    );
    assert_eq!(
        try_eval_dev_tool("affine\u{3000}5:8\u{3000}AFFINE")
            .expect("affine ideographic ws")
            .primary_output,
        "IHHWVC"
    );
    assert_eq!(
        try_eval_dev_tool("beaufort\u{3000}LEMON\u{3000}ATTACKATDAWN")
            .expect("beaufort ideographic ws")
            .primary_output,
        "LLTOLBETLNPR"
    );
}
