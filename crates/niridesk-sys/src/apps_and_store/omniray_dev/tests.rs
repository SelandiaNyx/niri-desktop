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
