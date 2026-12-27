//! Unit tests for Omni-Ray Offline Toolkit v38 (`polycube_cipher_tools.rs`):
//! numeric-key Gronsfeld cipher (`gronsfeld`), reciprocal 13-tableau Porta cipher (`porta`),
//! 27-symbol 3x3x3 cube Trifid cipher (`trifid`), bare-word anti-hijack invariants, zero raw
//! key/text echo, exact length/range caps, and Bidi/control/`\u{00A0}` rejection.

use super::polycube_cipher_tools::{
    MAX_V38_TEXT_CHARS, eval_gronsfeld, eval_porta, eval_trifid, gronsfeld_transform,
    porta_transform, trifid_transform,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\u{00A0}', '\n', '\r',
    '\t',
];

#[test]
fn gronsfeld_matches_vectors_preserves_case_and_enforces_bounds() {
    // Classic vector: key 31415, SECRET -> VFGSJW (S+3=V, E+1=F, C+4=G, R+1=S, E+5=J, T+3=W).
    let enc = try_eval_dev_tool("gronsfeld 31415 SECRET").expect("gronsfeld implicit enc");
    assert_eq!(enc.primary_output, "VFGSJW");
    assert_eq!(enc.subtitle, "Gronsfeld · enc · key=5 · 6 letters");
    assert!(!enc.subtitle.contains("31415"));
    assert!(!enc.subtitle.contains("SECRET"));
    assert!(enc.color.is_none());

    let enc_alias =
        try_eval_dev_tool("GRONSFELD ENCODE 31415 SECRET").expect("gronsfeld encode alias");
    assert_eq!(enc_alias.primary_output, "VFGSJW");
    assert_eq!(enc_alias.subtitle, "Gronsfeld · enc · key=5 · 6 letters");

    let dec = try_eval_dev_tool("gronsfeld dec 31415 VFGSJW").expect("gronsfeld dec");
    assert_eq!(dec.primary_output, "SECRET");
    assert_eq!(dec.subtitle, "Gronsfeld · dec · key=5 · 6 letters");
    assert!(!dec.subtitle.contains("VFGSJW"));

    // Mixed case, punctuation, digits, and Unicode pass through verbatim without advancing key.
    let mixed = "Secret Message! — 你好 2026";
    let enc_mixed = try_eval_dev_tool(&format!("gronsfeld enc 31415 {mixed}"))
        .expect("gronsfeld mixed enc");
    let dec_mixed = try_eval_dev_tool(&format!(
        "gronsfeld decode 31415 {}",
        enc_mixed.primary_output
    ))
    .expect("gronsfeld mixed dec");
    assert_eq!(dec_mixed.primary_output, mixed);
    assert_eq!(dec_mixed.subtitle, "Gronsfeld · dec · key=5 · 13 letters");
    assert_eq!(enc_mixed.primary_output, "Vfgsjw Nitxdhi! — 你好 2026");

    // Digit 0 is identity; digit 9 wraps cleanly around Z->I and decrypts without underflow.
    let wrap = try_eval_dev_tool("gronsfeld 09 aZ").expect("gronsfeld wrap");
    assert_eq!(wrap.primary_output, "aI");
    assert_eq!(
        try_eval_dev_tool("gronsfeld dec 09 aI")
            .expect("gronsfeld wrap dec")
            .primary_output,
        "aZ"
    );

    // Singular letter count.
    let one = try_eval_dev_tool("gronsfeld 9 A").expect("gronsfeld single");
    assert_eq!(one.primary_output, "J");
    assert_eq!(one.subtitle, "Gronsfeld · enc · key=1 · 1 letter");

    // Exact key cap (64) and text cap (512); 65 and 513 rejected.
    assert!(gronsfeld_transform(&"5".repeat(64), "Hello", false).is_some());
    assert!(gronsfeld_transform(&"5".repeat(65), "Hello", false).is_none());
    let text_512 = "z".repeat(MAX_V38_TEXT_CHARS);
    let (ct_512, n1) = gronsfeld_transform("9876543210", &text_512, false).expect("512 enc");
    let (pt_512, n2) = gronsfeld_transform("9876543210", &ct_512, true).expect("512 dec");
    assert_eq!(n1, MAX_V38_TEXT_CHARS);
    assert_eq!(n2, MAX_V38_TEXT_CHARS);
    assert_eq!(pt_512, text_512);
    assert!(gronsfeld_transform("123", &format!("{text_512}a"), false).is_none());

    for bad in [
        "",
        "   ",
        "123",
        "123   ",
        "enc 123",
        "dec 123",
        "abc hello",
        "-12 hello",
        "+12 hello",
        "12a hello",
        "123 999!!!",
        "123 你好",
        "123 hello\u{00A0}",
    ] {
        assert!(
            eval_gronsfeld(bad).is_none(),
            "expected None for eval_gronsfeld({bad:?})"
        );
    }
    assert!(try_eval_dev_tool("gronsfeld 123 hello\u{00A0}").is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_gronsfeld(&format!("1{ch}2 hello")).is_none());
        assert!(eval_gronsfeld(&format!("12 he{ch}llo")).is_none());
        assert!(eval_gronsfeld(&format!("12 hello{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("gronsfeld 12 he{ch}llo")).is_none());
    }
}

#[test]
fn porta_is_reciprocal_preserves_case_and_enforces_bounds() {
    // Key A/B -> shift=0 swaps A..M <-> N..Z symmetrically.
    let enc_ab = try_eval_dev_tool("porta AB ABCDEFGHIJKLM").expect("porta AB");
    assert_eq!(enc_ab.primary_output, "NOPQRSTUVWXYZ");
    assert_eq!(enc_ab.subtitle, "Porta · enc · key=2 · 13 letters");
    assert!(!enc_ab.subtitle.contains("AB"));
    assert!(!enc_ab.subtitle.contains("ABCD"));
    assert!(enc_ab.color.is_none());

    let dec_ab = try_eval_dev_tool("PORTA DEC ab NOPQRSTUVWXYZ").expect("porta dec AB");
    assert_eq!(dec_ab.primary_output, "ABCDEFGHIJKLM");
    assert_eq!(dec_ab.subtitle, "Porta · dec · key=2 · 13 letters");

    // Key C/D (shift=1) reciprocal checks:
    // A(0)->13+1=O(14), M(12)->13+0=N(13), N(13)->12=M(12), O(14)->0=A(0), Z(25)->11=L(11).
    let (ct_c, _) = porta_transform("C", "AMNOZ").expect("porta C");
    let (ct_d, _) = porta_transform("D", "AMNOZ").expect("porta D");
    assert_eq!(ct_c, "ONMAL");
    assert_eq!(ct_d, "ONMAL");
    assert_eq!(porta_transform("c", "ONMAL").expect("porta C inv").0, "AMNOZ");

    // Self-inverse property across all 26 key letters and all 26 plaintext letters (both cases).
    let all_alpha = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    for kb in b'A'..=b'Z' {
        let key = String::from(char::from(kb));
        let (ct, n1) = porta_transform(&key, all_alpha).expect("porta enc");
        let (pt, n2) = porta_transform(&key.to_ascii_lowercase(), &ct).expect("porta dec");
        assert_eq!(n1, 52);
        assert_eq!(n2, 52);
        assert_eq!(pt, all_alpha, "reciprocity failed for key={key}");
    }

    // Classic Porta example: key FORTIFICATION, plaintext DEFENDTHEEASTWALLOFTHECASTLE.
    let classic = "DEFENDTHEEASTWALLOFTHECASTLE";
    let enc_cls = try_eval_dev_tool(&format!("porta encode FORTIFICATION {classic}"))
        .expect("porta classic enc");
    assert_eq!(enc_cls.subtitle, "Porta · enc · key=13 · 28 letters");
    assert!(!enc_cls.subtitle.contains("FORTIFICATION"));
    let dec_cls = try_eval_dev_tool(&format!(
        "porta decode fortification {}",
        enc_cls.primary_output
    ))
    .expect("porta classic dec");
    assert_eq!(dec_cls.primary_output, classic);

    // Non-letter/Unicode passthrough and singular letter count.
    let mixed = "Hello, 世界! 2026";
    let enc_mixed = try_eval_dev_tool(&format!("porta KEY {mixed}")).expect("porta mixed");
    let dec_mixed =
        try_eval_dev_tool(&format!("porta dec KEY {}", enc_mixed.primary_output))
            .expect("porta mixed dec");
    assert_eq!(dec_mixed.primary_output, mixed);
    assert_eq!(dec_mixed.subtitle, "Porta · dec · key=3 · 5 letters");
    assert_eq!(
        try_eval_dev_tool("porta Z a").expect("porta single").subtitle,
        "Porta · enc · key=1 · 1 letter"
    );

    // Key cap (64) and text cap (512); 65 and 513 rejected.
    assert!(porta_transform(&"K".repeat(64), "Hello").is_some());
    assert!(porta_transform(&"K".repeat(65), "Hello").is_none());
    let text_512 = "q".repeat(MAX_V38_TEXT_CHARS);
    let (ct_512, n1) = porta_transform("PORTAKEY", &text_512).expect("512 enc");
    let (pt_512, n2) = porta_transform("PORTAKEY", &ct_512).expect("512 dec");
    assert_eq!(n1, MAX_V38_TEXT_CHARS);
    assert_eq!(n2, MAX_V38_TEXT_CHARS);
    assert_eq!(pt_512, text_512);
    assert!(porta_transform("PORTAKEY", &format!("{text_512}x")).is_none());

    for bad in [
        "",
        "   ",
        "KEY",
        "KEY   ",
        "enc KEY",
        "123 hello",
        "KEY+1 hello",
        "k-y hello",
        "KEY 12345!!!",
        "KEY 你好",
        "KEY hello\u{00A0}",
    ] {
        assert!(
            eval_porta(bad).is_none(),
            "expected None for eval_porta({bad:?})"
        );
    }
    assert!(try_eval_dev_tool("porta KEY hello\u{00A0}").is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_porta(&format!("K{ch}EY hello")).is_none());
        assert!(eval_porta(&format!("KEY he{ch}llo")).is_none());
        assert!(eval_porta(&format!("KEY hello{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("porta KEY he{ch}llo")).is_none());
    }
}

#[test]
fn trifid_matches_vectors_handles_periods_and_rejects_bad_input() {
    // Classic Wikipedia Trifid cube vector:
    // Cube key: EPSDUCVWYM+ZLKXNBTFGORIJHAQ, period 5, DEFENDTHEEASTWALLOFTHECASTLE+ ->
    // First 5 symbols: D(0,1,0) E(0,0,0) F(1,2,2) E(0,0,0) N(1,2,0)
    // Stream: [0,0,1,0,1, 1,0,2,0,2, 0,0,2,0,0]
    // Triples: (0,0,1)=P, (0,1,1)=U, (0,2,0)=W, (2,0,2)=I, (2,0,0)=R? Let's verify exact indices!
    // Index map: E0 P1 S2 D3 U4 C5 V6 W7 Y8 | M9 +10 Z11 L12 K13 X14 N15 B16 T17 | F18 G19 O20 R21 I22 J23 H24 A25 Q26
    // D=3(0,1,0) E=0(0,0,0) F=18(2,0,0) E=0(0,0,0) N=15(1,2,0)
    // layers=[0,0,2,0,1], rows=[1,0,0,0,2], cols=[0,0,0,0,0]
    // triples: (0,0,2)=S, (0,1,1)=U, (0,0,0)=E, (2,0,0)=F? Wait:
    // stream = [0,0,2,0,1, 1,0,0,0,2, 0,0,0,0,0]
    // (0,0,2)=S, (0,1,1)=U, (0,0,0)=E, (2,0,0)=F, (0,0,0)=E => "SUEFE".
    let key = "EPSDUCVWYM+ZLKXNBTFGORIJHAQ";
    let pt = "DEFENDTHEEASTWALLOFTHECASTLE+";
    let enc = try_eval_dev_tool(&format!("trifid {key}:5 {pt}")).expect("trifid wiki enc");
    assert!(enc.primary_output.starts_with("SUEFE"));
    assert_eq!(enc.primary_output, "SUEFECPHSEGYYJIXIMFOFOCEJLBSP");
    assert_eq!(enc.subtitle, "Trifid · enc · period=5 · 29 symbols");
    assert!(!enc.subtitle.contains("EPSD"));
    assert!(!enc.subtitle.contains("DEFEND"));
    assert!(enc.color.is_none());

    let dec = try_eval_dev_tool(&format!("TRIFID DEC {key}:5 {}", enc.primary_output))
        .expect("trifid wiki dec");
    assert_eq!(dec.primary_output, pt);
    assert_eq!(dec.subtitle, "Trifid · dec · period=5 · 29 symbols");

    // Verify exact '+' symbol support and case-insensitive key/text filtering.
    let enc_plus = try_eval_dev_tool("trifid encode secret+:3 a+b! c? 9").expect("trifid plus");
    assert_eq!(enc_plus.subtitle, "Trifid · enc · period=3 · 4 symbols");
    let dec_plus = try_eval_dev_tool(&format!(
        "trifid decode SECRET+:3 {}",
        enc_plus.primary_output
    ))
    .expect("trifid plus dec");
    assert_eq!(dec_plus.primary_output, "A+BC");
    assert_eq!(dec_plus.subtitle, "Trifid · dec · period=3 · 4 symbols");

    // Singular symbol count.
    let one = try_eval_dev_tool("trifid + +").expect("trifid single +");
    assert_eq!(one.primary_output, "+");
    assert_eq!(one.subtitle, "Trifid · enc · period=1 · 1 symbol");

    // Default period uses extracted symbol count even when > 64; explicit > 64 rejected.
    let text_84 = "ATTACKATDAWN+".repeat(7);
    assert_eq!(text_84.len(), 91);
    let (long_ct, long_p, long_n) =
        trifid_transform("SECRET+KEY", None, &text_84, false).expect("trifid default p=91");
    assert_eq!(long_p, 91);
    assert_eq!(long_n, 91);
    let (long_pt, _, _) =
        trifid_transform("SECRET+KEY", None, &long_ct, true).expect("trifid default p=91 dec");
    assert_eq!(long_pt, text_84);
    assert!(trifid_transform("SECRET+KEY", Some(65), "HELLO", false).is_none());

    // Round-trip across periods 1..=15 with all 27 symbols.
    let all_syms = "ABCDEFGHIJKLMNOPQRSTUVWXYZ+Hello+World";
    let expected = "ABCDEFGHIJKLMNOPQRSTUVWXYZ+HELLO+WORLD";
    for p in 1..=15 {
        let (ct, eff, n) = trifid_transform("CUBE+KEY", Some(p), all_syms, false).expect("enc");
        let (pt_rt, eff2, n2) = trifid_transform("cube+key", Some(p), &ct, true).expect("dec");
        assert_eq!(eff, p);
        assert_eq!(eff2, p);
        assert_eq!(n, expected.len());
        assert_eq!(n2, expected.len());
        assert_eq!(pt_rt, expected, "period={p}");
    }

    // Exact key cap (64) and text cap (512); 65 and 513 rejected.
    assert!(trifid_transform(&"A".repeat(64), Some(1), "A", false).is_some());
    assert!(trifid_transform(&"A".repeat(65), Some(1), "A", false).is_none());
    let exact_512 = format!("+{}", "é".repeat(MAX_V38_TEXT_CHARS - 1));
    assert_eq!(
        trifid_transform("KEY", None, &exact_512, false)
            .expect("512 ok")
            .2,
        1
    );
    assert!(trifid_transform("KEY", None, &format!("{exact_512}z"), false).is_none());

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
        assert!(
            eval_trifid(bad).is_none(),
            "expected None for eval_trifid({bad:?})"
        );
    }
    assert!(try_eval_dev_tool("trifid KEY HELLO\u{00A0}").is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_trifid(&format!("K{ch}EY HELLO")).is_none());
        assert!(eval_trifid(&format!("KEY HE{ch}LLO")).is_none());
        assert!(eval_trifid(&format!("KEY HELLO{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("trifid KEY HE{ch}LLO")).is_none());
    }
}

#[test]
fn v38_anti_hijack_and_unicode_whitespace_safety() {
    for bare in [
        "gronsfeld",
        "porta",
        "trifid",
        "GRONSFELD",
        "PORTA",
        "TRIFID",
        "gronsfeld   ",
        "porta   ",
        "trifid   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    assert_eq!(
        try_eval_dev_tool("gronsfeld\u{3000}31415\u{3000}SECRET")
            .expect("gronsfeld ideographic ws")
            .primary_output,
        "VFGSJW"
    );
    assert_eq!(
        try_eval_dev_tool("porta\u{3000}AB\u{3000}ABCDEFGHIJKLM")
            .expect("porta ideographic ws")
            .primary_output,
        "NOPQRSTUVWXYZ"
    );
    assert_eq!(
        try_eval_dev_tool("trifid\u{3000}EPSDUCVWYM+ZLKXNBTFGORIJHAQ:5\u{3000}DEFENDTHEEASTWALLOFTHECASTLE+")
            .expect("trifid ideographic ws")
            .primary_output,
        "SUEFECPHSEGYYJIXIMFOFOCEJLBSP"
    );

    // Cross-check parity vectors against al10 shell Omni-Ray v38 suite.
    for (q, expected) in [
        ("gronsfeld 31415 ATTACKATDAWN", "DUXBHNBXEFZO"),
        ("gronsfeld 2026 Hello, World! 2026", "Jenrq, Wqxnd! 2026"),
        ("gronsfeld 1234 Arch Linux!", "Btfl Mkqyy!"),
        ("gronsfeld 123 café☕rust", "dcié☕swvu"),
        ("porta FORTIFICATION DEFENDTHEEASTWALLOFTHECASTLE", "SYNNJSCVRNRLAHUTUKUCVRYRLANY"),
        ("porta SALT Hello, World! 2026", "Qrquf, Jjiuq! 2026"),
        ("porta secret Arch Linux!", "Wcqp Nrefj!"),
        ("porta AB ANan", "NAna"),
        ("porta YZ ANan", "ZBzb"),
        ("porta SALT café☕rust", "ynxé☕ilfb"),
        ("trifid FELIXBALLE:5 DEFENDTHEEASTWALLOFTHECASTLE", "FBFPBCLFDMDTESYEAADLGADXHRFZ"),
        ("trifid FELIXBALLE DEFENDTHEEASTWALLOFTHECASTLE", "FIULYECFYAERLERRLRLH+MBTRVHZ"),
        ("trifid EPSDUCVWYM+ZLKXNBTFGORIJHAQ:5 DEFENDTHEEASTWALLOFTHECASTLE", "SUEFECPHSEGYYJIXIMFOFOCEJLRF"),
        ("trifid CUBE+:4 Hello, World! + Rust", "IIK+OYRVHWI+GUN"),
        ("trifid plus+:3 A+B+C+D", "PJTPMID"),
        ("trifid MONARCHY+:64 NiriDesk+", "AGTRB+XVV"),
    ] {
        let got = try_eval_dev_tool(q).unwrap_or_else(|| panic!("expected Some for {q:?}"));
        assert_eq!(got.primary_output, expected, "parity mismatch for {q:?}");
    }
}
