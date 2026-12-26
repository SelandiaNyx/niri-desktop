//! Unit tests for Omni-Ray Offline Toolkit v19 (`net_math_tools.rs`):
//! IPv6 CIDR calculator (`cidr6`), Crockford Base32 ULID codec & CSPRNG generator (`ulid`),
//! pure stdlib FNV-1a 64/32-bit digest (`fnv`), bare-word anti-hijack invariants, control/Bidi
//! rejection, and oversized input bounds.

use super::net_math_tools::{eval_cidr6, eval_fnv, eval_ulid, fnv1a_32, fnv1a_64, ulid_decode, ulid_encode};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn cidr6_calculates_canonical_network_last_scope_and_counts() {
    let doc = try_eval_dev_tool("cidr6 2001:0DB8:0000:0000::42/48").expect("cidr6 /48");
    assert_eq!(doc.primary_output, "2001:db8::/48");
    assert!(doc.subtitle.contains("Documentation"));
    assert!(doc.subtitle.contains("last 2001:db8:0:ffff:ffff:ffff:ffff:ffff"));
    assert!(doc.subtitle.contains("65536 /64 subnets (2^16)"));
    assert!(doc.color.is_none());

    let p64 = eval_cidr6("FE80::1234/64").expect("cidr6 /64");
    assert_eq!(p64.primary_output, "fe80::/64");
    assert!(p64.subtitle.contains("Link-Local"));
    assert!(p64.subtitle.contains("last fe80::ffff:ffff:ffff:ffff"));
    assert!(p64.subtitle.contains("1 /64 subnet"));

    let p32 = eval_cidr6("2001:db8::1/32").expect("cidr6 /32");
    assert_eq!(p32.primary_output, "2001:db8::/32");
    assert!(p32.subtitle.contains("4294967296 /64 subnets (2^32)"));

    let p0 = eval_cidr6("::/0").expect("cidr6 /0");
    assert_eq!(p0.primary_output, "::/0");
    assert!(p0.subtitle.contains("Unspecified"));
    assert!(p0.subtitle.contains("last ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"));
    assert!(p0.subtitle.contains("2^64 /64 subnets"));

    let p128 = eval_cidr6("::1/128").expect("cidr6 /128");
    assert_eq!(p128.primary_output, "::1/128");
    assert!(p128.subtitle.contains("Loopback"));
    assert!(p128.subtitle.contains("last ::1"));
    assert!(p128.subtitle.contains("1 addr (2^0)"));

    let p120 = eval_cidr6("fd12:3456::ff/120").expect("cidr6 /120");
    assert_eq!(p120.primary_output, "fd12:3456::/120");
    assert!(p120.subtitle.contains("ULA"));
    assert!(p120.subtitle.contains("256 addrs (2^8)"));

    let p80 = eval_cidr6("2606:4700::1/80").expect("cidr6 /80");
    assert_eq!(p80.primary_output, "2606:4700::/80");
    assert!(p80.subtitle.contains("Global Unicast"));
    assert!(p80.subtitle.contains("2^48 addrs"));

    let mapped = eval_cidr6("::ffff:c000:0201/96").expect("cidr6 mapped");
    assert_eq!(mapped.primary_output, "::ffff:0.0.0.0/96");
    assert!(mapped.subtitle.contains("IPv4-mapped"));
    assert!(mapped.subtitle.contains("4294967296 addrs (2^32)"));

    let mcast = eval_cidr6("ff02::1/16").expect("cidr6 multicast");
    assert_eq!(mcast.primary_output, "ff02::/16");
    assert!(mcast.subtitle.contains("Multicast"));
}

