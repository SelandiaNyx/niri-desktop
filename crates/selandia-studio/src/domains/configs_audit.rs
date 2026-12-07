//! Domain 10: Configs & System Audit (`配置管理与体检` / `Configs & Audit`):
//! - 3-Category Config Editor (`ConfigFilesManager`: Niri Modules / Desktop Configs / Read-Only `/etc`)
//!   with unified diff preview, `niri validate` syntax check, atomic backup save, and one-click undo
//! - 7-Layer Read-Only System Health Audit (`run_seven_layer_health_audit`)
//! - Transactional Snapshots (`NiriSnapshotManager`) & Two-Step Factory Defaults (`restore_factory_defaults_transactional`)

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use selandia_design::{
    UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy,
};
use selandia_ipc::UiLocale;
use selandia_sys::{
    AuditSeverity, ConfigCatalogEntry, ConfigCategory, ConfigSnapshotMeta, NiriAction,
    SystemHealthAuditReport, restore_factory_defaults_transactional, run_seven_layer_health_audit,
    state_root_dir,
};

use crate::domains::{
    DomainCoordinator, build_domain_hero, build_section_card, clear_box_children,
    configure_ellipsize, create_domain_scroller, make_pill_button, set_pill_active, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

fn category_label(cat: ConfigCategory, loc: UiLocale) -> &'static str {
    match (cat, loc) {
        (ConfigCategory::NiriModules, UiLocale::ZhCn) => "Niri 模块配置",
        (ConfigCategory::DesktopApps, UiLocale::ZhCn) => "桌面应用配置",
        (ConfigCategory::ReadOnlySystemEtc, UiLocale::ZhCn) => "系统只读配置 /etc",
        (ConfigCategory::NiriModules, UiLocale::EnUs) => "Niri Modules",
        (ConfigCategory::DesktopApps, UiLocale::EnUs) => "Desktop Configs",
        (ConfigCategory::ReadOnlySystemEtc, UiLocale::EnUs) => "Read-Only /etc",
    }
}

fn severity_badge_copy(sev: AuditSeverity, loc: UiLocale) -> (&'static str, &'static str) {
    match (sev, loc) {
        (AuditSeverity::Ok, UiLocale::ZhCn) => ("正常", "nyx-badge-ok"),
        (AuditSeverity::Warn, UiLocale::ZhCn) => ("提示", "nyx-badge-warn"),
        (AuditSeverity::Error, UiLocale::ZhCn) => ("异常", "nyx-badge-danger"),
        (AuditSeverity::Ok, UiLocale::EnUs) => ("OK", "nyx-badge-ok"),
        (AuditSeverity::Warn, UiLocale::EnUs) => ("Warning", "nyx-badge-warn"),
        (AuditSeverity::Error, UiLocale::EnUs) => ("Error", "nyx-badge-danger"),
    }
}

/// Guarantee every dynamic audit string (which may embed raw PCI ID database strings such as
/// `"Intel Corporation Battlemage G21"` or `"unknown"`) passes `validate_single_language_copy`.
fn sanitize_audit_text(raw: &str, fallback_zh: &str, fallback_en: &str, loc: UiLocale) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match loc {
        UiLocale::EnUs => {
            if !contains_cjk(trimmed)
                && validate_single_language_copy(DesignLocale::EnUs, trimmed).is_ok()
            {
                trimmed.to_string()
            } else {
                fallback_en.to_string()
            }
        }
        UiLocale::ZhCn => {
            if validate_single_language_copy(DesignLocale::ZhCn, trimmed).is_ok() {
                return trimmed.to_string();
            }
            let normalized = trimmed
                .replace("Intel Corporation", "Intel")
                .replace("Battlemage", "Arc B580")
                .replace("Graphics", "图形核心")
                .replace("Device", "设备")
                .replace("Corporation", "")
                .replace("unknown", "未知");
            if validate_single_language_copy(DesignLocale::ZhCn, &normalized).is_ok() {
                normalized
            } else {
                fallback_zh.to_string()
            }
        }
    }
}

fn localize_snapshot_title(snap: &ConfigSnapshotMeta, idx: usize, loc: UiLocale) -> String {
    let clean = snap.label.trim();
    match loc {
        UiLocale::ZhCn => {
            if !clean.is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, clean).is_ok()
            {
                clean.to_string()
            } else {
                format!("配置恢复快照 #{:02}", idx + 1)
            }
        }
        UiLocale::EnUs => {
            if !clean.is_empty()
                && !contains_cjk(clean)
                && validate_single_language_copy(DesignLocale::EnUs, clean).is_ok()
            {
                clean.to_string()
            } else {
                format!("Recovery Snapshot #{:02}", idx + 1)
            }
        }
    }
}

