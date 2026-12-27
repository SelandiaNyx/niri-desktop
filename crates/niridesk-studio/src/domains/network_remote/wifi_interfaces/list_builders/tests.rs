//! Focused pure-Rust unit tests for `network_remote::wifi_interfaces::list_builders`.
//!
//! Covers compile-time cap invariants, all 17 canonical Unicode Bidi/invisible format characters,
//! exhaustive C0/DEL/C1 control and Unicode whitespace collapsing, scalar-safe ellipsis truncation,
//! SSID hidden-network fallback, icon/band/signal/IPv4 classifiers, error formatting, and strict
//! single-language purity with zero GTK, GPU, D-Bus, filesystem, or environment-variable coupling.

use std::collections::HashSet;

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::helpers::{
    IFACE_ADDR_MAX_CHARS, IFACE_CONN_MAX_CHARS, IFACE_DEVICE_MAX_CHARS, IFACE_META_MAX_CHARS,
    MAX_VISIBLE_APS, WIFI_ERROR_MAX_CHARS, WIFI_SSID_MAX_CHARS, WifiErrorKind,
    extract_primary_ipv4, format_wifi_error, format_wifi_overflow_caption,
    format_wifi_ssid_display, interface_icon_name, sanitize_wifi_display_text, wifi_band_label,
    wifi_signal_icon_name,
};

type Locale = UiLocale;
type SsidDisplay = (String, bool);

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const BOTH_LOCALES: [Locale; 2] = [UiLocale::ZhCn, UiLocale::EnUs];

const ALL_ERROR_KINDS: [WifiErrorKind; 3] = [
    WifiErrorKind::Disconnect,
    WifiErrorKind::OpenConnect,
    WifiErrorKind::PskConnect,
];

const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn to_design_locale(loc: Locale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

#[test]
fn const_list_builder_caps_are_nonzero_and_ordered() {
    const { assert!(MAX_VISIBLE_APS == 10) };
    const { assert!(IFACE_DEVICE_MAX_CHARS > 0) };
    const { assert!(IFACE_DEVICE_MAX_CHARS <= IFACE_CONN_MAX_CHARS) };
    const { assert!(IFACE_CONN_MAX_CHARS <= IFACE_META_MAX_CHARS) };
    const { assert!(IFACE_META_MAX_CHARS <= IFACE_ADDR_MAX_CHARS) };
    const { assert!(WIFI_SSID_MAX_CHARS > 0 && WIFI_SSID_MAX_CHARS <= WIFI_ERROR_MAX_CHARS) };
    const { assert!(CANONICAL_17_BIDI.len() == 17) };
    const { assert!(NON_CONTROL_UNICODE_WS_18.len() == 18) };
}

#[test]
fn sanitize_wifi_display_text_strips_all_17_canonical_bidi_chars() {
    for bidi in CANONICAL_17_BIDI {
        let wrapped = format!("alpha{bidi}beta");
        assert_eq!(
            sanitize_wifi_display_text(&wrapped, 64),
            "alphabeta",
            "wrapped U+{:04X} leaked",
            bidi as u32
        );
        let only = bidi.to_string();
        assert_eq!(
            sanitize_wifi_display_text(&only, 64),
            "",
            "standalone U+{:04X} leaked",
            bidi as u32
        );
    }

    let mut dirty = String::from("  alpha\r\n\t");
    dirty.extend(CANONICAL_17_BIDI);
    dirty.push_str("\u{0007}beta  ");
    let clean = sanitize_wifi_display_text(&dirty, 64);
    assert_eq!(clean, "alpha beta");
    for bidi in CANONICAL_17_BIDI {
        assert!(!clean.contains(bidi), "char U+{:04X} leaked", bidi as u32);
    }
}

#[test]
fn sanitize_wifi_display_text_collapses_unicode_ws_before_controls() {
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut count = 0_usize;
    for ch in controls {
        count += 1;
        assert!(ch.is_control(), "expected control U+{:04X}", ch as u32);
        let wrapped = format!("a{ch}b");
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_wifi_display_text(&wrapped, 16),
            expected,
            "control U+{:04X} mismatch",
            ch as u32
        );
        assert_eq!(sanitize_wifi_display_text(&ch.to_string(), 16), "");
    }
    assert_eq!(count, 65);

    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert!(
            ws.is_whitespace() && !ws.is_control() && ws != ' ',
            "expected non-control Unicode whitespace U+{:04X}",
            ws as u32
        );
        let input = format!("{ws}left{ws}{ws}right{ws}");
        assert_eq!(
            sanitize_wifi_display_text(&input, 32),
            "left right",
            "whitespace U+{:04X} mismatch",
            ws as u32
        );
        let only = format!("{ws}\u{202E}{ws}\u{0007}");
        assert_eq!(sanitize_wifi_display_text(&only, 32), "");
    }
}

