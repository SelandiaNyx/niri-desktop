//! Unit tests for Home Quick Controls descriptors, wireless battery chip views, Wave 1–2
//! cockpit signal classifiers, launchpad shortcuts, tile text sanitization, and single-language
//! copy purity.
//!
//! - **Owns**: Pure regression tests for `models_and_classify` and `tile_widgets`'s
//!   non-GTK helpers without requiring a GTK display, IPC socket, or hardcoded host paths.

use std::collections::HashSet;
use std::path::PathBuf;

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{
    EasyEffectsStatus, EchoCancelOptions, EchoCancelStatus, NmSavedConnection, SystemProxyConfig,
    SystemdTimerInfo, TimerScope, WireGuardInterfaceInfo, WirelessBatteryDevice,
    WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
};

use super::tile_widgets::{format_health_tile_tooltip, sanitize_tile_display_text};
use super::*;
use crate::domains::BadgeKind;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const ALL_DEVICE_KINDS: [WirelessDeviceKind; 10] = [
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

fn c0_c1_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}').chain(std::iter::once('\u{007F}')).chain('\u{0080}'..='\u{009F}')
}

fn mk_wireless(name: &str, kind: WirelessDeviceKind, pct: Option<u8>) -> WirelessBatteryDevice {
    WirelessBatteryDevice {
        id: name.into(),
        name: name.into(),
        kind,
        source: WirelessBatterySource::UPower,
        percent: pct,
        charging_state: WirelessChargingState::Discharging,
        level: None,
        needs_udev_permission: pct.is_none(),
        dev_path: None,
        vid_pid: None,
        mac_address: None,
    }
}

fn mk_wg(interface: &str, operstate: &str) -> WireGuardInterfaceInfo {
    WireGuardInterfaceInfo { interface: interface.into(), operstate: operstate.into(), ..Default::default() }
}

fn mk_nm(name: &str, is_active: bool, is_vpn_or_tunnel: bool) -> NmSavedConnection {
    NmSavedConnection { name: name.into(), is_active, is_vpn_or_tunnel, ..Default::default() }
}

fn mk_timer(unit: &str, state: &str) -> SystemdTimerInfo {
    SystemdTimerInfo {
        unit: unit.into(),
        activates: "svc.service".into(),
        scope: TimerScope::System,
        next_unix_usec: None,
        left_usec: None,
        last_unix_usec: None,
        passed_usec: None,
        next_text: None,
        left_text: None,
        last_text: None,
        passed_text: None,
        active_state: state.into(),
        sub_state: "waiting".into(),
        enabled_state: "enabled".into(),
        description: String::new(),
        is_protected: false,
    }
}

