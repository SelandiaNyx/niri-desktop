//! Unit tests for Omni-Ray Offline Toolkit v40 (`grid_cipher_tools.rs`):
//! ASCII Caesar shift (`caesar`), 5x5 Four-Square digraph cipher (`four_square`),
//! 28-symbol Straddling Checkerboard (`straddling`), bare-word anti-hijack invariants,
//! zero raw key/text echo, exact length/range caps, and Bidi/control/`\u{00A0}` rejection.

use super::grid_cipher_tools::{
    MAX_V40_TEXT_CHARS, caesar_transform, eval_caesar, eval_four_square, eval_straddling,
    four_square_transform, straddling_transform,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\u{00A0}', '\n', '\r',
    '\t',
];

#[test]
fn caesar_matches_vectors_preserves_non_ascii_and_enforces_bounds() {
    let enc = try_eval_dev_tool("caesar 3 Hello, World!").expect("caesar implicit enc");
    assert_eq!(enc.primary_output, "Khoor, Zruog!");
    assert_eq!(enc.subtitle, "Caesar · enc · shift=3 · 13 chars");
    assert!(!enc.subtitle.contains("Hello"));
    assert!(!enc.subtitle.contains("Khoor"));
    assert!(enc.color.is_none());

    let enc_alias = try_eval_dev_tool("CAESAR ENCODE +13 NiriDesk 2026!").expect("encode alias");
    assert_eq!(enc_alias.primary_output, "AvevQrfx 2026!");
    assert_eq!(enc_alias.subtitle, "Caesar · enc · shift=13 · 14 chars");

    let dec = try_eval_dev_tool("caesar dec 3 Khoor, Zruog!").expect("caesar dec");
    assert_eq!(dec.primary_output, "Hello, World!");
    assert_eq!(dec.subtitle, "Caesar · dec · shift=3 · 13 chars");

    let dec_neg = try_eval_dev_tool("caesar decode -3 Ebiil, Tloia!").expect("dec negative shift");
    assert_eq!(dec_neg.primary_output, "Hello, World!");
    assert_eq!(dec_neg.subtitle, "Caesar · dec · shift=-3 · 13 chars");

    let enc_neg = try_eval_dev_tool("caesar -3 Hello, World!").expect("enc negative shift");
    assert_eq!(enc_neg.primary_output, "Ebiil, Tloia!");
    assert_eq!(enc_neg.subtitle, "Caesar · enc · shift=-3 · 13 chars");

    let enc_zero = try_eval_dev_tool("caesar -0 Abc!").expect("negative zero normalized");
    assert_eq!(enc_zero.primary_output, "Abc!");
    assert_eq!(enc_zero.subtitle, "Caesar · enc · shift=0 · 4 chars");

    let enc_pos0 = try_eval_dev_tool("caesar +0 Z").expect("positive zero + singular");
    assert_eq!(enc_pos0.primary_output, "Z");
    assert_eq!(enc_pos0.subtitle, "Caesar · enc · shift=0 · 1 char");

    let enc_lead0 = try_eval_dev_tool("caesar 03 aYz").expect("two-digit shift 03");
    assert_eq!(enc_lead0.primary_output, "dBc");
    assert_eq!(enc_lead0.subtitle, "Caesar · enc · shift=3 · 3 chars");

    // Non-ASCII letters, emojis, digits, and punctuation preserved verbatim.
    let unicode = try_eval_dev_tool("caesar 5 Café 你好🦀 42!").expect("caesar unicode");
    assert_eq!(unicode.primary_output, "Hfké 你好🦀 42!");
    assert_eq!(unicode.subtitle, "Caesar · enc · shift=5 · 12 chars");
    let unicode_dec = try_eval_dev_tool(&format!("caesar dec 5 {}", unicode.primary_output))
        .expect("caesar unicode dec");
    assert_eq!(unicode_dec.primary_output, "Café 你好🦀 42!");

    // Exact round-trip across all valid shifts -25..=25.
    let sample = "AaBbZz-09_你好!café";
    for shift in -25i8..=25 {
        let (ct, n1) = caesar_transform(shift, sample, false).expect("enc");
        let (rt, n2) = caesar_transform(shift, &ct, true).expect("dec");
        assert_eq!(n1, sample.chars().count());
        assert_eq!(n2, n1);
        assert_eq!(rt, sample, "shift={shift}");
    }

    // Trailing space survives verbatim when passed to eval_caesar directly.
    let trail = eval_caesar("1 ab ").expect("trailing space");
    assert_eq!(trail.primary_output, "bc ");
    assert_eq!(trail.subtitle, "Caesar · enc · shift=1 · 3 chars");

    // Exact 512-char cap (513 rejected).
    let text_512 = "A".repeat(MAX_V40_TEXT_CHARS);
    let (ct_512, n_512) = caesar_transform(25, &text_512, false).expect("512 enc");
    assert_eq!(n_512, MAX_V40_TEXT_CHARS);
    assert_eq!(ct_512, "Z".repeat(MAX_V40_TEXT_CHARS));
    assert!(caesar_transform(25, &format!("{text_512}A"), false).is_none());
    assert!(caesar_transform(26, "A", false).is_none());
    assert!(caesar_transform(-26, "A", false).is_none());

    for bad in [
        "",
        "   ",
        "3",
        "3   ",
        "enc 3",
        "enc 3   ",
        "26 hello",
        "-26 hello",
        "+26 hello",
        "003 hello",
        "+003 hello",
        "+ hello",
        "- hello",
        "++3 hello",
        "--3 hello",
        "+-3 hello",
        "3a hello",
        "abc hello",
    ] {
        assert!(
            eval_caesar(bad).is_none(),
            "expected None for eval_caesar({bad:?})"
        );
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_caesar(&format!("3{ch} hello")).is_none());
        assert!(eval_caesar(&format!("3 he{ch}llo")).is_none());
        assert!(eval_caesar(&format!("3 hello{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("caesar 3 he{ch}llo")).is_none());
    }
}

#[test]
fn four_square_matches_vectors_handles_ij_padding_and_strict_dec() {
    // Classic Wikipedia Four-Square vector: key1=EXAMPLE, key2=KEYWORD, pt=HELPMEOBIWANKENOBI.
    let expected_ct = "FYNFNEHWBXAFFOKHMD";
    let enc =
        try_eval_dev_tool("four_square EXAMPLE:KEYWORD HELPMEOBIWANKENOBI").expect("fs enc");
    assert_eq!(enc.primary_output, expected_ct);
    assert_eq!(enc.subtitle, "Four-Square · enc · 18 letters");
    assert!(!enc.subtitle.contains("EXAMPLE"));
    assert!(!enc.subtitle.contains("KEYWORD"));
    assert!(!enc.subtitle.contains("HELPME"));
    assert!(!enc.subtitle.contains("FYNF"));
    assert!(enc.color.is_none());

    let enc_alias =
        try_eval_dev_tool("FOUR_SQUARE ENCODE example:keyword Help me, Obi-Wan Kenobi! 2026")
            .expect("fs encode alias");
    assert_eq!(enc_alias.primary_output, expected_ct);
    assert_eq!(enc_alias.subtitle, "Four-Square · enc · 18 letters");

    let dec = try_eval_dev_tool(&format!(
        "four_square dec example:keyword   {}   ",
        expected_ct.to_lowercase()
    ))
    .expect("fs dec");
    assert_eq!(dec.primary_output, "HELPMEOBIWANKENOBI");
    assert_eq!(dec.subtitle, "Four-Square · dec · 18 letters");

    let dec_direct =
        four_square_transform("EXAMPLE", "KEYWORD", &format!("  {expected_ct}  "), true)
            .expect("fs direct outer spaces");
    assert_eq!(dec_direct, ("HELPMEOBIWANKENOBI".to_string(), 18));

    // Odd plaintext length pads with 'X'; J merges into I in keys and plaintext.
    let odd = try_eval_dev_tool("four_square JAZZ:JINX a").expect("odd + J key");
    assert_eq!(odd.primary_output.len(), 2);
    assert_eq!(odd.subtitle, "Four-Square · enc · 2 letters");
    let odd_dec = try_eval_dev_tool(&format!("four_square decode iazz:iinx {}", odd.primary_output))
        .expect("odd dec");
    assert_eq!(odd_dec.primary_output, "AX");
    assert_eq!(odd_dec.subtitle, "Four-Square · dec · 2 letters");

    let j_enc = four_square_transform("JACK", "JIVE", "JUMPING", false).expect("j enc");
    assert_eq!(j_enc.1, 8); // "IUMPINGX"
    let j_dec = four_square_transform("IACK", "IIVE", &j_enc.0, true).expect("j dec");
    assert_eq!(j_dec, ("IUMPINGX".to_string(), 8));

    // Exact bounds: keys 1..=64 (65 rejected), text 512 ok (513 rejected).
    assert!(four_square_transform("A", "Z", "H", false).is_some());
    assert!(four_square_transform(&"A".repeat(64), &"Z".repeat(64), "HI", false).is_some());
    assert!(four_square_transform(&"A".repeat(65), "Z", "HI", false).is_none());
    assert!(four_square_transform("A", &"Z".repeat(65), "HI", false).is_none());

    let text_511 = "A".repeat(MAX_V40_TEXT_CHARS - 1);
    let (ct_512, n_512) = four_square_transform("EXAMPLE", "KEYWORD", &text_511, false)
        .expect("511 padded to 512");
    assert_eq!(n_512, MAX_V40_TEXT_CHARS);
    assert_eq!(ct_512.len(), MAX_V40_TEXT_CHARS);
    let text_512 = "B".repeat(MAX_V40_TEXT_CHARS);
    let (ct_b, n_b) = four_square_transform("EXAMPLE", "KEYWORD", &text_512, false).expect("512");
    assert_eq!(n_b, MAX_V40_TEXT_CHARS);
    assert_eq!(
        four_square_transform("EXAMPLE", "KEYWORD", &ct_b, true).expect("512 dec"),
        (text_512, MAX_V40_TEXT_CHARS)
    );
    assert!(four_square_transform("EXAMPLE", "KEYWORD", &"B".repeat(513), false).is_none());
    assert!(four_square_transform("EXAMPLE", "KEYWORD", &"A".repeat(514), true).is_none());

    for bad in [
        "",
        "   ",
        "K1:K2",
        "enc K1:K2",
        "K1K2 HELLO",
        ":K2 HELLO",
        "K1: HELLO",
        "K1:K2:K3 HELLO",
        "K1!:K2 HELLO",
        "K1:K29 HELLO",
        "K1:K2 12345!!!",
        "K1:K2 你好",
        "dec K1:K2 A",
        "dec K1:K2 ABC",
        "dec K1:K2 AB CD",
        "dec K1:K2 AB\u{3000}CD",
        "dec K1:K2 ABCD\u{3000}",
        "dec K1:K2 AJ",
        "dec K1:K2 aj",
        "dec K1:K2 A1",
        "dec K1:K2    ",
    ] {
        assert!(
            eval_four_square(bad).is_none(),
            "expected None for eval_four_square({bad:?})"
        );
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_four_square(&format!("K{ch}A:KB AB")).is_none());
        assert!(eval_four_square(&format!("KA:K{ch}B AB")).is_none());
        assert!(eval_four_square(&format!("KA:KB A{ch}B")).is_none());
        assert!(eval_four_square(&format!("dec KA:KB AB{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("four_square KA:KB A{ch}B")).is_none());
    }
}

#[test]
fn straddling_matches_vectors_preserves_escape_order_and_rejects_truncation() {
    // Classic 28-symbol checkerboard: key=ETONRIS, escapes 2,6.
    // Row 0 (cols 0,1,3,4,5,7,8,9): E T O N R I S A
    // Row 1 (20..29): B C D F G H J K L M
    // Row 2 (60..69): P Q U V W X Y Z . /
    let expected_ct = "9119212791229644";
    let enc =
        try_eval_dev_tool("straddling ETONRIS:2,6 ATTACK AT DAWN").expect("straddling enc");
    assert_eq!(enc.primary_output, expected_ct);
    assert_eq!(enc.subtitle, "Straddling · enc · 2,6 · 16 digits");
    assert!(!enc.subtitle.contains("ETONRIS"));
    assert!(!enc.subtitle.contains("ATTACK"));
    assert!(!enc.subtitle.contains(expected_ct));
    assert!(enc.color.is_none());

    let enc_alias =
        try_eval_dev_tool("STRADDLING ENCODE etonris:2,6 attack at dawn! #42").expect("alias");
    assert_eq!(enc_alias.primary_output, expected_ct);

    let dec = try_eval_dev_tool(&format!(
        "straddling dec etonris:2,6   {expected_ct}   "
    ))
    .expect("straddling dec");
    assert_eq!(dec.primary_output, "ATTACKATDAWN");
    assert_eq!(dec.subtitle, "Straddling · dec · 2,6 · 12 chars");

    // User order of escape digits matters: swapping 2,6 -> 6,2 swaps row 1 and row 2.
    let swapped = try_eval_dev_tool("straddling ETONRIS:6,2 ATTACK AT DAWN").expect("swapped");
    assert_eq!(swapped.primary_output, "9119616791629244");
    assert_eq!(swapped.subtitle, "Straddling · enc · 6,2 · 16 digits");
    let swapped_dec =
        try_eval_dev_tool("straddling decode ETONRIS:6,2 9119616791629244").expect("swapped dec");
    assert_eq!(swapped_dec.primary_output, "ATTACKATDAWN");
    assert_eq!(swapped_dec.subtitle, "Straddling · dec · 6,2 · 12 chars");

    // Singular digit and singular char labels.
    let one_digit = try_eval_dev_tool("straddling ETONRIS:2,6 E").expect("1 digit");
    assert_eq!(one_digit.primary_output, "0");
    assert_eq!(one_digit.subtitle, "Straddling · enc · 2,6 · 1 digit");
    let one_char = try_eval_dev_tool("straddling dec ETONRIS:2,6 0").expect("1 char");
    assert_eq!(one_char.primary_output, "E");
    assert_eq!(one_char.subtitle, "Straddling · dec · 2,6 · 1 char");

    // Full 28-symbol round-trip including '.' and '/'.
    let full = "ABCDEFGHIJKLMNOPQRSTUVWXYZ./";
    let (full_ct, full_digits) =
        straddling_transform("NIRIDESK", 3, 7, full, false).expect("full enc");
    assert_eq!(full_digits, 8 + 20 * 2); // 48 digits
    let (full_rt, full_chars) =
        straddling_transform("niridesk", 3, 7, &full_ct, true).expect("full dec");
    assert_eq!(full_chars, 28);
    assert_eq!(full_rt, full);

    // Exact bounds: key 1..=64 (65 rejected), enc text 512 ok (513 rejected), dec 512 digits ok.
    assert!(straddling_transform("A", 0, 9, ".", false).is_some());
    assert!(straddling_transform(&"A".repeat(64), 0, 9, "/", false).is_some());
    assert!(straddling_transform(&"A".repeat(65), 0, 9, "/", false).is_none());
    let text_512 = "/".repeat(MAX_V40_TEXT_CHARS);
    let (ct_1024, d_1024) = straddling_transform("ETONRIS", 2, 6, &text_512, false).expect("512");
    assert_eq!(d_1024, 1024);
    assert_eq!(ct_1024.len(), 1024);
    assert!(straddling_transform("ETONRIS", 2, 6, &format!("{text_512}/"), false).is_none());
    // Dec rejects >512 digits even if produced by 512 2-digit symbols.
    assert!(straddling_transform("ETONRIS", 2, 6, &ct_1024, true).is_none());
    let dec_512 = "0".repeat(MAX_V40_TEXT_CHARS);
    assert_eq!(
        straddling_transform("ETONRIS", 2, 6, &dec_512, true).expect("512 dec"),
        ("E".repeat(MAX_V40_TEXT_CHARS), MAX_V40_TEXT_CHARS)
    );
    assert!(straddling_transform("ETONRIS", 2, 6, &"0".repeat(513), true).is_none());

    for bad in [
        "",
        "   ",
        "K:2,6",
        "enc K:2,6",
        "K2,6 HELLO",
        ":2,6 HELLO",
        "K: HELLO",
        "K:2,2 HELLO",
        "K:2 HELLO",
        "K:2,6,8 HELLO",
        "K:02,6 HELLO",
        "K:2, 6 HELLO",
        "K:a,6 HELLO",
        "K:2:6 HELLO",
        "K1:2,6 HELLO",
        "K:2,6 12345!!!",
        "K:2,6 你好",
        "dec K:2,6 2",
        "dec K:2,6 6",
        "dec K:2,6 912",
        "dec K:2,6 916",
        "dec K:2,6 9 1",
        "dec K:2,6 9\u{3000}1",
        "dec K:2,6 91\u{3000}",
        "dec K:2,6 91a",
        "dec K:2,6    ",
    ] {
        assert!(
            eval_straddling(bad).is_none(),
            "expected None for eval_straddling({bad:?})"
        );
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_straddling(&format!("K{ch}A:2,6 AB")).is_none());
        assert!(eval_straddling(&format!("KA:2{ch},6 AB")).is_none());
        assert!(eval_straddling(&format!("KA:2,6 A{ch}B")).is_none());
        assert!(eval_straddling(&format!("dec KA:2,6 91{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("straddling KA:2,6 A{ch}B")).is_none());
    }
}

#[test]
fn v40_anti_hijack_and_unicode_whitespace_safety() {
    for bare in [
        "caesar",
        "four_square",
        "straddling",
        "CAESAR",
        "FOUR_SQUARE",
        "STRADDLING",
        "caesar   ",
        "four_square   ",
        "straddling   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    assert_eq!(
        try_eval_dev_tool("caesar\u{3000}3\u{3000}Hello")
            .expect("caesar ideographic ws")
            .primary_output,
        "Khoor"
    );
    assert_eq!(
        try_eval_dev_tool("four_square\u{3000}EXAMPLE:KEYWORD\u{3000}HELPMEOBIWANKENOBI")
            .expect("four_square ideographic ws")
            .primary_output,
        "FYNFNEHWBXAFFOKHMD"
    );
    assert_eq!(
        try_eval_dev_tool("straddling\u{3000}ETONRIS:2,6\u{3000}ATTACK")
            .expect("straddling ideographic ws")
            .primary_output,
        "91192127"
    );

    // Cross-check parity vectors against an10-sh-omniray-v40 (#1930).
    for (q, want_out, want_sub) in [
        ("caesar 3 Hello, World!", "Khoor, Zruog!", "Caesar · enc · shift=3 · 13 chars"),
        ("caesar dec +3 Khoor, Zruog!", "Hello, World!", "Caesar · dec · shift=3 · 13 chars"),
        ("caesar -3 ABCxyz", "XYZuvw", "Caesar · enc · shift=-3 · 6 chars"),
        ("caesar 3 café☕2026 你好", "fdié☕2026 你好", "Caesar · enc · shift=3 · 12 chars"),
        ("caesar 1 z", "a", "Caesar · enc · shift=1 · 1 char"),
        ("caesar -05 Abc", "Vwx", "Caesar · enc · shift=-5 · 3 chars"),
        ("four_square EXAMPLE:KEYWORD HELPMEOBIWANKENOBI", "FYNFNEHWBXAFFOKHMD", "Four-Square · enc · 18 letters"),
        ("four_square dec EXAMPLE:KEYWORD   fynfnehwbxaffokhmd  ", "HELPMEOBIWANKENOBI", "Four-Square · dec · 18 letters"),
        ("four_square JACK:JUMPER J", "FY", "Four-Square · enc · 2 letters"),
        ("four_square Z:Z Q", "RU", "Four-Square · enc · 2 letters"),
        ("straddling ESTONIAR:2,6 ATTACK.AT/DAWN", "83382127688369228645", "Straddling · enc · 2,6 · 20 digits"),
        ("straddling dec ESTONIAR:2,6 83382127688369228645", "ATTACK.AT/DAWN", "Straddling · dec · 2,6 · 14 chars"),
        ("straddling ESTONIAR:6,2 ATTACK.AT/DAWN", "83386167288329628245", "Straddling · enc · 6,2 · 20 digits"),
        ("straddling NiriDesk:3,7 Hello, World! / 2026.", "345363638743823647978", "Straddling · enc · 3,7 · 21 digits"),
        ("straddling dec NiriDesk:3,7 345363638743823647978", "HELLOWORLD/.", "Straddling · dec · 3,7 · 12 chars"),
        ("straddling KEY:3,7 E", "1", "Straddling · enc · 3,7 · 1 digit"),
        ("straddling dec KEY:3,7 1", "E", "Straddling · dec · 3,7 · 1 char"),
        ("straddling ALPHA:1,4 café☕+rust.", "70101942404148", "Straddling · enc · 1,4 · 14 digits"),
        ("straddling dec ALPHA:1,4 70101942404148", "CAFRUST.", "Straddling · dec · 1,4 · 8 chars"),
    ] {
        let got = try_eval_dev_tool(q).unwrap_or_else(|| panic!("expected Some for {q:?}"));
        assert_eq!(got.primary_output, want_out, "output mismatch for {q:?}");
        assert_eq!(got.subtitle, want_sub, "subtitle mismatch for {q:?}");
    }
}
