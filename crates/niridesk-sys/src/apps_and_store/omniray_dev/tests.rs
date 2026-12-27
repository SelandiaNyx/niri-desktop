//! Unit tests for `omniray_dev` covering core utilities, Cron/HTTP/errno/signal/Unicode tools,
//! and strict anti-hijack checks ensuring bare words never steal desktop app search.

use super::core_tools::{eval_b64_decode, eval_url_decode};
use super::sysadmin_tools::eval_cron_at;
use super::try_eval_dev_tool;

#[test]
fn chmod_converts_octal_symbolic_and_special_bits() {
    let r755 = try_eval_dev_tool("chmod 755").unwrap();
    assert_eq!(r755.primary_output, "rwxr-xr-x");
    assert_eq!(r755.subtitle, "0755 · u=rwx, g=rx, o=rx");

    let r0644 = try_eval_dev_tool("chmod 0644").unwrap();
    assert_eq!(r0644.primary_output, "rw-r--r--");
    assert!(r0644.subtitle.starts_with("0644"));

    let r4755 = try_eval_dev_tool("chmod 4755").unwrap();
    assert_eq!(r4755.primary_output, "rwsr-xr-x");

    let r1777 = try_eval_dev_tool("chmod 1777").unwrap();
    assert_eq!(r1777.primary_output, "rwxrwxrwt");

    let sym = try_eval_dev_tool("chmod -rw-r--r--").unwrap();
    assert_eq!(sym.primary_output, "0644");
    assert!(sym.subtitle.starts_with("-rw-r--r--"));

    assert!(try_eval_dev_tool("chmod 888").is_none());
    assert!(try_eval_dev_tool("chmod").is_none());
    assert!(try_eval_dev_tool("firefox").is_none());
}

#[test]
fn ipv4_cidr_handles_normal_31_32_and_0_prefixes() {
    let c24 = try_eval_dev_tool("192.168.1.42/24").unwrap();
    assert_eq!(c24.primary_output, "192.168.1.0/24");
    assert!(c24.subtitle.contains("Mask 255.255.255.0"));
    assert!(c24.subtitle.contains("192.168.1.1 - 192.168.1.254"));
    assert!(c24.subtitle.contains("Hosts 254"));

    let c31 = try_eval_dev_tool("cidr 10.0.0.1/31").unwrap();
    assert_eq!(c31.primary_output, "10.0.0.0/31");
    assert!(c31.subtitle.contains("RFC 3021"));
    assert!(c31.subtitle.contains("Hosts 2"));

    let c32 = try_eval_dev_tool("10.0.0.9/32").unwrap();
    assert_eq!(c32.primary_output, "10.0.0.9/32");
    assert!(c32.subtitle.contains("Hosts 1"));

    let c0 = try_eval_dev_tool("1.2.3.4/0").unwrap();
    assert_eq!(c0.primary_output, "0.0.0.0/0");
    assert!(c0.subtitle.contains("Mask 0.0.0.0"));

    assert!(try_eval_dev_tool("192.168.1.0/33").is_none());
}

#[test]
fn base64_url_sha256_and_uuid_v4_work_offline() {
    let enc = try_eval_dev_tool("b64 hello").unwrap();
    assert_eq!(enc.primary_output, "aGVsbG8=");
    assert_eq!(try_eval_dev_tool("b64dec aGVsbG8=").unwrap().primary_output, "hello");
    assert_eq!(try_eval_dev_tool("unbase64 aGVsbG8").unwrap().primary_output, "hello");
    assert!(try_eval_dev_tool("b64dec !!!invalid!!!").is_none());

    let uenc = try_eval_dev_tool("urlencode a+b 你好").unwrap();
    assert_eq!(uenc.primary_output, "a%2Bb%20%E4%BD%A0%E5%A5%BD");
    assert_eq!(
        try_eval_dev_tool("urldecode a%2Bb%20%E4%BD%A0%E5%A5%BD")
            .unwrap()
            .primary_output,
        "a+b 你好"
    );
    assert!(try_eval_dev_tool("urldecode %ZZ").is_none());

    let h = try_eval_dev_tool("sha256 hello").unwrap();
    assert_eq!(
        h.primary_output,
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );

    let u1 = try_eval_dev_tool("uuid").unwrap().primary_output;
    let u2 = try_eval_dev_tool("UUID4").unwrap().primary_output;
    assert_eq!(u1.len(), 36);
    assert_eq!(&u1[14..15], "4");
    assert!(matches!(&u1[19..20], "8" | "9" | "a" | "b"));
    assert_ne!(u1, u2);
}