#[test]
fn cidr6_rejects_missing_prefix_invalid_prefix_zone_and_bidi() {
    for bad in [
        "",
        "   ",
        "2001:db8::1",
        "2001:db8::1/",
        "2001:db8::1/129",
        "2001:db8::1/-1",
        "2001:db8::1/+64",
        "2001:db8::1/abc",
        "2001:db8::1/64/32",
        "fe80::1%eth0/64",
        "fe80::1%eth0",
        "192.168.1.0/24",
        "not-an-ip/64",
        "[2001:db8::1]/64",
    ] {
        assert!(eval_cidr6(bad).is_none(), "expected None for cidr6({bad:?})");
    }

    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_cidr6(&format!("2001:db8::{ch}1/64")).is_none(),
            "cidr6 must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn ulid_decodes_known_vector_folding_and_bounds() {
    let spec = try_eval_dev_tool("ulid 01ARZ3NDEKTSV4RRFFQ69G5FAV").expect("ulid spec");
    assert_eq!(spec.primary_output, "2016-07-30T23:54:10.259Z");
    assert!(spec.subtitle.contains("ms 1469922850259"));
    assert!(spec.subtitle.contains("rand d6764c61efb99302bd5b"));
    assert!(spec.subtitle.contains("canonical 01ARZ3NDEKTSV4RRFFQ69G5FAV"));
    assert!(spec.color.is_none());

    // Case-insensitive + Crockford folding (`O`/`o` -> `0`, `I`/`i`/`L`/`l` -> `1`).
    let folded = eval_ulid("o1arz3ndektsv4rrffq69g5fav").expect("ulid folded O");
    assert_eq!(folded.primary_output, "2016-07-30T23:54:10.259Z");
    assert!(folded.subtitle.contains("canonical 01ARZ3NDEKTSV4RRFFQ69G5FAV"));

    let folded_il = eval_ulid("OiilL000000000000000000000").expect("ulid folded I/L/O");
    assert!(folded_il.subtitle.contains("canonical 01111000000000000000000000"));

    // Nil and max 128-bit ULID boundaries.
    let nil = eval_ulid("00000000000000000000000000").expect("ulid nil");
    assert_eq!(nil.primary_output, "1970-01-01T00:00:00.000Z");
    assert!(nil.subtitle.contains("ms 0"));
    assert!(nil.subtitle.contains("rand 00000000000000000000"));

    let max = eval_ulid("7ZZZZZZZZZZZZZZZZZZZZZZZZZ").expect("ulid max");
    assert_eq!(max.primary_output, "10889-08-02T05:31:50.655Z");
    assert!(max.subtitle.contains("ms 281474976710655"));
    assert!(max.subtitle.contains("rand ffffffffffffffffffff"));

    assert_eq!(ulid_encode(0), "00000000000000000000000000");
    assert_eq!(ulid_encode(u128::MAX), "7ZZZZZZZZZZZZZZZZZZZZZZZZZ");
    assert_eq!(ulid_decode("7zzzzzzzzzzzzzzzzzzzzzzzzz"), Some(u128::MAX));
}

#[test]
fn ulid_generates_new_and_epoch_ms_and_roundtrips() {
    let generated = try_eval_dev_tool("ulid new").expect("ulid new");
    assert_eq!(generated.primary_output.len(), 26);
    assert!(generated.subtitle.contains("ULID generated"));
    assert!(ulid_decode(&generated.primary_output).is_some());
    assert!(generated.color.is_none());

    let gen_upper = try_eval_dev_tool("ULID NEW").expect("ULID NEW");
    assert_eq!(gen_upper.primary_output.len(), 26);
    assert!(ulid_decode(&gen_upper.primary_output).is_some());

    let det = try_eval_dev_tool("ulid 1700000000000").expect("ulid epoch_ms");
    assert_eq!(det.primary_output.len(), 26);
    assert!(det.subtitle.contains("2023-11-14T22:13:20.000Z"));
    assert!(det.subtitle.contains("ms 1700000000000"));

    let dec = eval_ulid(&det.primary_output).expect("decode generated ulid");
    assert_eq!(dec.primary_output, "2023-11-14T22:13:20.000Z");
    assert!(dec.subtitle.contains("ms 1700000000000"));

    let zero_ms = eval_ulid("0").expect("ulid ms 0");
    assert_eq!(zero_ms.primary_output.len(), 26);
    assert!(zero_ms.primary_output.starts_with("0000000000"));
    assert!(zero_ms.subtitle.contains("1970-01-01T00:00:00.000Z"));

    let max_ms = eval_ulid("281474976710655").expect("ulid max ms");
    assert!(max_ms.primary_output.starts_with("7ZZZZZZZZZ"));
    assert!(max_ms.subtitle.contains("10889-08-02T05:31:50.655Z"));
}

