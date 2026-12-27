//! Unit tests for Domain 5 (`network_remote`) sub-tab metadata, weak hook lifecycle,
//! initial hero-badge state mapping, VPN deduplication, Unicode boundary handling,
//! and single-language copy auditing.
//!
//! - **What this file owns**: Pure, display-free unit tests executed under `cargo test --lib`.
//! - **Does NOT own**: Production UI builders or GTK display-dependent widget tests.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use niridesk_design::{UiLocale as DesignLocale, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DnsPreset, NmSavedConnection, RemoteServiceKind, WifiSecurity, WireGuardInterfaceInfo,
};

use super::sync_hooks::initial_network_badge;
use super::{NetSyncHooks, remote_services, subtab_labels, vpn_proxy_hosts, wifi_interfaces};
use crate::domains::BadgeKind;

/// Canonical 17 Unicode Bidi / zero-width / BOM format code points.
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Non-control Unicode `is_whitespace()` scalars: ASCII `U+0020` plus 18 non-ASCII spaces
/// (the other 6 Unicode `White_Space` code points are C0/C1 controls).
const NON_CONTROL_UNICODE_WS: [char; 19] = [
    '\u{0020}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}', '\u{3000}',
];

const BOTH_LOCALES: [(UiLocale, DesignLocale); 2] = [
    (UiLocale::ZhCn, DesignLocale::ZhCn),
    (UiLocale::EnUs, DesignLocale::EnUs),
];

fn contains_cjk_or_fullwidth(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\u{3000}'..='\u{303F}'
                | '\u{3400}'..='\u{4DBF}'
                | '\u{4E00}'..='\u{9FFF}'
                | '\u{F900}'..='\u{FAFF}'
                | '\u{FF00}'..='\u{FFEF}'
        )
    })
}

fn wg_iface(name: &str, operstate: &str) -> WireGuardInterfaceInfo {
    WireGuardInterfaceInfo {
        interface: name.into(),
        operstate: operstate.into(),
        listen_port: Some(51820),
        public_key: None,
        peers: Vec::new(),
        telemetry_limited: true,
    }
}

fn nm_conn(
    uuid: &str,
    name: &str,
    conn_type: &str,
    device: Option<&str>,
    is_active: bool,
    is_vpn_or_tunnel: bool,
) -> NmSavedConnection {
    NmSavedConnection {
        uuid: uuid.into(),
        name: name.into(),
        conn_type: conn_type.into(),
        device: device.map(Into::into),
        state: is_active.then(|| "activated".into()),
        autoconnect: false,
        is_active,
        is_vpn_or_tunnel,
    }
}

#[test]
fn wifi_security_badge_formats_all_variants_in_both_locales() {
    let expected = [
        (WifiSecurity::Open, "开放网络", "Open"),
        (WifiSecurity::Wep, "基础加密", "WEP"),
        (WifiSecurity::Wpa2, "个人加密", "WPA2"),
        (WifiSecurity::Wpa3, "增强加密", "WPA3-SAE"),
        (WifiSecurity::Enterprise, "企业认证", "802.1X"),
    ];
    for (sec, zh, en) in expected {
        let got_zh = wifi_interfaces::security_badge_str(sec, UiLocale::ZhCn);
        let got_en = wifi_interfaces::security_badge_str(sec, UiLocale::EnUs);
        assert_eq!(got_zh, zh);
        assert_eq!(got_en, en);
        assert_eq!(
            validate_single_language_copy(DesignLocale::ZhCn, got_zh),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(DesignLocale::EnUs, got_en),
            Ok(())
        );
        assert!(!contains_cjk_or_fullwidth(got_en));
    }
}

