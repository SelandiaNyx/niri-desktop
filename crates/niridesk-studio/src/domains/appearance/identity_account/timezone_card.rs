//! Domain 1 Sub-tab 4 — OS Identity, RFC-1123 Hostname & NTP Sync Card (`"appearance-timezone"`).
//!
//! - **Owns**: `build_timezone_card` (card chrome, OS identity grid, Hostname & NTP rows,
//!   async `probe_system_identity()`, Polkit `set_ntp_sync` & `set_system_hostname` handlers)
//!   and delegates dual-clock live preview + OS/bar timezone controls to `timezone_controls`.
//! - **Does NOT own**: User account / login shell (`user_account_card.rs`) or greeter wallpaper
//!   sync (`greeter_wallpaper.rs`).
//! - **Fault-isolation & safety boundaries**: Polkit calls run off the UI thread with explicit
//!   confirmation for hostname changes and skip mutations in `runtime.read_only_mode`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, probe_system_identity, set_ntp_sync, set_system_hostname,
    validate_rfc1123_hostname,
};

use super::QUICK_TIMEZONES;
use super::timezone_controls::attach_dual_timezone_section;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_list_row, build_section_card,
    configure_ellipsize, confirm_destructive, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card `"appearance-timezone"` for OS identity, hostname, NTP, and dual timezones.