fn mk_echo(mod_ok: bool, aec_ok: bool, conf: bool, active: bool, ee_run: bool) -> EchoCancelStatus {
    EchoCancelStatus {
        conf_installed: conf,
        conf_path: PathBuf::from("52-niridesk-echo-cancel.conf"),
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

#[test]
fn wireless_chip_view_handles_single_multiple_and_empty_devices() {
    assert!(build_wireless_chip_view(&[], UiLocale::ZhCn).is_none());

    let single = build_wireless_chip_view(
        &[mk_wireless("Razer Viper", WirelessDeviceKind::Mouse, Some(64))],
        UiLocale::ZhCn,
    )
    .unwrap();
    assert_eq!(single.raw_device_name.as_deref(), Some("Razer Viper"));
    assert_eq!((single.pct, single.badge_kind), (64, BadgeKind::Ok));

    let multi = build_wireless_chip_view(
        &[
            mk_wireless("Mouse", WirelessDeviceKind::Mouse, Some(80)),
            mk_wireless("Headset", WirelessDeviceKind::Headset, Some(9)),
            mk_wireless("Locked", WirelessDeviceKind::Mouse, None),
        ],
        UiLocale::ZhCn,
    )
    .unwrap();
    assert_eq!((multi.pct, multi.badge_kind), (9, BadgeKind::Err));
    assert_eq!(validate_single_language_copy(UiLocale::ZhCn, multi.localized_label.as_deref().unwrap()), Ok(()));

    let multi_en = build_wireless_chip_view(
        &[
            mk_wireless("Mouse", WirelessDeviceKind::Mouse, Some(80)),
            mk_wireless("Keyboard", WirelessDeviceKind::Keyboard, Some(22)),
        ],
        UiLocale::EnUs,
    )
    .unwrap();
    assert_eq!((multi_en.pct, multi_en.badge_kind), (22, BadgeKind::Warn));
    assert_eq!(validate_single_language_copy(UiLocale::EnUs, multi_en.localized_label.as_deref().unwrap()), Ok(()));
}

#[test]
fn wireless_chip_view_covers_boundaries_ties_bidi_names_and_all_kinds() {
    assert!(build_wireless_chip_view(&[mk_wireless("A", WirelessDeviceKind::Mouse, None), mk_wireless("B", WirelessDeviceKind::Headset, None)], UiLocale::EnUs).is_none());

    // One readable device mixed with unreadable devices still uses single-device view.
    let one_readable = build_wireless_chip_view(
        &[mk_wireless("Unreadable", WirelessDeviceKind::Mouse, None), mk_wireless("  Solo Key  ", WirelessDeviceKind::Keyboard, Some(42))],
        UiLocale::EnUs,
    )
    .unwrap();
    assert_eq!(one_readable.raw_device_name.as_deref(), Some("Solo Key"));
    assert_eq!(one_readable.localized_label, None);
    assert_eq!(one_readable.icon_name, WirelessDeviceKind::Keyboard.icon_name());

    let tie = build_wireless_chip_view(
        &[mk_wireless("First", WirelessDeviceKind::Mouse, Some(20)), mk_wireless("Second", WirelessDeviceKind::Headset, Some(20))],
        UiLocale::ZhCn,
    )
    .unwrap();
    assert_eq!((tie.pct, tie.badge_kind), (20, BadgeKind::Warn));

    // Percentages > 100 are clamped to 100%.
    for (pct, clamped, expected) in [
        (0, 0, BadgeKind::Err), (10, 10, BadgeKind::Err), (11, 11, BadgeKind::Warn), (25, 25, BadgeKind::Warn),
        (26, 26, BadgeKind::Ok), (100, 100, BadgeKind::Ok), (101, 100, BadgeKind::Ok), (u8::MAX, 100, BadgeKind::Ok),
    ] {
        let view = build_wireless_chip_view(&[mk_wireless("Dev", WirelessDeviceKind::Other, Some(pct))], UiLocale::EnUs).unwrap();
        assert_eq!((view.pct, view.badge_kind), (clamped, expected), "pct={pct}");
    }

    for loc in UiLocale::ALL {
        for kind in ALL_DEVICE_KINDS {
            let view = build_wireless_chip_view(&[mk_wireless("\u{00A0}\u{3000}\t\r\n", kind, Some(55))], loc).unwrap();
            assert_eq!((view.icon_name, view.raw_device_name), (kind.icon_name(), None));
            let label = view.localized_label.as_deref().unwrap();
            assert!(!label.is_empty());
            assert_eq!(validate_single_language_copy(loc, label), Ok(()));
        }
    }

    // Names made solely of Bidi/control chars fall back to the localized kind label.
    let bidi_only = "\u{202E}\u{200B}\x07";
    let bidi_view = build_wireless_chip_view(&[mk_wireless(bidi_only, WirelessDeviceKind::Mouse, Some(50))], UiLocale::EnUs).unwrap();
    assert_eq!(bidi_view.raw_device_name, None);
    assert!(bidi_view.localized_label.as_deref().is_some_and(|s| !s.is_empty()));
    assert_eq!(sanitize_tile_display_text(bidi_only, 64), "");

    let many: Vec<_> = (0..50)
        .map(|i| mk_wireless(&format!("D{i}"), WirelessDeviceKind::Mouse, Some(100 - ((i * 2) % 90) as u8)))
        .collect();
    for loc in UiLocale::ALL {
        let view = build_wireless_chip_view(&many, loc).unwrap();
        assert_eq!((view.pct, view.badge_kind), (12, BadgeKind::Warn));
        let label = view.localized_label.as_deref().unwrap();
        assert!(label.contains("50"));
        assert_eq!(validate_single_language_copy(loc, label), Ok(()));
    }
}

#[test]
fn tile_sanitizer_covers_all_17_bidi_65_controls_and_18_unicode_ws() {
    for ch in ALL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch), "missing U+{:04X}", u32::from(ch));
        assert_eq!(sanitize_tile_display_text(&ch.to_string(), 32), "");
        assert_eq!(sanitize_tile_display_text(&format!("a{ch}b"), 32), "ab");
        assert_eq!(sanitize_tile_display_text(&format!("a {ch} b"), 32), "a b");
    }
    for non_bidi in ['\u{061B}', '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{2061}', '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FFFD}'] {
        assert!(!is_bidi_or_invisible_format(non_bidi));
    }

    // NOTE: `sanitize_tile_display_text` (via `niridesk_sys::text_sanitize::sanitize_single_line`)
    // collapses VT/FF/NEL (`\x0B`, `\x0C`, `\u{0085}`) to `' '`, whereas sibling
    // `controls_card::display_sanitize::sanitize_display_text` intentionally drops them.
    let mut ctrl_count = 0_usize;
    for ch in c0_c1_controls() {
        ctrl_count += 1;
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') { "a b" } else { "ab" };
        assert_eq!(sanitize_tile_display_text(&format!("a{ch}b"), 32), expected, "control U+{:04X}", u32::from(ch));
    }
    assert_eq!(ctrl_count, 65);

    for ws in NON_CONTROL_UNICODE_WS {
        assert!(ws.is_whitespace() && !ws.is_control(), "U+{:04X}", u32::from(ws));
        assert_eq!(sanitize_tile_display_text(&ws.to_string(), 32), "");
        assert_eq!(sanitize_tile_display_text(&format!("{ws}x{ws}{ws}y{ws}"), 32), "x y", "ws U+{:04X}", u32::from(ws));
    }
}

