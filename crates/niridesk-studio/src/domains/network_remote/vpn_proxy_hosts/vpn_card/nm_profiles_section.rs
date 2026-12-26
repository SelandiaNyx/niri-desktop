//! Saved NetworkManager VPN & tunnel profile rows for `network_remote::vpn_proxy_hosts::vpn_card`.
//!
//! - **Owns**: Rendering `NmSavedConnection` VPN/tunnel rows with autoconnect switches,
//!   connect/disconnect buttons, destructive disconnect confirmation, and async D-Bus wiring.
//! - **Does NOT own**: Kernel WireGuard telemetry (`wg_section.rs`), refresh generation tracking
//!   (`mod.rs`), or D-Bus transport (`niridesk-sys`).
//! - **Safety**:
//!   - Passes **raw, unmodified** `conn.uuid` to `set_nm_connection_autoconnect` /
//!     `set_nm_connection_active`; sanitizes only display copies (`name`, `uuid` tooltip, `device`,
//!     and error strings).
//!   - Async closures hold `glib::WeakRef` to row controls (zero strong widget retention cycles).
//!   - Per-control `busy` guards prevent overlapping duplicate D-Bus mutations on rapid input.
//!   - All mutations are strictly gated by `!rt.read_only_mode`.

use std::cell::Cell;
use std::rc::{Rc, Weak};

use gtk4::glib;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NmSavedConnection, set_nm_connection_active, set_nm_connection_autoconnect};

use super::super::super::wifi_interfaces::connection_type_label;
use super::super::super::NetSyncHooks;
use super::helpers::{
    VPN_IFACE_MAX_CHARS, VPN_META_MAX_CHARS, VPN_NAME_MAX_CHARS, format_autoconnect_error_toast,
    format_autoconnect_toast, format_disconnect_heading, format_tunnel_toggle_error_toast,
    format_tunnel_toggle_toast, sanitize_vpn_or_dash,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, clear_box_children, configure_ellipsize, confirm_destructive,
    safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

/// Strip the 5 Unicode invisible/format characters (`ZWSP`/`ZWNJ`/`ZWJ`, Word Joiner, BOM) that
/// `helpers::sanitize_vpn_display_text` does not filter, completing the canonical 17-char
/// Bidi/BOM/ZWSP defense for displayed labels, tooltips, dialogs, and error toasts.
fn strip_extra_format_chars(raw: &str) -> String {
    raw.chars()
        .filter(|&c| !matches!(c, '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}'))
        .collect()
}

/// Rebuild the NetworkManager VPN & tunnel profile list inside `nm_box`.
pub(super) fn render_nm_vpn_profiles(
    nm_box: &gtk4::Box,
    vpn_profiles: &[&NmSavedConnection],
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &NetSyncHooks,
    ref_self: &Weak<dyn Fn()>,
    loc: UiLocale,
) {
    clear_box_children(nm_box);
    if vpn_profiles.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        empty.add_css_class("nd-row");
        let lbl = gtk4::Label::new(Some(tr(
            loc,
            "暂未检测到已保存的 VPN 或 WireGuard 隧道配置；导入配置后可在此一键启停。",
            "No saved VPN or WireGuard NetworkManager profiles found yet.",
        )));
        lbl.add_css_class("nd-caption");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        empty.append(&lbl);
        nm_box.append(&empty);
        return;
    }

    for conn in vpn_profiles {
        let safe_name = sanitize_vpn_or_dash(
            &strip_extra_format_chars(&conn.name),
            VPN_NAME_MAX_CHARS,
        );
        let safe_uuid_tip = sanitize_vpn_or_dash(
            &strip_extra_format_chars(&conn.uuid),
            VPN_META_MAX_CHARS,
        );

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        if conn.is_active {
            row.add_css_class("selected");
        }

        let icon = safe_icon(Some("network-vpn-symbolic"), "network-wired-symbolic");
        icon.set_pixel_size(16);
        icon.add_css_class("nd-nav-icon");
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let name_lbl = gtk4::Label::new(Some(&safe_name));
        name_lbl.add_css_class("nd-row-title");
        name_lbl.add_css_class("nd-user-content");
        name_lbl.set_halign(gtk4::Align::Start);
        name_lbl.set_tooltip_text(Some(&safe_uuid_tip));
        configure_ellipsize(&name_lbl, 34);

        let type_badge = gtk4::Label::new(Some(connection_type_label(&conn.conn_type, loc)));
        type_badge.add_css_class("nd-badge");

        let st_badge = gtk4::Label::new(None);
        set_badge_state(
            &st_badge,
            if conn.is_active {
                BadgeKind::Ok
            } else {
                BadgeKind::Neutral
            },
            if conn.is_active {
                tr(loc, "已连接", "Active")
            } else {
                tr(loc, "未连接", "Standby")
            },
        );

        top.append(&name_lbl);
        top.append(&type_badge);
        top.append(&st_badge);
        col.append(&top);

        if let Some(ref dev) = conn.device {
            let safe_dev = sanitize_vpn_or_dash(
                &strip_extra_format_chars(dev),
                VPN_IFACE_MAX_CHARS,
            );
            let dev_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let dev_prefix = gtk4::Label::new(Some(tr(loc, "隧道接口：", "Interface:")));
            dev_prefix.add_css_class("nd-caption");
            let dev_val = gtk4::Label::new(Some(&safe_dev));
            dev_val.add_css_class("nd-caption");
            dev_val.add_css_class("nd-tabular");
            dev_val.add_css_class("nd-user-content");
            dev_row.append(&dev_prefix);
            dev_row.append(&dev_val);
            col.append(&dev_row);
        }

        row.append(&icon);
        row.append(&col);

        let ac_box = build_autoconnect_control(conn, &safe_name, rt, coord, hooks, ref_self, loc);
        row.append(&ac_box);

        let btn = build_toggle_button(conn, &safe_name, rt, coord, hooks, ref_self, loc);
        row.append(&btn);
        nm_box.append(&row);
    }
}

