//! Unit tests for Domain 5 (`network_remote`) sub-tab metadata, weak hook lifecycle,
//! initial hero-badge state mapping, VPN deduplication, and single-language copy auditing.
//!
//! - **What this file owns**: Pure, display-free unit tests executed under `cargo test --lib`.
//! - **Does NOT own**: Production UI builders or GTK display-dependent widget tests.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use niridesk_design::{UiLocale as DesignLocale, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{DnsPreset, RemoteServiceKind, WifiSecurity};

use super::sync_hooks::initial_network_badge;
use super::{
    NetSyncHooks, remote_services, subtab_labels, vpn_proxy_hosts, wifi_interfaces,
};
use crate::domains::BadgeKind;

#[test]
fn wifi_security_badge_formats_all_variants_in_both_locales() {
    assert_eq!(
        wifi_interfaces::security_badge_str(WifiSecurity::Open, UiLocale::ZhCn),
        "开放网络"
    );
    assert_eq!(
        wifi_interfaces::security_badge_str(WifiSecurity::Open, UiLocale::EnUs),
        "Open"
    );
    assert_eq!(
        wifi_interfaces::security_badge_str(WifiSecurity::Wep, UiLocale::ZhCn),
        "基础加密"
    );
    assert_eq!(
        wifi_interfaces::security_badge_str(WifiSecurity::Wep, UiLocale::EnUs),
        "WEP"
    );
    assert_eq!(
        wifi_interfaces::security_badge_str(WifiSecurity::Wpa2, UiLocale::ZhCn),
        "个人加密"
    );
    assert_eq!(
        wifi_interfaces::security_badge_str(WifiSecurity::Wpa2, UiLocale::EnUs),
        "WPA2"
    );
    assert_eq!(
        wifi_interfaces::security_badge_str(WifiSecurity::Wpa3, UiLocale::ZhCn),
        "增强加密"
    );
    assert_eq!(
        wifi_interfaces::security_badge_str(WifiSecurity::Wpa3, UiLocale::EnUs),
        "WPA3-SAE"
    );
    assert_eq!(
        wifi_interfaces::security_badge_str(WifiSecurity::Enterprise, UiLocale::ZhCn),
        "企业认证"
    );
    assert_eq!(
        wifi_interfaces::security_badge_str(WifiSecurity::Enterprise, UiLocale::EnUs),
        "802.1X"
    );
}

#[test]
fn domain5_subtabs_dns_vpn_proxy_hosts_and_remote_copy_pass_audit() {
    for (ipc_loc, des_loc) in [
        (UiLocale::ZhCn, DesignLocale::ZhCn),
        (UiLocale::EnUs, DesignLocale::EnUs),
    ] {
        for (_, label, _) in subtab_labels(ipc_loc) {
            assert_eq!(
                validate_single_language_copy(des_loc, label),
                Ok(()),
                "subtab label failed ({ipc_loc}): {label:?}"
            );
        }
        for preset in DnsPreset::ALL {
            assert_eq!(
                validate_single_language_copy(
                    des_loc,
                    wifi_interfaces::dns_preset_button_label(preset, ipc_loc)
                ),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(
                    des_loc,
                    wifi_interfaces::dns_preset_tooltip(preset, ipc_loc)
                ),
                Ok(())
            );
        }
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
            assert_eq!(
                validate_single_language_copy(
                    des_loc,
                    wifi_interfaces::interface_kind_label(kind, ipc_loc)
                ),
                Ok(())
            );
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
            assert_eq!(
                validate_single_language_copy(
                    des_loc,
                    wifi_interfaces::connection_type_label(ctype, ipc_loc)
                ),
                Ok(())
            );
        }
        for svc in RemoteServiceKind::ALL {
            for enable in [true, false] {
                assert_eq!(
                    validate_single_language_copy(
                        des_loc,
                        remote_services::remote_service_tooltip(svc, enable, ipc_loc)
                    ),
                    Ok(())
                );
                let (h, b, a) =
                    remote_services::remote_service_confirm_copy(svc, enable, ipc_loc);
                for s in [h, b, a] {
                    assert_eq!(validate_single_language_copy(des_loc, s), Ok(()));
                }
            }
        }
        let prof_b = wifi_interfaces::format_profiles_count_badge(4, ipc_loc);
        let vpn_b = vpn_proxy_hosts::format_vpn_active_badge(2, ipc_loc);
        let (hc, hs) = vpn_proxy_hosts::format_hosts_count_badges(3, 5, ipc_loc);

        for extra in [
            prof_b.as_str(),
            vpn_b.as_str(),
            hc.as_str(),
            hs.as_str(),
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
        if ipc_loc == UiLocale::EnUs {
            assert!(!p4.contains('：') && !pdns.contains('：') && !p6.contains('：'));
        }
    }
}

