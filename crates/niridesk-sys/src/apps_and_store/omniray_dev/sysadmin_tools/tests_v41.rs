//! Unit tests for Omni-Ray Offline Toolkit v41 (`wire_text_tools.rs`):
//! RFC 2045 Quoted-Printable (`qp`), DJB Netstring (`netstr`), A=1..Z=26 letter-index cipher
//! (`a1z26`), bare-word anti-hijack invariants, zero raw payload echo, exact 512-char / range caps,
//! Unicode whitespace split safety, and Bidi/control/`\u{00A0}` rejection (including decoded QP).

use super::wire_text_tools::{
    MAX_V41_TEXT_CHARS, a1z26_decode, a1z26_encode, eval_a1z26, eval_netstr, eval_qp,
    netstr_decode, netstr_encode, qp_decode, qp_encode,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\u{00A0}', '\n', '\r',
    '\t',
];

#[test]
fn qp_encodes_decodes_utf8_trailing_space_and_rejects_bad_sequences() {
    let enc = try_eval_dev_tool("qp Hello, World!").expect("qp implicit enc");
    assert_eq!(enc.primary_output, "Hello, World!");
    assert_eq!(enc.subtitle, "QP · enc · 13B -> 13B");
    assert!(!enc.subtitle.contains("Hello"));
    assert!(enc.color.is_none());

    let eq = try_eval_dev_tool("QP ENCODE a=b c").expect("qp encode alias");
    assert_eq!(eq.primary_output, "a=3Db c");
    assert_eq!(eq.subtitle, "QP · enc · 5B -> 7B");

    // Trailing space encodes as =20; internal space stays literal.
    let trail = eval_qp("enc a b ").expect("qp trailing space");
    assert_eq!(trail.primary_output, "a b=20");
    assert_eq!(trail.subtitle, "QP · enc · 4B -> 6B");
    let trail_dec = eval_qp("dec   a b=20  ").expect("qp dec outer ascii space trim");
    assert_eq!(trail_dec.primary_output, "a b ");
    assert_eq!(trail_dec.subtitle, "QP · dec · 6B -> 4B");

    // Multi-byte UTF-8 encoded as uppercase =XX without 76-col wrapping.
    let utf8 = try_eval_dev_tool("qp café 你好").expect("qp utf8");
    assert_eq!(utf8.primary_output, "caf=C3=A9 =E4=BD=A0=E5=A5=BD");
    assert_eq!(utf8.subtitle, "QP · enc · 12B -> 28B");
    let utf8_dec = try_eval_dev_tool(&format!("qp dec {}", utf8.primary_output)).expect("qp dec");
    assert_eq!(utf8_dec.primary_output, "café 你好");
    assert_eq!(utf8_dec.subtitle, "QP · dec · 28B -> 12B");

    // Case-insensitive hex escapes accepted on decode.
    let lower_hex = try_eval_dev_tool("qp decode caf=c3=a9").expect("qp lowercase hex");
    assert_eq!(lower_hex.primary_output, "café");
    assert_eq!(lower_hex.subtitle, "QP · dec · 9B -> 5B");

    // Long single line (> 76 cols) never wraps.
    let long = "a=".repeat(50);
    let (long_enc, long_in, long_out) = qp_encode(&long).expect("qp long");
    assert_eq!(long_in, 100);
    assert_eq!(long_out, 200);
    assert!(!long_enc.contains('\n'));
    assert!(!long_enc.contains("=\r"));
    assert_eq!(qp_decode(&long_enc), Some((long, 200, 100)));

    // Bare mode word without whitespace encodes literally; mode + whitespace only returns None.
    assert_eq!(try_eval_dev_tool("qp enc").expect("literal enc").primary_output, "enc");
    assert_eq!(try_eval_dev_tool("qp dec").expect("literal dec").primary_output, "dec");
    assert!(eval_qp("enc   ").is_none());
    assert!(eval_qp("dec   ").is_none());
    assert!(eval_qp("   ").is_none());

    // Exact 512-char cap (513 rejected) on both enc and dec.
    let s512 = "A".repeat(MAX_V41_TEXT_CHARS);
    assert!(qp_encode(&s512).is_some());
    assert!(qp_encode(&format!("{s512}A")).is_none());
    assert!(qp_decode(&s512).is_some());
    assert!(qp_decode(&format!("{s512}A")).is_none());

    // Reject malformed escapes, non-ASCII / out-of-range raw bytes, and invalid UTF-8.
    for bad in [
        "",
        "   ",
        "=",
        "=2",
        "=ZZ",
        "=2G",
        "=FF",
        "=C3=28",
        "a\u{3000}b",
        "café",
        "=00",
        "=07",
        "=09",
        "=0A",
        "=0D",
        "=1B",
        "=7F",
        "=C2=9B",
        "=C2=A0",
        "=D8=9C",
        "=E2=80=8B",
        "=E2=80=AE",
        "=E2=81=A0",
        "=E2=81=A6",
        "=E2=81=A9",
        "=EF=BB=BF",
    ] {
        assert!(qp_decode(bad).is_none(), "expected None for qp_decode({bad:?})");
    }

    // Forbidden chars rejected BEFORE trimming on both enc and dec.
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_qp(&format!("{ch}hello")).is_none());
        assert!(eval_qp(&format!("he{ch}llo")).is_none());
        assert!(eval_qp(&format!("hello{ch}")).is_none());
        assert!(eval_qp(&format!("dec {ch}=41")).is_none());
        assert!(eval_qp(&format!("dec =41{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("qp he{ch}llo")).is_none());
    }
    // Non-ASCII space after `dec ` must NOT be silently stripped before decode validation.
    assert!(eval_qp("dec \u{3000}hello").is_none());
}

#[test]
fn netstr_encodes_decodes_utf8_byte_lengths_and_enforces_strict_framing() {
    let enc = try_eval_dev_tool("netstr hello world!").expect("netstr implicit enc");
    assert_eq!(enc.primary_output, "12:hello world!,");
    assert_eq!(enc.subtitle, "Netstring · enc · 12B");
    assert!(!enc.subtitle.contains("hello"));
    assert!(enc.color.is_none());

    let enc_alias = try_eval_dev_tool("NETSTR ENCODE café").expect("netstr utf8");
    assert_eq!(enc_alias.primary_output, "5:café,");
    assert_eq!(enc_alias.subtitle, "Netstring · enc · 5B");

    let dec_utf8 = try_eval_dev_tool("netstr dec   5:café,  ").expect("netstr dec utf8");
    assert_eq!(dec_utf8.primary_output, "café");
    assert_eq!(dec_utf8.subtitle, "Netstring · dec · 5B");

    // 4-byte emoji payload: 2 chars = 8 UTF-8 bytes.
    let (emoji_enc, emoji_len) = netstr_encode("🦀🔥").expect("netstr emoji enc");
    assert_eq!(emoji_len, 8);
    assert_eq!(emoji_enc, "8:🦀🔥,");
    assert_eq!(netstr_decode(&emoji_enc), Some(("🦀🔥".to_owned(), 8)));

    // Colons and commas inside payload work cleanly via split_once(':').
    let nested = "a:b,c:d";
    let (nested_enc, n) = netstr_encode(nested).expect("nested enc");
    assert_eq!(nested_enc, "7:a:b,c:d,");
    assert_eq!(n, 7);
    assert_eq!(netstr_decode(&nested_enc), Some((nested.to_owned(), 7)));

    // Trailing space preserved on enc.
    let trail = eval_netstr("hi ").expect("netstr trailing space");
    assert_eq!(trail.primary_output, "3:hi ,");
    assert_eq!(trail.subtitle, "Netstring · enc · 3B");
    assert_eq!(eval_netstr("dec 3:hi ,").expect("netstr dec trail").primary_output, "hi ");

    // Bare mode word without whitespace encodes literally; mode + ws only returns None.
    assert_eq!(try_eval_dev_tool("netstr enc").expect("literal enc").primary_output, "3:enc,");
    assert_eq!(try_eval_dev_tool("netstr dec").expect("literal dec").primary_output, "3:dec,");
    assert!(eval_netstr("enc   ").is_none());
    assert!(eval_netstr("dec   ").is_none());
    assert!(eval_netstr("   ").is_none());

    // Exact 512-char cap (513 rejected).
    let s512 = "x".repeat(MAX_V41_TEXT_CHARS);
    assert_eq!(netstr_encode(&s512), Some((format!("512:{s512},"), 512)));
    assert!(netstr_encode(&format!("{s512}x")).is_none());
    let d508 = format!("507:{},", "y".repeat(507));
    assert_eq!(d508.len(), MAX_V41_TEXT_CHARS);
    assert!(netstr_decode(&d508).is_some());
    let d509 = format!("508:{},", "y".repeat(508));
    assert_eq!(d509.len(), MAX_V41_TEXT_CHARS + 1);
    assert!(netstr_decode(&d509).is_none());

    for bad in [
        "",
        "   ",
        ":,",
        "0:,",
        "00:,",
        "05:hello,",
        "+5:hello,",
        "-5:hello,",
        "5:hello",
        "5:hello,,",
        "6:hello,",
        "4:hello,",
        "5:café,", // wait: valid! excluded below
        "10000:x,",
        "abc:hello,",
        "5:hello;",
    ] {
        if bad == "5:café," {
            continue;
        }
        assert!(netstr_decode(bad).is_none(), "expected None for netstr_decode({bad:?})");
    }
    assert!(netstr_decode("4:café,").is_none());
    assert!(netstr_decode("6:café,").is_none());

    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_netstr(&format!("{ch}hi")).is_none());
        assert!(eval_netstr(&format!("h{ch}i")).is_none());
        assert!(eval_netstr(&format!("hi{ch}")).is_none());
        assert!(eval_netstr(&format!("dec {ch}2:hi,")).is_none());
        assert!(eval_netstr(&format!("dec 2:hi,{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("netstr h{ch}i")).is_none());
    }
    assert!(eval_netstr("dec \u{3000}2:hi,").is_none());
}

#[test]
fn a1z26_encodes_decodes_words_and_rejects_invalid_tokens() {
    let enc = try_eval_dev_tool("a1z26 Hello, World!").expect("a1z26 implicit enc");
    assert_eq!(enc.primary_output, "8-5-12-12-15 23-15-18-12-4");
    assert_eq!(enc.subtitle, "A1Z26 · enc · 10 letters");
    assert!(!enc.subtitle.contains("Hello"));
    assert!(enc.color.is_none());

    let single = try_eval_dev_tool("a1z26 z").expect("a1z26 singular");
    assert_eq!(single.primary_output, "26");
    assert_eq!(single.subtitle, "A1Z26 · enc · 1 letter");

    let dec_single = try_eval_dev_tool("A1Z26 DECODE 1").expect("a1z26 dec singular");
    assert_eq!(dec_single.primary_output, "A");
    assert_eq!(dec_single.subtitle, "A1Z26 · dec · 1 letter");

    // Skips 0-letter words and non-ASCII letters, collapses multiple ASCII spaces.
    let mixed = try_eval_dev_tool("a1z26 enc 123   café  !!!  a-z").expect("a1z26 mixed");
    assert_eq!(mixed.primary_output, "3-1-6 1-26");
    assert_eq!(mixed.subtitle, "A1Z26 · enc · 5 letters");

    let dec = try_eval_dev_tool("a1z26 dec   8-5-12-12-15   23-15-18-12-4  ").expect("a1z26 dec");
    assert_eq!(dec.primary_output, "HELLO WORLD");
    assert_eq!(dec.subtitle, "A1Z26 · dec · 10 letters");

    // Round-trip full alphabet A..=Z.
    let az = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let (az_enc, az_n) = a1z26_encode(az).expect("az enc");
    assert_eq!(az_n, 26);
    assert_eq!(a1z26_decode(&az_enc), Some((az.to_owned(), 26)));

    // Bare mode words encode literally; mode + whitespace only returns None.
    assert_eq!(try_eval_dev_tool("a1z26 enc").expect("literal enc").primary_output, "5-14-3");
    assert_eq!(try_eval_dev_tool("a1z26 dec").expect("literal dec").primary_output, "4-5-3");
    assert!(eval_a1z26("enc   ").is_none());
    assert!(eval_a1z26("dec   ").is_none());
    assert!(eval_a1z26("   ").is_none());

    // Exact 512-char cap (513 rejected).
    let s512 = "a".repeat(MAX_V41_TEXT_CHARS);
    assert!(a1z26_encode(&s512).is_some());
    assert!(a1z26_encode(&format!("{s512}a")).is_none());
    let d511 = vec!["1"; 256].join("-"); // 256 + 255 = 511 chars
    assert_eq!(d511.len(), 511);
    assert!(a1z26_decode(&d511).is_some());
    let d512 = format!(" {d511}");
    assert_eq!(d512.len(), 512);
    assert!(a1z26_decode(&d512).is_some());
    let d513 = format!("{d511}-1");
    assert_eq!(d513.len(), 513);
    assert!(a1z26_decode(&d513).is_none());

    // Encode rejects zero-letter inputs.
    for empty_enc in ["", "   ", "12345", "!!! ---", "你好 café?"[..6].trim()] {
        assert!(a1z26_encode(empty_enc).is_none(), "expected None for {empty_enc:?}");
    }
    assert!(a1z26_encode("你好").is_none());

    // Decode rejects leading zeros, out-of-range, empty segments, non-digits, ideographic space.
    for bad in [
        "",
        "   ",
        "0",
        "00",
        "01",
        "09",
        "27",
        "100",
        "-1",
        "1-",
        "1--2",
        "1-0-2",
        "1-27",
        "1a",
        "+1",
        "1,2",
        "1\u{3000}2",
    ] {
        assert!(a1z26_decode(bad).is_none(), "expected None for a1z26_decode({bad:?})");
    }

    // Encode splits on ASCII ' ' only: `\u{3000}` stays within one word.
    assert_eq!(
        a1z26_encode("a\u{3000}b"),
        Some(("1-2".to_owned(), 2))
    );

    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_a1z26(&format!("{ch}ab")).is_none());
        assert!(eval_a1z26(&format!("a{ch}b")).is_none());
        assert!(eval_a1z26(&format!("ab{ch}")).is_none());
        assert!(eval_a1z26(&format!("dec {ch}1-2")).is_none());
        assert!(eval_a1z26(&format!("dec 1-2{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("a1z26 a{ch}b")).is_none());
    }
}

#[test]
fn v41_bare_commands_do_not_hijack_and_ideographic_cmd_separator_works() {
    for bare in ["qp", "netstr", "a1z26", "QP", "NETSTR", "A1Z26", "qp   ", "netstr   ", "a1z26   "] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare query {bare:?} must return None");
    }
    assert_eq!(
        try_eval_dev_tool("qp\u{3000}enc\u{3000}a=b").expect("qp ideographic ws").primary_output,
        "a=3Db"
    );
    assert_eq!(
        try_eval_dev_tool("netstr\u{3000}enc\u{3000}hi")
            .expect("netstr ideographic ws")
            .primary_output,
        "2:hi,"
    );
    assert_eq!(
        try_eval_dev_tool("a1z26\u{3000}dec\u{3000}8-9")
            .expect("a1z26 ideographic ws")
            .primary_output,
        "HI"
    );
}

#[test]
fn v41_subtitles_are_pure_ascii_middle_dot_single_language() {
    for q in [
        "qp a=b ",
        "qp dec a=3Db=20",
        "netstr hello",
        "netstr dec 5:hello,",
        "a1z26 A",
        "a1z26 Hello World",
        "a1z26 dec 8-5-12-12-15",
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
