//! Individual snapshot row construction with `glib::WeakRef` status handles.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigSnapshotMeta, NiriAction, state_root_dir};

use super::helpers::{
    MAX_SNAPSHOT_ERROR_CHARS, format_reload_warning_suffix, localize_snapshot_title,
    sanitize_snapshot_display, validate_and_delete_snapshot_dir,
};
use crate::domains::configs_audit::ConfigsAuditHooks;
use crate::domains::{DomainCoordinator, confirm_destructive, configure_ellipsize, make_pill_button};
use crate::runtime::StudioRuntime;

pub(super) type RebuildSnapsFn = Rc<dyn Fn()>;
pub(super) type RebuildSnapsSlotWeak = Weak<RefCell<Option<RebuildSnapsFn>>>;

pub(super) struct SnapshotRowCtx<'a> {
    pub(super) runtime: &'a StudioRuntime,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) hooks: &'a ConfigsAuditHooks,
    pub(super) state_ref: &'a Rc<RefCell<Vec<ConfigSnapshotMeta>>>,
    pub(super) busy_r: &'a Rc<Cell<bool>>,
    pub(super) status_w: &'a glib::WeakRef<gtk4::Label>,
    pub(super) slot_weak: &'a RebuildSnapsSlotWeak,
    pub(super) loc: UiLocale,
    pub(super) ro_tip: &'a str,
    pub(super) busy_tip: &'a str,
}

fn set_status_weak(status_w: &glib::WeakRef<gtk4::Label>, text: &str, is_error: bool) {
    if let Some(st) = status_w.upgrade() {
        if is_error {
            st.add_css_class("error");
            st.add_css_class("nd-user-content");
        } else {
            st.remove_css_class("error");
            st.remove_css_class("nd-user-content");
        }
        st.set_text(text);
    }
}

pub(super) fn build_snapshot_row(
    snap: &ConfigSnapshotMeta,
    idx: usize,
    ctx: &SnapshotRowCtx<'_>,
) -> gtk4::Box {
    let loc = ctx.loc;
    let ro = ctx.runtime.read_only_mode;
    let is_busy = ctx.busy_r.get();

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-row");
    row.add_css_class("compact");
    row.set_hexpand(true);

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_hexpand(true);

    let disp_title = localize_snapshot_title(snap, idx, loc);
    let t_lbl = gtk4::Label::new(Some(&disp_title));
    t_lbl.add_css_class("nd-row-title");
    t_lbl.add_css_class("nd-user-content");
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

    let btn_restore = make_pill_button(tr(loc, "校验并恢复", "Validate & Restore"), false);
    let restore_a11y = if loc.is_zh() {
        format!("校验并恢复快照 {disp_title}")
    } else {
        format!("Validate and restore snapshot {disp_title}")
    };
    btn_restore.update_property(&[gtk4::accessible::Property::Label(&restore_a11y)]);
    if ro {
        btn_restore.set_sensitive(false);
        btn_restore.set_tooltip_text(Some(ctx.ro_tip));
    } else if is_busy {
        btn_restore.set_sensitive(false);
        btn_restore.set_tooltip_text(Some(ctx.busy_tip));
    } else {
        let snap_id = snap.id.clone();
        let rt_r = ctx.runtime.clone();
        let status_r = ctx.status_w.clone();
        let hooks_r = ctx.hooks.clone();
        let coord_r = ctx.coord.clone();
        let busy_act = Rc::clone(ctx.busy_r);
        let slot_act = ctx.slot_weak.clone();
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
                    set_status_weak(
                        &st_done,
                        tr(
                            loc,
                            "正在校验语法并恢复所选快照…",
                            "Validating syntax and restoring selected snapshot...",
                        ),
                        false,
                    );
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
                                    let suffix =
                                        format_reload_warning_suffix(reload_err.as_deref(), loc);
                                    let msg = if loc.is_zh() {
                                        format!(
                                            "已通过校验并成功恢复 {count} 个 .kdl 模块文件{suffix}。"
                                        )
                                    } else {
                                        format!(
                                            "Validated and restored {count} .kdl module files{suffix}."
                                        )
                                    };
                                    set_status_weak(&st_cb, &msg, reload_err.is_some());
                                    coord_cb.toast(&msg);
                                }
                                Err(err) => {
                                    let safe_err =
                                        sanitize_snapshot_display(&err, MAX_SNAPSHOT_ERROR_CHARS);
                                    let msg = match (safe_err.is_empty(), loc) {
                                        (true, UiLocale::ZhCn) => "快照恢复失败。".to_string(),
                                        (true, UiLocale::EnUs) => {
                                            "Snapshot restore failed.".to_string()
                                        }
                                        (false, UiLocale::ZhCn) => {
                                            format!("快照恢复失败：{safe_err}")
                                        }
                                        (false, UiLocale::EnUs) => {
                                            format!("Snapshot restore failed: {safe_err}")
                                        }
                                    };
                                    set_status_weak(&st_cb, &msg, true);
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
        btn_del_snap.set_tooltip_text(Some(ctx.ro_tip));
    } else if is_busy {
        btn_del_snap.set_sensitive(false);
        btn_del_snap.set_tooltip_text(Some(ctx.busy_tip));
    } else {
        let del_id = snap.id.clone();
        let del_dir = snap.snapshot_dir.clone();
        let del_title = disp_title.clone();
        let rt_d = ctx.runtime.clone();
        let st_d = ctx.status_w.clone();
        let list_d = Rc::clone(ctx.state_ref);
        let slot_d = ctx.slot_weak.clone();
        let busy_d = Rc::clone(ctx.busy_r);
        let coord_d = ctx.coord.clone();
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
                format!("Permanently delete snapshot \"{del_title}\"? This cannot be undone.")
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
                                    let msg = tr(
                                        loc,
                                        "已删除所选配置快照。",
                                        "Deleted selected configuration snapshot.",
                                    );
                                    set_status_weak(&st_cb, msg, false);
                                    coord_cb.toast(msg);
                                }
                                Err(err) => {
                                    if let Some(rc) = slot_cb.upgrade()
                                        && let Some(ref f) = *rc.borrow()
                                    {
                                        f();
                                    }
                                    let safe_err =
                                        sanitize_snapshot_display(&err, MAX_SNAPSHOT_ERROR_CHARS);
                                    let msg = match (safe_err.is_empty(), loc) {
                                        (true, UiLocale::ZhCn) => "删除配置快照失败。".to_string(),
                                        (true, UiLocale::EnUs) => {
                                            "Failed deleting configuration snapshot.".to_string()
                                        }
                                        (false, UiLocale::ZhCn) => {
                                            format!("删除配置快照失败：{safe_err}")
                                        }
                                        (false, UiLocale::EnUs) => {
                                            format!(
                                                "Failed deleting configuration snapshot: {safe_err}"
                                            )
                                        }
                                    };
                                    set_status_weak(&st_cb, &msg, true);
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
    row
}
