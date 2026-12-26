//! Unit tests for Omni-Ray Offline Toolkit v18 (`sys_codec_tools.rs`):
//! RFC 5952 IPv6 canonical compression, full 32-hex expansion, scope classification, zone ID &
//! `/prefix` validation (`ip6`), Adobe Ascii85 (`b85`) encoding/decoding with `<~...~>` framing,
//! ASCII whitespace skipping, and strict rejection of controls/Bidi/`y`/partial 1-char/overflow/
//! non-UTF-8 payloads, bitwise `u128` & Unicode-scalar Hamming distance (`ham`), bare-word
//! anti-hijack invariants, and oversized input rejection.

use std::net::Ipv6Addr;

use super::sys_codec_tools::{
    ascii85_decode, ascii85_encode, eval_b85, eval_ham, eval_ip6, format_rfc5952,
};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}',
];

#[test]
fn ip6_formats_rfc5952_and_full_expansion() {
    let cases = [
        ("::", "::"),
        ("::1", "::1"),
        ("fe80::", "fe80::"),
        ("2001:0DB8:0000:0000:0000:0000:0000:0001", "2001:db8::1"),
        // Single 16-bit zero field MUST NOT be compressed (RFC 5952 §4.2.2).
        ("2001:db8:0:1:1:1:1:1", "2001:db8:0:1:1:1:1:1"),
        // Longer run wins over shorter earlier run.
        ("2001:0:0:1:0:0:0:1", "2001:0:0:1::1"),
        // Leftmost run wins on equal-length tie (RFC 5952 §4.2.3).
        ("2001:db8:0:0:1:0:0:1", "2001:db8::1:0:0:1"),
        // IPv4-mapped canonical form (RFC 5952 §5).
        ("::ffff:c000:0201", "::ffff:192.0.2.1"),
        ("1:2:3:4:5:6:7:8", "1:2:3:4:5:6:7:8"),
    ];
    for (input, expected) in cases {
        let addr: Ipv6Addr = input.parse().expect("valid ipv6");
        assert_eq!(format_rfc5952(addr), expected, "rfc5952({input})");
    }

    let doc = try_eval_dev_tool("ip6 2001:0DB8::1").expect("ip6 doc");
    assert_eq!(doc.primary_output, "2001:db8::1");
    assert!(doc.subtitle.contains("Documentation"));
    assert!(doc.subtitle.contains("full 2001:0db8:0000:0000:0000:0000:0000:0001"));
    assert!(doc.color.is_none());
}

#[test]
fn ip6_classifies_scopes_prefixes_and_zones() {
    let scopes = [
        ("::", "Unspecified"),
        ("::1", "Loopback"),
        ("fe80::42", "Link-Local"),
        ("fc00::1", "ULA"),
        ("fd12:3456::1", "ULA"),
        ("ff02::1", "Multicast"),
        ("::ffff:192.0.2.128", "IPv4-mapped"),
        ("2001:db8::cafe", "Documentation"),
        ("2606:4700:4700::1111", "Global Unicast"),
        ("8000::1", "Reserved / Special"),
    ];
    for (addr, label) in scopes {
        let res = eval_ip6(addr).expect("scope result");
        assert!(
            res.subtitle.contains(label),
            "ip6({addr}) subtitle {:?} missing {label}",
            res.subtitle
        );
    }

    let host = eval_ip6("2001:db8::1/64").expect("host prefix");
    assert_eq!(host.primary_output, "2001:db8::1/64");
    assert!(host.subtitle.contains("host"));
    assert!(host.subtitle.contains("net 2001:db8::/64"));
    assert!(host.subtitle.contains("last 2001:db8::ffff:ffff:ffff:ffff"));

    let net = eval_ip6("2001:db8::/64").expect("network prefix");
    assert!(net.subtitle.contains("network"));

    let single = eval_ip6("::1/128").expect("single host");
    assert_eq!(single.primary_output, "::1/128");
    assert!(single.subtitle.contains("single host"));

    let all = eval_ip6("::/0").expect("default route");
    assert_eq!(all.primary_output, "::/0");
    assert!(all.subtitle.contains("net ::/0"));
    assert!(all.subtitle.contains("last ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"));

    let zoned = eval_ip6("fe80::1%eth0").expect("zoned ipv6");
    assert_eq!(zoned.primary_output, "fe80::1%eth0");
    assert!(zoned.subtitle.contains("zone %eth0"));

    let zoned_prefix = eval_ip6("FE80::1%enp3s0/64").expect("zoned prefix");
    assert_eq!(zoned_prefix.primary_output, "fe80::1%enp3s0/64");
    assert!(zoned_prefix.subtitle.contains("zone %enp3s0"));
}

