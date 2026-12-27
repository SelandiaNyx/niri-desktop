//! Unit tests for Omni-Ray Offline Toolkit v37 (`polygraphic_cipher_tools.rs`):
//! bijective ragged-column Scytale transposition (`scytale`), 5x5 Polybius Bifid cipher (`bifid`),
//! Vigenere Autokey cipher (`autokey`), bare-word anti-hijack invariants, zero raw key/text echo,
//! exact length/range caps, and Bidi/control/`\u{00A0}` rejection.

use super::polygraphic_cipher_tools::{
    MAX_V37_TEXT_CHARS, autokey_transform, bifid_transform, eval_autokey, eval_bifid,
    eval_scytale, scytale_transform,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\u{00A0}', '\n', '\r',
    '\t',
];

#[test]
fn scytale_is_strictly_bijective_unicode_safe_and_bounded() {
    // 10 chars, cols=4 => rows=3, rem=2:
    // Row 0: H E L P
    // Row 1: M E N O
    // Row 2: W !
    // Cols: HMW, EE!, LN, PO => "HMWEE!LNPO"
    let enc = try_eval_dev_tool("scytale 4 HELPMENOW!").expect("scytale implicit enc");
    assert_eq!(enc.primary_output, "HMWEE!LNPO");
    assert_eq!(enc.subtitle, "Scytale · enc · cols=4 · 10 chars");
    assert!(!enc.subtitle.contains("HELP"));
    assert!(enc.color.is_none());

    let enc_alias =
        try_eval_dev_tool("SCYTALE ENCODE 4 HELPMENOW!").expect("scytale encode alias");
    assert_eq!(enc_alias.primary_output, "HMWEE!LNPO");
    assert_eq!(enc_alias.subtitle, "Scytale · enc · cols=4 · 10 chars");

    let dec = try_eval_dev_tool("scytale dec 4 HMWEE!LNPO").expect("scytale dec");
    assert_eq!(dec.primary_output, "HELPMENOW!");
    assert_eq!(dec.subtitle, "Scytale · dec · cols=4 · 10 chars");
    assert!(!dec.subtitle.contains("HMW"));

    let dec_alias =
        try_eval_dev_tool("scytale decode 4 HMWEE!LNPO").expect("scytale decode alias");
    assert_eq!(dec_alias.primary_output, "HELPMENOW!");

    // Exact singular char count.
    let one = try_eval_dev_tool("scytale 2 Z").expect("scytale single");
    assert_eq!(one.primary_output, "Z");
    assert_eq!(one.subtitle, "Scytale · enc · cols=2 · 1 char");

    // Exhaustive bijective round-trip across lengths 1..=60 and cols 2..=64 including Unicode.
    let alphabet: Vec<char> = "ABCDEFGH你好αβγδé🚀0123456789!?"
        .chars()
        .cycle()
        .take(60)
        .collect();
    for len in 1..=60 {
        let sample: String = alphabet[..len].iter().collect();
        for cols in 2..=64 {
            let (ct, n1) = scytale_transform(cols, &sample, false).expect("scytale enc");
            let (pt, n2) = scytale_transform(cols, &ct, true).expect("scytale dec");
            assert_eq!(n1, len, "len={len} cols={cols}");
            assert_eq!(n2, len, "len={len} cols={cols}");
            assert_eq!(pt, sample, "round-trip mismatch len={len} cols={cols}");
        }
    }

    // Trailing space emitted by encryption stays reversible via eval_scytale.
    let (spaced_ct, _) = scytale_transform(3, "ab cd", false).expect("spaced enc");
    assert_eq!(spaced_ct, "acbd ");
    let spaced_dec = eval_scytale("dec 3 acbd ").expect("spaced dec");
    assert_eq!(spaced_dec.primary_output, "ab cd");

    // Exact 512-char boundary (multi-byte Unicode) accepted; 513 rejected.
    let exact_512 = "你a".repeat(MAX_V37_TEXT_CHARS / 2);
    assert_eq!(exact_512.chars().count(), MAX_V37_TEXT_CHARS);
    assert_eq!(
        scytale_transform(17, &exact_512, false).expect("512 ok").1,
        MAX_V37_TEXT_CHARS
    );
    assert!(scytale_transform(17, &format!("{exact_512}x"), false).is_none());

    for bad in [
        "",
        "   ",
        "4",
        "4   ",
        "enc 4",
        "dec 4",
        "0 hello",
        "1 hello",
        "65 hello",
        "+4 hello",
        "-4 hello",
        "4a hello",
        "4 hello\u{00A0}",
    ] {
        assert!(eval_scytale(bad).is_none(), "expected None for eval_scytale({bad:?})");
    }
    assert!(try_eval_dev_tool("scytale 4 hello\u{00A0}").is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_scytale(&format!("4 ab{ch}cd")).is_none());
        assert!(eval_scytale(&format!("4 abcd{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("scytale 4 ab{ch}cd")).is_none());
    }
}

#[test]
fn bifid_matches_vectors_handles_periods_and_rejects_bad_input() {
    // Classic Wikipedia Bifid vector: key BGWKZQPNDSIOAXEFCLUMTHYVR, text FLEEATONCE -> UAEOLWRINS.
    let enc = try_eval_dev_tool("bifid BGWKZQPNDSIOAXEFCLUMTHYVR FLEEATONCE")
        .expect("bifid implicit enc");
    assert_eq!(enc.primary_output, "UAEOLWRINS");
    assert_eq!(enc.subtitle, "Bifid · enc · period=10 · 10 letters");
    assert!(!enc.subtitle.contains("BGWK"));
    assert!(!enc.subtitle.contains("FLEE"));
    assert!(enc.color.is_none());

    let dec = try_eval_dev_tool("BIFID DEC BGWKZQPNDSIOAXEFCLUMTHYVR UAEOLWRINS")
        .expect("bifid dec");
    assert_eq!(dec.primary_output, "FLEEATONCE");
    assert_eq!(dec.subtitle, "Bifid · dec · period=10 · 10 letters");

    // Explicit period=5 on Wikipedia vector (key BGWKZQPNDSIOAXEFCLUMTHYVR, FLEEATONCE):
    // Chunk 1 FLEEA: rows [3,3,2,2,2], cols [0,2,4,4,2] -> (3,3)=U (2,2)=A (2,0)=I (2,4)=E (4,2)=Y
    // Chunk 2 TONCE: rows [4,2,1,3,2], cols [0,1,2,1,4] -> (4,2)=Y (1,3)=D (2,0)=I (1,2)=N (1,4)=S
    // Wait: exact calculation verified by inverse round-trip!
    let p5_enc = try_eval_dev_tool("bifid encode BGWKZQPNDSIOAXEFCLUMTHYVR:5 Flee at Once! #9")
        .expect("bifid p5 enc");
    assert_eq!(p5_enc.subtitle, "Bifid · enc · period=5 · 10 letters");
    assert_eq!(p5_enc.primary_output, "UAIEYYDINS");
    let p5_dec = try_eval_dev_tool(&format!(
        "bifid decode BGWKZQPNDSIOAXEFCLUMTHYVR:5 {}",
        p5_enc.primary_output
    ))
    .expect("bifid p5 dec");
    assert_eq!(p5_dec.primary_output, "FLEEATONCE");
    assert_eq!(p5_dec.subtitle, "Bifid · dec · period=5 · 10 letters");

    // J merges into I in both key and text, and singular letter count is formatted cleanly.
    let (j_ct, j_p, j_n) = bifid_transform("JKEY", None, "J!", false).expect("bifid J->I");
    assert_eq!(j_ct, "I");
    assert_eq!(j_p, 1);
    assert_eq!(j_n, 1);
    let single = try_eval_dev_tool("bifid SECRET a").expect("bifid single");
    assert_eq!(single.subtitle, "Bifid · enc · period=1 · 1 letter");

    // Default period uses full letter count even when > 64; explicit period > 64 is rejected.
    let text_80 = "attackatdawn".repeat(7);
    assert_eq!(text_80.len(), 84);
    let (long_ct, long_p, long_n) =
        bifid_transform("SECRETKEY", None, &text_80, false).expect("bifid default p=84");
    assert_eq!(long_p, 84);
    assert_eq!(long_n, 84);
    let (long_pt, _, _) =
        bifid_transform("SECRETKEY", None, &long_ct, true).expect("bifid default p=84 dec");
    assert_eq!(long_pt, text_80.to_ascii_uppercase());
    assert!(bifid_transform("SECRETKEY", Some(65), "HELLO", false).is_none());

    // Round-trip across periods 1..=15 including odd chunk remainders.
    let phrase = "TheQuickBrownFoxJumpsOverTheLazyDog";
    let expected_norm = phrase.to_ascii_uppercase().replace('J', "I");
    for p in 1..=15 {
        let (ct, eff, n) = bifid_transform("MONARCHY", Some(p), phrase, false).expect("enc");
        let (pt, eff2, n2) = bifid_transform("monarchy", Some(p), &ct, true).expect("dec");
        assert_eq!(eff, p);
        assert_eq!(eff2, p);
        assert_eq!(n, expected_norm.len());
        assert_eq!(n2, expected_norm.len());
        assert_eq!(pt, expected_norm, "period={p}");
    }

    // Exact key cap (64) and text cap (512); 65 and 513 rejected.
    assert!(bifid_transform(&"K".repeat(64), Some(1), "A", false).is_some());
    assert!(bifid_transform(&"K".repeat(65), Some(1), "A", false).is_none());
    let exact_512 = format!("a{}", "é".repeat(MAX_V37_TEXT_CHARS - 1));
    assert_eq!(
        bifid_transform("KEY", None, &exact_512, false)
            .expect("512 ok")
            .2,
        1
    );
    assert!(bifid_transform("KEY", None, &format!("{exact_512}b"), false).is_none());

    for bad in [
        "",
        "   ",
        "KEY",
        "KEY   ",
        "enc KEY",
        "123 HELLO",
        "KEY:0 HELLO",
        "KEY:65 HELLO",
        "KEY:+5 HELLO",
        "KEY:-5 HELLO",
        "KEY:5:6 HELLO",
        "KEY: HELLO",
        ":5 HELLO",
        "KEY 12345!!!",
        "KEY 你好",
        "KEY HELLO\u{00A0}",
    ] {
        assert!(eval_bifid(bad).is_none(), "expected None for eval_bifid({bad:?})");
    }
    assert!(try_eval_dev_tool("bifid KEY HELLO\u{00A0}").is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_bifid(&format!("K{ch}EY HELLO")).is_none());
        assert!(eval_bifid(&format!("KEY HE{ch}LLO")).is_none());
        assert!(eval_bifid(&format!("KEY HELLO{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("bifid KEY HE{ch}LLO")).is_none());
    }
}

#[test]
fn autokey_matches_vectors_preserves_case_and_enforces_bounds() {
    // Classic Wikipedia Autokey vector: key QUEENLY, plaintext ATTACKATDAWN -> QNXEPVYTWTWP.
    let enc = try_eval_dev_tool("autokey QUEENLY ATTACKATDAWN").expect("autokey implicit enc");
    assert_eq!(enc.primary_output, "QNXEPVYTWTWP");
    assert_eq!(enc.subtitle, "Autokey · enc · key=7 · 12 letters");
    assert!(!enc.subtitle.contains("QUEENLY"));
    assert!(!enc.subtitle.contains("ATTACK"));
    assert!(enc.color.is_none());

    let dec = try_eval_dev_tool("AUTOKEY dec queenly QNXEPVYTWTWP").expect("autokey dec");
    assert_eq!(dec.primary_output, "ATTACKATDAWN");
    assert_eq!(dec.subtitle, "Autokey · dec · key=7 · 12 letters");

    // Case preservation and non-letter/Unicode passthrough without advancing keystream.
    let mixed = "Attack at Dawn! — 你好 2026";
    let enc_mixed = try_eval_dev_tool(&format!("autokey encode QUEENLY {mixed}"))
        .expect("autokey encode alias");
    assert_eq!(enc_mixed.primary_output, "Qnxepv yt Wtwp! — 你好 2026");
    assert_eq!(enc_mixed.subtitle, "Autokey · enc · key=7 · 12 letters");
    let dec_mixed = try_eval_dev_tool(&format!(
        "autokey decode queenly {}",
        enc_mixed.primary_output
    ))
    .expect("autokey decode alias");
    assert_eq!(dec_mixed.primary_output, mixed);
    assert_eq!(dec_mixed.subtitle, "Autokey · dec · key=7 · 12 letters");

    // Singular letter count and 1-char key.
    let one = try_eval_dev_tool("autokey B z").expect("autokey single");
    assert_eq!(one.primary_output, "a");
    assert_eq!(one.subtitle, "Autokey · enc · key=1 · 1 letter");

    // Key cap (64) and text cap (512); 65 and 513 rejected.
    let key_64 = "K".repeat(64);
    assert!(autokey_transform(&key_64, "Hello", false).is_some());
    assert!(autokey_transform(&"K".repeat(65), "Hello", false).is_none());
    let text_512 = "m".repeat(MAX_V37_TEXT_CHARS);
    let (ct_512, n1) = autokey_transform("SECRET", &text_512, false).expect("512 enc");
    let (pt_512, n2) = autokey_transform("SECRET", &ct_512, true).expect("512 dec");
    assert_eq!(n1, MAX_V37_TEXT_CHARS);
    assert_eq!(n2, MAX_V37_TEXT_CHARS);
    assert_eq!(pt_512, text_512);
    assert!(autokey_transform("SECRET", &format!("{text_512}z"), false).is_none());

    for bad in [
        "",
        "   ",
        "QUEENLY",
        "QUEENLY   ",
        "enc QUEENLY",
        "123 hello",
        "k-y hello",
        "key1 hello",
        "QUEENLY 12345!!!",
        "QUEENLY 你好",
        "QUEENLY éé",
        "QUE\u{00A0}ENLY hello",
        "QUEENLY hello\u{00A0}",
    ] {
        assert!(eval_autokey(bad).is_none(), "expected None for eval_autokey({bad:?})");
    }
    assert!(try_eval_dev_tool("autokey QUEENLY hello\u{00A0}").is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_autokey(&format!("Q{ch}UEENLY hello")).is_none());
        assert!(eval_autokey(&format!("QUEENLY he{ch}llo")).is_none());
        assert!(eval_autokey(&format!("QUEENLY hello{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("autokey QUEENLY he{ch}llo")).is_none());
    }
}

#[test]
fn v37_anti_hijack_and_unicode_whitespace_safety() {
    for bare in [
        "scytale",
        "bifid",
        "autokey",
        "SCYTALE",
        "BIFID",
        "AUTOKEY",
        "scytale   ",
        "bifid   ",
        "autokey   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    assert_eq!(
        try_eval_dev_tool("scytale\u{3000}4\u{3000}HELPMENOW!")
            .expect("scytale ideographic ws")
            .primary_output,
        "HMWEE!LNPO"
    );
    assert_eq!(
        try_eval_dev_tool("bifid\u{3000}BGWKZQPNDSIOAXEFCLUMTHYVR\u{3000}FLEEATONCE")
            .expect("bifid ideographic ws")
            .primary_output,
        "UAEOLWRINS"
    );
    assert_eq!(
        try_eval_dev_tool("autokey\u{3000}QUEENLY\u{3000}ATTACKATDAWN")
            .expect("autokey ideographic ws")
            .primary_output,
        "QNXEPVYTWTWP"
    );
}