pub(in crate::domains::appearance) fn build_timezone_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (tz_card, tz_actions, tz_body) = build_section_card(
        tr(loc, "系统身份、主机名与时间同步", "System Identity, Hostname & Time Sync"),
        Some(tr(
            loc,
            "查看操作系统与内核架构标识、配置系统主机名与网络自动校时，并独立控制全局与状态栏时钟时区。",
            "Inspect OS and kernel identity, configure hostname and network time sync, and independently manage OS and status bar timezones.",
        )),
    );

    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    let init_sys_tz = if !initial.system_timezone.trim().is_empty() {
        initial.system_timezone.trim().to_string()
    } else {
        "UTC".to_string()
    };
    let init_sync = initial.clock_sync_system_tz;
    let init_clock_tz = if !initial.clock_timezone.trim().is_empty() {
        initial.clock_timezone.trim().to_string()
    } else {
        init_sys_tz.clone()
    };

    let all_zones: Rc<Vec<String>> = Rc::new(if initial.available_timezones.is_empty() {
        QUICK_TIMEZONES
            .iter()
            .map(|(z, _, _)| (*z).to_string())
            .collect()
    } else {
        initial.available_timezones.clone()
    });

    let mode_badge = gtk4::Label::new(Some(if init_sync {
        tr(loc, "时钟已同步系统", "Clock Synced")
    } else {
        tr(loc, "时钟独立显示", "Independent Clock")
    }));
    mode_badge.add_css_class("nd-badge");
    if init_sync {
        mode_badge.add_css_class("nd-badge-ok");
    }
    tz_actions.append(&mode_badge);

    // Universal System Identity strip (`.nd-inset`) + Hostname & NTP Sync list (`.nd-list`)
    let id_inset = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    id_inset.add_css_class("nd-inset");

    let id_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(6)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let make_id_cell = |cap_txt: &str, init_val: &str, mono: bool| -> (gtk4::Box, gtk4::Label) {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let cap = gtk4::Label::new(Some(cap_txt));
        cap.add_css_class("nd-caption");
        cap.set_halign(gtk4::Align::Start);
        let val = gtk4::Label::new(Some(init_val));
        val.add_css_class(if mono { "nd-metric-sm" } else { "nd-row-title" });
        val.add_css_class("nd-user-content");
        val.set_halign(gtk4::Align::Start);
        configure_ellipsize(&val, 28);
        cell.append(&cap);
        cell.append(&val);
        (cell, val)
    };

    let (os_cell, os_val_lbl) = make_id_cell(tr(loc, "操作系统", "Operating System"), "…", false);
    let (kern_cell, kern_val_lbl) = make_id_cell(tr(loc, "内核版本", "Kernel Release"), "…", true);
    let (arch_cell, arch_val_lbl) =
        make_id_cell(tr(loc, "系统架构", "Architecture"), std::env::consts::ARCH, true);
    let (loc_cell, sys_loc_val_lbl) =
        make_id_cell(tr(loc, "系统区域设置", "System Locale"), "…", true);

    id_grid.attach(&os_cell, 0, 0, 1, 1);
    id_grid.attach(&kern_cell, 1, 0, 1, 1);
    id_grid.attach(&arch_cell, 2, 0, 1, 1);
    id_grid.attach(&loc_cell, 3, 0, 1, 1);
    id_inset.append(&id_grid);
    tz_body.append(&id_inset);

    let identity_list = build_list();

    let host_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    host_row.add_css_class("nd-row");
    host_row.set_hexpand(true);
    let host_lbl = gtk4::Label::new(Some(tr(loc, "系统主机名", "System Hostname")));
    host_lbl.add_css_class("nd-row-title");
    host_lbl.set_halign(gtk4::Align::Start);
    let host_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入主机名（仅限字母、数字与连字符）",
            "Enter hostname (letters, digits, hyphens)",
        ))
        .hexpand(true)
        .build();
    host_entry.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        host_lbl.upcast_ref(),
    ])]);
    host_entry.set_tooltip_text(Some(tr(
        loc,
        "主机名长度 1 到 63 个字符，仅允许字母、数字与连字符且不可首尾使用连字符",
        "Hostname must be 1–63 characters of ASCII letters, digits, or hyphens (no leading/trailing hyphen)",
    )));

    let apply_host_btn = gtk4::Button::with_label(tr(loc, "应用主机名", "Apply Hostname"));
    apply_host_btn.add_css_class("nd-action-primary");
    set_pointer(&apply_host_btn);
    if runtime.read_only_mode {
        host_entry.set_sensitive(false);
        apply_host_btn.set_sensitive(false);
        host_entry.set_tooltip_text(Some(ro_tip));
        apply_host_btn.set_tooltip_text(Some(ro_tip));
    }
    host_row.append(&host_lbl);
    host_row.append(&host_entry);
    host_row.append(&apply_host_btn);
    identity_list.append(&host_row);

    let ntp_lr = build_list_row(
        None,
        tr(loc, "网络自动校时 (NTP)", "Network Time Sync (NTP)"),
        Some(tr(
            loc,
            "开启后系统将自动与网络时间服务器同步校准时钟",
            "Automatically synchronize the OS clock with network time servers",
        )),
        false,
    );
    if let Some(ref sub) = ntp_lr.subtitle {
        sub.set_wrap(true);
    }

    let ntp_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking…")));
    ntp_badge.add_css_class("nd-badge");
    ntp_badge.set_valign(gtk4::Align::Center);

    let ntp_switch = gtk4::Switch::builder()
        .active(false)
        .sensitive(false)
        .valign(gtk4::Align::Center)
        .build();
    ntp_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        ntp_lr.title.upcast_ref(),
    ])]);
    ntp_switch.set_tooltip_text(Some(if runtime.read_only_mode {
        ro_tip
    } else {
        tr(
            loc,
            "启用或停用系统网络自动校时",
            "Enable or disable OS network time synchronization",
        )
    }));
    set_pointer(&ntp_switch);

    ntp_lr.trailing.append(&ntp_badge);
    ntp_lr.trailing.append(&ntp_switch);
    identity_list.append(&ntp_lr.root);
    tz_body.append(&identity_list);

    let tz_status_lbl = attach_dual_timezone_section(
        runtime,
        &tz_card,
        &tz_body,
        &mode_badge,
        &init_sys_tz,
        init_sync,
        &init_clock_tz,
        all_zones,
        loc,
    );

    let updating_ntp_ui = Rc::new(Cell::new(false));
    let ntp_available = Rc::new(Cell::new(false));
    let apply_ntp_badge = {
        let badge_w = ntp_badge;
        move |enabled: Option<bool>, synced: Option<bool>| match (enabled, synced) {
            (Some(true), Some(true)) => {
                set_badge_state(&badge_w, BadgeKind::Ok, tr(loc, "已同步", "Synchronized"));
            }
            (Some(true), _) => {
                set_badge_state(&badge_w, BadgeKind::Accent, tr(loc, "已开启", "Enabled"));
            }
            (Some(false), _) => {
                set_badge_state(&badge_w, BadgeKind::Neutral, tr(loc, "已关闭", "Disabled"));
            }
            (None, _) => {
                set_badge_state(&badge_w, BadgeKind::Warn, tr(loc, "不可用", "Unavailable"));
            }
        }
    };

    {
        let os_lbl = os_val_lbl;
        let kern_lbl = kern_val_lbl;
        let arch_lbl = arch_val_lbl;
        let loc_lbl = sys_loc_val_lbl;
        let host_e = host_entry.clone();
        let sw_w = ntp_switch.clone();
        let guard_w = Rc::clone(&updating_ntp_ui);
        let avail_w = Rc::clone(&ntp_available);
        let badge_fn = apply_ntp_badge.clone();
        let ro = runtime.read_only_mode;

        coord.spawn_scoped(
            runtime,
            async move { probe_system_identity().await },
            move |info| {
                os_lbl.set_text(&info.os_pretty_name);
                kern_lbl.set_text(&info.kernel_release);
                arch_lbl.set_text(&info.arch);
                loc_lbl.set_text(&info.system_locale);
                if host_e.text().trim().is_empty() {
                    host_e.set_text(&info.hostname);
                }
                badge_fn(info.ntp_enabled, info.ntp_synchronized);
                if let Some(enabled) = info.ntp_enabled {
                    avail_w.set(true);
                    guard_w.set(true);
                    sw_w.set_active(enabled);
                    sw_w.set_state(enabled);
                    guard_w.set(false);
                    sw_w.set_sensitive(!ro);
                } else {
                    avail_w.set(false);
                    sw_w.set_sensitive(false);
                    if !ro {
                        sw_w.set_tooltip_text(Some(tr(
                            loc,
                            "当前系统未启用可检测的网络时间同步服务",
                            "No supported network time sync service detected on this host",
                        )));
                    }
                }
            },
        );
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let guard_ref = Rc::clone(&updating_ntp_ui);
        let avail_ref = Rc::clone(&ntp_available);
        let st_lbl = tz_status_lbl.clone();
        let badge_fn = apply_ntp_badge;

        ntp_switch.connect_state_set(move |sw, want| {
            if guard_ref.get() {
                return glib::Propagation::Proceed;
            }
            if rt.read_only_mode || !avail_ref.get() {
                return glib::Propagation::Stop;
            }

            sw.set_sensitive(false);
            st_lbl.remove_css_class("error");
            st_lbl.set_text(tr(
                loc,
                "正在请求鉴权并切换网络自动校时…",
                "Requesting authentication to toggle network time sync…",
            ));

            let sw_done = sw.clone();
            let guard_done = Rc::clone(&guard_ref);
            let st_done = st_lbl.clone();
            let coord_done = coord_c.clone();
            let rt_done = rt.clone();
            let badge_done = badge_fn.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let res = set_ntp_sync(want)
                        .await
                        .map_err(|e| matches!(e, SystemOpsError::PermissionDenied(_)));
                    let info = probe_system_identity().await;
                    (res, info)
                },
                move |(res, info)| {
                    sw_done.set_sensitive(!rt_done.read_only_mode);
                    let effective = info.ntp_enabled.unwrap_or(match res {
                        Ok(()) => want,
                        Err(_) => !want,
                    });
                    guard_done.set(true);
                    sw_done.set_active(effective);
                    sw_done.set_state(effective);
                    guard_done.set(false);
                    badge_done(info.ntp_enabled, info.ntp_synchronized);

                    match res {
                        Ok(()) => {
                            st_done.remove_css_class("error");
                            let msg = if effective {
                                tr(
                                    loc,
                                    "已开启系统网络自动校时。",
                                    "Enabled system network time synchronization.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已关闭系统网络自动校时。",
                                    "Disabled system network time synchronization.",
                                )
                            };
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(true) => {
                            st_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "已取消管理员鉴权，网络校时设置保持不变。",
                                "Polkit authorization cancelled; network time sync unchanged.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(false) => {
                            st_done.add_css_class("error");
                            let msg = tr(
                                loc,
                                "切换网络自动校时失败，请检查系统时间服务状态。",
                                "Failed updating network time synchronization setting.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                    }
                },
            );
            glib::Propagation::Stop
        });
    }

    {
        let btn_act = apply_host_btn.clone();
        host_entry.connect_activate(move |_| {
            if btn_act.is_sensitive() {
                btn_act.emit_clicked();
            }
        });
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let host_e = host_entry;
        let st_lbl = tz_status_lbl;

        apply_host_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                st_lbl.set_text(tr(
                    loc,
                    "预览模式：已跳过主机名变更。",
                    "Preview mode: skipped hostname change.",
                ));
                return;
            }
            host_e.remove_css_class("error");
            let clean = match validate_rfc1123_hostname(&host_e.text()) {
                Ok(h) => h,
                Err(_) => {
                    host_e.add_css_class("error");
                    st_lbl.add_css_class("error");
                    let msg = tr(
                        loc,
                        "主机名格式无效：长度须为 1 至 63 个字符，仅允许字母、数字与连字符且不可首尾使用连字符。",
                        "Invalid hostname: use 1–63 ASCII letters, digits, or hyphens with no leading or trailing hyphen.",
                    );
                    st_lbl.set_text(msg);
                    coord_c.toast(msg);
                    return;
                }
            };

            let body = match loc {
                UiLocale::ZhCn => {
                    format!("即将通过系统鉴权将本机主机名更改为 “{clean}”。是否继续？")
                }
                UiLocale::EnUs => {
                    format!("Change system hostname to \"{clean}\" via Polkit authentication?")
                }
            };

            let btn_w = btn.clone();
            let rt_w = rt.clone();
            let coord_w = coord_c.clone();
            let host_w = host_e.clone();
            let st_w = st_lbl.clone();
            let clean_w = clean;

            confirm_destructive(
                Some(btn),
                tr(loc, "更改系统主机名", "Change System Hostname"),
                &body,
                tr(loc, "鉴权并应用", "Authorize & Apply"),
                move || {
                    btn_w.set_sensitive(false);
                    st_w.remove_css_class("error");
                    st_w.set_text(tr(
                        loc,
                        "正在请求系统鉴权并更新主机名…",
                        "Requesting authentication to update system hostname…",
                    ));

                    let btn_done = btn_w.clone();
                    let rt_done = rt_w.clone();
                    let coord_done = coord_w.clone();
                    let host_done = host_w.clone();
                    let st_done = st_w.clone();
                    let clean_bg = clean_w.clone();

                    coord_w.spawn_scoped(
                        &rt_w,
                        async move {
                            let res = set_system_hostname(&clean_bg)
                                .await
                                .map_err(|e| matches!(e, SystemOpsError::PermissionDenied(_)));
                            let info = probe_system_identity().await;
                            (res, info)
                        },
                        move |(res, info)| {
                            btn_done.set_sensitive(!rt_done.read_only_mode);
                            host_done.set_text(&info.hostname);
                            match res {
                                Ok(()) => {
                                    st_done.remove_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "系统主机名已更新生效。",
                                        "System hostname updated.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(true) => {
                                    st_done.remove_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "已取消管理员鉴权，系统主机名保持不变。",
                                        "Polkit authorization cancelled; hostname unchanged.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(false) => {
                                    st_done.add_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "更改系统主机名失败，请检查系统服务或权限设置。",
                                        "Failed updating system hostname.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    tz_card
}
