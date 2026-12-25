//! Unit tests for `omniray_dev::sysadmin_tools` century leap cron, Bidi labels, and errno aliases.

use super::cron::eval_cron_at;
use super::ports_and_display::{eval_display_aspect, eval_port_lookup};
use super::tables::eval_linux_errno;
use super::unicode_utf8::eval_unicode_char;
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;
use crate::apps_and_store::omniray_eval::days_from_civil;

#[test]
fn cron_handles_century_non_leap_year_and_rejects_oversized_expr() {
    // 2096-03-01 00:00 UTC -> next Feb 29 skips non-leap century year 2100 and lands on 2104-02-29.
    let mar_2096_utc = days_from_civil(2096, 3, 1) * 86_400;
    let res = eval_cron_at("0 0 29 2 *", mar_2096_utc, 0).expect("must reach 2104-02-29");
    assert!(
        res.subtitle.contains("2104-02-29 00:00"),
        "unexpected subtitle: {}",
        res.subtitle
    );

    let too_long = "*/5 ".repeat(40);
    assert!(eval_cron_at(&too_long, mar_2096_utc, 0).is_none());
}

#[test]
fn unicode_inspector_labels_bidi_safely_and_errno_resolves_aliases() {
    let rlo = eval_unicode_char("U+202E").expect("RLO codepoint");
    assert_eq!(rlo.primary_output, "U+202E · RLO");
    assert!(!rlo.primary_output.contains('\u{202E}'));

    let zwsp = eval_unicode_char("0x200B").expect("ZWSP codepoint");
    assert_eq!(zwsp.primary_output, "U+200B · ZWSP");

    let ewould = eval_linux_errno("EWOULDBLOCK").expect("EWOULDBLOCK alias");
    assert_eq!(ewould.primary_output, "EAGAIN (11)");
    let enotsup = eval_linux_errno("ENOTSUP").expect("ENOTSUP alias");
    assert_eq!(enotsup.primary_output, "EOPNOTSUPP (95)");
}

#[test]
fn port_lookup_covers_forward_reverse_iana_bands_and_anti_hijack() {
    let pg = eval_port_lookup("5432").expect("postgres port");
    assert_eq!(pg.primary_output, "5432/TCP · PostgreSQL");
    assert!(pg.subtitle.contains("Registered"));

    let wg = eval_port_lookup("51820").expect("wireguard port");
    assert_eq!(wg.primary_output, "51820/UDP · WireGuard");
    assert!(wg.subtitle.contains("Dynamic / Ephemeral"));

    let cups = eval_port_lookup("631").expect("cups port");
    assert_eq!(cups.primary_output, "631/TCP · CUPS IPP");
    assert!(cups.subtitle.contains("Well-Known (System)"));

    let unlisted = eval_port_lookup("55000").expect("unlisted ephemeral port");
    assert_eq!(unlisted.primary_output, "Port 55000");
    assert!(unlisted.subtitle.contains("Dynamic / Ephemeral"));

    assert!(eval_port_lookup("0").is_none());
    assert!(eval_port_lookup("70000").is_none());
    assert!(eval_port_lookup("s").is_none());

    assert_eq!(
        eval_port_lookup("postgres").expect("reverse postgres").primary_output,
        "5432/TCP · PostgreSQL"
    );
    assert_eq!(
        eval_port_lookup("wireguard").expect("reverse wireguard").primary_output,
        "51820/UDP · WireGuard"
    );
    assert_eq!(
        eval_port_lookup("cups").expect("reverse cups").primary_output,
        "631/TCP · CUPS IPP"
    );

    // Anti-hijack: bare commands without arguments must not intercept desktop app search.
    assert!(try_eval_dev_tool("port").is_none());
    assert!(try_eval_dev_tool("ports").is_none());
    assert!(try_eval_dev_tool("aspect").is_none());
    assert!(try_eval_dev_tool("res").is_none());
}

#[test]
fn display_aspect_computes_gcd_megapixels_and_wayland_scales() {
    let uhd = eval_display_aspect("3840x2160").expect("4k uhd");
    assert_eq!(uhd.primary_output, "16:9 · 8.29 MP (4K UHD)");
    assert!(uhd.subtitle.contains("1.25× 3072×1728"));
    assert!(uhd.subtitle.contains("1.5× 2560×1440"));
    assert!(uhd.subtitle.contains("2× 1920×1080"));

    let uw = try_eval_dev_tool("res 3440×1440").expect("uwqhd");
    assert_eq!(uw.primary_output, "43:18 · 4.95 MP (UWQHD)");

    let wqxga = eval_display_aspect("2560 x 1600").expect("wqxga");
    assert_eq!(wqxga.primary_output, "16:10 · 4.10 MP (WQXGA)");

    assert!(eval_display_aspect("0x1080").is_none());
    assert!(eval_display_aspect("99999x1080").is_none());
    assert!(eval_display_aspect("1920x1080px").is_none());
}
