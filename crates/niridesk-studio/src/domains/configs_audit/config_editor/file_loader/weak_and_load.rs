//! Weak widget handles, safe display-path/access-tier helpers, and cycle-free async file loader
//! for `configs_audit::config_editor::file_loader`.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::glib;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::editor_ui::EditorUi;
use super::super::helpers::{
    EDITOR_ERROR_MAX_CHARS, can_edit_editor_buffer, can_save_editor_buffer, can_undo_editor_buffer,
    can_validate_editor_buffer, format_backup_count_badge, sanitize_editor_display_text,
    should_apply_async_editor_result,
};
use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

#[derive(Clone)]
pub(super) struct WeakLoaderWidgets {
    pub(super) editor_buffer: glib::WeakRef<gtk4::TextBuffer>,
    pub(super) editor_view: glib::WeakRef<gtk4::TextView>,
    pub(super) file_desc_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) file_path_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) btn_copy_path: glib::WeakRef<gtk4::Button>,
    pub(super) ro_badge: glib::WeakRef<gtk4::Label>,
    pub(super) backup_count_badge: glib::WeakRef<gtk4::Label>,
    pub(super) btn_diff: glib::WeakRef<gtk4::Button>,
    pub(super) btn_save: glib::WeakRef<gtk4::Button>,
    pub(super) btn_validate: glib::WeakRef<gtk4::Button>,
    pub(super) btn_undo: glib::WeakRef<gtk4::Button>,
    pub(super) diff_buffer: glib::WeakRef<gtk4::TextBuffer>,
    pub(super) diff_scroll: glib::WeakRef<gtk4::ScrolledWindow>,
    pub(super) editor_status_lbl: glib::WeakRef<gtk4::Label>,
}

pub(super) struct EditorAccessTierCopy {
    pub(super) ro_kind: BadgeKind,
    pub(super) ro_label: &'static str,
    pub(super) save_tooltip: &'static str,
    pub(super) undo_tooltip: Option<&'static str>,
    pub(super) backup_kind: BadgeKind,
    pub(super) backup_label: String,
    pub(super) status_text: &'static str,
}

/// Returns `true` for Unicode Bidi overrides/isolates, directional marks, and invisible format
/// chars that can spoof visual order in UI labels or tooltips.
const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Resolve a relative catalog path against `current_dir` (fallback `/`), collapse whitespace
/// before dropping remaining controls, and strip Bidi/invisible formatting chars for UI display.
pub(super) fn format_display_config_path(path: &Path) -> String {
    let abs_path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    };
    let raw = abs_path.display().to_string();
    let mut cleaned = String::with_capacity(raw.len());
    let mut prev_space = true;
    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        cleaned.push(c);
        prev_space = false;
    }
    while cleaned.ends_with(' ') {
        cleaned.pop();
    }
    cleaned
}

pub(super) fn resolve_editor_access_tier_copy(
    entry_ro: bool,
    global_ro: bool,
    entry_polkit: bool,
    entry_exists: bool,
    backup_count: usize,
    ro_tip: &'static str,
    loc: UiLocale,
) -> EditorAccessTierCopy {
    if entry_ro {
        EditorAccessTierCopy {
            ro_kind: BadgeKind::Warn,
            ro_label: tr(loc, "系统只读", "Read-Only"),
            save_tooltip: tr(
                loc,
                "系统级只读配置不可保存修改",
                "Read-only system file cannot be modified",
            ),
            undo_tooltip: None,
            backup_kind: BadgeKind::Neutral,
            backup_label: tr(loc, "只读文件", "Read-Only").to_string(),
            status_text: tr(
                loc,
                "当前为关键系统只读保护文件，禁止直接改写以防系统无法启动。",
                "Protected critical system configuration; read-only view only.",
            ),
        }
    } else if global_ro {
        EditorAccessTierCopy {
            ro_kind: BadgeKind::Warn,
            ro_label: tr(loc, "只读预览", "Preview Mode"),
            save_tooltip: ro_tip,
            undo_tooltip: Some(ro_tip),
            backup_kind: BadgeKind::Neutral,
            backup_label: format_backup_count_badge(backup_count, loc),
            status_text: tr(
                loc,
                "当前处于只读预览模式，仅允许只读检视、对比差异与校验语法。",
                "Read-only preview mode active; inspection, diff, and syntax validation remain enabled.",
            ),
        }
    } else if entry_polkit {
        EditorAccessTierCopy {
            ro_kind: BadgeKind::Warn,
            ro_label: tr(loc, "管理员鉴权", "Polkit Admin"),
            save_tooltip: tr(
                loc,
                "校验语法并请求管理员鉴权保存到 /etc（Ctrl+S）",
                "Validate syntax, backup locally, and save to /etc via Polkit (Ctrl+S)",
            ),
            undo_tooltip: Some(tr(
                loc,
                "请求管理员鉴权并恢复最近一次备份",
                "Restore most recent backup via Polkit",
            )),
            backup_kind: if backup_count == 0 {
                BadgeKind::Neutral
            } else {
                BadgeKind::Ok
            },
            backup_label: format_backup_count_badge(backup_count, loc),
            status_text: if entry_exists {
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
            },
        }
    } else {
        EditorAccessTierCopy {
            ro_kind: BadgeKind::Accent,
            ro_label: tr(loc, "可编辑配置", "Editable"),
            save_tooltip: tr(
                loc,
                "校验语法并保存配置（Ctrl+S）",
                "Validate syntax and save configuration (Ctrl+S)",
            ),
            undo_tooltip: None,
            backup_kind: if backup_count == 0 {
                BadgeKind::Neutral
            } else {
                BadgeKind::Ok
            },
            backup_label: format_backup_count_badge(backup_count, loc),
            status_text: if entry_exists {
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
            },
        }
    }
}