#[test]
fn sanitize_wifi_display_text_truncation_boundaries_multibyte_and_zero_cap() {
    assert_eq!(sanitize_wifi_display_text("abc", 0), "");
    assert_eq!(sanitize_wifi_display_text("📶你好", 0), "");
    assert_eq!(sanitize_wifi_display_text("", 32), "");
    assert_eq!(sanitize_wifi_display_text(" \u{202E}\n\t ", 32), "");
    assert_eq!(sanitize_wifi_display_text("alpha", usize::MAX), "alpha");
    assert_eq!(sanitize_wifi_display_text("  a\u{202E}\nb  ", usize::MAX), "a b");

    assert_eq!(sanitize_wifi_display_text("hello   world", 7), "hello…");
    assert_eq!(sanitize_wifi_display_text("hello   world", 8), "hello w…");
    assert_eq!(sanitize_wifi_display_text("ab   c", 3), "ab…");
    assert_eq!(sanitize_wifi_display_text("a", 1), "a");
    assert_eq!(sanitize_wifi_display_text(" a ", 1), "a");
    assert_eq!(sanitize_wifi_display_text("ab", 1), "…");
    assert_eq!(sanitize_wifi_display_text(" ab", 1), "…");
    assert_eq!(sanitize_wifi_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_wifi_display_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_wifi_display_text("📶é你a", 3), "📶é…");
    assert_eq!(sanitize_wifi_display_text("📶", 1), "📶");
    assert_eq!(sanitize_wifi_display_text("📶x", 1), "…");
    assert_eq!(sanitize_wifi_display_text("alpha \x07", 5), "alpha");

    // Combining acute accent stays scalar-safe across truncation without panic.
    let combining = "e\u{0301}e\u{0301}x";
    let comb_trunc = sanitize_wifi_display_text(combining, 3);
    assert_eq!(comb_trunc.chars().count(), 3);
    assert!(comb_trunc.ends_with('…'));

    // Idempotency across adversarial inputs and caps.
    let mixed_dirty = "  \u{202E}a\r\n\u{3000}b\x07\u{FEFF}c  ";
    for cap in [0, 1, 2, 3, 4, 8, usize::MAX] {
        let once = sanitize_wifi_display_text(mixed_dirty, cap);
        let twice = sanitize_wifi_display_text(&once, cap);
        assert_eq!(twice, once, "non-idempotent at cap={cap}");
    }

    for cap in [
        IFACE_DEVICE_MAX_CHARS,
        IFACE_CONN_MAX_CHARS,
        IFACE_META_MAX_CHARS,
        IFACE_ADDR_MAX_CHARS,
        WIFI_SSID_MAX_CHARS,
        WIFI_ERROR_MAX_CHARS,
    ] {
        let exact = "界".repeat(cap);
        assert_eq!(sanitize_wifi_display_text(&exact, cap), exact);

        let over = format!("{} ", "测".repeat(cap + 5));
        let truncated = sanitize_wifi_display_text(&over, cap);
        assert_eq!(truncated.chars().count(), cap);
        assert!(truncated.ends_with('…'));
        assert!(!truncated.ends_with(" …"));
    }
}

#[test]
fn format_wifi_ssid_display_real_ssids_preserve_content_and_truncate_safely() {
    let (real, is_real): SsidDisplay = format_wifi_ssid_display("  Home\u{202E}\n5G  ", UiLocale::EnUs);
    assert_eq!(real, "Home 5G");
    assert!(is_real);

    // Mixed-script real SSIDs are flagged as user content for `.nd-user-content` tagging.
    let (mixed, mixed_real) = format_wifi_ssid_display("客厅\u{200B}WiFi\t6E", UiLocale::ZhCn);
    assert_eq!(mixed, "客厅WiFi 6E");
    assert!(mixed_real);

    // Exact cap fits verbatim (even with surrounding whitespace); cap + 1 truncates with ellipsis.
    let exact = "N".repeat(WIFI_SSID_MAX_CHARS);
    assert_eq!(format_wifi_ssid_display(&exact, UiLocale::EnUs), (exact.clone(), true));
    let padded_exact = format!("  {exact}\t\n  ");
    assert_eq!(format_wifi_ssid_display(&padded_exact, UiLocale::EnUs), (exact, true));

    let under = "N".repeat(WIFI_SSID_MAX_CHARS - 1);
    assert_eq!(format_wifi_ssid_display(&under, UiLocale::ZhCn), (under, true));

    let over_one = "📶".repeat(WIFI_SSID_MAX_CHARS + 1);
    let (trunc_one, trunc_one_real) = format_wifi_ssid_display(&over_one, UiLocale::EnUs);
    assert!(trunc_one_real);
    assert_eq!(trunc_one.chars().count(), WIFI_SSID_MAX_CHARS);
    assert!(trunc_one.ends_with('…'));

    let over_cjk = "网".repeat(WIFI_SSID_MAX_CHARS + 3);
    let (trunc, trunc_real) = format_wifi_ssid_display(&over_cjk, UiLocale::ZhCn);
    assert!(trunc_real);
    assert_eq!(trunc.chars().count(), WIFI_SSID_MAX_CHARS);
    assert!(trunc.ends_with('…'));

    // Individual Bidi chars inside a real SSID are stripped without collapsing to hidden fallback.
    for bidi in CANONICAL_17_BIDI {
        let raw = format!("Cafe{bidi}5G");
        assert_eq!(
            format_wifi_ssid_display(&raw, UiLocale::EnUs),
            ("Cafe5G".to_string(), true)
        );
    }
}

