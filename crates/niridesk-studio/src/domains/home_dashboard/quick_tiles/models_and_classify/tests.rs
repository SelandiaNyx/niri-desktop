//! Focused unit tests for `models_and_classify` submodules covering edge cases in wireless chip
//! formatting, VPN/proxy/echo-cancel/timer classification, secret non-leakage, Bidi/control/Unicode
//! whitespace boundaries, and single-language copy purity.
//!
//! - **Owns**: Module-level regression tests for `wireless_chip`, `descriptors`, `cockpit_types`,
//!   and `cockpit_classify`.
//! - **Does NOT own**: Widget tooltip or integration copy tests (`quick_tiles/tests.rs`).

use std::collections::HashSet;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    EasyEffectsStatus, EchoCancelOptions, EchoCancelStatus, NmSavedConnection, SystemProxyConfig,
    SystemdTimerInfo, TimerScope, WireGuardInterfaceInfo, WirelessBatteryDevice,
    WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
};

use super::*;
use crate::domains::BadgeKind;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const ALL_10_DEVICE_KINDS: [WirelessDeviceKind; 10] = [
    WirelessDeviceKind::Mouse,
    WirelessDeviceKind::Keyboard,
    WirelessDeviceKind::Headset,
    WirelessDeviceKind::Gamepad,
    WirelessDeviceKind::Phone,
    WirelessDeviceKind::Tablet,
    WirelessDeviceKind::Speaker,
    WirelessDeviceKind::Wearable,
    WirelessDeviceKind::LaptopBattery,
    WirelessDeviceKind::Other,
];

fn mk_wireless(name: &str, kind: WirelessDeviceKind, percent: Option<u8>) -> WirelessBatteryDevice {
    WirelessBatteryDevice {
        id: name.into(),
        name: name.into(),
        kind,
        source: WirelessBatterySource::UPower,
        percent,
        charging_state: WirelessChargingState::Discharging,
        level: None,
        needs_udev_permission: percent.is_none(),
        dev_path: None,
        vid_pid: None,
        mac_address: None,
    }
}

fn mk_timer(unit: &str, scope: TimerScope, active_state: &str) -> SystemdTimerInfo {
    SystemdTimerInfo {
        unit: unit.into(),
        activates: "svc.service".into(),
        scope,
        next_unix_usec: None,
        left_usec: None,
        last_unix_usec: None,
        passed_usec: None,
        next_text: None,
        left_text: None,
        last_text: None,
        passed_text: None,
        active_state: active_state.into(),
        sub_state: "waiting".into(),
        enabled_state: "enabled".into(),
        description: String::new(),
        is_protected: false,
    }
}

fn mk_echo(mod_ok: bool, aec_ok: bool, conf: bool, active: bool, ee_run: bool) -> EchoCancelStatus {
    EchoCancelStatus {
        conf_installed: conf,
        conf_path: "/tmp/52.conf".into(),
        module_available: mod_ok,
        webrtc_aec_available: aec_ok,
        runtime_node_active: active,
        options: EchoCancelOptions::default(),
        easyeffects: EasyEffectsStatus {
            installed: ee_run,
            binary_path: None,
            flatpak_installed: false,
            running: ee_run,
        },
    }
}

fn assert_pure_view(view: &CockpitSignalView, loc: UiLocale) {
    assert!(!view.detail_is_raw);
    assert_eq!(validate_single_language_copy(loc, &view.badge_text), Ok(()), "badge={:?}", view.badge_text);
    assert_eq!(validate_single_language_copy(loc, &view.detail_text), Ok(()), "detail={:?}", view.detail_text);
}

