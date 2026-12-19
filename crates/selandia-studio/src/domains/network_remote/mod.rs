//! Domain 5 — 4-Sub-Tab Network, VPN/Proxy/Hosts, Bluetooth & Remote Access Workspace
//! (`StudioTab::NetworkRemote`):
//!
//! - **What this file owns**:
//!   Assembles Domain 5 as a 4-sub-tab segmented workspace (`build_subtab_workspace`) under a fixed
//!   editorial hero banner, keeping `build_network_remote_domain` signature 100% compatible with
//!   `window.rs` and routing every card through `coord.register_card_in_subtab` for `Ctrl+K` jumps:
//!   1. Sub-tab `"network"` (`网络与连接` / `Network & Connections`, `wifi_interfaces.rs`):
//!      - `"net-wifi"`: Wi-Fi radio switch, SSID scan/connect, active NICs IP/gateway/DNS, and
//!        5-tier DNS presets.
//!      - `"net-profiles"`: Saved NetworkManager profiles (connect/disconnect, autoconnect, delete).
//!   2. Sub-tab `"vpn-proxy-hosts"` (`VPN、代理与 Hosts` / `VPN, Proxy & Hosts`, `vpn_proxy_hosts.rs`):
//!      - `"net-vpn"`: WireGuard kernel interfaces & peers + NetworkManager VPN/tunnel profiles.
//!      - `"net-proxy"`: Isolated `~/.config/environment.d/60-selandia-proxy.conf` manager.
//!      - `"net-hosts"`: Visual `/etc/hosts` custom entries inside `# BEGIN SELANDIA HOSTS` via Polkit.
//!   3. Sub-tab `"bluetooth"` (`蓝牙与设备` / `Bluetooth & Devices`, `bluetooth_devices.rs`):
//!      - `"net-bluetooth"`: BlueZ adapter, discovery, experimental battery toggle & device cards.
//!   4. Sub-tab `"remote"` (`远程与门户` / `Remote & Portals`, `remote_services.rs`):
//!      - `"net-remote"`: `sshd.service` / `tailscaled.service` Polkit toggles & `xdg-desktop-portal`
//!        restart.
//! - **Does NOT own**: Other Studio domains, `domains/mod.rs`, `search_jump.rs`, or `selandia-sys`.
//! - **Fault-isolation & safety boundaries**: Each sub-tab owns its own vertical `ScrolledWindow`;
//!   cross-subtab refresh callbacks (`NetSyncHooks`) store `Weak<dyn Fn()>` closures so sibling
//!   sub-tabs never form strong `Rc` retention cycles and never panic or block if a sibling is
//!   hidden or already destroyed.

pub mod bluetooth_devices;
pub mod remote_services;
pub mod vpn_proxy_hosts;
pub mod wifi_interfaces;

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use libadwaita::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;

