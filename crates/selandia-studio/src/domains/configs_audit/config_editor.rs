//! Domain 10 Sub-Tab 2 (`"editor"`) — Full-OS 3-Category Configuration Editor (`"configs-editor"`).
//!
//! - **What this file owns**:
//!   - Categorized selector across `NiriModules`, `DesktopApps`, and `ReadOnlySystemEtc`
//!     (`ConfigFilesManager`), cross-category fuzzy search, file copy-path helper, monospace
//!     `TextView` editor, collapsible unified diff & syntax validator output pane, atomic
//!     backup save (with Polkit confirmation for `/etc`), one-click undo, and `Ctrl+S` /
//!     `Ctrl+R` / `F5` / `Esc` shortcuts.
//!   - Synchronizes `coord.editor_dirty`, triggers `hooks.trigger_sync_tunables` when editing
//!     `etc.pacman` / `etc.thp_madvise` / `etc.sysctl_studio`, and registers
//!     `hooks.reload_active_editor` + `hooks.refresh_editor_catalog`.
//! - **Explicitly does NOT touch**: Never renders kernel module UI (`kernel_modules.rs`),
//!   `.pacnew` scanner UI (`pacnew_audit.rs`), or snapshot/factory reset (`backup_reset.rs`), and
//!   never bypasses `ConfigFilesManager` syntax validation or read-only guards.
//! - **Fault-isolation & safety boundaries**: Uses `confirm_discard_unsaved` before abandoning
//!   unsaved edits on category/file switches or reloads, and keeps `/etc/fstab` strictly read-only.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use libadwaita::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    ConfigCatalogEntry, ConfigCategory, NiriAction, SystemOpsError, probe_kernel_tunables,
};

use super::ConfigsAuditHooks;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, confirm_destructive, score_search_match,
    set_badge_state, set_pill_active, set_pointer, make_pill_button,
};
use crate::runtime::StudioRuntime;

pub(super) fn category_label(cat: ConfigCategory, loc: UiLocale) -> &'static str {
    match (cat, loc) {
        (ConfigCategory::NiriModules, UiLocale::ZhCn) => "Niri 模块配置",
        (ConfigCategory::DesktopApps, UiLocale::ZhCn) => "桌面应用配置",
        (ConfigCategory::ReadOnlySystemEtc, UiLocale::ZhCn) => "系统底层配置 /etc",
        (ConfigCategory::NiriModules, UiLocale::EnUs) => "Niri Modules",
        (ConfigCategory::DesktopApps, UiLocale::EnUs) => "Desktop Configs",
        (ConfigCategory::ReadOnlySystemEtc, UiLocale::EnUs) => "System /etc Configs",
    }
}

pub(super) fn format_count_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{count} 项")
    } else {
        format!("{count} Items")
    }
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

