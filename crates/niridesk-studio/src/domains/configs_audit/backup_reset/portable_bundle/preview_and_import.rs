//! Read-only tar-slip-safe preview and confirmed transactional import handlers for
//! `"configs-portable-bundle"`.
//!
//! - **Owns**: `wire_preview_button` (`FileDialog::open`) and `wire_import_button`
//!   (`confirm_destructive` + `import_portable_bundle_transactional`).
//! - **Does NOT own**: outer widget construction (`widgets_and_export.rs`) or sanitization helpers
//!   (`copy_and_sanitize.rs`).
//! - **Safety & Async Invariants**:
//!   - All dialog and async closures hold [`WeakBundleWidgets`] only (zero strong GTK cycles).
//!   - Raw `PathBuf` stays untouched for backend archive APIs; displayed archive/entry paths and
//!     error messages are sanitized with synced tooltips.
//!   - Post-import synchronous disk reads run inside `tokio::task::spawn_blocking`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AppearanceConfigFile, LanguageConfigFile, NiriAction, PortableBundlePreview,
    default_bundle_export_path, import_portable_bundle_transactional, load_user_desktop_state,
    preview_portable_bundle,
};

use super::copy_and_sanitize::{
    BUNDLE_ERROR_MAX_CHARS, BUNDLE_PATH_MAX_CHARS, format_bundle_category_badge,
    format_bundle_import_error, format_bundle_preview_error, format_bundle_preview_summary,
    sanitize_bundle_display_text,
};
use super::widgets_and_export::{BundleState, WeakBundleWidgets, apply_post_import_sync};
use crate::domains::configs_audit::ConfigsAuditHooks;
use crate::domains::configs_audit::backup_reset::snapshots_card::format_reload_warning_suffix;
use crate::domains::{
    BadgeKind, DomainCoordinator, clear_box_children, confirm_destructive, configure_ellipsize,
    set_badge_state,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

pub(super) fn format_bundle_count_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{count} 项文件")
    } else if count == 1 {
        "1 File".to_string()
    } else {
        format!("{count} Files")
    }
}

/// Clear stale preview manifest state, rows, panel visibility, and button sensitivity after a
/// successful transactional import.
pub(super) fn clear_imported_preview_state(
    state: &BundleState,
    widgets: &WeakBundleWidgets,
    read_only: bool,
) {
    *state.preview.borrow_mut() = None;
    if let Some(plb) = widgets.prev_list_box.upgrade() {
        clear_box_children(&plb);
    }
    if let Some(pp) = widgets.preview_panel.upgrade() {
        pp.set_visible(false);
    }
    widgets.sync_buttons(false, false, read_only);
}

fn populate_preview_rows(plb: &gtk4::Box, preview: &PortableBundlePreview, loc: UiLocale) {
    for entry in &preview.archive_entries {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let cat_lbl = gtk4::Label::new(Some(format_bundle_category_badge(entry.category, loc)));
        cat_lbl.add_css_class("nd-badge");
        row.append(&cat_lbl);

        let safe_entry = sanitize_bundle_display_text(&entry.archive_path, BUNDLE_PATH_MAX_CHARS);
        let path_lbl = gtk4::Label::new(Some(&safe_entry));
        path_lbl.set_tooltip_text(Some(&safe_entry));
        path_lbl.add_css_class("nd-caption");
        path_lbl.add_css_class("nd-user-content");
        path_lbl.set_halign(gtk4::Align::Start);
        path_lbl.set_hexpand(true);
        configure_ellipsize(&path_lbl, 52);
        row.append(&path_lbl);

        let sz_lbl = gtk4::Label::new(Some(&format_bytes_compact(entry.byte_len)));
        sz_lbl.add_css_class("nd-caption");
        sz_lbl.add_css_class("nd-tabular");
        row.append(&sz_lbl);

        let (ow_txt, ow_cls) = if entry.existing_target_will_overwrite {
            (tr(loc, "覆盖本地", "Overwrite"), "nd-badge-warn")
        } else {
            (tr(loc, "新增配置", "New"), "nd-badge-ok")
        };
        let ow_badge = gtk4::Label::new(Some(ow_txt));
        ow_badge.add_css_class("nd-badge");
        ow_badge.add_css_class(ow_cls);
        row.append(&ow_badge);
        plb.append(&row);
    }
}