#[test]
fn wireless_chip_handles_empty_unreadable_and_single_percentage_boundaries() {
    for loc in UiLocale::ALL {
        assert_eq!(build_wireless_chip_view(&[], loc), None);
        let unreadable = [
            mk_wireless("Mouse", WirelessDeviceKind::Mouse, None),
            mk_wireless("Pad", WirelessDeviceKind::Gamepad, None),
        ];
        assert_eq!(build_wireless_chip_view(&unreadable, loc), None);
    }

    // One readable device mixed with unreadable entries still uses the single-device path.
    let mixed = [
        mk_wireless("Ghost", WirelessDeviceKind::Mouse, None),
        mk_wireless("  Keychron K2  ", WirelessDeviceKind::Keyboard, Some(10)),
    ];
    let mixed_view = build_wireless_chip_view(&mixed, UiLocale::EnUs).unwrap();
    assert_eq!(mixed_view.raw_device_name.as_deref(), Some("Keychron K2"));
    assert_eq!(mixed_view.localized_label, None);
    assert_eq!(mixed_view.pct, 10);
    assert_eq!(mixed_view.badge_kind, BadgeKind::Err);

    for (pct, clamped, expected) in [
        (0_u8, 0_u8, BadgeKind::Err),
        (10, 10, BadgeKind::Err),
        (11, 11, BadgeKind::Warn),
        (25, 25, BadgeKind::Warn),
        (26, 26, BadgeKind::Ok),
        (100, 100, BadgeKind::Ok),
        (u8::MAX, 100, BadgeKind::Ok),
    ] {
        let v = build_wireless_chip_view(&[mk_wireless("Dev", WirelessDeviceKind::Mouse, Some(pct))], UiLocale::EnUs).unwrap();
        assert_eq!(v.pct, clamped);
        assert_eq!(v.badge_kind, expected, "pct={pct}");
    }
}

#[test]
fn wireless_chip_handles_blank_unicode_ws_fallback_and_multi_device_summary() {
    let all_ws: String = ALL_18_NON_CONTROL_UNICODE_WS.iter().collect();
    for kind in ALL_10_DEVICE_KINDS {
        for loc in UiLocale::ALL {
            let v = build_wireless_chip_view(&[mk_wireless(&all_ws, kind, Some(50))], loc).unwrap();
            assert_eq!(v.raw_device_name, None);
            let label = v.localized_label.as_deref().unwrap();
            assert!(!label.is_empty());
            assert_eq!(validate_single_language_copy(loc, label), Ok(()), "kind={kind:?}, loc={loc:?}");
        }
    }

    // Outer Unicode WS is trimmed while internal Bidi/raw content stays flagged via raw_device_name.
    let bidi_name = format!("{all_ws}Head\u{202E}set\x07{all_ws}");
    let raw_view = build_wireless_chip_view(&[mk_wireless(&bidi_name, WirelessDeviceKind::Headset, Some(25))], UiLocale::ZhCn).unwrap();
    assert_eq!(raw_view.raw_device_name.as_deref(), Some("Head\u{202E}set\x07"));
    assert_eq!(raw_view.localized_label, None);
    assert_eq!(raw_view.badge_kind, BadgeKind::Warn);

    // Bidi/control-only names fall back cleanly to the localized device-kind label.
    let bidi_only: String = ALL_17_BIDI.iter().chain(&['\x07', '\u{001B}']).copied().collect();
    let bidi_view = build_wireless_chip_view(&[mk_wireless(&bidi_only, WirelessDeviceKind::Other, Some(80))], UiLocale::EnUs).unwrap();
    assert_eq!(bidi_view.raw_device_name, None);
    assert_eq!(
        bidi_view.localized_label.as_deref(),
        Some(crate::domains::performance_gaming::wireless_battery::device_kind_fallback_name(WirelessDeviceKind::Other, UiLocale::EnUs))
    );

    // Multi-device summary ignores unreadable entries and picks global minimum percentage.
    let multi = [
        mk_wireless("Unreadable", WirelessDeviceKind::Phone, None),
        mk_wireless("Mouse", WirelessDeviceKind::Mouse, Some(72)),
        mk_wireless("Headset", WirelessDeviceKind::Headset, Some(15)),
        mk_wireless("Keyboard", WirelessDeviceKind::Keyboard, Some(15)),
    ];
    for (loc, expected_label) in [
        (UiLocale::ZhCn, "3 台无线外设 · 最低"),
        (UiLocale::EnUs, "3 Wireless · Min"),
    ] {
        let v = build_wireless_chip_view(&multi, loc).unwrap();
        assert_eq!(v.icon_name, "battery-good-symbolic");
        assert_eq!(v.raw_device_name, None);
        assert_eq!(v.localized_label.as_deref(), Some(expected_label));
        assert_eq!(v.pct, 15);
        assert_eq!(v.badge_kind, BadgeKind::Warn);
        assert_eq!(validate_single_language_copy(loc, expected_label), Ok(()));
    }
}