#[test]
fn ip6_rejects_malformed_prefix_zone_and_bidi() {
    for bad in [
        "",
        "   ",
        "192.168.1.1",
        "not-an-ip",
        "2001:db8::1/129",
        "2001:db8::1/-1",
        "2001:db8::1/",
        "2001:db8::1/64/32",
        "2001:db8::1/abc",
        "fe80::1%",
        "fe80::1%a%b",
        "fe80::1%eth 0",
        "fe80::1%eth$0",
    ] {
        assert!(eval_ip6(bad).is_none(), "expected None for ip6({bad:?})");
    }

    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_ip6(&format!("fe80::1%eth{ch}0")).is_none(),
            "ip6 must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn b85_encodes_decodes_framing_whitespace_and_zero_groups() {
    assert_eq!(ascii85_encode(b"Man "), "9jqo^");
    assert_eq!(ascii85_encode(b"Man"), "9jqo");
    assert_eq!(ascii85_encode(b"Ma"), "9jn");
    assert_eq!(ascii85_encode(b"M"), "9`");
    assert_eq!(ascii85_encode(b"Hello"), "87cURDZ");
    assert_eq!(ascii85_encode(b"\x00\x00\x00\x00"), "z");
    // Partial zero groups MUST NOT use 'z' shorthand.
    assert_eq!(ascii85_encode(b"\x00\x00\x00"), "!!!!");
    assert_eq!(ascii85_encode(b"\x00\x00"), "!!!");
    assert_eq!(ascii85_encode(b"\x00"), "!!");
    assert_eq!(ascii85_encode(b"\xff\xff\xff\xff"), "s8W-!");

    assert_eq!(ascii85_decode("9jqo^"), Some(b"Man ".to_vec()));
    assert_eq!(ascii85_decode("<~9jqo^~>"), Some(b"Man ".to_vec()));
    assert_eq!(ascii85_decode("  <~ 9j\nqo\t^ ~>\r\n"), Some(b"Man ".to_vec()));
    assert_eq!(ascii85_decode("87cURDZ"), Some(b"Hello".to_vec()));
    assert_eq!(ascii85_decode("z"), Some(vec![0, 0, 0, 0]));
    assert_eq!(ascii85_decode("s8W-!"), Some(vec![0xff; 4]));

    let enc = try_eval_dev_tool("b85 enc Man ").expect("b85 enc trailing space");
    assert_eq!(enc.primary_output, "9jqo^");
    assert!(enc.subtitle.contains("encoded"));
    assert!(enc.color.is_none());

    let dec = try_eval_dev_tool("B85 dec <~87cU RDZ~>").expect("b85 dec framed ws");
    assert_eq!(dec.primary_output, "Hello");
    assert!(dec.subtitle.contains("decoded"));

    // Multi-byte UTF-8 round-trip.
    let utf8_enc = eval_b85("enc 你好").expect("utf8 enc");
    let utf8_dec = eval_b85(&format!("dec {}", utf8_enc.primary_output)).expect("utf8 dec");
    assert_eq!(utf8_dec.primary_output, "你好");
}