#[test]
fn domain5_subtabs_dns_vpn_proxy_hosts_and_remote_copy_pass_audit() {
    for (ipc_loc, des_loc) in BOTH_LOCALES {
        for (_, label, _) in subtab_labels(ipc_loc) {
            assert_eq!(
                validate_single_language_copy(des_loc, label),
                Ok(()),
                "subtab label failed ({ipc_loc}): {label:?}"
            );
            if ipc_loc == UiLocale::EnUs {
                assert!(!contains_cjk_or_fullwidth(label));
            }
        }
        let mut seen_tooltips = HashSet::new();
        for preset in DnsPreset::ALL {
            let lbl = wifi_interfaces::dns_preset_button_label(preset, ipc_loc);
            let tip = wifi_interfaces::dns_preset_tooltip(preset, ipc_loc);
            assert_eq!(validate_single_language_copy(des_loc, lbl), Ok(()));
            assert_eq!(validate_single_language_copy(des_loc, tip), Ok(()));
            assert!(!lbl.is_empty() && !tip.is_empty());
            assert!(seen_tooltips.insert(tip), "duplicate DNS tooltip: {tip}");
            if ipc_loc == UiLocale::EnUs {
                assert!(!contains_cjk_or_fullwidth(lbl));
                assert!(!contains_cjk_or_fullwidth(tip));
            }
        }
        assert_eq!(
            wifi_interfaces::dns_preset_button_label(DnsPreset::AutomaticDhcp, UiLocale::ZhCn),
            "自动"
        );
        assert_eq!(
            wifi_interfaces::dns_preset_button_label(DnsPreset::AutomaticDhcp, UiLocale::EnUs),
            "Auto"
        );
        assert_eq!(
            wifi_interfaces::dns_preset_button_label(DnsPreset::Cloudflare, ipc_loc),
            "1.1.1.1"
        );
        assert_eq!(
            wifi_interfaces::dns_preset_button_label(DnsPreset::Quad9, ipc_loc),
            "9.9.9.9"
        );
        assert_eq!(
            wifi_interfaces::dns_preset_button_label(DnsPreset::Google, ipc_loc),
            "8.8.8.8"
        );
        assert_eq!(
            wifi_interfaces::dns_preset_button_label(DnsPreset::AliDns, ipc_loc),
            "223.5.5.5"
        );
        for kind in [
            "ethernet",
            "wifi",
            "bridge",
            "wireguard",
            "vpn",
            "tun",
            "dns",
            "other",
        ] {
            let label = wifi_interfaces::interface_kind_label(kind, ipc_loc);
            assert_eq!(validate_single_language_copy(des_loc, label), Ok(()));
            if ipc_loc == UiLocale::EnUs {
                assert!(!contains_cjk_or_fullwidth(label));
            }
        }
        for ctype in [
            "802-11-wireless",
            "802-3-ethernet",
            "wireguard",
            "vpn",
            "tun",
            "bridge",
            "vlan",
            "custom",
        ] {
            let label = wifi_interfaces::connection_type_label(ctype, ipc_loc);
            assert_eq!(validate_single_language_copy(des_loc, label), Ok(()));
            if ipc_loc == UiLocale::EnUs {
                assert!(!contains_cjk_or_fullwidth(label));
            }
        }
        let mut seen_confirm_headings = HashSet::new();
        for svc in RemoteServiceKind::ALL {
            for enable in [true, false] {
                let tip = remote_services::remote_service_tooltip(svc, enable, ipc_loc);
                assert_eq!(validate_single_language_copy(des_loc, tip), Ok(()));
                assert!(!tip.is_empty());
                let (h, b, a) = remote_services::remote_service_confirm_copy(svc, enable, ipc_loc);
                assert!(seen_confirm_headings.insert(h), "duplicate heading: {h}");
                for s in [h, b, a] {
                    assert_eq!(validate_single_language_copy(des_loc, s), Ok(()));
                    assert!(!s.is_empty());
                    if ipc_loc == UiLocale::EnUs {
                        assert!(!contains_cjk_or_fullwidth(s));
                    }
                }
            }
        }

        // Badge count formatters across 0, 1, typical, and `usize::MAX` boundaries.
        for count in [0_usize, 1, 4, usize::MAX] {
            let prof_b = wifi_interfaces::format_profiles_count_badge(count, ipc_loc);
            let vpn_b = vpn_proxy_hosts::format_vpn_active_badge(count, ipc_loc);
            let (hc, hs) = vpn_proxy_hosts::format_hosts_count_badges(count, count, ipc_loc);
            for badge in [prof_b.as_str(), vpn_b.as_str(), hc.as_str(), hs.as_str()] {
                assert_eq!(validate_single_language_copy(des_loc, badge), Ok(()));
                assert!(badge.contains(&count.to_string()));
                if ipc_loc == UiLocale::EnUs {
                    assert!(!contains_cjk_or_fullwidth(badge));
                }
            }
        }
        let (hc_asym, hs_asym) = vpn_proxy_hosts::format_hosts_count_badges(3, 5, ipc_loc);
        assert!(hc_asym.contains('3') && hs_asym.contains('5'));

        for extra in [
            tr(ipc_loc, "已保存的网络配置", "Saved Network Profiles"),
            tr(ipc_loc, "VPN 与 WireGuard 隧道", "VPN & WireGuard Tunnels"),
            tr(ipc_loc, "系统代理配置", "Isolated System Proxy"),
            tr(ipc_loc, "/etc/hosts 自定义映射", "/etc/hosts Custom Entries"),
            tr(
                ipc_loc,
                "通过独立配置文件 ~/.config/environment.d/60-niridesk-proxy.conf 管理代理环境变量，停用时自动清理且零影响其他配置。",
                "Manage session HTTP/HTTPS/SOCKS5/NO_PROXY via isolated ~/.config/environment.d/60-niridesk-proxy.conf (removed cleanly when disabled).",
            ),
            tr(
                ipc_loc,
                "仅管理 /etc/hosts 中由 Studio 托管的独立隔离区块，绝不改动系统默认及手动条目，写入前自动备份并请求 Polkit 授权。",
                "Manage only the isolated # BEGIN NIRIDESK HOSTS .. # END NIRIDESK HOSTS block inside /etc/hosts; system and manual lines stay untouched.",
            ),
            tr(
                ipc_loc,
                "当前未检测到活跃的 WireGuard 内核接口。",
                "No active WireGuard kernel interfaces detected.",
            ),
            tr(
                ipc_loc,
                "请先断开当前活跃配置，再执行删除",
                "Disconnect this active profile before deleting",
            ),
            tr(ipc_loc, "SOCKS5 全局代理", "SOCKS5 / All Proxy (ALL_PROXY)"),
            tr(ipc_loc, "免代理直连列表", "Bypass List (NO_PROXY)"),
            tr(ipc_loc, "输入 HTTP 代理地址与端口", "http://127.0.0.1:7890"),
            tr(
                ipc_loc,
                "输入 SOCKS5 或通用代理地址与端口",
                "socks5h://127.0.0.1:1080",
            ),
            tr(ipc_loc, "输入 IPv4 或 IPv6 地址", "IP (e.g. 127.0.0.1)"),
            tr(ipc_loc, "写入 /etc/hosts", "Apply to /etc/hosts"),
            tr(ipc_loc, "重启门户", "Restart Portal"),
            tr(
                ipc_loc,
                "蓝牙电量报告 (BlueZ 实验协议)",
                "Bluetooth Battery Reporting (BlueZ Experimental)",
            ),
        ] {
            assert_eq!(
                validate_single_language_copy(des_loc, extra),
                Ok(()),
                "copy audit failed ({ipc_loc}): {extra:?}"
            );
        }
        let (p4, pdns, p6) = wifi_interfaces::iface_label_prefixes(ipc_loc);
        for p in [p4, pdns, p6] {
            assert_eq!(
                validate_single_language_copy(des_loc, p),
                Ok(()),
                "prefix audit failed ({ipc_loc}): {p:?}"
            );
        }
        if ipc_loc == UiLocale::ZhCn {
            assert_eq!((p4, pdns, p6), ("IPv4：", "DNS：", "IPv6："));
        } else {
            assert_eq!((p4, pdns, p6), ("IPv4:", "DNS:", "IPv6:"));
            assert!(!p4.contains('：') && !pdns.contains('：') && !p6.contains('：'));
        }
    }
}

