//! Card `"kdl-snapshots"`: KDL snapshot creation, restoration, deletion, and factory reset host.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{
    UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy,
};
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigSnapshotMeta, NiriAction, state_root_dir};

use super::super::ConfigsAuditHooks;
use super::factory_reset::append_factory_reset_section;
use crate::domains::{
    DomainCoordinator, build_list, build_section_card, clear_box_children, confirm_destructive,
    configure_ellipsize, make_pill_button,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

const INITIAL_SNAPSHOT_CAP: usize = 12;
pub(super) const INITIAL_BACKUP_CAP: usize = 40;
pub(super) const MAX_FETCH_BACKUPS: usize = 1000;

/// Strict local snapshot deletion guard (kept inside `configs_audit` until `niridesk-sys`
/// exposes `NiriSnapshotManager::delete_snapshot`). Rejects symlinks, traversal, wrong parent
/// directories, and mismatched folder names before calling `remove_dir_all`.
pub(super) fn validate_and_delete_snapshot_dir(
    state_root: &Path,
    snapshot_id: &str,
    snapshot_dir: &Path,
) -> Result<(), String> {
    if snapshot_id.is_empty()
        || snapshot_id == "."
        || snapshot_id == ".."
        || snapshot_id.contains('/')
        || snapshot_id.contains('\\')
        || snapshot_id.contains('\0')
        || snapshot_id.contains("..")
    {
        return Err("invalid snapshot identifier".to_string());
    }
    let meta = std::fs::symlink_metadata(snapshot_dir)
        .map_err(|e| format!("snapshot path inaccessible: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("refusing to delete symlink or non-directory snapshot".to_string());
    }
    let canon_state = std::fs::canonicalize(state_root)
        .map_err(|e| format!("state root unavailable: {e}"))?;
    let expected_parent = std::fs::canonicalize(canon_state.join("recovery-snapshots"))
        .map_err(|e| format!("recovery-snapshots dir unavailable: {e}"))?;
    let canon_dir = std::fs::canonicalize(snapshot_dir)
        .map_err(|e| format!("snapshot dir canonicalization failed: {e}"))?;
    if canon_dir.parent() != Some(expected_parent.as_path())
        || canon_dir.file_name().and_then(|s| s.to_str()) != Some(snapshot_id)
    {
        return Err("snapshot directory escapes recovery-snapshots root".to_string());
    }
    std::fs::remove_dir_all(&canon_dir).map_err(|e| e.to_string())
}

pub(super) fn format_reload_warning_suffix(reload_err: Option<&str>, loc: UiLocale) -> String {
    match (reload_err, loc) {
        (Some(err), UiLocale::ZhCn) => format!("（但 Niri 重载失败：{err}）"),
        (Some(err), UiLocale::EnUs) => format!(" (but Niri reload failed: {err})"),
        (None, _) => String::new(),
    }
}

pub(in crate::domains::configs_audit) fn localize_snapshot_title(
    snap: &ConfigSnapshotMeta,
    idx: usize,
    loc: UiLocale,
) -> String {
    let clean = snap.label.trim();
    match loc {
        UiLocale::ZhCn => {
            if !clean.is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, clean).is_ok()
            {
                clean.to_string()
            } else {
                format!("配置恢复快照 #{:02}", idx + 1)
            }
        }
        UiLocale::EnUs => {
            if !clean.is_empty()
                && !contains_cjk(clean)
                && validate_single_language_copy(DesignLocale::EnUs, clean).is_ok()
            {
                clean.to_string()
            } else {
                format!("Recovery Snapshot #{:02}", idx + 1)
            }
        }
    }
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
    pub(super) type RebuildSnapsFn = Rc<dyn Fn()>;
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

    let rebuild_snaps_fn: RebuildSnapsFn = {
        let list_w = snaps_list_box;
        let state_ref = Rc::clone(&snaps_state);
        let show_all_r = Rc::clone(&show_all_snaps);
        let busy_r = Rc::clone(&op_busy);
        let entry_w = snap_entry.clone();
        let btn_create_w = btn_create_snap.clone();
        let btn_factory_w = btn_factory.clone();
        let badge_w = snap_count_badge;
        let status_w = snap_status_lbl.clone();
        let rt_base = runtime.clone();
        let hooks_base = hooks.clone();
        let coord_base = coord.clone();
        let slot_weak = weak_rebuild_slot.clone();

        Rc::new(move || {
            clear_box_children(&list_w);
            let ro = rt_base.read_only_mode;
            let is_busy = busy_r.get();
            entry_w.set_sensitive(!ro && !is_busy);
            btn_create_w.set_sensitive(!ro && !is_busy);
            btn_factory_w.set_sensitive(!ro && !is_busy);

            let list = state_ref.borrow().clone();
            if loc.is_zh() {
                badge_w.set_text(&format!("{} 份快照", list.len()));
            } else {
                badge_w.set_text(&format!("{} Snapshots", list.len()));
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
            let busy_tip = tr(loc, "正在执行另一项快照操作，请稍候", "Another snapshot operation is in progress");

            let snaps_list = build_list();
            for (idx, snap) in list.iter().take(display_cap).enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);

                let disp_title = localize_snapshot_title(snap, idx, loc);
                let t_lbl = gtk4::Label::new(Some(&disp_title));
                t_lbl.add_css_class("nd-row-title");
                t_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&t_lbl, 44);

                let ts_secs = (snap.created_at_ms / 1000) as i64;
                let ts_txt = glib::DateTime::from_unix_local(ts_secs)
                    .ok()
                    .and_then(|dt| dt.format("%Y-%m-%d %H:%M").ok())
                    .map(|g| g.to_string())
                    .unwrap_or_default();

                let meta_txt = match (loc.is_zh(), ts_txt.is_empty()) {
                    (true, false) => format!("{ts_txt} · 包含 {} 个 .kdl 模块文件", snap.file_count),
                    (true, true) => format!("包含 {} 个 .kdl 模块文件", snap.file_count),
                    (false, false) => format!("{ts_txt} · {} .kdl module files", snap.file_count),
                    (false, true) => format!("{} .kdl module files", snap.file_count),
                };
                let m_lbl = gtk4::Label::new(Some(&meta_txt));
                m_lbl.add_css_class("nd-caption");
                m_lbl.add_css_class("nd-tabular");
                m_lbl.set_halign(gtk4::Align::Start);

                col.append(&t_lbl);
                col.append(&m_lbl);

                let btn_restore =
                    make_pill_button(tr(loc, "校验并恢复", "Validate & Restore"), false);
                let restore_a11y = if loc.is_zh() {
                    format!("校验并恢复快照 {disp_title}")
                } else {
                    format!("Validate and restore snapshot {disp_title}")
                };
                btn_restore.update_property(&[gtk4::accessible::Property::Label(&restore_a11y)]);
                if ro {
                    btn_restore.set_sensitive(false);
                    btn_restore.set_tooltip_text(Some(ro_tip));
                } else if is_busy {
                    btn_restore.set_sensitive(false);
                    btn_restore.set_tooltip_text(Some(busy_tip));
                } else {
                    let snap_id = snap.id.clone();
                    let rt_r = rt_base.clone();
                    let status_r = status_w.clone();
                    let hooks_r = hooks_base.clone();
                    let coord_r = coord_base.clone();
                    let busy_act = Rc::clone(&busy_r);
                    let slot_act = slot_weak.clone();
                    let snap_title_confirm = disp_title.clone();
                    btn_restore.connect_clicked(move |btn_clicked| {
                        if rt_r.read_only_mode || busy_act.get() {
                            return;
                        }
                        let rt_c = rt_r.clone();
                        let id_bg = snap_id.clone();
                        let st_done = status_r.clone();
                        let hooks_done = hooks_r.clone();
                        let coord_done = coord_r.clone();
                        let busy_run = Rc::clone(&busy_act);
                        let slot_run = slot_act.clone();

                        let confirm_body = if loc.is_zh() {
                            format!(
                                "确定将整套配置回滚到快照“{snap_title_confirm}”吗？恢复前会自动校验语法。"
                            )
                        } else {
                            format!(
                                "Restore all Niri configuration modules to snapshot \"{snap_title_confirm}\"? Syntax will be validated before overwriting."
                            )
                        };
                        confirm_destructive(
                            Some(btn_clicked),
                            tr(loc, "恢复配置快照", "Restore Snapshot"),
                            &confirm_body,
                            tr(loc, "校验并恢复", "Validate & Restore"),
                            move || {
                                if busy_run.get() {
                                    return;
                                }
                                busy_run.set(true);
                                if let Some(rc) = slot_run.upgrade()
                                    && let Some(ref f) = *rc.borrow()
                                {
                                    f();
                                }
                                st_done.remove_css_class("error");
                                st_done.set_text(tr(
                                    loc,
                                    "正在校验语法并恢复所选快照…",
                                    "Validating syntax and restoring selected snapshot...",
                                ));
                                let mgr = rt_c.snapshot_mgr.clone();
                                let niri_c = rt_c.niri.clone();
                                let st_cb = st_done.clone();
                                let coord_cb = coord_done.clone();
                                let hooks_cb = hooks_done.clone();
                                let busy_cb = Rc::clone(&busy_run);
                                let slot_cb = slot_run.clone();
                                coord_done.spawn_scoped(
                                    &rt_c,
                                    async move {
                                        let res = mgr
                                            .restore_snapshot(&id_bg)
                                            .await
                                            .map_err(|e| e.to_string());
                                        let reload_err = if res.is_ok()
                                            && let Some(client) = niri_c
                                        {
                                            client
                                                .action(NiriAction::LoadConfigFile { path: None })
                                                .await
                                                .err()
                                                .map(|e| e.to_string())
                                        } else {
                                            None
                                        };
                                        (res, reload_err)
                                    },
                                    move |(res, reload_err)| {
                                        busy_cb.set(false);
                                        if let Some(rc) = slot_cb.upgrade()
                                            && let Some(ref f) = *rc.borrow()
                                        {
                                            f();
                                        }
                                        match res {
                                            Ok(count) => {
                                                hooks_cb.trigger_reload_active_editor();
                                                let suffix = format_reload_warning_suffix(
                                                    reload_err.as_deref(),
                                                    loc,
                                                );
                                                if reload_err.is_some() {
                                                    st_cb.add_css_class("error");
                                                } else {
                                                    st_cb.remove_css_class("error");
                                                }
                                                let msg = if loc.is_zh() {
                                                    format!(
                                                        "已通过校验并成功恢复 {count} 个 .kdl 模块文件{suffix}。"
                                                    )
                                                } else {
                                                    format!(
                                                        "Validated and restored {count} .kdl module files{suffix}."
                                                    )
                                                };
                                                st_cb.set_text(&msg);
                                                coord_cb.toast(&msg);
                                            }
                                            Err(err) => {
                                                st_cb.add_css_class("error");
                                                let msg = match loc {
                                                    UiLocale::ZhCn => {
                                                        format!("快照恢复失败：{err}")
                                                    }
                                                    UiLocale::EnUs => {
                                                        format!("Snapshot restore failed: {err}")
                                                    }
                                                };
                                                st_cb.set_text(&msg);
                                                coord_cb.toast(&msg);
                                            }
                                        }
                                    },
                                );
                            },
                        );
                    });
                }

                let btn_del_snap = make_pill_button(tr(loc, "删除", "Delete"), false);
                btn_del_snap.add_css_class("nd-action-danger");
                let del_a11y = if loc.is_zh() {
                    format!("删除配置快照 {disp_title}")
                } else {
                    format!("Delete snapshot {disp_title}")
                };
                btn_del_snap.update_property(&[gtk4::accessible::Property::Label(&del_a11y)]);
                if ro {
                    btn_del_snap.set_sensitive(false);
                    btn_del_snap.set_tooltip_text(Some(ro_tip));
                } else if is_busy {
                    btn_del_snap.set_sensitive(false);
                    btn_del_snap.set_tooltip_text(Some(busy_tip));
                } else {
                    let del_id = snap.id.clone();
                    let del_dir = snap.snapshot_dir.clone();
                    let del_title = disp_title.clone();
                    let rt_d = rt_base.clone();
                    let st_d = status_w.clone();
                    let list_d = Rc::clone(&state_ref);
                    let slot_d = slot_weak.clone();
                    let busy_d = Rc::clone(&busy_r);
                    let coord_d = coord_base.clone();
                    btn_del_snap.connect_clicked(move |btn_clicked| {
                        if rt_d.read_only_mode || busy_d.get() {
                            return;
                        }
                        let rt_c = rt_d.clone();
                        let st_done = st_d.clone();
                        let list_done = Rc::clone(&list_d);
                        let slot_done = slot_d.clone();
                        let busy_run = Rc::clone(&busy_d);
                        let coord_done = coord_d.clone();
                        let id_bg = del_id.clone();
                        let dir_bg = del_dir.clone();
                        let confirm_body = if loc.is_zh() {
                            format!("确定永久删除配置快照“{del_title}”吗？此操作无法撤销。")
                        } else {
                            format!(
                                "Permanently delete snapshot \"{del_title}\"? This cannot be undone."
                            )
                        };
                        confirm_destructive(
                            Some(btn_clicked),
                            tr(loc, "删除配置快照", "Delete Snapshot"),
                            &confirm_body,
                            tr(loc, "确认删除", "Delete Snapshot"),
                            move || {
                                if busy_run.get() {
                                    return;
                                }
                                busy_run.set(true);
                                if let Some(rc) = slot_done.upgrade()
                                    && let Some(ref f) = *rc.borrow()
                                {
                                    f();
                                }
                                let mgr = rt_c.snapshot_mgr.clone();
                                let st_cb = st_done.clone();
                                let list_cb = Rc::clone(&list_done);
                                let slot_cb = slot_done.clone();
                                let busy_cb = Rc::clone(&busy_run);
                                let coord_cb = coord_done.clone();
                                coord_done.spawn_scoped(
                                    &rt_c,
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            validate_and_delete_snapshot_dir(
                                                &state_root_dir(),
                                                &id_bg,
                                                &dir_bg,
                                            )?;
                                            mgr.list_snapshots().map_err(|e| e.to_string())
                                        })
                                        .await
                                        .map_err(|e| e.to_string())?
                                    },
                                    move |res| {
                                        busy_cb.set(false);
                                        match res {
                                            Ok(updated) => {
                                                *list_cb.borrow_mut() = updated;
                                                if let Some(rc) = slot_cb.upgrade()
                                                    && let Some(ref f) = *rc.borrow()
                                                {
                                                    f();
                                                }
                                                st_cb.remove_css_class("error");
                                                let msg = tr(
                                                    loc,
                                                    "已删除所选配置快照。",
                                                    "Deleted selected configuration snapshot.",
                                                );
                                                st_cb.set_text(msg);
                                                coord_cb.toast(msg);
                                            }
                                            Err(err) => {
                                                if let Some(rc) = slot_cb.upgrade()
                                                    && let Some(ref f) = *rc.borrow()
                                                {
                                                    f();
                                                }
                                                st_cb.add_css_class("error");
                                                let msg = match loc {
                                                    UiLocale::ZhCn => {
                                                        format!("删除配置快照失败：{err}")
                                                    }
                                                    UiLocale::EnUs => {
                                                        format!("Failed deleting configuration snapshot: {err}")
                                                    }
                                                };
                                                st_cb.set_text(&msg);
                                                coord_cb.toast(&msg);
                                            }
                                        }
                                    },
                                );
                            },
                        );
                    });
                }

                row.append(&col);
                row.append(&btn_restore);
                row.append(&btn_del_snap);
                snaps_list.append(&row);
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
                    if let Some(rc) = sl.upgrade()
                        && let Some(ref f) = *rc.borrow()
                    {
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
        let btn_cs = btn_create_snap.clone();
        snap_entry.connect_activate(move |_| {
            if btn_cs.is_sensitive() {
                btn_cs.emit_clicked();
            }
        });
    }

    {
        let rt = runtime.clone();
        let entry_w = snap_entry;
        let state_ref = Rc::clone(&snaps_state);
        let rebuild_c = Rc::clone(&rebuild_snaps_fn);
        let busy_cs = Rc::clone(&op_busy);
        let status_w = snap_status_lbl.clone();
        let btn_cs = btn_create_snap;
        let coord_cs = coord.clone();

        btn_cs.connect_clicked(move |btn_clicked| {
            if rt.read_only_mode || busy_cs.get() {
                return;
            }
            let raw_lbl = entry_w.text().trim().to_string();
            let label = if !raw_lbl.is_empty() {
                raw_lbl
            } else if loc.is_zh() {
                "手动创建快照".to_string()
            } else {
                "Manual Snapshot".to_string()
            };
            busy_cs.set(true);
            rebuild_c();
            btn_clicked.set_label(tr(loc, "创建中…", "Creating…"));
            status_w.remove_css_class("error");

            let mgr = rt.snapshot_mgr.clone();
            let entry_done = entry_w.clone();
            let st_done = Rc::clone(&state_ref);
            let rb_done = Rc::clone(&rebuild_c);
            let busy_done = Rc::clone(&busy_cs);
            let msg_done = status_w.clone();
            let btn_done = btn_clicked.clone();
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
                    btn_done.set_label(tr(loc, "创建配置快照", "Create Snapshot"));
                    match res {
                        Ok((_, updated_list)) => {
                            entry_done.set_text("");
                            *st_done.borrow_mut() = updated_list;
                            rb_done();
                            msg_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "已创建新的配置恢复快照。",
                                "Created new configuration recovery snapshot.",
                            );
                            msg_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            rb_done();
                            msg_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("创建配置快照失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed creating configuration snapshot: {err}")
                                }
                            };
                            msg_done.set_text(&msg);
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