#[test]
fn tile_sanitizer_handles_truncation_saturation_and_idempotence() {
    assert_eq!(sanitize_tile_display_text("abc", 0), "");
    assert_eq!(sanitize_tile_display_text("a", 1), "a");
    assert_eq!(sanitize_tile_display_text("ab", 1), "…");
    assert_eq!(sanitize_tile_display_text("🦀a", 1), "…");
    assert_eq!(sanitize_tile_display_text("a\u{200B}b", 1), "…");
    assert_eq!(sanitize_tile_display_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_tile_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_tile_display_text("abcd\u{200B} ef\u{FEFF}gh", 6), "abcd…");
    assert_eq!(sanitize_tile_display_text("hello", usize::MAX), "hello");

    let corpus = [
        "", "   ", "\u{202E}\u{FEFF}\0\x07\u{0085}\u{3000}",
        "Home\u{202E}WiFi\r\n\t5G\u{00A0}Pro", "你好 世界 😀😁😂😃", "alpha beta gamma delta",
    ];
    for sample in corpus {
        for cap in [0, 1, 2, 5, 6, 16, 64] {
            let once = sanitize_tile_display_text(sample, cap);
            assert_eq!(sanitize_tile_display_text(&once, cap), once, "non-idempotent {sample:?} cap={cap}");
            assert!(once.chars().count() <= cap);
        }
    }
}