/// Build Card `"configs-editor"` for Sub-Tab 2 (`"editor"`).
pub(super) fn build_config_editor_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    shortcut_host: &gtk4::Box,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    let (ed_card, ed_hdr, ed_body) = build_section_card(
        tr(loc, "全系统配置文件编辑器", "Full-OS Configuration Editor"),
        Some(tr(
            loc,
            "保存前自动校验语法并创建本地备份，支持统一差异预览与一键撤销；系统底层文件按需请求管理员鉴权。",
            "Validates syntax and writes a local backup before saving, with diff preview and undo; /etc files elevate safely via Polkit.",
        )),
    );

    let ro_badge = gtk4::Label::new(Some(tr(loc, "可编辑配置", "Editable")));
    ro_badge.add_css_class("nyx-badge");
    ro_badge.add_css_class("nyx-badge-accent");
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
    match_count_badge.add_css_class("nyx-badge");
    match_count_badge.add_css_class("nyx-tabular");
    search_row.append(&config_search);
    search_row.append(&match_count_badge);
    ed_body.append(&search_row);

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
        .min_content_height(240)
        .max_content_height(340)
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
        .max_content_height(200)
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
    let current_spec_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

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
        let cur_spec_ref = Rc::clone(&current_spec_id);
        let global_ro = runtime.read_only_mode;

        Rc::new(move |idx: usize| {
            let entry_opt = entries_ref.borrow().get(idx).cloned();
            let Some(entry) = entry_opt else {
                cur_idx_ref.set(0);
                *cur_spec_ref.borrow_mut() = None;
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
                    "当前分类或搜索条件下暂无匹配的配置文件。",
                    "No matching configuration files found.",
                ));
                return;
            };
            cur_idx_ref.set(idx as u32);
            *cur_spec_ref.borrow_mut() = Some(entry.id.clone());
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
                    "当前为关键系统只读保护文件，禁止直接改写以防系统无法启动。",
                    "Protected critical system configuration; read-only view only.",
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
            } else if entry.requires_polkit {
                set_badge_state(&ro_w, BadgeKind::Warn, tr(loc, "管理员鉴权", "Polkit Admin"));
                btn_save_w.set_sensitive(true);
                btn_val_w.set_sensitive(true);
                btn_save_w.set_tooltip_text(Some(tr(
                    loc,
                    "校验语法并请求管理员鉴权保存到 /etc（Ctrl+S）",
                    "Validate syntax, backup locally, and save to /etc via Polkit (Ctrl+S)",
                )));
                let backups = mgr.list_backups(&entry.id);
                btn_undo_w.set_sensitive(!backups.is_empty());
                btn_undo_w.set_tooltip_text(Some(tr(
                    loc,
                    "请求管理员鉴权并恢复最近一次备份",
                    "Restore most recent backup via Polkit",
                )));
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
                status_w.set_text(if entry.exists {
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
                status_w.set_text(if entry.exists {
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
        })
    };

    {
        let reload_fn = Rc::clone(&load_selected_entry);
        let idx_ref = Rc::clone(&current_file_idx);
        *hooks.reload_active_editor.borrow_mut() = Some(Rc::new(move || {
            reload_fn(idx_ref.get() as usize);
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
        *hooks.refresh_editor_catalog.borrow_mut() = Some(Rc::new(move || {
            pop_hook(cat_hook.get(), &search_hook.text());
            if !dirty_hook.get() {
                reload_hook(idx_hook.get() as usize);
            }
        }));
    }

    populate_entries_fn(ConfigCategory::NiriModules, "");

    {
        let pop_s = Rc::clone(&populate_entries_fn);
        let active_c = Rc::clone(&active_cat);
        config_search.connect_search_changed(move |se| {
            pop_s(active_c.get(), &se.text());
        });
    }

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
        let pop_c = Rc::clone(&populate_entries_fn);
        let search_c = config_search.clone();
        let dirty_flag = Rc::clone(&coord.editor_dirty);
        btn.connect_clicked(move |b| {
            let had_search = !search_c.text().trim().is_empty();
            if active_c.get() == target_cat && !had_search {
                return;
            }
            let apply_cat = {
                let active_c2 = Rc::clone(&active_c);
                let all_b2 = Rc::clone(&all_b);
                let pop_c2 = Rc::clone(&pop_c);
                let search_c2 = search_c.clone();
                move || {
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

            coord_v.spawn_scoped(
                &rt,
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
        let hooks_s = hooks.clone();

        let rt_exec = rt.clone();
        let execute_save: Rc<dyn Fn(ConfigCatalogEntry)> =
            Rc::new(move |entry: ConfigCatalogEntry| {
                let proposed = ed_buf
                    .text(&ed_buf.start_iter(), &ed_buf.end_iter(), false)
                    .to_string();
                let spec_id = entry.id.clone();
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
                let live_reloaded = is_niri || is_fcitx || is_shell_state;

                btn_save_self.set_sensitive(false);
                btn_save_self.set_label(tr(loc, "保存中…", "Saving…"));
                btn_val_w.set_sensitive(false);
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
                let hooks_done = hooks_s.clone();
                let is_polkit = entry.requires_polkit;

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
                        if res.is_ok() {
                            if is_niri
                                && let Some(client) = niri_client
                            {
                                let _ = client.action(NiriAction::LoadConfigFile { path: None }).await;
                            } else if is_fcitx {
                                let _ = std::process::Command::new("fcitx5-remote")
                                    .arg("-r")
                                    .stdin(std::process::Stdio::null())
                                    .stdout(std::process::Stdio::null())
                                    .stderr(std::process::Stdio::null())
                                    .spawn();
                            } else if is_shell_state {
                                let _ = tokio::time::timeout(
                                    std::time::Duration::from_millis(500),
                                    selandia_ipc::IpcClient::send_oneshot(
                                        &sock_bg,
                                        selandia_ipc::DaemonRequest::reload_theme_simple(
                                            None, None,
                                        ),
                                    ),
                                )
                                .await;
                            }
                        }
                        let tunables_snap = if res.is_ok() && needs_tunable_sync {
                            tokio::task::spawn_blocking(probe_kernel_tunables).await.ok()
                        } else {
                            None
                        };
                        (res, tunables_snap)
                    },
                    move |(res, tunables_snap)| {
                        save_done.set_label(tr(loc, "原子备份保存", "Save with Backup"));
                        save_done.set_sensitive(true);
                        val_done.set_sensitive(true);
                        if let Some(ref snap) = tunables_snap {
                            hooks_done.trigger_sync_tunables(snap);
                        }
                        match res {
                            Ok(_) => {
                                *loaded_done.borrow_mut() = saved_text;
                                dirty_done.set(false);
                                df_done.set_visible(false);
                                status_done.remove_css_class("error");
                                hooks_done.trigger_refresh_backup_archive();
                                let count = mgr_after.list_backups(&spec_after).len();
                                undo_done.set_sensitive(count > 0);
                                let bak_txt = if loc.is_zh() {
                                    format!("{count} 份备份")
                                } else {
                                    format!("{count} Backups")
                                };
                                set_badge_state(&bak_done, BadgeKind::Ok, &bak_txt);
                                let msg = if is_polkit {
                                    tr(
                                        loc,
                                        "已保存本地备份并通过管理员鉴权写入系统配置。",
                                        "Saved local backup and committed system configuration via Polkit.",
                                    )
                                } else if live_reloaded {
                                    tr(
                                        loc,
                                        "已创建备份并原子保存配置，实时重载已生效。",
                                        "Saved configuration with atomic backup and reloaded active session.",
                                    )
                                } else {
                                    tr(
                                        loc,
                                        "已创建备份并原子保存配置（对应应用重新打开或手动重载后生效）。",
                                        "Saved configuration with atomic backup (takes effect on next app reload).",
                                    )
                                };
                                status_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                            Err((err_kind, err_detail)) => {
                                if !err_detail.trim().is_empty() && err_kind != 1 {
                                    df_buf_done.set_text(&err_detail);
                                    df_done.set_visible(true);
                                }
                                let count = mgr_after.list_backups(&spec_after).len();
                                undo_done.set_sensitive(count > 0);
                                let msg = match err_kind {
                                    1 => {
                                        status_done.remove_css_class("error");
                                        tr(
                                            loc,
                                            "已取消管理员鉴权，系统配置文件未改动。",
                                            "Polkit authorization cancelled; system file untouched.",
                                        )
                                    }
                                    2 => {
                                        status_done.add_css_class("error");
                                        tr(
                                            loc,
                                            "写入配置文件失败，原文件未改动（详见下方输出）。",
                                            "Write failed; original file untouched (details below).",
                                        )
                                    }
                                    _ => {
                                        status_done.add_css_class("error");
                                        tr(
                                            loc,
                                            "保存已拦截：语法校验未通过，原文件未改动（详见下方输出）。",
                                            "Save blocked: validation failed; original file untouched (details below).",
                                        )
                                    }
                                };
                                status_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                        }
                    },
                );
            });

        btn_save.connect_clicked(move |btn_clicked| {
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
        let hooks_u = hooks.clone();

        let rt_exec = rt.clone();
        let execute_undo: Rc<dyn Fn(ConfigCatalogEntry)> =
            Rc::new(move |entry: ConfigCatalogEntry| {
                let spec_id = entry.id.clone();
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
                let live_reloaded = is_niri || is_fcitx || is_shell_state;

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
                let hooks_done = hooks_u.clone();

                coord_u.spawn_scoped(
                    &rt_exec,
                    async move {
                        let res = mgr_bg.undo_last_change(&spec_id).await.map_err(|e| {
                            matches!(e, SystemOpsError::PermissionDenied(_))
                        });
                        if res.is_ok() {
                            if is_niri
                                && let Some(client) = niri_client
                            {
                                let _ = client.action(NiriAction::LoadConfigFile { path: None }).await;
                            } else if is_fcitx {
                                let _ = std::process::Command::new("fcitx5-remote")
                                    .arg("-r")
                                    .stdin(std::process::Stdio::null())
                                    .stdout(std::process::Stdio::null())
                                    .stderr(std::process::Stdio::null())
                                    .spawn();
                            } else if is_shell_state {
                                let _ = tokio::time::timeout(
                                    std::time::Duration::from_millis(500),
                                    selandia_ipc::IpcClient::send_oneshot(
                                        &sock_bg,
                                        selandia_ipc::DaemonRequest::reload_theme_simple(
                                            None, None,
                                        ),
                                    ),
                                )
                                .await;
                            }
                        }
                        let restored_txt = mgr_bg.read_config_text(&spec_id).unwrap_or_default();
                        let tunables_snap = if res.is_ok() && needs_tunable_sync {
                            tokio::task::spawn_blocking(probe_kernel_tunables).await.ok()
                        } else {
                            None
                        };
                        (res, restored_txt, tunables_snap)
                    },
                    move |(res, restored_txt, tunables_snap)| {
                        undo_done.set_label(tr(loc, "一键撤销修改", "Undo Last Change"));
                        if let Some(ref snap) = tunables_snap {
                            hooks_done.trigger_sync_tunables(snap);
                        }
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
                                let msg = if live_reloaded {
                                    tr(
                                        loc,
                                        "已恢复最近一次备份并重新应用配置。",
                                        "Restored most recent backup and reloaded configuration.",
                                    )
                                } else {
                                    tr(
                                        loc,
                                        "已恢复最近一次备份（对应应用重新打开后生效）。",
                                        "Restored most recent backup (takes effect on next app reload).",
                                    )
                                };
                                status_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                            Err(cancelled) => {
                                let count = mgr_after.list_backups(&spec_after).len();
                                undo_done.set_sensitive(count > 0);
                                let msg = if cancelled {
                                    status_done.remove_css_class("error");
                                    tr(
                                        loc,
                                        "已取消管理员鉴权，未能恢复历史备份。",
                                        "Polkit authorization cancelled; backup was not restored.",
                                    )
                                } else {
                                    status_done.add_css_class("error");
                                    tr(
                                        loc,
                                        "当前文件没有可撤销的历史备份记录。",
                                        "No previous backup found to undo for this file.",
                                    )
                                };
                                status_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                        }
                    },
                );
            });

        btn_undo.connect_clicked(move |btn_clicked| {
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

    // Config Editor keyboard shortcuts (`Ctrl+S`, `Ctrl+R`, `F5`, `Esc`)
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

        shortcut_host.add_controller(save_sc);
    }

    ed_card
}
