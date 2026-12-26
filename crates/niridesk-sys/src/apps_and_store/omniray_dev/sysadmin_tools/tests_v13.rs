//! Unit tests for Omni-Ray Offline Toolkit v13 (`encoding_tools.rs`):
//! RFC 4648 Base32 vectors, padding/trailing-bit validation, canonical 17 Bidi/BOM/ZWSP & control
//! sanitization, invalid UTF-8 lowercase hex fallback, offline JSON validator/minifier with
//! iterative depth cap (`<= 127` matching `serde_json` 1.0.156), bidirectional canonical Roman
//! numeral conversion (`1..=3999` exhaustive round-trip), bare-word anti-hijack, and size caps.

use super::encoding_tools::{eval_b32, eval_json, eval_roman};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

fn is_bidi_or_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

#[test]
fn b32_matches_rfc4648_vectors_and_ignores_case_spaces_hyphens() {
    let vectors = [
        ("f", "MY======"),
        ("fo", "MZXQ===="),
        ("foo", "MZXW6==="),
        ("foob", "MZXW6YQ="),
        ("fooba", "MZXW6YTB"),
        ("foobar", "MZXW6YTBOI======"),
    ];

    for (plain, expected) in vectors {
        let enc = try_eval_dev_tool(&format!("b32 enc {plain}")).expect("b32 enc");
        assert_eq!(enc.primary_output, expected);
        assert_eq!(
            enc.subtitle,
            format!("UTF-8 -> Base32 ({} B -> {} chars)", plain.len(), expected.len())
        );
        assert!(enc.color.is_none());

        let dec = try_eval_dev_tool(&format!("B32 dec {expected}")).expect("b32 dec");
        assert_eq!(dec.primary_output, plain);
        assert_eq!(dec.subtitle, format!("Base32 decoded (UTF-8 · {} B)", plain.len()));
        assert!(dec.color.is_none());
    }

    let spaced = try_eval_dev_tool("b32 decode mzxw-6ytb oi== ====").expect("spaced lower b32");
    assert_eq!(spaced.primary_output, "foobar");

    let utf8_enc = eval_b32("encode 你好 🦀").expect("utf8 b32 enc");
    let utf8_dec = eval_b32(&format!("dec {}", utf8_enc.primary_output)).expect("utf8 b32 dec");
    assert_eq!(utf8_dec.primary_output, "你好 🦀");
}

#[test]
fn b32_sanitizes_controls_bidi_and_formats_invalid_utf8_as_hex() {
    let dirty = "Hi\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\u{0000}\u{0007}\u{001B}\u{007F}\u{009B}!";
    let enc = eval_b32(&format!("enc {dirty}")).expect("dirty b32 enc");
    let dec = eval_b32(&format!("dec {}", enc.primary_output)).expect("dirty b32 dec");
    assert_eq!(dec.primary_output, "Hi!");
    assert!(dec.subtitle.contains("stripped"));
    for text in [&dec.primary_output, &dec.subtitle] {
        assert!(!text.chars().any(char::is_control));
        assert!(!text.chars().any(is_bidi_or_invisible));
    }

    let only_dirty = "\u{061C}\u{200B}\u{202E}\u{2066}\u{2069}\u{FEFF}\u{0000}\u{001B}\u{007F}\u{009B}";
    let enc_only = eval_b32(&format!("enc {only_dirty}")).expect("only dirty enc");
    let dec_only = eval_b32(&format!("dec {}", enc_only.primary_output)).expect("only dirty dec");
    assert!(dec_only.primary_output.contains("control/bidi only"));
    assert!(!dec_only.primary_output.chars().any(char::is_control));
    assert!(!dec_only.primary_output.chars().any(is_bidi_or_invisible));

    // [0xFF, 0xFE] in RFC 4648 Base32 is `777A====` (11111 11111 11111 00000).
    let invalid_utf8 = eval_b32("dec 777A====").expect("invalid utf8 b32");
    assert_eq!(invalid_utf8.primary_output, "fffe");
    assert_eq!(invalid_utf8.subtitle, "Base32 decoded · invalid UTF-8 · 2 B");
}

