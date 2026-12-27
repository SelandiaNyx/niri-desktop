//! Unit tests for Omni-Ray Offline Toolkit v42 (`wire_frame_tools.rs`):
//! ASCII Run-Length Encoding (`rle`), BitTorrent Bencode (`bencode`), two's-complement LRC + XOR
//! BCC (`lrc`), bare-word anti-hijack invariants, zero raw payload echo, exact 512-char / range
//! caps, Unicode whitespace split safety, and Bidi/control/`\u{00A0}` rejection before trimming.

use super::wire_frame_tools::{
    MAX_V42_TEXT_CHARS, bencode_decode, bencode_encode, eval_bencode, eval_lrc, eval_rle,
    lrc_bytes, rle_decode, rle_encode,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\u{00A0}', '\n', '\r',
    '\t',
];

#[test]
fn rle_encodes_decodes_runs_and_enforces_strict_bounds() {
    let enc = try_eval_dev_tool("rle AAABBC").expect("rle implicit enc");
    assert_eq!(enc.primary_output, "3A2B1C");
    assert_eq!(enc.subtitle, "RLE · enc · 3 runs · 6 -> 6");
    assert!(!enc.subtitle.contains("AAABBC"));
    assert!(enc.color.is_none());

    let single = try_eval_dev_tool("RLE ENCODE z").expect("rle singular run");
    assert_eq!(single.primary_output, "1z");
    assert_eq!(single.subtitle, "RLE · enc · 1 run · 1 -> 2");

    let dec = try_eval_dev_tool("rle dec   3A2B1C  ").expect("rle dec trimmed");
    assert_eq!(dec.primary_output, "AAABBC");
    assert_eq!(dec.subtitle, "RLE · dec · 3 runs · 6 -> 6");

    let dec_single = try_eval_dev_tool("rle decode 4x").expect("rle dec singular");
    assert_eq!(dec_single.primary_output, "xxxx");
    assert_eq!(dec_single.subtitle, "RLE · dec · 1 run · 2 -> 4");

    // Case-sensitive runs stay separate.
    let mixed = rle_encode("aaAAa").expect("rle case sensitive");
    assert_eq!(mixed, ("2a2A1a".to_owned(), 3, 5, 6));
    assert_eq!(rle_decode("2a2A1a"), Some(("aaAAa".to_owned(), 3, 6, 5)));

    // Bare mode word encodes literally; mode + whitespace only returns None.
    assert_eq!(try_eval_dev_tool("rle enc").expect("literal enc").primary_output, "1e1n1c");
    assert_eq!(try_eval_dev_tool("rle dec").expect("literal dec").primary_output, "1d1e1c");
    assert!(eval_rle("enc   ").is_none());
    assert!(eval_rle("dec   ").is_none());
    assert!(eval_rle("   ").is_none());

    // Exact 512-char cap on encode and expanded decode.
    let s512 = "A".repeat(MAX_V42_TEXT_CHARS);
    assert_eq!(rle_encode(&s512), Some(("512A".to_owned(), 1, 512, 4)));
    assert!(rle_encode(&format!("{s512}A")).is_none());
    assert_eq!(rle_decode("512A"), Some((s512, 1, 4, 512)));
    assert!(rle_decode("513A").is_none());
    assert!(rle_decode("256A257B").is_none());
    assert!(rle_decode("256A256B").is_some());

    // Reject non-ASCII letters, digits, spaces on encode.
    for bad in ["", "   ", "A1", "A B", "café", "A!", "123"] {
        assert!(rle_encode(bad).is_none(), "expected None for rle_encode({bad:?})");
    }

    // Reject leading zero, zero count, trailing digits, missing count, invalid chars on decode.
    for bad in [
        "",
        "   ",
        "0A",
        "01A",
        "001A",
        "A",
        "3",
        "3A2",
        "3A 2B",
        "3A!",
        "1000A",
        "-1A",
        "+1A",
        "3é",
        "3A\u{3000}1B",
    ] {
        assert!(rle_decode(bad).is_none(), "expected None for rle_decode({bad:?})");
    }

    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_rle(&format!("{ch}AAA")).is_none());
        assert!(eval_rle(&format!("A{ch}A")).is_none());
        assert!(eval_rle(&format!("AAA{ch}")).is_none());
        assert!(eval_rle(&format!("dec {ch}3A")).is_none());
        assert!(eval_rle(&format!("dec 3A{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("rle A{ch}A")).is_none());
    }
    assert!(eval_rle("dec \u{3000}3A").is_none());
}

#[test]
fn bencode_encodes_decodes_canonical_ints_and_utf8_strings() {
    let i_pos = try_eval_dev_tool("bencode 42").expect("bencode int pos");
    assert_eq!(i_pos.primary_output, "i42e");
    assert_eq!(i_pos.subtitle, "Bencode · enc · int");
    assert!(i_pos.color.is_none());

    let i_zero = try_eval_dev_tool("bencode 0").expect("bencode int zero");
    assert_eq!(i_zero.primary_output, "i0e");
    assert_eq!(i_zero.subtitle, "Bencode · enc · int");

    let i_neg = try_eval_dev_tool("BENCODE ENCODE -1024").expect("bencode int neg");
    assert_eq!(i_neg.primary_output, "i-1024e");
    assert_eq!(i_neg.subtitle, "Bencode · enc · int");

    let i_min = bencode_encode(&i64::MIN.to_string()).expect("bencode i64::MIN");
    assert_eq!(i_min, (format!("i{}e", i64::MIN), "Bencode · enc · int".to_owned()));
    assert_eq!(bencode_decode(&i_min.0), Some((i64::MIN.to_string(), "Bencode · dec · int".to_owned())));

    let i_max = bencode_encode(&i64::MAX.to_string()).expect("bencode i64::MAX");
    assert_eq!(i_max, (format!("i{}e", i64::MAX), "Bencode · enc · int".to_owned()));
    assert_eq!(bencode_decode(&i_max.0), Some((i64::MAX.to_string(), "Bencode · dec · int".to_owned())));

    // Non-canonical integers encode as strings.
    for (s, expected_len) in [("00", 2), ("042", 3), ("-0", 2), ("+42", 3), ("42 ", 3)] {
        let res = bencode_encode(s).expect("bencode fallback str");
        assert_eq!(res.0, format!("{expected_len}:{s}"));
        assert_eq!(res.1, format!("Bencode · enc · {expected_len}B str"));
    }

    // UTF-8 byte length string encoding/decoding.
    let s_utf8 = try_eval_dev_tool("bencode café").expect("bencode utf8 str");
    assert_eq!(s_utf8.primary_output, "5:café");
    assert_eq!(s_utf8.subtitle, "Bencode · enc · 5B str");
    assert!(!s_utf8.subtitle.contains("café"));

    let dec_utf8 = try_eval_dev_tool("bencode dec   5:café  ").expect("bencode dec utf8");
    assert_eq!(dec_utf8.primary_output, "café");
    assert_eq!(dec_utf8.subtitle, "Bencode · dec · 5B str");

    let dec_int = try_eval_dev_tool("bencode decode   i-42e  ").expect("bencode dec int");
    assert_eq!(dec_int.primary_output, "-42");
    assert_eq!(dec_int.subtitle, "Bencode · dec · int");

    // Trailing space preserved on enc str; dec trims outer ASCII ' ' so "3:hi " becomes "3:hi" (len mismatch).
    assert_eq!(
        eval_bencode("hi ").expect("bencode trail").primary_output,
        "3:hi "
    );
    assert!(eval_bencode("dec 3:hi ").is_none());
    assert_eq!(
        eval_bencode("dec 5:a b c").expect("bencode dec inner spaces").primary_output,
        "a b c"
    );

    // Bare mode words encode literally; mode + whitespace only returns None.
    assert_eq!(try_eval_dev_tool("bencode enc").expect("literal enc").primary_output, "3:enc");
    assert_eq!(try_eval_dev_tool("bencode dec").expect("literal dec").primary_output, "3:dec");
    assert!(eval_bencode("enc   ").is_none());
    assert!(eval_bencode("dec   ").is_none());
    assert!(eval_bencode("   ").is_none());

    // Exact 512-char cap.
    let s512 = "x".repeat(MAX_V42_TEXT_CHARS);
    assert!(bencode_encode(&s512).is_some());
    assert!(bencode_encode(&format!("{s512}x")).is_none());
    let d512 = format!("508:{}", "y".repeat(508));
    assert_eq!(d512.len(), MAX_V42_TEXT_CHARS);
    assert!(bencode_decode(&d512).is_some());
    let d513 = format!("509:{}", "y".repeat(509));
    assert_eq!(d513.len(), MAX_V42_TEXT_CHARS + 1);
    assert!(bencode_decode(&d513).is_none());

    for bad in [
        "",
        "   ",
        "ie",
        "i-e",
        "i00e",
        "i042e",
        "i-0e",
        "i+42e",
        "i-042e",
        "i99999999999999999999e",
        "i42",
        "42e",
        ":",
        "0:",
        "00:",
        "05:hello",
        "+5:hello",
        "-5:hello",
        "4:hello",
        "6:hello",
        "4:café",
        "6:café",
        "10000:x",
        "abc:hello",
    ] {
        assert!(bencode_decode(bad).is_none(), "expected None for bencode_decode({bad:?})");
    }

    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_bencode(&format!("{ch}42")).is_none());
        assert!(eval_bencode(&format!("4{ch}2")).is_none());
        assert!(eval_bencode(&format!("42{ch}")).is_none());
        assert!(eval_bencode(&format!("dec {ch}i42e")).is_none());
        assert!(eval_bencode(&format!("dec i42e{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("bencode 4{ch}2")).is_none());
    }
    assert!(eval_bencode("dec \u{3000}i42e").is_none());
}

#[test]
fn lrc_computes_twos_complement_and_xor_bcc_for_text_and_hex() {
    let text_res = try_eval_dev_tool("lrc Hello").expect("lrc default text");
    // 'H'(0x48)+'e'(0x65)+'l'(0x6C)+'l'(0x6C)+'o'(0x6F) = 0x1F4 -> 0xF4 -> -0xF4 = 0x0C (12)
    // XOR = 0x48 ^ 0x65 ^ 0x6C ^ 0x6C ^ 0x6F = 0x42
    assert_eq!(text_res.primary_output, "0x0C");
    assert_eq!(text_res.subtitle, "LRC · 5B · dec=12 · XOR=0x42");
    assert!(!text_res.subtitle.contains("Hello"));
    assert!(text_res.color.is_none());

    let explicit_text = try_eval_dev_tool("LRC TEXT Hello").expect("lrc explicit text");
    assert_eq!(explicit_text.primary_output, "0x0C");
    assert_eq!(explicit_text.subtitle, "LRC · 5B · dec=12 · XOR=0x42");

    // Modbus ASCII classic frame: 01 03 00 00 00 02 -> sum = 0x06 -> LRC = 0xFA (250), XOR = 0x00
    let hex_res = try_eval_dev_tool("lrc hex   01 03:00 00:00 02  ").expect("lrc hex");
    assert_eq!(hex_res.primary_output, "0xFA");
    assert_eq!(hex_res.subtitle, "LRC · 6B · dec=250 · XOR=0x00");

    // Verify sum + lrc == 0 mod 256 invariant.
    let sample = [0x01u8, 0x03, 0x00, 0x00, 0x00, 0x02];
    let (lrc, bcc) = lrc_bytes(&sample);
    assert_eq!(sample.iter().fold(0u8, |a, &b| a.wrapping_add(b)).wrapping_add(lrc), 0);
    assert_eq!((lrc, bcc), (0xFA, 0x00));

    // Zero byte payload -> LRC 0x00, BCC 0x00.
    let zero_hex = eval_lrc("hex 00").expect("lrc zero");
    assert_eq!(zero_hex.primary_output, "0x00");
    assert_eq!(zero_hex.subtitle, "LRC · 1B · dec=0 · XOR=0x00");

    // Bare mode words hash literally in text mode; mode + whitespace only returns None.
    let lit_hex = try_eval_dev_tool("lrc hex").expect("literal hex text");
    let (lit_lrc, lit_bcc) = lrc_bytes(b"hex");
    assert_eq!(lit_hex.primary_output, format!("0x{lit_lrc:02X}"));
    assert_eq!(lit_hex.subtitle, format!("LRC · 3B · dec={lit_lrc} · XOR=0x{lit_bcc:02X}"));
    assert!(eval_lrc("text   ").is_none());
    assert!(eval_lrc("hex   ").is_none());
    assert!(eval_lrc("   ").is_none());

    // Exact 512-char text cap and 1024-hex-digit (512-byte) cap.
    assert!(eval_lrc(&"a".repeat(MAX_V42_TEXT_CHARS)).is_some());
    assert!(eval_lrc(&"a".repeat(MAX_V42_TEXT_CHARS + 1)).is_none());
    assert!(eval_lrc(&format!("hex {}", "ab".repeat(MAX_V42_TEXT_CHARS))).is_some());
    assert!(eval_lrc(&format!("hex {}", "ab".repeat(MAX_V42_TEXT_CHARS + 1))).is_none());

    for bad in [
        "hex :",
        "hex : :",
        "hex a",
        "hex abc",
        "hex zz",
        "hex 0x01",
        "hex 01;02",
        "hex \u{3000}01",
    ] {
        assert!(eval_lrc(bad).is_none(), "expected None for eval_lrc({bad:?})");
    }

    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_lrc(&format!("{ch}ab")).is_none());
        assert!(eval_lrc(&format!("a{ch}b")).is_none());
        assert!(eval_lrc(&format!("ab{ch}")).is_none());
        assert!(eval_lrc(&format!("hex {ch}01")).is_none());
        assert!(eval_lrc(&format!("hex 01{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("lrc a{ch}b")).is_none());
    }
}

#[test]
fn v42_bare_commands_do_not_hijack_and_ideographic_cmd_separator_works() {
    for bare in ["rle", "bencode", "lrc", "RLE", "BENCODE", "LRC", "rle   ", "bencode   ", "lrc   "] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare query {bare:?} must return None");
    }
    assert_eq!(
        try_eval_dev_tool("rle\u{3000}enc\u{3000}AAB").expect("rle ideographic ws").primary_output,
        "2A1B"
    );
    assert_eq!(
        try_eval_dev_tool("bencode\u{3000}enc\u{3000}7")
            .expect("bencode ideographic ws")
            .primary_output,
        "i7e"
    );
    assert_eq!(
        try_eval_dev_tool("lrc\u{3000}hex\u{3000}01 02")
            .expect("lrc ideographic ws")
            .primary_output,
        "0xFD"
    );
}

#[test]
fn v42_subtitles_are_pure_ascii_middle_dot_single_language() {
    for q in [
        "rle A",
        "rle AAABBC",
        "rle dec 3A2B1C",
        "bencode 42",
        "bencode café",
        "bencode dec i42e",
        "bencode dec 5:café",
        "lrc Hello",
        "lrc hex 01 03 00 00 00 02",
    ] {
        let res = try_eval_dev_tool(q).unwrap_or_else(|| panic!("expected Some for {q:?}"));
        assert!(
            res.subtitle.chars().all(|c| c.is_ascii() || c == '·'),
            "unexpected non-ASCII char in subtitle {:?}",
            res.subtitle
        );
        assert!(
            !res.subtitle.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
            "CJK leaked into subtitle {:?}",
            res.subtitle
        );
    }
}
