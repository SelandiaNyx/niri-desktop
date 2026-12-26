//! Unit tests for Omni-Ray Offline Toolkit v9 (`data_tools.rs`):
//! IPv4/IPv6 scope classifier & reverse DNS PTR, `u64` bit inspector (decimal/`0x`/`0b`/`0o`,
//! nibble binary, set bits, `u32`/`u64` endianness), UTF-8 <-> lowercase hex encoder/decoder
//! (spaces/colons, non-UTF-8 fallback, control & canonical 17 Bidi/BOM/ZWSP stripping),
//! and bare-word anti-hijack invariants.

use super::data_tools::{eval_bits, eval_hex, eval_ip};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

#[test]
fn ip_classifies_ipv4_scopes_numeric_and_ptr() {
    let cases = [
        ("0.0.0.0", "Unspecified", "dec 0 · 0x00000000", "0.0.0.0.in-addr.arpa"),
        ("127.0.0.1", "Loopback", "dec 2130706433 · 0x7f000001", "1.0.0.127.in-addr.arpa"),
        ("10.0.0.5", "Private (RFC 1918)", "dec 167772165 · 0x0a000005", "5.0.0.10.in-addr.arpa"),
        ("172.16.1.2", "Private (RFC 1918)", "0xac100102", "2.1.16.172.in-addr.arpa"),
        ("192.168.1.10", "Private (RFC 1918)", "0xc0a8010a", "10.1.168.192.in-addr.arpa"),
        ("100.64.0.1", "CGNAT (100.64.0.0/10)", "0x64400001", "1.0.64.100.in-addr.arpa"),
        ("100.127.255.254", "CGNAT (100.64.0.0/10)", "0x647ffffe", "254.255.127.100.in-addr.arpa"),
        ("169.254.1.9", "Link-Local", "0xa9fe0109", "9.1.254.169.in-addr.arpa"),
        ("224.0.0.1", "Multicast", "0xe0000001", "1.0.0.224.in-addr.arpa"),
        ("192.0.2.1", "Documentation (RFC 5737)", "0xc0000201", "1.2.0.192.in-addr.arpa"),
        ("198.51.100.7", "Documentation (RFC 5737)", "0xc6336407", "7.100.51.198.in-addr.arpa"),
        ("203.0.113.42", "Documentation (RFC 5737)", "0xcb00712a", "42.113.0.203.in-addr.arpa"),
        ("255.255.255.255", "Broadcast", "dec 4294967295 · 0xffffffff", "255.255.255.255.in-addr.arpa"),
        ("1.1.1.1", "Public / Global", "dec 16843009 · 0x01010101", "1.1.1.1.in-addr.arpa"),
    ];

    for (addr, class, numeric, ptr) in cases {
        let res = try_eval_dev_tool(&format!("ip {addr}")).expect(addr);
        assert!(
            res.primary_output.contains(class),
            "{addr}: expected {class:?} in {:?}",
            res.primary_output
        );
        assert!(
            res.subtitle.contains(numeric),
            "{addr}: expected {numeric:?} in {:?}",
            res.subtitle
        );
        assert!(
            res.subtitle.contains(ptr),
            "{addr}: expected {ptr:?} in {:?}",
            res.subtitle
        );
    }

    // Just outside CGNAT (100.63.x.x and 100.128.x.x) must be Public / Global.
    for pub_ip in ["100.63.255.255", "100.128.0.0"] {
        let res = eval_ip(pub_ip).expect(pub_ip);
        assert!(res.primary_output.ends_with("Public / Global"), "{pub_ip}: {:?}", res.primary_output);
    }
}