#[test]
fn vpn_classifier_handles_precedence_operstate_case_counts_and_purity() {
    for loc in UiLocale::ALL {
        let empty = classify_vpn_signal(&[], &[], loc);
        assert_eq!(empty.badge_kind, BadgeKind::Neutral);
        assert_pure_view(&empty, loc);
    }

    // Non-matching operstate strings (" up ", "down", "unknown", "") must not count as active.
    let wg_inactive = [
        WireGuardInterfaceInfo { interface: "wg0".into(), operstate: "down".into(), ..Default::default() },
        WireGuardInterfaceInfo { interface: "wg1".into(), operstate: " up ".into(), ..Default::default() },
        WireGuardInterfaceInfo { interface: "wg2".into(), operstate: "unknown".into(), ..Default::default() },
    ];
    let nm_wifi = NmSavedConnection { name: "WiFi".into(), is_active: true, is_vpn_or_tunnel: false, ..Default::default() };
    for loc in UiLocale::ALL {
        let saved = classify_vpn_signal(&wg_inactive, std::slice::from_ref(&nm_wifi), loc);
        assert_eq!(saved.badge_kind, BadgeKind::Neutral);
        assert!(saved.badge_text.starts_with('3'), "badge={}", saved.badge_text);
        assert_pure_view(&saved, loc);
    }

    // Case-insensitive "up" matches; 1 WG + 1 NM active deduplicates via `.max()` and prefers WG name.
    let wg_up = WireGuardInterfaceInfo { interface: " wg0 ".into(), operstate: "uP".into(), ..Default::default() };
    let nm_up = NmSavedConnection { name: " Office VPN ".into(), is_active: true, is_vpn_or_tunnel: true, ..Default::default() };
    let both = classify_vpn_signal(std::slice::from_ref(&wg_up), std::slice::from_ref(&nm_up), UiLocale::EnUs);
    assert_eq!(both.badge_kind, BadgeKind::Ok);
    assert_eq!(both.badge_text, "1 Active");
    assert_eq!(both.detail_text, "wg0");
    assert!(both.detail_is_raw);

    // Blank WG falls back to active NM VPN name; both blank fall back to localized copy.
    let all_ws: String = ALL_18_NON_CONTROL_UNICODE_WS.iter().collect();
    let wg_blank = WireGuardInterfaceInfo { interface: all_ws.clone(), operstate: "UP".into(), ..Default::default() };
    let fallback_nm = classify_vpn_signal(std::slice::from_ref(&wg_blank), std::slice::from_ref(&nm_up), UiLocale::EnUs);
    assert_eq!(fallback_nm.detail_text, "Office VPN");
    assert!(fallback_nm.detail_is_raw);

    let nm_blank = NmSavedConnection { name: all_ws, is_active: true, is_vpn_or_tunnel: true, ..Default::default() };
    for loc in UiLocale::ALL {
        let fallback_loc = classify_vpn_signal(std::slice::from_ref(&wg_blank), std::slice::from_ref(&nm_blank), loc);
        assert_eq!(fallback_loc.badge_kind, BadgeKind::Ok);
        assert_pure_view(&fallback_loc, loc);
    }

    // Multiple active interfaces use generic localized detail rather than picking one name.
    let wg_two = [
        WireGuardInterfaceInfo { interface: "wg0".into(), operstate: "up".into(), ..Default::default() },
        WireGuardInterfaceInfo { interface: "wg1".into(), operstate: "UP".into(), ..Default::default() },
    ];
    for (loc, expected_badge) in [(UiLocale::ZhCn, "2 在线"), (UiLocale::EnUs, "2 Active")] {
        let multi = classify_vpn_signal(&wg_two, &[], loc);
        assert_eq!(multi.badge_kind, BadgeKind::Ok);
        assert_eq!(multi.badge_text, expected_badge);
        assert_pure_view(&multi, loc);
    }
}