#[test]
fn cron_humanizer_and_next_fire_handles_macros_dom_dow_or_and_leap_years() {
    // 2025-01-03 10:12:00 UTC (Friday)
    let fri_utc = 1_735_899_120_i64;

    let daily = eval_cron_at("@daily", fri_utc, 0).unwrap();
    assert_eq!(daily.primary_output, "At 00:00");
    assert!(daily.subtitle.contains("0 0 * * *"));
    assert!(daily.subtitle.contains("Next: 2025-01-04 00:00"));

    let work = eval_cron_at("*/15 9-17 * * 1-5", fri_utc, 0).unwrap();
    assert_eq!(work.primary_output, "Every 15 min, 09:00-17:59, Mon-Fri");
    assert!(work.subtitle.contains("Next: 2025-01-03 10:15"));

    let sun7 = eval_cron_at("0 3 * * 7", fri_utc, 0).unwrap();
    assert_eq!(sun7.primary_output, "At 03:00 on Sun");
    assert!(sun7.subtitle.contains("Next: 2025-01-05 03:00"));

    // Vixie OR semantics: 15th of month OR Sunday -> hits Sunday Jan 5 before Jan 15.
    let or_case = eval_cron_at("0 0 15 * 0", fri_utc, 0).unwrap();
    assert!(or_case.subtitle.contains("Next: 2025-01-05 00:00"));

    // Leap-day jump: 2025 -> 2028-02-29
    let leap = eval_cron_at("0 0 29 2 *", fri_utc, 0).unwrap();
    assert!(leap.subtitle.contains("Next: 2028-02-29 00:00"));

    // Impossible date & invalid syntax cleanly return None.
    assert!(eval_cron_at("0 0 31 2 *", fri_utc, 0).is_none());
    assert!(eval_cron_at("*/0 * * * *", fri_utc, 0).is_none());
    assert!(eval_cron_at("10-5 * * * *", fri_utc, 0).is_none());
    assert!(eval_cron_at("0 0 * *", fri_utc, 0).is_none());
}

#[test]
fn http_errno_signal_unicode_and_anti_hijack_work() {
    let h429 = try_eval_dev_tool("http 429").unwrap();
    assert_eq!(h429.primary_output, "429 Too Many Requests");
    assert!(h429.subtitle.contains("4xx Client Error"));

    let h418 = try_eval_dev_tool("http teapot").unwrap();
    assert_eq!(h418.primary_output, "418 I'm a teapot");
    assert!(try_eval_dev_tool("http 999").is_none());

    let e13 = try_eval_dev_tool("errno 13").unwrap();
    assert_eq!(e13.primary_output, "EACCES (13)");
    assert_eq!(try_eval_dev_tool("errno acces").unwrap().primary_output, "EACCES (13)");
    assert_eq!(try_eval_dev_tool("errno epipe").unwrap().primary_output, "EPIPE (32)");
    assert!(try_eval_dev_tool("errno 9999").is_none());

    let s9 = try_eval_dev_tool("sig 9").unwrap();
    assert_eq!(s9.primary_output, "SIGKILL (9)");
    assert_eq!(try_eval_dev_tool("signal term").unwrap().primary_output, "SIGTERM (15)");
    assert_eq!(try_eval_dev_tool("sig SIGUSR1").unwrap().primary_output, "SIGUSR1 (10)");
    assert!(try_eval_dev_tool("sig 99").is_none());

    let crab = try_eval_dev_tool("char 🦀").unwrap();
    assert_eq!(crab.primary_output, "U+1F980 · 🦀");
    assert!(crab.subtitle.contains("UTF-8: F0 9F A6 80 (4 B)"));
    assert!(crab.subtitle.contains("DEC 129408"));

    let uplus = try_eval_dev_tool("unicode U+0041").unwrap();
    assert_eq!(uplus.primary_output, "U+0041 · A");

    let ctrl = try_eval_dev_tool("char 0x0A").unwrap();
    assert_eq!(ctrl.primary_output, "U+000A · LF");

    // UTF-16 surrogate rejected
    assert!(try_eval_dev_tool("char U+D800").is_none());

    let utf8 = try_eval_dev_tool("utf8 你好").unwrap();
    assert_eq!(utf8.primary_output, "E4 BD A0 E5 A5 BD");
    assert!(utf8.subtitle.contains("6 B · 2 chars · U+4F60 U+597D"));

    // Anti-hijack: bare keywords must never steal desktop app search.
    for bare in [
        "http", "cron", "signal", "sig", "errno", "char", "unicode", "utf8", "umask",
    ] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare word {bare} must return None");
    }
}