#[test]
fn connection_and_interface_labels_handle_aliases_unicode_ws_bidi_and_controls() {
    assert_eq!(
        NON_CONTROL_UNICODE_WS
            .iter()
            .filter(|c| **c != ' ')
            .count(),
        18
    );

    // Canonical mappings, aliases, and mixed-case variants.
    assert_eq!(
        wifi_interfaces::connection_type_label("802-11-WIRELESS", UiLocale::ZhCn),
        "Wi-Fi"
    );
    assert_eq!(
        wifi_interfaces::connection_type_label("WiFi", UiLocale::EnUs),
        "Wi-Fi"
    );
    assert_eq!(
        wifi_interfaces::connection_type_label("802-3-Ethernet", UiLocale::ZhCn),
        "有线网卡"
    );
    assert_eq!(
        wifi_interfaces::connection_type_label("ETHERNET", UiLocale::EnUs),
        "Ethernet"
    );
    assert_eq!(
        wifi_interfaces::connection_type_label("WireGuard", UiLocale::ZhCn),
        "WireGuard"
    );
    assert_eq!(
        wifi_interfaces::connection_type_label("VPN", UiLocale::EnUs),
        "VPN"
    );
    assert_eq!(
        wifi_interfaces::connection_type_label("TUN", UiLocale::ZhCn),
        "虚拟隧道"
    );
    assert_eq!(
        wifi_interfaces::connection_type_label("BRIDGE", UiLocale::EnUs),
        "Bridge"
    );
    assert_eq!(
        wifi_interfaces::connection_type_label("VLAN", UiLocale::EnUs),
        "VLAN"
    );
    assert_eq!(
        wifi_interfaces::connection_type_label("", UiLocale::ZhCn),
        "网络连接"
    );
    assert_eq!(
        wifi_interfaces::connection_type_label("", UiLocale::EnUs),
        "Network"
    );
    assert_eq!(
        wifi_interfaces::interface_kind_label("WIFI", UiLocale::ZhCn),
        "无线网卡"
    );
    assert_eq!(
        wifi_interfaces::interface_kind_label("WiFi", UiLocale::EnUs),
        "Wi-Fi"
    );
    assert_eq!(
        wifi_interfaces::interface_kind_label("WireGuard", UiLocale::EnUs),
        "Tunnel"
    );
    assert_eq!(
        wifi_interfaces::interface_kind_label("DNS", UiLocale::ZhCn),
        "系统解析"
    );
    assert_eq!(
        wifi_interfaces::interface_kind_label("", UiLocale::EnUs),
        "Interface"
    );

    // All 17 Bidi/invisible scalars do not spoof labels; `trim()` leaves them so generic fallback wins.
    for ch in CANONICAL_17_BIDI {
        let conn = format!("{ch}wifi{ch}");
        assert_eq!(
            wifi_interfaces::connection_type_label(&conn, UiLocale::EnUs),
            "Network",
            "bidi U+{:04X}",
            ch as u32
        );
        assert_eq!(
            wifi_interfaces::interface_kind_label(&conn, UiLocale::ZhCn),
            "网络接口",
            "bidi U+{:04X}",
            ch as u32
        );
    }

    // All 65 C0+C1 controls: the 6 whitespace controls trim to match; the 59 others fall back.
    let mut ctrl_count = 0_usize;
    for code in (0x0000_u32..=0x001F).chain([0x007F]).chain(0x0080..=0x009F) {
        let ch = char::from_u32(code).expect("valid control scalar");
        ctrl_count += 1;
        let wrapped = format!("{ch}wifi{ch}");
        let expected_conn = if ch.is_whitespace() {
            "Wi-Fi"
        } else {
            "Network"
        };
        let expected_kind = if ch.is_whitespace() {
            "Wi-Fi"
        } else {
            "Interface"
        };
        assert_eq!(
            wifi_interfaces::connection_type_label(&wrapped, UiLocale::EnUs),
            expected_conn,
            "control U+{code:04X}"
        );
        assert_eq!(
            wifi_interfaces::interface_kind_label(&wrapped, UiLocale::EnUs),
            expected_kind,
            "control U+{code:04X}"
        );
    }
    assert_eq!(ctrl_count, 65);

    // All 19 non-control Unicode WS chars trim cleanly for both helpers.
    for ws in NON_CONTROL_UNICODE_WS {
        let wrapped = format!("{ws}ethernet{ws}");
        assert_eq!(
            wifi_interfaces::connection_type_label(&wrapped, UiLocale::ZhCn),
            "有线网卡",
            "ws U+{:04X}",
            ws as u32
        );
        assert_eq!(
            wifi_interfaces::interface_kind_label(&wrapped, UiLocale::EnUs),
            "Ethernet",
            "ws U+{:04X}",
            ws as u32
        );
    }

    // Huge malformed input returns bounded static fallback without panicking.
    let giant = "x".repeat(10_000);
    assert_eq!(
        wifi_interfaces::connection_type_label(&giant, UiLocale::EnUs),
        "Network"
    );
    assert_eq!(
        wifi_interfaces::interface_kind_label(&giant, UiLocale::ZhCn),
        "网络接口"
    );
}

