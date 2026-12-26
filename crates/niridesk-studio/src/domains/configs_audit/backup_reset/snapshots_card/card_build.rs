//! Outer `"kdl-snapshots"` card builder with cycle-free `WeakSnapshotsWidgets`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::ConfigSnapshotMeta;

use super::helpers::{
    INITIAL_SNAPSHOT_CAP, MAX_SNAPSHOT_ERROR_CHARS, sanitize_snapshot_display,
    sanitize_snapshot_label,
};
use super::row_build::{RebuildSnapsFn, SnapshotRowCtx, build_snapshot_row};
use crate::domains::configs_audit::ConfigsAuditHooks;
use crate::domains::configs_audit::backup_reset::factory_reset::append_factory_reset_section;
use crate::domains::{
    DomainCoordinator, build_list, build_section_card, clear_box_children, make_pill_button,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

#[derive(Clone)]
struct WeakSnapshotsWidgets {
    list_box: glib::WeakRef<gtk4::Box>,
    entry: glib::WeakRef<gtk4::Entry>,
    btn_create: glib::WeakRef<gtk4::Button>,
    btn_factory: glib::WeakRef<gtk4::Button>,
    count_badge: glib::WeakRef<gtk4::Label>,
    status_lbl: glib::WeakRef<gtk4::Label>,
}

/// Build Card `"kdl-snapshots"` (KDL Snapshots & Transactional Factory Defaults) for Sub-Tab 4.
pub(in crate::domains::configs_audit) fn build_snapshots_and_factory_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (snap_card, snap_hdr, snap_body) = build_section_card(
        tr(loc, "配置时间点快照与出厂默认恢复", "Config Snapshots & Factory Defaults"),
        Some(tr(
            loc,
            "创建与恢复完整 KDL 模块快照；恢复出厂默认将严格保留显示器分辨率与显卡环境防闪烁参数。",
            "Create and restore full KDL module snapshots; factory reset preserves monitor layout and hardware display stability guards.",
        )),
    );

    let snap_count_init = if loc.is_zh() {
        format!("{} 份快照", initial.snapshots.len())
    } else {
        format!("{} Snapshots", initial.snapshots.len())
    };
    let snap_count_badge = gtk4::Label::new(Some(&snap_count_init));
    snap_count_badge.add_css_class("nd-badge");
    snap_count_badge.add_css_class("nd-tabular");
    snap_hdr.append(&snap_count_badge);

    // Create Snapshot row
    let create_snap_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let snap_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "快照备注名称（如：调整多屏高刷前）",
            "Snapshot label (e.g. Before monitor tuning)",
        ))
        .hexpand(true)
        .build();
    snap_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "快照备注名称",
        "Snapshot label",
    ))]);
    let btn_create_snap = make_pill_button(tr(loc, "创建配置快照", "Create Snapshot"), true);
    if runtime.read_only_mode {
        snap_entry.set_sensitive(false);
        btn_create_snap.set_sensitive(false);
        snap_entry.set_tooltip_text(Some(ro_tip));
        btn_create_snap.set_tooltip_text(Some(ro_tip));
    }
    create_snap_row.append(&snap_entry);
    create_snap_row.append(&btn_create_snap);
    snap_body.append(&create_snap_row);

    let snap_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "恢复任何快照前均会自动执行 Niri 语法完整性校验。",
        "Every snapshot is validated via niri validate before atomic restoration.",
    )));
    snap_status_lbl.add_css_class("nd-caption");
    snap_status_lbl.set_halign(gtk4::Align::Start);
    snap_status_lbl.set_wrap(true);
    snap_status_lbl.set_xalign(0.0);
    snap_body.append(&snap_status_lbl);

    let snaps_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    snaps_list_box.set_hexpand(true);
    snap_body.append(&snaps_list_box);

    let snaps_state: Rc<RefCell<Vec<ConfigSnapshotMeta>>> =
        Rc::new(RefCell::new(initial.snapshots.clone()));
    let show_all_snaps = Rc::new(Cell::new(false));
    let op_busy = Rc::new(Cell::new(false));
    let rebuild_snaps_slot: Rc<RefCell<Option<RebuildSnapsFn>>> = Rc::new(RefCell::new(None));
    let weak_rebuild_slot = Rc::downgrade(&rebuild_snaps_slot);

    let btn_factory = make_pill_button(
        tr(loc, "恢复出厂默认设置", "Restore Factory Defaults"),
        false,
    );
    btn_factory.add_css_class("nd-action-danger");
    if runtime.read_only_mode {
        btn_factory.set_sensitive(false);
        btn_factory.set_tooltip_text(Some(ro_tip));
    }

    let weak_widgets = WeakSnapshotsWidgets {
        list_box: snaps_list_box.downgrade(),
        entry: snap_entry.downgrade(),
        btn_create: btn_create_snap.downgrade(),
        btn_factory: btn_factory.downgrade(),
        count_badge: snap_count_badge.downgrade(),
        status_lbl: snap_status_lbl.downgrade(),
    };

    let rebuild_snaps_fn: RebuildSnapsFn = {
        let ww = weak_widgets.clone();
        let state_ref = Rc::clone(&snaps_state);
        let show_all_r = Rc::clone(&show_all_snaps);
        let busy_r = Rc::clone(&op_busy);
        let rt_base = runtime.clone();
        let hooks_base = hooks.clone();
        let coord_base = coord.clone();
        let slot_weak = weak_rebuild_slot.clone();

        Rc::new(move || {
            let Some(list_w) = ww.list_box.upgrade() else {
                return;
            };
            clear_box_children(&list_w);
            let ro = rt_base.read_only_mode;
            let is_busy = busy_r.get();
            if let Some(entry_w) = ww.entry.upgrade() {
                entry_w.set_sensitive(!ro && !is_busy);
            }
            if let Some(btn_create_w) = ww.btn_create.upgrade() {
                btn_create_w.set_sensitive(!ro && !is_busy);
            }
            if let Some(btn_factory_w) = ww.btn_factory.upgrade() {
                btn_factory_w.set_sensitive(!ro && !is_busy);
            }

            let list = state_ref.borrow().clone();
            if let Some(badge_w) = ww.count_badge.upgrade() {
                if loc.is_zh() {
                    badge_w.set_text(&format!("{} 份快照", list.len()));
                } else {
                    badge_w.set_text(&format!("{} Snapshots", list.len()));
                }
            }

            if list.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前暂无历史配置快照，点击上方按钮即可一键备份整套 KDL 配置。",
                    "No recovery snapshots saved yet. Click Create Snapshot above to capture all KDL modules.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                list_w.append(&empty);
                return;
            }

            let expanded = show_all_r.get();
            let display_cap = if expanded {
                list.len()
            } else {
                INITIAL_SNAPSHOT_CAP
            };
            let busy_tip = tr(
                loc,
                "正在执行另一项快照操作，请稍候",
                "Another snapshot operation is in progress",
            );
            let row_ctx = SnapshotRowCtx {
                runtime: &rt_base,
                coord: &coord_base,
                hooks: &hooks_base,
                state_ref: &state_ref,
                busy_r: &busy_r,
                status_w: &ww.status_lbl,
                slot_weak: &slot_weak,
                loc,
                ro_tip,
                busy_tip,
            };

            let snaps_list = build_list();
            for (idx, snap) in list.iter().take(display_cap).enumerate() {
                snaps_list.append(&build_snapshot_row(snap, idx, &row_ctx));
            }
            list_w.append(&snaps_list);

            if list.len() > INITIAL_SNAPSHOT_CAP {
                let foot = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let note = gtk4::Label::new(Some(&if expanded {
                    if loc.is_zh() {
                        format!("已展开全部 {} 份配置快照。", list.len())
                    } else {
                        format!("Showing all {} snapshots.", list.len())
                    }
                } else if loc.is_zh() {
                    format!(
                        "仅展示最新 {INITIAL_SNAPSHOT_CAP} 份（共 {} 份）。",
                        list.len()
                    )
                } else {
                    format!(
                        "Showing latest {INITIAL_SNAPSHOT_CAP} of {} snapshots.",
                        list.len()
                    )
                }));
                note.add_css_class("nd-caption");
                note.set_hexpand(true);
                note.set_halign(gtk4::Align::Start);
                let toggle_btn = make_pill_button(
                    if expanded {
                        tr(loc, "收起列表", "Show Less")
                    } else {
                        tr(loc, "显示全部", "Show All")
                    },
                    false,
                );
                let sa = Rc::clone(&show_all_r);
                let sl = slot_weak.clone();
                toggle_btn.connect_clicked(move |_| {
                    sa.set(!sa.get());
                    // Clone callback and drop `RefCell` borrow before invoking.
                    let f = sl.upgrade().and_then(|rc| rc.borrow().clone());
                    if let Some(f) = f {
                        f();
                    }
                });
                foot.append(&note);
                foot.append(&toggle_btn);
                list_w.append(&foot);
            }
        })
    };

    *rebuild_snaps_slot.borrow_mut() = Some(Rc::clone(&rebuild_snaps_fn));
    {
        let slot_clear = Rc::clone(&rebuild_snaps_slot);
        snap_card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    rebuild_snaps_fn();

    {
        let btn_cs_w = btn_create_snap.downgrade();
        snap_entry.connect_activate(move |_| {
            if let Some(btn_cs) = btn_cs_w.upgrade()
                && btn_cs.is_sensitive()
            {
                btn_cs.emit_clicked();
            }
        });
    }

    {
        let rt = runtime.clone();
        let ww = weak_widgets;
        let state_ref = Rc::clone(&snaps_state);
        let rebuild_c = Rc::clone(&rebuild_snaps_fn);
        let busy_cs = Rc::clone(&op_busy);
        let coord_cs = coord.clone();

        btn_create_snap.connect_clicked(move |btn_clicked| {
            if rt.read_only_mode || busy_cs.get() {
                return;
            }
            let raw_lbl = ww
                .entry
                .upgrade()
                .map(|e| e.text().to_string())
                .unwrap_or_default();
            let label = sanitize_snapshot_label(&raw_lbl, loc);
            busy_cs.set(true);
            rebuild_c();
            btn_clicked.set_label(tr(loc, "创建中…", "Creating…"));
            if let Some(st) = ww.status_lbl.upgrade() {
                st.remove_css_class("error");
            }

            let mgr = rt.snapshot_mgr.clone();
            let ww_done = ww.clone();
            let st_done = Rc::clone(&state_ref);
            let rb_done = Rc::clone(&rebuild_c);
            let busy_done = Rc::clone(&busy_cs);
            let btn_w = btn_clicked.downgrade();
            let coord_done = coord_cs.clone();

            coord_cs.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        let created = mgr.create_snapshot(&label).map_err(|e| e.to_string())?;
                        let list = mgr.list_snapshots().map_err(|e| e.to_string())?;
                        Ok::<_, String>((created, list))
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    busy_done.set(false);
                    if let Some(btn_done) = btn_w.upgrade() {
                        btn_done.set_label(tr(loc, "创建配置快照", "Create Snapshot"));
                    }
                    match res {
                        Ok((_, updated_list)) => {
                            if let Some(entry_done) = ww_done.entry.upgrade() {
                                entry_done.set_text("");
                            }
                            *st_done.borrow_mut() = updated_list;
                            rb_done();
                            let msg = tr(
                                loc,
                                "已创建新的配置恢复快照。",
                                "Created new configuration recovery snapshot.",
                            );
                            if let Some(msg_done) = ww_done.status_lbl.upgrade() {
                                msg_done.remove_css_class("error");
                                msg_done.remove_css_class("nd-user-content");
                                msg_done.set_text(msg);
                            }
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            rb_done();
                            let safe_err =
                                sanitize_snapshot_display(&err, MAX_SNAPSHOT_ERROR_CHARS);
                            let msg = match (safe_err.is_empty(), loc) {
                                (true, UiLocale::ZhCn) => "创建配置快照失败。".to_string(),
                                (true, UiLocale::EnUs) => {
                                    "Failed creating configuration snapshot.".to_string()
                                }
                                (false, UiLocale::ZhCn) => format!("创建配置快照失败：{safe_err}"),
                                (false, UiLocale::EnUs) => {
                                    format!("Failed creating configuration snapshot: {safe_err}")
                                }
                            };
                            if let Some(msg_done) = ww_done.status_lbl.upgrade() {
                                msg_done.add_css_class("error");
                                msg_done.add_css_class("nd-user-content");
                                msg_done.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    append_factory_reset_section(
        runtime,
        coord,
        hooks,
        &snap_body,
        &snap_status_lbl,
        &btn_factory,
        &snaps_state,
        &op_busy,
        &rebuild_snaps_fn,
        loc,
    );

    snap_card
}