#[test]
fn format_wifi_ssid_display_hidden_fallback_is_consistent_and_locale_pure() {
    let bidi_only: String = CANONICAL_17_BIDI.into_iter().collect();
    let mut ws_only = String::new();
    ws_only.extend(NON_CONTROL_UNICODE_WS_18);
    let invisible_inputs = [
        "",
        "   ",
        "\t\r\n\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}",
        ws_only.as_str(),
        "\x00\x07\x1b\x7f\u{009F}",
        bidi_only.as_str(),
        " \u{202E}\t\n\u{FEFF}\x07 ",
    ];

    let mut fallbacks = Vec::new();
    for loc in BOTH_LOCALES {
        let d_loc = to_design_locale(loc);
        let (baseline, is_real_base) = format_wifi_ssid_display("", loc);
        assert!(!is_real_base);
        assert!(!baseline.is_empty());
        assert_eq!(validate_single_language_copy(d_loc, &baseline), Ok(()));
        for input in invisible_inputs {
            let (disp, is_real) = format_wifi_ssid_display(input, loc);
            assert!(!is_real, "input {input:?} should fall back to hidden");
            assert_eq!(disp, baseline);
        }
        fallbacks.push(baseline);
    }
    assert_ne!(fallbacks[0], fallbacks[1]);
}

#[test]
fn interface_icon_name_maps_known_kinds_and_defaults_strictly() {
    assert_eq!(interface_icon_name("wifi"), "network-wireless-symbolic");
    assert_eq!(interface_icon_name("wireguard"), "network-vpn-symbolic");
    assert_eq!(interface_icon_name("vpn"), "network-vpn-symbolic");
    assert_eq!(interface_icon_name("tun"), "network-vpn-symbolic");
    for fallback in [
        "ethernet",
        "",
        "bridge",
        "loopback",
        "tap",
        "WIFI",
        "VPN",
        "WireGuard",
        " wifi ",
        "vpn\n",
        "tun\u{200B}",
        "wireguard-0",
        "unknown\u{202E}",
    ] {
        assert_eq!(
            interface_icon_name(fallback),
            "network-wired-activated-symbolic",
            "unexpected icon for {fallback:?}"
        );
    }
}

#[test]
fn wifi_signal_icon_name_and_band_label_respect_exact_boundaries() {
    for pct in 0..=u8::MAX {
        let expected = if pct >= 75 {
            "network-wireless-signal-excellent-symbolic"
        } else if pct >= 50 {
            "network-wireless-signal-good-symbolic"
        } else {
            "network-wireless-signal-ok-symbolic"
        };
        assert_eq!(wifi_signal_icon_name(pct), expected, "signal {pct}%");
    }

    for (freq, expected) in [
        (0, "2.4GHz"),
        (2400, "2.4GHz"),
        (2412, "2.4GHz"),
        (2484, "2.4GHz"),
        (4899, "2.4GHz"),
        (4900, "5GHz"),
        (5180, "5GHz"),
        (5500, "5GHz"),
        (5899, "5GHz"),
        (5900, "6GHz"),
        (5955, "6GHz"),
        (6115, "6GHz"),
        (7115, "6GHz"),
        (u32::MAX, "6GHz"),
    ] {
        assert_eq!(wifi_band_label(freq), expected, "freq {freq} MHz");
    }
}