#[test]
fn b32_rejects_malformed_alphabet_padding_and_trailing_bits() {
    let bad_inputs = [
        "enc",
        "dec",
        "dec   ---   ",
        "foo bar",
        "dec 0189====",
        "dec MY=",
        "dec MZXW6",
        "dec MZXW6=",
        "dec MZXW6==",
        "dec M=======",
        "dec MZX=====",
        "dec MZXW6Y==",
        "dec ========",
        "dec MY=A====",
        "dec MZ======", // non-zero trailing bits (`01`)
        "dec MZXW7===", // non-zero trailing bit (`1`)
        "dec MZXW6YTB========",
    ];
    for bad in bad_inputs {
        assert!(eval_b32(bad).is_none(), "expected None for {bad:?}");
    }
}

#[test]
fn json_validates_minifies_reports_all_root_types_and_escapes_bidi() {
    let obj = try_eval_dev_tool("json { \"a\": 1, \"b\": [2, {\"c\": true}] }").expect("json obj");
    assert_eq!(obj.primary_output, r#"{"a":1,"b":[2,{"c":true}]}"#);
    assert_eq!(obj.subtitle, "JSON object · 2 keys · depth 3 · 33 -> 26 B (-7 B)");
    assert!(obj.color.is_none());

    let one_key = eval_json(r#"{"k":1}"#).expect("one key");
    assert_eq!(one_key.subtitle, "JSON object · 1 key · depth 1 · 7 -> 7 B (0 B)");

    let arr = eval_json("[ 1, 2, 3 ]").expect("json array");
    assert_eq!(arr.primary_output, "[1,2,3]");
    assert_eq!(arr.subtitle, "JSON array · 3 elements · depth 1 · 11 -> 7 B (-4 B)");

    let one_elem = eval_json("[true]").expect("one elem");
    assert_eq!(one_elem.subtitle, "JSON array · 1 element · depth 1 · 6 -> 6 B (0 B)");

    let s = eval_json(r#""hi {[}] \\ \"ok\"""#).expect("json string");
    assert_eq!(s.primary_output, r#""hi {[}] \\ \"ok\"""#);
    assert!(s.subtitle.starts_with("JSON string · "));
    assert!(s.subtitle.contains("depth 0"));

    let num = eval_json("42.5").expect("json number");
    assert_eq!(num.primary_output, "42.5");
    assert_eq!(num.subtitle, "JSON number · depth 0 · 4 -> 4 B (0 B)");

    let b = eval_json("false").expect("json bool");
    assert_eq!(b.primary_output, "false");
    assert_eq!(b.subtitle, "JSON bool · depth 0 · 5 -> 5 B (0 B)");

    let null_val = eval_json("null").expect("json null");
    assert_eq!(null_val.primary_output, "null");
    assert_eq!(null_val.subtitle, "JSON null · depth 0 · 4 -> 4 B (0 B)");

    let bidi_json = "{\"x\":\"\u{061C}\u{200B}\u{202E}\u{2066}\u{FEFF}\u{007F}\u{009B}\"}";
    let clean = eval_json(bidi_json).expect("bidi json");
    assert!(!clean.primary_output.chars().any(char::is_control));
    assert!(!clean.primary_output.chars().any(is_bidi_or_invisible));
    assert!(clean.subtitle.contains("(+"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&clean.primary_output).ok(),
        serde_json::from_str::<serde_json::Value>(bidi_json).ok()
    );
}

#[test]
fn json_enforces_iterative_depth_limit_and_rejects_invalid_syntax() {
    let depth_127 = format!("{}{}", "[".repeat(127), "]".repeat(127));
    let ok = eval_json(&depth_127).expect("depth 127 allowed");
    assert_eq!(ok.subtitle, "JSON array · 1 element · depth 127 · 254 -> 254 B (0 B)");

    let depth_128 = format!("{}{}", "[".repeat(128), "]".repeat(128));
    assert!(eval_json(&depth_128).is_none());

    let depth_200 = format!("{}{}", "[".repeat(200), "]".repeat(200));
    assert!(eval_json(&depth_200).is_none());

    for bad in [
        "{a: 1}",
        "[1, 2,]",
        r#"{"a": 1} extra"#,
        "NaN",
        "Infinity",
        "{]",
        r#""unclosed"#,
        "[[[",
    ] {
        assert!(eval_json(bad).is_none(), "expected None for invalid JSON {bad:?}");
    }
}

#[test]
fn roman_round_trips_full_range_and_rejects_non_canonical_inputs() {
    let samples = [
        ("1", "I"),
        ("4", "IV"),
        ("9", "IX"),
        ("42", "XLII"),
        ("99", "XCIX"),
        ("400", "CD"),
        ("944", "CMXLIV"),
        ("1999", "MCMXCIX"),
        ("2026", "MMXXVI"),
        ("3888", "MMMDCCCLXXXVIII"),
        ("3999", "MMMCMXCIX"),
    ];
    for (dec, rom) in samples {
        let to_rom = try_eval_dev_tool(&format!("roman {dec}")).expect("int to roman");
        assert_eq!(to_rom.primary_output, rom);
        assert_eq!(to_rom.subtitle, format!("{dec} = {rom} (Roman numeral)"));
        assert!(to_rom.color.is_none());

        let to_int = try_eval_dev_tool(&format!("ROMAN {}", rom.to_ascii_lowercase()))
            .expect("roman to int");
        assert_eq!(to_int.primary_output, dec);
        assert_eq!(to_int.subtitle, format!("{rom} = {dec} (decimal)"));
        assert!(to_int.color.is_none());
    }

    for n in 1u16..=3999 {
        let rom = eval_roman(&n.to_string()).expect("valid int").primary_output;
        let back = eval_roman(&rom).expect("valid roman").primary_output;
        assert_eq!(back, n.to_string(), "round-trip mismatch for {n} -> {rom}");
    }

    let invalid = [
        "0",
        "4000",
        "99999",
        "-1",
        "+5",
        "1_000",
        "IIII",
        "VV",
        "IC",
        "IL",
        "XM",
        "IM",
        "ID",
        "XD",
        "VX",
        "VL",
        "VC",
        "VD",
        "VM",
        "LC",
        "LD",
        "LM",
        "DM",
        "IXI",
        "IIV",
        "MMMM",
        "ABCD",
        "MMMDCCCLXXXVIIII",
    ];
    for bad in invalid {
        assert!(eval_roman(bad).is_none(), "expected None for {bad:?}");
    }
}

#[test]
fn v13_commands_reject_empty_bare_words_and_oversized_inputs() {
    for bare in ["b32", "json", "roman", "B32", "JSON", "ROMAN", "b32   ", "json   ", "roman   "] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare query {bare:?} must return None");
    }

    assert!(eval_b32("").is_none());
    assert!(eval_json("").is_none());
    assert!(eval_json("   \t\n").is_none());
    assert!(eval_roman("").is_none());
    assert!(eval_roman("   \t\n").is_none());

    let over_limit = "a".repeat(MAX_DEV_INPUT_BYTES + 1);
    assert!(eval_b32(&format!("enc {over_limit}")).is_none());
    assert!(eval_json(&format!("\"{over_limit}\"")).is_none());
    assert!(eval_roman(&over_limit).is_none());
    assert!(try_eval_dev_tool(&format!("b32 enc {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("json \"{over_limit}\"")).is_none());
    assert!(try_eval_dev_tool(&format!("roman {over_limit}")).is_none());
}