#[test]
fn vpn_active_count_uses_deduplicated_union_across_kernel_wg_and_nm_profiles() {
    let wg = vec![niridesk_sys::WireGuardInterfaceInfo {
        interface: "wg0".into(),
        operstate: "up".into(),
        listen_port: Some(51820),
        public_key: None,
        peers: Vec::new(),
        telemetry_limited: true,
    }];
    let nm = vec![
        niridesk_sys::NmSavedConnection {
            uuid: "1111".into(),
            name: "Office OpenVPN".into(),
            conn_type: "vpn".into(),
            device: Some("tun0".into()),
            state: Some("activated".into()),
            autoconnect: false,
            is_active: true,
            is_vpn_or_tunnel: true,
        },
        niridesk_sys::NmSavedConnection {
            uuid: "2222".into(),
            name: "wg0-nm".into(),
            conn_type: "wireguard".into(),
            device: Some("wg0".into()),
            state: Some("activated".into()),
            autoconnect: true,
            is_active: true,
            is_vpn_or_tunnel: true,
        },
    ];
    // wg0 (kernel + NM) counts once, plus tun0 (OpenVPN) -> 2 active tunnels.
    assert_eq!(vpn_proxy_hosts::count_active_vpn_tunnels(&wg, &nm), 2);
}

#[test]
fn subtab_labels_have_unique_expected_slugs_and_symbolic_icons() {
    let expected = ["network", "vpn-proxy-hosts", "bluetooth", "remote"];
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let specs = subtab_labels(loc);
        let mut seen = HashSet::new();
        let slugs: Vec<&str> = specs.iter().map(|(s, _, _)| *s).collect();
        assert_eq!(slugs, expected);
        for (slug, label, icon) in specs {
            assert!(seen.insert(slug), "duplicate subtab slug: {slug}");
            assert!(!label.trim().is_empty(), "empty label for {slug}");
            assert!(
                icon.ends_with("-symbolic"),
                "subtab icon must be symbolic for {slug}: {icon}"
            );
        }
    }
}

#[test]
fn initial_network_badge_maps_all_states_and_passes_single_language_audit() {
    for (ipc_loc, des_loc) in [
        (UiLocale::ZhCn, DesignLocale::ZhCn),
        (UiLocale::EnUs, DesignLocale::EnUs),
    ] {
        let (ok_kind, ok_txt) = initial_network_badge(Some(true), ipc_loc);
        assert_eq!(ok_kind, Some(BadgeKind::Ok));
        assert_eq!(validate_single_language_copy(des_loc, ok_txt), Ok(()));

        let (disc_kind, disc_txt) = initial_network_badge(Some(false), ipc_loc);
        assert_eq!(disc_kind, None);
        assert_eq!(validate_single_language_copy(des_loc, disc_txt), Ok(()));

        let (warn_kind, warn_txt) = initial_network_badge(None, ipc_loc);
        assert_eq!(warn_kind, Some(BadgeKind::Warn));
        assert_eq!(validate_single_language_copy(des_loc, warn_txt), Ok(()));
    }
}

#[test]
fn net_sync_hooks_triggers_live_skips_dropped_and_clears_idempotently() {
    let hooks = NetSyncHooks::default();
    assert!(hooks.hero_badge().is_none());

    let iface_calls = Rc::new(Cell::new(0usize));
    let prof_calls = Rc::new(Cell::new(0usize));
    let vpn_calls = Rc::new(Cell::new(0usize));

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

    hooks.trigger_interfaces();
    hooks.trigger_vpn();
    assert_eq!(iface_calls.get(), 1);
    assert_eq!(prof_calls.get(), 1);
    assert_eq!(vpn_calls.get(), 1);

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