#[test]
fn umask_ipv6_cidr_hidpi_and_data_rates_work_without_hijack() {
    use crate::apps_and_store::omniray_eval::eval_omni_expression;

    let u022 = try_eval_dev_tool("umask 022").unwrap();
    assert_eq!(u022.primary_output, "file 0644 (rw-r--r--) · dir 0755 (rwxr-xr-x)");
    assert!(u022.subtitle.contains("umask 0022"));
    let u077 = try_eval_dev_tool("umask 0077").unwrap();
    assert_eq!(u077.primary_output, "file 0600 (rw-------) · dir 0700 (rwx------)");
    let u027 = try_eval_dev_tool("umask 0027").unwrap();
    assert_eq!(u027.primary_output, "file 0640 (rw-r-----) · dir 0750 (rwxr-x---)");
    assert!(try_eval_dev_tool("umask 888").is_none());
    assert!(try_eval_dev_tool("umask 1000").is_none());

    let doc6 = try_eval_dev_tool("cidr 2001:db8::1/64").unwrap();
    assert_eq!(doc6.primary_output, "2001:db8::/64");
    assert!(doc6.subtitle.contains("Documentation"));
    assert!(doc6.subtitle.contains("2^64"));
    let ll6 = try_eval_dev_tool("fe80::42/10").unwrap();
    assert_eq!(ll6.primary_output, "fe80::/10");
    assert!(ll6.subtitle.contains("Link-Local"));
    let lo6 = try_eval_dev_tool("::1/128").unwrap();
    assert_eq!(lo6.primary_output, "::1/128");
    assert!(lo6.subtitle.contains("Loopback"));
    assert!(lo6.subtitle.contains("Addrs 1"));
    let ula6 = try_eval_dev_tool("fc00::1/7").unwrap();
    assert!(ula6.subtitle.contains("Unique Local (ULA)"));
    let zero6 = try_eval_dev_tool("::/0").unwrap();
    assert_eq!(zero6.primary_output, "::/0");
    assert!(zero6.subtitle.contains("2^128"));
    assert!(try_eval_dev_tool("2001:db8::1/129").is_none());

    let vp4k = try_eval_dev_tool("3840x2160 @ 1.25").unwrap();
    assert_eq!(vp4k.primary_output, "3072×1728");
    assert!(vp4k.subtitle.contains("16:9"));
    assert!(vp4k.subtitle.contains("8.29 MP"));
    let vp1440 = try_eval_dev_tool("2560x1440 @ 150%").unwrap();
    assert_eq!(vp1440.primary_output, "1706.67×960");
    assert!(try_eval_dev_tool("3840x2160 @ 0").is_none());
    assert!(try_eval_dev_tool("firefox").is_none());

    assert_eq!(eval_omni_expression("1 Gbps in MB/s").unwrap().primary_output, "125 MB/s");
    assert_eq!(eval_omni_expression("2.5 Gbps to MB/s").unwrap().primary_output, "312.5 MB/s");
    assert_eq!(eval_omni_expression("100 MB/s in Mbps").unwrap().primary_output, "800 Mbps");
    assert_eq!(
        eval_omni_expression("1 Gbps in MiB/s").unwrap().primary_output,
        "119.2093 MiB/s"
    );
    assert!(eval_omni_expression("100/s in Mbps").is_none());
}

#[test]
fn base64_and_url_decode_reject_empty_whitespace_and_control_injections() {
    // Direct `eval_b64_decode` rejects empty and whitespace-only payloads.
    assert!(eval_b64_decode("").is_none());
    assert!(eval_b64_decode("   ").is_none());
    assert!(eval_b64_decode("\t\n ").is_none());
    assert!(try_eval_dev_tool("b64dec    ").is_none());

    // Direct `eval_url_decode` rejects empty, NUL (%00), and ANSI ESC (%1B) injections.
    assert!(eval_url_decode("").is_none());
    assert!(try_eval_dev_tool("urldecode    ").is_none());
    assert!(eval_url_decode("%00").is_none());
    assert!(try_eval_dev_tool("urldecode a%00b").is_none());
    assert!(try_eval_dev_tool("urldecode %1B[31mred").is_none());
    assert!(try_eval_dev_tool("urldecode %1b").is_none());
    assert!(try_eval_dev_tool("urldecode %07").is_none());

    // Preserves RFC 3986 literal `+`, decodes `%20` to space, and keeps valid `%0A`/`%09`.
    assert_eq!(
        try_eval_dev_tool("urldecode a+b%20c").unwrap().primary_output,
        "a+b c"
    );
    assert_eq!(
        try_eval_dev_tool("urldecode line1%0Aline2%09tab")
            .unwrap()
            .primary_output,
        "line1\nline2\ttab"
    );
}

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_c0_c1_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for cp in 0x00_u32..=0x1F {
        out.push(char::from_u32(cp).unwrap());
    }
    out.push('\u{007F}');
    for cp in 0x80_u32..=0x9F {
        out.push(char::from_u32(cp).unwrap());
    }
    assert_eq!(out.len(), 65);
    out
}

