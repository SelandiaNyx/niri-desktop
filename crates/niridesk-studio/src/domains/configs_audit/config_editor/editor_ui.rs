//! Card `"configs-editor"` layout builder, `EditorUi` handle bundle, keyboard shortcuts,
//! and orchestrator (`build_config_editor_card`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigCatalogEntry, ConfigCategory};

use super::super::{ConfigsAuditHooks, set_flow_children_unfocusable};
use super::diff_validate::wire_diff_and_validate;
use super::file_loader::wire_file_loader;
use super::helpers::{category_label, confirm_discard_unsaved, format_backup_count_badge, format_count_badge};
use super::save_undo::wire_save_and_undo;
use crate::domains::{
    DomainCoordinator, build_section_card, make_pill_button, set_pointer,
};
use crate::runtime::StudioRuntime;

#[derive(Clone)]
pub(super) struct EditorUi {
    pub(super) card: gtk4::Box,
    pub(super) active_cat: Rc<Cell<ConfigCategory>>,
    pub(super) cat_btns_rc: Rc<Vec<(ConfigCategory, gtk4::Button)>>,
    pub(super) config_search: gtk4::SearchEntry,
    pub(super) file_str_list: gtk4::StringList,
    pub(super) file_dd: gtk4::DropDown,
    pub(super) file_desc_lbl: gtk4::Label,
    pub(super) file_path_lbl: gtk4::Label,
    pub(super) match_count_badge: gtk4::Label,
    pub(super) backup_count_badge: gtk4::Label,
    pub(super) ro_badge: gtk4::Label,
    pub(super) editor_buffer: gtk4::TextBuffer,
    pub(super) editor_view: gtk4::TextView,
    pub(super) diff_buffer: gtk4::TextBuffer,
    pub(super) diff_scroll: gtk4::ScrolledWindow,
    pub(super) editor_status_lbl: gtk4::Label,
    pub(super) btn_copy_path: gtk4::Button,
    pub(super) btn_diff: gtk4::Button,
    pub(super) btn_validate: gtk4::Button,
    pub(super) btn_save: gtk4::Button,
    pub(super) btn_undo: gtk4::Button,
    pub(super) visible_entries: Rc<RefCell<Vec<ConfigCatalogEntry>>>,
    pub(super) suppress_dd: Rc<Cell<bool>>,
    pub(super) loaded_text: Rc<RefCell<String>>,
    pub(super) suppress_dirty: Rc<Cell<bool>>,
    pub(super) current_file_idx: Rc<Cell<u32>>,
    pub(super) current_spec_id: Rc<RefCell<Option<String>>>,
    pub(super) file_gen: Rc<Cell<u64>>,
    pub(super) load_failed: Rc<Cell<bool>>,
    pub(super) mutation_busy: Rc<Cell<bool>>,
    pub(super) no_selection_msg: &'static str,
    pub(super) ro_tip: &'static str,
}