fn render_preview_success(
    widgets: &WeakBundleWidgets,
    preview: &PortableBundlePreview,
    loc: UiLocale,
) -> String {
    let count = preview.archive_entries.len();
    let summary = format_bundle_preview_summary(
        count,
        preview.total_uncompressed_bytes,
        preview.has_niri_kdl,
        loc,
    );
    let safe_archive =
        sanitize_bundle_display_text(&preview.archive_path.to_string_lossy(), BUNDLE_PATH_MAX_CHARS);
    if let Some(ppl) = widgets.prev_path_lbl.upgrade() {
        ppl.set_text(&safe_archive);
        ppl.set_tooltip_text(Some(&safe_archive));
    }
    if let Some(pcb) = widgets.prev_count_badge.upgrade() {
        let badge_txt = format_bundle_count_badge(count, loc);
        set_badge_state(&pcb, BadgeKind::Ok, &badge_txt);
    }
    if let Some(plb) = widgets.prev_list_box.upgrade() {
        populate_preview_rows(&plb, preview, loc);
    }
    if let Some(pp) = widgets.preview_panel.upgrade() {
        pp.set_visible(true);
    }
    summary
}

pub(super) fn wire_preview_button(
    btn_preview: &gtk4::Button,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    widgets: &WeakBundleWidgets,
    state: &BundleState,
    loc: UiLocale,
) {
    let (rt, coord_p, widgets_p, st_p) =
        (runtime.clone(), coord.clone(), widgets.clone(), state.clone());

    btn_preview.connect_clicked(move |btn| {
        if st_p.busy.get() {
            return;
        }
        let filter = gtk4::FileFilter::new();
        filter.set_name(Some(tr(
            loc,
            "NiriDesk 便携迁移包 (*.tar.gz / *.tgz)",
            "NiriDesk Portable Bundles (*.tar.gz, *.tgz)",
        )));
        filter.add_pattern("*.tar.gz");
        filter.add_pattern("*.tgz");
        let filters = gtk4::gio::ListStore::new::<gtk4::FileFilter>();
        filters.append(&filter);

        let dialog = gtk4::FileDialog::builder()
            .title(tr(loc, "选择并安全预览便携迁移包", "Select & Preview Portable Migration Bundle"))
            .modal(true)
            .filters(&filters)
            .default_filter(&filter)
            .build();
        if let Some(def_dir) = default_bundle_export_path().parent() {
            dialog.set_initial_folder(Some(&gtk4::gio::File::for_path(def_dir)));
        }
        let parent_win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
        let (rt_c, coord_c, widgets_c, st_c) =
            (rt.clone(), coord_p.clone(), widgets_p.clone(), st_p.clone());

        dialog.open(parent_win.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
            if st_c.busy.get() {
                return;
            }
            let Ok(file) = res else { return };
            let Some(archive_path) = file.path() else { return };
            st_c.busy.set(true);
            widgets_c.sync_buttons(true, st_c.preview.borrow().is_some(), rt_c.read_only_mode);
            widgets_c.set_status(
                tr(
                    loc,
                    "正在执行路径穿越防线检查并解析迁移包内容…",
                    "Running tar-slip safety audit and inspecting bundle manifest...",
                ),
                false,
            );

            let (st_done, widgets_done, coord_done) =
                (st_c.clone(), widgets_c.clone(), coord_c.clone());
            let read_only = rt_c.read_only_mode;
            coord_c.spawn_scoped(
                &rt_c,
                async move { preview_portable_bundle(&archive_path).await },
                move |res| {
                    st_done.busy.set(false);
                    if let Some(plb) = widgets_done.prev_list_box.upgrade() {
                        clear_box_children(&plb);
                    }
                    match res {
                        Ok(preview) => {
                            let summary = render_preview_success(&widgets_done, &preview, loc);
                            *st_done.preview.borrow_mut() = Some(preview);
                            widgets_done.sync_buttons(false, true, read_only);
                            widgets_done.set_status(&summary, false);
                            coord_done.toast(&summary);
                        }
                        Err(err) => {
                            *st_done.preview.borrow_mut() = None;
                            if let Some(pp) = widgets_done.preview_panel.upgrade() {
                                pp.set_visible(false);
                            }
                            widgets_done.sync_buttons(false, false, read_only);
                            let msg = format_bundle_preview_error(&err.to_string(), loc);
                            widgets_done.set_status(&msg, true);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    });
}

pub(super) fn wire_import_button(
    btn_import: &gtk4::Button,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    widgets: &WeakBundleWidgets,
    state: &BundleState,
    loc: UiLocale,
) {
    let (rt, coord_i, hooks_i) = (runtime.clone(), coord.clone(), hooks.clone());
    let (widgets_i, st_i) = (widgets.clone(), state.clone());

    btn_import.connect_clicked(move |btn| {
        if rt.read_only_mode || st_i.busy.get() {
            return;
        }
        let Some(preview) = st_i.preview.borrow().clone() else {
            coord_i.toast(tr(loc, "请先选择并预览有效迁移包。", "Select and preview a valid bundle first."));
            return;
        };
        let fcnt = preview.archive_entries.len();
        let body = if loc.is_zh() {
            format!(
                "将执行事务性导入 {fcnt} 份可移植配置：先验证 KDL 语法并将被覆盖的本地文件自动留存至备份归档，严格保留本机显示器、渲染守护与系统级配置。是否继续？"
            )
        } else {
            format!(
                "Transactionally import {fcnt} portable config files? Existing targets will be backed up first, bundled Niri KDL validated via niri validate -c, and local display/render-guard/etc files preserved."
            )
        };
        let (rt_run, coord_run, hooks_run) = (rt.clone(), coord_i.clone(), hooks_i.clone());
        let (widgets_run, st_run) = (widgets_i.clone(), st_i.clone());
        let archive_path = preview.archive_path.clone();

        confirm_destructive(
            Some(btn),
            tr(loc, "确认事务性导入迁移包", "Confirm Transactional Bundle Import"),
            &body,
            tr(loc, "校验并导入", "Validate & Import"),
            move || {
                if st_run.busy.get() {
                    return;
                }
                st_run.busy.set(true);
                widgets_run.sync_buttons(true, st_run.preview.borrow().is_some(), rt_run.read_only_mode);
                widgets_run.set_status(
                    tr(
                        loc,
                        "正在暂存校验 KDL、备份本地配置并原子导入迁移包…",
                        "Validating KDL in 0700 stage, backing up local configs, and importing atomically...",
                    ),
                    false,
                );
                let (st_done, widgets_done, coord_done) =
                    (st_run.clone(), widgets_run.clone(), coord_run.clone());
                let (hooks_done, rt_done, niri_c) =
                    (hooks_run.clone(), rt_run.clone(), rt_run.niri.clone());
                let read_only = rt_run.read_only_mode;

                coord_run.spawn_scoped(
                    &rt_run,
                    async move {
                        let res = import_portable_bundle_transactional(&archive_path).await;
                        let reload_err = if res.is_ok() && let Some(client) = niri_c {
                            client.action(NiriAction::LoadConfigFile { path: None }).await.err().map(|e| e.to_string())
                        } else {
                            None
                        };
                        let post_state = if res.is_ok() {
                            tokio::task::spawn_blocking(|| {
                                let disk = load_user_desktop_state();
                                let app = AppearanceConfigFile::load_from(&AppearanceConfigFile::default_path());
                                let lang = LanguageConfigFile::load_from(&LanguageConfigFile::default_path());
                                (disk, app, lang)
                            }).await.ok()
                        } else {
                            None
                        };
                        (res, reload_err, post_state)
                    },
                    move |(res, reload_err, post_state)| {
                        st_done.busy.set(false);
                        match res {
                            Ok(outcome) => {
                                clear_imported_preview_state(&st_done, &widgets_done, read_only);
                                hooks_done.trigger_reload_active_editor();
                                hooks_done.trigger_refresh_backup_archive();
                                hooks_done.trigger_refresh_editor_catalog();
                                if let Some(files) = post_state {
                                    apply_post_import_sync(&rt_done, &coord_done, &files);
                                }
                                let (cnt, baks) = (outcome.imported_files.len(), outcome.backup_count);
                                let safe_reload = reload_err.as_deref().map(|e| sanitize_bundle_display_text(e, BUNDLE_ERROR_MAX_CHARS));
                                let suffix = format_reload_warning_suffix(safe_reload.as_deref(), loc);
                                let msg = if loc.is_zh() {
                                    format!("事务性导入成功：已恢复 {cnt} 份可移植配置，并自动备份了 {baks} 份原有文件{suffix}。")
                                } else {
                                    format!("Transactional import complete: restored {cnt} portable files and backed up {baks} existing files{suffix}.")
                                };
                                widgets_done.set_status(&msg, reload_err.is_some());
                                coord_done.toast(&msg);
                            }
                            Err(err) => {
                                widgets_done.sync_buttons(
                                    false,
                                    st_done.preview.borrow().is_some(),
                                    read_only,
                                );
                                let msg = format_bundle_import_error(&err.to_string(), loc);
                                widgets_done.set_status(&msg, true);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            },
        );
    });
}