#[test]
fn dispatcher_bounds_case_insensitivity_and_unicode_whitespace_splits() {
    use super::MAX_DEV_INPUT_BYTES;

    assert!(try_eval_dev_tool("").is_none());
    let max_payload = format!("b64 {}", "a".repeat(MAX_DEV_INPUT_BYTES));
    assert!(try_eval_dev_tool(&max_payload).is_some());
    let over_payload = format!("b64 {}", "a".repeat(MAX_DEV_INPUT_BYTES + 1));
    assert!(try_eval_dev_tool(&over_payload).is_none());
    let over_total = "x".repeat(MAX_DEV_INPUT_BYTES + 17);
    assert!(try_eval_dev_tool(&over_total).is_none());
    let exact_total_unknown = format!("{} x", "a".repeat(MAX_DEV_INPUT_BYTES + 14));
    assert_eq!(exact_total_unknown.len(), MAX_DEV_INPUT_BYTES + 16);
    assert!(try_eval_dev_tool(&exact_total_unknown).is_none());

    // Case-insensitive routing and bare uuid7 generation (RFC 9562 v7).
    assert_eq!(try_eval_dev_tool("CHMOD 755").unwrap().primary_output, "rwxr-xr-x");
    assert_eq!(try_eval_dev_tool("B64 a").unwrap().primary_output, "YQ==");
    assert_eq!(try_eval_dev_tool("B64DEC YQ==").unwrap().primary_output, "a");
    assert_eq!(try_eval_dev_tool("UNBASE64 YQ").unwrap().primary_output, "a");
    assert_eq!(try_eval_dev_tool("UrlEncode a b").unwrap().primary_output, "a%20b");
    assert_eq!(try_eval_dev_tool("URLDECODE a%20b").unwrap().primary_output, "a b");
    assert_eq!(try_eval_dev_tool("CIDR 10.0.0.0/8").unwrap().primary_output, "10.0.0.0/8");
    assert!(try_eval_dev_tool("UMASK 022").is_some());
    assert!(try_eval_dev_tool("uuid extra").is_none());
    assert!(try_eval_dev_tool(" uuid ").is_none());
    let u7 = try_eval_dev_tool("UUID7").unwrap().primary_output;
    assert_eq!(u7.len(), 36);
    assert_eq!(&u7[14..15], "7");
    assert!(matches!(&u7[19..20], "8" | "9" | "a" | "b"));

    // All 18 non-control Unicode whitespace chars + 6 ASCII/control WS chars split cleanly.
    for ws in ALL_18_UNICODE_WS.into_iter().chain([' ', '\t', '\n', '\x0b', '\x0c', '\r']) {
        let q = format!("chmod{ws}755");
        assert_eq!(try_eval_dev_tool(&q).unwrap().primary_output, "rwxr-xr-x", "ws {ws:?}");
        assert!(try_eval_dev_tool(&format!("{ws}chmod 755")).is_none(), "leading ws {ws:?}");
        assert!(try_eval_dev_tool(&format!("192.168.1.0/24{ws}")).is_none(), "cidr ws {ws:?}");
    }

    // Payload-preserving commands keep single leading space rather than trimming it away.
    assert_eq!(try_eval_dev_tool("b64  ").unwrap().primary_output, "IA==");
    assert_eq!(try_eval_dev_tool("urlencode  ").unwrap().primary_output, "%20");
    assert_eq!(
        try_eval_dev_tool("sha256  ").unwrap().primary_output,
        "36a9e7f1c95b82ffb99743e0c5c4ce95d83c9a430aac59f84ef3cbfab6145068"
    );
    for bare in [
        "b64", "base64", "b64dec", "unbase64", "urlencode", "urldecode", "sha256", "cidr",
        "chmod", "calculator",
    ] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare word {bare} must return None");
    }
}

