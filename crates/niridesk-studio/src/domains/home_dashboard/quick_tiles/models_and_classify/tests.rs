//! Focused unit tests for `models_and_classify` submodules covering edge cases in wireless chip
//! formatting, VPN/proxy/echo-cancel/timer classification, secret non-leakage, and copy purity.
//!
//! - **Owns**: Module-level regression tests for `wireless_chip`, `descriptors`, `cockpit_types`,
//!   and `cockpit_classify`.
//! - **Does NOT own**: Widget tooltip or integration copy tests (`quick_tiles/tests.rs`).

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    EasyEffectsStatus, EchoCancelOptions, EchoCancelStatus, NmSavedConnection, SystemProxyConfig,
    SystemdTimerInfo, TimerScope, WireGuardInterfaceInfo, WirelessBatteryDevice,
    WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
};

use super::*;
use crate::domains::BadgeKind;

fn mk_wireless(name: &str, kind: WirelessDeviceKind, percent: Option<u8>) -> WirelessBatteryDevice {
    WirelessBatteryDevice {
        id: name.into(),
        name: name.into(),
        kind,
        source: WirelessBatterySource::UPower,
        percent,
        charging_state: WirelessChargingState::Discharging,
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

fn mk_echo(mod_ok: bool, conf: bool, active: bool, ee_run: bool) -> EchoCancelStatus {
    EchoCancelStatus {
        conf_installed: conf,
        conf_path: "/tmp/52.conf".into(),
        module_available: mod_ok,
        webrtc_aec_available: mod_ok,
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
fn wireless_chip_handles_blank_name_fallback_and_trimming() {
    let blank = build_wireless_chip_view(
        &[mk_wireless("   ", WirelessDeviceKind::Headset, Some(50))],
        UiLocale::ZhCn,
    )
    .unwrap();
    assert_eq!(blank.raw_device_name, None);
    assert_eq!(blank.localized_label.as_deref(), Some("无线耳机"));
    assert_eq!(blank.badge_kind, BadgeKind::Ok);

    let blank_en = build_wireless_chip_view(
        &[mk_wireless("", WirelessDeviceKind::Headset, Some(25))],
        UiLocale::EnUs,
    )
    .unwrap();
    assert_eq!(blank_en.localized_label.as_deref(), Some("Wireless Headset"));
    assert_eq!(blank_en.badge_kind, BadgeKind::Warn);

    let trimmed = build_wireless_chip_view(
        &[mk_wireless("  Keychron K2  ", WirelessDeviceKind::Keyboard, Some(10))],
        UiLocale::EnUs,
    )
    .unwrap();
    assert_eq!(trimmed.raw_device_name.as_deref(), Some("Keychron K2"));
    assert_eq!(trimmed.localized_label, None);
    assert_eq!(trimmed.badge_kind, BadgeKind::Err);
}

#[test]
fn vpn_classifier_handles_wg_nm_precedence_and_blank_names() {
    let wg_up = WireGuardInterfaceInfo {
        interface: " wg0 ".into(),
        operstate: "UP".into(),
        ..Default::default()
    };
    let nm_up = NmSavedConnection {
        name: " Office VPN ".into(),
        is_active: true,
        is_vpn_or_tunnel: true,
        ..Default::default()
    };
    let nm_saved = NmSavedConnection {
        name: "Home Tunnel".into(),
        is_active: false,
        is_vpn_or_tunnel: true,
        ..Default::default()
    };
    let nm_wifi = NmSavedConnection {
        name: "WiFi".into(),
        is_active: true,
        is_vpn_or_tunnel: false,
        ..Default::default()
    };

    let both = classify_vpn_signal(&[wg_up], std::slice::from_ref(&nm_up), UiLocale::EnUs);
    assert_eq!(both.badge_kind, BadgeKind::Ok);
    assert_eq!(both.detail_text, "wg0");
    assert!(both.detail_is_raw);

    let nm_only = classify_vpn_signal(&[], &[nm_up, nm_wifi.clone()], UiLocale::EnUs);
    assert_eq!(nm_only.detail_text, "Office VPN");
    assert!(nm_only.detail_is_raw);

    let blank_wg = WireGuardInterfaceInfo {
        interface: "  ".into(),
        operstate: "up".into(),
        ..Default::default()
    };
    let blank_view = classify_vpn_signal(&[blank_wg], &[], UiLocale::EnUs);
    assert!(!blank_view.detail_is_raw);
    assert_eq!(validate_single_language_copy(UiLocale::EnUs, &blank_view.detail_text), Ok(()));

    let saved = classify_vpn_signal(&[], &[nm_saved, nm_wifi], UiLocale::ZhCn);
    assert_eq!(saved.badge_kind, BadgeKind::Neutral);
    assert_eq!(saved.badge_text, "1 已保存");
}

#[test]
fn proxy_classifier_covers_all_combinations_without_leaking_credentials() {
    let secret_http = "http://user:supersecret@127.0.0.1:7890";
    let secret_all = "http://token:xyz@127.0.0.1:1080";
    for loc in UiLocale::ALL {
        let cases = [
            SystemProxyConfig::default(),
            SystemProxyConfig {
                enabled: true,
                http_proxy: secret_http.into(),
                https_proxy: String::new(),
                all_proxy: "socks5h://user:pw@127.0.0.1:1080".into(),
                no_proxy: String::new(),
            },
            SystemProxyConfig {
                enabled: true,
                http_proxy: secret_http.into(),
                https_proxy: String::new(),
                all_proxy: secret_all.into(),
                no_proxy: String::new(),
            },
            SystemProxyConfig {
                enabled: true,
                http_proxy: String::new(),
                https_proxy: secret_http.into(),
                all_proxy: String::new(),
                no_proxy: String::new(),
            },
            SystemProxyConfig {
                enabled: true,
                http_proxy: String::new(),
                https_proxy: String::new(),
                all_proxy: "socks5://127.0.0.1:1080".into(),
                no_proxy: String::new(),
            },
            SystemProxyConfig {
                enabled: true,
                http_proxy: String::new(),
                https_proxy: String::new(),
                all_proxy: secret_all.into(),
                no_proxy: String::new(),
            },
            SystemProxyConfig {
                enabled: true,
                http_proxy: String::new(),
                https_proxy: String::new(),
                all_proxy: String::new(),
                no_proxy: String::new(),
            },
        ];
        for cfg in cases {
            let view = classify_proxy_signal(&cfg, loc);
            assert!(!view.detail_is_raw);
            assert!(!view.detail_text.contains("supersecret"));
            assert!(!view.detail_text.contains("127.0.0.1"));
            assert_eq!(validate_single_language_copy(loc, &view.badge_text), Ok(()));
            assert_eq!(validate_single_language_copy(loc, &view.detail_text), Ok(()));
        }
    }
}

#[test]
fn echo_cancel_and_timer_classifiers_respect_priority_order() {
    assert_eq!(
        classify_echo_cancel_signal(&mk_echo(false, true, true, true), UiLocale::EnUs).badge_kind,
        BadgeKind::Warn
    );
    assert_eq!(
        classify_echo_cancel_signal(&mk_echo(true, true, true, true), UiLocale::EnUs).badge_kind,
        BadgeKind::Ok
    );
    assert_eq!(
        classify_echo_cancel_signal(&mk_echo(true, true, false, true), UiLocale::EnUs).badge_kind,
        BadgeKind::Accent
    );
    assert_eq!(
        classify_echo_cancel_signal(&mk_echo(true, false, false, true), UiLocale::EnUs).badge_text,
        "EasyEffects"
    );
    assert_eq!(
        classify_echo_cancel_signal(&mk_echo(true, false, false, false), UiLocale::EnUs).badge_kind,
        BadgeKind::Neutral
    );

    let failed_view = classify_timers_signal(
        &[
            mk_timer("a.timer", TimerScope::System, "failed"),
            mk_timer("b.timer", TimerScope::System, "active"),
        ],
        &[mk_timer("u.timer", TimerScope::User, "active")],
        UiLocale::EnUs,
    );
    assert_eq!(failed_view.badge_kind, BadgeKind::Err);
    assert_eq!(failed_view.badge_text, "1 Failed");
    assert_eq!(failed_view.detail_text, "2 active timers");

    let active_view = classify_timers_signal(
        &[mk_timer("s.timer", TimerScope::System, "active")],
        &[mk_timer("u.timer", TimerScope::User, "active")],
        UiLocale::ZhCn,
    );
    assert_eq!(active_view.badge_kind, BadgeKind::Ok);
    assert_eq!(active_view.detail_text, "1 系统 · 1 用户");
}

#[test]
fn descriptor_navigation_targets_are_consistent() {
    for tile in QuickTile::ALL {
        assert!(!tile.icon_name().is_empty());
        let expected_nav = matches!(
            tile,
            QuickTile::Wifi | QuickTile::Bluetooth | QuickTile::HealthBackup
        );
        assert_eq!(tile.navigates(), expected_nav);
    }
    for sig in CockpitSignal::ALL {
        let (tab, card_id) = sig.target();
        assert_ne!(tab, StudioTab::Home);
        assert!(!card_id.is_empty());
        assert!(!sig.icon_name().0.is_empty());
        assert!(!sig.icon_name().1.is_empty());
    }
    for spec in LAUNCHPAD {
        assert_ne!(spec.tab, StudioTab::Home);
        assert!(!spec.card_id.is_empty());
        assert!(!spec.icon_name.is_empty());
    }
}
