//! Async click handlers for individual Wi-Fi AP rows in
//! `network_remote::wifi_interfaces::list_builders`.
//!
//! - **Owns**: Wiring the per-row Disconnect (with destructive confirmation), Open-network Connect,
//!   PSK reveal toggle, and PSK confirmation handlers.
//! - **Does NOT own**: AP card layout construction (`wifi_list.rs`) or global radio/scan controls
//!   (`wifi_interfaces/wifi_actions.rs`).
//! - **Safety**: Re-checks `rt.read_only_mode` inside mutating handlers, passes raw `ssid_raw` to
//!   NetworkManager D-Bus APIs, displays sanitized `ssid_title` and sanitized error messages, holds
//!   only `NetUiRendererWeakSlot` (`Weak`) references, and always re-enables buttons on completion.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NetworkManagerClient, NetworkStatus, WifiAccessPoint};

use super::helpers::{WifiErrorKind, format_wifi_error};
use crate::domains::network_remote::NetSyncHooks;
use crate::domains::network_remote::wifi_interfaces::helpers::{
    NetUiRendererWeakSlot, fetch_nm_state_checked,
};
use crate::domains::{DomainCoordinator, confirm_destructive};
use crate::runtime::StudioRuntime;

/// Shared widgets and context passed into per-row Wi-Fi handler wiring.
pub(super) struct WifiRowContext<'a> {
    pub(super) action_btn: &'a gtk4::Button,
    pub(super) confirm_conn_btn: &'a gtk4::Button,
    pub(super) pass_revealer: &'a gtk4::Revealer,
    pub(super) pass_entry: &'a gtk4::PasswordEntry,
    pub(super) feedback_lbl: &'a gtk4::Label,
    pub(super) rt: &'a StudioRuntime,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) net_slot: &'a NetUiRendererWeakSlot,
    pub(super) hooks: &'a NetSyncHooks,
    pub(super) is_active: bool,
    pub(super) is_open: bool,
    pub(super) ssid_raw: &'a str,
    pub(super) ssid_title: &'a str,
    pub(super) locale: UiLocale,
}

/// Push updated NetworkManager state through the weak renderer slot and refresh sibling sections.
fn notify_wifi_state_updated(
    slot_done: &NetUiRendererWeakSlot,
    hooks_done: &NetSyncHooks,
    st: &NetworkStatus,
    aps: &[WifiAccessPoint],
) {
    let render_fn = slot_done.upgrade().and_then(|s| s.borrow().clone());
    if let Some(f) = render_fn {
        f(Some(st), aps);
    }
    hooks_done.trigger_interfaces();
    hooks_done.trigger_profiles();
}