#[test]
fn chmod_and_umask_cover_special_bits_filetypes_and_rejections() {
    for (octal, sym) in [
        ("000", "---------"),
        ("0000", "---------"),
        ("777", "rwxrwxrwx"),
        ("7777", "rwsrwsrwt"),
        ("4000", "--S------"),
        ("2000", "-----S---"),
        ("1000", "--------T"),
        ("6000", "--S--S---"),
        ("7000", "--S--S--T"),
        ("5111", "--s--x--t"),
    ] {
        let r = try_eval_dev_tool(&format!("chmod {octal}")).unwrap();
        assert_eq!(r.primary_output, sym, "chmod {octal}");
    }
    assert_eq!(
        try_eval_dev_tool("chmod 000").unwrap().subtitle,
        "0000 · u=-, g=-, o=-"
    );
    for prefix in ['-', 'd', 'l', 'b', 'c', 'p', 's'] {
        let r = try_eval_dev_tool(&format!("chmod {prefix}rwxr-xr-x")).unwrap();
        assert_eq!(r.primary_output, "0755");
        assert!(r.subtitle.starts_with(&format!("{prefix}rwxr-xr-x")));
    }
    assert_eq!(try_eval_dev_tool("chmod rwsr-s--T").unwrap().primary_output, "7750");
    assert_eq!(try_eval_dev_tool("chmod --S--S--T").unwrap().primary_output, "7000");

    for bad in [
        "77", "00777", "0888", "-755", "+755", "0x755", "75a", "755\u{200E}", "755\x00",
        "xrwxr-xr-x", "frwxr-xr-x", "rwt------", "rw----rws", "rwxr-xr-", "rwxr-xr-xx",
        "RWXR-XR-X", "rwxr-x你好",
    ] {
        assert!(try_eval_dev_tool(&format!("chmod {bad}")).is_none(), "chmod {bad:?}");
    }

    assert_eq!(
        try_eval_dev_tool("umask 000").unwrap().primary_output,
        "file 0666 (rw-rw-rw-) · dir 0777 (rwxrwxrwx)"
    );
    assert_eq!(
        try_eval_dev_tool("umask 0777").unwrap().primary_output,
        "file 0000 (---------) · dir 0000 (---------)"
    );
    assert_eq!(
        try_eval_dev_tool("umask 0111").unwrap().primary_output,
        "file 0666 (rw-rw-rw-) · dir 0666 (rw-rw-rw-)"
    );
    for bad in ["22", "00022", "0888", "7777", "0777\u{202E}", "-022"] {
        assert!(try_eval_dev_tool(&format!("umask {bad}")).is_none(), "umask {bad:?}");
    }
}

#[test]
fn ipv4_ipv6_cidr_hidpi_and_sha256_boundaries() {
    let c0 = try_eval_dev_tool("255.255.255.255/0").unwrap();
    assert_eq!(c0.primary_output, "0.0.0.0/0");
    assert!(c0.subtitle.contains("Hosts 4294967294"));
    assert!(try_eval_dev_tool("10.0.0.1/30").unwrap().subtitle.contains("Hosts 2"));
    assert_eq!(try_eval_dev_tool("192.168.1.0/08").unwrap().primary_output, "192.0.0.0/8");
    for bad in [
        "192.168.1.0/255", "192.168.1.0/256", "192.168.1.0/-1", "192.168.1.0/+24",
        "192.168.1.0/", "/24", "1.2.3.4/24/1", "999.0.0.0/24", "1.2.3/24", "1.2.3.4 /24",
    ] {
        assert!(try_eval_dev_tool(bad).is_none(), "bad ipv4 cidr {bad:?}");
    }

    for (cidr, scope, addrs) in [
        ("::/128", "Unspecified", "Addrs 1"),
        ("::1/128", "Loopback", "Addrs 1"),
        ("ff02::1/128", "Multicast", "Addrs 1"),
        ("febf::1/10", "Link-Local", "2^118"),
        ("fec0::1/10", "Global Unicast", "2^118"),
        ("fd12:3456::1/48", "Unique Local (ULA)", "2^80"),
        ("2001:db8::1/96", "Documentation", "2^32"),
        ("2001:db8::1/97", "Documentation", "Addrs 2147483648"),
        ("2606:4700:4700::1111/126", "Global Unicast", "Addrs 4"),
        ("2606:4700:4700::1111/127", "Global Unicast", "Addrs 2"),
    ] {
        let r = try_eval_dev_tool(cidr).unwrap();
        assert!(r.subtitle.contains(scope), "{cidr}: {}", r.subtitle);
        assert!(r.subtitle.contains(addrs), "{cidr}: {}", r.subtitle);
    }
    for bad in [
        "::/129", "::/256", "::/-1", "::/+64", "::/", "2001:db8:::1/64", "2001:db8::1/64/1",
    ] {
        assert!(try_eval_dev_tool(bad).is_none(), "bad ipv6 cidr {bad:?}");
    }

    assert_eq!(try_eval_dev_tool("1x1 @ 0.25").unwrap().primary_output, "4×4");
    assert_eq!(try_eval_dev_tool("65535x65535 @ 8").unwrap().primary_output, "8191.88×8191.88");
    assert_eq!(try_eval_dev_tool("3840×2160 @ 2×").unwrap().primary_output, "1920×1080");
    assert_eq!(try_eval_dev_tool("1920x1080 @ 2X").unwrap().primary_output, "960×540");
    assert!(try_eval_dev_tool("1920x1080 @ 100X").is_none());
    assert_eq!(try_eval_dev_tool("1920x1080 @ 25%").unwrap().primary_output, "7680×4320");
    assert_eq!(try_eval_dev_tool("1920x1080 @ 800%").unwrap().primary_output, "240×135");
    for bad in [
        "1x1 @ 0.249", "1x1 @ 8.01", "1x1 @ 24%", "1x1 @ 801%", "1x1 @ NaN", "1x1 @ inf",
        "1x1 @ -inf", "1x1 @ -1", "0x1080 @ 1", "1920x0 @ 1", "65536x1080 @ 1",
        "3840x2160x1 @ 2", "1920x1080 @ 1 @ 2", "1920x1080 @ 1 2",
    ] {
        assert!(try_eval_dev_tool(bad).is_none(), "bad hidpi {bad:?}");
    }
    assert_eq!(
        try_eval_dev_tool("sha256 abc").unwrap().primary_output,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        try_eval_dev_tool("sha256 你好").unwrap().primary_output,
        "670d9743542cae3ea7ebe36af56bd53648b0a1126162e78d81a32934a711302e"
    );
}