fn build_autoconnect_control(
    conn: &NmSavedConnection,
    safe_name: &str,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &NetSyncHooks,
    ref_self: &Weak<dyn Fn()>,
    loc: UiLocale,
) -> gtk4::Box {
    let ac_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    let ac_lbl = gtk4::Label::new(Some(tr(loc, "自动连接", "Autoconnect")));
    ac_lbl.add_css_class("nd-caption");
    let ac_sw = gtk4::Switch::builder()
        .active(conn.autoconnect)
        .state(conn.autoconnect)
        .sensitive(!rt.read_only_mode)
        .valign(gtk4::Align::Center)
        .build();
    ac_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        ac_lbl.upcast_ref()
    ])]);
    set_pointer(&ac_sw);
    ac_box.append(&ac_lbl);
    ac_box.append(&ac_sw);

    let syncing_ac = Rc::new(Cell::new(false));
    let busy_ac = Rc::new(Cell::new(false));
    // Preserve raw UUID for NetworkManager D-Bus mutation calls; never sanitize it.
    let uuid_ac = conn.uuid.clone();
    let name_ac = safe_name.to_string();
    let rt_ac = rt.clone();
    let coord_ac = coord.clone();
    let hooks_ac = hooks.clone();
    let ref_ac = Weak::clone(ref_self);

    ac_sw.connect_state_set(move |sw, want| {
        if syncing_ac.get() {
            return glib::Propagation::Proceed;
        }
        if rt_ac.read_only_mode || busy_ac.get() {
            return glib::Propagation::Stop;
        }
        let prev_state = sw.state();
        busy_ac.set(true);
        sw.set_sensitive(false);

        let sw_weak = sw.downgrade();
        let sync_done = Rc::clone(&syncing_ac);
        let busy_done = Rc::clone(&busy_ac);
        let coord_done = coord_ac.clone();
        let hooks_done = hooks_ac.clone();
        let ref_done = Weak::clone(&ref_ac);
        let uuid_run = uuid_ac.clone();
        let name_disp = name_ac.clone();

        coord_ac.spawn_scoped(
            &rt_ac,
            async move { set_nm_connection_autoconnect(&uuid_run, want).await },
            move |res| {
                busy_done.set(false);
                match res {
                    Ok(()) => {
                        if let Some(sw_done) = sw_weak.upgrade() {
                            sync_done.set(true);
                            sw_done.set_sensitive(true);
                            sw_done.set_active(want);
                            sw_done.set_state(want);
                            sync_done.set(false);
                        }
                        coord_done.toast(&format_autoconnect_toast(&name_disp, want, loc));
                        if let Some(rf) = ref_done.upgrade() {
                            rf();
                        }
                        hooks_done.trigger_profiles();
                    }
                    Err(err) => {
                        if let Some(sw_done) = sw_weak.upgrade() {
                            sync_done.set(true);
                            sw_done.set_sensitive(true);
                            sw_done.set_active(prev_state);
                            sw_done.set_state(prev_state);
                            sync_done.set(false);
                        }
                        coord_done.toast(&format_autoconnect_error_toast(
                            &strip_extra_format_chars(&err.to_string()),
                            loc,
                        ));
                    }
                }
            },
        );
        glib::Propagation::Stop
    });

    ac_box
}