use crate::domains::{
    BadgeKind, DomainCoordinator, SubtabSpec, build_domain_hero, build_subtab_workspace,
    create_subtab_scroller,
    set_badge_state,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

type VoidHook = Rc<RefCell<Option<Weak<dyn Fn()>>>>;

/// Weakly coupled refresh callbacks keeping active interfaces, saved profiles, and VPN/WireGuard
/// views synchronized across Sub-tab 1 and Sub-tab 2 without creating strong `Rc` cycles.
#[derive(Clone, Default)]
pub(super) struct NetSyncHooks {
    pub refresh_interfaces: VoidHook,
    pub refresh_profiles: VoidHook,
    pub refresh_vpn: VoidHook,
}

impl NetSyncHooks {
    pub fn trigger_interfaces(&self) {
        let cb = self
            .refresh_interfaces
            .borrow()
            .as_ref()
            .and_then(Weak::upgrade);
        if let Some(f) = cb {
            f();
        }
    }

    pub fn trigger_profiles(&self) {
        let cb = self
            .refresh_profiles
            .borrow()
            .as_ref()
            .and_then(Weak::upgrade);
        if let Some(f) = cb {
            f();
        }
    }

    pub fn trigger_vpn(&self) {
        let cb = self.refresh_vpn.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(f) = cb {
            f();
        }
    }
}

/// Show a calm `Suggested`-appearance confirmation dialog for reversible privileged changes.
/// Keeps red `Destructive` styling strictly reserved for disruptive or irreversible actions.
pub(super) fn confirm_suggested<F, C>(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    locale: UiLocale,
    on_confirm: F,
    on_cancel: C,
) where
    F: FnOnce() + 'static,
    C: FnOnce() + 'static,
{
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", tr(locale, "取消", "Cancel"));
    dialog.add_response("confirm", accept_label);
    dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let confirm_slot = Rc::new(RefCell::new(Some(on_confirm)));
    let cancel_slot = Rc::new(RefCell::new(Some(on_cancel)));
    let confirm_cb = Rc::clone(&confirm_slot);
    let cancel_cb = Rc::clone(&cancel_slot);
    dialog.connect_response(None, move |_dlg, response| {
        if response == "confirm" {
            if let Some(f) = confirm_cb.borrow_mut().take() {
                f();
            }
        } else if let Some(c) = cancel_cb.borrow_mut().take() {
            c();
        }
    });
    dialog.present(parent);
}

/// Show a `Destructive`-appearance confirmation dialog with an explicit cancel callback
/// (useful for `gtk4::Switch` controls that must revert state when the user dismisses).
pub(super) fn confirm_destructive_with_cancel<F, C>(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    locale: UiLocale,
    on_confirm: F,
    on_cancel: C,
) where
    F: FnOnce() + 'static,
    C: FnOnce() + 'static,
{
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", tr(locale, "取消", "Cancel"));
    dialog.add_response("confirm", accept_label);
    dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let confirm_slot = Rc::new(RefCell::new(Some(on_confirm)));
    let cancel_slot = Rc::new(RefCell::new(Some(on_cancel)));
    let confirm_cb = Rc::clone(&confirm_slot);
    let cancel_cb = Rc::clone(&cancel_slot);
    dialog.connect_response(None, move |_dlg, response| {
        if response == "confirm" {
            if let Some(f) = confirm_cb.borrow_mut().take() {
                f();
            }
        } else if let Some(c) = cancel_cb.borrow_mut().take() {
            c();
        }
    });
    dialog.present(parent);
}

pub(super) fn subtab_labels(loc: UiLocale) -> [(&'static str, &'static str, &'static str); 4] {
    [
        (
            "network",
            tr(loc, "网络与连接", "Network & Connections"),
            "network-wireless-symbolic",
        ),
        (
            "vpn-proxy-hosts",
            tr(loc, "VPN、代理与 Hosts", "VPN, Proxy & Hosts"),
            "network-vpn-symbolic",
        ),
        (
            "bluetooth",
            tr(loc, "蓝牙与设备", "Bluetooth & Devices"),
            "bluetooth-symbolic",
        ),
        (
            "remote",
            tr(loc, "远程与门户", "Remote & Portals"),
            "network-server-symbolic",
        ),
    ]
}

/// Construct Domain 5 (`StudioTab::NetworkRemote`) as a 4-sub-tab segmented workspace.
pub fn build_network_remote_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;

    let outer_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    outer_scroller.add_css_class("nyx-studio-viewport");

    let outer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    outer_box.set_hexpand(true);
    outer_box.set_vexpand(true);
    outer_box.set_margin_top(16);
    outer_box.set_margin_start(20);
    outer_box.set_margin_end(20);

    let outer_clamp = libadwaita::Clamp::builder()
        .maximum_size(1180)
        .tightening_threshold(880)
        .hexpand(true)
        .vexpand(true)
        .child(&outer_box)
        .build();
    outer_scroller.set_child(Some(&outer_clamp));

    let init_net_summary = match initial.network_status {
        Some(ref st) if st.connected => tr(loc, "网络已连通", "Connected").to_string(),
        Some(_) => tr(loc, "未连接网络", "Disconnected").to_string(),
        None => tr(loc, "网络服务未连接", "NetworkManager Unavailable").to_string(),
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "网络连接与远程协作", "CONNECTIVITY & REMOTE"),
        tr(loc, "网络与远程", "Network & Remote"),
        tr(
            loc,
            "管理无线与有线网络、已保存配置、VPN 与系统代理、自定义 Hosts、蓝牙外设及 SSH 远程门户。",
            "Manage Wi-Fi, saved profiles, WireGuard/VPN tunnels, system proxy, /etc/hosts, Bluetooth, and remote portals.",
        ),
        &init_net_summary,
    );
    if initial.network_status.is_none() {
        set_badge_state(&hero_badge, BadgeKind::Warn, &init_net_summary);
    } else if initial.network_status.as_ref().is_some_and(|s| s.connected) {
        set_badge_state(&hero_badge, BadgeKind::Ok, &init_net_summary);
    }
    outer_box.append(&hero);

    let (net_scroller, net_page) = create_subtab_scroller();
    let (vpn_scroller, vpn_page) = create_subtab_scroller();
    let (bt_scroller, bt_page) = create_subtab_scroller();
    let (rem_scroller, rem_page) = create_subtab_scroller();

    let meta = subtab_labels(loc);
    let subtabs: [SubtabSpec<'_>; 4] = [
        (
            meta[0].0,
            meta[0].1,
            meta[0].2,
            net_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[1].0,
            meta[1].1,
            meta[1].2,
            vpn_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[2].0,
            meta[2].1,
            meta[2].2,
            bt_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            meta[3].0,
            meta[3].1,
            meta[3].2,
            rem_scroller.clone().upcast::<gtk4::Widget>(),
        ),
    ];
    let pane = build_subtab_workspace(&subtabs);
    coord.bind_stack_motion(&pane.stack);
    outer_box.append(&pane.container);

    let sync_hooks = NetSyncHooks::default();

    // Sub-tab 1 ("network"): "net-wifi" + "net-profiles"
    let net_card = wifi_interfaces::build_wifi_and_interfaces_card(
        runtime,
        initial,
        coord,
        &hero_badge,
        &sync_hooks,
        loc,
    );
    coord.register_card_in_subtab("net-wifi", &pane.switch_to, "network", &net_scroller, &net_card);
    net_page.append(&net_card);

    let profiles_card =
        wifi_interfaces::build_saved_profiles_card(runtime, coord, &sync_hooks, loc);
    coord.register_card_in_subtab(
        "net-profiles",
        &pane.switch_to,
        "network",
        &net_scroller,
        &profiles_card,
    );
    net_page.append(&profiles_card);

    // Sub-tab 2 ("vpn-proxy-hosts"): "net-vpn" + "net-proxy" + "net-hosts"
    let vpn_card =
        vpn_proxy_hosts::build_vpn_wireguard_card(runtime, coord, &sync_hooks, loc);
    coord.register_card_in_subtab(
        "net-vpn",
        &pane.switch_to,
        "vpn-proxy-hosts",
        &vpn_scroller,
        &vpn_card,
    );
    vpn_page.append(&vpn_card);

    let proxy_card = vpn_proxy_hosts::build_proxy_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "net-proxy",
        &pane.switch_to,
        "vpn-proxy-hosts",
        &vpn_scroller,
        &proxy_card,
    );
    vpn_page.append(&proxy_card);

    let hosts_card = vpn_proxy_hosts::build_hosts_card(runtime, coord, loc);
    coord.register_card_in_subtab(
        "net-hosts",
        &pane.switch_to,
        "vpn-proxy-hosts",
        &vpn_scroller,
        &hosts_card,
    );
    vpn_page.append(&hosts_card);

    // Sub-tab 3 ("bluetooth"): "net-bluetooth"
    let bt_card = bluetooth_devices::build_bluetooth_card(runtime, initial, coord, loc);
    coord.register_card_in_subtab(
        "net-bluetooth",
        &pane.switch_to,
        "bluetooth",
        &bt_scroller,
        &bt_card,
    );
    bt_page.append(&bt_card);

    // Sub-tab 4 ("remote"): "net-remote"
    let rem_card = remote_services::build_remote_services_card(runtime, initial, coord, loc);
    coord.register_card_in_subtab("net-remote", &pane.switch_to, "remote", &rem_scroller, &rem_card);
    rem_page.append(&rem_card);

    outer_scroller
}

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::{UiLocale as DesignLocale, validate_single_language_copy};
    use selandia_sys::{DnsPreset, RemoteServiceKind, WifiSecurity};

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
            for kind in ["ethernet", "wifi", "bridge", "wireguard", "vpn", "tun", "dns", "other"] {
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
                    "通过独立配置文件 ~/.config/environment.d/60-selandia-proxy.conf 管理代理环境变量，停用时自动清理且零影响其他配置。",
                    "Manage session HTTP/HTTPS/SOCKS5/NO_PROXY via isolated ~/.config/environment.d/60-selandia-proxy.conf (removed cleanly when disabled).",
                ),
                tr(
                    ipc_loc,
                    "仅管理 /etc/hosts 中由 Studio 托管的独立隔离区块，绝不改动系统默认及手动条目，写入前自动备份并请求 Polkit 授权。",
                    "Manage only the isolated # BEGIN SELANDIA HOSTS .. # END SELANDIA HOSTS block inside /etc/hosts; system and manual lines stay untouched.",
                ),
                tr(ipc_loc, "当前未检测到活跃的 WireGuard 内核接口。", "No active WireGuard kernel interfaces detected."),
                tr(ipc_loc, "请先断开当前活跃配置，再执行删除", "Disconnect this active profile before deleting"),
                tr(ipc_loc, "SOCKS5 全局代理", "SOCKS5 / All Proxy (ALL_PROXY)"),
                tr(ipc_loc, "免代理直连列表", "Bypass List (NO_PROXY)"),
                tr(ipc_loc, "输入 HTTP 代理地址与端口", "http://127.0.0.1:7890"),
                tr(ipc_loc, "输入 SOCKS5 或通用代理地址与端口", "socks5h://127.0.0.1:1080"),
                tr(ipc_loc, "输入 IPv4 或 IPv6 地址", "IP (e.g. 127.0.0.1)"),
                tr(ipc_loc, "写入 /etc/hosts", "Apply to /etc/hosts"),
                tr(ipc_loc, "重启门户", "Restart Portal"),
                tr(ipc_loc, "蓝牙电量报告 (BlueZ 实验协议)", "Bluetooth Battery Reporting (BlueZ Experimental)"),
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
        let wg = vec![selandia_sys::WireGuardInterfaceInfo {
            interface: "wg0".into(),
            operstate: "up".into(),
            listen_port: Some(51820),
            public_key: None,
            peers: Vec::new(),
            telemetry_limited: true,
        }];
        let nm = vec![
            selandia_sys::NmSavedConnection {
                uuid: "1111".into(),
                name: "Office OpenVPN".into(),
                conn_type: "vpn".into(),
                device: Some("tun0".into()),
                state: Some("activated".into()),
                autoconnect: false,
                is_active: true,
                is_vpn_or_tunnel: true,
            },
            selandia_sys::NmSavedConnection {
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
}
