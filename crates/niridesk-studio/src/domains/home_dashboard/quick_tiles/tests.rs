//! Unit tests for Home Quick Controls descriptors, wireless battery chip views, Wave 1–2
//! cockpit signal classifiers, launchpad shortcuts, and single-language copy purity.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    EasyEffectsStatus, EchoCancelOptions, EchoCancelStatus, SystemProxyConfig, SystemdTimerInfo,
    TimerScope, WireGuardInterfaceInfo, WirelessBatteryDevice, WirelessBatterySource,
    WirelessChargingState, WirelessDeviceKind,
};

use super::tile_widgets::format_health_tile_tooltip;
use super::*;
use crate::domains::BadgeKind;

#[test]
fn wireless_chip_view_handles_single_multiple_and_empty_devices() {
    assert!(build_wireless_chip_view(&[], UiLocale::ZhCn).is_none());

    let mk = |name: &str, kind: WirelessDeviceKind, pct: Option<u8>| WirelessBatteryDevice {
        id: name.into(),
        name: name.into(),
        kind,
        source: WirelessBatterySource::UPower,
        percent: pct,
        charging_state: WirelessChargingState::Discharging,
        needs_udev_permission: pct.is_none(),
        dev_path: None,
        vid_pid: None,
        mac_address: None,
    };

    let single = build_wireless_chip_view(
        &[mk("Razer Viper", WirelessDeviceKind::Mouse, Some(64))],
        UiLocale::ZhCn,
    )
    .unwrap();
    assert_eq!(single.raw_device_name.as_deref(), Some("Razer Viper"));
    assert_eq!(single.pct, 64);
    assert_eq!(single.badge_kind, BadgeKind::Ok);

    let multi = build_wireless_chip_view(
        &[
            mk("Mouse", WirelessDeviceKind::Mouse, Some(80)),
            mk("Headset", WirelessDeviceKind::Headset, Some(9)),
            mk("Locked", WirelessDeviceKind::Mouse, None),
        ],
        UiLocale::ZhCn,
    )
    .unwrap();
    assert_eq!(multi.pct, 9);
    assert_eq!(multi.badge_kind, BadgeKind::Err);
    let lbl = multi.localized_label.unwrap();
    assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &lbl), Ok(()));

    let multi_en = build_wireless_chip_view(
        &[
            mk("Mouse", WirelessDeviceKind::Mouse, Some(80)),
            mk("Keyboard", WirelessDeviceKind::Keyboard, Some(22)),
        ],
        UiLocale::EnUs,
    )
    .unwrap();
    assert_eq!(multi_en.pct, 22);
    assert_eq!(multi_en.badge_kind, BadgeKind::Warn);
    assert_eq!(
        validate_single_language_copy(
            UiLocale::EnUs,
            multi_en.localized_label.as_deref().unwrap()
        ),
        Ok(())
    );
}