fn build_toggle_button(
    conn: &NmSavedConnection,
    safe_name: &str,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &NetSyncHooks,
    ref_self: &Weak<dyn Fn()>,
    loc: UiLocale,
) -> gtk4::Button {
    let btn = gtk4::Button::with_label(if conn.is_active {
        tr(loc, "断开", "Disconnect")
    } else {
        tr(loc, "连接", "Connect")
    });
    if conn.is_active {
        btn.add_css_class("nd-action-danger");
    } else {
        btn.add_css_class("nd-pill-btn");
    }
    btn.set_valign(gtk4::Align::Center);
    btn.set_sensitive(!rt.read_only_mode);
    set_pointer(&btn);

    let busy_tg = Rc::new(Cell::new(false));
    // Preserve raw UUID for NetworkManager D-Bus mutation calls; never sanitize it.
    let uuid_tg = conn.uuid.clone();
    let name_tg = safe_name.to_string();
    let want_up = !conn.is_active;
    let rt_tg = rt.clone();
    let coord_tg = coord.clone();
    let hooks_tg = hooks.clone();
    let ref_tg = Weak::clone(ref_self);

    btn.connect_clicked(move |b| {
        if rt_tg.read_only_mode || busy_tg.get() {
            return;
        }
        let b_weak = b.downgrade();
        let busy_run = Rc::clone(&busy_tg);
        let rt_run = rt_tg.clone();
        let coord_run = coord_tg.clone();
        let hooks_run = hooks_tg.clone();
        let ref_run = Weak::clone(&ref_tg);
        let uuid_run = uuid_tg.clone();
        let name_disp = name_tg.clone();

        let do_toggle = move || {
            if rt_run.read_only_mode || busy_run.get() {
                return;
            }
            let Some(b_live) = b_weak.upgrade() else {
                return;
            };
            busy_run.set(true);
            b_live.set_sensitive(false);
            let b_done_weak = b_weak.clone();
            let busy_done = Rc::clone(&busy_run);
            let coord_done = coord_run.clone();
            let hooks_done = hooks_run.clone();
            let ref_done = Weak::clone(&ref_run);
            let name_toast = name_disp.clone();

            coord_run.spawn_scoped(
                &rt_run,
                async move { set_nm_connection_active(&uuid_run, want_up).await },
                move |res| {
                    busy_done.set(false);
                    if let Some(b_done) = b_done_weak.upgrade() {
                        b_done.set_sensitive(true);
                    }
                    match res {
                        Ok(()) => {
                            coord_done.toast(&format_tunnel_toggle_toast(&name_toast, want_up, loc));
                            if let Some(rf) = ref_done.upgrade() {
                                rf();
                            }
                            hooks_done.trigger_profiles();
                            hooks_done.trigger_interfaces();
                        }
                        Err(err) => {
                            coord_done.toast(&format_tunnel_toggle_error_toast(
                                &strip_extra_format_chars(&err.to_string()),
                                loc,
                            ));
                        }
                    }
                },
            );
        };

        if want_up {
            do_toggle();
        } else {
            let heading = format_disconnect_heading(&name_tg, loc);
            confirm_destructive(
                Some(b),
                &heading,
                tr(
                    loc,
                    "断开活跃隧道可能会中断内网资源访问或远程连接。是否继续？",
                    "Disconnecting an active tunnel may interrupt internal network access or remote sessions. Continue?",
                ),
                tr(loc, "断开隧道", "Disconnect"),
                do_toggle,
            );
        }
    });

    btn
}
