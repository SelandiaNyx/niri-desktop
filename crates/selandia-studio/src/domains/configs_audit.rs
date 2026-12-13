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
use libadwaita::prelude::*;
use selandia_design::{
    UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy,
};
use selandia_ipc::UiLocale;
use selandia_sys::{
    AppearanceConfigFile, AuditSeverity, ConfigCatalogEntry, ConfigCategory, ConfigSnapshotMeta,
    LanguageConfigFile, NiriAction, SystemHealthAuditReport, load_user_desktop_state,
    restore_factory_defaults_transactional, run_seven_layer_health_audit, state_root_dir,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_domain_hero, build_section_card, clear_box_children,
    configure_ellipsize, create_domain_scroller, make_pill_button, set_badge_state, set_pill_active,
    set_pointer, confirm_destructive,
};
use crate::runtime::{ActiveThemeConfig, StudioInitialData, StudioRuntime};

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

fn severity_badge_copy(sev: AuditSeverity, loc: UiLocale) -> (&'static str, BadgeKind) {
    match (sev, loc) {
        (AuditSeverity::Ok, UiLocale::ZhCn) => ("正常", BadgeKind::Ok),
        (AuditSeverity::Warn, UiLocale::ZhCn) => ("提示", BadgeKind::Warn),
        (AuditSeverity::Error, UiLocale::ZhCn) => ("异常", BadgeKind::Err),
        (AuditSeverity::Ok, UiLocale::EnUs) => ("OK", BadgeKind::Ok),
        (AuditSeverity::Warn, UiLocale::EnUs) => ("Warning", BadgeKind::Warn),
        (AuditSeverity::Error, UiLocale::EnUs) => ("Error", BadgeKind::Err),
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

    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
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
    file_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "选择配置文件",
        "Select configuration file",
    ))]);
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

    let file_path_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    file_path_row.set_hexpand(true);
    let file_path_lbl = gtk4::Label::new(None);
    file_path_lbl.add_css_class("nyx-caption");
    file_path_lbl.add_css_class("nyx-tabular");
    file_path_lbl.add_css_class("nyx-user-content");
    file_path_lbl.set_halign(gtk4::Align::Start);
    file_path_lbl.set_hexpand(true);
    file_path_lbl.set_single_line_mode(true);
    file_path_lbl.set_ellipsize(pango::EllipsizeMode::Middle);

    let copy_path_tip = tr(loc, "复制配置文件完整路径", "Copy configuration file path");
    let btn_copy_path = gtk4::Button::from_icon_name("edit-copy-symbolic");
    btn_copy_path.add_css_class("nyx-icon-btn");
    btn_copy_path.set_tooltip_text(Some(copy_path_tip));
    btn_copy_path.update_property(&[gtk4::accessible::Property::Label(copy_path_tip)]);
    set_pointer(&btn_copy_path);
    {
        let path_lbl_c = file_path_lbl.clone();
        let coord_cp = coord.clone();
        btn_copy_path.connect_clicked(move |btn| {
            let p = path_lbl_c.text();
            if p.trim().is_empty() {
                return;
            }
            btn.display().clipboard().set_text(p.as_str());
            coord_cp.toast(tr(loc, "已复制配置文件路径。", "Copied configuration path."));
        });
    }
    file_path_row.append(&file_path_lbl);
    file_path_row.append(&btn_copy_path);
    ed_body.append(&file_path_row);

    // Monospace Config TextView
    let editor_buffer = gtk4::TextBuffer::new(None);
    let editor_view = gtk4::TextView::with_buffer(&editor_buffer);
    editor_view.set_monospace(true);
    editor_view.set_top_margin(8);
    editor_view.set_bottom_margin(8);
    editor_view.set_left_margin(10);
    editor_view.set_right_margin(10);
    editor_view.add_css_class("nyx-code-editor");
    editor_view.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "配置文件内容编辑器",
        "Configuration file editor",
    ))]);

    let editor_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(210)
        .max_content_height(260)
        .hexpand(true)
        .child(&editor_view)
        .build();
    editor_scroll.add_css_class("nyx-code-scroll");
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
    let hint_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    hint_spacer.set_hexpand(true);
    let shortcut_hint = gtk4::Label::new(Some(tr(
        loc,
        "Ctrl+S 保存 · Ctrl+R 刷新 · Esc 退出焦点",
        "Ctrl+S Save · Ctrl+R Reload · Esc Unfocus",
    )));
    shortcut_hint.add_css_class("nyx-caption");
    shortcut_hint.add_css_class("dim");
    action_row.append(&hint_spacer);
    action_row.append(&shortcut_hint);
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

    // Collapsible Unified Diff / Validation Output Pane
    let diff_buffer = gtk4::TextBuffer::new(None);
    let diff_view = gtk4::TextView::with_buffer(&diff_buffer);
    diff_view.set_monospace(true);
    diff_view.set_editable(false);
    diff_view.set_top_margin(6);
    diff_view.set_bottom_margin(6);
    diff_view.set_left_margin(10);
    diff_view.set_right_margin(10);
    diff_view.add_css_class("nyx-code-editor");
    diff_view.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "差异对比与语法校验输出",
        "Diff preview and syntax validation output",
    ))]);

    let diff_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(130)
        .max_content_height(180)
        .hexpand(true)
        .visible(false)
        .child(&diff_view)
        .build();
    diff_scroll.add_css_class("nyx-code-scroll");
    ed_body.append(&diff_scroll);

    let visible_entries: Rc<RefCell<Vec<ConfigCatalogEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let suppress_dd = Rc::new(Cell::new(false));
    let loaded_text: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let suppress_dirty = Rc::new(Cell::new(false));
    let current_file_idx = Rc::new(Cell::new(0_u32));

    {
        let buf_c = editor_buffer.clone();
        let loaded_c = Rc::clone(&loaded_text);
        let sup_d = Rc::clone(&suppress_dirty);
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        editor_buffer.connect_changed(move |_| {
            if sup_d.get() {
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
        let diff_sc = diff_scroll.clone();
        let status_w = editor_status_lbl.clone();
        let loaded_c = Rc::clone(&loaded_text);
        let sup_d = Rc::clone(&suppress_dirty);
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        let cur_idx_ref = Rc::clone(&current_file_idx);
        let global_ro = runtime.read_only_mode;

        Rc::new(move |idx: usize| {
            let entry_opt = entries_ref.borrow().get(idx).cloned();
            let Some(entry) = entry_opt else {
                cur_idx_ref.set(0);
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
                set_badge_state(&bak_w, BadgeKind::Neutral, tr(loc, "0 份备份", "0 Backups"));
                btn_diff_w.set_sensitive(false);
                btn_save_w.set_sensitive(false);
                btn_val_w.set_sensitive(false);
                btn_undo_w.set_sensitive(false);
                status_w.remove_css_class("error");
                status_w.set_text(tr(
                    loc,
                    "当前分类下暂无可检视的配置文件。",
                    "No configuration files found in this category.",
                ));
                return;
            };
            cur_idx_ref.set(idx as u32);
            diff_sc.set_visible(false);

            let content = mgr.read_config_text(&entry.id).unwrap_or_default();
            sup_d.set(true);
            buf.set_text(&content);
            *loaded_c.borrow_mut() = content;
            sup_d.set(false);
            dirty_flag.set(false);
            view.set_editable(!entry.read_only && !global_ro);
            btn_diff_w.set_sensitive(true);

            let abs_path = if entry.path.is_absolute() {
                entry.path.clone()
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| std::path::PathBuf::from("/"))
                    .join(&entry.path)
            };
            let path_str = abs_path.display().to_string();
            desc_w.set_text(entry.description(loc.is_zh()));
            path_w.set_text(&path_str);
            path_w.set_tooltip_text(Some(&path_str));
            copy_path_w.set_sensitive(true);
            status_w.remove_css_class("error");

            if entry.read_only {
                set_badge_state(&ro_w, BadgeKind::Warn, tr(loc, "系统只读", "Read-Only"));
                btn_save_w.set_sensitive(false);
                btn_val_w.set_sensitive(false);
                btn_undo_w.set_sensitive(false);
                btn_save_w.set_tooltip_text(Some(tr(
                    loc,
                    "系统级只读配置不可保存修改",
                    "Read-only system file cannot be modified",
                )));
                btn_undo_w.set_tooltip_text(None);
                set_badge_state(&bak_w, BadgeKind::Neutral, tr(loc, "只读文件", "Read-Only"));
                status_w.set_text(tr(
                    loc,
                    "当前为 /etc 系统级只读检视文件，禁止无授权静默改写。",
                    "Read-only /etc system configuration view; unprivileged background edits are disabled.",
                ));
            } else if global_ro {
                set_badge_state(&ro_w, BadgeKind::Warn, tr(loc, "只读预览", "Preview Mode"));
                btn_save_w.set_sensitive(false);
                btn_val_w.set_sensitive(true);
                btn_undo_w.set_sensitive(false);
                btn_save_w.set_tooltip_text(Some(ro_tip));
                btn_undo_w.set_tooltip_text(Some(ro_tip));
                let backups = mgr.list_backups(&entry.id);
                let bak_txt = if loc.is_zh() {
                    format!("{} 份备份", backups.len())
                } else {
                    format!("{} Backups", backups.len())
                };
                set_badge_state(&bak_w, BadgeKind::Neutral, &bak_txt);
                status_w.set_text(tr(
                    loc,
                    "当前处于只读预览模式，仅允许只读检视、对比差异与校验语法。",
                    "Read-only preview mode active; inspection, diff, and syntax validation remain enabled.",
                ));
            } else {
                set_badge_state(&ro_w, BadgeKind::Accent, tr(loc, "可编辑配置", "Editable"));
                btn_save_w.set_sensitive(true);
                btn_val_w.set_sensitive(true);
                btn_save_w.set_tooltip_text(Some(tr(
                    loc,
                    "校验语法并保存配置（Ctrl+S）",
                    "Validate syntax and save configuration (Ctrl+S)",
                )));
                let backups = mgr.list_backups(&entry.id);
                btn_undo_w.set_sensitive(!backups.is_empty());
                btn_undo_w.set_tooltip_text(None);
                let bak_txt = if loc.is_zh() {
                    format!("{} 份备份", backups.len())
                } else {
                    format!("{} Backups", backups.len())
                };
                set_badge_state(
                    &bak_w,
                    if backups.is_empty() {
                        BadgeKind::Neutral
                    } else {
                        BadgeKind::Ok
                    },
                    &bak_txt,
                );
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
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        let cur_idx_ref = Rc::clone(&current_file_idx);
        file_dd.connect_selected_notify(move |dd| {
            if sup.get() {
                return;
            }
            let next_idx = dd.selected() as usize;
            let prev_idx = cur_idx_ref.get();
            if next_idx as u32 == prev_idx {
                return;
            }
            if !dirty_flag.get() {
                load_fn(next_idx);
                return;
            }
            let load_ok = Rc::clone(&load_fn);
            let dd_cancel = dd.clone();
            let sup_cancel = Rc::clone(&sup);
            confirm_discard_unsaved(
                dd.upcast_ref::<gtk4::Widget>(),
                loc,
                move || load_ok(next_idx),
                move || {
                    sup_cancel.set(true);
                    dd_cancel.set_selected(prev_idx);
                    sup_cancel.set(false);
                },
            );
        });
    }

    let cat_btns_rc = Rc::new(cat_btns);
    for (cat_val, btn) in cat_btns_rc.iter() {
        let target_cat = *cat_val;
        let active_c = Rc::clone(&active_cat);
        let all_b = Rc::clone(&cat_btns_rc);
        let pop_c = Rc::clone(&populate_category_fn);
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        btn.connect_clicked(move |b| {
            if active_c.get() == target_cat {
                return;
            }
            let apply_cat = {
                let active_c2 = Rc::clone(&active_c);
                let all_b2 = Rc::clone(&all_b);
                let pop_c2 = Rc::clone(&pop_c);
                move || {
                    active_c2.set(target_cat);
                    for (c, btn_item) in all_b2.iter() {
                        set_pill_active(btn_item, *c == target_cat);
                    }
                    pop_c2(target_cat);
                }
            };
            if !dirty_flag.get() {
                apply_cat();
                return;
            }
            confirm_discard_unsaved(
                b.upcast_ref::<gtk4::Widget>(),
                loc,
                apply_cat,
                || {},
            );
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
        let df_buf = diff_buffer.clone();
        let df_sc = diff_scroll.clone();
        let status_w = editor_status_lbl.clone();
        let btn_val_self = btn_validate.clone();
        let coord_v = coord.clone();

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
            btn_val_self.set_sensitive(false);
            btn_val_self.set_label(tr(loc, "校验中…", "Validating…"));
            status_w.remove_css_class("error");
            status_w.set_text(tr(loc, "正在执行语法校验…", "Validating configuration syntax..."));
            let status_done = status_w.clone();
            let btn_done = btn_val_self.clone();
            let df_buf_done = df_buf.clone();
            let df_sc_done = df_sc.clone();
            let coord_done = coord_v.clone();

            rt.spawn_on_main(
                async move {
                    mgr_bg
                        .validate_proposed_content(&spec_id, &proposed)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_label(tr(loc, "语法校验", "Validate Syntax"));
                    btn_done.set_sensitive(true);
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

    // Save with Atomic Backup button
    {
        let entries_ref = Rc::clone(&visible_entries);
        let dd_w = file_dd.clone();
        let mgr = Arc::clone(&runtime.config_mgr);
        let rt = runtime.clone();
        let ed_buf = editor_buffer.clone();
        let df_buf = diff_buffer.clone();
        let status_w = editor_status_lbl.clone();
        let bak_w = backup_count_badge.clone();
        let btn_save_self = btn_save.clone();
        let btn_val_w = btn_validate.clone();
        let btn_undo_w = btn_undo.clone();
        let df_sc = diff_scroll.clone();
        let loaded_ref = Rc::clone(&loaded_text);
        let dirty_ref = Rc::clone(&coord.editor_dirty);
        let coord_s = coord.clone();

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

            btn_save_self.set_sensitive(false);
            btn_save_self.set_label(tr(loc, "保存中…", "Saving…"));
            btn_val_w.set_sensitive(false);
            status_w.remove_css_class("error");
            status_w.set_text(tr(
                loc,
                "正在校验语法并写入原子备份…",
                "Validating syntax and writing atomic backup...",
            ));
            let status_done = status_w.clone();
            let bak_done = bak_w.clone();
            let save_done = btn_save_self.clone();
            let val_done = btn_val_w.clone();
            let undo_done = btn_undo_w.clone();
            let df_buf_done = df_buf.clone();
            let df_done = df_sc.clone();
            let mgr_after = Arc::clone(&mgr);
            let spec_after = entry.id;
            let loaded_done = Rc::clone(&loaded_ref);
            let dirty_done = Rc::clone(&dirty_ref);
            let saved_text = proposed.clone();
            let coord_done = coord_s.clone();

            rt.spawn_on_main(
                async move {
                    let res = mgr_bg
                        .save_config_with_backup(&spec_id, &proposed)
                        .await
                        .map_err(|e| e.to_string());
                    if res.is_ok()
                        && is_niri
                        && let Some(client) = niri_client
                    {
                        let _ = client.action(NiriAction::LoadConfigFile { path: None }).await;
                    }
                    res
                },
                move |res| {
                    save_done.set_label(tr(loc, "原子备份保存", "Save with Backup"));
                    save_done.set_sensitive(true);
                    val_done.set_sensitive(true);
                    match res {
                        Ok(_) => {
                            *loaded_done.borrow_mut() = saved_text;
                            dirty_done.set(false);
                            df_done.set_visible(false);
                            status_done.remove_css_class("error");
                            let count = mgr_after.list_backups(&spec_after).len();
                            undo_done.set_sensitive(count > 0);
                            let bak_txt = if loc.is_zh() {
                                format!("{count} 份备份")
                            } else {
                                format!("{count} Backups")
                            };
                            set_badge_state(&bak_done, BadgeKind::Ok, &bak_txt);
                            let msg = tr(
                                loc,
                                "已创建备份并原子保存配置，实时重载已生效。",
                                "Saved configuration with atomic backup and reloaded active session.",
                            );
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(err_detail) => {
                            if !err_detail.trim().is_empty() {
                                df_buf_done.set_text(&err_detail);
                                df_done.set_visible(true);
                            }
                            status_done.add_css_class("error");
                            let msg = tr(
                                loc,
                                "保存已拦截：语法校验未通过，原文件未改动（详见下方输出）。",
                                "Save blocked: validation failed; original file untouched (details below).",
                            );
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                    }
                },
            );
        });
    }

    let dd_sc = file_dd.clone();
    let df_sc_key = diff_scroll.clone();
    let status_sc_key = editor_status_lbl.clone();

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
        let loaded_ref = Rc::clone(&loaded_text);
        let sup_d = Rc::clone(&suppress_dirty);
        let dirty_ref = Rc::clone(&coord.editor_dirty);
        let coord_u = coord.clone();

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

            undo_btn_self.set_sensitive(false);
            undo_btn_self.set_label(tr(loc, "撤销中…", "Undoing…"));
            status_w.remove_css_class("error");

            let status_done = status_w.clone();
            let buf_done = ed_buf.clone();
            let bak_done = bak_w.clone();
            let undo_done = undo_btn_self.clone();
            let df_done = df_sc.clone();
            let mgr_after = Arc::clone(&mgr);
            let spec_after = entry.id;
            let loaded_done = Rc::clone(&loaded_ref);
            let sup_done = Rc::clone(&sup_d);
            let dirty_done = Rc::clone(&dirty_ref);
            let coord_done = coord_u.clone();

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
                move |(res, restored_txt)| {
                    undo_done.set_label(tr(loc, "一键撤销修改", "Undo Last Change"));
                    match res {
                        Ok(_) => {
                            sup_done.set(true);
                            buf_done.set_text(&restored_txt);
                            *loaded_done.borrow_mut() = restored_txt;
                            sup_done.set(false);
                            dirty_done.set(false);
                            df_done.set_visible(false);
                            status_done.remove_css_class("error");
                            let count = mgr_after.list_backups(&spec_after).len();
                            undo_done.set_sensitive(count > 0);
                            let bak_txt = if loc.is_zh() {
                                format!("{count} 份备份")
                            } else {
                                format!("{count} Backups")
                            };
                            set_badge_state(
                                &bak_done,
                                if count > 0 {
                                    BadgeKind::Ok
                                } else {
                                    BadgeKind::Neutral
                                },
                                &bak_txt,
                            );
                            let msg = tr(
                                loc,
                                "已恢复最近一次备份并重新应用配置。",
                                "Restored most recent backup and reloaded configuration.",
                            );
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(_) => {
                            let count = mgr_after.list_backups(&spec_after).len();
                            undo_done.set_sensitive(count > 0);
                            status_done.add_css_class("error");
                            let msg = tr(
                                loc,
                                "当前文件没有可撤销的历史备份记录。",
                                "No previous backup found to undo for this file.",
                            );
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                    }
                },
            );
        });
    }

    // Configs & Audit keyboard shortcuts:
    // - `Ctrl+S`: save with atomic backup (or toast why read-only)
    // - `Ctrl+R` / `F5`: reload active config from disk (guarded if dirty)
    // - `Esc`: collapse diff/validation output or release `TextView` focus cleanly
    {
        let save_sc = gtk4::ShortcutController::new();
        save_sc.set_scope(gtk4::ShortcutScope::Local);
        save_sc.set_propagation_phase(gtk4::PropagationPhase::Capture);

        let btn_save_sc = btn_save;
        let coord_save = coord.clone();
        save_sc.add_shortcut(gtk4::Shortcut::new(
            gtk4::ShortcutTrigger::parse_string("<Control>s"),
            Some(gtk4::CallbackAction::new(move |_, _| {
                if btn_save_sc.is_sensitive() {
                    btn_save_sc.emit_clicked();
                } else {
                    coord_save.toast(tr(
                        loc,
                        "当前为只读模式或只读系统文件，无法保存。",
                        "Read-only file or preview mode; saving is disabled.",
                    ));
                }
                glib::Propagation::Stop
            })),
        ));

        let add_reload_shortcut = |trigger_str: &str| {
            let dd_r = dd_sc.clone();
            let load_r = Rc::clone(&load_selected_entry);
            let dirty_r = Rc::clone(&coord.editor_dirty);
            let status_r = status_sc_key.clone();
            let coord_r = coord.clone();
            save_sc.add_shortcut(gtk4::Shortcut::new(
                gtk4::ShortcutTrigger::parse_string(trigger_str),
                Some(gtk4::CallbackAction::new(move |w, _| {
                    let cur_idx = dd_r.selected() as usize;
                    let load_ok = Rc::clone(&load_r);
                    let st_ok = status_r.clone();
                    let cd_ok = coord_r.clone();
                    let do_reload = move || {
                        load_ok(cur_idx);
                        let msg = tr(
                            loc,
                            "已从磁盘重新加载当前配置文件。",
                            "Reloaded active configuration from disk.",
                        );
                        st_ok.set_text(msg);
                        cd_ok.toast(msg);
                    };
                    if dirty_r.get() {
                        confirm_discard_unsaved(w, loc, do_reload, || {});
                    } else {
                        do_reload();
                    }
                    glib::Propagation::Stop
                })),
            ));
        };
        add_reload_shortcut("<Control>r");
        add_reload_shortcut("F5");

        let df_esc = df_sc_key;
        let ed_esc = editor_view;
        let dd_esc = dd_sc;
        save_sc.add_shortcut(gtk4::Shortcut::new(
            gtk4::ShortcutTrigger::parse_string("Escape"),
            Some(gtk4::CallbackAction::new(move |_, _| {
                if df_esc.is_visible() {
                    df_esc.set_visible(false);
                    return glib::Propagation::Stop;
                }
                if ed_esc.has_focus() {
                    let _ = dd_esc.grab_focus();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            })),
        ));

        page.add_controller(save_sc);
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
            let sum_kind = if rep.error_count > 0 {
                BadgeKind::Err
            } else if rep.warn_count > 0 {
                BadgeKind::Warn
            } else {
                BadgeKind::Ok
            };
            set_badge_state(&sum_w, sum_kind, &sum_txt);
            set_badge_state(&hero_w, sum_kind, &sum_txt);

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

                let (sev_txt, sev_kind) = severity_badge_copy(item.severity, loc);
                let sev_badge = gtk4::Label::new(Some(sev_txt));
                sev_badge.add_css_class("nyx-badge");
                set_badge_state(&sev_badge, sev_kind, sev_txt);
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
        let coord_a = coord.clone();

        btn_run_audit.connect_clicked(move |_| {
            btn_self.set_sensitive(false);
            btn_self.set_label(tr(loc, "诊断中…", "Auditing…"));
            let dir_bg = niri_dir.clone();
            let render_done = Rc::clone(&render_c);
            let btn_done = btn_self.clone();
            let coord_done = coord_a.clone();
            rt.spawn_on_main(
                async move { run_seven_layer_health_audit(&dir_bg).await },
                move |report| {
                    render_done(&report);
                    btn_done.set_label(tr(loc, "执行七层系统诊断", "Run 7-Layer Health Audit"));
                    btn_done.set_sensitive(true);
                    coord_done.toast(tr(
                        loc,
                        "七层系统健康诊断已完成。",
                        "Completed 7-layer system health audit.",
                    ));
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
    snap_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "快照备注名称",
        "Snapshot label",
    ))]);
    let btn_create_snap = make_pill_button(tr(loc, "创建配置快照", "Create Snapshot"), true);
    if runtime.read_only_mode {
        snap_entry.set_sensitive(false);
        btn_create_snap.set_sensitive(false);
        snap_entry.set_tooltip_text(Some(ro_tip));
        btn_create_snap.set_tooltip_text(Some(ro_tip));
    }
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
    type RebuildSnapsFn = Rc<dyn Fn()>;
    let rebuild_snaps_slot: Rc<RefCell<Option<RebuildSnapsFn>>> = Rc::new(RefCell::new(None));

    let rebuild_snaps_fn: RebuildSnapsFn = {
        let list_w = snaps_list_box;
        let state_ref = Rc::clone(&snaps_state);
        let badge_w = snap_count_badge;
        let status_w = snap_status_lbl.clone();
        let rt_base = runtime.clone();
        let reload_ed = Rc::clone(&load_selected_entry);
        let cur_idx_ref = Rc::clone(&current_file_idx);
        let coord_base = coord.clone();
        let slot_base = Rc::clone(&rebuild_snaps_slot);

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

            let ro = rt_base.read_only_mode;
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

                let ts_secs = (snap.created_at_ms / 1000) as i64;
                let ts_txt = glib::DateTime::from_unix_local(ts_secs)
                    .ok()
                    .and_then(|dt| dt.format("%Y-%m-%d %H:%M").ok())
                    .map(|g| g.to_string())
                    .unwrap_or_default();

                let meta_txt = match (loc.is_zh(), ts_txt.is_empty()) {
                    (true, false) => format!("{ts_txt} · 包含 {} 个 .kdl 模块文件", snap.file_count),
                    (true, true) => format!("包含 {} 个 .kdl 模块文件", snap.file_count),
                    (false, false) => format!("{ts_txt} · {} .kdl module files", snap.file_count),
                    (false, true) => format!("{} .kdl module files", snap.file_count),
                };
                let m_lbl = gtk4::Label::new(Some(&meta_txt));
                m_lbl.add_css_class("nyx-caption");
                m_lbl.add_css_class("nyx-tabular");
                m_lbl.set_halign(gtk4::Align::Start);

                col.append(&t_lbl);
                col.append(&m_lbl);

                let btn_restore =
                    make_pill_button(tr(loc, "校验并恢复", "Validate & Restore"), false);
                if ro {
                    btn_restore.set_sensitive(false);
                    btn_restore.set_tooltip_text(Some(ro_tip));
                }

                let snap_id = snap.id.clone();
                let rt_r = rt_base.clone();
                let status_r = status_w.clone();
                let reload_r = Rc::clone(&reload_ed);
                let cur_idx_r = Rc::clone(&cur_idx_ref);
                let coord_r = coord_base.clone();
                let snap_title_confirm = disp_title.clone();
                btn_restore.connect_clicked(move |btn_clicked| {
                    if rt_r.read_only_mode {
                        return;
                    }
                    let btn_action = btn_clicked.clone();
                    let rt_c = rt_r.clone();
                    let id_bg = snap_id.clone();
                    let st_done = status_r.clone();
                    let reload_done = Rc::clone(&reload_r);
                    let idx_done = Rc::clone(&cur_idx_r);
                    let coord_done = coord_r.clone();

                    let confirm_body = if loc.is_zh() {
                        format!("确定将整套配置回滚到快照“{snap_title_confirm}”吗？恢复前会自动校验语法。")
                    } else {
                        format!(
                            "Restore all Niri configuration modules to snapshot \"{snap_title_confirm}\"? Syntax will be validated before overwriting."
                        )
                    };
                    confirm_destructive(
                        Some(btn_clicked),
                        tr(loc, "恢复配置快照", "Restore Snapshot"),
                        &confirm_body,
                        tr(loc, "校验并恢复", "Validate & Restore"),
                        move || {
                            btn_action.set_sensitive(false);
                            btn_action.set_label(tr(loc, "恢复中…", "Restoring…"));
                            st_done.remove_css_class("error");
                            let mgr = rt_c.snapshot_mgr.clone();
                            let niri_c = rt_c.niri.clone();
                            let btn_done = btn_action.clone();
                            let st_cb = st_done.clone();
                            let coord_cb = coord_done.clone();
                            rt_c.spawn_on_main(
                                async move {
                                    let res = mgr.restore_snapshot(&id_bg).await;
                                    if res.is_ok()
                                        && let Some(client) = niri_c
                                    {
                                        let _ = client
                                            .action(NiriAction::LoadConfigFile { path: None })
                                            .await;
                                    }
                                    res
                                },
                                move |res| {
                                    btn_done.set_label(tr(
                                        loc,
                                        "校验并恢复",
                                        "Validate & Restore",
                                    ));
                                    btn_done.set_sensitive(!rt_c.read_only_mode);
                                    match res {
                                        Ok(count) => {
                                            reload_done(idx_done.get() as usize);
                                            st_cb.remove_css_class("error");
                                            let msg = if loc.is_zh() {
                                                format!(
                                                    "已通过校验并成功恢复 {count} 个 .kdl 模块文件。"
                                                )
                                            } else {
                                                format!(
                                                    "Validated and restored {count} .kdl module files."
                                                )
                                            };
                                            st_cb.set_text(&msg);
                                            coord_cb.toast(&msg);
                                        }
                                        Err(_) => {
                                            st_cb.add_css_class("error");
                                            let msg = tr(
                                                loc,
                                                "快照恢复失败：语法校验未通过或快照目录缺失。",
                                                "Snapshot restore failed validation or snapshot files were missing.",
                                            );
                                            st_cb.set_text(msg);
                                            coord_cb.toast(msg);
                                        }
                                    }
                                },
                            );
                        },
                    );
                });

                let btn_del_snap = make_pill_button(tr(loc, "删除", "Delete"), false);
                btn_del_snap.add_css_class("nyx-action-danger");
                if ro {
                    btn_del_snap.set_sensitive(false);
                    btn_del_snap.set_tooltip_text(Some(ro_tip));
                }
                {
                    let del_id = snap.id.clone();
                    let del_dir = snap.snapshot_dir.clone();
                    let del_title = disp_title.clone();
                    let rt_d = rt_base.clone();
                    let st_d = status_w.clone();
                    let list_d = Rc::clone(&state_ref);
                    let slot_d = Rc::clone(&slot_base);
                    let coord_d = coord_base.clone();
                    btn_del_snap.connect_clicked(move |btn_clicked| {
                        if rt_d.read_only_mode {
                            return;
                        }
                        let btn_action = btn_clicked.clone();
                        let rt_c = rt_d.clone();
                        let st_done = st_d.clone();
                        let list_done = Rc::clone(&list_d);
                        let slot_done = Rc::clone(&slot_d);
                        let coord_done = coord_d.clone();
                        let id_bg = del_id.clone();
                        let dir_bg = del_dir.clone();
                        let confirm_body = if loc.is_zh() {
                            format!("确定永久删除配置快照“{del_title}”吗？此操作无法撤销。")
                        } else {
                            format!("Permanently delete snapshot \"{del_title}\"? This cannot be undone.")
                        };
                        confirm_destructive(
                            Some(btn_clicked),
                            tr(loc, "删除配置快照", "Delete Snapshot"),
                            &confirm_body,
                            tr(loc, "确认删除", "Delete Snapshot"),
                            move || {
                                btn_action.set_sensitive(false);
                                let mgr = rt_c.snapshot_mgr.clone();
                                let btn_fin = btn_action.clone();
                                let st_cb = st_done.clone();
                                let list_cb = Rc::clone(&list_done);
                                let slot_cb = Rc::clone(&slot_done);
                                let coord_cb = coord_done.clone();
                                rt_c.spawn_on_main(
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            let valid = !id_bg.is_empty()
                                                && !id_bg.contains('/')
                                                && !id_bg.contains("..")
                                                && dir_bg.file_name().and_then(|s| s.to_str())
                                                    == Some(id_bg.as_str())
                                                && dir_bg.starts_with(state_root_dir())
                                                && dir_bg.is_dir();
                                            if !valid {
                                                return Err("invalid snapshot directory".to_string());
                                            }
                                            std::fs::remove_dir_all(&dir_bg)
                                                .map_err(|e| e.to_string())?;
                                            mgr.list_snapshots().map_err(|e| e.to_string())
                                        })
                                        .await
                                        .map_err(|e| e.to_string())?
                                    },
                                    move |res| {
                                        btn_fin.set_sensitive(!rt_c.read_only_mode);
                                        match res {
                                            Ok(updated) => {
                                                *list_cb.borrow_mut() = updated;
                                                if let Some(ref f) = *slot_cb.borrow() {
                                                    f();
                                                }
                                                st_cb.remove_css_class("error");
                                                let msg = tr(
                                                    loc,
                                                    "已删除所选配置快照。",
                                                    "Deleted selected configuration snapshot.",
                                                );
                                                st_cb.set_text(msg);
                                                coord_cb.toast(msg);
                                            }
                                            Err(_) => {
                                                st_cb.add_css_class("error");
                                                let msg = tr(
                                                    loc,
                                                    "删除配置快照失败，请检查文件权限。",
                                                    "Failed deleting configuration snapshot.",
                                                );
                                                st_cb.set_text(msg);
                                                coord_cb.toast(msg);
                                            }
                                        }
                                    },
                                );
                            },
                        );
                    });
                }

                row.append(&col);
                row.append(&btn_restore);
                row.append(&btn_del_snap);
                list_w.append(&row);
            }
        })
    };

    *rebuild_snaps_slot.borrow_mut() = Some(Rc::clone(&rebuild_snaps_fn));
    rebuild_snaps_fn();

    {
        let btn_cs = btn_create_snap.clone();
        snap_entry.connect_activate(move |_| {
            if btn_cs.is_sensitive() {
                btn_cs.emit_clicked();
            }
        });
    }

    {
        let rt = runtime.clone();
        let entry_w = snap_entry;
        let state_ref = Rc::clone(&snaps_state);
        let rebuild_c = Rc::clone(&rebuild_snaps_fn);
        let status_w = snap_status_lbl.clone();
        let btn_cs = btn_create_snap;
        let coord_cs = coord.clone();

        btn_cs.connect_clicked(move |btn_clicked| {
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
            btn_clicked.set_sensitive(false);
            btn_clicked.set_label(tr(loc, "创建中…", "Creating…"));
            status_w.remove_css_class("error");

            let mgr = rt.snapshot_mgr.clone();
            let entry_done = entry_w.clone();
            let st_done = Rc::clone(&state_ref);
            let rb_done = Rc::clone(&rebuild_c);
            let msg_done = status_w.clone();
            let btn_done = btn_clicked.clone();
            let coord_done = coord_cs.clone();
            let ro_after = rt.read_only_mode;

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
                    btn_done.set_label(tr(loc, "创建配置快照", "Create Snapshot"));
                    btn_done.set_sensitive(!ro_after);
                    if let Ok(Ok((_, updated_list))) = join_res {
                        entry_done.set_text("");
                        *st_done.borrow_mut() = updated_list;
                        rb_done();
                        msg_done.remove_css_class("error");
                        let msg = tr(
                            loc,
                            "已创建新的配置恢复快照。",
                            "Created new configuration recovery snapshot.",
                        );
                        msg_done.set_text(msg);
                        coord_done.toast(msg);
                    } else {
                        msg_done.add_css_class("error");
                        let msg = tr(
                            loc,
                            "创建配置快照时发生读写错误。",
                            "Failed creating configuration snapshot.",
                        );
                        msg_done.set_text(msg);
                        coord_done.toast(msg);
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

    let btn_factory = make_pill_button(
        tr(loc, "恢复出厂默认设置", "Restore Factory Defaults"),
        false,
    );
    btn_factory.add_css_class("nyx-action-danger");
    if runtime.read_only_mode {
        btn_factory.set_sensitive(false);
        btn_factory.set_tooltip_text(Some(ro_tip));
    }

    {
        let rt = runtime.clone();
        let status_w = snap_status_lbl;
        let state_ref = Rc::clone(&snaps_state);
        let rebuild_c = Rc::clone(&rebuild_snaps_fn);
        let reload_ed = Rc::clone(&load_selected_entry);
        let cur_idx_ref = Rc::clone(&current_file_idx);
        let coord_c = coord.clone();

        btn_factory.connect_clicked(move |btn_clicked| {
            if rt.read_only_mode {
                return;
            }
            let btn_action = btn_clicked.clone();
            let rt_c = rt.clone();
            let st_done = status_w.clone();
            let list_done = Rc::clone(&state_ref);
            let rb_done = Rc::clone(&rebuild_c);
            let reload_done = Rc::clone(&reload_ed);
            let idx_done = Rc::clone(&cur_idx_ref);
            let coord_done = coord_c.clone();

            confirm_destructive(
                Some(btn_clicked),
                tr(loc, "恢复出厂默认设置", "Restore Factory Defaults"),
                tr(
                    loc,
                    "将自动备份当前配置并重置外观、平铺与电源参数，同时保留显示器与硬件防护文件。是否继续？",
                    "A pre-reset snapshot will be created before resetting managed theme, layout, and power files while preserving monitor and hardware guards. Continue?",
                ),
                tr(loc, "确认恢复出厂默认", "Confirm Factory Reset"),
                move || {
                    btn_action.set_sensitive(false);
                    btn_action.set_label(tr(loc, "重置中…", "Resetting…"));
                    st_done.remove_css_class("error");
                    let niri_dir = rt_c
                        .niri_root_config
                        .parent()
                        .unwrap_or_else(|| Path::new("."))
                        .to_path_buf();
                    let state_dir = state_root_dir();
                    let mgr = rt_c.snapshot_mgr.clone();
                    let niri_c = rt_c.niri.clone();
                    let rt_done = rt_c.clone();
                    let btn_done = btn_action.clone();
                    let st_cb = st_done.clone();
                    let coord_cb = coord_done.clone();

                    rt_c.spawn_on_main(
                        async move {
                            let res =
                                restore_factory_defaults_transactional(&niri_dir, &state_dir).await;
                            if res.is_ok()
                                && let Some(client) = niri_c
                            {
                                let _ = client
                                    .action(NiriAction::LoadConfigFile { path: None })
                                    .await;
                            }
                            let snaps = mgr.list_snapshots().unwrap_or_default();
                            let disk_state = load_user_desktop_state();
                            let app_file =
                                AppearanceConfigFile::load_from(&AppearanceConfigFile::default_path());
                            let lang_file =
                                LanguageConfigFile::load_from(&LanguageConfigFile::default_path());
                            (res, snaps, disk_state, app_file, lang_file)
                        },
                        move |(res, snaps, disk_state, app_file, lang_file)| {
                            btn_done.set_label(tr(
                                loc,
                                "恢复出厂默认设置",
                                "Restore Factory Defaults",
                            ));
                            btn_done.set_sensitive(!rt_done.read_only_mode);
                            match res {
                                Ok(outcome) => {
                                    *list_done.borrow_mut() = snaps;
                                    rb_done();
                                    reload_done(idx_done.get() as usize);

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
                                    if new_cfg.locale != prev_locale {
                                        coord_done.request_locale_switch(new_cfg.locale);
                                    }

                                    st_cb.remove_css_class("error");
                                    let msg = if loc.is_zh() {
                                        format!(
                                            "已事务级恢复 {} 份默认配置，并完好保留 {} 份显示器与硬件防护文件。",
                                            outcome.reset_files.len(),
                                            outcome.preserved_guards.len()
                                        )
                                    } else {
                                        format!(
                                            "Reset {} managed files to factory defaults while preserving {} hardware guard files.",
                                            outcome.reset_files.len(),
                                            outcome.preserved_guards.len()
                                        )
                                    };
                                    st_cb.set_text(&msg);
                                    coord_cb.toast(&msg);
                                }
                                Err(_) => {
                                    st_cb.add_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "恢复出厂默认失败，所有配置文件已自动原子回滚。",
                                        "Factory reset failed validation; all touched files were atomically rolled back.",
                                    );
                                    st_cb.set_text(msg);
                                    coord_cb.toast(msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    factory_row.append(&factory_desc);
    factory_row.append(&btn_factory);
    snap_body.append(&factory_row);

    page.append(&snap_card);
    scroller
}

fn confirm_discard_unsaved(
    anchor: &gtk4::Widget,
    loc: UiLocale,
    on_discard: impl FnOnce() + 'static,
    on_cancel: impl FnOnce() + 'static,
) {
    let dialog = libadwaita::AlertDialog::builder()
        .heading(tr(loc, "放弃未保存的修改？", "Discard Unsaved Changes?"))
        .body(tr(
            loc,
            "当前配置文件有尚未保存的编辑内容，切换文件或分类将丢失这些修改。",
            "The current configuration file has unsaved edits. Switching will discard your changes.",
        ))
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("discard", tr(loc, "放弃修改", "Discard"));
    dialog.set_response_appearance("discard", libadwaita::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let discard_cb = RefCell::new(Some(on_discard));
    let cancel_cb = RefCell::new(Some(on_cancel));
    let parent = anchor.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
    dialog.choose(parent.as_ref(), gio::Cancellable::NONE, move |resp| {
        if resp == "discard" {
            if let Some(cb) = discard_cb.borrow_mut().take() {
                cb();
            }
        } else if let Some(cb) = cancel_cb.borrow_mut().take() {
            cb();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_category_audit_badges_sanitization_and_snapshots_obey_single_locale() {
        for cat in [
            ConfigCategory::NiriModules,
            ConfigCategory::DesktopApps,
            ConfigCategory::ReadOnlySystemEtc,
        ] {
            assert!(!category_label(cat, UiLocale::ZhCn).is_empty());
            assert!(!category_label(cat, UiLocale::EnUs).is_empty());
        }

        let (ok_zh, kind_ok) = severity_badge_copy(AuditSeverity::Ok, UiLocale::ZhCn);
        assert_eq!(ok_zh, "正常");
        assert!(matches!(kind_ok, BadgeKind::Ok));
        let (err_en, kind_err) = severity_badge_copy(AuditSeverity::Error, UiLocale::EnUs);
        assert_eq!(err_en, "Error");
        assert!(matches!(kind_err, BadgeKind::Err));

        // Pure English diagnostic text in ZhCn falls back cleanly to pure-Chinese fallback.
        let sanitized = sanitize_audit_text(
            "Pipeline check failed with timeout",
            "检测到系统链路异常，请展开查看详情",
            "Pipeline check failed with timeout",
            UiLocale::ZhCn,
        );
        assert_eq!(sanitized, "检测到系统链路异常，请展开查看详情");

        let meta = ConfigSnapshotMeta {
            id: "manual-123".into(),
            label: "pre-edit".into(),
            created_at_ms: 1_700_000_000_000,
            file_count: 5,
            snapshot_dir: std::path::PathBuf::from("/tmp/snap"),
        };
        assert_eq!(localize_snapshot_title(&meta, 0, UiLocale::ZhCn), "配置恢复快照 #01");
        assert_eq!(localize_snapshot_title(&meta, 1, UiLocale::EnUs), "pre-edit");
    }
}