#[test]
fn vpn_active_count_uses_deduplicated_union_across_kernel_wg_and_nm_profiles() {
    assert_eq!(vpn_proxy_hosts::count_active_vpn_tunnels(&[], &[]), 0);

    let wg = vec![wg_iface("wg0", "up")];
    let nm = vec![
        nm_conn("1111", "Office OpenVPN", "vpn", Some("tun0"), true, true),
        nm_conn("2222", "wg0-nm", "wireguard", Some("wg0"), true, true),
    ];
    // wg0 (kernel + NM) counts once, plus tun0 (OpenVPN) -> 2 active tunnels.
    assert_eq!(vpn_proxy_hosts::count_active_vpn_tunnels(&wg, &nm), 2);

    // Case-insensitivity & whitespace trimming across kernel WG and NM devices/UUIDs.
    let wg_mixed = vec![
        wg_iface("  WG0  ", "UP"),
        wg_iface("wg-down", "down"),
        wg_iface("wg-unk", "unknown"),
        wg_iface("wg-empty-state", ""),
        wg_iface("   ", "up"),
    ];
    let nm_mixed = vec![
        nm_conn("aaaa", "wg0-dup", "wireguard", Some(" wg0 "), true, true),
        nm_conn("bbbb", "inactive", "vpn", Some("tun1"), false, true),
        nm_conn("cccc", "non-vpn", "802-3-ethernet", Some("eth0"), true, false),
        nm_conn("DDDD-1", "no-dev-1", "vpn", None, true, true),
        nm_conn(" dddd-1 ", "no-dev-dup", "vpn", Some("   "), true, true),
        nm_conn("   ", "no-dev-empty-uuid", "vpn", None, true, true),
    ];
    // Active unique set: `if:wg0` and `uuid:dddd-1` -> 2.
    assert_eq!(
        vpn_proxy_hosts::count_active_vpn_tunnels(&wg_mixed, &nm_mixed),
        2
    );

    // All 19 non-control Unicode WS chars trim cleanly so kernel WG & NM dedupe to 1.
    for ws in NON_CONTROL_UNICODE_WS {
        let wg_ws = vec![wg_iface(&format!("{ws}wg0{ws}"), "up")];
        let nm_ws = vec![nm_conn("1", "wg0", "wireguard", Some("WG0"), true, true)];
        assert_eq!(
            vpn_proxy_hosts::count_active_vpn_tunnels(&wg_ws, &nm_ws),
            1,
            "ws U+{:04X}",
            ws as u32
        );
    }

    // NOTE: `count_active_vpn_tunnels` only runs `.trim().to_ascii_lowercase()` and does NOT
    // strip the 17 Bidi/invisible chars or 59 non-whitespace C0+C1 controls, so a poisoned
    // interface name like `"wg0\u{200B}"` fails to deduplicate against `"wg0"` (counts 2).
    for ch in CANONICAL_17_BIDI {
        let wg_bidi = vec![wg_iface(&format!("wg0{ch}"), "up")];
        let nm_clean = vec![nm_conn("1", "wg0", "wireguard", Some("wg0"), true, true)];
        assert_eq!(
            vpn_proxy_hosts::count_active_vpn_tunnels(&wg_bidi, &nm_clean),
            2,
            "bidi U+{:04X}",
            ch as u32
        );
    }
    for code in (0x0000_u32..=0x001F).chain([0x007F]).chain(0x0080..=0x009F) {
        let ch = char::from_u32(code).expect("valid control scalar");
        let wg_ctrl = vec![wg_iface(&format!("wg0{ch}"), "up")];
        let nm_clean = vec![nm_conn("1", "wg0", "wireguard", Some("wg0"), true, true)];
        let expected = if ch.is_whitespace() { 1 } else { 2 };
        assert_eq!(
            vpn_proxy_hosts::count_active_vpn_tunnels(&wg_ctrl, &nm_clean),
            expected,
            "control U+{code:04X}"
        );
    }
}

