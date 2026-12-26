//! `"storage-snapper"` card — Btrfs Snapper snapshot timeline and 1-click Polkit snapshot creator.
//!
//! ## Lifecycle & Safety Invariants
//! - `refresh_snapper` and `btn_snap_create` capture **weak** button handles (`downgrade()`) to
//!   eliminate strong GTK widget closure cycles.
//! - User-entered snapshot descriptions pass through [`sanitize_snapshot_description`] to strip
//!   control characters before invoking Polkit.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    BootKernelStatus, SnapperSnapshotEntry, SystemOpsError, create_snapper_snapshot_via_polkit,
    probe_snapper_snapshots,
};

use super::{
    BootStatusCallback, MAX_SNAPSHOT_DESC_CHARS, localize_snapper_type, sanitize_error_text,
    sanitize_snapper_display_field, sanitize_snapshot_description,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    configure_ellipsize, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

/// Build `"storage-snapper"` (Btrfs Snapper Snapshot Overview + 1-Click Polkit Create) and return
/// `(card, on_boot_status_hook)` so `"boot-kernels"` enables/disables creation without re-probing.
pub(in super::super) fn build_snapper_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, BootStatusCallback) {
    let (snap_card, snap_actions, snap_body) = build_section_card(
        tr(loc, "Btrfs 系统快照与一键创建", "Btrfs Snapper Snapshots"),
        Some(tr(
            loc,
            "检索最近的系统与主目录 Btrfs 快照记录，并在变更前一键创建带描述的新快照恢复点。",
            "Browse recent Snapper Btrfs restore points across root and home subvolumes and create snapshots with one click.",
        )),
    );

    let snap_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    snap_badge.add_css_class("nd-badge");
    snap_badge.add_css_class("nd-tabular");
    let btn_snap_refresh = gtk4::Button::with_label(tr(loc, "刷新快照", "Refresh"));
    btn_snap_refresh.add_css_class("nd-pill-btn");
    set_pointer(&btn_snap_refresh);
    snap_actions.append(&snap_badge);
    snap_actions.append(&btn_snap_refresh);

    let snap_create_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    snap_create_pane.add_css_class("nd-inset");
    let snap_create_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    snap_create_row.set_hexpand(true);

    let snap_cfg_dd = gtk4::DropDown::from_strings(&["root"]);
    snap_cfg_dd.add_css_class("nd-user-content");
    snap_cfg_dd.set_visible(false);
    set_pointer(&snap_cfg_dd);
    snap_cfg_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "Snapper 子卷配置",
        "Snapper configuration",
    ))]);
    snap_cfg_dd.set_tooltip_text(Some(tr(
        loc,
        "选择要创建快照的 Snapper 子卷配置",
        "Select the Snapper subvolume configuration",
    )));

    let snap_desc_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入本次快照说明（留空则使用默认说明）",
            "Snapshot description (optional)",
        ))
        .hexpand(true)
        .sensitive(false)
        .build();
    snap_desc_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "快照描述信息",
        "Snapshot description",
    ))]);

    let btn_snap_create =
        gtk4::Button::with_label(tr(loc, "立即创建系统快照", "Create Snapshot Now"));
    btn_snap_create.add_css_class("nd-action-primary");
    btn_snap_create.set_sensitive(false);
    set_pointer(&btn_snap_create);

    let snap_create_status = gtk4::Label::new(Some(tr(
        loc,
        "正在检测 Snapper 配置可用性…",
        "Checking Snapper configuration availability...",
    )));
    snap_create_status.add_css_class("nd-caption");
    snap_create_status.set_halign(gtk4::Align::Start);
    snap_create_status.set_xalign(0.0);
    snap_create_status.set_wrap(true);

    snap_create_row.append(&snap_cfg_dd);
    snap_create_row.append(&snap_desc_entry);
    snap_create_row.append(&btn_snap_create);
    snap_create_pane.append(&snap_create_row);
    snap_create_pane.append(&snap_create_status);
    snap_body.append(&snap_create_pane);

    let snap_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let snap_init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台读取 Btrfs 快照时间线…",
        "Probing Btrfs snapshot timeline in the background...",
    )));
    snap_init_lbl.add_css_class("nd-caption");
    snap_init_lbl.set_halign(gtk4::Align::Start);
    snap_list_box.append(&snap_init_lbl);
    snap_body.append(&snap_list_box);

    let snapper_configs_state: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let on_boot_status_for_snapper: Rc<dyn Fn(&BootKernelStatus)> = {
        let cfgs_ref = Rc::clone(&snapper_configs_state);
        let dd_w = snap_cfg_dd.downgrade();
        let entry_w = snap_desc_entry.downgrade();
        let btn_w = btn_snap_create.downgrade();
        let st_w = snap_create_status.downgrade();
        let ro = runtime.read_only_mode;

        Rc::new(move |boot: &BootKernelStatus| {
            *cfgs_ref.borrow_mut() = boot.snapper_configs.clone();
            let (Some(dd), Some(entry), Some(btn), Some(st)) =
                (dd_w.upgrade(), entry_w.upgrade(), btn_w.upgrade(), st_w.upgrade())
            else {
                return;
            };
            if boot.snapper_configs.is_empty() {
                dd.set_visible(false);
                entry.set_sensitive(false);
                btn.set_sensitive(false);
                let tip = tr(
                    loc,
                    "未检测到可用的 Snapper 配置，已安全禁用快照创建。",
                    "Snapper is not configured on this system; snapshot creation is disabled.",
                );
                btn.set_tooltip_text(Some(tip));
                st.set_text(tip);
            } else {
                let items: Vec<&str> = boot.snapper_configs.iter().map(String::as_str).collect();
                let model = gtk4::StringList::new(&items);
                dd.set_model(Some(&model));
                dd.set_selected(0);
                dd.set_visible(boot.snapper_configs.len() > 1);
                if ro {
                    entry.set_sensitive(false);
                    btn.set_sensitive(false);
                    btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                    st.set_text(tr(loc, "只读预览模式", "Read-only preview"));
                } else {
                    entry.set_sensitive(true);
                    btn.set_sensitive(true);
                    btn.set_tooltip_text(Some(tr(
                        loc,
                        "通过 Polkit 鉴权立即创建一份新的 Snapper 系统快照",
                        "Create a new Snapper snapshot via Polkit authentication",
                    )));
                    st.set_text(tr(
                        loc,
                        "创建快照将弹出 Polkit 管理员鉴权窗口，完成后自动刷新下方快照列表。",
                        "Creating a snapshot requests Polkit authentication and refreshes the timeline below.",
                    ));
                }
            }
        })
    };

    let refresh_snapper: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let list_w = snap_list_box.downgrade();
        let badge_w = snap_badge.downgrade();
        let btn_rf_weak = btn_snap_refresh.downgrade();
        Rc::new(move || {
            if let Some(b) = btn_rf_weak.upgrade() {
                b.set_sensitive(false);
            }
            let btn_done_weak = btn_rf_weak.clone();
            let list_done_w = list_w.clone();
            let badge_done_w = badge_w.clone();
            coord_c.spawn_scoped(&rt, probe_snapper_snapshots(12), move |snaps| {
                if let Some(b) = btn_done_weak.upgrade() {
                    b.set_sensitive(true);
                }
                if let (Some(list_done), Some(badge_done)) =
                    (list_done_w.upgrade(), badge_done_w.upgrade())
                {
                    populate_snapper_ui(&list_done, &badge_done, &snaps, loc);
                }
            });
        })
    };
    refresh_snapper();
    {
        let ref_snap = Rc::clone(&refresh_snapper);
        btn_snap_refresh.connect_clicked(move |_| ref_snap());
    }
    {
        let btn_act_w = btn_snap_create.downgrade();
        snap_desc_entry.connect_activate(move |_| {
            if let Some(btn_act) = btn_act_w.upgrade()
                && btn_act.is_sensitive()
            {
                btn_act.emit_clicked();
            }
        });
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let cfgs_ref = Rc::clone(&snapper_configs_state);
        let dd_w = snap_cfg_dd.downgrade();
        let entry_w = snap_desc_entry.downgrade();
        let st_w = snap_create_status.downgrade();
        let ref_snap = Rc::clone(&refresh_snapper);

        btn_snap_create.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let (Some(dd), Some(entry)) = (dd_w.upgrade(), entry_w.upgrade()) else {
                return;
            };
            let cfg_name = {
                let cfgs = cfgs_ref.borrow();
                if cfgs.is_empty() {
                    return;
                }
                let sel_idx = dd.selected() as usize;
                cfgs.get(sel_idx)
                    .or_else(|| cfgs.first())
                    .cloned()
                    .unwrap_or_else(|| "root".to_string())
            };
            let desc = sanitize_snapshot_description(&entry.text(), loc);

            btn.set_sensitive(false);
            entry.set_sensitive(false);
            if let Some(st) = st_w.upgrade() {
                st.remove_css_class("error");
                st.set_text(tr(
                    loc,
                    "正在请求 Polkit 鉴权并创建系统快照…",
                    "Requesting Polkit authentication to create snapshot...",
                ));
            }

            let btn_done_weak = btn.downgrade();
            let entry_done_w = entry_w.clone();
            let st_done_w = st_w.clone();
            let rt_done = rt.clone();
            let cfgs_done = Rc::clone(&cfgs_ref);
            let coord_done = coord_c.clone();
            let ref_done = Rc::clone(&ref_snap);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        create_snapper_snapshot_via_polkit(&cfg_name, &desc).map_err(|e| {
                            (
                                matches!(e, SystemOpsError::PermissionDenied(_)),
                                e.to_string(),
                            )
                        })
                    })
                    .await
                    .unwrap_or_else(|e| Err((false, e.to_string())))
                },
                move |res| {
                    let can_create = !rt_done.read_only_mode && !cfgs_done.borrow().is_empty();
                    if let Some(b) = btn_done_weak.upgrade() {
                        b.set_sensitive(can_create);
                    }
                    let entry_opt = entry_done_w.upgrade();
                    if let Some(ref e) = entry_opt {
                        e.set_sensitive(can_create);
                    }
                    match res {
                        Ok(num) => {
                            if let Some(e) = entry_opt {
                                e.set_text("");
                            }
                            let msg = match loc {
                                UiLocale::ZhCn => format!("已成功创建 Snapper 快照 #{num}"),
                                UiLocale::EnUs => format!("Created Snapper snapshot #{num}"),
                            };
                            if let Some(st) = st_done_w.upgrade() {
                                st.remove_css_class("error");
                                st.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                            ref_done();
                        }
                        Err((true, _)) => {
                            let msg = tr(
                                loc,
                                "已取消管理员鉴权，未创建系统快照。",
                                "Polkit authorization cancelled; no snapshot created.",
                            );
                            if let Some(st) = st_done_w.upgrade() {
                                st.remove_css_class("error");
                                st.set_text(msg);
                            }
                            coord_done.toast(msg);
                        }
                        Err((false, err)) => {
                            let err_disp = sanitize_error_text(&err);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("创建系统快照失败：{err_disp}"),
                                UiLocale::EnUs => format!("Failed creating snapshot: {err_disp}"),
                            };
                            if let Some(st) = st_done_w.upgrade() {
                                st.add_css_class("error");
                                st.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    (snap_card, on_boot_status_for_snapper)
}

fn populate_snapper_ui(
    container: &gtk4::Box,
    badge: &gtk4::Label,
    snapshots: &[SnapperSnapshotEntry],
    locale: UiLocale,
) {
    clear_box_children(container);

    if snapshots.is_empty() {
        set_badge_state(badge, BadgeKind::Neutral, tr(locale, "未启用", "None"));
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "当前未检测到可读的系统快照（非 Btrfs 分区或权限受限时将自动跳过）。",
            "No readable Snapper snapshots detected (skipped cleanly on ext4/non-Btrfs systems or restricted permissions).",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        container.append(&empty);
        return;
    }

    let badge_txt = match locale {
        UiLocale::ZhCn => format!("{} 条快照", snapshots.len()),
        UiLocale::EnUs => format!("{} Snapshots", snapshots.len()),
    };
    set_badge_state(badge, BadgeKind::Ok, &badge_txt);

    let snaps_list = build_list();
    for snap in snapshots {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let id_lbl = gtk4::Label::new(Some(&format!("#{}", snap.id)));
        id_lbl.add_css_class("nd-badge");
        id_lbl.add_css_class("nd-badge-accent");
        id_lbl.add_css_class("nd-tabular");
        id_lbl.add_css_class("nd-user-content");

        let cfg_disp = sanitize_snapper_display_field(&snap.config, 64);
        let cfg_lbl = gtk4::Label::new(Some(&cfg_disp));
        cfg_lbl.add_css_class("nd-badge");
        cfg_lbl.add_css_class("nd-user-content");

        let type_lbl = gtk4::Label::new(Some(localize_snapper_type(&snap.snap_type, locale)));
        type_lbl.add_css_class("nd-badge");

        let desc_txt = sanitize_snapper_display_field(&snap.description, MAX_SNAPSHOT_DESC_CHARS);
        let desc_lbl = gtk4::Label::new(Some(&desc_txt));
        desc_lbl.add_css_class("nd-row-title");
        desc_lbl.add_css_class("nd-user-content");
        desc_lbl.set_halign(gtk4::Align::Start);
        desc_lbl.set_hexpand(true);
        desc_lbl.set_tooltip_text(Some(&desc_txt));
        configure_ellipsize(&desc_lbl, 44);

        let date_disp = sanitize_snapper_display_field(&snap.date, 64);
        let date_lbl = gtk4::Label::new(Some(&date_disp));
        date_lbl.add_css_class("nd-metric-sm");
        date_lbl.add_css_class("nd-user-content");

        row.append(&id_lbl);
        row.append(&cfg_lbl);
        row.append(&type_lbl);
        row.append(&desc_lbl);
        row.append(&date_lbl);
        snaps_list.append(&row);
    }
    container.append(&snaps_list);
}
