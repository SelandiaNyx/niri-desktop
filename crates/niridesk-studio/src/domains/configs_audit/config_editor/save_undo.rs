//! Atomic backup save (with Polkit `/etc` elevation) and one-click undo handlers
//! for `"configs-editor"`.

use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigCatalogEntry, ConfigCategory, SystemOpsError, probe_kernel_tunables};

use super::super::ConfigsAuditHooks;
use super::editor_ui::EditorUi;
use super::file_loader::LoaderHandles;
use super::helpers::{
    LiveReloadOutcome, UndoErrorKind, can_edit_editor_buffer, can_save_editor_buffer,
    can_undo_editor_buffer, can_validate_editor_buffer, classify_undo_error,
    format_backup_count_badge, format_save_success_message, format_undo_success_message,
    should_apply_async_editor_result, try_live_reload,
};
use crate::domains::{BadgeKind, DomainCoordinator, confirm_destructive, set_badge_state};
use crate::runtime::StudioRuntime;

pub(super) fn wire_save_and_undo(
    ui: &EditorUi,
    loader: &LoaderHandles,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) {
    let file_dd = ui.file_dd.clone();
    let backup_count_badge = ui.backup_count_badge.clone();
    let editor_buffer = ui.editor_buffer.clone();
    let editor_view = ui.editor_view.clone();
    let diff_buffer = ui.diff_buffer.clone();
    let diff_scroll = ui.diff_scroll.clone();
    let editor_status_lbl = ui.editor_status_lbl.clone();
    let btn_diff = ui.btn_diff.clone();
    let btn_validate = ui.btn_validate.clone();
    let btn_save = ui.btn_save.clone();
    let btn_undo = ui.btn_undo.clone();
    let visible_entries = ui.visible_entries.clone();
    let loaded_text = ui.loaded_text.clone();
    let suppress_dirty = ui.suppress_dirty.clone();
    let current_spec_id = ui.current_spec_id.clone();
    let file_gen = ui.file_gen.clone();
    let load_failed = ui.load_failed.clone();
    let mutation_busy = ui.mutation_busy.clone();
    let no_selection_msg = ui.no_selection_msg;
    let set_nav_controls_sensitive = Rc::clone(&loader.set_nav_controls_sensitive);
    // Save with Atomic Backup button
    {
        let entries_ref = Rc::clone(&visible_entries);
        let dd_w = file_dd.clone();
        let mgr = Arc::clone(&runtime.config_mgr);
        let rt = runtime.clone();
        let ed_buf = editor_buffer.clone();
        let ed_view = editor_view.clone();
        let df_buf = diff_buffer.clone();
        let status_w = editor_status_lbl.clone();
        let bak_w = backup_count_badge.clone();
        let btn_save_self = btn_save.clone();
        let btn_diff_w = btn_diff.clone();
        let btn_val_w = btn_validate.clone();
        let btn_undo_w = btn_undo.clone();
        let df_sc = diff_scroll.clone();
        let loaded_ref = Rc::clone(&loaded_text);
        let dirty_ref = Rc::clone(&coord.editor_dirty);
        let coord_s = coord.clone();
        let hooks_s = hooks.clone();
        let gen_ref = Rc::clone(&file_gen);
        let cur_spec_ref = Rc::clone(&current_spec_id);
        let failed_ref = Rc::clone(&load_failed);
        let busy_ref = Rc::clone(&mutation_busy);
        let set_nav_s = Rc::clone(&set_nav_controls_sensitive);
        let global_ro = runtime.read_only_mode;

        let rt_exec = rt.clone();
        let execute_save: Rc<dyn Fn(ConfigCatalogEntry)> =
            Rc::new(move |entry: ConfigCatalogEntry| {
                if busy_ref.get() || failed_ref.get() || entry.read_only || global_ro {
                    return;
                }
                let target_gen = gen_ref.get();
                let target_spec_id = entry.id.clone();
                let proposed = ed_buf
                    .text(&ed_buf.start_iter(), &ed_buf.end_iter(), false)
                    .to_string();
                let spec_id = entry.id.clone();
                let entry_ro = entry.read_only;
                let is_niri = entry.category == ConfigCategory::NiriModules;
                let needs_tunable_sync = matches!(
                    entry.id.as_str(),
                    "etc.pacman" | "etc.thp_madvise" | "etc.sysctl_studio"
                );
                let mgr_bg = Arc::clone(&mgr);
                let niri_client = rt_exec.niri.clone();
                let sock_bg = rt_exec.socket_path.clone();
                let is_fcitx = spec_id.contains("fcitx");
                let is_shell_state = spec_id.starts_with("state.")
                    || spec_id.contains("appearance")
                    || spec_id.contains("language")
                    || spec_id.contains("night_light")
                    || spec_id.contains("power")
                    || spec_id.contains("performance");

                busy_ref.set(true);
                set_nav_s(false);
                ed_view.set_editable(false);
                btn_diff_w.set_sensitive(false);
                btn_save_self.set_sensitive(false);
                btn_save_self.set_label(tr(loc, "保存中…", "Saving…"));
                btn_val_w.set_sensitive(false);
                btn_undo_w.set_sensitive(false);
                status_w.remove_css_class("error");
                status_w.set_text(if entry.requires_polkit {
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

                let status_done = status_w.clone();
                let bak_done = bak_w.clone();
                let view_done = ed_view.clone();
                let diff_done = btn_diff_w.clone();
                let save_done = btn_save_self.clone();
                let val_done = btn_val_w.clone();
                let undo_done = btn_undo_w.clone();
                let df_buf_done = df_buf.clone();
                let df_done = df_sc.clone();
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
                            try_live_reload(is_niri, is_fcitx, is_shell_state, niri_client, sock_bg)
                                .await
                        } else {
                            LiveReloadOutcome::NotApplicable
                        };
                        let mgr_cnt = Arc::clone(&mgr_bg);
                        let spec_cnt = spec_id.clone();
                        let backup_count = tokio::task::spawn_blocking(move || {
                            mgr_cnt.list_backups(&spec_cnt).len()
                        })
                        .await
                        .unwrap_or(0);
                        let tunables_snap = if res.is_ok() && needs_tunable_sync {
                            tokio::task::spawn_blocking(probe_kernel_tunables).await.ok()
                        } else {
                            None
                        };
                        (res, reload, backup_count, tunables_snap)
                    },
                    move |(res, reload, backup_count, tunables_snap)| {
                        busy_done.set(false);
                        set_nav_done(true);
                        save_done.set_label(tr(loc, "原子备份保存", "Save with Backup"));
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
                        view_done.set_editable(can_edit_editor_buffer(
                            entry_ro, global_ro, failed, false,
                        ));
                        diff_done.set_sensitive(!failed);
                        save_done.set_sensitive(can_save_editor_buffer(
                            entry_ro, global_ro, failed, false,
                        ));
                        val_done.set_sensitive(can_validate_editor_buffer(entry_ro, failed, false));
                        undo_done.set_sensitive(can_undo_editor_buffer(
                            entry_ro,
                            global_ro,
                            failed,
                            false,
                            backup_count,
                        ));

                        match res {
                            Ok(_) => {
                                *loaded_done.borrow_mut() = saved_text;
                                dirty_done.set(false);
                                df_done.set_visible(false);
                                set_badge_state(
                                    &bak_done,
                                    if backup_count > 0 {
                                        BadgeKind::Ok
                                    } else {
                                        BadgeKind::Neutral
                                    },
                                    &format_backup_count_badge(backup_count, loc),
                                );
                                let (reload_warn, msg) =
                                    format_save_success_message(is_polkit, &reload, loc);
                                if reload_warn {
                                    status_done.add_css_class("error");
                                } else {
                                    status_done.remove_css_class("error");
                                }
                                status_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                            Err((err_kind, err_detail)) => {
                                if !err_detail.trim().is_empty() && err_kind != 1 {
                                    df_buf_done.set_text(&err_detail);
                                    df_done.set_visible(true);
                                }
                                let msg = match err_kind {
                                    1 => {
                                        status_done.remove_css_class("error");
                                        match loc {
                                            UiLocale::ZhCn => format!(
                                                "已取消管理员鉴权或受安全策略限制，系统文件未改动：{err_detail}"
                                            ),
                                            UiLocale::EnUs => format!(
                                                "Polkit cancelled or blocked by policy; system file untouched: {err_detail}"
                                            ),
                                        }
                                    }
                                    2 => {
                                        status_done.add_css_class("error");
                                        tr(
                                            loc,
                                            "写入配置文件失败，原文件未改动（详见下方输出）。",
                                            "Write failed; original file untouched (details below).",
                                        )
                                        .to_string()
                                    }
                                    _ => {
                                        status_done.add_css_class("error");
                                        tr(
                                            loc,
                                            "保存已拦截：语法校验未通过，原文件未改动（详见下方输出）。",
                                            "Save blocked: validation failed; original file untouched (details below).",
                                        )
                                        .to_string()
                                    }
                                };
                                status_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });

        let failed_click = Rc::clone(&load_failed);
        let busy_click = Rc::clone(&mutation_busy);
        let coord_click = coord.clone();
        btn_save.connect_clicked(move |btn_clicked| {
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
            let sel = dd_w.selected();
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
                let body = if loc.is_zh() {
                    format!(
                        "即将通过管理员权限修改系统文件 {}，操作前会自动备份原内容。是否继续？",
                        entry.path.display()
                    )
                } else {
                    format!(
                        "Save changes to system file {} via Polkit administrator authentication? A local backup will be created first.",
                        entry.path.display()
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

    // One-Click Undo Last Change button
    {
        let entries_ref = Rc::clone(&visible_entries);
        let dd_w = file_dd;
        let mgr = Arc::clone(&runtime.config_mgr);
        let rt = runtime.clone();
        let ed_buf = editor_buffer;
        let ed_view = editor_view.clone();
        let df_buf = diff_buffer;
        let status_w = editor_status_lbl;
        let bak_w = backup_count_badge;
        let btn_diff_w = btn_diff;
        let btn_save_w = btn_save.clone();
        let btn_val_w = btn_validate;
        let undo_btn_self = btn_undo.clone();
        let df_sc = diff_scroll;
        let loaded_ref = Rc::clone(&loaded_text);
        let sup_d = Rc::clone(&suppress_dirty);
        let dirty_ref = Rc::clone(&coord.editor_dirty);
        let coord_u = coord.clone();
        let hooks_u = hooks.clone();
        let gen_ref = Rc::clone(&file_gen);
        let cur_spec_ref = Rc::clone(&current_spec_id);
        let failed_ref = Rc::clone(&load_failed);
        let busy_ref = Rc::clone(&mutation_busy);
        let set_nav_u = set_nav_controls_sensitive;
        let global_ro = runtime.read_only_mode;

        let rt_exec = rt.clone();
        let execute_undo: Rc<dyn Fn(ConfigCatalogEntry)> =
            Rc::new(move |entry: ConfigCatalogEntry| {
                if busy_ref.get() || failed_ref.get() || entry.read_only || global_ro {
                    return;
                }
                let target_gen = gen_ref.get();
                let target_spec_id = entry.id.clone();
                let spec_id = entry.id.clone();
                let entry_ro = entry.read_only;
                let is_polkit = entry.requires_polkit;
                let is_niri = entry.category == ConfigCategory::NiriModules;
                let needs_tunable_sync = matches!(
                    entry.id.as_str(),
                    "etc.pacman" | "etc.thp_madvise" | "etc.sysctl_studio"
                );
                let mgr_bg = Arc::clone(&mgr);
                let niri_client = rt_exec.niri.clone();
                let sock_bg = rt_exec.socket_path.clone();
                let is_fcitx = spec_id.contains("fcitx");
                let is_shell_state = spec_id.starts_with("state.")
                    || spec_id.contains("appearance")
                    || spec_id.contains("language")
                    || spec_id.contains("night_light")
                    || spec_id.contains("power")
                    || spec_id.contains("performance");

                busy_ref.set(true);
                set_nav_u(false);
                ed_view.set_editable(false);
                btn_diff_w.set_sensitive(false);
                btn_save_w.set_sensitive(false);
                btn_val_w.set_sensitive(false);
                undo_btn_self.set_sensitive(false);
                undo_btn_self.set_label(tr(loc, "撤销中…", "Undoing…"));
                status_w.remove_css_class("error");

                let status_done = status_w.clone();
                let buf_done = ed_buf.clone();
                let view_done = ed_view.clone();
                let df_buf_done = df_buf.clone();
                let bak_done = bak_w.clone();
                let diff_done = btn_diff_w.clone();
                let save_done = btn_save_w.clone();
                let val_done = btn_val_w.clone();
                let undo_done = undo_btn_self.clone();
                let df_done = df_sc.clone();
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
                                is_niri,
                                is_fcitx,
                                is_shell_state,
                                niri_client,
                                sock_bg,
                            )
                            .await;
                            let mgr_rd = Arc::clone(&mgr_bg);
                            let spec_rd = spec_id.clone();
                            let read_res = tokio::task::spawn_blocking(move || {
                                mgr_rd
                                    .read_config_text(&spec_rd)
                                    .map_err(|e| e.to_string())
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
                        let backup_count = tokio::task::spawn_blocking(move || {
                            mgr_cnt.list_backups(&spec_cnt).len()
                        })
                        .await
                        .unwrap_or(0);
                        let tunables_snap = if res.is_ok() && needs_tunable_sync {
                            tokio::task::spawn_blocking(probe_kernel_tunables).await.ok()
                        } else {
                            None
                        };
                        (res, reload, restored_opt, backup_count, tunables_snap)
                    },
                    move |(res, reload, restored_opt, backup_count, tunables_snap)| {
                        busy_done.set(false);
                        set_nav_done(true);
                        undo_done.set_label(tr(loc, "一键撤销修改", "Undo Last Change"));
                        if let Some(ref snap) = tunables_snap {
                            hooks_done.trigger_sync_tunables(snap);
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
                            Ok(_) => {
                                match restored_opt {
                                    Some(Ok(restored_txt)) => {
                                        failed_done.set(false);
                                        sup_done.set(true);
                                        buf_done.set_text(&restored_txt);
                                        *loaded_done.borrow_mut() = restored_txt;
                                        sup_done.set(false);
                                        dirty_done.set(false);
                                        df_done.set_visible(false);
                                        view_done.set_editable(can_edit_editor_buffer(
                                            entry_ro, global_ro, false, false,
                                        ));
                                        diff_done.set_sensitive(true);
                                        save_done.set_sensitive(can_save_editor_buffer(
                                            entry_ro, global_ro, false, false,
                                        ));
                                        val_done.set_sensitive(can_validate_editor_buffer(
                                            entry_ro, false, false,
                                        ));
                                        undo_done.set_sensitive(can_undo_editor_buffer(
                                            entry_ro,
                                            global_ro,
                                            false,
                                            false,
                                            backup_count,
                                        ));
                                        set_badge_state(
                                            &bak_done,
                                            if backup_count > 0 {
                                                BadgeKind::Ok
                                            } else {
                                                BadgeKind::Neutral
                                            },
                                            &format_backup_count_badge(backup_count, loc),
                                        );
                                        let (reload_warn, msg) =
                                            format_undo_success_message(&reload, loc);
                                        if reload_warn {
                                            status_done.add_css_class("error");
                                        } else {
                                            status_done.remove_css_class("error");
                                        }
                                        status_done.set_text(&msg);
                                        coord_done.toast(&msg);
                                    }
                                    Some(Err(_)) | None => {
                                        let detail = restored_opt
                                            .and_then(Result::err)
                                            .unwrap_or_else(|| "unknown read error".into());
                                        failed_done.set(true);
                                        sup_done.set(true);
                                        buf_done.set_text("");
                                        *loaded_done.borrow_mut() = String::new();
                                        sup_done.set(false);
                                        dirty_done.set(false);
                                        view_done.set_editable(false);
                                        diff_done.set_sensitive(false);
                                        save_done.set_sensitive(false);
                                        val_done.set_sensitive(false);
                                        undo_done.set_sensitive(false);
                                        df_buf_done.set_text(&detail);
                                        df_done.set_visible(true);
                                        status_done.add_css_class("error");
                                        let msg = match loc {
                                            UiLocale::ZhCn => format!(
                                                "已恢复备份，但重新读取文件失败，已锁定编辑：{detail}"
                                            ),
                                            UiLocale::EnUs => format!(
                                                "Backup restored, but re-reading file failed; editor locked: {detail}"
                                            ),
                                        };
                                        status_done.set_text(&msg);
                                        coord_done.toast(&msg);
                                    }
                                }
                            }
                            Err((kind, err_detail)) => {
                                let failed = failed_done.get();
                                view_done.set_editable(can_edit_editor_buffer(
                                    entry_ro, global_ro, failed, false,
                                ));
                                diff_done.set_sensitive(!failed);
                                save_done.set_sensitive(can_save_editor_buffer(
                                    entry_ro, global_ro, failed, false,
                                ));
                                val_done.set_sensitive(can_validate_editor_buffer(
                                    entry_ro, failed, false,
                                ));
                                undo_done.set_sensitive(can_undo_editor_buffer(
                                    entry_ro,
                                    global_ro,
                                    failed,
                                    false,
                                    backup_count,
                                ));
                                set_badge_state(
                                    &bak_done,
                                    if backup_count > 0 {
                                        BadgeKind::Ok
                                    } else {
                                        BadgeKind::Neutral
                                    },
                                    &format_backup_count_badge(backup_count, loc),
                                );

                                let msg = match kind {
                                    UndoErrorKind::CancelledOrDenied => {
                                        if is_polkit {
                                            status_done.remove_css_class("error");
                                            match loc {
                                                UiLocale::ZhCn => format!(
                                                    "已取消管理员鉴权或受安全限制，未能恢复历史备份：{err_detail}"
                                                ),
                                                UiLocale::EnUs => format!(
                                                    "Polkit cancelled or blocked by safety policy; backup not restored: {err_detail}"
                                                ),
                                            }
                                        } else {
                                            status_done.add_css_class("error");
                                            df_buf_done.set_text(&err_detail);
                                            df_done.set_visible(true);
                                            match loc {
                                                UiLocale::ZhCn => {
                                                    format!("恢复历史备份被拒绝：{err_detail}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Backup restore denied: {err_detail}")
                                                }
                                            }
                                        }
                                    }
                                    UndoErrorKind::NoBackup => {
                                        status_done.add_css_class("error");
                                        tr(
                                            loc,
                                            "当前文件没有可撤销的历史备份记录。",
                                            "No previous backup found to undo for this file.",
                                        )
                                        .to_string()
                                    }
                                    UndoErrorKind::Other => {
                                        status_done.add_css_class("error");
                                        if !err_detail.trim().is_empty() {
                                            df_buf_done.set_text(&err_detail);
                                            df_done.set_visible(true);
                                        }
                                        match loc {
                                            UiLocale::ZhCn => {
                                                format!("撤销恢复历史备份失败：{err_detail}")
                                            }
                                            UiLocale::EnUs => {
                                                format!("Failed restoring backup: {err_detail}")
                                            }
                                        }
                                    }
                                };
                                status_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });

        let failed_u = Rc::clone(&load_failed);
        let busy_u = Rc::clone(&mutation_busy);
        let coord_u_click = coord.clone();
        btn_undo.connect_clicked(move |btn_clicked| {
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
            let sel = dd_w.selected();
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
                let body = if loc.is_zh() {
                    format!(
                        "即将通过管理员权限将系统文件 {} 还原到最近一次备份内容。是否继续？",
                        entry.path.display()
                    )
                } else {
                    format!(
                        "Restore system file {} to its most recent local backup via Polkit administrator authentication?",
                        entry.path.display()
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

}
