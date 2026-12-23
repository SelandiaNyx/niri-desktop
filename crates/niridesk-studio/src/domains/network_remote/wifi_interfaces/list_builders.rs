//! Active interface row builder and Wi-Fi AP list builder for `network_remote::wifi_interfaces`.


use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NetworkInterfaceSummary, NetworkManagerClient, WifiAccessPoint, WifiSecurity,
    select_display_interfaces,
};

use super::super::NetSyncHooks;
use super::helpers::{
    NetUiRendererWeakSlot, clear_list_after, fetch_nm_state_checked, iface_label_prefixes,
    interface_kind_label, security_badge_str,
};
use crate::domains::{
    DomainCoordinator, clear_box_children, configure_ellipsize, confirm_destructive, safe_icon,
    set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) fn rebuild_interface_list(
    container: &gtk4::Box,
    interfaces: &[NetworkInterfaceSummary],
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    clear_box_children(container);
    let visible = select_display_interfaces(interfaces);
    if visible.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        empty.add_css_class("nd-row");
        let lbl = gtk4::Label::new(Some(tr(
            locale,
            "当前未检测到活跃的网络接口或地址分配。",
            "No active network interfaces or IP assignments detected.",
        )));
        lbl.add_css_class("nd-caption");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        empty.append(&lbl);
        container.append(&empty);
        return;
    }

    for iface in visible {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-row");

        let preferred_icon = match iface.kind.as_str() {
            "wifi" => "network-wireless-symbolic",
            "wireguard" | "vpn" | "tun" => "network-vpn-symbolic",
            _ => "network-wired-activated-symbolic",
        };
        let icon = safe_icon(Some(preferred_icon), "network-wired-activated-symbolic");
        icon.set_pixel_size(16);
        icon.add_css_class("nd-nav-icon");

        let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        info_col.set_hexpand(true);

        let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let dev_lbl = gtk4::Label::new(Some(&iface.device));
        dev_lbl.add_css_class("nd-row-title");
        dev_lbl.add_css_class("nd-tabular");
        dev_lbl.add_css_class("nd-user-content");
        dev_lbl.set_halign(gtk4::Align::Start);
        if let Some(ref mac) = iface.mac {
            dev_lbl.set_tooltip_text(Some(mac));
        }

        let kind_badge = gtk4::Label::new(Some(interface_kind_label(&iface.kind, locale)));
        kind_badge.add_css_class("nd-badge");

        top_line.append(&dev_lbl);
        top_line.append(&kind_badge);

        if !iface.connection.is_empty() && iface.connection != iface.device {
            let conn_badge = gtk4::Label::new(Some(&iface.connection));
            conn_badge.add_css_class("nd-badge");
            conn_badge.add_css_class("nd-badge-accent");
            conn_badge.add_css_class("nd-user-content");
            configure_ellipsize(&conn_badge, 26);
            top_line.append(&conn_badge);
        }
        info_col.append(&top_line);

        let (v4_prefix, dns_prefix, v6_prefix) = iface_label_prefixes(locale);
        let net_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let v4_key = gtk4::Label::new(Some(v4_prefix));
        v4_key.add_css_class("nd-caption");
        net_line.append(&v4_key);

        if iface.ipv4_addrs.is_empty() {
            let none_lbl = gtk4::Label::new(Some(tr(locale, "未分配", "Unassigned")));
            none_lbl.add_css_class("nd-caption");
            net_line.append(&none_lbl);
        } else {
            let v4_val = gtk4::Label::new(Some(&iface.ipv4_addrs.join(", ")));
            v4_val.add_css_class("nd-caption");
            v4_val.add_css_class("nd-tabular");
            v4_val.add_css_class("nd-user-content");
            configure_ellipsize(&v4_val, 36);
            net_line.append(&v4_val);
        }

        if let Some(ref gw) = iface.gateway {
            let gw_key = gtk4::Label::new(Some(tr(locale, "网关：", "Gateway:")));
            gw_key.add_css_class("nd-caption");
            let gw_val = gtk4::Label::new(Some(gw));
            gw_val.add_css_class("nd-caption");
            gw_val.add_css_class("nd-tabular");
            gw_val.add_css_class("nd-user-content");
            net_line.append(&gw_key);
            net_line.append(&gw_val);
        }
        info_col.append(&net_line);

        let dns_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let dns_key = gtk4::Label::new(Some(dns_prefix));
        dns_key.add_css_class("nd-caption");
        dns_line.append(&dns_key);

        if iface.dns_servers.is_empty() {
            let dns_none = gtk4::Label::new(Some(tr(locale, "自动 / 未公布", "Auto / Unspecified")));
            dns_none.add_css_class("nd-caption");
            dns_line.append(&dns_none);
        } else {
            let dns_val = gtk4::Label::new(Some(&iface.dns_servers.join(", ")));
            dns_val.add_css_class("nd-caption");
            dns_val.add_css_class("nd-tabular");
            dns_val.add_css_class("nd-user-content");
            configure_ellipsize(&dns_val, 44);
            dns_line.append(&dns_val);
        }

        if let Some(first_v6) = iface.ipv6_addrs.first() {
            let v6_key = gtk4::Label::new(Some(v6_prefix));
            v6_key.add_css_class("nd-caption");
            let v6_val = gtk4::Label::new(Some(first_v6));
            v6_val.add_css_class("nd-caption");
            v6_val.add_css_class("nd-tabular");
            v6_val.add_css_class("nd-user-content");
            configure_ellipsize(&v6_val, 30);
            dns_line.append(&v6_key);
            dns_line.append(&v6_val);
        }
        info_col.append(&dns_line);

        row.append(&icon);
        row.append(&info_col);

        if let Some(primary_ip) = iface.ipv4_addrs.first() {
            let clean_ip = primary_ip
                .split('/')
                .next()
                .unwrap_or(primary_ip)
                .trim()
                .to_string();
            let copy_tip = tr(locale, "复制 IPv4 地址", "Copy IPv4 Address");
            let copy_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
            copy_btn.add_css_class("nd-icon-btn");
            copy_btn.set_valign(gtk4::Align::Center);
            copy_btn.set_tooltip_text(Some(copy_tip));
            copy_btn.update_property(&[gtk4::accessible::Property::Label(copy_tip)]);
            set_pointer(&copy_btn);
            let coord_cp = coord.clone();
            copy_btn.connect_clicked(move |btn| {
                btn.display().clipboard().set_text(&clean_ip);
                coord_cp.toast(&match locale {
                    UiLocale::ZhCn => format!("已复制 IPv4 地址：{clean_ip}"),
                    UiLocale::EnUs => format!("Copied IPv4 address: {clean_ip}"),
                });
            });
            row.append(&copy_btn);
        }

        container.append(&row);
    }
}