#[test]
fn cockpit_signal_classifiers_cover_states_and_pass_single_language_audit() {
    for loc in UiLocale::ALL {
        for sig in CockpitSignal::ALL {
            validate_single_language_copy(loc, sig.title(loc)).unwrap();
            validate_single_language_copy(loc, sig.hint(loc)).unwrap();
            assert_ne!(sig.target().0, StudioTab::Home);
        }
        for view in [
            classify_vpn_signal(&[], &[], loc),
            classify_vpn_signal(&[mk_wg("wg0", "down")], &[], loc),
            classify_vpn_signal(&[mk_wg("wg0", "up")], &[], loc),
            classify_vpn_signal(&[mk_wg("wg0", "up"), mk_wg("wg1", "up")], &[], loc),
        ] {
            validate_single_language_copy(loc, &view.badge_text).unwrap();
            if !view.detail_is_raw { validate_single_language_copy(loc, &view.detail_text).unwrap(); }
        }
        for cfg in [
            SystemProxyConfig::default(),
            SystemProxyConfig { enabled: true, http_proxy: "http://127.0.0.1:7890".into(), all_proxy: "socks5h://127.0.0.1:1080".into(), ..Default::default() },
            SystemProxyConfig { enabled: true, all_proxy: "socks5://127.0.0.1:1080".into(), ..Default::default() },
        ] {
            let view = classify_proxy_signal(&cfg, loc);
            validate_single_language_copy(loc, &view.badge_text).unwrap();
            validate_single_language_copy(loc, &view.detail_text).unwrap();
        }
        for st in [
            mk_echo(false, false, false, false, false), mk_echo(true, true, false, false, false),
            mk_echo(true, true, true, false, false), mk_echo(true, true, true, true, false),
            mk_echo(true, true, false, false, true),
        ] {
            let view = classify_echo_cancel_signal(&st, loc);
            validate_single_language_copy(loc, &view.badge_text).unwrap();
            validate_single_language_copy(loc, &view.detail_text).unwrap();
        }
        for (sys, user) in [
            (vec![], vec![]),
            (vec![mk_timer("fstrim.timer", "inactive")], vec![]),
            (vec![mk_timer("fstrim.timer", "active")], vec![mk_timer("backup.timer", "active")]),
            (vec![mk_timer("broken.timer", "failed")], vec![]),
        ] {
            let view = classify_timers_signal(&sys, &user, loc);
            validate_single_language_copy(loc, &view.badge_text).unwrap();
            validate_single_language_copy(loc, &view.detail_text).unwrap();
        }
    }
}

#[test]
fn vpn_classifier_edge_cases_operstate_and_malformed_names() {
    for state in ["up", "UP", "Up", "uP"] {
        let view = classify_vpn_signal(&[mk_wg(" wg9 ", state)], &[], UiLocale::EnUs);
        assert_eq!((view.badge_kind, view.detail_text.as_str(), view.detail_is_raw), (BadgeKind::Ok, "wg9", true));
    }
    for inactive in [" up ", "up\0", "\u{202E}up", "down", "unknown", ""] {
        let view = classify_vpn_signal(&[mk_wg("wg9", inactive)], &[], UiLocale::EnUs);
        assert_eq!((view.badge_kind, view.badge_text.as_str()), (BadgeKind::Neutral, "1 Saved"), "operstate={inactive:?}");
    }

    // Active non-VPN NM connection must be ignored.
    let wifi_only = classify_vpn_signal(&[], &[mk_nm("HomeWiFi", true, false)], UiLocale::EnUs);
    assert_eq!((wifi_only.badge_kind, wifi_only.badge_text.as_str()), (BadgeKind::Neutral, "Inactive"));

    // NOTE: `active_count = wg_active.len().max(nm_vpn_active.len())` avoids double-counting a
    // WireGuard interface also tracked by NM, but reports "1 Active" even for 1 WG + 1 unrelated
    // NM VPN.
    let one_each = classify_vpn_signal(&[mk_wg("wg0", "up")], &[mk_nm("CorpVPN", true, true)], UiLocale::EnUs);
    assert_eq!((one_each.badge_text.as_str(), one_each.detail_text.as_str()), ("1 Active", "wg0"));

    // Blank active WG falls through to active NM VPN name.
    let fallthrough = classify_vpn_signal(&[mk_wg("   ", "up")], &[mk_nm("  TunnelA  ", true, true)], UiLocale::EnUs);
    assert_eq!((fallthrough.detail_text.as_str(), fallthrough.detail_is_raw), ("TunnelA", true));

    let two_nm = classify_vpn_signal(&[], &[mk_nm("V1", true, true), mk_nm("V2", true, true)], UiLocale::ZhCn);
    assert_eq!((two_nm.badge_text.as_str(), two_nm.detail_is_raw), ("2 在线", false));
    assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &two_nm.detail_text), Ok(()));

    // Bidi/control-only WG interface falls back to localized tunnel text instead of raw garbage.
    let bidi_wg = classify_vpn_signal(&[mk_wg("\u{202E}\x07", "up")], &[], UiLocale::EnUs);
    assert!(!bidi_wg.detail_is_raw);
    assert_eq!(bidi_wg.detail_text, "Encrypted tunnel up");
    let bidi_wg_fallthrough = classify_vpn_signal(&[mk_wg("\u{202E}\x07", "up")], &[mk_nm("\u{202E}Office\x07VPN", true, true)], UiLocale::EnUs);
    assert!(bidi_wg_fallthrough.detail_is_raw);
    assert_eq!(bidi_wg_fallthrough.detail_text, "OfficeVPN");
}