#[test]
fn b85_rejects_invalid_digits_y_partial_overflow_non_utf8_and_bidi() {
    for bad in [
        "",
        "   ",
        "enc",
        "enc   ",
        "dec",
        "dec   ",
        "auto Hello",
        "dec <~~>",
        "dec <~   ~>",
        "dec <~9jqo^",
        "dec 9jqo^~>",
        "dec <~9jqo^~>extra",
        "dec y",
        "dec v",
        "dec 9jqz^",  // 'z' mid-group
        "dec 9",      // partial 1-char group
        "dec z9",     // partial 1-char group after 'z'
        "dec s8W-\"", // u32::MAX + 1 overflow
        "dec uuuuu",  // huge overflow
        "dec z",      // decoded NUL controls rejected safely
    ] {
        assert!(eval_b85(bad).is_none(), "expected None for b85({bad:?})");
    }

    // Non-UTF-8 raw bytes decode in helper but are rejected by `eval_b85`.
    let non_utf8 = ascii85_encode(&[0xff, 0xfe, 0xfd, 0xfc]);
    assert_eq!(ascii85_decode(&non_utf8), Some(vec![0xff, 0xfe, 0xfd, 0xfc]));
    assert!(eval_b85(&format!("dec {non_utf8}")).is_none());

    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_b85(&format!("enc ok{ch}!")).is_none(),
            "b85 enc must reject control/bidi U+{:04X}",
            ch as u32
        );
        let dirty_enc = ascii85_encode(format!("ok{ch}!").as_bytes());
        assert!(
            eval_b85(&format!("dec {dirty_enc}")).is_none(),
            "b85 dec must reject decoded control/bidi U+{:04X}",
            ch as u32
        );
        assert!(
            eval_b85(&format!("dec 9jq{ch}o^")).is_none(),
            "b85 dec must reject input control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn ham_computes_bitwise_and_scalar_distances() {
    let hex = try_eval_dev_tool("ham 0xff 0x0f").expect("ham hex");
    assert_eq!(hex.primary_output, "4");
    assert!(hex.subtitle.contains("0xf0"));
    assert!(hex.subtitle.contains("0b11110000"));
    assert!(hex.color.is_none());

    let bin = eval_ham("0b1010_1010 0B0101_0101").expect("ham bin");
    assert_eq!(bin.primary_output, "8");
    assert!(bin.subtitle.contains("0xff"));

    let oct = eval_ham("0o77 0O07").expect("ham oct");
    assert_eq!(oct.primary_output, "3");
    assert!(oct.subtitle.contains("0x38"));

    let dec = eval_ham("1 4").expect("ham dec");
    assert_eq!(dec.primary_output, "2");
    assert!(dec.subtitle.contains("0x5"));
    assert!(dec.subtitle.contains("0b101"));

    let signed_all = eval_ham("-1 0").expect("ham -1 0");
    assert_eq!(signed_all.primary_output, "128");
    assert!(signed_all.subtitle.contains("128-bit"));

    let signed_one = eval_ham("-1 -2").expect("ham -1 -2");
    assert_eq!(signed_one.primary_output, "1");

    let zero = eval_ham("0x1234 0x1234").expect("ham equal");
    assert_eq!(zero.primary_output, "0");
    assert!(zero.subtitle.contains("0b0"));

    let str_ham = try_eval_dev_tool("HAM karolin | kathrin").expect("ham scalars");
    assert_eq!(str_ham.primary_output, "3");
    assert!(str_ham.subtitle.contains("3/7"));

    let unicode = eval_ham("你好世界 | 你好地球").expect("ham unicode");
    assert_eq!(unicode.primary_output, "2");
    assert!(unicode.subtitle.contains("2/4"));
}

#[test]
fn ham_rejects_dangling_pipes_mismatched_lengths_and_bidi() {
    for bad in [
        "",
        "   ",
        "|",
        "| abc",
        "abc |",
        "  |  ",
        "a | b | c",
        "ab | abc",
        "foo bar",
        "1 2 3",
        "0x 0x1",
        "0b12 0b01",
        "1__0 0",
        "-340282366920938463463374607431768211455 0",
    ] {
        assert!(eval_ham(bad).is_none(), "expected None for ham({bad:?})");
    }

    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_ham(&format!("a{ch}b | axb")).is_none(),
            "ham must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn v18_commands_reject_empty_bare_words_and_oversized_inputs() {
    for bare in [
        "ip6", "b85", "ham", "IP6", "B85", "HAM", "ip6   ", "b85   ", "ham   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    let over_limit = "a".repeat(MAX_DEV_INPUT_BYTES + 1);
    assert!(eval_ip6(&over_limit).is_none());
    assert!(eval_b85(&format!("enc {over_limit}")).is_none());
    assert!(eval_b85(&format!("dec {over_limit}")).is_none());
    assert!(eval_ham(&format!("{over_limit} | {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("ip6 {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("b85 enc {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("ham {over_limit} | {over_limit}")).is_none());
}
