//! Category/search filtering, async file loader, dirty guard, and `LoaderHandles`.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigCatalogEntry, ConfigCategory};

use super::super::ConfigsAuditHooks;
use super::editor_ui::EditorUi;
use super::helpers::{
    can_edit_editor_buffer, can_save_editor_buffer, can_undo_editor_buffer,
    can_validate_editor_buffer, confirm_discard_unsaved, format_backup_count_badge,
    format_count_badge, should_apply_async_editor_result,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, score_search_match, set_badge_state, set_pill_active,
};
use crate::runtime::StudioRuntime;

#[derive(Clone)]
pub(super) struct LoaderHandles {
    pub(super) load_selected_entry: Rc<dyn Fn(usize)>,
    pub(super) set_nav_controls_sensitive: Rc<dyn Fn(bool)>,
}

pub(super) fn wire_file_loader(
    ui: &EditorUi,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> LoaderHandles {
    let active_cat = ui.active_cat.clone();
    let cat_btns_rc = ui.cat_btns_rc.clone();
    let config_search = ui.config_search.clone();
    let file_str_list = ui.file_str_list.clone();
    let file_dd = ui.file_dd.clone();
    let file_desc_lbl = ui.file_desc_lbl.clone();
    let file_path_lbl = ui.file_path_lbl.clone();
    let match_count_badge = ui.match_count_badge.clone();
    let backup_count_badge = ui.backup_count_badge.clone();
    let ro_badge = ui.ro_badge.clone();
    let editor_buffer = ui.editor_buffer.clone();
    let editor_view = ui.editor_view.clone();
    let diff_buffer = ui.diff_buffer.clone();
    let diff_scroll = ui.diff_scroll.clone();
    let editor_status_lbl = ui.editor_status_lbl.clone();
    let btn_copy_path = ui.btn_copy_path.clone();
    let btn_diff = ui.btn_diff.clone();
    let btn_validate = ui.btn_validate.clone();
    let btn_save = ui.btn_save.clone();
    let btn_undo = ui.btn_undo.clone();
    let visible_entries = ui.visible_entries.clone();
    let suppress_dd = ui.suppress_dd.clone();
    let loaded_text = ui.loaded_text.clone();
    let suppress_dirty = ui.suppress_dirty.clone();
    let current_file_idx = ui.current_file_idx.clone();
    let current_spec_id = ui.current_spec_id.clone();
    let file_gen = ui.file_gen.clone();
    let load_failed = ui.load_failed.clone();
    let mutation_busy = ui.mutation_busy.clone();
    let ro_tip = ui.ro_tip;
    let set_nav_controls_sensitive: Rc<dyn Fn(bool)> = {
        let dd_n = file_dd.clone();
        let search_n = config_search.clone();
        let cats_n = Rc::clone(&cat_btns_rc);
        Rc::new(move |sens: bool| {
            dd_n.set_sensitive(sens);
            search_n.set_sensitive(sens);
            for (_, b) in cats_n.iter() {
                b.set_sensitive(sens);
            }
        })
    };

    {
        let buf_c = editor_buffer.clone();
        let loaded_c = Rc::clone(&loaded_text);
        let sup_d = Rc::clone(&suppress_dirty);
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        let failed_c = Rc::clone(&load_failed);
        editor_buffer.connect_changed(move |_| {
            if sup_d.get() || failed_c.get() {
                return;
            }
            let cur = buf_c
                .text(&buf_c.start_iter(), &buf_c.end_iter(), false)
                .to_string();
            dirty_flag.set(cur != *loaded_c.borrow());
        });
    }

    let load_selected_entry: Rc<dyn Fn(usize)> = {
        let entries_ref = Rc::clone(&visible_entries);
        let mgr = Arc::clone(&runtime.config_mgr);
        let rt = runtime.clone();
        let coord_l = coord.clone();
        let buf = editor_buffer.clone();
        let view = editor_view.clone();
        let desc_w = file_desc_lbl;
        let path_w = file_path_lbl;
        let copy_path_w = btn_copy_path;
        let ro_w = ro_badge;
        let bak_w = backup_count_badge.clone();
        let btn_diff_w = btn_diff.clone();
        let btn_save_w = btn_save.clone();
        let btn_val_w = btn_validate.clone();
        let btn_undo_w = btn_undo.clone();
        let df_buf = diff_buffer.clone();
        let diff_sc = diff_scroll.clone();
        let status_w = editor_status_lbl.clone();
        let loaded_c = Rc::clone(&loaded_text);
        let sup_d = Rc::clone(&suppress_dirty);
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        let cur_idx_ref = Rc::clone(&current_file_idx);
        let cur_spec_ref = Rc::clone(&current_spec_id);
        let gen_ref = Rc::clone(&file_gen);
        let failed_ref = Rc::clone(&load_failed);
        let busy_ref = Rc::clone(&mutation_busy);
        let global_ro = runtime.read_only_mode;

        Rc::new(move |idx: usize| {
            if busy_ref.get() {
                return;
            }
            let entry_opt = if idx == gtk4::INVALID_LIST_POSITION as usize {
                None
            } else {
                entries_ref.borrow().get(idx).cloned()
            };
            let target_gen = gen_ref.get().wrapping_add(1);
            gen_ref.set(target_gen);

            let Some(entry) = entry_opt else {
                cur_idx_ref.set(gtk4::INVALID_LIST_POSITION);
                *cur_spec_ref.borrow_mut() = None;
                failed_ref.set(false);
                diff_sc.set_visible(false);
                sup_d.set(true);
                buf.set_text("");
                *loaded_c.borrow_mut() = String::new();
                sup_d.set(false);
                dirty_flag.set(false);
                view.set_editable(false);
                desc_w.set_text("");
                path_w.set_text("");
                path_w.set_tooltip_text(None);
                copy_path_w.set_sensitive(false);
                set_badge_state(&ro_w, BadgeKind::Neutral, tr(loc, "无配置文件", "No Configs"));
                set_badge_state(&bak_w, BadgeKind::Neutral, &format_backup_count_badge(0, loc));
                btn_diff_w.set_sensitive(false);
                btn_save_w.set_sensitive(false);
                btn_val_w.set_sensitive(false);
                btn_undo_w.set_sensitive(false);
                status_w.remove_css_class("error");
                status_w.set_text(tr(
                    loc,
                    "当前分类或搜索条件下暂无匹配的配置文件。",
                    "No matching configuration files found.",
                ));
                return;
            };

            cur_idx_ref.set(idx as u32);
            let target_spec_id = entry.id.clone();
            *cur_spec_ref.borrow_mut() = Some(target_spec_id.clone());
            failed_ref.set(false);
            diff_sc.set_visible(false);

            // Lock editor and actions while reading asynchronously so stale edits cannot occur.
            sup_d.set(true);
            buf.set_text("");
            *loaded_c.borrow_mut() = String::new();
            sup_d.set(false);
            dirty_flag.set(false);
            view.set_editable(false);
            btn_diff_w.set_sensitive(false);
            btn_save_w.set_sensitive(false);
            btn_val_w.set_sensitive(false);
            btn_undo_w.set_sensitive(false);

            let abs_path = if entry.path.is_absolute() {
                entry.path.clone()
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("/"))
                    .join(&entry.path)
            };
            let path_str = abs_path.display().to_string();
            desc_w.set_text(entry.description(loc.is_zh()));
            path_w.set_text(&path_str);
            path_w.set_tooltip_text(Some(&path_str));
            copy_path_w.set_sensitive(true);
            set_badge_state(&ro_w, BadgeKind::Neutral, tr(loc, "读取中…", "Loading…"));
            set_badge_state(&bak_w, BadgeKind::Neutral, tr(loc, "统计中…", "Checking…"));
            status_w.remove_css_class("error");
            status_w.set_text(tr(
                loc,
                "正在后台读取配置文件与备份记录…",
                "Loading configuration file and backup metadata...",
            ));

            let mgr_bg = Arc::clone(&mgr);
            let spec_bg = target_spec_id.clone();
            let entry_ro = entry.read_only;
            let entry_polkit = entry.requires_polkit;
            let entry_exists = entry.exists;

            let gen_done = Rc::clone(&gen_ref);
            let cur_spec_done = Rc::clone(&cur_spec_ref);
            let failed_done = Rc::clone(&failed_ref);
            let busy_done = Rc::clone(&busy_ref);
            let buf_done = buf.clone();
            let view_done = view.clone();
            let ro_done = ro_w.clone();
            let bak_done = bak_w.clone();
            let diff_done = btn_diff_w.clone();
            let save_done = btn_save_w.clone();
            let val_done = btn_val_w.clone();
            let undo_done = btn_undo_w.clone();
            let df_buf_done = df_buf.clone();
            let df_sc_done = diff_sc.clone();
            let status_done = status_w.clone();
            let loaded_done = Rc::clone(&loaded_c);
            let sup_done = Rc::clone(&sup_d);
            let dirty_done = Rc::clone(&dirty_flag);

            coord_l.spawn_scoped(
                &rt,
                async move {
                    let read_res = tokio::task::spawn_blocking(move || {
                        let content = mgr_bg
                            .read_config_text(&spec_bg)
                            .map_err(|e| e.to_string());
                        let backups = mgr_bg.list_backups(&spec_bg);
                        (content, backups.len())
                    })
                    .await;
                    match read_res {
                        Ok(pair) => pair,
                        Err(join_err) => (Err(join_err.to_string()), 0),
                    }
                },
                move |(content_res, backup_count)| {
                    if !should_apply_async_editor_result(
                        gen_done.get(),
                        target_gen,
                        cur_spec_done.borrow().as_deref(),
                        &target_spec_id,
                    ) {
                        return;
                    }

                    let busy = busy_done.get();
                    match content_res {
                        Err(err_msg) => {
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
                            save_done.set_tooltip_text(Some(tr(
                                loc,
                                "文件读取失败，已锁定保存以防空内容覆盖原文件",
                                "File read failed; saving is locked to prevent overwriting with empty content",
                            )));
                            set_badge_state(&ro_done, BadgeKind::Err, tr(loc, "读取失败", "Read Error"));
                            set_badge_state(
                                &bak_done,
                                if backup_count > 0 {
                                    BadgeKind::Ok
                                } else {
                                    BadgeKind::Neutral
                                },
                                &format_backup_count_badge(backup_count, loc),
                            );
                            df_buf_done.set_text(&err_msg);
                            df_sc_done.set_visible(true);
                            status_done.add_css_class("error");
                            status_done.set_text(&match loc {
                                UiLocale::ZhCn => format!(
                                    "读取配置文件失败，已锁定编辑与保存以防空内容覆盖原文件：{err_msg}"
                                ),
                                UiLocale::EnUs => format!(
                                    "Failed reading configuration file; editing and saving are locked to prevent overwriting with empty content: {err_msg}"
                                ),
                            });
                        }
                        Ok(content) => {
                            failed_done.set(false);
                            df_sc_done.set_visible(false);
                            sup_done.set(true);
                            buf_done.set_text(&content);
                            *loaded_done.borrow_mut() = content;
                            sup_done.set(false);
                            dirty_done.set(false);
                            view_done.set_editable(can_edit_editor_buffer(
                                entry_ro, global_ro, false, busy,
                            ));
                            diff_done.set_sensitive(!busy);
                            save_done.set_sensitive(can_save_editor_buffer(
                                entry_ro, global_ro, false, busy,
                            ));
                            val_done.set_sensitive(can_validate_editor_buffer(
                                entry_ro, false, busy,
                            ));
                            undo_done.set_sensitive(can_undo_editor_buffer(
                                entry_ro,
                                global_ro,
                                false,
                                busy,
                                backup_count,
                            ));
                            status_done.remove_css_class("error");

                            if entry_ro {
                                set_badge_state(
                                    &ro_done,
                                    BadgeKind::Warn,
                                    tr(loc, "系统只读", "Read-Only"),
                                );
                                save_done.set_tooltip_text(Some(tr(
                                    loc,
                                    "系统级只读配置不可保存修改",
                                    "Read-only system file cannot be modified",
                                )));
                                undo_done.set_tooltip_text(None);
                                set_badge_state(
                                    &bak_done,
                                    BadgeKind::Neutral,
                                    tr(loc, "只读文件", "Read-Only"),
                                );
                                status_done.set_text(tr(
                                    loc,
                                    "当前为关键系统只读保护文件，禁止直接改写以防系统无法启动。",
                                    "Protected critical system configuration; read-only view only.",
                                ));
                            } else if global_ro {
                                set_badge_state(
                                    &ro_done,
                                    BadgeKind::Warn,
                                    tr(loc, "只读预览", "Preview Mode"),
                                );
                                save_done.set_tooltip_text(Some(ro_tip));
                                undo_done.set_tooltip_text(Some(ro_tip));
                                set_badge_state(
                                    &bak_done,
                                    BadgeKind::Neutral,
                                    &format_backup_count_badge(backup_count, loc),
                                );
                                status_done.set_text(tr(
                                    loc,
                                    "当前处于只读预览模式，仅允许只读检视、对比差异与校验语法。",
                                    "Read-only preview mode active; inspection, diff, and syntax validation remain enabled.",
                                ));
                            } else if entry_polkit {
                                set_badge_state(
                                    &ro_done,
                                    BadgeKind::Warn,
                                    tr(loc, "管理员鉴权", "Polkit Admin"),
                                );
                                save_done.set_tooltip_text(Some(tr(
                                    loc,
                                    "校验语法并请求管理员鉴权保存到 /etc（Ctrl+S）",
                                    "Validate syntax, backup locally, and save to /etc via Polkit (Ctrl+S)",
                                )));
                                undo_done.set_tooltip_text(Some(tr(
                                    loc,
                                    "请求管理员鉴权并恢复最近一次备份",
                                    "Restore most recent backup via Polkit",
                                )));
                                set_badge_state(
                                    &bak_done,
                                    if backup_count == 0 {
                                        BadgeKind::Neutral
                                    } else {
                                        BadgeKind::Ok
                                    },
                                    &format_backup_count_badge(backup_count, loc),
                                );
                                status_done.set_text(if entry_exists {
                                    tr(
                                        loc,
                                        "系统底层配置文件：保存或撤销前将自动备份并请求管理员鉴权。",
                                        "Editable /etc system file: creates local backup and requests Polkit authorization on save or undo.",
                                    )
                                } else {
                                    tr(
                                        loc,
                                        "该 /etc 配置文件尚未创建，鉴权保存后将按规范权限自动新建。",
                                        "Target /etc file does not exist yet; saving via Polkit will create it with 0644 permissions.",
                                    )
                                });
                            } else {
                                set_badge_state(
                                    &ro_done,
                                    BadgeKind::Accent,
                                    tr(loc, "可编辑配置", "Editable"),
                                );
                                save_done.set_tooltip_text(Some(tr(
                                    loc,
                                    "校验语法并保存配置（Ctrl+S）",
                                    "Validate syntax and save configuration (Ctrl+S)",
                                )));
                                undo_done.set_tooltip_text(None);
                                set_badge_state(
                                    &bak_done,
                                    if backup_count == 0 {
                                        BadgeKind::Neutral
                                    } else {
                                        BadgeKind::Ok
                                    },
                                    &format_backup_count_badge(backup_count, loc),
                                );
                                status_done.set_text(if entry_exists {
                                    tr(
                                        loc,
                                        "已加载配置文件内容，可预览差异或执行语法校验。",
                                        "Configuration loaded. Ready to preview diff or validate syntax.",
                                    )
                                } else {
                                    tr(
                                        loc,
                                        "该配置文件尚未存在于磁盘，填写内容并保存后将自动新建。",
                                        "Configuration file does not exist on disk yet; saving will create it.",
                                    )
                                });
                            }
                        }
                    }
                },
            );
        })
    };

    {
        let reload_fn = Rc::clone(&load_selected_entry);
        let idx_ref = Rc::clone(&current_file_idx);
        let busy_hook = Rc::clone(&mutation_busy);
        *hooks.reload_active_editor.borrow_mut() = Some(Rc::new(move || {
            if busy_hook.get() {
                return;
            }
            let idx = idx_ref.get();
            if idx != gtk4::INVALID_LIST_POSITION {
                reload_fn(idx as usize);
            }
        }));
    }

    type PopulateEntriesFn = Rc<dyn Fn(ConfigCategory, &str)>;
    let populate_entries_fn: PopulateEntriesFn = {
        let mgr = Arc::clone(&runtime.config_mgr);
        let list_model = file_str_list;
        let dd_w = file_dd.clone();
        let entries_ref = Rc::clone(&visible_entries);
        let sup = Rc::clone(&suppress_dd);
        let load_fn = Rc::clone(&load_selected_entry);
        let count_b = match_count_badge;
        let dirty_ref = Rc::clone(&coord.editor_dirty);
        let cur_spec_ref = Rc::clone(&current_spec_id);
        let cur_idx_ref = Rc::clone(&current_file_idx);

        Rc::new(move |cat: ConfigCategory, query: &str| {
            sup.set(true);
            let old_len = list_model.n_items();
            let q_trimmed = query.trim();
            let all = mgr.catalog();
            let matching: Vec<ConfigCatalogEntry> = if q_trimmed.is_empty() {
                all.into_iter().filter(|e| e.category == cat).collect()
            } else {
                let mut scored: Vec<(u32, usize, ConfigCatalogEntry)> = all
                    .into_iter()
                    .enumerate()
                    .filter_map(|(ord, entry)| {
                        let p_str = entry.path.display().to_string();
                        score_search_match(
                            q_trimmed,
                            &[
                                entry.title(loc.is_zh()),
                                entry.title(!loc.is_zh()),
                                &entry.id,
                                &p_str,
                            ],
                            &[
                                entry.description(loc.is_zh()),
                                entry.description(!loc.is_zh()),
                            ],
                        )
                        .map(|score| (score, ord, entry))
                    })
                    .collect();
                scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                scored.into_iter().map(|(_, _, e)| e).collect()
            };

            let titles: Vec<&str> = matching.iter().map(|e| e.title(loc.is_zh())).collect();
            count_b.set_text(&format_count_badge(matching.len(), loc));
            list_model.splice(0, old_len, &titles);

            let prev_id = cur_spec_ref.borrow().clone();
            let preserved_pos = prev_id
                .as_deref()
                .and_then(|id| matching.iter().position(|e| e.id == id));

            *entries_ref.borrow_mut() = matching;

            if let Some(pos) = preserved_pos {
                cur_idx_ref.set(pos as u32);
                dd_w.set_selected(pos as u32);
                sup.set(false);
            } else if dirty_ref.get() {
                cur_idx_ref.set(gtk4::INVALID_LIST_POSITION);
                dd_w.set_selected(gtk4::INVALID_LIST_POSITION);
                sup.set(false);
            } else {
                dd_w.set_selected(0);
                sup.set(false);
                load_fn(0);
            }
        })
    };

    {
        let pop_hook = Rc::clone(&populate_entries_fn);
        let cat_hook = Rc::clone(&active_cat);
        let search_hook = config_search.clone();
        let reload_hook = Rc::clone(&load_selected_entry);
        let idx_hook = Rc::clone(&current_file_idx);
        let dirty_hook = Rc::clone(&coord.editor_dirty);
        let busy_hook = Rc::clone(&mutation_busy);
        *hooks.refresh_editor_catalog.borrow_mut() = Some(Rc::new(move || {
            if busy_hook.get() {
                return;
            }
            pop_hook(cat_hook.get(), &search_hook.text());
            let idx = idx_hook.get();
            if !dirty_hook.get() && idx != gtk4::INVALID_LIST_POSITION {
                reload_hook(idx as usize);
            }
        }));
    }

    populate_entries_fn(ConfigCategory::NiriModules, "");

    {
        let pop_s = Rc::clone(&populate_entries_fn);
        let active_c = Rc::clone(&active_cat);
        let busy_s = Rc::clone(&mutation_busy);
        config_search.connect_search_changed(move |se| {
            if busy_s.get() {
                return;
            }
            pop_s(active_c.get(), &se.text());
        });
    }

    {
        let sup = Rc::clone(&suppress_dd);
        let load_fn = Rc::clone(&load_selected_entry);
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        let cur_idx_ref = Rc::clone(&current_file_idx);
        let busy_dd = Rc::clone(&mutation_busy);
        file_dd.connect_selected_notify(move |dd| {
            if sup.get() {
                return;
            }
            if busy_dd.get() {
                sup.set(true);
                dd.set_selected(cur_idx_ref.get());
                sup.set(false);
                return;
            }
            let raw_next = dd.selected();
            if raw_next == gtk4::INVALID_LIST_POSITION {
                return;
            }
            let next_idx = raw_next as usize;
            let prev_idx = cur_idx_ref.get();
            if raw_next == prev_idx {
                return;
            }
            if !dirty_flag.get() {
                load_fn(next_idx);
                return;
            }
            let load_ok = Rc::clone(&load_fn);
            let dirty_ok = Rc::clone(&dirty_flag);
            let dd_cancel = dd.clone();
            let sup_cancel = Rc::clone(&sup);
            confirm_discard_unsaved(
                dd.upcast_ref::<gtk4::Widget>(),
                loc,
                move || {
                    dirty_ok.set(false);
                    load_ok(next_idx);
                },
                move || {
                    sup_cancel.set(true);
                    dd_cancel.set_selected(prev_idx);
                    sup_cancel.set(false);
                },
            );
        });
    }

    for (cat_val, btn) in cat_btns_rc.iter() {
        let target_cat = *cat_val;
        let active_c = Rc::clone(&active_cat);
        let all_b = Rc::clone(&cat_btns_rc);
        let pop_c = Rc::clone(&populate_entries_fn);
        let search_c = config_search.clone();
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        let busy_c = Rc::clone(&mutation_busy);
        btn.connect_clicked(move |b| {
            if busy_c.get() {
                return;
            }
            let had_search = !search_c.text().trim().is_empty();
            if active_c.get() == target_cat && !had_search {
                return;
            }
            let apply_cat = {
                let active_c2 = Rc::clone(&active_c);
                let all_b2 = Rc::clone(&all_b);
                let pop_c2 = Rc::clone(&pop_c);
                let search_c2 = search_c.clone();
                let busy_c2 = Rc::clone(&busy_c);
                move || {
                    if busy_c2.get() {
                        return;
                    }
                    active_c2.set(target_cat);
                    for (c, btn_item) in all_b2.iter() {
                        set_pill_active(btn_item, *c == target_cat);
                    }
                    if !search_c2.text().is_empty() {
                        search_c2.set_text("");
                    } else {
                        pop_c2(target_cat, "");
                    }
                }
            };
            if !dirty_flag.get() {
                apply_cat();
                return;
            }
            let dirty_ok = Rc::clone(&dirty_flag);
            confirm_discard_unsaved(
                b.upcast_ref::<gtk4::Widget>(),
                loc,
                move || {
                    dirty_ok.set(false);
                    apply_cat();
                },
                || {},
            );
        });
    }


    LoaderHandles {
        load_selected_entry,
        set_nav_controls_sensitive,
    }
}