#[allow(clippy::too_many_arguments)]
pub(super) fn rebuild_wifi_list(
    container: &gtk4::Box,
    aps: &[WifiAccessPoint],
    rt: &StudioRuntime,
    feedback_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    net_slot: &NetUiRendererWeakSlot,
    hooks: &NetSyncHooks,
    locale: UiLocale,
) {
    clear_list_after(container, 2);
    if aps.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        empty.add_css_class("nd-row");
        let lbl = gtk4::Label::new(Some(tr(
            locale,
            "当前无可见 Wi-Fi 热点（正使用有线网络或无线开关已关闭）。",
            "No visible Wi-Fi networks (wired Ethernet active or Wi-Fi radio off).",
        )));
        lbl.add_css_class("nd-caption");
        lbl.set_xalign(0.0);
        lbl.set_single_line_mode(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        lbl.set_width_chars(1);
        lbl.set_hexpand(true);
        lbl.set_tooltip_text(Some(&lbl.text()));
        empty.append(&lbl);
        container.append(&empty);
        return;
    }

    const MAX_VISIBLE_APS: usize = 10;
    for ap in aps.iter().take(MAX_VISIBLE_APS) {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.add_css_class("nd-row");
        if ap.active {
            card.add_css_class("selected");
        }

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let sig_icon = gtk4::Image::from_icon_name(if ap.signal_percent >= 75 {
            "network-wireless-signal-excellent-symbolic"
        } else if ap.signal_percent >= 50 {
            "network-wireless-signal-good-symbolic"
        } else {
            "network-wireless-signal-ok-symbolic"
        });
        sig_icon.set_pixel_size(16);
        sig_icon.add_css_class("nd-nav-icon");

        // Preserve real Wi-Fi SSIDs verbatim and tag `.nd-user-content` so strict
        // single-language auditing permits real network names.
        let ssid_trimmed = ap.ssid.trim();
        let ssid_disp = if ssid_trimmed.is_empty() {
            tr(locale, "隐藏网络", "Hidden Network").to_string()
        } else {
            ssid_trimmed.to_string()
        };
        let ssid_lbl = gtk4::Label::new(Some(&ssid_disp));
        ssid_lbl.add_css_class("nd-row-title");
        if !ssid_trimmed.is_empty() {
            ssid_lbl.add_css_class("nd-user-content");
        }
        ssid_lbl.set_halign(gtk4::Align::Start);
        ssid_lbl.set_hexpand(true);
        configure_ellipsize(&ssid_lbl, 36);

        let band = if ap.frequency_mhz >= 5900 {
            "6GHz"
        } else if ap.frequency_mhz >= 4900 {
            "5GHz"
        } else {
            "2.4GHz"
        };
        let sig_badge = gtk4::Label::new(Some(&format!("{}% · {band}", ap.signal_percent)));
        sig_badge.add_css_class("nd-badge");
        sig_badge.add_css_class("nd-tabular");

        let sec_badge = gtk4::Label::new(Some(security_badge_str(ap.security, locale)));
        sec_badge.add_css_class("nd-badge");

        let action_btn = gtk4::Button::with_label(if ap.active {
            tr(locale, "断开", "Disconnect")
        } else {
            tr(locale, "连接", "Connect")
        });
        if ap.active {
            action_btn.add_css_class("nd-action-danger");
        } else {
            action_btn.add_css_class("nd-pill-btn");
        }
        if rt.read_only_mode {
            action_btn.set_sensitive(false);
            action_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        }
        set_pointer(&action_btn);

        row.append(&sig_icon);
        row.append(&ssid_lbl);
        row.append(&sig_badge);
        row.append(&sec_badge);
        row.append(&action_btn);
        card.append(&row);

        let pass_revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideDown)
            .reveal_child(false)
            .build();
        let pass_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let pass_entry = gtk4::PasswordEntry::builder()
            .placeholder_text(tr(
                locale,
                "输入 Wi-Fi 密码（已保存网络可留空直接确认）…",
                "Enter Wi-Fi passphrase (leave blank if already saved)...",
            ))
            .show_peek_icon(true)
            .hexpand(true)
            .build();
        pass_entry.update_property(&[gtk4::accessible::Property::Label(tr(
            locale,
            "Wi-Fi 连接密码",
            "Wi-Fi passphrase",
        ))]);
        let confirm_conn_btn = gtk4::Button::with_label(tr(locale, "确认连接", "Connect Now"));
        confirm_conn_btn.add_css_class("nd-action-primary");
        if rt.read_only_mode {
            confirm_conn_btn.set_sensitive(false);
            confirm_conn_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        }
        set_pointer(&confirm_conn_btn);
        {
            let btn_enter = confirm_conn_btn.clone();
            pass_entry.connect_activate(move |_| {
                if btn_enter.is_sensitive() {
                    btn_enter.emit_clicked();
                }
            });
        }
        pass_row.append(&pass_entry);
        pass_row.append(&confirm_conn_btn);
        pass_revealer.set_child(Some(&pass_row));
        card.append(&pass_revealer);

        let is_active = ap.active;
        let is_open = ap.security == WifiSecurity::Open;
        let ssid_owned = ap.ssid.clone();
        let ssid_title = ssid_disp.clone();
        let rt_c = rt.clone();
        let fb_c = feedback_lbl.clone();
        let rev_c = pass_revealer.clone();
        let entry_focus = pass_entry.clone();
        let coord_c = coord.clone();
        let slot_c = net_slot.clone();
        let hooks_c = hooks.clone();

        action_btn.connect_clicked(move |btn| {
            if is_active {
                if rt_c.read_only_mode {
                    return;
                }
                let heading = match locale {
                    UiLocale::ZhCn => format!("断开 Wi-Fi“{ssid_title}”？"),
                    UiLocale::EnUs => format!("Disconnect Wi-Fi \"{ssid_title}\"?"),
                };
                let btn_run = btn.clone();
                let rt_run = rt_c.clone();
                let fb_run = fb_c.clone();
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
                        btn_run.set_sensitive(false);
                        let btn_done = btn_run.clone();
                        let fb_done = fb_run.clone();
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
                                btn_done.set_sensitive(true);
                                match res {
                                    Ok((st, aps)) => {
                                        let msg =
                                            tr(locale, "已断开无线连接。", "Disconnected Wi-Fi.");
                                        fb_done.set_text(msg);
                                        coord_done.toast(msg);
                                        if let Some(slot) = slot_done.upgrade()
                                            && let Some(ref f) = *slot.borrow()
                                        {
                                            f(Some(&st), &aps);
                                        }
                                        hooks_done.trigger_interfaces();
                                        hooks_done.trigger_profiles();
                                    }
                                    Err(err) => {
                                        let msg = match locale {
                                            UiLocale::ZhCn => format!("断开无线网络失败：{err}"),
                                            UiLocale::EnUs => {
                                                format!("Failed disconnecting Wi-Fi: {err}")
                                            }
                                        };
                                        fb_done.set_text(&msg);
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
                let btn_done = btn.clone();
                let fb_done = fb_c.clone();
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
                        btn_done.set_sensitive(true);
                        match res {
                            Ok((st, aps)) => {
                                let msg = tr(locale, "已连接开放网络。", "Connected.");
                                fb_done.set_text(msg);
                                coord_done.toast(msg);
                                if let Some(slot) = slot_done.upgrade()
                                    && let Some(ref f) = *slot.borrow()
                                {
                                    f(Some(&st), &aps);
                                }
                                hooks_done.trigger_interfaces();
                                hooks_done.trigger_profiles();
                            }
                            Err(err) => {
                                let msg = match locale {
                                    UiLocale::ZhCn => format!("连接失败：{err}"),
                                    UiLocale::EnUs => format!("Connection failed: {err}"),
                                };
                                fb_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            } else {
                let will_reveal = !rev_c.reveals_child();
                rev_c.set_reveal_child(will_reveal);
                if will_reveal {
                    entry_focus.grab_focus();
                }
            }
        });

        let ssid_for_psk = ap.ssid.clone();
        let rt_psk = rt.clone();
        let fb_psk = feedback_lbl.clone();
        let entry_psk = pass_entry;
        let rev_psk = pass_revealer;
        let coord_psk = coord.clone();
        let slot_psk = net_slot.clone();
        let hooks_psk = hooks.clone();
        confirm_conn_btn.connect_clicked(move |btn| {
            if rt_psk.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            entry_psk.remove_css_class("error");
            let pwd = entry_psk.text().to_string();
            let pwd_opt = if pwd.trim().is_empty() {
                None
            } else {
                Some(pwd)
            };
            let target = ssid_for_psk.clone();
            let fb_done = fb_psk.clone();
            let entry_done = entry_psk.clone();
            let rev_done = rev_psk.clone();
            let btn_done = btn.clone();
            let coord_done = coord_psk.clone();
            let slot_done = slot_psk.clone();
            let hooks_done = hooks_psk.clone();
            fb_done.set_text(tr(
                locale,
                "正在验证并连接无线网络…",
                "Authenticating Wi-Fi...",
            ));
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
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((st, aps)) => {
                            rev_done.set_reveal_child(false);
                            entry_done.remove_css_class("error");
                            let msg = tr(locale, "已成功激活无线连接。", "Wi-Fi connected.");
                            fb_done.set_text(msg);
                            coord_done.toast(msg);
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref f) = *slot.borrow()
                            {
                                f(Some(&st), &aps);
                            }
                            hooks_done.trigger_interfaces();
                            hooks_done.trigger_profiles();
                        }
                        Err(err) => {
                            entry_done.add_css_class("error");
                            entry_done.grab_focus();
                            let msg = match locale {
                                UiLocale::ZhCn => format!("无线认证失败：{err}"),
                                UiLocale::EnUs => format!("Authentication failed: {err}"),
                            };
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });

        container.append(&card);
    }

    if aps.len() > MAX_VISIBLE_APS {
        let extra = aps.len() - MAX_VISIBLE_APS;
        let more_lbl = gtk4::Label::new(Some(&match locale {
            UiLocale::ZhCn => format!("已按信号强度显示前 {MAX_VISIBLE_APS} 个热点，另有 {extra} 个较弱热点未展开。"),
            UiLocale::EnUs => format!("Showing strongest {MAX_VISIBLE_APS} networks (+{extra} more out of range/weaker)."),
        }));
        more_lbl.add_css_class("nd-caption");
        more_lbl.set_halign(gtk4::Align::Start);
        more_lbl.set_xalign(0.0);
        more_lbl.set_wrap(true);
        container.append(&more_lbl);
    }
}