pub(in crate::domains::configs_audit) fn build_config_editor_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    shortcut_host: &gtk4::Box,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let no_selection_msg = tr(
        loc,
        "当前筛选条件下未选中有效配置文件，请先清空搜索或重新选择。",
        "No active configuration selected under the current filter; clear search or select a file first.",
    );

    let (ed_card, ed_hdr, ed_body) = build_section_card(
        tr(loc, "全系统配置文件编辑器", "Full-OS Configuration Editor"),
        Some(tr(
            loc,
            "保存前自动校验语法并创建本地备份，支持统一差异预览与一键撤销；系统底层文件按需请求管理员鉴权。",
            "Validates syntax and writes a local backup before saving, with diff preview and undo; /etc files elevate safely via Polkit.",
        )),
    );
    ed_card.set_vexpand(true);
    ed_body.set_vexpand(true);

    let ro_badge = gtk4::Label::new(Some(tr(loc, "可编辑配置", "Editable")));
    ro_badge.add_css_class("nd-badge");
    ro_badge.add_css_class("nd-badge-accent");
    ed_hdr.append(&ro_badge);

    // Cross-category real-time SearchEntry
    let search_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    search_row.set_hexpand(true);
    let config_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "跨分类搜索配置文件名称、路径或说明（如 pacman、nvim、greetd、/etc）…",
            "Search configs across all categories by name, path, or description...",
        ))
        .hexpand(true)
        .build();
    config_search.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索配置文件",
        "Search configuration files",
    ))]);
    let match_count_badge = gtk4::Label::new(Some(&format_count_badge(0, loc)));
    match_count_badge.add_css_class("nd-badge");
    match_count_badge.add_css_class("nd-tabular");
    search_row.append(&config_search);
    search_row.append(&match_count_badge);
    ed_body.append(&search_row);

    // Category selector pills (FlowBox wraps cleanly at 880px in `en_US`)
    let cat_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(8)
        .max_children_per_line(6)
        .hexpand(true)
        .build();
    let categories = [
        ConfigCategory::NiriModules,
        ConfigCategory::DesktopApps,
        ConfigCategory::ReadOnlySystemEtc,
    ];
    let active_cat = Rc::new(Cell::new(ConfigCategory::NiriModules));
    let mut cat_btns: Vec<(ConfigCategory, gtk4::Button)> = Vec::new();
    for (idx, &cat) in categories.iter().enumerate() {
        let b = make_pill_button(category_label(cat, loc), idx == 0);
        cat_flow.insert(&b, -1);
        cat_btns.push((cat, b));
    }
    set_flow_children_unfocusable(&cat_flow);
    ed_body.append(&cat_flow);

    // File selector DropDown + backup count badge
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

    let backup_count_badge = gtk4::Label::new(Some(&format_backup_count_badge(0, loc)));
    backup_count_badge.add_css_class("nd-badge");
    backup_count_badge.add_css_class("nd-tabular");

    file_row.append(&file_dd);
    file_row.append(&backup_count_badge);
    ed_body.append(&file_row);

    let file_desc_lbl = gtk4::Label::new(None);
    file_desc_lbl.add_css_class("nd-caption");
    file_desc_lbl.set_halign(gtk4::Align::Start);
    file_desc_lbl.set_wrap(true);
    file_desc_lbl.set_xalign(0.0);
    ed_body.append(&file_desc_lbl);

    let file_path_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    file_path_row.set_hexpand(true);
    let file_path_lbl = gtk4::Label::new(None);
    file_path_lbl.add_css_class("nd-caption");
    file_path_lbl.add_css_class("nd-tabular");
    file_path_lbl.add_css_class("nd-user-content");
    file_path_lbl.set_halign(gtk4::Align::Start);
    file_path_lbl.set_hexpand(true);
    file_path_lbl.set_single_line_mode(true);
    file_path_lbl.set_ellipsize(pango::EllipsizeMode::Middle);

    let copy_path_tip = tr(loc, "复制配置文件完整路径", "Copy configuration file path");
    let btn_copy_path = gtk4::Button::from_icon_name("edit-copy-symbolic");
    btn_copy_path.add_css_class("nd-icon-btn");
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
    editor_view.add_css_class("nd-code-editor");
    editor_view.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "配置文件内容编辑器",
        "Configuration file editor",
    ))]);

    let editor_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(380)
        .hexpand(true)
        .vexpand(true)
        .child(&editor_view)
        .build();
    editor_scroll.add_css_class("nd-code-scroll");
    ed_body.append(&editor_scroll);

    // Wrapping action toolbar so `en_US` never overflows at 880px.
    let action_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(8)
        .max_children_per_line(6)
        .hexpand(true)
        .build();
    let btn_diff = make_pill_button(tr(loc, "预览差异", "Preview Diff"), false);
    let btn_validate = make_pill_button(tr(loc, "语法校验", "Validate Syntax"), false);
    let btn_save = make_pill_button(tr(loc, "原子备份保存", "Save with Backup"), true);
    let btn_undo = make_pill_button(tr(loc, "一键撤销修改", "Undo Last Change"), false);

    for b in [&btn_diff, &btn_validate, &btn_save, &btn_undo] {
        action_flow.insert(b, -1);
    }
    set_flow_children_unfocusable(&action_flow);
    ed_body.append(&action_flow);

    let shortcut_hint = gtk4::Label::new(Some(tr(
        loc,
        "Ctrl+S 保存 · Ctrl+R / F5 刷新 · Esc 退出焦点",
        "Ctrl+S Save · Ctrl+R / F5 Reload · Esc Unfocus",
    )));
    shortcut_hint.add_css_class("nd-caption");
    shortcut_hint.add_css_class("dim");
    shortcut_hint.set_halign(gtk4::Align::Start);
    shortcut_hint.set_wrap(true);
    shortcut_hint.set_xalign(0.0);
    ed_body.append(&shortcut_hint);

    let editor_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "选择上方配置文件即可检视或编辑内容。",
        "Select a configuration file above to inspect or edit.",
    )));
    editor_status_lbl.add_css_class("nd-caption");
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
    diff_view.add_css_class("nd-code-editor");
    diff_view.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "差异对比与语法校验输出",
        "Diff preview and syntax validation output",
    ))]);

    let diff_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(130)
        .max_content_height(200)
        .hexpand(true)
        .visible(false)
        .child(&diff_view)
        .build();
    diff_scroll.add_css_class("nd-code-scroll");
    ed_body.append(&diff_scroll);

    let visible_entries: Rc<RefCell<Vec<ConfigCatalogEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let suppress_dd = Rc::new(Cell::new(false));
    let loaded_text: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let suppress_dirty = Rc::new(Cell::new(false));
    let current_file_idx = Rc::new(Cell::new(0_u32));
    let current_spec_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let file_gen = Rc::new(Cell::new(0_u64));
    let load_failed = Rc::new(Cell::new(false));
    let mutation_busy = Rc::new(Cell::new(false));
    let cat_btns_rc = Rc::new(cat_btns);


    let ui = EditorUi {
        card: ed_card, active_cat, cat_btns_rc, config_search, file_str_list, file_dd, file_desc_lbl,
        file_path_lbl, match_count_badge, backup_count_badge, ro_badge, editor_buffer,
        editor_view, diff_buffer, diff_scroll, editor_status_lbl, btn_copy_path, btn_diff,
        btn_validate, btn_save, btn_undo, visible_entries, suppress_dd, loaded_text,
        suppress_dirty, current_file_idx, current_spec_id, file_gen, load_failed, mutation_busy,
        no_selection_msg, ro_tip,
    };
    let loader = wire_file_loader(&ui, runtime, coord, hooks, loc);
    wire_diff_and_validate(&ui, runtime, coord, loc);
    wire_save_and_undo(&ui, &loader, runtime, coord, hooks, loc);
    let ed_card = ui.card.clone();
    let btn_save = ui.btn_save.clone();
    let df_sc_key = ui.diff_scroll.clone();
    let dd_sc = ui.file_dd.clone();
    let status_sc_key = ui.editor_status_lbl.clone();
    let editor_view = ui.editor_view.clone();
    let load_selected_entry = loader.load_selected_entry;
    let load_failed = ui.load_failed.clone();
    let mutation_busy = ui.mutation_busy.clone();
    let no_selection_msg = ui.no_selection_msg;
    // Config Editor keyboard shortcuts (`Ctrl+S`, `Ctrl+R`, `F5`, `Esc`)
    {
        let save_sc = gtk4::ShortcutController::new();
        save_sc.set_scope(gtk4::ShortcutScope::Local);
        save_sc.set_propagation_phase(gtk4::PropagationPhase::Capture);

        // Weak refs prevent `shortcut_host`'s controller from retaining torn-down editor widgets.
        let btn_save_sc = btn_save.downgrade();
        let coord_save = coord.clone();
        let failed_sc = Rc::clone(&load_failed);
        let busy_sc = Rc::clone(&mutation_busy);
        save_sc.add_shortcut(gtk4::Shortcut::new(
            gtk4::ShortcutTrigger::parse_string("<Control>s"),
            Some(gtk4::CallbackAction::new(move |_, _| {
                let Some(btn_save_live) = btn_save_sc.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                if busy_sc.get() {
                    coord_save.toast(tr(
                        loc,
                        "正在保存或撤销，请稍候。",
                        "Save or undo already in progress.",
                    ));
                } else if failed_sc.get() {
                    coord_save.toast(tr(
                        loc,
                        "当前配置文件读取失败，已锁定保存。",
                        "Active config failed to load; saving is locked.",
                    ));
                } else if btn_save_live.is_sensitive() {
                    btn_save_live.emit_clicked();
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
            let dd_r = dd_sc.downgrade();
            let load_r = Rc::clone(&load_selected_entry);
            let dirty_r = Rc::clone(&coord.editor_dirty);
            let busy_r = Rc::clone(&mutation_busy);
            let status_r = status_sc_key.downgrade();
            let coord_r = coord.clone();
            save_sc.add_shortcut(gtk4::Shortcut::new(
                gtk4::ShortcutTrigger::parse_string(trigger_str),
                Some(gtk4::CallbackAction::new(move |w, _| {
                    let Some(dd_live) = dd_r.upgrade() else {
                        return glib::Propagation::Proceed;
                    };
                    if busy_r.get() {
                        coord_r.toast(tr(
                            loc,
                            "正在保存或撤销，暂不可刷新。",
                            "Save or undo in progress; cannot reload right now.",
                        ));
                        return glib::Propagation::Stop;
                    }
                    let sel = dd_live.selected();
                    if sel == gtk4::INVALID_LIST_POSITION {
                        coord_r.toast(no_selection_msg);
                        return glib::Propagation::Stop;
                    }
                    let cur_idx = sel as usize;
                    let load_ok = Rc::clone(&load_r);
                    let st_ok = status_r.clone();
                    let cd_ok = coord_r.clone();
                    let do_reload = move || {
                        load_ok(cur_idx);
                        let msg = tr(
                            loc,
                            "已发起从磁盘重新加载当前配置文件。",
                            "Reloading active configuration from disk.",
                        );
                        if let Some(st_live) = st_ok.upgrade() {
                            st_live.set_text(msg);
                        }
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

        let df_esc = df_sc_key.downgrade();
        let ed_esc = editor_view.downgrade();
        let dd_esc = dd_sc.downgrade();
        save_sc.add_shortcut(gtk4::Shortcut::new(
            gtk4::ShortcutTrigger::parse_string("Escape"),
            Some(gtk4::CallbackAction::new(move |_, _| {
                if let Some(df_live) = df_esc.upgrade()
                    && df_live.is_visible()
                {
                    df_live.set_visible(false);
                    return glib::Propagation::Stop;
                }
                if let Some(ed_live) = ed_esc.upgrade()
                    && ed_live.has_focus()
                    && let Some(dd_live) = dd_esc.upgrade()
                {
                    let _ = dd_live.grab_focus();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            })),
        ));

        shortcut_host.add_controller(save_sc);
    }

    ed_card
}