#[test]
fn extract_primary_ipv4_strips_cidr_and_trims_without_altering_ip() {
    assert_eq!(extract_primary_ipv4(" 192.168.1.42/24 "), "192.168.1.42");
    assert_eq!(extract_primary_ipv4("10.0.0.5"), "10.0.0.5");
    assert_eq!(extract_primary_ipv4("192.168.1.1 / 24"), "192.168.1.1");
    assert_eq!(extract_primary_ipv4("192.168.1.1/"), "192.168.1.1");
    assert_eq!(extract_primary_ipv4("10.0.0.1/24/32"), "10.0.0.1");
    assert_eq!(extract_primary_ipv4("\t\n172.16.0.9/16\r\n"), "172.16.0.9");
    assert_eq!(extract_primary_ipv4("\u{00A0}10.0.0.1/8\u{3000}"), "10.0.0.1");
    assert_eq!(extract_primary_ipv4("0.0.0.0/0"), "0.0.0.0");
    assert_eq!(extract_primary_ipv4("fe80::1/64"), "fe80::1");
    assert_eq!(extract_primary_ipv4("fe80::1%wlan0/64"), "fe80::1%wlan0");
    assert_eq!(extract_primary_ipv4("/24"), "");
    assert_eq!(extract_primary_ipv4("//"), "");
    assert_eq!(extract_primary_ipv4(""), "");
    assert_eq!(extract_primary_ipv4("   \t\n  "), "");
}

#[test]
fn format_wifi_error_sanitizes_truncates_and_keeps_distinct_pure_prefixes() {
    let mut distinct = HashSet::new();
    let mut dirty_err = String::from("dbus\r\n\t");
    dirty_err.extend(CANONICAL_17_BIDI);
    dirty_err.push_str("\x00\x07error");

    for loc in BOTH_LOCALES {
        let d_loc = to_design_locale(loc);
        for kind in ALL_ERROR_KINDS {
            let copied = kind;
            assert_eq!(copied, kind);
            assert!(!format!("{kind:?}").is_empty());

            // Empty and invisible-only payloads substitute a localized unknown-error fallback
            // instead of leaving a dangling trailing colon.
            let fallback = match loc {
                UiLocale::ZhCn => "未知错误",
                UiLocale::EnUs => "Unknown error",
            };
            let empty_msg = format_wifi_error(" \u{202E}\x07\n ", kind, loc);
            assert_eq!(empty_msg, format_wifi_error("", kind, loc));
            assert!(empty_msg.ends_with(fallback));
            assert!(!empty_msg.ends_with('：') && !empty_msg.ends_with(": "));
            assert_eq!(validate_single_language_copy(d_loc, &empty_msg), Ok(()));
            let prefix = empty_msg
                .strip_suffix(fallback)
                .expect("fallback suffix present")
                .to_string();
            assert!(!prefix.is_empty());
            assert_eq!(validate_single_language_copy(d_loc, &prefix), Ok(()));
            distinct.insert(prefix.clone());

            // Hostile payload loses all 17 Bidi and control chars and folds whitespace.
            let msg = format_wifi_error(&dirty_err, kind, loc);
            assert!(msg.starts_with(&prefix));
            assert!(msg.contains("dbus error"));
            for bidi in CANONICAL_17_BIDI {
                assert!(!msg.contains(bidi));
            }
            if loc == UiLocale::EnUs {
                assert_eq!(validate_single_language_copy(d_loc, &msg), Ok(()));
            }

            // Exact-cap and +1 payloads around WIFI_ERROR_MAX_CHARS scalars beyond prefix.
            let exact = "错".repeat(WIFI_ERROR_MAX_CHARS);
            let exact_msg = format_wifi_error(&exact, kind, loc);
            assert_eq!(exact_msg.strip_prefix(&prefix), Some(exact.as_str()));

            let over_one = "📶".repeat(WIFI_ERROR_MAX_CHARS + 1);
            let over_one_msg = format_wifi_error(&over_one, kind, loc);
            let over_one_payload = over_one_msg.strip_prefix(&prefix).expect("prefix preserved");
            assert_eq!(over_one_payload.chars().count(), WIFI_ERROR_MAX_CHARS);
            assert!(over_one_payload.ends_with('…'));

            // Overlong payload is capped at WIFI_ERROR_MAX_CHARS scalars beyond the prefix.
            let over = format!("{} ", "错".repeat(WIFI_ERROR_MAX_CHARS + 20));
            let capped = format_wifi_error(&over, kind, loc);
            let payload = capped.strip_prefix(&prefix).expect("prefix preserved");
            assert_eq!(payload.chars().count(), WIFI_ERROR_MAX_CHARS);
            assert!(payload.ends_with('…'));
            assert!(!payload.ends_with(" …"));
            if loc == UiLocale::ZhCn {
                assert_eq!(validate_single_language_copy(d_loc, &capped), Ok(()));
            }
        }
    }
    assert_eq!(distinct.len(), ALL_ERROR_KINDS.len() * BOTH_LOCALES.len());

    let zh_clean = format_wifi_error("连接超时", WifiErrorKind::OpenConnect, UiLocale::ZhCn);
    assert_eq!(
        validate_single_language_copy(DesignLocale::ZhCn, &zh_clean),
        Ok(())
    );
}