#[test]
fn subtab_labels_have_unique_expected_slugs_and_symbolic_icons() {
    let expected = ["network", "vpn-proxy-hosts", "bluetooth", "remote"];
    let zh_specs = subtab_labels(UiLocale::ZhCn);
    let en_specs = subtab_labels(UiLocale::EnUs);
    for (zh, en) in zh_specs.iter().zip(en_specs.iter()) {
        assert_eq!(zh.0, en.0);
        assert_eq!(zh.2, en.2);
        assert_ne!(zh.1, en.1, "localized labels should differ for {}", zh.0);
    }
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let specs = subtab_labels(loc);
        let mut seen = HashSet::new();
        let slugs: Vec<&str> = specs.iter().map(|(s, _, _)| *s).collect();
        assert_eq!(slugs, expected);
        for (slug, label, icon) in specs {
            assert!(seen.insert(slug), "duplicate subtab slug: {slug}");
            assert!(!label.trim().is_empty(), "empty label for {slug}");
            assert!(
                icon.ends_with("-symbolic")
                    && icon
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "subtab icon must be ASCII kebab-case symbolic for {slug}: {icon}"
            );
        }
    }
}

#[test]
fn initial_network_badge_maps_all_states_and_passes_single_language_audit() {
    let cases = [
        (Some(true), Some(BadgeKind::Ok), "网络已连通", "Connected"),
        (Some(false), None, "未连接网络", "Disconnected"),
        (
            None,
            Some(BadgeKind::Warn),
            "网络服务未连接",
            "NetworkManager Unavailable",
        ),
    ];
    for (state, exp_kind, exp_zh, exp_en) in cases {
        let (zk, zt) = initial_network_badge(state, UiLocale::ZhCn);
        let (ek, et) = initial_network_badge(state, UiLocale::EnUs);
        assert_eq!((zk, zt), (exp_kind, exp_zh));
        assert_eq!((ek, et), (exp_kind, exp_en));
        assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, zt), Ok(()));
        assert_eq!(validate_single_language_copy(DesignLocale::EnUs, et), Ok(()));
        assert!(!contains_cjk_or_fullwidth(et));
    }
}

