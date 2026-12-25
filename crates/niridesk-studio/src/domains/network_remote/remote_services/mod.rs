//! Domain 5 Sub-tab 4 (`"remote"`) — SSH, Tailscale Mesh VPN & Wayland Desktop Portal
//! Controls (`"net-remote"`).
//!
//! - **Owns**:
//!   - Assembles the `"net-remote"` section card, refresh trigger, and async panel probe
//!     (`probe_remote_panel_state`) delegating pure copy/sanitization to `copy`, GTK row
//!     assembly to `rows`, and Polkit/portal action buttons to `actions`.
//! - **Does NOT own**: Wi-Fi/NICs (`wifi_interfaces/`), VPN/Proxy/Hosts (`vpn_proxy_hosts/`),
//!   Bluetooth peripherals (`bluetooth_devices/`), or CUPS printers (`cups_printers_ui.rs`).
//! - **Fault-isolation & safety boundaries**: Never invokes `pkexec` or systemd mutations during
//!   `read_only_mode` or unit tests; captures GTK widgets via `WeakRef` across async probes so
//!   destroyed cards never pin widgets; gracefully displays `Not installed` badges on Arch hosts
//!   without `openssh` or `tailscale`.

mod actions;
mod copy;
mod rows;
#[cfg(test)]
mod tests;

use gtk4::glib::object::ObjectExt;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    RemoteSecurityReport, RemoteServiceKind, is_remote_service_installed,
    probe_remote_and_security, systemctl_is_active,
};

use crate::domains::{DomainCoordinator, build_list, build_section_card, set_pointer};
use crate::runtime::{StudioInitialData, StudioRuntime};

#[cfg(test)]
pub(in crate::domains::network_remote) use self::copy::{
    remote_service_confirm_copy, remote_service_tooltip,
};
use self::rows::populate_remote_cards;

/// Build the `"net-remote"` card inside Domain 5 Sub-tab 4 (`"remote"`).
pub(super) fn build_remote_services_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (rem_card, rem_actions, rem_body) = build_section_card(
        tr(loc, "远程访问与屏幕共享", "Remote Access & Screen Sharing"),
        Some(tr(
            loc,
            "检视 SSH 服务与密钥代理、Tailscale 虚拟组网以及 Wayland 远程桌面共享门户运行状态。",
            "Inspect SSH daemon and key agent, Tailscale mesh networking, and Wayland remote desktop portal status.",
        )),
    );

    let refresh_rem_btn = gtk4::Button::with_label(tr(loc, "刷新状态", "Refresh"));
    refresh_rem_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_rem_btn);
    rem_actions.append(&refresh_rem_btn);

    let rem_cards_box = build_list();
    rem_body.append(&rem_cards_box);

    // Avoid blocking the GTK main thread with synchronous PATH/unit-file probing on card build.
    populate_remote_cards(
        &rem_cards_box,
        &initial.remote_security,
        None,
        None,
        runtime,
        coord,
        loc,
    );
    {
        let rt_init = runtime.clone();
        let coord_init = coord.clone();
        let box_weak = rem_cards_box.downgrade();
        coord.spawn_scoped(
            runtime,
            probe_remote_panel_state(),
            move |(rep, sshd_inst, portal_ok)| {
                let Some(box_init) = box_weak.upgrade() else {
                    return;
                };
                populate_remote_cards(
                    &box_init,
                    &rep,
                    Some(sshd_inst),
                    Some(portal_ok),
                    &rt_init,
                    &coord_init,
                    loc,
                );
            },
        );
    }

    {
        let rt = runtime.clone();
        let box_weak = rem_cards_box.downgrade();
        let coord_c = coord.clone();
        refresh_rem_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_weak = btn.downgrade();
            let box_weak = box_weak.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                probe_remote_panel_state(),
                move |(rep, sshd_inst, portal_ok)| {
                    if let Some(btn_done) = btn_weak.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    let Some(box_done) = box_weak.upgrade() else {
                        return;
                    };
                    populate_remote_cards(
                        &box_done,
                        &rep,
                        Some(sshd_inst),
                        Some(portal_ok),
                        &rt_done,
                        &coord_done,
                        loc,
                    );
                },
            );
        });
    }

    rem_card
}

/// Probe remote security report, `sshd.service` installation, and user portal liveness in parallel.
pub(super) async fn probe_remote_panel_state() -> (RemoteSecurityReport, bool, bool) {
    let (rep, sshd_inst, portal_ok) = tokio::join!(
        probe_remote_and_security(),
        tokio::task::spawn_blocking(|| is_remote_service_installed(RemoteServiceKind::Sshd)),
        systemctl_is_active("xdg-desktop-portal.service", true)
    );
    (rep, sshd_inst.unwrap_or(false), portal_ok)
}
