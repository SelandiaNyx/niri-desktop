//! Atomic backup save handler (with optional Polkit `/etc` elevation) for `"configs-editor"`.
//!
//! - **Lifecycle safety**: Captures only `WeakEditorWidgets` so `btn_save` never forms a strong
//!   closure self-cycle.

use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigCatalogEntry, SystemOpsError, probe_kernel_tunables};

use super::super::super::ConfigsAuditHooks;
use super::super::editor_ui::EditorUi;
use super::super::file_loader::LoaderHandles;
use super::super::helpers::{
    EDITOR_ERROR_MAX_CHARS, LiveReloadOutcome, can_edit_editor_buffer, can_save_editor_buffer,
    can_undo_editor_buffer, can_validate_editor_buffer, format_backup_count_badge,
    format_save_success_message, sanitize_editor_display_text, should_apply_async_editor_result,
    try_live_reload,
};
use super::{ConfigMutationTargets, WeakEditorWidgets};
use crate::domains::{BadgeKind, DomainCoordinator, confirm_destructive, set_badge_state};
use crate::runtime::StudioRuntime;

pub(super) fn wire_save_button(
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
    let dirty_ref = Rc::clone(&coord.editor_dirty);
    let coord_s = coord.clone();
    let hooks_s = hooks.clone();
    let gen_ref = Rc::clone(&ui.file_gen);
    let cur_spec_ref = Rc::clone(&ui.current_spec_id);
    let failed_ref = Rc::clone(&ui.load_failed);
    let busy_ref = Rc::clone(&ui.mutation_busy);
    let set_nav_s = Rc::clone(&loader.set_nav_controls_sensitive);
    let global_ro = runtime.read_only_mode;
    let w_exec = weak.clone();
    let rt_exec = rt.clone();

    let execute_save: Rc<dyn Fn(ConfigCatalogEntry)> = Rc::new(move |entry: ConfigCatalogEntry| {
        if busy_ref.get() || failed_ref.get() || entry.read_only || global_ro {
            return;
        }
        let Some(ed_buf) = w_exec.editor_buffer.upgrade() else {
            return;
        };
        let target_gen = gen_ref.get();
        let target_spec_id = entry.id.clone();
        let proposed = ed_buf
            .text(&ed_buf.start_iter(), &ed_buf.end_iter(), false)
            .to_string();
        let spec_id = entry.id.clone();
        let entry_ro = entry.read_only;
        let targets = ConfigMutationTargets::from_entry(&entry);
        let mgr_bg = Arc::clone(&mgr);
        let niri_client = rt_exec.niri.clone();
        let sock_bg = rt_exec.socket_path.clone();

        busy_ref.set(true);
        set_nav_s(false);
        if let Some(v) = w_exec.editor_view.upgrade() {
            v.set_editable(false);
        }
        if let Some(b) = w_exec.btn_diff.upgrade() {
            b.set_sensitive(false);
        }
        if let Some(b) = w_exec.btn_save.upgrade() {
            b.set_sensitive(false);
            b.set_label(tr(loc, "保存中…", "Saving…"));
        }
        if let Some(b) = w_exec.btn_validate.upgrade() {
            b.set_sensitive(false);
        }
        if let Some(b) = w_exec.btn_undo.upgrade() {
            b.set_sensitive(false);
        }
        if let Some(lbl) = w_exec.editor_status_lbl.upgrade() {
            lbl.remove_css_class("error");
            lbl.set_text(if entry.requires_polkit {
                tr(
                    loc,
                    "正在校验语法、保存本地备份并请求管理员鉴权写入…",
                    "Validating syntax, writing local backup, and requesting Polkit authorization...",
                )
            } else {
                tr(
                    loc,
                    "正在校验语法并写入原子备份…",
                    "Validating syntax and writing atomic backup...",
                )
            });
        }

        let w_done = w_exec.clone();
        let loaded_done = Rc::clone(&loaded_ref);
        let dirty_done = Rc::clone(&dirty_ref);
        let saved_text = proposed.clone();
        let coord_done = coord_s.clone();
        let hooks_done = hooks_s.clone();
        let is_polkit = entry.requires_polkit;
        let gen_done = Rc::clone(&gen_ref);
        let cur_spec_done = Rc::clone(&cur_spec_ref);
        let failed_done = Rc::clone(&failed_ref);
        let busy_done = Rc::clone(&busy_ref);
        let set_nav_done = Rc::clone(&set_nav_s);

        coord_s.spawn_scoped(
            &rt_exec,
            async move {
                let res = mgr_bg
                    .save_config_with_backup(&spec_id, &proposed)
                    .await
                    .map_err(|e| {
                        let kind = match e {
                            SystemOpsError::PermissionDenied(_) => 1_u8,
                            SystemOpsError::CommandFailed(_) | SystemOpsError::Io(_) => 2_u8,
                            _ => 0_u8,
                        };
                        (kind, e.to_string())
                    });
                let reload = if res.is_ok() {
                    try_live_reload(
                        targets.is_niri,
                        targets.is_fcitx,
                        targets.is_shell_state,
                        niri_client,
                        sock_bg,
                    )
                    .await
                } else {
                    LiveReloadOutcome::NotApplicable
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
                (res, reload, backup_count, tunables_snap)
            },
            move |(res, reload, backup_count, tunables_snap)| {
                busy_done.set(false);
                set_nav_done(true);
                if let Some(b) = w_done.btn_save.upgrade() {
                    b.set_label(tr(loc, "原子备份保存", "Save with Backup"));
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

                let failed = failed_done.get();
                if let Some(v) = w_done.editor_view.upgrade() {
                    v.set_editable(can_edit_editor_buffer(entry_ro, global_ro, failed, false));
                }
                if let Some(b) = w_done.btn_diff.upgrade() {
                    b.set_sensitive(!failed);
                }
                if let Some(b) = w_done.btn_save.upgrade() {
                    b.set_sensitive(can_save_editor_buffer(entry_ro, global_ro, failed, false));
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

                match res {
                    Ok(_) => {
                        *loaded_done.borrow_mut() = saved_text;
                        dirty_done.set(false);
                        if let Some(sc) = w_done.diff_scroll.upgrade() {
                            sc.set_visible(false);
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
                        let (reload_warn, msg) = format_save_success_message(is_polkit, &reload, loc);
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
                    Err((err_kind, err_detail)) => {
                        if !err_detail.trim().is_empty() && err_kind != 1 {
                            if let Some(buf) = w_done.diff_buffer.upgrade() {
                                buf.set_text(&err_detail);
                            }
                            if let Some(sc) = w_done.diff_scroll.upgrade() {
                                sc.set_visible(true);
                            }
                        }
                        let msg = match err_kind {
                            1 => {
                                if let Some(lbl) = w_done.editor_status_lbl.upgrade() {
                                    lbl.remove_css_class("error");
                                }
                                let safe_err = sanitize_editor_display_text(
                                    &err_detail,
                                    EDITOR_ERROR_MAX_CHARS,
                                );
                                match loc {
                                    UiLocale::ZhCn => format!(
                                        "已取消管理员鉴权或受安全策略限制，系统文件未改动：{safe_err}"
                                    ),
                                    UiLocale::EnUs => format!(
                                        "Polkit cancelled or blocked by policy; system file untouched: {safe_err}"
                                    ),
                                }
                            }
                            2 => {
                                if let Some(lbl) = w_done.editor_status_lbl.upgrade() {
                                    lbl.add_css_class("error");
                                }
                                tr(
                                    loc,
                                    "写入配置文件失败，原文件未改动（详见下方输出）。",
                                    "Write failed; original file untouched (details below).",
                                )
                                .to_string()
                            }
                            _ => {
                                if let Some(lbl) = w_done.editor_status_lbl.upgrade() {
                                    lbl.add_css_class("error");
                                }
                                tr(
                                    loc,
                                    "保存已拦截：语法校验未通过，原文件未改动（详见下方输出）。",
                                    "Save blocked: validation failed; original file untouched (details below).",
                                )
                                .to_string()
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
    let failed_click = Rc::clone(&ui.load_failed);
    let busy_click = Rc::clone(&ui.mutation_busy);
    let coord_click = coord.clone();
    let no_selection_msg = ui.no_selection_msg;
    ui.btn_save.connect_clicked(move |btn_clicked| {
        if rt.read_only_mode || busy_click.get() {
            return;
        }
        if failed_click.get() {
            coord_click.toast(tr(
                loc,
                "当前配置文件读取失败，已锁定保存以防空内容覆盖。",
                "Active config failed to load; saving is locked to prevent data loss.",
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
            coord_click.toast(no_selection_msg);
            return;
        };
        if entry.read_only {
            return;
        }
        if entry.requires_polkit {
            let exec = Rc::clone(&execute_save);
            let safe_path =
                sanitize_editor_display_text(&entry.path.display().to_string(), 256);
            let body = if loc.is_zh() {
                format!(
                    "即将通过管理员权限修改系统文件 {safe_path}，操作前会自动备份原内容。是否继续？"
                )
            } else {
                format!(
                    "Save changes to system file {safe_path} via Polkit administrator authentication? A local backup will be created first."
                )
            };
            confirm_destructive(
                Some(btn_clicked),
                tr(loc, "管理员鉴权保存系统配置", "Polkit Save System Config"),
                &body,
                tr(loc, "鉴权并保存", "Authorize & Save"),
                move || exec(entry),
            );
        } else {
            execute_save(entry);
        }
    });
}