#[test]
fn net_sync_hooks_triggers_live_skips_dropped_and_clears_idempotently() {
    let hooks = NetSyncHooks::default();
    assert!(hooks.hero_badge().is_none());
    // Default hooks with no callbacks or live badge must be safe no-ops.
    hooks.trigger_interfaces();
    hooks.trigger_profiles();
    hooks.trigger_vpn();
    hooks.apply_hero_badge(None, "ignored");
    hooks.apply_hero_badge(Some(BadgeKind::Ok), "ignored");
    hooks.apply_hero_badge(Some(BadgeKind::Warn), "ignored");
    hooks.apply_hero_badge(Some(BadgeKind::Neutral), "ignored");

    let iface_calls = Rc::new(Cell::new(0_usize));
    let prof_calls = Rc::new(Cell::new(0_usize));
    let vpn_calls = Rc::new(Cell::new(0_usize));

    let hooks_reentrant = hooks.clone();
    let iface_c = Rc::clone(&iface_calls);
    let iface_cb: Rc<dyn Fn()> = Rc::new(move || {
        iface_c.set(iface_c.get() + 1);
        // Must not panic even when triggering a sibling or clearing hooks inside a callback.
        hooks_reentrant.trigger_profiles();
    });
    let prof_c = Rc::clone(&prof_calls);
    let prof_cb: Rc<dyn Fn()> = Rc::new(move || prof_c.set(prof_c.get() + 1));
    let vpn_c = Rc::clone(&vpn_calls);
    let vpn_cb: Rc<dyn Fn()> = Rc::new(move || vpn_c.set(vpn_c.get() + 1));

    *hooks.refresh_interfaces.borrow_mut() = Some(Rc::downgrade(&iface_cb));
    *hooks.refresh_profiles.borrow_mut() = Some(Rc::downgrade(&prof_cb));
    *hooks.refresh_vpn.borrow_mut() = Some(Rc::downgrade(&vpn_cb));

    // Cloned handle shares underlying slots.
    let hooks_clone = hooks.clone();
    hooks_clone.trigger_interfaces();
    hooks.trigger_vpn();
    assert_eq!(iface_calls.get(), 1);
    assert_eq!(prof_calls.get(), 1);
    assert_eq!(vpn_calls.get(), 1);

    // Externally locked slot uses `try_borrow` / `try_borrow_mut` without panicking, while
    // unlocked sibling slots still clear cleanly.
    {
        let _locked = hooks.refresh_interfaces.borrow_mut();
        hooks.trigger_interfaces();
        hooks.clear_hooks();
    }
    assert_eq!(iface_calls.get(), 1);
    assert!(hooks.refresh_interfaces.borrow().is_some());
    assert!(hooks.refresh_profiles.borrow().is_none());
    assert!(hooks.refresh_vpn.borrow().is_none());

    // Re-entrant `clear_hooks` inside a callback must not panic and leaves slots cleared.
    let hooks_clear = hooks.clone();
    let clear_cb: Rc<dyn Fn()> = Rc::new(move || {
        hooks_clear.clear_hooks();
    });
    *hooks.refresh_interfaces.borrow_mut() = Some(Rc::downgrade(&clear_cb));
    hooks.trigger_interfaces();
    assert!(hooks.refresh_interfaces.borrow().is_none());

    drop(vpn_cb);
    hooks.trigger_vpn();
    assert_eq!(vpn_calls.get(), 1);

    hooks.clear_hooks();
    hooks.clear_hooks();
    assert!(hooks.refresh_interfaces.borrow().is_none());
    assert!(hooks.refresh_profiles.borrow().is_none());
    assert!(hooks.refresh_vpn.borrow().is_none());

    hooks.trigger_interfaces();
    hooks.trigger_profiles();
    assert_eq!(iface_calls.get(), 1);
    assert_eq!(prof_calls.get(), 1);
}