#[test]
fn base64_and_url_codecs_cover_all_65_controls_17_bidi_and_truncation() {
    use super::core_tools::eval_b64_encode;

    // URL-safe padded/unpadded and internal whitespace stripping.
    assert_eq!(eval_b64_decode("aGVs\nbG8\t=").unwrap().primary_output, "hello");
    assert_eq!(eval_b64_decode("--__").unwrap().primary_output, "fbefff");
    assert_eq!(eval_b64_decode("YWJjZA").unwrap().primary_output, "abcd");
    assert_eq!(eval_b64_decode("YQ\n").unwrap().primary_output, "a");
    assert_eq!(eval_b64_decode("aQpqDQpk").unwrap().primary_output, "i\nj\r\nd");
    assert_eq!(eval_b64_decode("//4=").unwrap().primary_output, "fffe");

    // 64-byte exact vs 65-byte hex preview truncation.
    let b64_64 = eval_b64_encode(&"\x00".repeat(64)).unwrap().primary_output;
    let d64 = eval_b64_decode(&b64_64).unwrap();
    assert_eq!(d64.primary_output.len(), 128);
    assert!(!d64.primary_output.ends_with('…'));
    let b64_65 = eval_b64_encode(&"\x00".repeat(65)).unwrap().primary_output;
    let d65 = eval_b64_decode(&b64_65).unwrap();
    assert!(d65.primary_output.ends_with('…'));
    assert_eq!(d65.primary_output.chars().count(), 129);

    // Every C0+C1 control (except \t, \n, \r) forces binary hex in b64dec and None in urldecode.
    let mut allowed_url_controls = 0_usize;
    let mut rejected_url_controls = 0_usize;
    for ch in all_65_c0_c1_controls() {
        let mut buf = [0_u8; 4];
        let encoded_bytes = ch.encode_utf8(&mut buf).as_bytes();
        let pct: String = encoded_bytes.iter().map(|b| format!("%{b:02X}")).collect();
        let b64_in = eval_b64_encode(ch.encode_utf8(&mut [0_u8; 4])).unwrap().primary_output;
        if matches!(ch, '\t' | '\n' | '\r') {
            assert_eq!(eval_url_decode(&pct).unwrap().primary_output, ch.to_string());
            assert!(eval_b64_decode(&b64_in).unwrap().subtitle.contains("UTF-8"));
            allowed_url_controls += 1;
        } else {
            assert!(eval_url_decode(&pct).is_none(), "control {ch:?} ({pct}) leaked");
            assert!(
                eval_b64_decode(&b64_in).unwrap().subtitle.contains("binary hex"),
                "control {ch:?} should fall back to binary hex"
            );
            rejected_url_controls += 1;
        }
    }
    assert_eq!((allowed_url_controls, rejected_url_controls), (3, 62));

    // NOTE: Prod gap — `eval_url_decode` and `eval_b64_decode` only check `char::is_control()`,
    // so all 17 Bidi/invisible format chars (e.g. `%E2%80%AE` for U+202E RLO) currently pass
    // through raw in `primary_output` instead of being rejected / shown as hex.
    for ch in ALL_17_BIDI {
        let mut buf = [0_u8; 4];
        let s: &str = ch.encode_utf8(&mut buf);
        let pct: String = s.as_bytes().iter().map(|b| format!("%{b:02X}")).collect();
        assert_eq!(eval_url_decode(&pct).unwrap().primary_output, s);
        let b64_in = eval_b64_encode(s).unwrap().primary_output;
        assert!(eval_b64_decode(&b64_in).unwrap().subtitle.contains("UTF-8"));
    }

    // URL encode leaves RFC 3986 unreserved characters untouched.
    let unreserved = "AZaz09-_.~";
    assert_eq!(
        try_eval_dev_tool(&format!("urlencode {unreserved}")).unwrap().primary_output,
        unreserved
    );
    // Truncated escapes, lowercase hex, and invalid/surrogate UTF-8 sequences.
    assert_eq!(eval_url_decode("%2f%c3%a9").unwrap().primary_output, "/é");
    for bad in ["%", "%2", "a%2", "a%", "%FF", "%C3%28", "%C0%AF", "%ED%A0%80"] {
        assert!(eval_url_decode(bad).is_none(), "bad urldecode {bad:?}");
    }
}