pub(super) fn build_load_selected_entry(
    widgets: &WeakLoaderWidgets,
    ui: &EditorUi,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> Rc<dyn Fn(usize)> {
    let entries_ref = Rc::clone(&ui.visible_entries);
    let mgr = Arc::clone(&runtime.config_mgr);
    let rt = runtime.clone();
    let coord_l = coord.clone();
    let w = widgets.clone();
    let loaded_c = Rc::clone(&ui.loaded_text);
    let sup_d = Rc::clone(&ui.suppress_dirty);
    let dirty_flag = Rc::clone(&coord.editor_dirty);
    let cur_idx_ref = Rc::clone(&ui.current_file_idx);
    let cur_spec_ref = Rc::clone(&ui.current_spec_id);
    let gen_ref = Rc::clone(&ui.file_gen);
    let failed_ref = Rc::clone(&ui.load_failed);
    let busy_ref = Rc::clone(&ui.mutation_busy);
    let global_ro = runtime.read_only_mode;
    let ro_tip = ui.ro_tip;

    Rc::new(move |idx: usize| {
        if busy_ref.get() {
            return;
        }
        let (
            Some(buf),
            Some(view),
            Some(desc_w),
            Some(path_w),
            Some(copy_path_w),
            Some(ro_w),
            Some(bak_w),
            Some(btn_diff_w),
            Some(btn_save_w),
            Some(btn_val_w),
            Some(btn_undo_w),
            Some(diff_sc),
            Some(status_w),
        ) = (
            w.editor_buffer.upgrade(),
            w.editor_view.upgrade(),
            w.file_desc_lbl.upgrade(),
            w.file_path_lbl.upgrade(),
            w.btn_copy_path.upgrade(),
            w.ro_badge.upgrade(),
            w.backup_count_badge.upgrade(),
            w.btn_diff.upgrade(),
            w.btn_save.upgrade(),
            w.btn_validate.upgrade(),
            w.btn_undo.upgrade(),
            w.diff_scroll.upgrade(),
            w.editor_status_lbl.upgrade(),
        )
        else {
            return;
        };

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

        let path_str = format_display_config_path(&entry.path);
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
        let w_done = w.clone();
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
                let (
                    Some(buf_done),
                    Some(view_done),
                    Some(ro_done),
                    Some(bak_done),
                    Some(diff_done),
                    Some(save_done),
                    Some(val_done),
                    Some(undo_done),
                    Some(df_buf_done),
                    Some(df_sc_done),
                    Some(status_done),
                ) = (
                    w_done.editor_buffer.upgrade(),
                    w_done.editor_view.upgrade(),
                    w_done.ro_badge.upgrade(),
                    w_done.backup_count_badge.upgrade(),
                    w_done.btn_diff.upgrade(),
                    w_done.btn_save.upgrade(),
                    w_done.btn_validate.upgrade(),
                    w_done.btn_undo.upgrade(),
                    w_done.diff_buffer.upgrade(),
                    w_done.diff_scroll.upgrade(),
                    w_done.editor_status_lbl.upgrade(),
                )
                else {
                    return;
                };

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
                        let safe_err = sanitize_editor_display_text(&err_msg, EDITOR_ERROR_MAX_CHARS);
                        status_done.set_text(&match loc {
                            UiLocale::ZhCn => format!(
                                "读取配置文件失败，已锁定编辑与保存以防空内容覆盖原文件：{safe_err}"
                            ),
                            UiLocale::EnUs => format!(
                                "Failed reading configuration file; editing and saving are locked to prevent overwriting with empty content: {safe_err}"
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
                        val_done.set_sensitive(can_validate_editor_buffer(entry_ro, false, busy));
                        undo_done.set_sensitive(can_undo_editor_buffer(
                            entry_ro,
                            global_ro,
                            false,
                            busy,
                            backup_count,
                        ));
                        status_done.remove_css_class("error");

                        let tier = resolve_editor_access_tier_copy(
                            entry_ro,
                            global_ro,
                            entry_polkit,
                            entry_exists,
                            backup_count,
                            ro_tip,
                            loc,
                        );
                        set_badge_state(&ro_done, tier.ro_kind, tier.ro_label);
                        save_done.set_tooltip_text(Some(tier.save_tooltip));
                        undo_done.set_tooltip_text(tier.undo_tooltip);
                        set_badge_state(&bak_done, tier.backup_kind, &tier.backup_label);
                        status_done.set_text(tier.status_text);
                    }
                }
            },
        );
    })
}
