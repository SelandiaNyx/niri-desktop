//! Display sanitization, exact interface matching and bilingual status.
//! No network access. Mutations are covered in the shared profile tests.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{NmSavedConnection, WireGuardInterfaceInfo};

use super::helpers::{
    VPN_IFACE_MAX_CHARS, count_active_vpn_tunnels, format_vpn_active_badge,
    sanitize_vpn_display_text, sanitize_vpn_or_dash,
};
use crate::domains::sanitize::is_bidi_or_invisible_format;

type SanitizeFn = fn(&str, usize) -> String;

const LOCALES: [UiLocale; 2] = [UiLocale::ZhCn, UiLocale::EnUs];

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WS: [char; 10] = [
    ' ', '\t', '\r', '\n', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{2003}', '\u{3000}',
];

const DOMAIN_CAPS: [usize; 5] = [VPN_IFACE_MAX_CHARS, 64, 96, 160, 240];

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn contains_han(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

fn assert_clean_display(text: &str) {
    assert!(
        !text.chars().any(char::is_control),
        "control char leaked in {text:?}"
    );
    for ch in ALL_17_BIDI_CHARS {
        assert!(!text.contains(ch), "Bidi char {ch:?} leaked in {text:?}");
    }
}

fn assert_pure_copy(loc: UiLocale, text: &str) {
    assert_eq!(
        validate_single_language_copy(to_design_locale(loc), text),
        Ok(()),
        "copy audit failed for {loc:?}: {text:?}"
    );
    match loc {
        UiLocale::ZhCn => assert!(contains_han(text), "expected Han copy in {text:?}"),
        UiLocale::EnUs => assert!(!contains_han(text), "unexpected Han copy in {text:?}"),
    }
}

fn hostile_all_controls_and_bidi(prefix: &str, suffix: &str) -> String {
    let mut out = String::from(prefix);
    for ch in ALL_17_BIDI_CHARS {
        out.push(ch);
    }
    for code in 0x00_u8..=0x1F_u8 {
        out.push(code as char);
    }
    out.push('\x7f');
    for code in 0x80_u8..=0x9F_u8 {
        out.push(code as char);
    }
    out.push_str(suffix);
    out
}

fn make_wg(interface: &str, operstate: &str) -> WireGuardInterfaceInfo {
    WireGuardInterfaceInfo {
        interface: interface.into(),
        operstate: operstate.into(),
        traffic: None,
    }
}

fn make_nm(
    uuid: &str,
    name: &str,
    device: Option<&str>,
    is_active: bool,
    is_vpn_or_tunnel: bool,
) -> NmSavedConnection {
    NmSavedConnection {
        uuid: uuid.into(),
        name: name.into(),
        conn_type: if is_vpn_or_tunnel {
            "wireguard".into()
        } else {
            "802-3-ethernet".into()
        },
        device: device.map(str::to_string),
        state: is_active.then(|| "activated".into()),
        autoconnect: false,
        is_active,
        is_vpn_or_tunnel,
    }
}

#[test]
fn vpn_cap_constants_and_canonical_17_bidi_table_match_invariants() {
    const { assert!(VPN_IFACE_MAX_CHARS == 48) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };

    for ch in ALL_17_BIDI_CHARS {
        assert!(is_bidi_or_invisible_format(ch), "missing Bidi {ch:?}");
    }
    for safe in [
        'a', ' ', '\n', '\t', '…', '—', '隧', '\u{061B}', '\u{200A}', '\u{2010}',
    ] {
        assert!(
            !is_bidi_or_invisible_format(safe),
            "false positive {safe:?}"
        );
    }
}

#[test]
fn sanitize_vpn_display_text_strips_all_17_bidi_c0_c1_and_collapses_unicode_ws() {
    const { assert!(UNICODE_WS.len() == 10) };

    // Each individual Bidi/invisible char must be stripped cleanly.
    for ch in ALL_17_BIDI_CHARS {
        let dirty = format!("{ch}wg0{ch}corp{ch}");
        let clean = sanitize_vpn_display_text(&dirty, 64);
        assert_eq!(clean, "wg0corp", "failed stripping {ch:?}");
        assert_clean_display(&clean);
    }

    // Every Unicode whitespace scalar must collapse to a single ASCII space before control stripping.
    for ws in UNICODE_WS {
        let dirty = format!("{ws}{ws}wg0{ws}{ws}office{ws}");
        let clean = sanitize_vpn_display_text(&dirty, 64);
        assert_eq!(clean, "wg0 office", "failed collapsing ws {ws:?}");
        assert_clean_display(&clean);
    }

    // Combined C0 + DEL + C1 + all 17 Bidi payload.
    let hostile = hostile_all_controls_and_bidi("  wg0 ", " tunnel  ");
    let clean = sanitize_vpn_display_text(&hostile, 64);
    assert_eq!(clean, "wg0 tunnel");
    assert_clean_display(&clean);

    // Printable injection / path / unit-name strings stay single-line and stripped of controls.
    let path_unit = "../wg-quick@wg0.service\r\n;id\u{202E}\x07";
    let clean_unit = sanitize_vpn_display_text(path_unit, VPN_IFACE_MAX_CHARS);
    assert_eq!(clean_unit, "../wg-quick@wg0.service ;id");
    assert_clean_display(&clean_unit);
}

#[test]
fn sanitize_vpn_display_text_enforces_scalar_bounds_cjk_and_dash_fallback() {
    const { assert!(DOMAIN_CAPS.len() == 5) };

    let sanitize_plain: SanitizeFn = sanitize_vpn_display_text;
    let sanitize_dash: SanitizeFn = sanitize_vpn_or_dash;

    assert_eq!(sanitize_plain("", 16), "");
    assert_eq!(sanitize_dash("", 16), "—");
    assert_eq!(sanitize_plain("abc", 0), "");
    assert_eq!(sanitize_dash("abc", 0), "—");
    assert_eq!(sanitize_plain("a", 1), "a");
    assert_eq!(sanitize_plain("ab", 1), "…");
    assert_eq!(sanitize_plain("中", 1), "中");
    assert_eq!(sanitize_plain("中英", 1), "…");

    // Truncation must trim trailing space immediately before '…'.
    assert_eq!(sanitize_plain("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_plain("alpha beta gamma", 6), "alpha…");
    assert_eq!(
        sanitize_plain(" \u{202E}\u{200B}\u{FEFF}\n\t\x07\x1b ", 32),
        ""
    );
    assert_eq!(
        sanitize_dash(" \u{202E}\u{200B}\u{FEFF}\n\t\x07\x1b ", 32),
        "—"
    );

    // Multi-byte CJK & emoji scalars never split UTF-8 or exceed cap.
    let multibyte = "🔐办公隧道测试VPN节点";
    for cap in 0..=multibyte.chars().count() + 2 {
        let out = sanitize_plain(multibyte, cap);
        assert!(out.chars().count() <= cap);
        assert_clean_display(&out);
    }

    // Exact-fit and cap+1 boundary checks for all 5 card limit constants.
    for cap in DOMAIN_CAPS {
        let exact = "x".repeat(cap);
        assert_eq!(sanitize_plain(&exact, cap), exact);
        assert_eq!(sanitize_dash(&exact, cap), exact);

        let over = "x".repeat(cap + 5);
        let truncated = sanitize_plain(&over, cap);
        assert_eq!(truncated.chars().count(), cap);
        assert!(truncated.ends_with('…'));

        let padded_over = format!("{} yyy", "a".repeat(cap - 2));
        let padded_trunc = sanitize_plain(&padded_over, cap);
        assert!(padded_trunc.chars().count() <= cap);
        assert!(padded_trunc.ends_with('…'));
        assert!(!padded_trunc.ends_with(" …"));
    }
}

#[test]
fn count_active_vpn_tunnels_deduplicates_cases_namespaces_and_filters_inactive() {
    assert_eq!(count_active_vpn_tunnels(&[], &[]), 0);

    let wg = vec![
        make_wg("WG0", "UP"),
        make_wg("  wg0  ", "Up"),
        make_wg("wg1", "down"),
        make_wg("wg-unk", "unknown"),
        make_wg("wg-empty-state", ""),
        make_wg("wg-ws-state", " up "),
        make_wg("   ", "up"),
        make_wg("1111-aaaa", "up"),
    ];
    let nm = vec![
        // Matches the exact lower-case netdev. Its uppercase peer is distinct.
        make_nm("aaaa-0001", "wg0-nm", Some("  wg0 "), true, true),
        // Deviceless UUID matches `1111-aaaa` WG interface name but lives in `uuid:` namespace.
        make_nm("1111-AAAA", "NoDevVPN", None, true, true),
        // Duplicate deviceless UUID (different case) must deduplicate.
        make_nm("1111-aaaa", "NoDevVPN-Dup", Some("   "), true, true),
        // Empty device string falls back to UUID.
        make_nm("2222-bbbb", "EmptyDevVPN", Some(""), true, true),
        // Distinct NM device not in kernel WG list.
        make_nm("3333-cccc", "OpenVPN", Some("tun0"), true, true),
        // Inactive VPN excluded.
        make_nm("4444-dddd", "StandbyVPN", Some("tun1"), false, true),
        // Active non-VPN excluded.
        make_nm("5555-eeee", "Wired", Some("eth0"), true, false),
    ];
    // Unique active keys: `if:WG0`, `if:wg0`, `if:1111-aaaa`, `uuid:1111-aaaa`, `uuid:2222-bbbb`, `if:tun0`.
    assert_eq!(count_active_vpn_tunnels(&wg, &nm), 6);

    // Blank or whitespace-only UUIDs on deviceless active VPNs must be skipped (not inserted as "uuid:").
    let blank_uuid_nm = vec![
        make_nm("", "BlankA", None, true, true),
        make_nm("   ", "BlankB", Some("  "), true, true),
        make_nm("\u{00A0}\u{3000}\t\n", "BlankC", None, true, true),
    ];
    assert_eq!(count_active_vpn_tunnels(&[], &blank_uuid_nm), 0);

    // Blank UUID with a valid device name still counts under the `if:` namespace.
    let blank_uuid_with_dev = vec![make_nm("   ", "DevOnly", Some("wg9"), true, true)];
    assert_eq!(count_active_vpn_tunnels(&[], &blank_uuid_with_dev), 1);
}

#[test]
fn badge_formatters_cover_numeric_bounds_and_single_language_copy() {
    const { assert!(LOCALES.len() == 2) };

    for loc in LOCALES {
        for count in [0_usize, 1, 2, 42, usize::MAX] {
            let badge = format_vpn_active_badge(count, loc);
            assert!(badge.contains(&count.to_string()));
            assert_eq!(badge.trim(), badge);
            assert_clean_display(&badge);
            assert_pure_copy(loc, &badge);
        }
        assert_eq!(
            format_vpn_active_badge(0, loc),
            match loc {
                UiLocale::ZhCn => "已开启 0",
                UiLocale::EnUs => "0 Active",
            }
        );
    }
}

#[test]
fn count_active_vpn_tunnels_strips_bidi_and_controls_in_keys_and_checks_operstate() {
    let wg = vec![
        make_wg(" \u{202E}WG\x070\u{200B} ", "UP"),
        make_wg("wg\u{FEFF}1\x1b", "up"),
        // Control/Bidi-only interface names normalize to empty and are skipped.
        make_wg("\u{202E}\x07\x1b\u{FEFF}", "up"),
        // Non-exact operstate values (trailing Bidi/newline) are excluded.
        make_wg("wg-bidi-state", "up\u{200B}"),
        make_wg("wg-nl-state", "UP\n"),
    ];
    let nm = vec![
        // Upper-case WG0 and lower-case wg0 remain distinct.
        make_nm("aaaa-0001", "wg0-clean", Some("wg0"), true, true),
        // The same applies to WG1/wg1.
        make_nm(
            "bbbb-0002",
            "wg1-dirty",
            Some("\u{200D}WG\x001\u{2069}"),
            true,
            true,
        ),
        // Control/Bidi-only device falls back to normalized UUID.
        make_nm(
            " \u{202E}CCCC-0003\x07 ",
            "FallbackUuid",
            Some("\u{202E}\x07"),
            true,
            true,
        ),
        // Same UUID without controls deduplicates with the entry above.
        make_nm("cccc-0003", "DupUuid", None, true, true),
        // Control/Bidi-only device AND UUID is skipped entirely.
        make_nm(
            "\u{200B}\x1b\u{FEFF}",
            "Ghost",
            Some("\u{202A}\x00"),
            true,
            true,
        ),
    ];
    assert_eq!(count_active_vpn_tunnels(&wg, &nm), 5);
}

#[test]
fn plugin_session_on_an_uplink_never_masks_a_wireguard_device() {
    let wg = [make_wg("same", "up")];
    let mut plugin = make_nm("one", "A", Some("same"), true, true);
    plugin.conn_type = "vpn".into();
    let mut other = plugin.clone();
    other.uuid = "two".into();
    let mut ordinary = plugin.clone();
    ordinary.conn_type = "tun".into();
    ordinary.uuid = "unrelated".into();
    assert_eq!(count_active_vpn_tunnels(&wg, &[plugin, other, ordinary]), 3);
}