pub fn build_configs_audit_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let loc = runtime.theme_state.borrow().locale;
    let (scroller, page) = create_domain_scroller();

    let catalog_all = runtime.config_mgr.catalog();
    let hero_badge_init = if let Some(ref rep) = initial.health_audit {
        if loc.is_zh() {
            format!("体检通过 {}/{}", rep.ok_count, rep.items.len())
        } else {
            format!("Audit OK {}/{}", rep.ok_count, rep.items.len())
        }
    } else if loc.is_zh() {
        format!("{} 份受管配置", catalog_all.len())
    } else {
        format!("{} Managed Files", catalog_all.len())
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "结构化配置编辑与系统诊断", "Configuration & System Diagnostics"),
        tr(loc, "配置管理与体检", "Configs & Audit"),
        tr(
            loc,
            "安全编辑 Niri 模块与桌面配置、预览差异与一键撤销，执行七层系统健康诊断及事务级恢复出厂默认。",
            "Edit Niri modules and desktop configs with unified diff preview, syntax validation, and undo; run 7-layer diagnostics and transactional factory restore.",
        ),
        &hero_badge_init,
    );
    page.append(&hero);

    // ========================================================================
    // Card 1: 3-Category Config Editor (Diff Preview, Validate, Backup Save, Undo)
    // ========================================================================
    let (ed_card, ed_hdr, ed_body) = build_section_card(
        tr(loc, "三分类配置文件编辑器", "3-Category Configuration Editor"),
        Some(tr(
            loc,
            "保存前自动通过 Niri 语法校验并创建原子备份，支持差异对比与一键撤销。",
            "Validates syntax via niri validate and writes an atomic backup before saving, with unified diff preview and one-click undo.",
        )),
    );
    coord.register_card("configs-editor", &scroller, &ed_card);

    let ro_badge = gtk4::Label::new(Some(tr(loc, "可编辑配置", "Editable")));
    ro_badge.add_css_class("nyx-badge");
    ro_badge.add_css_class("nyx-badge-accent");
    ed_hdr.append(&ro_badge);

    // Category selector pills
    let cat_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let categories = [
        ConfigCategory::NiriModules,
        ConfigCategory::DesktopApps,
        ConfigCategory::ReadOnlySystemEtc,
    ];
    let active_cat = Rc::new(Cell::new(ConfigCategory::NiriModules));
    let mut cat_btns: Vec<(ConfigCategory, gtk4::Button)> = Vec::new();
    for (idx, &cat) in categories.iter().enumerate() {
        let b = make_pill_button(category_label(cat, loc), idx == 0);
        cat_row.append(&b);
        cat_btns.push((cat, b));
    }
    ed_body.append(&cat_row);

    // File selector DropDown + path/description caption
    let file_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    file_row.set_hexpand(true);

    let file_str_list = gtk4::StringList::new(&[]);
    let file_dd = gtk4::DropDown::new(Some(file_str_list.clone()), gtk4::Expression::NONE);
    file_dd.set_hexpand(true);
    set_pointer(&file_dd);

    let backup_count_badge = gtk4::Label::new(Some(tr(loc, "0 份备份", "0 Backups")));
    backup_count_badge.add_css_class("nyx-badge");
    backup_count_badge.add_css_class("nyx-tabular");

    file_row.append(&file_dd);
    file_row.append(&backup_count_badge);
    ed_body.append(&file_row);

    let file_desc_lbl = gtk4::Label::new(None);
    file_desc_lbl.add_css_class("nyx-caption");
    file_desc_lbl.set_halign(gtk4::Align::Start);
    file_desc_lbl.set_wrap(true);
    file_desc_lbl.set_xalign(0.0);
    ed_body.append(&file_desc_lbl);

    // Monospace Config TextView
    let editor_buffer = gtk4::TextBuffer::new(None);
    let editor_view = gtk4::TextView::with_buffer(&editor_buffer);
    editor_view.set_monospace(true);
    editor_view.set_top_margin(8);
    editor_view.set_bottom_margin(8);
    editor_view.set_left_margin(10);
    editor_view.set_right_margin(10);
    editor_view.add_css_class("nyx-code-editor");

    let editor_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(210)
        .max_content_height(260)
        .hexpand(true)
        .child(&editor_view)
        .build();
    ed_body.append(&editor_scroll);

    // Action toolbar
    let action_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let btn_diff = make_pill_button(tr(loc, "预览差异", "Preview Diff"), false);
    let btn_validate = make_pill_button(tr(loc, "语法校验", "Validate Syntax"), false);
    let btn_save = make_pill_button(tr(loc, "原子备份保存", "Save with Backup"), true);
    let btn_undo = make_pill_button(tr(loc, "一键撤销修改", "Undo Last Change"), false);

    action_row.append(&btn_diff);
    action_row.append(&btn_validate);
    action_row.append(&btn_save);
    action_row.append(&btn_undo);
    ed_body.append(&action_row);

    let editor_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "选择上方配置文件即可检视或编辑内容。",
        "Select a configuration file above to inspect or edit.",
    )));
    editor_status_lbl.add_css_class("nyx-caption");
    editor_status_lbl.set_halign(gtk4::Align::Start);
    editor_status_lbl.set_wrap(true);
    editor_status_lbl.set_xalign(0.0);
    ed_body.append(&editor_status_lbl);

    // Collapsible Unified Diff Preview Pane
    let diff_buffer = gtk4::TextBuffer::new(None);
    let diff_view = gtk4::TextView::with_buffer(&diff_buffer);
    diff_view.set_monospace(true);
    diff_view.set_editable(false);
    diff_view.set_top_margin(6);
    diff_view.set_bottom_margin(6);
    diff_view.set_left_margin(10);
    diff_view.set_right_margin(10);
    diff_view.add_css_class("nyx-code-editor");

    let diff_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(130)
        .max_content_height(180)
        .hexpand(true)
        .visible(false)
        .child(&diff_view)
        .build();
    ed_body.append(&diff_scroll);

    let visible_entries: Rc<RefCell<Vec<ConfigCatalogEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let suppress_dd = Rc::new(Cell::new(false));

    let load_selected_entry: Rc<dyn Fn(usize)> = {
        let entries_ref = Rc::clone(&visible_entries);
        let mgr = Arc::clone(&runtime.config_mgr);
        let buf = editor_buffer.clone();
        let view = editor_view.clone();
        let desc_w = file_desc_lbl;
        let ro_w = ro_badge;
        let bak_w = backup_count_badge.clone();
        let btn_save_w = btn_save.clone();
        let btn_val_w = btn_validate.clone();
        let btn_undo_w = btn_undo.clone();
        let diff_sc = diff_scroll.clone();
        let status_w = editor_status_lbl.clone();

        Rc::new(move |idx: usize| {
            let entry_opt = entries_ref.borrow().get(idx).cloned();
            let Some(entry) = entry_opt else {
                return;
            };
            diff_sc.set_visible(false);

            let content = mgr.read_config_text(&entry.id).unwrap_or_default();
            buf.set_text(&content);
            view.set_editable(!entry.read_only);

            let abs_path = if entry.path.is_absolute() {
                entry.path.clone()
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| std::path::PathBuf::from("/"))
                    .join(&entry.path)
            };
            let path_str = abs_path.display().to_string();
            desc_w.set_text(&format!("{} — {}", entry.description(loc.is_zh()), path_str));

            if entry.read_only {
                ro_w.set_text(tr(loc, "系统只读", "Read-Only"));
                btn_save_w.set_sensitive(false);
                btn_val_w.set_sensitive(false);
                btn_undo_w.set_sensitive(false);
                status_w.set_text(tr(
                    loc,
                    "当前为 /etc 系统级只读检视文件，禁止无授权静默改写。",
                    "Read-only /etc system configuration view; unprivileged background edits are disabled.",
                ));
            } else {
                ro_w.set_text(tr(loc, "可编辑配置", "Editable"));
                btn_save_w.set_sensitive(true);
                btn_val_w.set_sensitive(true);
                let backups = mgr.list_backups(&entry.id);
                btn_undo_w.set_sensitive(!backups.is_empty());
                if loc.is_zh() {
                    bak_w.set_text(&format!("{} 份备份", backups.len()));
                } else {
                    bak_w.set_text(&format!("{} Backups", backups.len()));
                }
                status_w.set_text(tr(
                    loc,
                    "已加载配置文件内容，可预览差异或执行语法校验。",
                    "Configuration loaded. Ready to preview diff or validate syntax.",
                ));
            }
        })
    };

    let populate_category_fn: Rc<dyn Fn(ConfigCategory)> = {
        let mgr = Arc::clone(&runtime.config_mgr);
        let list_model = file_str_list;
        let dd_w = file_dd.clone();
        let entries_ref = Rc::clone(&visible_entries);
        let sup = Rc::clone(&suppress_dd);
        let load_fn = Rc::clone(&load_selected_entry);

        Rc::new(move |cat: ConfigCategory| {
            sup.set(true);
            let old_len = list_model.n_items();
            let matching: Vec<ConfigCatalogEntry> = mgr
                .catalog()
                .into_iter()
                .filter(|e| e.category == cat)
                .collect();
            let titles: Vec<&str> = matching.iter().map(|e| e.title(loc.is_zh())).collect();
            list_model.splice(0, old_len, &titles);
            *entries_ref.borrow_mut() = matching;
            dd_w.set_selected(0);
            sup.set(false);
            load_fn(0);
        })
    };

    populate_category_fn(ConfigCategory::NiriModules);

    {
        let sup = Rc::clone(&suppress_dd);
        let load_fn = Rc::clone(&load_selected_entry);
        file_dd.connect_selected_notify(move |dd| {
            if sup.get() {
                return;
            }
            load_fn(dd.selected() as usize);
        });
    }

    let cat_btns_rc = Rc::new(cat_btns);
    for (cat_val, btn) in cat_btns_rc.iter() {
        let target_cat = *cat_val;
        let active_c = Rc::clone(&active_cat);
        let all_b = Rc::clone(&cat_btns_rc);
        let pop_c = Rc::clone(&populate_category_fn);
        btn.connect_clicked(move |_| {
            active_c.set(target_cat);
            for (c, b) in all_b.iter() {
                set_pill_active(b, *c == target_cat);
            }
            pop_c(target_cat);
        });
    }

    // Preview Diff button
    {
        let entries_ref = Rc::clone(&visible_entries);
        let dd_w = file_dd.clone();
        let mgr = Arc::clone(&runtime.config_mgr);
        let ed_buf = editor_buffer.clone();
        let df_buf = diff_buffer.clone();
        let df_sc = diff_scroll.clone();
        let status_w = editor_status_lbl.clone();

        btn_diff.connect_clicked(move |_| {
            let entry_opt = entries_ref.borrow().get(dd_w.selected() as usize).cloned();
            let Some(entry) = entry_opt else {
                return;
            };
            let text = ed_buf
                .text(&ed_buf.start_iter(), &ed_buf.end_iter(), false)
                .to_string();
            match mgr.preview_diff(&entry.id, &text) {
                Ok(diff) if diff.trim().is_empty() => {
                    df_sc.set_visible(false);
                    status_w.set_text(tr(
                        loc,
                        "编辑器内容与磁盘文件完全一致，无差异。",
                        "Editor buffer matches disk file; no differences found.",
                    ));
                }
                Ok(diff) => {
                    df_buf.set_text(&diff);
                    df_sc.set_visible(true);
                    status_w.set_text(tr(
                        loc,
                        "已生成统一差异对比预览。",
                        "Generated unified diff preview below.",
                    ));
                }
                Err(_) => {
                    status_w.set_text(tr(
                        loc,
                        "读取磁盘原文件进行差异对比时失败。",
                        "Failed reading disk file for unified diff preview.",
                    ));
                }
            }
        });
    }

    // Validate Syntax button
    {
        let entries_ref = Rc::clone(&visible_entries);
        let dd_w = file_dd.clone();
        let mgr = Arc::clone(&runtime.config_mgr);
        let rt = runtime.clone();
        let ed_buf = editor_buffer.clone();
        let status_w = editor_status_lbl.clone();

        btn_validate.connect_clicked(move |_| {
            let entry_opt = entries_ref.borrow().get(dd_w.selected() as usize).cloned();
            let Some(entry) = entry_opt else {
                return;
            };
            let proposed = ed_buf
                .text(&ed_buf.start_iter(), &ed_buf.end_iter(), false)
                .to_string();
            let spec_id = entry.id.clone();
            let mgr_bg = Arc::clone(&mgr);
            status_w.set_text(tr(loc, "正在执行语法校验…", "Validating configuration syntax..."));
            let status_done = status_w.clone();

            rt.spawn_on_main(
                async move { mgr_bg.validate_proposed_content(&spec_id, &proposed).await },
                move |res| match res {
                    Ok(()) => status_done.set_text(tr(
                        loc,
                        "语法校验全部通过，可安全保存。",
                        "Syntax validation passed cleanly.",
                    )),
                    Err(_) => status_done.set_text(tr(
                        loc,
                        "语法校验未通过，请检查括号闭合与指令拼写后重试。",
                        "Syntax validation failed. Check directive names and brace balance.",
                    )),
                },
            );
        });
    }

    // Save with Atomic Backup button
    {
        let entries_ref = Rc::clone(&visible_entries);
        let dd_w = file_dd.clone();
        let mgr = Arc::clone(&runtime.config_mgr);
        let rt = runtime.clone();
        let ed_buf = editor_buffer.clone();
        let status_w = editor_status_lbl.clone();
        let bak_w = backup_count_badge.clone();
        let btn_undo_w = btn_undo.clone();
        let df_sc = diff_scroll.clone();

        btn_save.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let entry_opt = entries_ref.borrow().get(dd_w.selected() as usize).cloned();
            let Some(entry) = entry_opt else {
                return;
            };
            if entry.read_only {
                return;
            }
            let proposed = ed_buf
                .text(&ed_buf.start_iter(), &ed_buf.end_iter(), false)
                .to_string();
            let spec_id = entry.id.clone();
            let is_niri = entry.category == ConfigCategory::NiriModules;
            let mgr_bg = Arc::clone(&mgr);
            let niri_client = rt.niri.clone();

            status_w.set_text(tr(
                loc,
                "正在校验语法并写入原子备份…",
                "Validating syntax and writing atomic backup...",
            ));
            let status_done = status_w.clone();
            let bak_done = bak_w.clone();
            let undo_done = btn_undo_w.clone();
            let df_done = df_sc.clone();
            let mgr_after = Arc::clone(&mgr);
            let spec_after = entry.id;

            rt.spawn_on_main(
                async move {
                    let res = mgr_bg.save_config_with_backup(&spec_id, &proposed).await;
                    if res.is_ok()
                        && is_niri
                        && let Some(client) = niri_client
                    {
                        let _ = client.action(NiriAction::LoadConfigFile { path: None }).await;
                    }
                    res
                },
                move |res| match res {
                    Ok(_) => {
                        df_done.set_visible(false);
                        let count = mgr_after.list_backups(&spec_after).len();
                        undo_done.set_sensitive(count > 0);
                        if loc.is_zh() {
                            bak_done.set_text(&format!("{count} 份备份"));
                        } else {
                            bak_done.set_text(&format!("{count} Backups"));
                        }
                        status_done.set_text(tr(
                            loc,
                            "已创建备份并原子保存配置，实时重载已生效。",
                            "Saved configuration with atomic backup and reloaded active session.",
                        ));
                    }
                    Err(_) => {
                        status_done.set_text(tr(
                            loc,
                            "保存已拦截：语法校验未通过，原配置文件保持完好未改动。",
                            "Save blocked: validation failed; existing file remains untouched.",
                        ));
                    }
                },
            );
        });
    }

    // One-Click Undo Last Change button
    {
        let entries_ref = Rc::clone(&visible_entries);
        let dd_w = file_dd;
        let mgr = Arc::clone(&runtime.config_mgr);
        let rt = runtime.clone();
        let ed_buf = editor_buffer;
        let status_w = editor_status_lbl;
        let bak_w = backup_count_badge;
        let undo_btn_self = btn_undo.clone();
        let df_sc = diff_scroll;

        btn_undo.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let entry_opt = entries_ref.borrow().get(dd_w.selected() as usize).cloned();
            let Some(entry) = entry_opt else {
                return;
            };
            let spec_id = entry.id.clone();
            let is_niri = entry.category == ConfigCategory::NiriModules;
            let mgr_bg = Arc::clone(&mgr);
            let niri_client = rt.niri.clone();

            let status_done = status_w.clone();
            let buf_done = ed_buf.clone();
            let bak_done = bak_w.clone();
            let undo_done = undo_btn_self.clone();
            let df_done = df_sc.clone();
            let mgr_after = Arc::clone(&mgr);
            let spec_after = entry.id;

            rt.spawn_on_main(
                async move {
                    let res = mgr_bg.undo_last_change(&spec_id).await;
                    if res.is_ok()
                        && is_niri
                        && let Some(client) = niri_client
                    {
                        let _ = client.action(NiriAction::LoadConfigFile { path: None }).await;
                    }
                    let restored_txt = mgr_bg.read_config_text(&spec_id).unwrap_or_default();
                    (res, restored_txt)
                },
                move |(res, restored_txt)| match res {
                    Ok(_) => {
                        buf_done.set_text(&restored_txt);
                        df_done.set_visible(false);
                        let count = mgr_after.list_backups(&spec_after).len();
                        undo_done.set_sensitive(count > 0);
                        if loc.is_zh() {
                            bak_done.set_text(&format!("{count} 份备份"));
                        } else {
                            bak_done.set_text(&format!("{count} Backups"));
                        }
                        status_done.set_text(tr(
                            loc,
                            "已恢复最近一次备份并重新应用配置。",
                            "Restored most recent backup and reloaded configuration.",
                        ));
                    }
                    Err(_) => {
                        status_done.set_text(tr(
                            loc,
                            "当前文件没有可撤销的历史备份记录。",
                            "No previous backup found to undo for this file.",
                        ));
                    }
                },
            );
        });
    }

    page.append(&ed_card);

    // ========================================================================
    // Card 2: 7-Layer Read-Only System Health Audit (`run_seven_layer_health_audit`)
    // ========================================================================
    let (audit_card, audit_hdr, audit_body) = build_section_card(
        tr(loc, "七层系统健康诊断中心", "7-Layer System Health Audit"),
        Some(tr(
            loc,
            "只读巡检合成器 KDL、显卡 VA-API、PipeWire 管线、桌面门户、字体输入法、ZRAM 存储与安全策略。",
            "Read-only diagnostic across compositor KDL, GPU VA-API, PipeWire audio, portals, fonts/IME, ZRAM swap, and security.",
        )),
    );
    coord.register_card("system-audit", &scroller, &audit_card);

    let audit_summary_badge = gtk4::Label::new(Some(tr(loc, "准备就绪", "Ready")));
    audit_summary_badge.add_css_class("nyx-badge");
    audit_summary_badge.add_css_class("nyx-tabular");
    audit_hdr.append(&audit_summary_badge);

    let btn_run_audit =
        make_pill_button(tr(loc, "执行七层系统诊断", "Run 7-Layer Health Audit"), true);
    audit_hdr.append(&btn_run_audit);

    let audit_rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    audit_rows_box.set_hexpand(true);
    audit_body.append(&audit_rows_box);

    let render_audit_report: Rc<dyn Fn(&SystemHealthAuditReport)> = {
        let rows_w = audit_rows_box.clone();
        let sum_w = audit_summary_badge;
        let hero_w = hero_badge;

        Rc::new(move |rep: &SystemHealthAuditReport| {
            clear_box_children(&rows_w);
            let sum_txt = if loc.is_zh() {
                format!(
                    "正常 {} · 提示 {} · 异常 {}",
                    rep.ok_count, rep.warn_count, rep.error_count
                )
            } else {
                format!(
                    "{} OK · {} Warnings · {} Errors",
                    rep.ok_count, rep.warn_count, rep.error_count
                )
            };
            sum_w.set_text(&sum_txt);
            hero_w.set_text(&sum_txt);

            for item in &rep.items {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nyx-stream-row");
                row.set_hexpand(true);

                let idx_pill = gtk4::Label::new(Some(&format!("{:02}", item.layer_index)));
                idx_pill.add_css_class("nyx-kbd");
                idx_pill.add_css_class("nyx-tabular");
                idx_pill.set_valign(gtk4::Align::Start);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
                col.set_hexpand(true);

                let layer_txt = sanitize_audit_text(
                    item.layer_label(loc.is_zh()),
                    "系统诊断层",
                    "Diagnostic Layer",
                    loc,
                );
                let title_txt = sanitize_audit_text(
                    item.title(loc.is_zh()),
                    "系统组件健康检查",
                    "Component Health Check",
                    loc,
                );
                let hdr_line = format!("{layer_txt} — {title_txt}");
                let t_lbl = gtk4::Label::new(Some(&hdr_line));
                t_lbl.add_css_class("nyx-nav-title");
                t_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&t_lbl, 64);

                let detail_txt = sanitize_audit_text(
                    item.detail(loc.is_zh()),
                    "已完成只读状态巡检",
                    "Read-only status check completed",
                    loc,
                );
                let d_lbl = gtk4::Label::new(Some(&detail_txt));
                d_lbl.add_css_class("nyx-caption");
                d_lbl.set_halign(gtk4::Align::Start);
                d_lbl.set_wrap(true);
                d_lbl.set_xalign(0.0);

                col.append(&t_lbl);
                col.append(&d_lbl);

                let raw_hint = item.hint(loc.is_zh());
                if !raw_hint.trim().is_empty() {
                    let hint_txt = sanitize_audit_text(
                        raw_hint,
                        "可在软件与安全页查看可选组件建议",
                        "Check Packages & Security for optional tool recommendations",
                        loc,
                    );
                    let h_lbl = gtk4::Label::new(Some(&hint_txt));
                    h_lbl.add_css_class("nyx-caption");
                    h_lbl.set_halign(gtk4::Align::Start);
                    h_lbl.set_wrap(true);
                    h_lbl.set_xalign(0.0);
                    col.append(&h_lbl);
                }

                let (sev_txt, sev_cls) = severity_badge_copy(item.severity, loc);
                let sev_badge = gtk4::Label::new(Some(sev_txt));
                sev_badge.add_css_class("nyx-badge");
                sev_badge.add_css_class(sev_cls);
                sev_badge.set_valign(gtk4::Align::Center);

                row.append(&idx_pill);
                row.append(&col);
                row.append(&sev_badge);
                rows_w.append(&row);
            }
        })
    };

    if let Some(ref initial_audit) = initial.health_audit {
        render_audit_report(initial_audit);
    } else {
        let placeholder = gtk4::Label::new(Some(tr(
            loc,
            "点击右上角按钮即可在后台执行七层只读健康体检。",
            "Click Run 7-Layer Health Audit above to inspect all seven desktop layers.",
        )));
        placeholder.add_css_class("nyx-caption");
        placeholder.set_halign(gtk4::Align::Start);
        audit_rows_box.append(&placeholder);
    }

    {
        let rt = runtime.clone();
        let niri_dir = runtime
            .niri_root_config
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let render_c = Rc::clone(&render_audit_report);
        let btn_self = btn_run_audit.clone();

        btn_run_audit.connect_clicked(move |_| {
            btn_self.set_sensitive(false);
            let dir_bg = niri_dir.clone();
            let render_done = Rc::clone(&render_c);
            let btn_done = btn_self.clone();
            rt.spawn_on_main(
                async move { run_seven_layer_health_audit(&dir_bg).await },
                move |report| {
                    render_done(&report);
                    btn_done.set_sensitive(true);
                },
            );
        });
    }

    page.append(&audit_card);

    // ========================================================================
    // Card 3: Transactional Snapshots & Two-Step Factory Defaults
    // ========================================================================
    let (snap_card, snap_hdr, snap_body) = build_section_card(
        tr(loc, "配置时间点快照与出厂默认恢复", "Config Snapshots & Factory Defaults"),
        Some(tr(
            loc,
            "创建与恢复完整 KDL 模块快照；恢复出厂默认将严格保留显示器分辨率与显卡环境防闪烁参数。",
            "Create and restore full KDL module snapshots; factory reset preserves monitor layout and hardware display stability guards.",
        )),
    );
    coord.register_card("kdl-snapshots", &scroller, &snap_card);

    let snap_count_init = if loc.is_zh() {
        format!("{} 份快照", initial.snapshots.len())
    } else {
        format!("{} Snapshots", initial.snapshots.len())
    };
    let snap_count_badge = gtk4::Label::new(Some(&snap_count_init));
    snap_count_badge.add_css_class("nyx-badge");
    snap_count_badge.add_css_class("nyx-tabular");
    snap_hdr.append(&snap_count_badge);

    // Create Snapshot row
    let create_snap_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let snap_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "快照备注名称（如：调整多屏高刷前）",
            "Snapshot label (e.g. Before monitor tuning)",
        ))
        .hexpand(true)
        .build();
    let btn_create_snap = make_pill_button(tr(loc, "创建配置快照", "Create Snapshot"), true);
    create_snap_row.append(&snap_entry);
    create_snap_row.append(&btn_create_snap);
    snap_body.append(&create_snap_row);

    let snap_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "恢复任何快照前均会自动执行 Niri 语法完整性校验。",
        "Every snapshot is validated via niri validate before atomic restoration.",
    )));
    snap_status_lbl.add_css_class("nyx-caption");
    snap_status_lbl.set_halign(gtk4::Align::Start);
    snap_status_lbl.set_wrap(true);
    snap_status_lbl.set_xalign(0.0);
    snap_body.append(&snap_status_lbl);

    let snaps_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    snaps_list_box.set_hexpand(true);
    snap_body.append(&snaps_list_box);

    let snaps_state: Rc<RefCell<Vec<ConfigSnapshotMeta>>> =
        Rc::new(RefCell::new(initial.snapshots.clone()));

    let rebuild_snaps_fn: Rc<dyn Fn()> = {
        let list_w = snaps_list_box;
        let state_ref = Rc::clone(&snaps_state);
        let badge_w = snap_count_badge;
        let status_w = snap_status_lbl.clone();
        let rt_base = runtime.clone();

        Rc::new(move || {
            clear_box_children(&list_w);
            let list = state_ref.borrow().clone();
            if loc.is_zh() {
                badge_w.set_text(&format!("{} 份快照", list.len()));
            } else {
                badge_w.set_text(&format!("{} Snapshots", list.len()));
            }

            if list.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前暂无历史配置快照，点击上方按钮即可一键备份整套 KDL 配置。",
                    "No recovery snapshots saved yet. Click Create Snapshot above to capture all KDL modules.",
                )));
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                list_w.append(&empty);
                return;
            }

            for (idx, snap) in list.iter().take(12).enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nyx-stream-row");
                row.set_hexpand(true);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);

                let disp_title = localize_snapshot_title(snap, idx, loc);
                let t_lbl = gtk4::Label::new(Some(&disp_title));
                t_lbl.add_css_class("nyx-nav-title");
                t_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&t_lbl, 44);

                let meta_txt = if loc.is_zh() {
                    format!("包含 {} 个 .kdl 模块文件", snap.file_count)
                } else {
                    format!("{} .kdl module files", snap.file_count)
                };
                let m_lbl = gtk4::Label::new(Some(&meta_txt));
                m_lbl.add_css_class("nyx-caption");
                m_lbl.set_halign(gtk4::Align::Start);

                col.append(&t_lbl);
                col.append(&m_lbl);

                let btn_restore =
                    make_pill_button(tr(loc, "校验并恢复", "Validate & Restore"), false);

                let snap_id = snap.id.clone();
                let rt_r = rt_base.clone();
                let status_r = status_w.clone();
                btn_restore.connect_clicked(move |_| {
                    if rt_r.read_only_mode {
                        return;
                    }
                    let mgr = rt_r.snapshot_mgr.clone();
                    let niri_c = rt_r.niri.clone();
                    let id_bg = snap_id.clone();
                    let st_done = status_r.clone();
                    rt_r.spawn_on_main(
                        async move {
                            let res = mgr.restore_snapshot(&id_bg).await;
                            if res.is_ok()
                                && let Some(client) = niri_c
                            {
                                let _ = client.action(NiriAction::LoadConfigFile { path: None }).await;
                            }
                            res
                        },
                        move |res| match res {
                            Ok(count) => {
                                if loc.is_zh() {
                                    st_done.set_text(&format!(
                                        "已通过校验并成功恢复 {count} 个 .kdl 模块文件。"
                                    ));
                                } else {
                                    st_done.set_text(&format!(
                                        "Validated and restored {count} .kdl module files."
                                    ));
                                }
                            }
                            Err(_) => {
                                st_done.set_text(tr(
                                    loc,
                                    "快照恢复失败：语法校验未通过或快照目录缺失。",
                                    "Snapshot restore failed validation or snapshot files were missing.",
                                ));
                            }
                        },
                    );
                });

                row.append(&col);
                row.append(&btn_restore);
                list_w.append(&row);
            }
        })
    };

    rebuild_snaps_fn();

    {
        let rt = runtime.clone();
        let entry_w = snap_entry;
        let state_ref = Rc::clone(&snaps_state);
        let rebuild_c = Rc::clone(&rebuild_snaps_fn);
        let status_w = snap_status_lbl.clone();

        btn_create_snap.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let raw_lbl = entry_w.text().trim().to_string();
            let label = if !raw_lbl.is_empty() {
                raw_lbl
            } else if loc.is_zh() {
                "手动创建快照".to_string()
            } else {
                "Manual Snapshot".to_string()
            };
            let mgr = rt.snapshot_mgr.clone();
            let entry_done = entry_w.clone();
            let st_done = Rc::clone(&state_ref);
            let rb_done = Rc::clone(&rebuild_c);
            let msg_done = status_w.clone();

            rt.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let created = mgr.create_snapshot(&label)?;
                        let list = mgr.list_snapshots()?;
                        Ok::<_, selandia_sys::NiriError>((created, list))
                    })
                    .await
                },
                move |join_res| {
                    if let Ok(Ok((_, updated_list))) = join_res {
                        entry_done.set_text("");
                        *st_done.borrow_mut() = updated_list;
                        rb_done();
                        msg_done.set_text(tr(
                            loc,
                            "已创建新的配置恢复快照。",
                            "Created new configuration recovery snapshot.",
                        ));
                    } else {
                        msg_done.set_text(tr(
                            loc,
                            "创建配置快照时发生读写错误。",
                            "Failed creating configuration snapshot.",
                        ));
                    }
                },
            );
        });
    }

    // Two-step confirmed Transactional Factory Defaults row
    let factory_sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    snap_body.append(&factory_sep);

    let factory_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    factory_row.set_hexpand(true);

    let factory_desc = gtk4::Label::new(Some(tr(
        loc,
        "恢复出厂默认会自动创建回滚快照，重置外观、平铺与电源参数，同时保留显示器与硬件环境配置。",
        "Transactional factory reset creates a pre-reset snapshot, resets managed theme/layout/power files, and preserves monitor and hardware guards.",
    )));
    factory_desc.add_css_class("nyx-caption");
    factory_desc.set_halign(gtk4::Align::Start);
    factory_desc.set_hexpand(true);
    factory_desc.set_wrap(true);
    factory_desc.set_xalign(0.0);

    let btn_factory_arm = gtk4::Button::with_label(tr(
        loc,
        "恢复出厂默认设置",
        "Restore Factory Defaults",
    ));
    btn_factory_arm.add_css_class("nyx-pill-btn");
    btn_factory_arm.set_valign(gtk4::Align::Center);
    set_pointer(&btn_factory_arm);

    let btn_factory_confirm = gtk4::Button::with_label(tr(
        loc,
        "确认恢复出厂默认",
        "Confirm Factory Reset",
    ));
    btn_factory_confirm.add_css_class("nyx-pill-btn");
    btn_factory_confirm.add_css_class("nyx-action-danger");
    btn_factory_confirm.set_valign(gtk4::Align::Center);
    btn_factory_confirm.set_visible(false);
    set_pointer(&btn_factory_confirm);

    {
        let confirm_w = btn_factory_confirm.clone();
        btn_factory_arm.connect_clicked(move |_| {
            confirm_w.set_visible(!confirm_w.is_visible());
        });
    }

    {
        let rt = runtime.clone();
        let confirm_self = btn_factory_confirm.clone();
        let status_w = snap_status_lbl;
        let state_ref = Rc::clone(&snaps_state);
        let rebuild_c = Rc::clone(&rebuild_snaps_fn);

        btn_factory_confirm.connect_clicked(move |_| {
            confirm_self.set_visible(false);
            if rt.read_only_mode {
                return;
            }
            let niri_dir = rt
                .niri_root_config
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            let state_dir = state_root_dir();
            let mgr = rt.snapshot_mgr.clone();
            let niri_c = rt.niri.clone();
            let st_done = status_w.clone();
            let list_done = Rc::clone(&state_ref);
            let rb_done = Rc::clone(&rebuild_c);

            rt.spawn_on_main(
                async move {
                    let res = restore_factory_defaults_transactional(&niri_dir, &state_dir).await;
                    if res.is_ok()
                        && let Some(client) = niri_c
                    {
                        let _ = client.action(NiriAction::LoadConfigFile { path: None }).await;
                    }
                    let snaps = mgr.list_snapshots().unwrap_or_default();
                    (res, snaps)
                },
                move |(res, snaps)| match res {
                    Ok(outcome) => {
                        *list_done.borrow_mut() = snaps;
                        rb_done();
                        if loc.is_zh() {
                            st_done.set_text(&format!(
                                "已事务级恢复 {} 份默认配置，并完好保留 {} 份显示器与硬件防护文件。",
                                outcome.reset_files.len(),
                                outcome.preserved_guards.len()
                            ));
                        } else {
                            st_done.set_text(&format!(
                                "Reset {} managed files to factory defaults while preserving {} hardware guard files.",
                                outcome.reset_files.len(),
                                outcome.preserved_guards.len()
                            ));
                        }
                    }
                    Err(_) => {
                        st_done.set_text(tr(
                            loc,
                            "恢复出厂默认失败，所有配置文件已自动原子回滚。",
                            "Factory reset failed validation; all touched files were atomically rolled back.",
                        ));
                    }
                },
            );
        });
    }

    factory_row.append(&factory_desc);
    factory_row.append(&btn_factory_arm);
    factory_row.append(&btn_factory_confirm);
    snap_body.append(&factory_row);

    page.append(&snap_card);
    scroller
}