#[test]
fn cockpit_signal_classifiers_cover_states_and_pass_single_language_audit() {
    let mk_timer = |unit: &str, state: &str| SystemdTimerInfo {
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
    };
    let mk_echo = |mod_ok: bool, conf: bool, active: bool, ee_run: bool| EchoCancelStatus {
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
    };

    for loc in UiLocale::ALL {
        for sig in CockpitSignal::ALL {
            validate_single_language_copy(loc, sig.title(loc)).unwrap();
            validate_single_language_copy(loc, sig.hint(loc)).unwrap();
            assert_ne!(sig.target().0, StudioTab::Home);
        }

        // VPN states
        for view in [
            classify_vpn_signal(&[], &[], loc),
            classify_vpn_signal(
                &[WireGuardInterfaceInfo {
                    interface: "wg0".into(),
                    operstate: "down".into(),
                    ..Default::default()
                }],
                &[],
                loc,
            ),
            classify_vpn_signal(
                &[WireGuardInterfaceInfo {
                    interface: "wg0".into(),
                    operstate: "up".into(),
                    ..Default::default()
                }],
                &[],
                loc,
            ),
            classify_vpn_signal(
                &[
                    WireGuardInterfaceInfo {
                        interface: "wg0".into(),
                        operstate: "up".into(),
                        ..Default::default()
                    },
                    WireGuardInterfaceInfo {
                        interface: "wg1".into(),
                        operstate: "up".into(),
                        ..Default::default()
                    },
                ],
                &[],
                loc,
            ),
        ] {
            validate_single_language_copy(loc, &view.badge_text).unwrap();
            if !view.detail_is_raw {
                validate_single_language_copy(loc, &view.detail_text).unwrap();
            }
        }

        // Proxy states
        for cfg in [
            SystemProxyConfig::default(),
            SystemProxyConfig {
                enabled: true,
                http_proxy: "http://127.0.0.1:7890".into(),
                https_proxy: String::new(),
                all_proxy: "socks5h://127.0.0.1:1080".into(),
                no_proxy: String::new(),
            },
            SystemProxyConfig {
                enabled: true,
                http_proxy: String::new(),
                https_proxy: String::new(),
                all_proxy: "socks5://127.0.0.1:1080".into(),
                no_proxy: String::new(),
            },
        ] {
            let view = classify_proxy_signal(&cfg, loc);
            validate_single_language_copy(loc, &view.badge_text).unwrap();
            validate_single_language_copy(loc, &view.detail_text).unwrap();
        }

        // Echo-cancel states
        for st in [
            mk_echo(false, false, false, false),
            mk_echo(true, false, false, false),
            mk_echo(true, true, false, false),
            mk_echo(true, true, true, false),
            mk_echo(true, false, false, true),
        ] {
            let view = classify_echo_cancel_signal(&st, loc);
            validate_single_language_copy(loc, &view.badge_text).unwrap();
            validate_single_language_copy(loc, &view.detail_text).unwrap();
        }

        // Timers states
        for (sys, user) in [
            (vec![], vec![]),
            (vec![mk_timer("fstrim.timer", "inactive")], vec![]),
            (
                vec![mk_timer("fstrim.timer", "active")],
                vec![mk_timer("backup.timer", "active")],
            ),
            (vec![mk_timer("broken.timer", "failed")], vec![]),
        ] {
            let view = classify_timers_signal(&sys, &user, loc);
            validate_single_language_copy(loc, &view.badge_text).unwrap();
            validate_single_language_copy(loc, &view.detail_text).unwrap();
        }
    }
}

#[test]
fn quick_tiles_and_launchpad_copy_are_strict_single_language() {
    for loc in UiLocale::ALL {
        for tile in QuickTile::ALL {
            validate_single_language_copy(loc, tile.title(loc)).unwrap();
            validate_single_language_copy(loc, tile.hint(loc)).unwrap();
        }
        for spec in LAUNCHPAD {
            assert_ne!(spec.tab, StudioTab::Home);
            let (t, d) = match loc {
                UiLocale::ZhCn => (spec.title_zh, spec.desc_zh),
                UiLocale::EnUs => (spec.title_en, spec.desc_en),
            };
            validate_single_language_copy(loc, t).unwrap();
            validate_single_language_copy(loc, d).unwrap();
        }
        for txt in [
            tr(
                loc,
                "底层引擎实时状态 · 点击直达对应工作台",
                "LIVE SUBSYSTEM TELEMETRY · CLICK TO OPEN",
            ),
            tr(loc, "正在读取状态…", "Reading state..."),
            tr(loc, "检测中", "Probing"),
        ] {
            validate_single_language_copy(loc, txt).unwrap();
        }
        for target in [
            (StudioTab::ConfigsAudit, "system-audit"),
            (StudioTab::ConfigsAudit, "pacnew-resolver"),
            (StudioTab::ConfigsAudit, "kernel-tunables"),
            (StudioTab::StorageServices, "storage-zram-maint"),
            (StudioTab::PackagesSecurity, "pkg-security"),
        ] {
            let tip = format_health_tile_tooltip(target, loc);
            validate_single_language_copy(loc, &tip)
                .unwrap_or_else(|e| panic!("health tile tooltip {tip:?} ({loc}) -> {e}"));
        }
    }
}
