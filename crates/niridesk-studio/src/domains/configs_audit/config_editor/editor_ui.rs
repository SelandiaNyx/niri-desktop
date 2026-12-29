//! Build the existing configs-editor card, retaining its search, categories,
//! code pane and shortcuts. Only weak handles escape the construction scope.
//! All I/O, including catalog discovery, belongs to the background workers.

use super::super::{ConfigsAuditHooks, set_flow_children_unfocusable};
use super::helpers::{category_label, format_backup_count_badge, format_count_badge};
use super::session::Editor;
use crate::domains::{DomainCoordinator, build_section_card, make_pill_button, set_pointer};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::ConfigCategory;
use std::rc::Rc;

pub(super) const EDITOR_HEIGHT: i32 = 336;
pub(super) const SPLIT_HEIGHT: i32 = 156;

pub(super) struct EditorUi {
    pub card: glib::WeakRef<gtk4::Box>,
    pub categories: Vec<(ConfigCategory, glib::WeakRef<gtk4::Button>)>,
    pub search: glib::WeakRef<gtk4::SearchEntry>,
    pub file_model: glib::WeakRef<gtk4::StringList>,
    pub file: glib::WeakRef<gtk4::DropDown>,
    pub description: glib::WeakRef<gtk4::Label>,
    pub open_notice: glib::WeakRef<gtk4::Label>,
    pub path: glib::WeakRef<gtk4::Label>,
    pub count: glib::WeakRef<gtk4::Label>,
    pub backup_count: glib::WeakRef<gtk4::Label>,
    pub access: glib::WeakRef<gtk4::Label>,
    pub view: glib::WeakRef<gtk4::TextView>,
    pub editor_scroll: glib::WeakRef<gtk4::ScrolledWindow>,
    pub output_header: glib::WeakRef<gtk4::Box>,
    pub output_title: glib::WeakRef<gtk4::Label>,
    pub close_output: glib::WeakRef<gtk4::Button>,
    pub output: glib::WeakRef<gtk4::TextBuffer>,
    pub output_scroll: glib::WeakRef<gtk4::ScrolledWindow>,
    pub status: glib::WeakRef<gtk4::Label>,
    pub copy_path: glib::WeakRef<gtk4::Button>,
    pub diff: glib::WeakRef<gtk4::Button>,
    pub validate: glib::WeakRef<gtk4::Button>,
    pub save: glib::WeakRef<gtk4::Button>,
    pub undo: glib::WeakRef<gtk4::Button>,
    pub reload: glib::WeakRef<gtk4::Button>,
    pub history: glib::WeakRef<gtk4::Box>,
    pub backups: glib::WeakRef<gtk4::DropDown>,
    pub preview: glib::WeakRef<gtk4::Button>,
}
/// Construct real widgets without starting workers, applications or services.
/// This keeps layout and control-state tests independent of the host desktop.
pub(super) fn build_widgets(loc: UiLocale) -> (gtk4::Box, EditorUi) {
    let (ed_card, ed_hdr, ed_body) = build_section_card(
        tr(loc, "全系统配置文件编辑器", "Full-OS Configuration Editor"),
        Some(tr(
            loc,
            "保存和撤销前可核对目标文件与差异。历史备份仅供预览，系统文件按需请求管理员授权。",
            "Review the target and changes before saving or undoing. Archived backups are read-only. System files may require authorization.",
        )),
    );
    ed_card.set_vexpand(true);
    ed_body.set_vexpand(true);

    let ro_badge = gtk4::Label::new(Some(tr(loc, "读取中…", "Loading…")));
    ro_badge.add_css_class("nd-badge");
    ro_badge.add_css_class("nd-badge-accent");
    ed_hdr.append(&ro_badge);

    // Cross-category real-time SearchEntry
    let search_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    search_row.set_hexpand(true);
    let config_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "跨分类搜索配置文件名称、路径或说明…",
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

    // A load failure must be visible at the selector even when the action
    // row below the editor has scrolled out of the viewport.
    let open_notice = gtk4::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .visible(false)
        .build();
    open_notice.add_css_class("nd-caption");
    ed_body.append(&open_notice);

    let file_desc_lbl = gtk4::Label::new(None);
    file_desc_lbl.add_css_class("nd-caption");
    file_desc_lbl.set_halign(gtk4::Align::Start);
    file_desc_lbl.set_wrap(true);
    file_desc_lbl.set_wrap_mode(pango::WrapMode::WordChar);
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
    file_path_row.append(&file_path_lbl);
    file_path_row.append(&btn_copy_path);
    ed_body.append(&file_path_row);

    // Monospace Config TextView
    let editor_buffer = gtk4::TextBuffer::new(None);
    editor_buffer.set_enable_undo(true);
    let editor_view = gtk4::TextView::with_buffer(&editor_buffer);
    editor_view.set_monospace(true);
    editor_view.set_top_margin(8);
    editor_view.set_bottom_margin(8);
    editor_view.set_left_margin(10);
    editor_view.set_right_margin(10);
    editor_view.add_css_class("nd-code-editor");
    editor_view.add_css_class("nd-user-content");
    editor_view.set_editable(false);
    editor_view.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "配置文件内容编辑器",
        "Configuration file editor",
    ))]);

    let editor_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(EDITOR_HEIGHT)
        .hexpand(true)
        .vexpand(true)
        .child(&editor_view)
        .build();
    editor_scroll.add_css_class("nd-code-scroll");
    // Share one area with the read-only output. Appending it below the
    // action bar hid most previews on a compact window and required users
    // to scroll the page just to see whether the operation had succeeded.
    let panes = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    panes.append(&editor_scroll);
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let title = gtk4::Label::builder().xalign(0.0).hexpand(true).build();
    title.add_css_class("nd-caption");
    let close = gtk4::Button::from_icon_name("window-close-symbolic");
    let tip = tr(loc, "关闭预览", "Close preview");
    close.add_css_class("nd-icon-btn");
    close.set_tooltip_text(Some(tip));
    close.update_property(&[gtk4::accessible::Property::Label(tip)]);
    set_pointer(&close);
    header.append(&title);
    header.append(&close);
    header.set_visible(false);
    panes.append(&header);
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
        "差异对比与历史备份预览",
        "Changes and archived backup preview",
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
    panes.append(&diff_scroll);
    diff_view.add_css_class("nd-user-content");
    diff_buffer.set_enable_undo(false);

    ed_body.append(&panes);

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
    let btn_save = make_pill_button(tr(loc, "审阅并保存", "Review & Save"), true);
    let btn_undo = make_pill_button(tr(loc, "撤销上次修改", "Undo Last Change"), false);
    let btn_reload = make_pill_button(tr(loc, "重新载入", "Reload"), false);
    for b in [&btn_diff, &btn_validate, &btn_save, &btn_undo, &btn_reload] {
        action_flow.insert(b, -1);
    }
    set_flow_children_unfocusable(&action_flow);
    ed_body.append(&action_flow);

    // Archive metadata is deliberately separate from the one-step inverse.
    // Selecting a historical copy can only populate the read-only output.
    let history = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    history.set_visible(false);
    let backups = gtk4::DropDown::from_strings(&[]);
    backups.set_hexpand(true);
    backups.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "历史备份",
        "Archived backups",
    ))]);
    set_pointer(&backups);
    let preview = make_pill_button(tr(loc, "只读预览", "View Backup"), false);
    history.append(&backups);
    history.append(&preview);
    ed_body.append(&history);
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
    editor_status_lbl.set_wrap_mode(pango::WrapMode::WordChar);
    editor_status_lbl.set_xalign(0.0);
    ed_body.append(&editor_status_lbl);

    let ui = EditorUi {
        card: ed_card.downgrade(),
        categories: cat_btns
            .into_iter()
            .map(|(cat, b)| (cat, b.downgrade()))
            .collect(),
        search: config_search.downgrade(),
        file_model: file_str_list.downgrade(),
        file: file_dd.downgrade(),
        description: file_desc_lbl.downgrade(),
        open_notice: open_notice.downgrade(),
        path: file_path_lbl.downgrade(),
        count: match_count_badge.downgrade(),
        backup_count: backup_count_badge.downgrade(),
        access: ro_badge.downgrade(),
        view: editor_view.downgrade(),
        editor_scroll: editor_scroll.downgrade(),
        output_header: header.downgrade(),
        output_title: title.downgrade(),
        close_output: close.downgrade(),
        output: diff_buffer.downgrade(),
        output_scroll: diff_scroll.downgrade(),
        status: editor_status_lbl.downgrade(),
        copy_path: btn_copy_path.downgrade(),
        diff: btn_diff.downgrade(),
        validate: btn_validate.downgrade(),
        save: btn_save.downgrade(),
        undo: btn_undo.downgrade(),
        reload: btn_reload.downgrade(),
        history: history.downgrade(),
        backups: backups.downgrade(),
        preview: preview.downgrade(),
    };
    (ed_card, ui)
}