#[test]
fn ip_classifies_ipv6_scopes_mapped_and_ptr() {
    let unspec = eval_ip("::").expect("::");
    assert_eq!(unspec.primary_output, ":: · Unspecified");
    assert!(unspec.subtitle.contains("0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.ip6.arpa"));

    let lo = try_eval_dev_tool("ip ::1").expect("::1");
    assert_eq!(lo.primary_output, "::1 · Loopback");
    assert!(lo.subtitle.contains("1.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.ip6.arpa"));

    let ula = eval_ip("fd12:3456:789a::1").expect("ula");
    assert!(ula.primary_output.contains("ULA (fc00::/7)"));
    assert!(ula.subtitle.contains("ip6.arpa"));

    let ll = eval_ip("fe80::1").expect("link-local");
    assert!(ll.primary_output.contains("Link-Local"));

    let mc = eval_ip("ff02::1").expect("multicast");
    assert!(mc.primary_output.contains("Multicast"));

    let doc = eval_ip("2001:db8::1").expect("doc");
    assert!(doc.primary_output.contains("Documentation (RFC 3849)"));
    assert!(doc.subtitle.contains("8.b.d.0.1.0.0.2.ip6.arpa"));

    let mapped = eval_ip("::ffff:192.168.1.1").expect("mapped");
    assert!(mapped.primary_output.contains("IPv4-mapped IPv6 (Private (RFC 1918))"));
    assert!(mapped.subtitle.contains("mapped 192.168.1.1"));
    assert!(mapped.subtitle.contains("0xc0a80101"));
    assert!(mapped.subtitle.contains("ip6.arpa"));

    let pub6 = eval_ip("2606:4700:4700::1111").expect("pub6");
    assert!(pub6.primary_output.contains("Public / Global"));
    assert!(pub6.subtitle.contains("1.1.1.1."));
    assert!(pub6.subtitle.ends_with(".ip6.arpa"));
}

#[test]
fn ip_rejects_invalid_and_cidr_inputs() {
    for bad in ["", "   ", "999.0.0.1", "10.0.0.1/24", "fe80::1%eth0", "127.0.0.1:80", "not-an-ip", "1.2.3.4 extra"] {
        assert!(eval_ip(bad).is_none(), "expected None for ip {bad:?}");
    }
}

#[test]
fn bits_inspects_all_radices_nibbles_positions_and_endianness() {
    let zero = eval_bits("0").expect("0");
    assert_eq!(zero.primary_output, "0x0 · 0b0000");
    assert_eq!(
        zero.subtitle,
        "dec 0 · pop 0 · lz 64 · tz 64 · width 1 · bits none · u32 BE 0x00000000 / LE 0x00000000"
    );

    for lit in ["42", "0x2a", "0X2A", "0b10_1010", "0o52", "0_042"] {
        let res = try_eval_dev_tool(&format!("bits {lit}")).expect(lit);
        assert_eq!(res.primary_output, "0x2a · 0b0010 1010", "lit={lit}");
        assert!(res.subtitle.contains("dec 42 · pop 3 · lz 58 · tz 1 · width 6"), "lit={lit}");
        assert!(res.subtitle.contains("bits [1,3,5]"), "lit={lit}");
        assert!(res.subtitle.contains("u32 BE 0x0000002a / LE 0x2a000000"), "lit={lit}");
    }

    let u32_val = eval_bits("0x1234_5678").expect("u32");
    assert!(u32_val.subtitle.contains("pop 13"));
    assert!(u32_val.subtitle.contains("bits ["));
    assert!(u32_val.subtitle.contains("u32 BE 0x12345678 / LE 0x78563412"));

    let u64_val = eval_bits("0x0102_0304_0506_0708").expect("u64");
    assert!(u64_val.subtitle.contains("pop 13"));
    assert!(u64_val.subtitle.contains("u64 BE 0x0102030405060708 / LE 0x0807060504030201"));

    // > 16 set bits suppresses explicit bit-position list.
    let many = eval_bits("0xffff_ffff_ffff_ffff").expect("u64::MAX");
    assert!(many.primary_output.starts_with("0xffffffffffffffff · 0b1111 1111"));
    assert!(many.subtitle.contains("pop 64 · lz 0 · tz 0 · width 64"));
    assert!(!many.subtitle.contains("bits ["));
    assert!(many.subtitle.contains("u64 BE 0xffffffffffffffff / LE 0xffffffffffffffff"));
}

