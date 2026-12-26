//! Per-item row builder for `"config-backups-history"` with WeakRef-only preview/delete callbacks.
//!
//! - **Owns**: building one compact backup archive row (`spec_id`, `backup_id`, timestamp/size,
//!   async read-only preview button, and confirmed delete button).
//! - **Does NOT own**: outer card layout, directory scanning, or preview panel construction
//!   (`card_build.rs`).
//! - **Cycle-free invariant**: Async completion callbacks upgrade `WeakBackupWidgets` and
//!   `WeakBoolTriggerSlot` on demand so destroying the card drops every widget immediately.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    StoredConfigBackupItem, delete_stored_config_backup, read_stored_config_backup,
};

use super::card_build::WeakBackupWidgets;
use super::helpers::{
    format_backup_delete_a11y, format_backup_delete_confirm_body, format_backup_delete_error,
    format_backup_meta, format_backup_preview_a11y, format_backup_preview_error,
};
use crate::domains::{
    DomainCoordinator, confirm_destructive, configure_ellipsize, make_pill_button,
};
use crate::runtime::StudioRuntime;

type WeakBoolTriggerSlot = Weak<RefCell<Option<Rc<dyn Fn(bool)>>>>;

/// Shared context passed to every row rendered by [`build_backup_row`].
#[derive(Clone)]
pub(super) struct BackupRowCtx {
    pub(super) rt: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) widgets: WeakBackupWidgets,
    pub(super) trig_weak: WeakBoolTriggerSlot,
    pub(super) loc: UiLocale,
    pub(super) ro_tip: &'static str,
}

/// Build a single row widget representing one `.bak` archive entry.
pub(super) fn build_backup_row(item: &StoredConfigBackupItem, ctx: &BackupRowCtx) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-row");
    row.add_css_class("compact");
    row.set_hexpand(true);

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_hexpand(true);

    let title_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let spec_lbl = gtk4::Label::new(Some(&item.spec_id));
    spec_lbl.add_css_class("nd-row-title");
    spec_lbl.add_css_class("nd-user-content");
    spec_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&spec_lbl, 34);
    let id_lbl = gtk4::Label::new(Some(&item.backup_id));
    id_lbl.add_css_class("nd-badge");
    id_lbl.add_css_class("nd-user-content");
    title_line.append(&spec_lbl);
    title_line.append(&id_lbl);
    col.append(&title_line);

    let meta_txt = format_backup_meta(item.created_at_ms, item.byte_len);
    let meta_lbl = gtk4::Label::new(Some(&meta_txt));
    meta_lbl.add_css_class("nd-caption");
    meta_lbl.add_css_class("nd-tabular");
    meta_lbl.set_halign(gtk4::Align::Start);
    col.append(&meta_lbl);

    let full_label = format!("{}/{}", item.spec_id, item.backup_id);
    let btn_prev = wire_preview_button(item, &full_label, ctx);
    let btn_del = wire_delete_button(item, &full_label, ctx);

    row.append(&col);
    row.append(&btn_prev);
    row.append(&btn_del);
    row
}

fn wire_preview_button(
    item: &StoredConfigBackupItem,
    full_label: &str,
    ctx: &BackupRowCtx,
) -> gtk4::Button {
    let loc = ctx.loc;
    let btn_prev = make_pill_button(tr(loc, "预览内容", "Preview"), false);
    let prev_a11y = format_backup_preview_a11y(full_label, loc);
    btn_prev.update_property(&[gtk4::accessible::Property::Label(&prev_a11y)]);

    let p_bg = item.backup_path.clone();
    let label_txt = full_label.to_string();
    let rt_p = ctx.rt.clone();
    let coord_p = ctx.coord.clone();
    let widgets_p = ctx.widgets.clone();
    btn_prev.connect_clicked(move |_| {
        let path_c = p_bg.clone();
        let lbl_c = label_txt.clone();
        let widgets_d = widgets_p.clone();
        let coord_d = coord_p.clone();
        coord_p.spawn_scoped(
            &rt_p,
            async move {
                tokio::task::spawn_blocking(move || {
                    read_stored_config_backup(&path_c).map_err(|e| e.to_string())
                })
                .await
                .map_err(|e| e.to_string())?
            },
            move |res| match res {
                Ok(content) => {
                    if let (Some(pp), Some(ppl), Some(ppb)) = (
                        widgets_d.preview_panel.upgrade(),
                        widgets_d.prev_path_lbl.upgrade(),
                        widgets_d.prev_buf.upgrade(),
                    ) {
                        ppl.set_text(&lbl_c);
                        ppb.set_text(&content);
                        pp.set_visible(true);
                    }
                }
                Err(err) => {
                    coord_d.toast(&format_backup_preview_error(&err, loc));
                }
            },
        );
    });
    btn_prev
}

fn wire_delete_button(
    item: &StoredConfigBackupItem,
    full_label: &str,
    ctx: &BackupRowCtx,
) -> gtk4::Button {
    let loc = ctx.loc;
    let btn_del = make_pill_button(tr(loc, "删除", "Delete"), false);
    btn_del.add_css_class("nd-action-danger");
    let del_a11y = format_backup_delete_a11y(full_label, loc);
    btn_del.update_property(&[gtk4::accessible::Property::Label(&del_a11y)]);

    if ctx.rt.read_only_mode {
        btn_del.set_sensitive(false);
        btn_del.set_tooltip_text(Some(ctx.ro_tip));
        return btn_del;
    }

    let p_bg = item.backup_path.clone();
    let spec_n = item.spec_id.clone();
    let bak_n = item.backup_id.clone();
    let rt_d = ctx.rt.clone();
    let coord_d = ctx.coord.clone();
    let trig_d = ctx.trig_weak.clone();
    btn_del.connect_clicked(move |b| {
        if rt_d.read_only_mode {
            return;
        }
        let body = format_backup_delete_confirm_body(&spec_n, &bak_n, loc);
        let path_run = p_bg.clone();
        let rt_run = rt_d.clone();
        let coord_run = coord_d.clone();
        let trig_run = trig_d.clone();
        confirm_destructive(
            Some(b),
            tr(loc, "删除本地配置备份", "Delete Config Backup"),
            &body,
            tr(loc, "确认删除", "Delete"),
            move || {
                let coord_done = coord_run.clone();
                let trig_done = trig_run.clone();
                coord_run.spawn_scoped(
                    &rt_run,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            delete_stored_config_backup(&path_run).map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    move |res| match res {
                        Ok(()) => {
                            // Clone callback and drop `RefCell` borrow before invoking.
                            let f = trig_done.upgrade().and_then(|rc| rc.borrow().clone());
                            if let Some(f) = f {
                                f(false);
                            }
                            coord_done.toast(tr(
                                loc,
                                "已清理所选配置备份。",
                                "Deleted selected config backup.",
                            ));
                        }
                        Err(err) => {
                            coord_done.toast(&format_backup_delete_error(&err, loc));
                        }
                    },
                );
            },
        );
    });
    btn_del
}