#[test]
fn proxy_classifier_edge_cases_bidi_and_secret_hygiene() {
    let disabled_secret = SystemProxyConfig {
        enabled: false,
        http_proxy: "http://alice:hunter2@proxy.internal:8080".into(),
        https_proxy: "https://bob:s3cr3t@proxy.internal:8443".into(),
        all_proxy: "socks5h://carol:tok@proxy.internal:1080".into(),
        no_proxy: "localhost".into(),
    };
    for loc in UiLocale::ALL {
        let view = classify_proxy_signal(&disabled_secret, loc);
        assert_eq!((view.badge_kind, view.detail_is_raw), (BadgeKind::Neutral, false));
        assert!(!view.detail_text.contains("hunter2") && !view.detail_text.contains("proxy.internal"));
        validate_single_language_copy(loc, &view.badge_text).unwrap();
        validate_single_language_copy(loc, &view.detail_text).unwrap();
    }

    // `socks4://` is distinguished from SOCKS5 and arbitrary `"socksfoo"` maps to generic All Traffic.
    let socks4 = classify_proxy_signal(&SystemProxyConfig { enabled: true, all_proxy: "\u{00A0}socks4://127.0.0.1:1080\u{3000}".into(), ..Default::default() }, UiLocale::EnUs);
    assert_eq!(socks4.detail_text, "SOCKS4 Proxy");
    let socksfoo = classify_proxy_signal(&SystemProxyConfig { enabled: true, all_proxy: "socksfoo://127.0.0.1:1080".into(), ..Default::default() }, UiLocale::EnUs);
    assert_eq!(socksfoo.detail_text, "All Traffic");

    // Bidi/control characters are stripped before emptiness and scheme checks.
    let bidi_socks = classify_proxy_signal(&SystemProxyConfig { enabled: true, all_proxy: "\u{202E}socks5://127.0.0.1:1080".into(), ..Default::default() }, UiLocale::EnUs);
    assert_eq!(bidi_socks.detail_text, "SOCKS5 Proxy");
    let bidi_http = classify_proxy_signal(&SystemProxyConfig { enabled: true, http_proxy: "\u{202E}\x07".into(), ..Default::default() }, UiLocale::EnUs);
    assert_eq!(bidi_http.detail_text, "Enabled");

    let ws_only = classify_proxy_signal(
        &SystemProxyConfig { enabled: true, http_proxy: " \t\u{00A0}".into(), https_proxy: "\r\n".into(), all_proxy: "\u{3000}".into(), no_proxy: String::new() },
        UiLocale::EnUs,
    );
    assert_eq!(ws_only.detail_text, "Enabled");
}

#[test]
fn echo_cancel_classifier_exhaustive_32_state_matrix() {
    for bits in 0_u8..32 {
        let (mod_ok, aec_ok, conf, active, ee_run) = ((bits & 1) != 0, (bits & 2) != 0, (bits & 4) != 0, (bits & 8) != 0, (bits & 16) != 0);
        let st = mk_echo(mod_ok, aec_ok, conf, active, ee_run);
        let expected_kind = if !(mod_ok && aec_ok) { BadgeKind::Warn } else if conf && active { BadgeKind::Ok } else if conf { BadgeKind::Accent } else if ee_run { BadgeKind::Ok } else { BadgeKind::Neutral };
        for loc in UiLocale::ALL {
            let view = classify_echo_cancel_signal(&st, loc);
            assert_eq!(view.badge_kind, expected_kind, "bits={bits:05b} loc={loc:?}");
            assert!(!view.detail_is_raw);
            validate_single_language_copy(loc, &view.badge_text).unwrap();
            validate_single_language_copy(loc, &view.detail_text).unwrap();
        }
    }
}