#[test]
fn format_wifi_overflow_caption_handles_boundary_counts_and_locale_purity() {
    let max_str = MAX_VISIBLE_APS.to_string();
    for extra in [0, 1, 3, MAX_VISIBLE_APS, 999, isize::MAX as usize, usize::MAX] {
        let zh = format_wifi_overflow_caption(extra, UiLocale::ZhCn);
        let en = format_wifi_overflow_caption(extra, UiLocale::EnUs);
        let extra_str = extra.to_string();

        assert!(zh.contains(&max_str) && zh.contains(&extra_str));
        assert!(en.contains(&max_str) && en.contains(&extra_str));
        assert_ne!(zh, en);
        assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &zh), Ok(()));
        assert_eq!(validate_single_language_copy(DesignLocale::EnUs, &en), Ok(()));
    }
}

#[test]
fn sanitize_wifi_display_text_handles_rtl_scripts_and_ansi_prefixes() {
    // Arabic/Hebrew letters survive while surrounding Bidi overrides are stripped.
    let rtl = "\u{202E}شبكة\u{200F} \u{2066}רשת\u{2069} 5G";
    let clean_rtl = sanitize_wifi_display_text(rtl, 64);
    assert_eq!(clean_rtl, "شبكة רשת 5G");
    for bidi in CANONICAL_17_BIDI {
        assert!(!clean_rtl.contains(bidi));
    }

    // ESC control char is stripped without introducing whitespace.
    let ansi = "net\x1b[31mwork\x00name";
    assert_eq!(sanitize_wifi_display_text(ansi, 64), "net[31mworkname");

    // Trailing spaces immediately before truncation are removed before appending '…'.
    let padded_break = "abcdef   ghijkl";
    let trunc = sanitize_wifi_display_text(padded_break, 8);
    assert_eq!(trunc, "abcdef…");
    assert!(!trunc.ends_with(" …"));
}

#[test]
fn format_wifi_error_trims_space_before_ellipsis_and_handles_unicode_ws() {
    let prefix = format_wifi_error("", WifiErrorKind::PskConnect, UiLocale::EnUs)
        .strip_suffix("Unknown error")
        .expect("en fallback suffix")
        .to_string();

    // Place a Unicode whitespace boundary right before WIFI_ERROR_MAX_CHARS - 1.
    let mut raw = "a".repeat(WIFI_ERROR_MAX_CHARS - 2);
    raw.push('\u{3000}');
    raw.push_str("tail");

    let msg = format_wifi_error(&raw, WifiErrorKind::PskConnect, UiLocale::EnUs);
    let payload = msg.strip_prefix(&prefix).expect("prefix preserved");
    assert_eq!(payload.chars().count(), WIFI_ERROR_MAX_CHARS - 1);
    assert!(payload.ends_with('…'));
    assert!(!payload.ends_with(" …"));

    // Unicode-whitespace-only payload collapses to the localized unknown-error fallback.
    let ws_only: String = NON_CONTROL_UNICODE_WS_18.into_iter().collect();
    for loc in BOTH_LOCALES {
        let fallback_msg = format_wifi_error(&ws_only, WifiErrorKind::Disconnect, loc);
        assert_eq!(
            fallback_msg,
            format_wifi_error("", WifiErrorKind::Disconnect, loc)
        );
        assert_eq!(validate_single_language_copy(to_design_locale(loc), &fallback_msg), Ok(()));
    }
}

#[test]
fn extract_primary_ipv4_handles_repeated_slashes_and_unicode_whitespace() {
    assert_eq!(extract_primary_ipv4(" \u{2003}198.51.100.7/24\u{202F} "), "198.51.100.7");
    assert_eq!(extract_primary_ipv4("198.51.100.7/24/8"), "198.51.100.7");
    assert_eq!(extract_primary_ipv4("///"), "");
    assert_eq!(extract_primary_ipv4(" / 24 "), "");
    assert_eq!(extract_primary_ipv4("2001:db8::1/64"), "2001:db8::1");
}
