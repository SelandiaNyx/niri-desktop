//! Card `"net-profiles"` (saved NetworkManager profiles: connect/disconnect, autoconnect,
//! guarded deletion) for `network_remote::wifi_interfaces`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NmSavedConnection, delete_nm_saved_connection, probe_nm_saved_connections,
    set_nm_connection_active, set_nm_connection_autoconnect,
};

use super::super::NetSyncHooks;
use super::helpers::{connection_icon_name, connection_type_label, format_profiles_count_badge};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    configure_ellipsize, confirm_destructive, safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

/// Build Card `"net-profiles"` (Saved NetworkManager Profiles: connect/disconnect, autoconnect, safe delete).
pub(in crate::domains::network_remote) fn build_saved_profiles_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    sync_hooks: &NetSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "已保存的网络配置", "Saved Network Profiles"),
        Some(tr(
            loc,
            "管理本机已保存的 Wi-Fi、有线网卡与隧道连接配置，支持一键启停、开机自动连接与安全删除。",
            "Manage saved NetworkManager Wi-Fi, Ethernet, and tunnel profiles with connect, autoconnect, and guarded delete.",
        )),
    );

    let count_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新读取 NetworkManager 已保存连接配置",
        "Reload saved NetworkManager connection profiles",
    )));
    set_pointer(&refresh_btn);

    actions.append(&count_badge);
    actions.append(&refresh_btn);

    let list_box = build_list();
    {
        let probe_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        probe_row.add_css_class("nd-row");
        let probe_lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在读取已保存的网络配置…",
            "Probing saved NetworkManager profiles...",
        )));
        probe_lbl.add_css_class("nd-caption");
        probe_lbl.set_halign(gtk4::Align::Start);
        probe_row.append(&probe_lbl);
        list_box.append(&probe_row);
    }
    body.append(&list_box);

    type ProfilesRenderer = Rc<dyn Fn(&[NmSavedConnection])>;
    type ProfilesRendererSlot = Rc<RefCell<Option<ProfilesRenderer>>>;
    let render_slot: ProfilesRendererSlot = Rc::new(RefCell::new(None));
    let render_slot_weak = Rc::downgrade(&render_slot);

    let refresh_profiles: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let btn_r = refresh_btn.clone();
        let slot_r = render_slot_weak;
        Rc::new(move || {
            btn_r.set_sensitive(false);
            let btn_done = btn_r.clone();
            let slot_done = slot_r.clone();
            coord_r.spawn_scoped(
                &rt_r,
                async move { probe_nm_saved_connections().await },
                move |profiles| {
                    btn_done.set_sensitive(true);
                    if let Some(slot) = slot_done.upgrade()
                        && let Some(ref render_fn) = *slot.borrow()
                    {
                        render_fn(&profiles);
                    }
                },
            );
        })
    };
    *sync_hooks.refresh_profiles.borrow_mut() = Some(Rc::downgrade(&refresh_profiles));
    let refresh_profiles_weak = Rc::downgrade(&refresh_profiles);

    let render_profiles: ProfilesRenderer = {
        let list_w = list_box;
        let badge_w = count_badge;
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = sync_hooks.clone();
        let ref_self = refresh_profiles_weak;

        Rc::new(move |profiles: &[NmSavedConnection]| {
            clear_box_children(&list_w);

            let badge_txt = format_profiles_count_badge(profiles.len(), loc);
            set_badge_state(
                &badge_w,
                if profiles.is_empty() {
                    BadgeKind::Neutral
                } else {
                    BadgeKind::Accent
                },
                &badge_txt,
            );

            if profiles.is_empty() {
                let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                empty.add_css_class("nd-row");
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "未检测到已保存的 NetworkManager 配置（或 NetworkManager 服务未运行）。",
                    "No saved NetworkManager profiles found (or NetworkManager is unavailable).",
                )));
                lbl.add_css_class("nd-caption");
                lbl.set_xalign(0.0);
                lbl.set_wrap(true);
                empty.append(&lbl);
                list_w.append(&empty);
                return;
            }

            for conn in profiles {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-row");
                if conn.is_active {
                    row.add_css_class("selected");
                }

                let icon_name = connection_icon_name(&conn.conn_type);
                let icon = safe_icon(Some(icon_name), "network-wired-activated-symbolic");
                icon.set_pixel_size(16);
                icon.add_css_class("nd-nav-icon");

                let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                info_col.set_hexpand(true);

                let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let name_lbl = gtk4::Label::new(Some(&conn.name));
                name_lbl.add_css_class("nd-row-title");
                name_lbl.add_css_class("nd-user-content");
                name_lbl.set_halign(gtk4::Align::Start);
                name_lbl.set_tooltip_text(Some(&conn.uuid));
                configure_ellipsize(&name_lbl, 30);

                let type_badge = gtk4::Label::new(Some(connection_type_label(&conn.conn_type, loc)));
                type_badge.add_css_class("nd-badge");

                let state_badge = gtk4::Label::new(None);
                if conn.is_active {
                    set_badge_state(
                        &state_badge,
                        BadgeKind::Ok,
                        tr(loc, "已激活", "Active"),
                    );
                } else {
                    set_badge_state(
                        &state_badge,
                        BadgeKind::Neutral,
                        tr(loc, "未激活", "Inactive"),
                    );
                }

                top.append(&name_lbl);
                top.append(&type_badge);
                top.append(&state_badge);

                let sub_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                if let Some(ref dev) = conn.device {
                    let dev_prefix = gtk4::Label::new(Some(tr(loc, "绑定接口：", "Device:")));
                    dev_prefix.add_css_class("nd-caption");
                    let dev_val = gtk4::Label::new(Some(dev));
                    dev_val.add_css_class("nd-caption");
                    dev_val.add_css_class("nd-tabular");
                    dev_val.add_css_class("nd-user-content");
                    sub_row.append(&dev_prefix);
                    sub_row.append(&dev_val);
                } else {
                    let unbound_lbl = gtk4::Label::new(Some(tr(
                        loc,
                        "暂未分配活动网络接口",
                        "No active device bound",
                    )));
                    unbound_lbl.add_css_class("nd-caption");
                    sub_row.append(&unbound_lbl);
                }

                info_col.append(&top);
                info_col.append(&sub_row);
                row.append(&icon);
                row.append(&info_col);

                // Autoconnect switch
                let ac_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
                let ac_lbl = gtk4::Label::new(Some(tr(loc, "自动连接", "Autoconnect")));
                ac_lbl.add_css_class("nd-caption");
                let ac_sw = gtk4::Switch::builder()
                    .active(conn.autoconnect)
                    .state(conn.autoconnect)
                    .sensitive(!rt_c.read_only_mode)
                    .valign(gtk4::Align::Center)
                    .build();
                ac_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
                    ac_lbl.upcast_ref()
                ])]);
                ac_sw.set_tooltip_text(Some(if rt_c.read_only_mode {
                    tr(loc, "只读预览模式", "Read-only preview")
                } else {
                    tr(
                        loc,
                        "控制开机或网络可用时是否自动启用此配置",
                        "Toggle automatic connection activation",
                    )
                }));
                set_pointer(&ac_sw);
                ac_box.append(&ac_lbl);
                ac_box.append(&ac_sw);
                row.append(&ac_box);

                let syncing_ac = Rc::new(Cell::new(false));
                {
                    let uuid_ac = conn.uuid.clone();
                    let name_ac = conn.name.clone();
                    let rt_ac = rt_c.clone();
                    let coord_ac = coord_c.clone();
                    let hooks_ac = hooks_c.clone();
                    let ref_ac = ref_self.clone();
                    let sync_flag = Rc::clone(&syncing_ac);

                    ac_sw.connect_state_set(move |sw, want| {
                        if sync_flag.get() {
                            return glib::Propagation::Proceed;
                        }
                        if rt_ac.read_only_mode {
                            return glib::Propagation::Stop;
                        }
                        sw.set_sensitive(false);
                        let sw_done = sw.clone();
                        let sync_done = Rc::clone(&sync_flag);
                        let coord_done = coord_ac.clone();
                        let hooks_done = hooks_ac.clone();
                        let ref_done = ref_ac.clone();
                        let uuid_run = uuid_ac.clone();
                        let name_disp = name_ac.clone();

                        coord_ac.spawn_scoped(
                            &rt_ac,
                            async move { set_nm_connection_autoconnect(&uuid_run, want).await },
                            move |res| {
                                sw_done.set_sensitive(true);
                                match res {
                                    Ok(()) => {
                                        sync_done.set(true);
                                        sw_done.set_active(want);
                                        sw_done.set_state(want);
                                        sync_done.set(false);
                                        coord_done.toast(&match (want, loc) {
                                            (true, UiLocale::ZhCn) => {
                                                format!("已为“{name_disp}”开启自动连接。")
                                            }
                                            (false, UiLocale::ZhCn) => {
                                                format!("已关闭“{name_disp}”的自动连接。")
                                            }
                                            (true, UiLocale::EnUs) => {
                                                format!("Enabled autoconnect for \"{name_disp}\".")
                                            }
                                            (false, UiLocale::EnUs) => {
                                                format!("Disabled autoconnect for \"{name_disp}\".")
                                            }
                                        });
                                        if let Some(rf) = ref_done.upgrade() {
                                            rf();
                                        }
                                        hooks_done.trigger_vpn();
                                    }
                                    Err(err) => {
                                        sync_done.set(true);
                                        sw_done.set_active(!want);
                                        sw_done.set_state(!want);
                                        sync_done.set(false);
                                        coord_done.toast(&match loc {
                                            UiLocale::ZhCn => format!("修改自动连接失败：{err}"),
                                            UiLocale::EnUs => {
                                                format!("Failed updating autoconnect: {err}")
                                            }
                                        });
                                    }
                                }
                            },
                        );
                        glib::Propagation::Stop
                    });
                }

                // Connect / Disconnect button
                let toggle_btn = gtk4::Button::with_label(if conn.is_active {
                    tr(loc, "断开", "Disconnect")
                } else {
                    tr(loc, "连接", "Connect")
                });
                if conn.is_active {
                    toggle_btn.add_css_class("nd-action-danger");
                } else {
                    toggle_btn.add_css_class("nd-pill-btn");
                }
                toggle_btn.set_valign(gtk4::Align::Center);
                toggle_btn.set_sensitive(!rt_c.read_only_mode);
                if rt_c.read_only_mode {
                    toggle_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else {
                    toggle_btn.set_tooltip_text(Some(if conn.is_active {
                        tr(loc, "断开此活跃网络连接", "Disconnect this active network profile")
                    } else {
                        tr(loc, "激活并连接此网络配置", "Activate and connect this saved profile")
                    }));
                }
                set_pointer(&toggle_btn);
                {
                    let uuid_tg = conn.uuid.clone();
                    let name_tg = conn.name.clone();
                    let want_up = !conn.is_active;
                    let rt_tg = rt_c.clone();
                    let coord_tg = coord_c.clone();
                    let hooks_tg = hooks_c.clone();
                    let ref_tg = ref_self.clone();

                    toggle_btn.connect_clicked(move |btn| {
                        if rt_tg.read_only_mode {
                            return;
                        }
                        let btn_run = btn.clone();
                        let rt_run = rt_tg.clone();
                        let coord_run = coord_tg.clone();
                        let hooks_run = hooks_tg.clone();
                        let ref_run = ref_tg.clone();
                        let uuid_run = uuid_tg.clone();
                        let name_disp = name_tg.clone();
                        let do_toggle = move || {
                            btn_run.set_sensitive(false);
                            let btn_done = btn_run.clone();
                            let coord_done = coord_run.clone();
                            let hooks_done = hooks_run.clone();
                            let ref_done = ref_run.clone();
                            let name_toast = name_disp.clone();

                            coord_run.spawn_scoped(
                                &rt_run,
                                async move { set_nm_connection_active(&uuid_run, want_up).await },
                                move |res| {
                                    btn_done.set_sensitive(true);
                                    match res {
                                        Ok(()) => {
                                            coord_done.toast(&match (want_up, loc) {
                                                (true, UiLocale::ZhCn) => {
                                                    format!("已连接网络配置“{name_toast}”。")
                                                }
                                                (false, UiLocale::ZhCn) => {
                                                    format!("已断开网络配置“{name_toast}”。")
                                                }
                                                (true, UiLocale::EnUs) => {
                                                    format!("Connected \"{name_toast}\".")
                                                }
                                                (false, UiLocale::EnUs) => {
                                                    format!("Disconnected \"{name_toast}\".")
                                                }
                                            });
                                            if let Some(rf) = ref_done.upgrade() {
                                                rf();
                                            }
                                            hooks_done.trigger_interfaces();
                                            hooks_done.trigger_vpn();
                                        }
                                        Err(err) => {
                                            coord_done.toast(&match loc {
                                                UiLocale::ZhCn => {
                                                    format!("切换连接状态失败：{err}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Failed toggling connection: {err}")
                                                }
                                            });
                                        }
                                    }
                                },
                            );
                        };
                        if want_up {
                            do_toggle();
                        } else {
                            let heading = match loc {
                                UiLocale::ZhCn => format!("断开网络配置“{name_tg}”？"),
                                UiLocale::EnUs => format!("Disconnect Profile \"{name_tg}\"?"),
                            };
                            confirm_destructive(
                                Some(btn),
                                &heading,
                                tr(
                                    loc,
                                    "断开活跃连接可能导致 SSH 会话、下载或远程访问中断。是否继续？",
                                    "Disconnecting an active profile may interrupt SSH sessions, downloads, or remote access. Continue?",
                                ),
                                tr(loc, "断开连接", "Disconnect"),
                                do_toggle,
                            );
                        }
                    });
                }
                row.append(&toggle_btn);

                // Delete button (refuses active profiles cleanly)
                let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
                del_btn.add_css_class("nd-action-danger");
                del_btn.set_valign(gtk4::Align::Center);
                del_btn.set_sensitive(!rt_c.read_only_mode && !conn.is_active);
                if rt_c.read_only_mode {
                    del_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else if conn.is_active {
                    del_btn.set_tooltip_text(Some(tr(
                        loc,
                        "请先断开当前活跃配置，再执行删除",
                        "Disconnect this active profile before deleting",
                    )));
                } else {
                    del_btn.set_tooltip_text(Some(tr(
                        loc,
                        "删除该已保存的网络配置",
                        "Delete this saved NetworkManager profile",
                    )));
                }
                set_pointer(&del_btn);
                {
                    let uuid_del = conn.uuid.clone();
                    let name_del = conn.name.clone();
                    let rt_del = rt_c.clone();
                    let coord_del = coord_c.clone();
                    let hooks_del = hooks_c.clone();
                    let ref_del = ref_self.clone();

                    del_btn.connect_clicked(move |btn| {
                        if rt_del.read_only_mode {
                            return;
                        }
                        let heading = match loc {
                            UiLocale::ZhCn => format!("删除网络配置“{name_del}”？"),
                            UiLocale::EnUs => format!("Delete Saved Profile \"{name_del}\"?"),
                        };
                        let body = tr(
                            loc,
                            "删除后将移除该配置的连接参数与已保存密钥，若需恢复须重新配对或配置。是否继续？",
                            "Deleting removes this saved profile and its stored credentials. Continue?",
                        );
                        let accept = tr(loc, "确认删除", "Delete Profile");
                        let btn_run = btn.clone();
                        let rt_bg = rt_del.clone();
                        let coord_bg = coord_del.clone();
                        let hooks_bg = hooks_del.clone();
                        let ref_bg = ref_del.clone();
                        let uuid_run = uuid_del.clone();
                        let name_disp = name_del.clone();

                        confirm_destructive(Some(btn), &heading, body, accept, move || {
                            btn_run.set_sensitive(false);
                            let btn_done = btn_run.clone();
                            let coord_done = coord_bg.clone();
                            let hooks_done = hooks_bg.clone();
                            let ref_done = ref_bg.clone();
                            coord_bg.spawn_scoped(
                                &rt_bg,
                                async move { delete_nm_saved_connection(&uuid_run).await },
                                move |res| {
                                    btn_done.set_sensitive(true);
                                    match res {
                                        Ok(()) => {
                                            coord_done.toast(&match loc {
                                                UiLocale::ZhCn => {
                                                    format!("已删除网络配置“{name_disp}”。")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Deleted profile \"{name_disp}\".")
                                                }
                                            });
                                            if let Some(rf) = ref_done.upgrade() {
                                                rf();
                                            }
                                            hooks_done.trigger_vpn();
                                        }
                                        Err(err) => {
                                            coord_done.toast(&match loc {
                                                UiLocale::ZhCn => {
                                                    format!("删除网络配置失败：{err}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Failed deleting profile: {err}")
                                                }
                                            });
                                        }
                                    }
                                },
                            );
                        });
                    });
                }
                row.append(&del_btn);

                list_w.append(&row);
            }
        })
    };

    *render_slot.borrow_mut() = Some(render_profiles);
    {
        let slot_clear = Rc::clone(&render_slot);
        type LocalVoidSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
        let holder: LocalVoidSlot =
            Rc::new(RefCell::new(Some(Rc::clone(&refresh_profiles))));
        let hook_slot = Rc::clone(&sync_hooks.refresh_profiles);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
            *holder.borrow_mut() = None;
            *hook_slot.borrow_mut() = None;
        });
    }
    refresh_profiles();
    {
        let rf = Rc::clone(&refresh_profiles);
        refresh_btn.connect_clicked(move |_| rf());
    }

    card
}
