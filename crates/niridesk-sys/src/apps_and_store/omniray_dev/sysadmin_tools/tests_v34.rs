//! Unit tests for Omni-Ray Offline Toolkit v34 (`classical_cipher_tools.rs`):
//! ASCII Atbash mirror cipher (`atbash`), classical Vigenere cipher (`vigenere`), standard
//! 26-letter 5-bit A/B Baconian cipher (`bacon`), bare-word anti-hijack invariants, zero raw
//! key/text echo, Bidi/control rejection, and Unicode whitespace split safety.

use super::classical_cipher_tools::{
    atbash_transform, bacon_decode, bacon_encode, eval_atbash, eval_bacon, eval_vigenere,
    vigenere_transform,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn atbash_mirrors_ascii_preserves_case_and_rejects_invalid() {
    let one = try_eval_dev_tool("atbash A").expect("atbash A");
    assert_eq!(one.primary_output, "Z");
    assert_eq!(one.subtitle, "Atbash · 1 letter");
    assert!(one.color.is_none());

    let hello = try_eval_dev_tool("ATBASH Hello, World! 2026").expect("atbash Hello World");
    assert_eq!(hello.primary_output, "Svool, Dliow! 2026");
    assert_eq!(hello.subtitle, "Atbash · 10 letters");
    assert!(!hello.subtitle.contains("Hello"));
    assert!(!hello.subtitle.contains("2026"));
    assert!(hello.color.is_none());

    // Involution across full uppercase + lowercase ASCII alphabet.
    let alpha = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let (enc, count) = atbash_transform(alpha).expect("alpha encode");
    assert_eq!(count, 52);
    assert_eq!(enc, "ZYXWVUTSRQPONMLKJIHGFEDCBAzyxwvutsrqponmlkjihgfedcba");
    let (dec, count2) = atbash_transform(&enc).expect("alpha decode");
    assert_eq!(count2, 52);
    assert_eq!(dec, alpha);

    // Exact 128-byte boundary accepted; 129 rejected.
    assert!(eval_atbash(&"a".repeat(128)).is_some());
    assert!(eval_atbash(&"a".repeat(129)).is_none());

    for bad in ["", "   ", "12345", "!@# ?", "café", "你好", "a\u{00A0}b", "a\u{3000}b"] {
        assert!(eval_atbash(bad).is_none(), "expected None for atbash({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_atbash(&format!("ab{ch}cd")).is_none());
    }
}

#[test]
fn vigenere_enc_dec_advances_key_on_letters_only_and_rejects_invalid() {
    let enc = try_eval_dev_tool("vigenere enc LEMON ATTACK AT DAWN").expect("vigenere enc");
    assert_eq!(enc.primary_output, "LXFOPV EF RNHR");
    assert_eq!(enc.subtitle, "Vigenere · enc · 12 letters · key 5 letters");
    assert!(!enc.subtitle.contains("LEMON"));
    assert!(!enc.subtitle.contains("ATTACK"));
    assert!(enc.color.is_none());

    let dec = try_eval_dev_tool("VIGENERE DEC lemon LXFOPV EF RNHR").expect("vigenere dec");
    assert_eq!(dec.primary_output, "ATTACK AT DAWN");
    assert_eq!(dec.subtitle, "Vigenere · dec · 12 letters · key 5 letters");
    assert!(!dec.subtitle.contains("lemon"));
    assert!(!dec.subtitle.contains("LXFOPV"));
    assert!(dec.color.is_none());

    // Singular forms and mixed-case preservation with punctuation.
    let single = try_eval_dev_tool("vigenere enc b A").expect("single letter & key");
    assert_eq!(single.primary_output, "B");
    assert_eq!(single.subtitle, "Vigenere · enc · 1 letter · key 1 letter");

    let mixed = try_eval_dev_tool("vigenere enc Key Hello, World! 1").expect("mixed");
    assert_eq!(mixed.primary_output, "Rijvs, Uyvjn! 1");
    assert_eq!(mixed.subtitle, "Vigenere · enc · 10 letters · key 3 letters");
    let mixed_back = try_eval_dev_tool("vigenere dec kEy Rijvs, Uyvjn! 1").expect("mixed dec");
    assert_eq!(mixed_back.primary_output, "Hello, World! 1");

    // Key 'A' is identity shift.
    assert_eq!(
        vigenere_transform("AbC zZ", "aAa", false),
        Some(("AbC zZ".to_string(), 5))
    );

    // Exact boundaries: key 32 / text 128 accepted; key 33 / text 129 rejected.
    let key32 = "k".repeat(32);
    let txt128 = "a".repeat(128);
    assert!(vigenere_transform(&txt128, &key32, false).is_some());
    assert!(vigenere_transform(&txt128, &"k".repeat(33), false).is_none());
    assert!(vigenere_transform(&"a".repeat(129), &key32, false).is_none());

    for bad in [
        "",
        "   ",
        "enc",
        "enc key",
        "enc key   ",
        "enc key1 hello",
        "enc k-y hello",
        "enc kéy hello",
        "enc key 1234",
        "enc key café",
        "enc key a\u{00A0}b",
        "dec",
        "dec key",
        "rot key hello",
    ] {
        assert!(eval_vigenere(bad).is_none(), "expected None for vigenere({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_vigenere(&format!("enc k{ch}ey hello")).is_none());
        assert!(eval_vigenere(&format!("enc key he{ch}llo")).is_none());
    }
}

#[test]
fn bacon_round_trips_all_26_distinct_codes_and_rejects_invalid() {
    let enc_one = try_eval_dev_tool("bacon enc A").expect("bacon enc A");
    assert_eq!(enc_one.primary_output, "AAAAA");
    assert_eq!(enc_one.subtitle, "Bacon · enc · 1 letter");
    assert!(enc_one.color.is_none());

    let enc_z = try_eval_dev_tool("bacon enc z").expect("bacon enc z");
    assert_eq!(enc_z.primary_output, "BBAAB");
    assert_eq!(enc_z.subtitle, "Bacon · enc · 1 letter");

    let enc_hi = try_eval_dev_tool("BACON ENC Hi World").expect("bacon enc Hi World");
    assert_eq!(
        enc_hi.primary_output,
        "AABBB ABAAA BABBA ABBBA BAAAB ABABB AAABB"
    );
    assert_eq!(enc_hi.subtitle, "Bacon · enc · 7 letters");
    assert!(!enc_hi.subtitle.contains("World"));

    // Decode supports space-separated and packed case-insensitive 5-char chunks.
    let dec_one = try_eval_dev_tool("bacon dec bbaab").expect("bacon dec z");
    assert_eq!(dec_one.primary_output, "Z");
    assert_eq!(dec_one.subtitle, "Bacon · dec · 1 group");
    assert!(!dec_one.subtitle.contains("bbaab"));

    let dec_spaced =
        try_eval_dev_tool("bacon dec aAbBb aBaAa BaBbA ABBBA baaab ababb aaabb")
            .expect("bacon dec spaced");
    assert_eq!(dec_spaced.primary_output, "HIWORLD");
    assert_eq!(dec_spaced.subtitle, "Bacon · dec · 7 groups");
    assert!(!dec_spaced.subtitle.contains("aAbBb"));

    let dec_packed =
        try_eval_dev_tool("bacon dec AABBBABAAABABBAABBBABAAABABABBAAABB")
            .expect("bacon dec packed");
    assert_eq!(dec_packed.primary_output, "HIWORLD");
    assert_eq!(dec_packed.subtitle, "Bacon · dec · 7 groups");

    // All 26 letters encode to distinct 5-char codes and round-trip cleanly.
    let alpha = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let groups = bacon_encode(alpha).expect("encode 26");
    assert_eq!(groups.len(), 26);
    assert_eq!(groups[0], "AAAAA");
    assert_eq!(groups[18], "BAABA"); // S = 18 = 10010
    assert_eq!(groups[25], "BBAAB"); // Z = 25 = 11001
    let mut uniq = groups.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(uniq.len(), 26);
    assert_eq!(bacon_decode(&groups.join(" ")).as_deref(), Some(alpha));
    assert_eq!(bacon_decode(&groups.join("")).as_deref(), Some(alpha));

    // Exact 32-char/group boundary accepted; 33 rejected.
    let thirty_two = "a".repeat(32);
    let thirty_two_enc = bacon_encode(&thirty_two).expect("enc 32").join(" ");
    assert_eq!(bacon_decode(&thirty_two_enc).expect("dec 32").len(), 32);
    assert!(bacon_encode(&"a".repeat(33)).is_none());
    assert!(bacon_decode(&"AAAAA".repeat(33)).is_none());

    // Codes 26..=31 (BBABA..BBBBB) are out of range for the 26-letter variant.
    for out_of_range in ["BBABA", "BBABB", "BBBAA", "BBBAB", "BBBBA", "BBBBB"] {
        assert_eq!(bacon_decode(out_of_range), None, "code={out_of_range}");
    }

    for bad in [
        "",
        "   ",
        "enc",
        "enc    ",
        "enc hi1",
        "enc hi!",
        "enc café",
        "enc a\u{00A0}b",
        "dec",
        "dec    ",
        "dec AAAA",
        "dec AAAAA AAAA",
        "dec AAACC",
        "dec 00000",
        "dec AAAAA\u{00A0}AAAAB",
        "rot hello",
    ] {
        assert!(eval_bacon(bad).is_none(), "expected None for bacon({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_bacon(&format!("enc he{ch}llo")).is_none());
        assert!(eval_bacon(&format!("dec AAA{ch}AA")).is_none());
    }
}

#[test]
fn v34_anti_hijack_and_unicode_whitespace_never_panic() {
    for bare in [
        "atbash",
        "vigenere",
        "bacon",
        "ATBASH",
        "VIGENERE",
        "BACON",
        "atbash   ",
        "vigenere   ",
        "bacon   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    assert_eq!(
        try_eval_dev_tool("atbash\u{3000}abc").expect("atbash ws").primary_output,
        "zyx"
    );
    assert_eq!(
        try_eval_dev_tool("vigenere\u{3000}enc\u{00A0}KEY\u{00A0}ATTACK")
            .expect("vigenere ws")
            .primary_output,
        "KXRKGI"
    );
    assert_eq!(
        try_eval_dev_tool("bacon\u{3000}enc\u{00A0}AZ")
            .expect("bacon enc ws")
            .primary_output,
        "AAAAA BBAAB"
    );
    assert_eq!(
        try_eval_dev_tool("bacon\u{3000}dec\u{00A0}AAAAA BBAAB")
            .expect("bacon dec ws")
            .primary_output,
        "AZ"
    );
}
