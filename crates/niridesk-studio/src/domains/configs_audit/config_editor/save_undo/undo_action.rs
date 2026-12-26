//! One-click backup undo handler (with optional Polkit `/etc` elevation) for `"configs-editor"`.
//!
//! - **Lifecycle safety**: Captures only `WeakEditorWidgets` so `btn_undo` never forms a strong
//!   closure self-cycle.
//! - **Cross-card parity**: Refreshes the sibling Backup Archive card on undo success (matching
//!   `save_action.rs`).

use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigCatalogEntry, probe_kernel_tunables};

use super::super::super::ConfigsAuditHooks;
use super::super::editor_ui::EditorUi;
use super::super::file_loader::LoaderHandles;
use super::super::helpers::{
    EDITOR_ERROR_MAX_CHARS, LiveReloadOutcome, UndoErrorKind, can_edit_editor_buffer,
    can_save_editor_buffer, can_undo_editor_buffer, can_validate_editor_buffer,
    classify_undo_error, format_backup_count_badge, format_undo_success_message,
    sanitize_editor_display_text, should_apply_async_editor_result, try_live_reload,
};
use super::{ConfigMutationTargets, WeakEditorWidgets};
use crate::domains::{BadgeKind, DomainCoordinator, confirm_destructive, set_badge_state};
use crate::runtime::StudioRuntime;