#[test]
fn timers_classifier_covers_case_sensitivity_and_zero_active_failed() {
    // `active_state` matches case-insensitively (without trimming padded whitespace).
    let uppercase = classify_timers_signal(&[mk_timer("a.timer", "ACTIVE"), mk_timer("b.timer", "FAILED"), mk_timer("c.timer", " active ")], &[], UiLocale::EnUs);
    assert_eq!((uppercase.badge_kind, uppercase.badge_text.as_str(), uppercase.detail_text.as_str()), (BadgeKind::Err, "1 Failed", "1 active timers"));

    let failed_zero = classify_timers_signal(&[mk_timer("broken.timer", "failed")], &[], UiLocale::EnUs);
    assert_eq!((failed_zero.badge_kind, failed_zero.badge_text.as_str(), failed_zero.detail_text.as_str()), (BadgeKind::Err, "1 Failed", "1 sys · 0 user failed"));

    let failed_zero_zh = classify_timers_signal(&[], &[mk_timer("broken.timer", "FAILED")], UiLocale::ZhCn);
    assert_eq!((failed_zero_zh.badge_kind, failed_zero_zh.badge_text.as_str(), failed_zero_zh.detail_text.as_str()), (BadgeKind::Err, "1 异常", "0 系统 · 1 用户异常"));
    validate_single_language_copy(UiLocale::ZhCn, &failed_zero_zh.detail_text).unwrap();
}

#[test]
fn quick_tiles_and_launchpad_copy_are_strict_single_language_and_unique() {
    let (mut tile_icons, mut sig_targets, mut lp_targets) = (HashSet::new(), HashSet::new(), HashSet::new());
    for tile in QuickTile::ALL {
        assert!(tile_icons.insert(tile.icon_name()), "duplicate tile icon");
        assert_eq!(tile.navigates(), matches!(tile, QuickTile::Wifi | QuickTile::Bluetooth | QuickTile::HealthBackup));
    }
    for sig in CockpitSignal::ALL {
        assert!(sig_targets.insert(sig.target()), "duplicate cockpit target");
        assert_ne!(sig.target().0, StudioTab::Home);
        assert!(!sig.icon_name().0.is_empty() && !sig.icon_name().1.is_empty());
    }
    for spec in LAUNCHPAD {
        assert!(lp_targets.insert((spec.tab, spec.card_id)), "duplicate launchpad target");
        assert_ne!(spec.tab, StudioTab::Home);
        assert!(!spec.icon_name.is_empty());
    }

    for loc in UiLocale::ALL {
        for tile in QuickTile::ALL {
            validate_single_language_copy(loc, tile.title(loc)).unwrap();
            validate_single_language_copy(loc, tile.hint(loc)).unwrap();
        }
        for spec in LAUNCHPAD {
            let (t, d) = match loc { UiLocale::ZhCn => (spec.title_zh, spec.desc_zh), UiLocale::EnUs => (spec.title_en, spec.desc_en) };
            validate_single_language_copy(loc, t).unwrap();
            validate_single_language_copy(loc, d).unwrap();
        }
        for txt in [tr(loc, "底层引擎实时状态 · 点击直达对应工作台", "LIVE SUBSYSTEM TELEMETRY · CLICK TO OPEN"), tr(loc, "正在读取状态…", "Reading state..."), tr(loc, "检测中", "Probing")] {
            validate_single_language_copy(loc, txt).unwrap();
        }
        for target in [
            (StudioTab::ConfigsAudit, "system-audit"), (StudioTab::ConfigsAudit, "pacnew-resolver"),
            (StudioTab::ConfigsAudit, "kernel-tunables"), (StudioTab::StorageServices, "storage-zram-maint"),
            (StudioTab::PackagesSecurity, "pkg-security"), (StudioTab::ConfigsAudit, "nonexistent-fallback"),
        ] {
            let tip = format_health_tile_tooltip(target, loc);
            assert!(!tip.is_empty());
            validate_single_language_copy(loc, &tip).unwrap_or_else(|e| panic!("health tile tooltip {tip:?} ({loc}) -> {e}"));
        }
    }
}