pub(in crate::domains::configs_audit) fn build_config_editor_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    shortcut_host: &gtk4::Box,
    loc: UiLocale,
) -> gtk4::Box {
    let (ed_card, ui) = build_widgets(loc);
    let bridge = Rc::new(hooks.clone());
    let editor = Editor::new(ui, runtime, coord, &bridge, loc);
    editor.wire_navigation(&bridge);
    editor.wire_actions();
    let controller = shortcuts(&editor);
    let host = shortcut_host.downgrade();
    let keyboard = controller.downgrade();
    shortcut_host.add_controller(controller);
    editor.refresh_catalog();
    // This signal is the sole owner of the session. The session has no
    // strong GTK handles or callbacks back to the editor.
    ed_card.connect_destroy(move |_| {
        editor.close();
        bridge.reload_active_editor.borrow_mut().take();
        bridge.refresh_editor_catalog.borrow_mut().take();
        if let (Some(host), Some(controller)) = (host.upgrade(), keyboard.upgrade()) {
            host.remove_controller(&controller);
        }
    });
    ed_card
}

fn shortcuts(editor: &Rc<Editor>) -> gtk4::ShortcutController {
    let keys = gtk4::ShortcutController::new();
    keys.set_scope(gtk4::ShortcutScope::Local);
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    for (trigger, button) in [
        ("<Control>s", &editor.ui.save),
        ("<Control>r", &editor.ui.reload),
        ("F5", &editor.ui.reload),
    ] {
        let weak = button.clone();
        keys.add_shortcut(gtk4::Shortcut::new(
            gtk4::ShortcutTrigger::parse_string(trigger),
            Some(gtk4::CallbackAction::new(move |_, _| {
                let Some(button) = weak.upgrade().filter(|b| b.is_mapped()) else {
                    return glib::Propagation::Proceed;
                };
                if button.is_sensitive() {
                    button.emit_clicked();
                }
                glib::Propagation::Stop
            })),
        ));
    }
    let weak = Rc::downgrade(editor);
    keys.add_shortcut(gtk4::Shortcut::new(
        gtk4::ShortcutTrigger::parse_string("Escape"),
        Some(gtk4::CallbackAction::new(move |_, _| {
            if let Some(editor) = weak.upgrade() {
                if editor
                    .ui
                    .output_scroll
                    .upgrade()
                    .is_some_and(|s| s.is_mapped())
                {
                    editor.close_output();
                    return glib::Propagation::Stop;
                }
                if editor.ui.view.upgrade().is_some_and(|v| v.has_focus())
                    && let Some(file) = editor.ui.file.upgrade()
                {
                    let _ = file.grab_focus();
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        })),
    ));
    keys
}
