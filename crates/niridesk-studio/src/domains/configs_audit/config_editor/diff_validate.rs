//! Async unified diff preview and syntax validation buttons for `"configs-editor"`.

use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::editor_ui::EditorUi;
use super::helpers::{
    EDITOR_ERROR_MAX_CHARS, can_validate_editor_buffer, sanitize_editor_display_text,
    should_apply_async_editor_result,
};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) fn wire_diff_and_validate(
    ui: &EditorUi,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let file_dd = ui.file_dd.clone();
    let editor_buffer = ui.editor_buffer.clone();
    let diff_buffer = ui.diff_buffer.clone();
    let diff_scroll = ui.diff_scroll.clone();
    let editor_status_lbl = ui.editor_status_lbl.clone();
    let btn_diff = ui.btn_diff.clone();
    let btn_validate = ui.btn_validate.clone();
    let visible_entries = ui.visible_entries.clone();
    let current_spec_id = ui.current_spec_id.clone();
    let file_gen = ui.file_gen.clone();
    let load_failed = ui.load_failed.clone();
    let mutation_busy = ui.mutation_busy.clone();
    let no_selection_msg = ui.no_selection_msg;
    // Preview Diff button (async via `spawn_blocking`, generation-guarded)
    {
        let entries_ref = Rc::clone(&visible_entries);
        let dd_w = file_dd.clone();
        let mgr = Arc::clone(&runtime.config_mgr);
        let rt = runtime.clone();
        let ed_buf = editor_buffer.clone();
        let df_buf = diff_buffer.clone();
        let df_sc = diff_scroll.clone();
        let status_w = editor_status_lbl.clone();
        let gen_ref = Rc::clone(&file_gen);
        let cur_spec_ref = Rc::clone(&current_spec_id);
        let failed_ref = Rc::clone(&load_failed);
        let busy_ref = Rc::clone(&mutation_busy);
        let coord_d = coord.clone();
        // Weak ref breaks the `btn_diff -> connect_clicked -> btn_diff` self-cycle.
        let btn_diff_self = btn_diff.downgrade();

        btn_diff.connect_clicked(move |_| {
            if busy_ref.get() {
                return;
            }
            if failed_ref.get() {
                coord_d.toast(tr(
                    loc,
                    "当前配置文件读取失败，无法对比差异。",
                    "Active config failed to load; diff preview is unavailable.",
                ));
                return;
            }
            let sel = dd_w.selected();
            let entry_opt = (sel != gtk4::INVALID_LIST_POSITION)
                .then(|| entries_ref.borrow().get(sel as usize).cloned())
                .flatten();
            let Some(entry) = entry_opt else {
                coord_d.toast(no_selection_msg);
                return;
            };
            let target_gen = gen_ref.get();
            let target_spec_id = entry.id;
            let text = ed_buf
                .text(&ed_buf.start_iter(), &ed_buf.end_iter(), false)
                .to_string();
            let mgr_bg = Arc::clone(&mgr);
            let spec_bg = target_spec_id.clone();

            if let Some(b) = btn_diff_self.upgrade() {
                b.set_sensitive(false);
            }
            let gen_done = Rc::clone(&gen_ref);
            let cur_spec_done = Rc::clone(&cur_spec_ref);
            let failed_done = Rc::clone(&failed_ref);
            let busy_done = Rc::clone(&busy_ref);
            let df_buf_done = df_buf.clone();
            let df_sc_done = df_sc.clone();
            let status_done = status_w.clone();
            let btn_done = btn_diff_self.clone();

            coord_d.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        mgr_bg
                            .preview_diff(&spec_bg, &text)
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r)
                },
                move |res| {
                    if !should_apply_async_editor_result(
                        gen_done.get(),
                        target_gen,
                        cur_spec_done.borrow().as_deref(),
                        &target_spec_id,
                    ) {
                        return;
                    }
                    if let Some(b) = btn_done.upgrade() {
                        b.set_sensitive(!failed_done.get() && !busy_done.get());
                    }
                    match res {
                        Ok(diff) if diff.trim().is_empty() => {
                            df_sc_done.set_visible(false);
                            status_done.remove_css_class("error");
                            status_done.set_text(tr(
                                loc,
                                "编辑器内容与磁盘文件完全一致，无差异。",
                                "Editor buffer matches disk file; no differences found.",
                            ));
                        }
                        Ok(diff) => {
                            df_buf_done.set_text(&diff);
                            df_sc_done.set_visible(true);
                            status_done.remove_css_class("error");
                            status_done.set_text(tr(
                                loc,
                                "已生成统一差异对比预览。",
                                "Generated unified diff preview below.",
                            ));
                        }
                        Err(err) => {
                            df_buf_done.set_text(&err);
                            df_sc_done.set_visible(true);
                            status_done.add_css_class("error");
                            let safe_err =
                                sanitize_editor_display_text(&err, EDITOR_ERROR_MAX_CHARS);
                            status_done.set_text(&match loc {
                                UiLocale::ZhCn => {
                                    format!("读取磁盘原文件进行差异对比时失败：{safe_err}")
                                }
                                UiLocale::EnUs => {
                                    format!(
                                        "Failed reading disk file for unified diff preview: {safe_err}"
                                    )
                                }
                            });
                        }
                    }
                },
            );
        });
    }

    // Validate Syntax button (generation-guarded)
    {
        let entries_ref = Rc::clone(&visible_entries);
        let dd_w = file_dd.clone();
        let mgr = Arc::clone(&runtime.config_mgr);
        let rt = runtime.clone();
        let ed_buf = editor_buffer.clone();
        let df_buf = diff_buffer.clone();
        let df_sc = diff_scroll.clone();
        let status_w = editor_status_lbl.clone();
        // Weak ref breaks the `btn_validate -> connect_clicked -> btn_validate` self-cycle.
        let btn_val_self = btn_validate.downgrade();
        let coord_v = coord.clone();
        let gen_ref = Rc::clone(&file_gen);
        let cur_spec_ref = Rc::clone(&current_spec_id);
        let failed_ref = Rc::clone(&load_failed);
        let busy_ref = Rc::clone(&mutation_busy);

        btn_validate.connect_clicked(move |_| {
            if busy_ref.get() {
                return;
            }
            if failed_ref.get() {
                coord_v.toast(tr(
                    loc,
                    "当前配置文件读取失败，无法执行语法校验。",
                    "Active config failed to load; syntax validation is unavailable.",
                ));
                return;
            }
            let sel = dd_w.selected();
            let entry_opt = (sel != gtk4::INVALID_LIST_POSITION)
                .then(|| entries_ref.borrow().get(sel as usize).cloned())
                .flatten();
            let Some(entry) = entry_opt else {
                coord_v.toast(no_selection_msg);
                return;
            };
            if entry.read_only {
                return;
            }
            let target_gen = gen_ref.get();
            let target_spec_id = entry.id.clone();
            let entry_ro = entry.read_only;
            let proposed = ed_buf
                .text(&ed_buf.start_iter(), &ed_buf.end_iter(), false)
                .to_string();
            let spec_id = entry.id;
            let mgr_bg = Arc::clone(&mgr);
            if let Some(b) = btn_val_self.upgrade() {
                b.set_sensitive(false);
                b.set_label(tr(loc, "校验中…", "Validating…"));
            }
            status_w.remove_css_class("error");
            status_w.set_text(tr(loc, "正在执行语法校验…", "Validating configuration syntax..."));

            let status_done = status_w.clone();
            let btn_done = btn_val_self.clone();
            let df_buf_done = df_buf.clone();
            let df_sc_done = df_sc.clone();
            let coord_done = coord_v.clone();
            let gen_done = Rc::clone(&gen_ref);
            let cur_spec_done = Rc::clone(&cur_spec_ref);
            let failed_done = Rc::clone(&failed_ref);
            let busy_done = Rc::clone(&busy_ref);

            coord_v.spawn_scoped(
                &rt,
                async move {
                    mgr_bg
                        .validate_proposed_content(&spec_id, &proposed)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(b) = btn_done.upgrade() {
                        b.set_label(tr(loc, "语法校验", "Validate Syntax"));
                    }
                    if !should_apply_async_editor_result(
                        gen_done.get(),
                        target_gen,
                        cur_spec_done.borrow().as_deref(),
                        &target_spec_id,
                    ) {
                        return;
                    }
                    if let Some(b) = btn_done.upgrade() {
                        b.set_sensitive(can_validate_editor_buffer(
                            entry_ro,
                            failed_done.get(),
                            busy_done.get(),
                        ));
                    }
                    match res {
                        Ok(()) => {
                            df_sc_done.set_visible(false);
                            status_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "语法校验全部通过，可安全保存。",
                                "Syntax validation passed cleanly.",
                            );
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(err_detail) => {
                            if !err_detail.trim().is_empty() {
                                df_buf_done.set_text(&err_detail);
                                df_sc_done.set_visible(true);
                            }
                            status_done.add_css_class("error");
                            let msg = tr(
                                loc,
                                "语法校验未通过，已在下方输出具体错误详情。",
                                "Syntax validation failed. See detailed validator output below.",
                            );
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                    }
                },
            );
        });
    }

}