#[test]
fn proxy_classifier_covers_all_combinations_ws_and_secret_non_leakage() {
    let secret_http = "http://user:supersecret@127.0.0.1:7890";
    let secret_https = "https://admin:topsecret@example.com:8443";
    let secret_socks = "SoCkS5h://user:pw@127.0.0.1:1080";
    let secret_all_http = "http://token:xyz@127.0.0.1:1080";
    let ws: String = ALL_18_NON_CONTROL_UNICODE_WS.iter().collect();

    let cases = [
        (
            SystemProxyConfig { enabled: false, http_proxy: secret_http.into(), https_proxy: secret_https.into(), all_proxy: secret_socks.into(), no_proxy: "localhost".into() },
            BadgeKind::Neutral, "文件未指定代理", "No saved address",
        ),
        (
            SystemProxyConfig { enabled: true, http_proxy: secret_http.into(), https_proxy: String::new(), all_proxy: secret_socks.into(), no_proxy: String::new() },
            BadgeKind::Ok, "HTTP/HTTPS/SOCKS5", "HTTP & SOCKS5",
        ),
        (
            SystemProxyConfig { enabled: true, http_proxy: secret_http.into(), https_proxy: String::new(), all_proxy: secret_all_http.into(), no_proxy: String::new() },
            BadgeKind::Ok, "HTTP/HTTPS 与全局", "HTTP/HTTPS & All",
        ),
        (
            SystemProxyConfig { enabled: true, http_proxy: ws.clone(), https_proxy: secret_https.into(), all_proxy: ws.clone(), no_proxy: String::new() },
            BadgeKind::Ok, "HTTP/HTTPS", "HTTP / HTTPS",
        ),
        (
            SystemProxyConfig { enabled: true, http_proxy: String::new(), https_proxy: String::new(), all_proxy: "  SOCKS4a://proxy:1080".into(), no_proxy: String::new() },
            BadgeKind::Ok, "全局代理", "SOCKS4 Proxy",
        ),
        (
            SystemProxyConfig { enabled: true, http_proxy: secret_http.into(), https_proxy: String::new(), all_proxy: "socks4://127.0.0.1:1080".into(), no_proxy: String::new() },
            BadgeKind::Ok, "HTTP/HTTPS 与全局", "HTTP & SOCKS4",
        ),
        (
            SystemProxyConfig { enabled: true, http_proxy: String::new(), https_proxy: String::new(), all_proxy: "socksfoo://proxy:1080".into(), no_proxy: String::new() },
            BadgeKind::Ok, "全局代理", "All Traffic",
        ),
        (
            SystemProxyConfig { enabled: true, http_proxy: String::new(), https_proxy: String::new(), all_proxy: secret_all_http.into(), no_proxy: String::new() },
            BadgeKind::Ok, "全局代理", "All Traffic",
        ),
        (
            SystemProxyConfig { enabled: true, http_proxy: ws.clone(), https_proxy: "\t\r\n ".into(), all_proxy: ws, no_proxy: String::new() },
            BadgeKind::Ok, "会话代理已启用", "Enabled",
        ),
    ];

    for (cfg, kind, zh_detail, en_detail) in cases {
        for (loc, expected_detail) in [(UiLocale::ZhCn, zh_detail), (UiLocale::EnUs, en_detail)] {
            let view = classify_proxy_signal(&cfg, loc);
            assert_eq!(view.badge_kind, kind);
            assert_eq!(view.detail_text, expected_detail);
            for leak in ["supersecret", "topsecret", "xyz", "pw", "127.0.0.1", "example.com", "7890", "8443", "1080"] {
                assert!(!view.detail_text.contains(leak) && !view.badge_text.contains(leak), "leaked {leak}");
            }
            assert_pure_view(&view, loc);
        }
    }
}