/// Wire Disconnect, Open Connect, PSK reveal, and PSK Confirm handlers for one Wi-Fi AP row.
pub(super) fn wire_wifi_row_actions(ctx: WifiRowContext<'_>) {
    let locale = ctx.locale;
    let is_active = ctx.is_active;
    let is_open = ctx.is_open;
    let ssid_owned = ctx.ssid_raw.to_string();
    let ssid_title = ctx.ssid_title.to_string();
    let rt_c = ctx.rt.clone();
    let fb_w = ctx.feedback_lbl.downgrade();
    let rev_w = ctx.pass_revealer.downgrade();
    let entry_focus_w = ctx.pass_entry.downgrade();
    let coord_c = ctx.coord.clone();
    let slot_c = ctx.net_slot.clone();
    let hooks_c = ctx.hooks.clone();

    ctx.action_btn.connect_clicked(move |btn| {
        if is_active {
            if rt_c.read_only_mode {
                return;
            }
            let heading = match locale {
                UiLocale::ZhCn => format!("断开 Wi-Fi“{ssid_title}”？"),
                UiLocale::EnUs => format!("Disconnect Wi-Fi \"{ssid_title}\"?"),
            };
            let btn_run_w = btn.downgrade();
            let rt_run = rt_c.clone();
            let fb_run_w = fb_w.clone();
            let coord_run = coord_c.clone();
            let slot_run = slot_c.clone();
            let hooks_run = hooks_c.clone();
            confirm_destructive(
                Some(btn),
                &heading,
                tr(
                    locale,
                    "断开后当前通过该无线网络进行的连接可能会中断。是否继续？",
                    "Disconnecting may interrupt active transfers or SSH sessions. Continue?",
                ),
                tr(locale, "断开连接", "Disconnect"),
                move || {
                    if let Some(b) = btn_run_w.upgrade() {
                        b.set_sensitive(false);
                    }
                    let btn_done_w = btn_run_w.clone();
                    let fb_done_w = fb_run_w.clone();
                    let coord_done = coord_run.clone();
                    let slot_done = slot_run.clone();
                    let hooks_done = hooks_run.clone();
                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            let nm = NetworkManagerClient::connect_system()
                                .await
                                .map_err(|e| e.to_string())?;
                            nm.disconnect_wifi().await.map_err(|e| e.to_string())?;
                            fetch_nm_state_checked(&nm, true).await
                        },
                        move |res| {
                            if let Some(b) = btn_done_w.upgrade() {
                                b.set_sensitive(true);
                            }
                            match res {
                                Ok((st, aps)) => {
                                    let msg = tr(locale, "已断开无线连接。", "Disconnected Wi-Fi.");
                                    if let Some(fb) = fb_done_w.upgrade() {
                                        fb.set_text(msg);
                                    }
                                    coord_done.toast(msg);
                                    notify_wifi_state_updated(&slot_done, &hooks_done, &st, &aps);
                                }
                                Err(err) => {
                                    let msg =
                                        format_wifi_error(&err, WifiErrorKind::Disconnect, locale);
                                    if let Some(fb) = fb_done_w.upgrade() {
                                        fb.set_text(&msg);
                                    }
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        } else if is_open {
            if rt_c.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let target = ssid_owned.clone();
            let btn_done_w = btn.downgrade();
            let fb_done_w = fb_w.clone();
            let coord_done = coord_c.clone();
            let slot_done = slot_c.clone();
            let hooks_done = hooks_c.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    let nm = NetworkManagerClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    nm.connect_wifi(&target, None)
                        .await
                        .map_err(|e| e.to_string())?;
                    fetch_nm_state_checked(&nm, true).await
                },
                move |res| {
                    if let Some(b) = btn_done_w.upgrade() {
                        b.set_sensitive(true);
                    }
                    match res {
                        Ok((st, aps)) => {
                            let msg = tr(locale, "已连接开放网络。", "Connected.");
                            if let Some(fb) = fb_done_w.upgrade() {
                                fb.set_text(msg);
                            }
                            coord_done.toast(msg);
                            notify_wifi_state_updated(&slot_done, &hooks_done, &st, &aps);
                        }
                        Err(err) => {
                            let msg = format_wifi_error(&err, WifiErrorKind::OpenConnect, locale);
                            if let Some(fb) = fb_done_w.upgrade() {
                                fb.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        } else if let Some(rev) = rev_w.upgrade() {
            let will_reveal = !rev.reveals_child();
            rev.set_reveal_child(will_reveal);
            if will_reveal && let Some(entry_focus) = entry_focus_w.upgrade() {
                entry_focus.grab_focus();
            }
        }
    });

    let ssid_for_psk = ctx.ssid_raw.to_string();
    let rt_psk = ctx.rt.clone();
    let fb_psk_w = ctx.feedback_lbl.downgrade();
    let entry_psk_w = ctx.pass_entry.downgrade();
    let rev_psk_w = ctx.pass_revealer.downgrade();
    let coord_psk = ctx.coord.clone();
    let slot_psk = ctx.net_slot.clone();
    let hooks_psk = ctx.hooks.clone();

    ctx.confirm_conn_btn.connect_clicked(move |btn| {
        if rt_psk.read_only_mode {
            return;
        }
        let Some(entry_psk) = entry_psk_w.upgrade() else {
            return;
        };
        btn.set_sensitive(false);
        entry_psk.remove_css_class("error");
        let pwd = entry_psk.text().to_string();
        let pwd_opt = if pwd.trim().is_empty() {
            None
        } else {
            Some(pwd)
        };
        let target = ssid_for_psk.clone();
        let fb_done_w = fb_psk_w.clone();
        let entry_done_w = entry_psk_w.clone();
        let rev_done_w = rev_psk_w.clone();
        let btn_done_w = btn.downgrade();
        let coord_done = coord_psk.clone();
        let slot_done = slot_psk.clone();
        let hooks_done = hooks_psk.clone();
        if let Some(fb) = fb_done_w.upgrade() {
            fb.set_text(tr(
                locale,
                "正在验证并连接无线网络…",
                "Authenticating Wi-Fi...",
            ));
        }
        coord_psk.spawn_scoped(
            &rt_psk,
            async move {
                let nm = NetworkManagerClient::connect_system()
                    .await
                    .map_err(|e| e.to_string())?;
                nm.connect_wifi(&target, pwd_opt.as_deref())
                    .await
                    .map_err(|e| e.to_string())?;
                fetch_nm_state_checked(&nm, true).await
            },
            move |res| {
                if let Some(b) = btn_done_w.upgrade() {
                    b.set_sensitive(true);
                }
                match res {
                    Ok((st, aps)) => {
                        if let Some(rev) = rev_done_w.upgrade() {
                            rev.set_reveal_child(false);
                        }
                        if let Some(entry) = entry_done_w.upgrade() {
                            entry.remove_css_class("error");
                        }
                        let msg = tr(locale, "已成功激活无线连接。", "Wi-Fi connected.");
                        if let Some(fb) = fb_done_w.upgrade() {
                            fb.set_text(msg);
                        }
                        coord_done.toast(msg);
                        notify_wifi_state_updated(&slot_done, &hooks_done, &st, &aps);
                    }
                    Err(err) => {
                        if let Some(entry) = entry_done_w.upgrade() {
                            entry.add_css_class("error");
                            entry.grab_focus();
                        }
                        let msg = format_wifi_error(&err, WifiErrorKind::PskConnect, locale);
                        if let Some(fb) = fb_done_w.upgrade() {
                            fb.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    }
                }
            },
        );
    });
}
