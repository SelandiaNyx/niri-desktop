//! Domain 5 — 4-Sub-Tab Network, VPN/Proxy/Hosts, Bluetooth & Remote Access Workspace
//! (`StudioTab::NetworkRemote`):
//!
//! - **What this file owns**: Thin facade exporting Domain 5's sibling modules and assembling the
//!   4-sub-tab segmented workspace in [`build_network_remote_domain`], keeping the public signature
//!   100% compatible with `window.rs` and detaching cross-subtab hooks on teardown.
//! - **Sibling layout**:
//!   - `sync_hooks`: [`NetSyncHooks`], weak `hero_badge` handle, initial badge mapping, and shared
//!     confirmation dialog helpers (`confirm_suggested`, `confirm_destructive_with_cancel`).
//!   - `subtabs`: [`subtab_labels`] metadata and per-subtab card assembly / `Ctrl+K` registration.
//!   - `tests`: display-free unit tests for metadata, hooks, badge state, and copy hygiene.
//!   - Existing card modules/subdirs (`wifi_interfaces/`, `vpn_proxy_hosts/`, `bluetooth_devices/`,
//!     `remote_services/`, `cups_printers_ui.rs`) own their individual card UIs.
//! - **Does NOT own**: Other Studio domains, `domains/mod.rs`, `search_jump.rs`, or `niridesk-sys`.
//! - **Fault-isolation & safety boundaries**: Each sub-tab owns an isolated vertical
//!   `ScrolledWindow`; [`NetSyncHooks`] stores only `Weak<dyn Fn()>` refresh callbacks and a
//!   `glib::WeakRef<gtk4::Label>` hero badge, cleared explicitly inside `connect_destroy`.

pub mod bluetooth_devices;
pub mod cups_printers_ui;
pub mod remote_services;
pub mod vpn_proxy_hosts;
pub mod wifi_interfaces;

mod subtabs;
mod sync_hooks;
#[cfg(test)]
mod tests;

use gtk4::prelude::*;

use crate::domains::{DomainCoordinator, SubtabSpec, build_domain_frame, create_subtab_scroller};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) use subtabs::subtab_labels;
pub(super) use sync_hooks::{NetSyncHooks, confirm_destructive_with_cancel, confirm_suggested};

/// Construct Domain 5 (`StudioTab::NetworkRemote`) as a 4-sub-tab segmented workspace.
pub fn build_network_remote_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;
    let (init_badge_kind, init_net_summary) =
        sync_hooks::initial_network_badge(initial.network_status.as_ref().map(|s| s.connected), loc);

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
    let frame = build_domain_frame(init_net_summary, &subtabs, coord);
    let outer_scroller = frame.outer_scroller;
    let pane = frame.pane;

    let sync_hooks = NetSyncHooks::new(&frame.status_badge);
    sync_hooks.apply_hero_badge(init_badge_kind, init_net_summary);

    let target = |slug, scroller, page| subtabs::SubtabTarget {
        slug,
        switch_to: &pane.switch_to,
        scroller,
        page,
    };

    subtabs::populate_network_subtab(
        runtime,
        initial,
        coord,
        &sync_hooks,
        &target("network", &net_scroller, &net_page),
        loc,
    );
    subtabs::populate_vpn_proxy_hosts_subtab(
        runtime,
        coord,
        &sync_hooks,
        &target("vpn-proxy-hosts", &vpn_scroller, &vpn_page),
        loc,
    );
    subtabs::populate_bluetooth_subtab(
        runtime,
        initial,
        coord,
        &target("bluetooth", &bt_scroller, &bt_page),
        loc,
    );
    subtabs::populate_remote_subtab(
        runtime,
        initial,
        coord,
        &target("remote", &rem_scroller, &rem_page),
        loc,
    );

    // Detach cross-subtab hook slots and the weak hero-badge handle on domain teardown.
    {
        let hooks_destroy = sync_hooks;
        outer_scroller.connect_destroy(move |_| {
            hooks_destroy.clear_hooks();
        });
    }

    outer_scroller
}
