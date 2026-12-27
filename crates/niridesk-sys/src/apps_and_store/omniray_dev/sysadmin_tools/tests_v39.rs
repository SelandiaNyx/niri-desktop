//! Unit tests for Omni-Ray Offline Toolkit v39 (`matrix_cipher_tools.rs`):
//! 6x6 fractionating ADFGVX cipher (`adfgvx`), 5x5 additive Polybius Nihilist cipher (`nihilist`),
//! bijective UTF-8 ragged Columnar Transposition (`columnar`), bare-word anti-hijack invariants,
//! zero raw key/text echo, exact length/range caps, and Bidi/control/`\u{00A0}` rejection.

use super::matrix_cipher_tools::{
    MAX_V39_TEXT_CHARS, adfgvx_transform, columnar_transform, eval_adfgvx, eval_columnar,
    eval_nihilist, nihilist_transform,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\u{00A0}', '\n', '\r',
    '\t',
];

#[test]
fn adfgvx_matches_vectors_handles_ties_and_enforces_strict_bounds() {
    let sq = "PH0QG64MEA1YL2NOFDZXKR3CVS5W7BJ9TI8U";
    let tk = "GERMAN";
    let pt = "ATTACKAT1200AM";
    let expected_ct = "XGDAGGGDGDDDFDFXFFDFFVFXGXAD";

    let enc = try_eval_dev_tool(&format!("adfgvx {sq}:{tk} {pt}")).expect("adfgvx implicit enc");
    assert_eq!(enc.primary_output, expected_ct);
    assert_eq!(enc.subtitle, "ADFGVX · enc · key=6 · 14 chars");
    assert!(!enc.subtitle.contains("PH0Q"));
    assert!(!enc.subtitle.contains(tk));
    assert!(!enc.subtitle.contains(pt));
    assert!(!enc.subtitle.contains(expected_ct));
    assert!(enc.color.is_none());

    let enc_alias = try_eval_dev_tool(&format!("ADFGVX ENCODE {}:{tk} {pt}", sq.to_lowercase()))
        .expect("adfgvx encode alias");
    assert_eq!(enc_alias.primary_output, expected_ct);
    assert_eq!(enc_alias.subtitle, "ADFGVX · enc · key=6 · 14 chars");

    // Case-insensitive decode + outer ASCII spaces trimmed.
    let dec = try_eval_dev_tool(&format!(
        "adfgvx dec {sq}:{}   {}   ",
        tk.to_lowercase(),
        expected_ct.to_lowercase()
    ))
    .expect("adfgvx dec");
    assert_eq!(dec.primary_output, pt);
    assert_eq!(dec.subtitle, "ADFGVX · dec · key=6 · 14 chars");

    let dec_direct =
        adfgvx_transform(sq, tk, &format!("  {expected_ct}  "), true).expect("adfgvx outer spaces");
    assert_eq!(dec_direct, (pt.to_string(), 14));

    // Punctuation/Unicode skipped on enc; duplicate tkey letters keep stable left-to-right order.
    let enc_mixed =
        try_eval_dev_tool("adfgvx PRIVACY2026:BALLOON Attack at 12:00! — 你好").expect("mixed enc");
    assert_eq!(enc_mixed.subtitle, "ADFGVX · enc · key=7 · 12 chars");
    let dec_mixed = try_eval_dev_tool(&format!(
        "adfgvx decode privacy2026:balloon {}",
        enc_mixed.primary_output
    ))
    .expect("mixed dec");
    assert_eq!(dec_mixed.primary_output, "ATTACKAT1200");
    assert_eq!(dec_mixed.subtitle, "ADFGVX · dec · key=7 · 12 chars");

    // Singular char count and len < cols ragged transposition (1 char = 2 frac bytes, 32 cols).
    let max_tkey = "ZyXwVuTsRqPoNmLkJiHgFeDcBaAbCdEf";
    assert_eq!(max_tkey.len(), 32);
    let one = try_eval_dev_tool(&format!("adfgvx 9KEY:{max_tkey} z")).expect("single char");
    assert_eq!(one.primary_output.len(), 2);
    assert_eq!(one.subtitle, "ADFGVX · enc · key=32 · 1 char");
    let one_dec = try_eval_dev_tool(&format!("adfgvx dec 9KEY:{max_tkey} {}", one.primary_output))
        .expect("single char dec");
    assert_eq!(one_dec.primary_output, "Z");
    assert_eq!(one_dec.subtitle, "ADFGVX · dec · key=32 · 1 char");

    // Full 36-char alphabet round-trip across tkey lengths 2..=32.
    let full = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    for tlen in 2..=32 {
        let key: String = (0..tlen)
            .map(|i| char::from(b'A' + u8::try_from((i * 7 + 3) % 26).expect("mod 26")))
            .collect();
        let (ct, n_enc) = adfgvx_transform("NiriDesk2026", &key, full, false).expect("enc");
        let (rt, n_dec) = adfgvx_transform("niridesk2026", &key, &ct, true).expect("dec");
        assert_eq!(n_enc, 36);
        assert_eq!(n_dec, 36);
        assert_eq!(rt, full, "tlen={tlen}");
    }

    // Exact bounds: sqkey 1/64 ok (65 rejected), tkey 2/32 ok (1/33 rejected), text 512 ok (513 no).
    assert!(adfgvx_transform("A", "AB", "X", false).is_some());
    assert!(adfgvx_transform(&"A".repeat(64), "AB", "X", false).is_some());
    assert!(adfgvx_transform(&"A".repeat(65), "AB", "X", false).is_none());
    assert!(adfgvx_transform("A", "A", "X", false).is_none());
    assert!(adfgvx_transform("A", &"A".repeat(33), "X", false).is_none());

    let text_256 = "A1B2C3D4".repeat(32);
    let (ct_512, n1) = adfgvx_transform("SQ1", "KEY", &text_256, false).expect("256->512 enc");
    assert_eq!(n1, 256);
    assert_eq!(ct_512.len(), MAX_V39_TEXT_CHARS);
    assert_eq!(
        adfgvx_transform("SQ1", "KEY", &ct_512, true).expect("512 dec"),
        (text_256, 256)
    );
    let text_512 = "Z".repeat(MAX_V39_TEXT_CHARS);
    assert_eq!(
        adfgvx_transform("SQ1", "KEY", &text_512, false)
            .expect("512 enc")
            .1,
        MAX_V39_TEXT_CHARS
    );
    assert!(adfgvx_transform("SQ1", "KEY", &format!("{text_512}A"), false).is_none());
    assert!(adfgvx_transform("SQ1", "KEY", &"A".repeat(MAX_V39_TEXT_CHARS + 2), true).is_none());

    for bad in [
        "",
        "   ",
        "SQ:TK",
        "enc SQ:TK",
        "SQTK HELLO",
        ":TK HELLO",
        "SQ: HELLO",
        "SQ:T HELLO",
        "SQ:T1 HELLO",
        "SQ:TK:EXTRA HELLO",
        "SQ_1:TK HELLO",
        "SQ:TK !!!",
        "SQ:TK 你好",
        "dec SQ:TK A",
        "dec SQ:TK ADG",
        "dec SQ:TK AD FG",
        "dec SQ:TK AD\u{3000}FG",
        "dec SQ:TK ADFG\u{3000}",
        "dec SQ:TK AB",
        "dec SQ:TK AD12",
        "dec SQ:TK    ",
    ] {
        assert!(
            eval_adfgvx(bad).is_none(),
            "expected None for eval_adfgvx({bad:?})"
        );
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_adfgvx(&format!("S{ch}Q:TK AB")).is_none());
        assert!(eval_adfgvx(&format!("SQ:T{ch}K AB")).is_none());
        assert!(eval_adfgvx(&format!("SQ:TK A{ch}B")).is_none());
        assert!(eval_adfgvx(&format!("dec SQ:TK AD{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("adfgvx SQ:TK A{ch}B")).is_none());
    }
}

#[test]
fn nihilist_matches_vectors_handles_ij_and_rejects_bad_input() {
    // Classic Nihilist textbook vector: sqkey=ZEBRAS, nkey=RUSSIAN, pt=DYNAMITEWINTER.
    let expected_ct = "37 106 62 36 67 47 86 26 104 53 62 77 27 55";
    let enc = try_eval_dev_tool("nihilist ZEBRAS:RUSSIAN DYNAMITEWINTER").expect("nihilist enc");
    assert_eq!(enc.primary_output, expected_ct);
    assert_eq!(enc.subtitle, "Nihilist · enc · key=7 · 14 letters");
    assert!(!enc.subtitle.contains("ZEBRAS"));
    assert!(!enc.subtitle.contains("RUSSIAN"));
    assert!(!enc.subtitle.contains("DYNAMITE"));
    assert!(!enc.subtitle.contains("106"));
    assert!(enc.color.is_none());

    let enc_alias = try_eval_dev_tool("NIHILIST ENCODE zebras:russian Dynamite, Winter! 2026")
        .expect("nihilist encode alias");
    assert_eq!(enc_alias.primary_output, expected_ct);
    assert_eq!(enc_alias.subtitle, "Nihilist · enc · key=7 · 14 letters");

    let dec = try_eval_dev_tool(&format!("nihilist dec ZEBRAS:RUSSIAN {expected_ct}"))
        .expect("nihilist dec");
    assert_eq!(dec.primary_output, "DYNAMITEWINTER");
    assert_eq!(dec.subtitle, "Nihilist · dec · key=7 · 14 letters");

    // Multiple ASCII spaces accepted on dec.
    let dec_sp =
        try_eval_dev_tool("nihilist decode ZEBRAS:RUSSIAN 37   106  62").expect("multi spaces");
    assert_eq!(dec_sp.primary_output, "DYN");
    assert_eq!(dec_sp.subtitle, "Nihilist · dec · key=7 · 3 letters");

    // J merges into I across sqkey, nkey, and plaintext; extreme sums 22 (11+11) and 110 (55+55).
    // With sqkey=J (merged to I), cell 11='I', 12='A', 55='Z'; nkey=A (12) -> A=24, Z=67.
    let extreme = try_eval_dev_tool("nihilist J:A AZ").expect("extreme sums");
    assert_eq!(extreme.primary_output, "24 67");
    let extreme_min = try_eval_dev_tool("nihilist J:I J").expect("min sum 22");
    assert_eq!(extreme_min.primary_output, "22");
    assert_eq!(extreme_min.subtitle, "Nihilist · enc · key=1 · 1 letter");
    let extreme_max = try_eval_dev_tool("nihilist A:Z Z").expect("max sum 110");
    assert_eq!(extreme_max.primary_output, "110");
    assert_eq!(extreme_max.subtitle, "Nihilist · enc · key=1 · 1 letter");
    let extreme_dec = try_eval_dev_tool("nihilist dec A:Z 110").expect("max sum dec");
    assert_eq!(extreme_dec.primary_output, "Z");
    assert_eq!(extreme_dec.subtitle, "Nihilist · dec · key=1 · 1 letter");
    let ij_rt = nihilist_transform("JAZZ", "JINX", "JUMPINGJACKS", false).expect("ij enc");
    assert_eq!(
        nihilist_transform("IAZZ", "IINX", &ij_rt.0, true).expect("ij dec"),
        ("IUMPINGIACKS".to_string(), 12)
    );

    // Exact bounds: sqkey/nkey 1..=64 (65 rejected), text 512 ok (513 rejected).
    assert!(nihilist_transform(&"A".repeat(64), &"B".repeat(64), "A", false).is_some());
    assert!(nihilist_transform(&"A".repeat(65), "B", "A", false).is_none());
    assert!(nihilist_transform("A", &"B".repeat(65), "A", false).is_none());
    let text_512 = "K".repeat(MAX_V39_TEXT_CHARS);
    assert_eq!(
        nihilist_transform("ZEBRAS", "RUSSIAN", &text_512, false)
            .expect("512 enc")
            .1,
        MAX_V39_TEXT_CHARS
    );
    assert!(nihilist_transform("ZEBRAS", "RUSSIAN", &format!("{text_512}K"), false).is_none());
    let dec_512 = "22 ".repeat(170) + "22"; // 512 bytes / chars
    assert_eq!(dec_512.len(), 512);
    assert_eq!(
        nihilist_transform("A", "A", &dec_512, true)
            .expect("512 dec")
            .1,
        171
    );
    assert!(nihilist_transform("A", "A", &format!(" {dec_512}"), true).is_none());

    for bad in [
        "",
        "   ",
        "SQ:NK",
        "enc SQ:NK",
        "SQNK HELLO",
        ":NK HELLO",
        "SQ: HELLO",
        "SQ1:NK HELLO",
        "SQ:NK1 HELLO",
        "SQ:NK:EXTRA HELLO",
        "SQ:NK 12345!!!",
        "SQ:NK 你好",
        "dec A:A +22",
        "dec A:A -22",
        "dec A:A 22a",
        "dec A:A 0",
        "dec A:A 10",
        "dec A:A 21",
        "dec A:A 27",
        "dec A:A 67",
        "dec A:A 999",
        "dec A:A 65536",
        "dec A:A 22\u{3000}22",
        "dec A:A    ",
    ] {
        assert!(
            eval_nihilist(bad).is_none(),
            "expected None for eval_nihilist({bad:?})"
        );
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_nihilist(&format!("S{ch}Q:NK AB")).is_none());
        assert!(eval_nihilist(&format!("SQ:N{ch}K AB")).is_none());
        assert!(eval_nihilist(&format!("SQ:NK A{ch}B")).is_none());
        assert!(eval_nihilist(&format!("dec A:A 22{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("nihilist SQ:NK A{ch}B")).is_none());
    }
}

#[test]
fn columnar_is_bijective_over_unicode_and_enforces_bounds() {
    // Stable sort with digits before uppercase letters: key="a1A0a"
    // upper: A(0) 1(1) A(2) 0(3) A(4) -> sorted order: [3, 1, 0, 2, 4].
    // text="0123456789AB" (12 chars, rows=3, rem=2 -> cols 0,1 len 3; cols 2,3,4 len 2):
    // col3: 3,8 | col1: 1,6,B | col0: 0,5,A | col2: 2,7 | col4: 4,9
    let enc = try_eval_dev_tool("columnar a1A0a 0123456789AB").expect("columnar enc");
    assert_eq!(enc.primary_output, "3816B05A2749");
    assert_eq!(enc.subtitle, "Columnar · enc · cols=5 · 12 chars");
    assert!(!enc.subtitle.contains("a1A0a"));
    assert!(!enc.subtitle.contains("01234"));
    assert!(!enc.subtitle.contains("3816B"));
    assert!(enc.color.is_none());

    let enc_alias =
        try_eval_dev_tool("COLUMNAR ENCODE A1a0A 0123456789AB").expect("columnar encode alias");
    assert_eq!(enc_alias.primary_output, "3816B05A2749");

    let dec = try_eval_dev_tool("columnar dec a1A0a 3816B05A2749").expect("columnar dec");
    assert_eq!(dec.primary_output, "0123456789AB");
    assert_eq!(dec.subtitle, "Columnar · dec · cols=5 · 12 chars");

    // Trailing space produced by encryption survives round-trip cleanly.
    let trail = try_eval_dev_tool("columnar AB a b").expect("trailing space enc");
    assert_eq!(trail.primary_output, "ab ");
    assert_eq!(trail.subtitle, "Columnar · enc · cols=2 · 3 chars");
    let trail_dec =
        try_eval_dev_tool(&format!("columnar decode AB {}", trail.primary_output)).expect("dec");
    assert_eq!(trail_dec.primary_output, "a b");

    // Singular char count.
    let one = try_eval_dev_tool("columnar KEY9 你").expect("single unicode char");
    assert_eq!(one.primary_output, "你");
    assert_eq!(one.subtitle, "Columnar · enc · cols=4 · 1 char");

    // Bijective property across Unicode chars, lengths, and column counts 2..=64.
    let sample_chars: Vec<char> = "NiriDesk·你好世界!café🦀0123456789XYZ".chars().collect();
    for cols in [2usize, 3, 4, 7, 16, 32, 64] {
        let key: String = (0..cols)
            .map(|i| {
                const K: &[u8] = b"b9A0z3M7";
                char::from(K[i % K.len()])
            })
            .collect();
        for len in [1usize, 2, 3, 5, 7, 13, 31, 64, 65, 128] {
            let pt: String = (0..len)
                .map(|i| sample_chars[i % sample_chars.len()])
                .collect();
            let (ct, n1) = columnar_transform(&key, &pt, false).expect("enc");
            let (rt, n2) = columnar_transform(&key.to_ascii_uppercase(), &ct, true).expect("dec");
            assert_eq!(n1, len);
            assert_eq!(n2, len);
            assert_eq!(rt, pt, "cols={cols} len={len}");
        }
    }

    // Exact bounds: key 2..=64 (1/65 rejected), text 512 ok (513 rejected).
    assert!(columnar_transform("A", "hello", false).is_none());
    assert!(columnar_transform(&"K".repeat(65), "hello", false).is_none());
    let text_512 = "é".repeat(MAX_V39_TEXT_CHARS);
    let (ct_512, n1) = columnar_transform("KEY2026", &text_512, false).expect("512 enc");
    let (rt_512, n2) = columnar_transform("KEY2026", &ct_512, true).expect("512 dec");
    assert_eq!(n1, MAX_V39_TEXT_CHARS);
    assert_eq!(n2, MAX_V39_TEXT_CHARS);
    assert_eq!(rt_512, text_512);
    assert!(columnar_transform("KEY2026", &format!("{text_512}é"), false).is_none());

    for bad in ["", "   ", "KEY", "KEY   ", "enc KEY", "K hello", "K-Y hello"] {
        assert!(
            eval_columnar(bad).is_none(),
            "expected None for eval_columnar({bad:?})"
        );
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_columnar(&format!("K{ch}Y hello")).is_none());
        assert!(eval_columnar(&format!("KEY he{ch}llo")).is_none());
        assert!(eval_columnar(&format!("KEY hello{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("columnar KEY he{ch}llo")).is_none());
    }
}

#[test]
fn v39_anti_hijack_and_unicode_whitespace_safety() {
    for bare in [
        "adfgvx",
        "nihilist",
        "columnar",
        "ADFGVX",
        "NIHILIST",
        "COLUMNAR",
        "adfgvx   ",
        "nihilist   ",
        "columnar   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    assert_eq!(
        try_eval_dev_tool(
            "adfgvx\u{3000}PH0QG64MEA1YL2NOFDZXKR3CVS5W7BJ9TI8U:GERMAN\u{3000}ATTACKAT1200AM"
        )
        .expect("adfgvx ideographic ws")
        .primary_output,
        "XGDAGGGDGDDDFDFXFFDFFVFXGXAD"
    );
    assert_eq!(
        try_eval_dev_tool("nihilist\u{3000}ZEBRAS:RUSSIAN\u{3000}DYNAMITEWINTER")
            .expect("nihilist ideographic ws")
            .primary_output,
        "37 106 62 36 67 47 86 26 104 53 62 77 27 55"
    );
    assert_eq!(
        try_eval_dev_tool("columnar\u{3000}a1A0a\u{3000}0123456789AB")
            .expect("columnar ideographic ws")
            .primary_output,
        "3816B05A2749"
    );

    // Cross-check parity vectors against am10 shell Omni-Ray v39 suite (#1879).
    for (q, expected) in [
        (
            "adfgvx NA1C3H8TB2OME5WRPD4F6G7I9J0KLQSUVXYZ:PRIVACY ATTACKAT1200AM",
            "DGDDDAGDDGAFADDFDADVDVFAADVX",
        ),
        ("adfgvx PRIVACY:CARGO attack at 1200am!", "VAFVFFAGFGVVGAVVFGXGVAGVAGVV"),
        ("adfgvx NACHTBOMBER:GEHEIM HELLO2026", "GVFFAVAFVDDVFVXVVF"),
        ("adfgvx phqgmeaylnofdxkrcvszwbuti0123456789j:aA Z9!", "GXDV"),
        ("adfgvx KEY1:ABBA café☕42", "DDVVAAFVAX"),
        ("adfgvx 0123456789:ABCDE Z", "XX"),
        (
            "nihilist ZEBRAS:RUSSIAN DYNAMITEWINTERPALACE",
            "37 106 62 36 67 47 86 26 104 53 62 77 27 55 57 66 55 36 54 27",
        ),
        ("nihilist JACK:JUMPER JAZZ + JINX!", "22 57 87 90 33 53 44 98"),
        ("nihilist SECRET:CODE Hello, World! 2026", "44 54 57 46 55 94 65 26 47 65"),
        ("nihilist ALPHA:Z J", "86"),
        ("columnar ZEBRAS WEAREDISCOVEREDFLEEATONCE", "EVLNACDTESEAROFODEECWIREE"),
        ("columnar TOMATO Hello, World!", "lrloeW,dH !ol"),
        ("columnar a1B0 NiriDesk·Rust!", "iksieR!ND·trsu"),
        ("columnar CAB 你好世界☕🦀", "好☕世🦀你界"),
        ("columnar AaBb café+rust", "c+tarfués"),
        ("columnar ZEBRAS HI", "IH"),
        ("columnar K9 X", "X"),
    ] {
        let got = try_eval_dev_tool(q).unwrap_or_else(|| panic!("expected Some for {q:?}"));
        assert_eq!(got.primary_output, expected, "parity mismatch for {q:?}");
    }
}
