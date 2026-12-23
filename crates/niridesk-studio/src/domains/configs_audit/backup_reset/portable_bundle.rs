//! Card `"configs-portable-bundle"`: portable `.tar.gz` cross-machine migration bundle
//! export, tar-slip-proof preview, and validated transactional import.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AppearanceConfigFile, LanguageConfigFile, NiriAction, PortableBundlePreview,
    PortableFileCategory, default_bundle_export_path, export_portable_bundle,
    import_portable_bundle_transactional, load_user_desktop_state, preview_portable_bundle,
};

use super::super::ConfigsAuditHooks;
use super::snapshots_card::format_reload_warning_suffix;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, clear_box_children, confirm_destructive,
    configure_ellipsize, make_pill_button, set_badge_state,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{ActiveThemeConfig, StudioRuntime};


pub(in crate::domains::configs_audit) fn format_bundle_category_badge(
    cat: Option<PortableFileCategory>,
    loc: UiLocale,
) -> &'static str {
    match cat {
        Some(PortableFileCategory::NiriConfig) => tr(loc, "Niri 配置", "Niri KDL"),
        Some(PortableFileCategory::DesktopConfig) => tr(loc, "桌面偏好", "Desktop Config"),
        Some(PortableFileCategory::NiriDeskState) => tr(loc, "系统状态", "Studio State"),
        None => tr(loc, "清单文件", "Manifest"),
    }
}

pub(in crate::domains::configs_audit) fn format_bundle_preview_summary(
    count: usize,
    total_bytes: u64,
    has_kdl: bool,
    loc: UiLocale,
) -> String {
    let size_str = format_bytes_compact(total_bytes);
    match (loc, has_kdl) {
        (UiLocale::ZhCn, true) => {
            format!("已校验迁移包清单：包含 {count} 份可移植配置（共 {size_str}），导入前将自动校验 Niri KDL 语法。")
        }
        (UiLocale::ZhCn, false) => {
            format!("已校验迁移包清单：包含 {count} 份可移植配置（共 {size_str}）。")
        }
        (UiLocale::EnUs, true) => {
            format!("Verified bundle manifest: {count} portable files ({size_str}); bundled Niri KDL will be validated before applying.")
        }
        (UiLocale::EnUs, false) => {
            format!("Verified bundle manifest: {count} portable files ({size_str}).")
        }
    }
}