#[test]
fn ulid_rejects_u_overflow_bad_lengths_and_bidi() {
    for bad in [
        "",
        "   ",
        "01ARZ3NDEKTSV4RRFFQ69G5FAU", // forbidden `U`
        "01ARZ3NDEKTSV4RRFFQ69G5FAu", // forbidden `u`
        "80000000000000000000000000", // overflow > 7ZZZ...Z
        "ZZZZZZZZZZZZZZZZZZZZZZZZZZ", // overflow
        "01ARZ3NDEKTSV4RRFFQ69G5FA",  // 25 chars
        "01ARZ3NDEKTSV4RRFFQ69G5FAVV", // 27 chars
        "01ARZ3NDEK-SV4RRFFQ69G5FAV", // hyphen
        "281474976710656",            // MAX_ULID_MS + 1
        "-1",
        "+1000",
        "not-a-ulid",
    ] {
        assert!(eval_ulid(bad).is_none(), "expected None for ulid({bad:?})");
    }

    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_ulid(&format!("01ARZ3NDEK{ch}TSV4RRFFQ69G5FA")).is_none(),
            "ulid must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn fnv_computes_exact_vectors_without_echoing_raw_text() {
    assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
    assert_eq!(fnv1a_32(b"a"), 0xe40c_292c);
    assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
    assert_eq!(fnv1a_32(b"foobar"), 0xbf9c_f968);
    assert_eq!(fnv1a_64(b"hello world"), 0x779a_65e7_023c_d2e7);
    assert_eq!(fnv1a_32(b"hello world"), 0xd58b_3fa7);

    let res = try_eval_dev_tool("fnv foobar").expect("fnv foobar");
    assert_eq!(res.primary_output, "0x85944171f73967e8");
    assert!(res.subtitle.contains("9625390261332436968"));
    assert!(res.subtitle.contains("0xbf9cf968"));
    assert!(res.subtitle.contains("3214735720"));
    assert!(res.subtitle.contains("6 B"));
    assert!(!res.subtitle.contains("foobar"));
    assert!(!res.primary_output.contains("foobar"));
    assert!(res.color.is_none());

    let spaced = try_eval_dev_tool("FNV hello world").expect("fnv hello world");
    assert_eq!(spaced.primary_output, "0x779a65e7023cd2e7");
    assert!(spaced.subtitle.contains("0xd58b3fa7"));
    assert!(spaced.subtitle.contains("11 B"));
    assert!(!spaced.subtitle.contains("hello"));
}

#[test]
fn fnv_rejects_empty_whitespace_controls_and_bidi() {
    for bad in ["", "   ", "\t  "] {
        assert!(eval_fnv(bad).is_none(), "expected None for fnv({bad:?})");
    }

    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_fnv(&format!("ok{ch}text")).is_none(),
            "fnv must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn v19_commands_reject_bare_words_and_oversized_inputs() {
    for bare in [
        "cidr6", "ulid", "fnv", "CIDR6", "ULID", "FNV", "cidr6   ", "ulid   ", "fnv   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    let over_limit = "a".repeat(MAX_DEV_INPUT_BYTES + 1);
    assert!(eval_cidr6(&over_limit).is_none());
    assert!(eval_ulid(&over_limit).is_none());
    assert!(eval_fnv(&over_limit).is_none());
    assert!(try_eval_dev_tool(&format!("cidr6 {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("ulid {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("fnv {over_limit}")).is_none());
}
