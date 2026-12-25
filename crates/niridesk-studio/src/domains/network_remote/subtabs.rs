//! Sub-tab metadata and card assembly for Studio Domain 5 (`StudioTab::NetworkRemote`).
//!
//! - **What this file owns**:
//!   - [`subtab_labels`]: single-language `(slug, label, symbolic_icon)` descriptors for all 4
//!     sub-tabs (`"network"`, `"vpn-proxy-hosts"`, `"bluetooth"`, `"remote"`).
//!   - `populate_*_subtab` builders: attach each card to its isolated vertical sub-tab page and
//!     register its exact `Ctrl+K` jump ID via `coord.register_card_in_subtab`.
//! - **Does NOT own**: Card internals (delegated to sibling modules/subdirs), outer workspace
//!   frame construction (`mod.rs`), or cross-subtab hook state (`sync_hooks.rs`).
//! - **Fault-isolation boundary**: Each sub-tab populates only its own `ScrolledWindow` and
//!   content `gtk4::Box`; jump IDs match `search_jump.rs` 1:1.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::{
    NetSyncHooks, bluetooth_devices, cups_printers_ui, remote_services, vpn_proxy_hosts,
    wifi_interfaces,
};
use crate::domains::DomainCoordinator;
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Single-language metadata `(slug, label, symbolic_icon)` for Domain 5's 4 sub-tabs.
pub(in crate::domains) fn subtab_labels(
    loc: UiLocale,
) -> [(&'static str, &'static str, &'static str); 4] {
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

/// Shared navigation target passed to each sub-tab populator for jump registration.
pub(super) struct SubtabTarget<'a> {
    pub(super) slug: &'static str,
    pub(super) switch_to: &'a Rc<dyn Fn(&str)>,
    pub(super) scroller: &'a gtk4::ScrolledWindow,
    pub(super) page: &'a gtk4::Box,
}

fn attach_card<W: IsA<gtk4::Widget>>(
    coord: &DomainCoordinator,
    target: &SubtabTarget<'_>,
    card_id: &'static str,
    widget: &W,
) {
    coord.register_card_in_subtab(
        card_id,
        target.switch_to,
        target.slug,
        target.scroller,
        widget,
    );
    target.page.append(widget);
}

/// Sub-tab 1 (`"network"`): Wi-Fi/interfaces (`"net-wifi"`) and saved profiles (`"net-profiles"`).
pub(super) fn populate_network_subtab(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    sync_hooks: &NetSyncHooks,
    target: &SubtabTarget<'_>,
    loc: UiLocale,
) {
    if let Some(hero_badge) = sync_hooks.hero_badge() {
        let net_card = wifi_interfaces::build_wifi_and_interfaces_card(
            runtime,
            initial,
            coord,
            &hero_badge,
            sync_hooks,
            loc,
        );
        attach_card(coord, target, "net-wifi", &net_card);
    }

    let profiles_card =
        wifi_interfaces::build_saved_profiles_card(runtime, coord, sync_hooks, loc);
    attach_card(coord, target, "net-profiles", &profiles_card);
}

/// Sub-tab 2 (`"vpn-proxy-hosts"`): VPN/WireGuard (`"net-vpn"`), proxy (`"net-proxy"`), and hosts
/// (`"net-hosts"`).
pub(super) fn populate_vpn_proxy_hosts_subtab(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    sync_hooks: &NetSyncHooks,
    target: &SubtabTarget<'_>,
    loc: UiLocale,
) {
    let vpn_card = vpn_proxy_hosts::build_vpn_wireguard_card(runtime, coord, sync_hooks, loc);
    attach_card(coord, target, "net-vpn", &vpn_card);

    let proxy_card = vpn_proxy_hosts::build_proxy_card(runtime, coord, loc);
    attach_card(coord, target, "net-proxy", &proxy_card);

    let hosts_card = vpn_proxy_hosts::build_hosts_card(runtime, coord, loc);
    attach_card(coord, target, "net-hosts", &hosts_card);
}

/// Sub-tab 3 (`"bluetooth"`): BlueZ adapter & paired devices (`"net-bluetooth"`).
pub(super) fn populate_bluetooth_subtab(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    target: &SubtabTarget<'_>,
    loc: UiLocale,
) {
    let bt_card = bluetooth_devices::build_bluetooth_card(runtime, initial, coord, loc);
    attach_card(coord, target, "net-bluetooth", &bt_card);
}

/// Sub-tab 4 (`"remote"`): SSH/Tailscale/portals (`"net-remote"`) and CUPS printers
/// (`"net-cups-printers"`).
pub(super) fn populate_remote_subtab(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    target: &SubtabTarget<'_>,
    loc: UiLocale,
) {
    let rem_card = remote_services::build_remote_services_card(runtime, initial, coord, loc);
    attach_card(coord, target, "net-remote", &rem_card);

    let cups_card = cups_printers_ui::build_cups_printers_card(runtime, coord, loc);
    attach_card(coord, target, "net-cups-printers", &cups_card);
}