/// Build Card `"configs-portable-bundle"` for Portable Machine Migration `.tar.gz` Export,
/// Tar-Slip-Safe Preview, and Transactional Import.
pub(in crate::domains::configs_audit) fn build_portable_bundle_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(loc, "跨机便携迁移包与恢复", "Portable Machine Migration Bundle"),
        Some(tr(
            loc,
            "将可移植的用户级 Niri 模块、环境变量与桌面偏好打包为 tar.gz 迁移包（严格排除显示器、显卡渲染守护、隐私数据库与 /etc 主机配置），支持安全预览与校验后事务导入。",
            "Export portable user-level Niri, env, and desktop configs into a .tar.gz bundle (strictly excluding display/render guards, secrets, and /etc), with tar-slip-safe preview and KDL-validated import.",
        )),
    );

    let mode_badge = gtk4::Label::new(Some(tr(loc, "跨机可移植", "Portable")));
    mode_badge.add_css_class("nd-badge");
    mode_badge.add_css_class("nd-badge-accent");
    actions.append(&mode_badge);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let btn_export = make_pill_button(
        tr(loc, "导出 tar.gz 迁移包", "Export .tar.gz Bundle"),
        true,
    );
    let btn_preview = make_pill_button(
        tr(loc, "选择并预览迁移包", "Choose & Preview Bundle"),
        false,
    );
    let btn_import = make_pill_button(
        tr(loc, "确认事务性导入", "Apply Transactional Import"),
        false,
    );
    btn_import.add_css_class("nd-action-primary");
    btn_import.set_sensitive(false);

    if runtime.read_only_mode {
        btn_export.set_sensitive(false);
        btn_export.set_tooltip_text(Some(ro_tip));
        btn_import.set_tooltip_text(Some(ro_tip));
    }

    btn_row.append(&btn_export);
    btn_row.append(&btn_preview);
    btn_row.append(&btn_import);
    body.append(&btn_row);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "导入过程严格校验压缩包内路径，自动保留本机显示器布局、显卡渲染防护与系统级配置不被覆盖。",
        "Imports reject any unsafe tar paths and strictly preserve host display, render-guard, secret DB, and /etc configs.",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_wrap(true);
    status_lbl.set_xalign(0.0);
    body.append(&status_lbl);

    // Preview panel (hidden until a bundle is previewed)
    let preview_panel = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    preview_panel.add_css_class("nd-inset");
    preview_panel.set_visible(false);

    let prev_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let prev_title = gtk4::Label::new(Some(tr(loc, "迁移包内容清单预览", "Bundle Manifest Preview")));
    prev_title.add_css_class("nd-row-title");
    let prev_path_lbl = gtk4::Label::new(None);
    prev_path_lbl.add_css_class("nd-caption");
    prev_path_lbl.add_css_class("nd-user-content");
    prev_path_lbl.set_halign(gtk4::Align::Start);
    prev_path_lbl.set_hexpand(true);
    configure_ellipsize(&prev_path_lbl, 52);
    let prev_count_badge = gtk4::Label::new(None);
    prev_count_badge.add_css_class("nd-badge");
    prev_count_badge.add_css_class("nd-tabular");
    prev_hdr.append(&prev_title);
    prev_hdr.append(&prev_path_lbl);
    prev_hdr.append(&prev_count_badge);
    preview_panel.append(&prev_hdr);

    let prev_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let prev_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(100)
        .max_content_height(220)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&prev_list_box)
        .build();
    preview_panel.append(&prev_scroll);
    body.append(&preview_panel);

    let loaded_preview: Rc<RefCell<Option<PortableBundlePreview>>> = Rc::new(RefCell::new(None));
    let busy_flag = Rc::new(Cell::new(false));
    let sync_bundle_buttons: Rc<dyn Fn()> = {
        let exp_w = btn_export.clone();
        let prv_w = btn_preview.clone();
        let imp_w = btn_import.clone();
        let busy_r = Rc::clone(&busy_flag);
        let prev_r = Rc::clone(&loaded_preview);
        let ro = runtime.read_only_mode;
        Rc::new(move || {
            let busy = busy_r.get();
            exp_w.set_sensitive(!ro && !busy);
            prv_w.set_sensitive(!busy);
            imp_w.set_sensitive(!ro && !busy && prev_r.borrow().is_some());
        })
    };

    // Wire Export `.tar.gz` button via GTK FileDialog::save (defaulting to ~/Documents)
    {
        let rt = runtime.clone();
        let coord_e = coord.clone();
        let busy_r = Rc::clone(&busy_flag);
        let sync_e = Rc::clone(&sync_bundle_buttons);
        let st_lbl = status_lbl.clone();

        btn_export.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_r.get() {
                return;
            }
            let def_path = default_bundle_export_path();
            let dialog = gtk4::FileDialog::builder()
                .title(tr(
                    loc,
                    "导出 NiriDesk 跨机便携迁移包 (.tar.gz)",
                    "Export NiriDesk Portable Bundle (.tar.gz)",
                ))
                .modal(true)
                .build();
            if let Some(parent_dir) = def_path.parent() {
                dialog.set_initial_folder(Some(&gtk4::gio::File::for_path(parent_dir)));
            }
            if let Some(fname) = def_path.file_name().and_then(|s| s.to_str()) {
                dialog.set_initial_name(Some(fname));
            }
            let parent_win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let rt_c = rt.clone();
            let coord_c = coord_e.clone();
            let busy_c = Rc::clone(&busy_r);
            let sync_c = Rc::clone(&sync_e);
            let st_c = st_lbl.clone();

            dialog.save(parent_win.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
                if busy_c.get() {
                    return;
                }
                let Ok(file) = res else {
                    return;
                };
                let Some(mut dest_path) = file.path() else {
                    return;
                };
                if !dest_path.to_string_lossy().ends_with(".tar.gz")
                    && !dest_path.to_string_lossy().ends_with(".tgz")
                {
                    let mut os = dest_path.into_os_string();
                    os.push(".tar.gz");
                    dest_path = PathBuf::from(os);
                }

                busy_c.set(true);
                sync_c();
                st_c.remove_css_class("error");
                st_c.set_text(tr(
                    loc,
                    "正在筛选可移植配置并打包 tar.gz 迁移包…",
                    "Collecting portable configs and building .tar.gz archive...",
                ));

                let busy_done = Rc::clone(&busy_c);
                let sync_done = Rc::clone(&sync_c);
                let st_done = st_c.clone();
                let coord_done = coord_c.clone();

                coord_c.spawn_scoped(
                    &rt_c,
                    async move { export_portable_bundle(&dest_path).await },
                    move |exp_res| {
                        busy_done.set(false);
                        sync_done();
                        match exp_res {
                            Ok(outcome) => {
                                let size_txt = format_bytes_compact(outcome.archive_bytes);
                                let fcnt = outcome.manifest.files.len();
                                let msg = if loc.is_zh() {
                                    format!(
                                        "导出成功：已打包 {fcnt} 份可移植配置（归档体积 {size_txt}），保存至 {}。",
                                        outcome.archive_path.display()
                                    )
                                } else {
                                    format!(
                                        "Exported {fcnt} portable configs ({size_txt}) to {}",
                                        outcome.archive_path.display()
                                    )
                                };
                                st_done.remove_css_class("error");
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                            Err(err) => {
                                st_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("导出迁移包失败：{err}"),
                                    UiLocale::EnUs => format!("Failed exporting bundle: {err}"),
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });
        });
    }

    // Wire Select & Preview Bundle button (read-only tar-slip-safe inspection)
    {
        let rt = runtime.clone();
        let coord_p = coord.clone();
        let busy_r = Rc::clone(&busy_flag);
        let sync_p = Rc::clone(&sync_bundle_buttons);
        let prev_r = Rc::clone(&loaded_preview);
        let st_lbl = status_lbl.clone();
        let pp = preview_panel;
        let ppl = prev_path_lbl;
        let pcb = prev_count_badge;
        let plb = prev_list_box;

        btn_preview.connect_clicked(move |btn| {
            if busy_r.get() {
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
                .title(tr(
                    loc,
                    "选择并安全预览便携迁移包",
                    "Select & Preview Portable Migration Bundle",
                ))
                .modal(true)
                .filters(&filters)
                .default_filter(&filter)
                .build();
            if let Some(def_dir) = default_bundle_export_path().parent() {
                dialog.set_initial_folder(Some(&gtk4::gio::File::for_path(def_dir)));
            }
            let parent_win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let rt_c = rt.clone();
            let coord_c = coord_p.clone();
            let busy_c = Rc::clone(&busy_r);
            let sync_c = Rc::clone(&sync_p);
            let prev_c = Rc::clone(&prev_r);
            let st_c = st_lbl.clone();
            let pp_c = pp.clone();
            let ppl_c = ppl.clone();
            let pcb_c = pcb.clone();
            let plb_c = plb.clone();

            dialog.open(parent_win.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
                if busy_c.get() {
                    return;
                }
                let Ok(file) = res else {
                    return;
                };
                let Some(archive_path) = file.path() else {
                    return;
                };
                busy_c.set(true);
                sync_c();
                st_c.remove_css_class("error");
                st_c.set_text(tr(
                    loc,
                    "正在执行路径穿越防线检查并解析迁移包内容…",
                    "Running tar-slip safety audit and inspecting bundle manifest...",
                ));

                let busy_done = Rc::clone(&busy_c);
                let sync_done = Rc::clone(&sync_c);
                let prev_done = Rc::clone(&prev_c);
                let st_done = st_c.clone();
                let pp_done = pp_c.clone();
                let ppl_done = ppl_c.clone();
                let pcb_done = pcb_c.clone();
                let plb_done = plb_c.clone();
                let coord_done = coord_c.clone();

                coord_c.spawn_scoped(
                    &rt_c,
                    async move { preview_portable_bundle(&archive_path).await },
                    move |res| {
                        busy_done.set(false);
                        clear_box_children(&plb_done);

                        match res {
                            Ok(preview) => {
                                let count = preview.archive_entries.len();
                                let summary = format_bundle_preview_summary(
                                    count,
                                    preview.total_uncompressed_bytes,
                                    preview.has_niri_kdl,
                                    loc,
                                );
                                ppl_done.set_text(&preview.archive_path.to_string_lossy());
                                let badge_txt = if loc.is_zh() {
                                    format!("{count} 项文件")
                                } else {
                                    format!("{count} Files")
                                };
                                set_badge_state(&pcb_done, BadgeKind::Ok, &badge_txt);

                                for entry in &preview.archive_entries {
                                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                                    let cat_lbl = gtk4::Label::new(Some(
                                        format_bundle_category_badge(entry.category, loc),
                                    ));
                                    cat_lbl.add_css_class("nd-badge");
                                    row.append(&cat_lbl);

                                    let path_lbl = gtk4::Label::new(Some(&entry.archive_path));
                                    path_lbl.add_css_class("nd-caption");
                                    path_lbl.add_css_class("nd-user-content");
                                    path_lbl.set_halign(gtk4::Align::Start);
                                    path_lbl.set_hexpand(true);
                                    configure_ellipsize(&path_lbl, 52);
                                    row.append(&path_lbl);

                                    let sz_lbl =
                                        gtk4::Label::new(Some(&format_bytes_compact(entry.byte_len)));
                                    sz_lbl.add_css_class("nd-caption");
                                    sz_lbl.add_css_class("nd-tabular");
                                    row.append(&sz_lbl);

                                    let ow_badge = gtk4::Label::new(Some(
                                        if entry.existing_target_will_overwrite {
                                            tr(loc, "覆盖本地", "Overwrite")
                                        } else {
                                            tr(loc, "新增配置", "New")
                                        },
                                    ));
                                    ow_badge.add_css_class("nd-badge");
                                    if entry.existing_target_will_overwrite {
                                        ow_badge.add_css_class("nd-badge-warn");
                                    } else {
                                        ow_badge.add_css_class("nd-badge-ok");
                                    }
                                    row.append(&ow_badge);
                                    plb_done.append(&row);
                                }

                                *prev_done.borrow_mut() = Some(preview);
                                pp_done.set_visible(true);
                                sync_done();
                                st_done.remove_css_class("error");
                                st_done.set_text(&summary);
                                coord_done.toast(&summary);
                            }
                            Err(err) => {
                                *prev_done.borrow_mut() = None;
                                pp_done.set_visible(false);
                                sync_done();
                                st_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => {
                                        format!("安全校验已拦截该压缩包：{err}")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Bundle rejected by safety audit: {err}")
                                    }
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });
        });
    }

    // Wire Confirmed Transactional Import button
    {
        let rt = runtime.clone();
        let coord_i = coord.clone();
        let hooks_i = hooks.clone();
        let busy_r = Rc::clone(&busy_flag);
        let sync_i = sync_bundle_buttons;
        let prev_r = Rc::clone(&loaded_preview);
        let st_lbl = status_lbl;

        btn_import.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_r.get() {
                return;
            }
            let Some(preview) = prev_r.borrow().clone() else {
                coord_i.toast(tr(
                    loc,
                    "请先选择并预览有效迁移包。",
                    "Select and preview a valid bundle first.",
                ));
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

            let rt_run = rt.clone();
            let coord_run = coord_i.clone();
            let hooks_run = hooks_i.clone();
            let busy_run = Rc::clone(&busy_r);
            let sync_run = Rc::clone(&sync_i);
            let st_run = st_lbl.clone();
            let archive_path = preview.archive_path.clone();

            confirm_destructive(
                Some(btn),
                tr(loc, "确认事务性导入迁移包", "Confirm Transactional Bundle Import"),
                &body,
                tr(loc, "校验并导入", "Validate & Import"),
                move || {
                    if busy_run.get() {
                        return;
                    }
                    busy_run.set(true);
                    sync_run();
                    st_run.remove_css_class("error");
                    st_run.set_text(tr(
                        loc,
                        "正在暂存校验 KDL、备份本地配置并原子导入迁移包…",
                        "Validating KDL in 0700 stage, backing up local configs, and importing atomically...",
                    ));

                    let busy_done = Rc::clone(&busy_run);
                    let sync_done = Rc::clone(&sync_run);
                    let st_done = st_run.clone();
                    let coord_done = coord_run.clone();
                    let hooks_done = hooks_run.clone();
                    let niri_c = rt_run.niri.clone();
                    let rt_done = rt_run.clone();

                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            let res = import_portable_bundle_transactional(&archive_path).await;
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
                            let disk_state = load_user_desktop_state();
                            let app_file =
                                AppearanceConfigFile::load_from(&AppearanceConfigFile::default_path());
                            let lang_file =
                                LanguageConfigFile::load_from(&LanguageConfigFile::default_path());
                            (res, reload_err, disk_state, app_file, lang_file)
                        },
                        move |(res, reload_err, disk_state, app_file, lang_file)| {
                            busy_done.set(false);
                            sync_done();

                            match res {
                                Ok(outcome) => {
                                    hooks_done.trigger_reload_active_editor();
                                    hooks_done.trigger_refresh_backup_archive();
                                    hooks_done.trigger_refresh_editor_catalog();

                                    let scale = rt_done.theme_state.borrow().output_scale;
                                    let prev_locale = rt_done.theme_state.borrow().locale;
                                    let new_cfg = ActiveThemeConfig::from_files(
                                        &disk_state,
                                        &app_file,
                                        &lang_file,
                                        scale,
                                    );
                                    *rt_done.theme_state.borrow_mut() = new_cfg.clone();
                                    coord_done.notify_theme_changed(&new_cfg);
                                    rt_done.persist_and_broadcast_theme(&new_cfg);
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::ReloadPowerTimers,
                                    );
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::ReloadPerformancePolicy,
                                    );
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::ReloadNotificationRules,
                                    );
                                    rt_done.send_daemon_ipc(
                                        niridesk_ipc::DaemonRequest::SetNightLight {
                                            enabled: disk_state.night_light.enabled,
                                            kelvin: Some(u32::from(disk_state.night_light.kelvin)),
                                        },
                                    );
                                    if new_cfg.locale != prev_locale {
                                        coord_done.request_locale_switch(new_cfg.locale);
                                    }

                                    let cnt = outcome.imported_files.len();
                                    let baks = outcome.backup_count;
                                    let suffix =
                                        format_reload_warning_suffix(reload_err.as_deref(), loc);
                                    let msg = if loc.is_zh() {
                                        format!(
                                            "事务性导入成功：已恢复 {cnt} 份可移植配置，并自动备份了 {baks} 份原有文件{suffix}。"
                                        )
                                    } else {
                                        format!(
                                            "Transactional import complete: restored {cnt} portable files and backed up {baks} existing files{suffix}."
                                        )
                                    };
                                    if reload_err.is_some() {
                                        st_done.add_css_class("error");
                                    } else {
                                        st_done.remove_css_class("error");
                                    }
                                    st_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                                Err(err) => {
                                    st_done.add_css_class("error");
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("导入未应用（已安全拦截或回滚）：{err}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Import aborted cleanly (no changes applied): {err}")
                                        }
                                    };
                                    st_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    card
}