#[test]
fn echo_cancel_and_timer_classifiers_cover_all_branches_and_locales() {
    let echo_cases = [
        (mk_echo(false, true, true, true, true), BadgeKind::Warn),
        (mk_echo(true, false, true, true, true), BadgeKind::Warn),
        (mk_echo(false, false, false, false, false), BadgeKind::Warn),
        (mk_echo(true, true, true, true, true), BadgeKind::Ok),
        (mk_echo(true, true, true, false, true), BadgeKind::Accent),
        (mk_echo(true, true, false, false, true), BadgeKind::Ok),
        (mk_echo(true, true, false, true, false), BadgeKind::Neutral),
    ];
    for (st, expected_kind) in echo_cases {
        for loc in UiLocale::ALL {
            let view = classify_echo_cancel_signal(&st, loc);
            assert_eq!(view.badge_kind, expected_kind, "st={st:?}, loc={loc:?}");
            assert_pure_view(&view, loc);
        }
    }

    // Empty timers
    for loc in UiLocale::ALL {
        let empty = classify_timers_signal(&[], &[], loc);
        assert_eq!(empty.badge_kind, BadgeKind::Neutral);
        assert_pure_view(&empty, loc);
    }

    // Configured non-active/non-failed (case-insensitive match, padded whitespace stays idle)
    let idle_sys = [
        mk_timer("a.timer", TimerScope::System, "inactive"),
        mk_timer("b.timer", TimerScope::System, " active "),
    ];
    for (loc, expected_badge, expected_detail) in [
        (UiLocale::ZhCn, "均未激活", "已配置 2 个任务"),
        (UiLocale::EnUs, "Idle", "2 timers configured"),
    ] {
        let idle = classify_timers_signal(&idle_sys, &[], loc);
        assert_eq!(idle.badge_kind, BadgeKind::Neutral);
        assert_eq!(idle.badge_text, expected_badge);
        assert_eq!(idle.detail_text, expected_detail);
        assert_pure_view(&idle, loc);
    }

    // Active-only across system and user scopes (case-insensitive)
    for (loc, expected_badge, expected_detail) in [
        (UiLocale::ZhCn, "2 运行中", "1 系统 · 1 用户"),
        (UiLocale::EnUs, "2 Active", "1 sys · 1 user"),
    ] {
        let active = classify_timers_signal(
            &[mk_timer("s.timer", TimerScope::System, "ACTIVE")],
            &[mk_timer("u.timer", TimerScope::User, "Active")],
            loc,
        );
        assert_eq!(active.badge_kind, BadgeKind::Ok);
        assert_eq!(active.badge_text, expected_badge);
        assert_eq!(active.detail_text, expected_detail);
        assert_pure_view(&active, loc);
    }

    // Failed in both slices takes priority over active timers
    for (loc, expected_badge, expected_detail) in [
        (UiLocale::ZhCn, "2 异常", "1 个定时器运行中"),
        (UiLocale::EnUs, "2 Failed", "1 active timers"),
    ] {
        let failed = classify_timers_signal(
            &[
                mk_timer("a.timer", TimerScope::System, "failed"),
                mk_timer("b.timer", TimerScope::System, "active"),
            ],
            &[mk_timer("u.timer", TimerScope::User, "failed")],
            loc,
        );
        assert_eq!(failed.badge_kind, BadgeKind::Err);
        assert_eq!(failed.badge_text, expected_badge);
        assert_eq!(failed.detail_text, expected_detail);
        assert_pure_view(&failed, loc);
    }
}

#[test]
fn descriptor_navigation_targets_uniqueness_and_copy_purity() {
    for tile in QuickTile::ALL {
        assert!(!tile.icon_name().is_empty());
        let expected_nav = matches!(tile, QuickTile::Wifi | QuickTile::Bluetooth | QuickTile::HealthBackup);
        assert_eq!(tile.navigates(), expected_nav);
        for loc in UiLocale::ALL {
            assert_eq!(validate_single_language_copy(loc, tile.title(loc)), Ok(()), "tile={tile:?}");
            assert_eq!(validate_single_language_copy(loc, tile.hint(loc)), Ok(()), "tile={tile:?}");
        }
    }

    let mut signal_targets = HashSet::new();
    for sig in CockpitSignal::ALL {
        let (tab, card_id) = sig.target();
        assert_ne!(tab, StudioTab::Home);
        assert!(!card_id.is_empty());
        assert!(signal_targets.insert((tab, card_id)), "duplicate target for {sig:?}");
        assert!(!sig.icon_name().0.is_empty());
        assert!(!sig.icon_name().1.is_empty());
        for loc in UiLocale::ALL {
            assert_eq!(validate_single_language_copy(loc, sig.title(loc)), Ok(()), "sig={sig:?}");
            assert_eq!(validate_single_language_copy(loc, sig.hint(loc)), Ok(()), "sig={sig:?}");
        }
    }

    let mut launch_targets = HashSet::new();
    for spec in LAUNCHPAD {
        assert_ne!(spec.tab, StudioTab::Home);
        assert!(!spec.card_id.is_empty());
        assert!(launch_targets.insert((spec.tab, spec.card_id)), "duplicate launch target {}", spec.card_id);
        assert!(!spec.icon_name.is_empty());
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, spec.title_zh), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, spec.title_en), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, spec.desc_zh), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, spec.desc_en), Ok(()));
    }
}