#[test]
fn cron_covers_all_macros_century_leap_tz_rollover_and_bounds() {
    // 2024-12-31 23:30:00 UTC (Tuesday)
    let nye_2024 = 1_735_687_800_i64;
    // UTC+1 -> local 2025-01-01 00:30 -> next @daily is 2025-01-02 00:00
    assert!(eval_cron_at("@DAILY", nye_2024, 3600).unwrap().subtitle.contains("2025-01-02 00:00"));
    // UTC-1 -> local 2024-12-31 22:30 -> next @daily is 2025-01-01 00:00
    assert!(eval_cron_at("@midnight", nye_2024, -3600).unwrap().subtitle.contains("2025-01-01 00:00"));

    for (macro_expr, normalized) in [
        ("@yearly", "0 0 1 1 *"),
        ("@annually", "0 0 1 1 *"),
        ("@monthly", "0 0 1 * *"),
        ("@weekly", "0 0 * * 0"),
        ("@hourly", "0 * * * *"),
    ] {
        let r = eval_cron_at(macro_expr, nye_2024, 0).unwrap();
        assert!(r.subtitle.contains(normalized), "{macro_expr}: {}", r.subtitle);
    }
    assert!(eval_cron_at("@reboot", nye_2024, 0).is_none());

    // Century non-leap skip: 2096-03-01 00:00:00 UTC -> 2104-02-29 00:00 (skips 2100).
    let y2096 = 3_981_417_600_i64;
    assert!(
        eval_cron_at("0 0 29 2 *", y2096, 0)
            .unwrap()
            .subtitle
            .contains("Next: 2104-02-29 00:00")
    );

    let fri_sun = eval_cron_at("0 8 * * 5-7", nye_2024, 0).unwrap();
    assert_eq!(fri_sun.primary_output, "At 08:00 on Fri-Sun");
    let named = eval_cron_at("0 9 1 Jan,DEC Mon", nye_2024, 0).unwrap();
    assert!(named.primary_output.contains("month Jan,DEC"));
    assert_eq!(eval_cron_at("*/15,30 * * * *", nye_2024, 0).unwrap().primary_output, "min */15,30");
    assert_eq!(eval_cron_at("* * * * *", nye_2024, 0).unwrap().primary_output, "Every minute");
    assert_eq!(eval_cron_at("30 * * * *", nye_2024, 0).unwrap().primary_output, "Every hour at :30");
    assert!(eval_cron_at("0-59/60 * * * *", nye_2024, 0).is_some());
    assert!(eval_cron_at("*/61 * * * *", nye_2024, 0).is_none());
    assert!(eval_cron_at("1,,2 * * * *", nye_2024, 0).is_none());

    // MAX_CRON_EXPR_BYTES (128) and MAX_CRON_LIST_ITEMS (32).
    let list_32 = (0..32).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    assert!(eval_cron_at(&format!("{list_32} * * * *"), nye_2024, 0).is_some());
    let list_33 = (0..33).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    assert!(eval_cron_at(&format!("{list_33} * * * *"), nye_2024, 0).is_none());
    let exact_128 = format!("{} 0 * * *", "0".repeat(120));
    assert_eq!(exact_128.len(), 128);
    assert!(eval_cron_at(&exact_128, nye_2024, 0).is_some());
    let over_129 = format!("{} 0 * * *", "0".repeat(121));
    assert_eq!(over_129.len(), 129);
    assert!(eval_cron_at(&over_129, nye_2024, 0).is_none());

    // Extreme timestamps saturate without panicking.
    let _ = eval_cron_at("0 0 * * *", i64::MAX, i32::MAX);
    let _ = eval_cron_at("0 0 * * *", i64::MIN, i32::MIN);
}