pub(super) fn wire_undo_button(
    ui: &EditorUi,
    weak: &WeakEditorWidgets,
    loader: &LoaderHandles,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) {
    let entries_ref = Rc::clone(&ui.visible_entries);
    let mgr = Arc::clone(&runtime.config_mgr);
    let rt = runtime.clone();
    let loaded_ref = Rc::clone(&ui.loaded_text);
    let sup_d = Rc::clone(&ui.suppress_dirty);
    let dirty_ref = Rc::clone(&coord.editor_dirty);
    let coord_u = coord.clone();
    let hooks_u = hooks.clone();
    let gen_ref = Rc::clone(&ui.file_gen);
    let cur_spec_ref = Rc::clone(&ui.current_spec_id);
    let failed_ref = Rc::clone(&ui.load_failed);
    let busy_ref = Rc::clone(&ui.mutation_busy);
    let set_nav_u = Rc::clone(&loader.set_nav_controls_sensitive);
    let global_ro = runtime.read_only_mode;
    let w_exec = weak.clone();
    let rt_exec = rt.clone();

    let execute_undo: Rc<dyn Fn(ConfigCatalogEntry)> = Rc::new(move |entry: ConfigCatalogEntry| {
        if busy_ref.get() || failed_ref.get() || entry.read_only || global_ro {
            return;
        }
        let target_gen = gen_ref.get();
        let target_spec_id = entry.id.clone();
        let spec_id = entry.id.clone();
        let entry_ro = entry.read_only;
        let is_polkit = entry.requires_polkit;
        let targets = ConfigMutationTargets::from_entry(&entry);
        let mgr_bg = Arc::clone(&mgr);
        let niri_client = rt_exec.niri.clone();
        let sock_bg = rt_exec.socket_path.clone();

        busy_ref.set(true);
        set_nav_u(false);
        if let Some(v) = w_exec.editor_view.upgrade() {
            v.set_editable(false);
        }
        if let Some(b) = w_exec.btn_diff.upgrade() {
            b.set_sensitive(false);
        }
        if let Some(b) = w_exec.btn_save.upgrade() {
            b.set_sensitive(false);
        }
        if let Some(b) = w_exec.btn_validate.upgrade() {
            b.set_sensitive(false);
        }
        if let Some(b) = w_exec.btn_undo.upgrade() {
            b.set_sensitive(false);
            b.set_label(tr(loc, "撤销中…", "Undoing…"));
        }
        if let Some(lbl) = w_exec.editor_status_lbl.upgrade() {
            lbl.remove_css_class("error");
        }

        let w_done = w_exec.clone();
        let loaded_done = Rc::clone(&loaded_ref);
        let sup_done = Rc::clone(&sup_d);
        let dirty_done = Rc::clone(&dirty_ref);
        let coord_done = coord_u.clone();
        let hooks_done = hooks_u.clone();
        let gen_done = Rc::clone(&gen_ref);
        let cur_spec_done = Rc::clone(&cur_spec_ref);
        let failed_done = Rc::clone(&failed_ref);
        let busy_done = Rc::clone(&busy_ref);
        let set_nav_done = Rc::clone(&set_nav_u);

        coord_u.spawn_scoped(
            &rt_exec,
            async move {
                let res = mgr_bg
                    .undo_last_change(&spec_id)
                    .await
                    .map_err(|e| (classify_undo_error(&e), e.to_string()));
                let (reload, restored_opt) = if res.is_ok() {
                    let reload = try_live_reload(
                        targets.is_niri,
                        targets.is_fcitx,
                        targets.is_shell_state,
                        niri_client,
                        sock_bg,
                    )
                    .await;
                    let mgr_rd = Arc::clone(&mgr_bg);
                    let spec_rd = spec_id.clone();
                    let read_res = tokio::task::spawn_blocking(move || {
                        mgr_rd.read_config_text(&spec_rd).map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r);
                    (reload, Some(read_res))
                } else {
                    (LiveReloadOutcome::NotApplicable, None)
                };
                let mgr_cnt = Arc::clone(&mgr_bg);
                let spec_cnt = spec_id.clone();
                let backup_count =
                    tokio::task::spawn_blocking(move || mgr_cnt.list_backups(&spec_cnt).len())
                        .await
                        .unwrap_or(0);
                let tunables_snap = if res.is_ok() && targets.needs_tunable_sync {
                    tokio::task::spawn_blocking(probe_kernel_tunables).await.ok()
                } else {
                    None
                };
                (res, reload, restored_opt, backup_count, tunables_snap)
            },
            move |(res, reload, restored_opt, backup_count, tunables_snap)| {
                busy_done.set(false);
                set_nav_done(true);
                if let Some(b) = w_done.btn_undo.upgrade() {
                    b.set_label(tr(loc, "一键撤销修改", "Undo Last Change"));
                }
                if let Some(ref snap) = tunables_snap {
                    hooks_done.trigger_sync_tunables(snap);
                }
                if res.is_ok() {
                    hooks_done.trigger_refresh_backup_archive();
                }
                if !should_apply_async_editor_result(
                    gen_done.get(),
                    target_gen,
                    cur_spec_done.borrow().as_deref(),
                    &target_spec_id,
                ) {
                    return;
                }

                match res {
                    Ok(_) => match restored_opt {
                        Some(Ok(restored_txt)) => {
                            failed_done.set(false);
                            sup_done.set(true);
                            if let Some(buf) = w_done.editor_buffer.upgrade() {
                                buf.set_text(&restored_txt);
                            }
                            *loaded_done.borrow_mut() = restored_txt;
                            sup_done.set(false);
                            dirty_done.set(false);
                            if let Some(sc) = w_done.diff_scroll.upgrade() {
                                sc.set_visible(false);
                            }
                            if let Some(v) = w_done.editor_view.upgrade() {
                                v.set_editable(can_edit_editor_buffer(
                                    entry_ro, global_ro, false, false,
                                ));
                            }
                            if let Some(b) = w_done.btn_diff.upgrade() {
                                b.set_sensitive(true);
                            }
                            if let Some(b) = w_done.btn_save.upgrade() {
                                b.set_sensitive(can_save_editor_buffer(
                                    entry_ro, global_ro, false, false,
                                ));
                            }
                            if let Some(b) = w_done.btn_validate.upgrade() {
                                b.set_sensitive(can_validate_editor_buffer(entry_ro, false, false));
                            }
                            if let Some(b) = w_done.btn_undo.upgrade() {
                                b.set_sensitive(can_undo_editor_buffer(
                                    entry_ro,
                                    global_ro,
                                    false,
                                    false,
                                    backup_count,
                                ));
                            }
                            if let Some(bak) = w_done.backup_count_badge.upgrade() {
                                set_badge_state(
                                    &bak,
                                    if backup_count > 0 {
                                        BadgeKind::Ok
                                    } else {
                                        BadgeKind::Neutral
                                    },
                                    &format_backup_count_badge(backup_count, loc),
                                );
                            }
                            let (reload_warn, msg) = format_undo_success_message(&reload, loc);
                            if let Some(lbl) = w_done.editor_status_lbl.upgrade() {
                                if reload_warn {
                                    lbl.add_css_class("error");
                                } else {
                                    lbl.remove_css_class("error");
                                }
                                lbl.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                        }
                        Some(Err(_)) | None => {
                            let detail = restored_opt
                                .and_then(Result::err)
                                .unwrap_or_else(|| "unknown read error".into());
                            failed_done.set(true);
                            sup_done.set(true);
                            if let Some(buf) = w_done.editor_buffer.upgrade() {
                                buf.set_text("");
                            }
                            *loaded_done.borrow_mut() = String::new();
                            sup_done.set(false);
                            dirty_done.set(false);
                            if let Some(v) = w_done.editor_view.upgrade() {
                                v.set_editable(false);
                            }
                            if let Some(b) = w_done.btn_diff.upgrade() {
                                b.set_sensitive(false);
                            }
                            if let Some(b) = w_done.btn_save.upgrade() {
                                b.set_sensitive(false);
                            }
                            if let Some(b) = w_done.btn_validate.upgrade() {
                                b.set_sensitive(false);
                            }
                            if let Some(b) = w_done.btn_undo.upgrade() {
                                b.set_sensitive(false);
                            }
                            if let Some(buf) = w_done.diff_buffer.upgrade() {
                                buf.set_text(&detail);
                            }
                            if let Some(sc) = w_done.diff_scroll.upgrade() {
                                sc.set_visible(true);
                            }
                            let safe_detail =
                                sanitize_editor_display_text(&detail, EDITOR_ERROR_MAX_CHARS);
                            let msg = match loc {
                                UiLocale::ZhCn => format!(
                                    "已恢复备份，但重新读取文件失败，已锁定编辑：{safe_detail}"
                                ),
                                UiLocale::EnUs => format!(
                                    "Backup restored, but re-reading file failed; editor locked: {safe_detail}"
                                ),
                            };
                            if let Some(lbl) = w_done.editor_status_lbl.upgrade() {
                                lbl.add_css_class("error");
                                lbl.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                        }
                    },
                    Err((kind, err_detail)) => {
                        let failed = failed_done.get();
                        if let Some(v) = w_done.editor_view.upgrade() {
                            v.set_editable(can_edit_editor_buffer(
                                entry_ro, global_ro, failed, false,
                            ));
                        }
                        if let Some(b) = w_done.btn_diff.upgrade() {
                            b.set_sensitive(!failed);
                        }
                        if let Some(b) = w_done.btn_save.upgrade() {
                            b.set_sensitive(can_save_editor_buffer(
                                entry_ro, global_ro, failed, false,
                            ));
                        }
                        if let Some(b) = w_done.btn_validate.upgrade() {
                            b.set_sensitive(can_validate_editor_buffer(entry_ro, failed, false));
                        }
                        if let Some(b) = w_done.btn_undo.upgrade() {
                            b.set_sensitive(can_undo_editor_buffer(
                                entry_ro,
                                global_ro,
                                failed,
                                false,
                                backup_count,
                            ));
                        }
                        if let Some(bak) = w_done.backup_count_badge.upgrade() {
                            set_badge_state(
                                &bak,
                                if backup_count > 0 {
                                    BadgeKind::Ok
                                } else {
                                    BadgeKind::Neutral
                                },
                                &format_backup_count_badge(backup_count, loc),
                            );
                        }

                        let msg = match kind {
                            UndoErrorKind::CancelledOrDenied => {
                                if is_polkit {
                                    if let Some(lbl) = w_done.editor_status_lbl.upgrade() {
                                        lbl.remove_css_class("error");
                                    }
                                    let safe_err = sanitize_editor_display_text(
                                        &err_detail,
                                        EDITOR_ERROR_MAX_CHARS,
                                    );
                                    match loc {
                                        UiLocale::ZhCn => format!(
                                            "已取消管理员鉴权或受安全限制，未能恢复历史备份：{safe_err}"
                                        ),
                                        UiLocale::EnUs => format!(
                                            "Polkit cancelled or blocked by safety policy; backup not restored: {safe_err}"
                                        ),
                                    }
                                } else {
                                    if let Some(lbl) = w_done.editor_status_lbl.upgrade() {
                                        lbl.add_css_class("error");
                                    }
                                    if let Some(buf) = w_done.diff_buffer.upgrade() {
                                        buf.set_text(&err_detail);
                                    }
                                    if let Some(sc) = w_done.diff_scroll.upgrade() {
                                        sc.set_visible(true);
                                    }
                                    let safe_err = sanitize_editor_display_text(
                                        &err_detail,
                                        EDITOR_ERROR_MAX_CHARS,
                                    );
                                    match loc {
                                        UiLocale::ZhCn => {
                                            format!("恢复历史备份被拒绝：{safe_err}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Backup restore denied: {safe_err}")
                                        }
                                    }
                                }
                            }
                            UndoErrorKind::NoBackup => {
                                if let Some(lbl) = w_done.editor_status_lbl.upgrade() {
                                    lbl.add_css_class("error");
                                }
                                tr(
                                    loc,
                                    "当前文件没有可撤销的历史备份记录。",
                                    "No previous backup found to undo for this file.",
                                )
                                .to_string()
                            }
                            UndoErrorKind::Other => {
                                if let Some(lbl) = w_done.editor_status_lbl.upgrade() {
                                    lbl.add_css_class("error");
                                }
                                if !err_detail.trim().is_empty() {
                                    if let Some(buf) = w_done.diff_buffer.upgrade() {
                                        buf.set_text(&err_detail);
                                    }
                                    if let Some(sc) = w_done.diff_scroll.upgrade() {
                                        sc.set_visible(true);
                                    }
                                }
                                let safe_err = sanitize_editor_display_text(
                                    &err_detail,
                                    EDITOR_ERROR_MAX_CHARS,
                                );
                                match loc {
                                    UiLocale::ZhCn => {
                                        format!("撤销恢复历史备份失败：{safe_err}")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Failed restoring backup: {safe_err}")
                                    }
                                }
                            }
                        };
                        if let Some(lbl) = w_done.editor_status_lbl.upgrade() {
                            lbl.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    }
                }
            },
        );
    });

    let dd_w = weak.file_dd.clone();
    let failed_u = Rc::clone(&ui.load_failed);
    let busy_u = Rc::clone(&ui.mutation_busy);
    let coord_u_click = coord.clone();
    let no_selection_msg = ui.no_selection_msg;
    ui.btn_undo.connect_clicked(move |btn_clicked| {
        if rt.read_only_mode || busy_u.get() {
            return;
        }
        if failed_u.get() {
            coord_u_click.toast(tr(
                loc,
                "当前配置文件读取失败，请先切换到可读文件或刷新重试。",
                "Active config failed to load; switch files or reload before undoing.",
            ));
            return;
        }
        let Some(dd) = dd_w.upgrade() else {
            return;
        };
        let sel = dd.selected();
        let entry_opt = (sel != gtk4::INVALID_LIST_POSITION)
            .then(|| entries_ref.borrow().get(sel as usize).cloned())
            .flatten();
        let Some(entry) = entry_opt else {
            coord_u_click.toast(no_selection_msg);
            return;
        };
        if entry.read_only {
            return;
        }
        if entry.requires_polkit {
            let exec = Rc::clone(&execute_undo);
            let safe_path =
                sanitize_editor_display_text(&entry.path.display().to_string(), 256);
            let body = if loc.is_zh() {
                format!(
                    "即将通过管理员权限将系统文件 {safe_path} 还原到最近一次备份内容。是否继续？"
                )
            } else {
                format!(
                    "Restore system file {safe_path} to its most recent local backup via Polkit administrator authentication?"
                )
            };
            confirm_destructive(
                Some(btn_clicked),
                tr(loc, "管理员鉴权恢复备份", "Polkit Restore Backup"),
                &body,
                tr(loc, "鉴权并恢复", "Authorize & Restore"),
                move || exec(entry),
            );
        } else {
            execute_undo(entry);
        }
    });
}