#[test]
fn vpn_classifier_handles_nm_only_active_inactive_saved_and_bidi_name() {
    let nm_inactive = NmSavedConnection {
        name: "Home WG".into(),
        is_active: false,
        is_vpn_or_tunnel: true,
        ..Default::default()
    };
    for loc in UiLocale::ALL {
        let saved = classify_vpn_signal(&[], std::slice::from_ref(&nm_inactive), loc);
        assert_eq!(saved.badge_kind, BadgeKind::Neutral);
        assert!(saved.badge_text.starts_with('1'), "badge={}", saved.badge_text);
        assert_pure_view(&saved, loc);
    }

    let nm_active = NmSavedConnection {
        name: "  Corp\u{202E}VPN  ".into(),
        is_active: true,
        is_vpn_or_tunnel: true,
        ..Default::default()
    };
    for (loc, expected_badge) in [(UiLocale::ZhCn, "1 在线"), (UiLocale::EnUs, "1 Active")] {
        let active = classify_vpn_signal(&[], std::slice::from_ref(&nm_active), loc);
        assert_eq!(active.badge_kind, BadgeKind::Ok);
        assert_eq!(active.badge_text, expected_badge);
        assert_eq!(active.detail_text, "CorpVPN");
        assert!(active.detail_is_raw);
    }
}

#[test]
fn proxy_classifier_handles_https_only_and_uppercase_socks_without_leaks() {
    let cases = [
        (
            SystemProxyConfig {
                enabled: true,
                http_proxy: String::new(),
                https_proxy: "https://secret:pass@proxy.internal:8443".into(),
                all_proxy: String::new(),
                no_proxy: "localhost,127.0.0.1".into(),
            },
            BadgeKind::Ok,
            "HTTP/HTTPS",
            "HTTP / HTTPS",
        ),
        (
            SystemProxyConfig {
                enabled: true,
                http_proxy: String::new(),
                https_proxy: String::new(),
                all_proxy: "  SOCKS5://user:pw\u{202E}@10.0.0.1:1080".into(),
                no_proxy: String::new(),
            },
            BadgeKind::Ok,
            "SOCKS5 代理",
            "SOCKS5 Proxy",
        ),
    ];
    for (cfg, kind, zh_detail, en_detail) in cases {
        for (loc, expected) in [(UiLocale::ZhCn, zh_detail), (UiLocale::EnUs, en_detail)] {
            let view = classify_proxy_signal(&cfg, loc);
            assert_eq!(view.badge_kind, kind);
            assert_eq!(view.detail_text, expected);
            for leak in ["secret", "pass", "proxy.internal", "8443", "10.0.0.1", "1080", "\u{202E}"] {
                assert!(!view.detail_text.contains(leak) && !view.badge_text.contains(leak));
            }
            assert_pure_view(&view, loc);
        }
    }
}

#[test]
fn timer_classifier_handles_user_only_active_and_case_insensitive_failed() {
    let user_active = [
        mk_timer("u1.timer", TimerScope::User, "ACTIVE"),
        mk_timer("u2.timer", TimerScope::User, "active"),
    ];
    for (loc, expected_badge, expected_detail) in [
        (UiLocale::ZhCn, "2 运行中", "0 系统 · 2 用户"),
        (UiLocale::EnUs, "2 Active", "0 sys · 2 user"),
    ] {
        let view = classify_timers_signal(&[], &user_active, loc);
        assert_eq!(view.badge_kind, BadgeKind::Ok);
        assert_eq!(view.badge_text, expected_badge);
        assert_eq!(view.detail_text, expected_detail);
        assert_pure_view(&view, loc);
    }

    let padded_failed = [mk_timer("x.timer", TimerScope::User, " failed ")];
    for loc in UiLocale::ALL {
        let view = classify_timers_signal(&[], &padded_failed, loc);
        assert_eq!(view.badge_kind, BadgeKind::Neutral);
        assert_pure_view(&view, loc);
    }

    let user_failed = [mk_timer("f.timer", TimerScope::User, "FaIlEd")];
    for (loc, expected_badge) in [(UiLocale::ZhCn, "1 异常"), (UiLocale::EnUs, "1 Failed")] {
        let view = classify_timers_signal(&[], &user_failed, loc);
        assert_eq!(view.badge_kind, BadgeKind::Err);
        assert_eq!(view.badge_text, expected_badge);
        assert_pure_view(&view, loc);
    }
}