#[test]
fn bits_rejects_invalid_and_overflow_inputs() {
    for bad in [
        "",
        "   ",
        "-1",
        "+1",
        "0x",
        "0b",
        "0o",
        "0x_1",
        "0x1_",
        "1__0",
        "0b102",
        "0o89",
        "0xgg",
        "18446744073709551616",
        "1 2",
    ] {
        assert!(eval_bits(bad).is_none(), "expected None for bits {bad:?}");
    }
}

#[test]
fn hex_encodes_and_decodes_with_spaces_and_colons() {
    let enc = try_eval_dev_tool("hex enc Hi!").expect("hex enc");
    assert_eq!(enc.primary_output, "486921");
    assert_eq!(enc.subtitle, "UTF-8 -> hex (3 B -> 6 hex chars)");

    let enc_utf8 = eval_hex("ENCODE λ").expect("utf8 enc");
    assert_eq!(enc_utf8.primary_output, "cebb");
    assert_eq!(enc_utf8.subtitle, "UTF-8 -> hex (2 B -> 4 hex chars)");

    for dec_in in ["486921", "48 69 21", "48:69:21", "48: 69  21", "486921:"] {
        let dec = try_eval_dev_tool(&format!("hex dec {dec_in}")).expect(dec_in);
        assert_eq!(dec.primary_output, "Hi!", "input={dec_in:?}");
        assert_eq!(dec.subtitle, "hex decoded (UTF-8 · 3 B)", "input={dec_in:?}");
    }

    let upper = eval_hex("DECODE CE:BB").expect("upper hex");
    assert_eq!(upper.primary_output, "λ");
    assert_eq!(upper.subtitle, "hex decoded (UTF-8 · 2 B)");
}

#[test]
fn hex_handles_non_utf8_controls_and_canonical_17_bidi_chars() {
    // Invalid UTF-8 returns byte count & hex summary.
    let bad_utf8 = eval_hex("dec ff fe 80").expect("non-utf8");
    assert_eq!(bad_utf8.primary_output, "3 B (non-UTF-8: fffe80)");
    assert_eq!(bad_utf8.subtitle, "hex decoded · invalid UTF-8 · 3 B");

    // Unsafe-only (C0/DEL/C1 + RLO/BOM) returns byte count & hex summary.
    let ctrl_only = eval_hex("dec 00 07 1b 7f c280 c29f e280ae efbbbf").expect("ctrl only");
    assert!(ctrl_only.primary_output.starts_with("14 B (unsafe/control only: 00071b7fc280c29fe280aeefbbbf)"));
    assert!(ctrl_only.subtitle.contains("stripped 8 control/bidi char(s)"));

    // Mixed safe + all 17 canonical Bidi/BOM/ZWSP chars + C0/DEL/C1 controls.
    let dirty_str = "a\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\u{0000}\u{001B}\u{007F}\u{009B}z";
    let encoded = eval_hex(&format!("enc {dirty_str}")).expect("enc dirty");
    let decoded = eval_hex(&format!("dec {}", encoded.primary_output)).expect("dec dirty");
    assert_eq!(decoded.primary_output, "az");
    assert!(decoded.subtitle.contains("stripped 21 unsafe char(s)"));
    for text in [&decoded.primary_output, &decoded.subtitle] {
        assert!(!text.chars().any(char::is_control));
        assert!(!text.chars().any(|c| matches!(
            c,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )));
    }
}

#[test]
fn hex_rejects_malformed_inputs_and_v9_commands_never_hijack_bare_words() {
    for bad in ["enc", "dec", "enc   ", "dec   ", "dec :::", "dec 4", "dec 48 6", "dec zz", "raw 4869"] {
        assert!(eval_hex(bad).is_none(), "expected None for hex {bad:?}");
    }
    for bare in ["ip", "bits", "hex", "IP", "BITS", "HEX", "ip   ", "bits   ", "hex   ", "hex enc", "hex dec"] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare query {bare:?} must return None");
    }
}