#[test]
fn tables_and_unicode_inspectors_cover_all_bidi_controls_and_ws() {
    // HTTP status classes and bounds (MAX_LOOKUP_QUERY_BYTES = 64).
    assert!(try_eval_dev_tool("http 100").unwrap().subtitle.contains("1xx Informational"));
    assert!(try_eval_dev_tool("http 200").unwrap().subtitle.contains("2xx Success"));
    assert!(try_eval_dev_tool("http 301").unwrap().subtitle.contains("3xx Redirection"));
    assert!(try_eval_dev_tool("http 511").unwrap().subtitle.contains("5xx Server Error"));
    assert!(try_eval_dev_tool("http a").is_none());
    assert!(try_eval_dev_tool("http 000").is_none());
    assert!(try_eval_dev_tool(&format!("http {}", "a".repeat(65))).is_none());

    // errno aliases, substring rules, and bounds.
    assert_eq!(try_eval_dev_tool("errno wouldblock").unwrap().primary_output, "EAGAIN (11)");
    assert_eq!(try_eval_dev_tool("errno ENOTSUP").unwrap().primary_output, "EOPNOTSUPP (95)");
    assert_eq!(try_eval_dev_tool("errno pipe").unwrap().primary_output, "EPIPE (32)");
    for bad in ["p", "0", "-1", &"e".repeat(65)] {
        assert!(try_eval_dev_tool(&format!("errno {bad}")).is_none(), "errno {bad:?}");
    }

    // signal bounds and casing.
    assert_eq!(try_eval_dev_tool("sig 1").unwrap().primary_output, "SIGHUP (1)");
    assert_eq!(try_eval_dev_tool("sig 31").unwrap().primary_output, "SIGSYS (31)");
    for bad in ["0", "32", "FOO", &"s".repeat(65)] {
        assert!(try_eval_dev_tool(&format!("sig {bad}")).is_none(), "sig {bad:?}");
    }

    // Unicode inspector labels all 17 Bidi, 65 controls, and 18 non-control WS without leaking raw chars.
    for ch in ALL_17_BIDI {
        let r = try_eval_dev_tool(&format!("char {ch}")).unwrap();
        assert!(!r.primary_output.contains(ch), "leaked bidi {ch:?}: {}", r.primary_output);
    }
    for ch in all_65_c0_c1_controls() {
        let r = try_eval_dev_tool(&format!("char {ch}")).unwrap();
        assert!(!r.primary_output.contains(ch), "leaked ctrl {ch:?}: {}", r.primary_output);
    }
    for ch in ALL_18_UNICODE_WS {
        let r = try_eval_dev_tool(&format!("char {ch}")).unwrap();
        assert!(!r.primary_output.contains(ch), "leaked ws {ch:?}: {}", r.primary_output);
    }
    assert_eq!(try_eval_dev_tool("char  ").unwrap().primary_output, "U+0020 · SPACE");
    assert!(try_eval_dev_tool("char U+10FFFF").is_some());
    for bad in ["U+DFFF", "U+110000", "U+", "U+0000001", "ab"] {
        assert!(try_eval_dev_tool(&format!("char {bad}")).is_none(), "char {bad:?}");
    }

    // UTF-8 inspector byte cap (64) and 8-codepoint ellipsis boundary.
    let utf8_64 = try_eval_dev_tool(&format!("utf8 {}", "a".repeat(64))).unwrap();
    assert!(utf8_64.subtitle.contains("64 B · 64 chars"));
    assert!(utf8_64.subtitle.ends_with('…'));
    assert!(try_eval_dev_tool(&format!("utf8 {}", "a".repeat(65))).is_none());
    let utf8_8 = try_eval_dev_tool("utf8 12345678").unwrap();
    assert!(!utf8_8.subtitle.ends_with('…'));
}
