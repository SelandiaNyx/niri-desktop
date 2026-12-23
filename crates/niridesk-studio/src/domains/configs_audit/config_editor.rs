//! Domain 10 Sub-Tab 2 (`"editor"`) — Full-OS 3-Category Configuration Editor (`"configs-editor"`).
//!
//! - **What this file owns**:
//!   - Categorized selector across `NiriModules`, `DesktopApps`, and `ReadOnlySystemEtc`
//!     (`ConfigFilesManager`), cross-category fuzzy search, file copy-path helper, monospace
//!     `TextView` editor, collapsible unified diff & syntax validator output pane, async disk
//!     read/diff/backup listing, atomic backup save (with Polkit confirmation for `/etc`),
//!     one-click undo, zombie-free live reloads (`fcitx5-remote -r` via `.output()`), and
//!     `Ctrl+S` / `Ctrl+R` / `F5` / `Esc` shortcuts.
//!   - Synchronizes `coord.editor_dirty`, triggers `hooks.trigger_sync_tunables` when editing
//!     `etc.pacman` / `etc.thp_madvise` / `etc.sysctl_studio`, and registers
//!     `hooks.reload_active_editor` + `hooks.refresh_editor_catalog`.
//! - **Explicitly does NOT touch**: Never renders kernel module UI (`kernel_modules.rs`),
//!   `.pacnew` scanner UI (`pacnew_audit.rs`), or snapshot/factory reset (`backup_reset.rs`), and
//!   never bypasses `ConfigFilesManager` syntax validation or read-only guards.
//! - **Fault-isolation & safety boundaries**:
//!   - Never masks `read_config_text` errors as empty content: read errors lock editing and
//!     disable Save/Diff/Validate/Undo until a readable file loads cleanly.
//!   - Tracks a monotonic `file_gen` generation counter, active `target_spec_id`, and
//!     `mutation_busy` lock across Save/Undo/Validate/Diff/Load so async completions can never
//!     overwrite a newly opened buffer or enable Save on read-only `/etc/fstab`.
//!   - Uses `confirm_discard_unsaved` before abandoning unsaved edits on switches or reloads.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ConfigCatalogEntry, ConfigCategory, NiriAction, SystemOpsError, probe_kernel_tunables,
};

use super::{ConfigsAuditHooks, set_flow_children_unfocusable};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, confirm_destructive, make_pill_button,
    score_search_match, set_badge_state, set_pill_active, set_pointer,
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

fn format_backup_count_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{count} 份备份")
    } else {
        format!("{count} Backups")
    }
}

/// Gate async editor callbacks so stale responses from an earlier file or reload generation can
/// never overwrite the active buffer or re-enable buttons on a different (e.g. read-only) file.
pub(super) fn should_apply_async_editor_result(
    current_gen: u64,
    target_gen: u64,
    current_spec_id: Option<&str>,
    target_spec_id: &str,
) -> bool {
    current_gen == target_gen && current_spec_id == Some(target_spec_id)
}

pub(super) fn can_edit_editor_buffer(
    entry_read_only: bool,
    global_read_only: bool,
    load_failed: bool,
    mutation_busy: bool,
) -> bool {
    !entry_read_only && !global_read_only && !load_failed && !mutation_busy
}

pub(super) fn can_save_editor_buffer(
    entry_read_only: bool,
    global_read_only: bool,
    load_failed: bool,
    mutation_busy: bool,
) -> bool {
    !entry_read_only && !global_read_only && !load_failed && !mutation_busy
}

pub(super) fn can_validate_editor_buffer(
    entry_read_only: bool,
    load_failed: bool,
    mutation_busy: bool,
) -> bool {
    !entry_read_only && !load_failed && !mutation_busy
}

pub(super) fn can_undo_editor_buffer(
    entry_read_only: bool,
    global_read_only: bool,
    load_failed: bool,
    mutation_busy: bool,
    backup_count: usize,
) -> bool {
    !entry_read_only && !global_read_only && !load_failed && !mutation_busy && backup_count > 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UndoErrorKind {
    CancelledOrDenied,
    NoBackup,
    Other,
}

pub(super) fn classify_undo_error(err: &SystemOpsError) -> UndoErrorKind {
    match err {
        SystemOpsError::PermissionDenied(_) => UndoErrorKind::CancelledOrDenied,
        SystemOpsError::Validation(msg) if msg.contains("no saved backup") => {
            UndoErrorKind::NoBackup
        }
        _ => UndoErrorKind::Other,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LiveReloadOutcome {
    NotApplicable,
    Succeeded,
    MissingTool(&'static str),
    Failed(String),
}

fn find_command_in_path(bin: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if let Ok(meta) = std::fs::metadata(&candidate)
            && meta.is_file()
            && meta.permissions().mode() & 0o111 != 0
        {
            return Some(candidate);
        }
    }
    None
}

async fn try_live_reload(
    is_niri: bool,
    is_fcitx: bool,
    is_shell_state: bool,
    niri_client: Option<niridesk_sys::NiriClient>,
    sock_bg: PathBuf,
) -> LiveReloadOutcome {
    if is_niri {
        let Some(client) = niri_client else {
            return LiveReloadOutcome::Failed("niri IPC client unavailable".into());
        };
        return match client
            .action(NiriAction::LoadConfigFile { path: None })
            .await
        {
            Ok(()) => LiveReloadOutcome::Succeeded,
            Err(err) => LiveReloadOutcome::Failed(err.to_string()),
        };
    }

    if is_fcitx {
        let join_res = tokio::task::spawn_blocking(|| {
            let Some(bin) = find_command_in_path("fcitx5-remote") else {
                return LiveReloadOutcome::MissingTool("fcitx5-remote");
            };
            // `.output()` always waits and reaps the child process (zero zombies).
            match std::process::Command::new(bin)
                .arg("-r")
                .stdin(Stdio::null())
                .output()
            {
                Ok(out) if out.status.success() => LiveReloadOutcome::Succeeded,
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    let detail = if stderr.is_empty() {
                        format!("fcitx5-remote exited with {}", out.status)
                    } else {
                        stderr
                    };
                    LiveReloadOutcome::Failed(detail)
                }
                Err(err) => LiveReloadOutcome::Failed(err.to_string()),
            }
        })
        .await;
        return match join_res {
            Ok(outcome) => outcome,
            Err(err) => LiveReloadOutcome::Failed(err.to_string()),
        };
    }

    if is_shell_state {
        let ipc_res = niridesk_ipc::IpcClient::send_oneshot_with_timeout(
            &sock_bg,
            niridesk_ipc::DaemonRequest::reload_theme_simple(None, None),
            Duration::from_millis(500),
        )
        .await;
        return match ipc_res {
            Ok(_) => LiveReloadOutcome::Succeeded,
            Err(err) => LiveReloadOutcome::Failed(err.to_string()),
        };
    }

    LiveReloadOutcome::NotApplicable
}

fn format_save_success_message(
    is_polkit: bool,
    reload: &LiveReloadOutcome,
    loc: UiLocale,
) -> (bool, String) {
    if is_polkit {
        return match reload {
            LiveReloadOutcome::Failed(err) => (
                true,
                match loc {
                    UiLocale::ZhCn => {
                        format!("已通过管理员鉴权写入系统配置，但实时重载失败：{err}")
                    }
                    UiLocale::EnUs => {
                        format!("Committed system config via Polkit, but live reload failed: {err}")
                    }
                },
            ),
            _ => (
                false,
                tr(
                    loc,
                    "已保存本地备份并通过管理员鉴权写入系统配置。",
                    "Saved local backup and committed system configuration via Polkit.",
                )
                .to_string(),
            ),
        };
    }

    match reload {
        LiveReloadOutcome::Succeeded => (
            false,
            tr(
                loc,
                "已创建备份并原子保存配置，实时重载已生效。",
                "Saved configuration with atomic backup and reloaded active session.",
            )
            .to_string(),
        ),
        LiveReloadOutcome::MissingTool(tool) => (
            false,
            match loc {
                UiLocale::ZhCn => {
                    format!("已创建备份并保存配置；未检测到 {tool}，请手动重载或重启输入法。")
                }
                UiLocale::EnUs => {
                    format!("Saved configuration with backup; {tool} not found, reload manually.")
                }
            },
        ),
        LiveReloadOutcome::Failed(err) => (
            true,
            match loc {
                UiLocale::ZhCn => format!("已创建备份并保存配置，但实时重载失败：{err}"),
                UiLocale::EnUs => {
                    format!("Saved configuration with backup, but live reload failed: {err}")
                }
            },
        ),
        LiveReloadOutcome::NotApplicable => (
            false,
            tr(
                loc,
                "已创建备份并原子保存配置（对应应用重新打开或手动重载后生效）。",
                "Saved configuration with atomic backup (takes effect on next app reload).",
            )
            .to_string(),
        ),
    }
}

fn format_undo_success_message(reload: &LiveReloadOutcome, loc: UiLocale) -> (bool, String) {
    match reload {
        LiveReloadOutcome::Succeeded => (
            false,
            tr(
                loc,
                "已恢复最近一次备份并重新应用配置。",
                "Restored most recent backup and reloaded configuration.",
            )
            .to_string(),
        ),
        LiveReloadOutcome::MissingTool(tool) => (
            false,
            match loc {
                UiLocale::ZhCn => {
                    format!("已恢复最近一次备份；未检测到 {tool}，请手动重载或重启输入法。")
                }
                UiLocale::EnUs => {
                    format!("Restored most recent backup; {tool} not found, reload manually.")
                }
            },
        ),
        LiveReloadOutcome::Failed(err) => (
            true,
            match loc {
                UiLocale::ZhCn => format!("已恢复最近一次备份，但实时重载失败：{err}"),
                UiLocale::EnUs => {
                    format!("Restored most recent backup, but live reload failed: {err}")
                }
            },
        ),
        LiveReloadOutcome::NotApplicable => (
            false,
            tr(
                loc,
                "已恢复最近一次备份（对应应用重新打开后生效）。",
                "Restored most recent backup (takes effect on next app reload).",
            )
            .to_string(),
        ),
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
        let btn_diff_self = btn_diff.clone();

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

            btn_diff_self.set_sensitive(false);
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
                    btn_done.set_sensitive(!failed_done.get() && !busy_done.get());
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
                            status_done.set_text(&match loc {
                                UiLocale::ZhCn => {
                                    format!("读取磁盘原文件进行差异对比时失败：{err}")
                                }
                                UiLocale::EnUs => {
                                    format!("Failed reading disk file for unified diff preview: {err}")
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
        let btn_val_self = btn_validate.clone();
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
            btn_val_self.set_sensitive(false);
            btn_val_self.set_label(tr(loc, "校验中…", "Validating…"));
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
                    btn_done.set_label(tr(loc, "语法校验", "Validate Syntax"));
                    if !should_apply_async_editor_result(
                        gen_done.get(),
                        target_gen,
                        cur_spec_done.borrow().as_deref(),
                        &target_spec_id,
                    ) {
                        return;
                    }
                    btn_done.set_sensitive(can_validate_editor_buffer(
                        entry_ro,
                        failed_done.get(),
                        busy_done.get(),
                    ));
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
        let ed_view = editor_view.clone();
        let df_buf = diff_buffer.clone();
        let status_w = editor_status_lbl.clone();
        let bak_w = backup_count_badge.clone();
        let btn_save_self = btn_save.clone();
        let btn_diff_w = btn_diff.clone();
        let btn_val_w = btn_validate.clone();
        let btn_undo_w = btn_undo.clone();
        let df_sc = diff_scroll.clone();
        let loaded_ref = Rc::clone(&loaded_text);
        let dirty_ref = Rc::clone(&coord.editor_dirty);
        let coord_s = coord.clone();
        let hooks_s = hooks.clone();
        let gen_ref = Rc::clone(&file_gen);
        let cur_spec_ref = Rc::clone(&current_spec_id);
        let failed_ref = Rc::clone(&load_failed);
        let busy_ref = Rc::clone(&mutation_busy);
        let set_nav_s = Rc::clone(&set_nav_controls_sensitive);
        let global_ro = runtime.read_only_mode;

        let rt_exec = rt.clone();
        let execute_save: Rc<dyn Fn(ConfigCatalogEntry)> =
            Rc::new(move |entry: ConfigCatalogEntry| {
                if busy_ref.get() || failed_ref.get() || entry.read_only || global_ro {
                    return;
                }
                let target_gen = gen_ref.get();
                let target_spec_id = entry.id.clone();
                let proposed = ed_buf
                    .text(&ed_buf.start_iter(), &ed_buf.end_iter(), false)
                    .to_string();
                let spec_id = entry.id.clone();
                let entry_ro = entry.read_only;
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

                busy_ref.set(true);
                set_nav_s(false);
                ed_view.set_editable(false);
                btn_diff_w.set_sensitive(false);
                btn_save_self.set_sensitive(false);
                btn_save_self.set_label(tr(loc, "保存中…", "Saving…"));
                btn_val_w.set_sensitive(false);
                btn_undo_w.set_sensitive(false);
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
                let view_done = ed_view.clone();
                let diff_done = btn_diff_w.clone();
                let save_done = btn_save_self.clone();
                let val_done = btn_val_w.clone();
                let undo_done = btn_undo_w.clone();
                let df_buf_done = df_buf.clone();
                let df_done = df_sc.clone();
                let loaded_done = Rc::clone(&loaded_ref);
                let dirty_done = Rc::clone(&dirty_ref);
                let saved_text = proposed.clone();
                let coord_done = coord_s.clone();
                let hooks_done = hooks_s.clone();
                let is_polkit = entry.requires_polkit;
                let gen_done = Rc::clone(&gen_ref);
                let cur_spec_done = Rc::clone(&cur_spec_ref);
                let failed_done = Rc::clone(&failed_ref);
                let busy_done = Rc::clone(&busy_ref);
                let set_nav_done = Rc::clone(&set_nav_s);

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
                        let reload = if res.is_ok() {
                            try_live_reload(is_niri, is_fcitx, is_shell_state, niri_client, sock_bg)
                                .await
                        } else {
                            LiveReloadOutcome::NotApplicable
                        };
                        let mgr_cnt = Arc::clone(&mgr_bg);
                        let spec_cnt = spec_id.clone();
                        let backup_count = tokio::task::spawn_blocking(move || {
                            mgr_cnt.list_backups(&spec_cnt).len()
                        })
                        .await
                        .unwrap_or(0);
                        let tunables_snap = if res.is_ok() && needs_tunable_sync {
                            tokio::task::spawn_blocking(probe_kernel_tunables).await.ok()
                        } else {
                            None
                        };
                        (res, reload, backup_count, tunables_snap)
                    },
                    move |(res, reload, backup_count, tunables_snap)| {
                        busy_done.set(false);
                        set_nav_done(true);
                        save_done.set_label(tr(loc, "原子备份保存", "Save with Backup"));
                        if let Some(ref snap) = tunables_snap {
                            hooks_done.trigger_sync_tunables(snap);
                        }
                        if res.is_ok() {
                            hooks_done.trigger_refresh_backup_archive();
                        }
                        if !should_apply_async_editor_result(
                            gen_done.get(),
                            target_gen,
                            cur_spec_done.borrow().as_deref(),
                            &target_spec_id,
                        ) {
                            return;
                        }

                        let failed = failed_done.get();
                        view_done.set_editable(can_edit_editor_buffer(
                            entry_ro, global_ro, failed, false,
                        ));
                        diff_done.set_sensitive(!failed);
                        save_done.set_sensitive(can_save_editor_buffer(
                            entry_ro, global_ro, failed, false,
                        ));
                        val_done.set_sensitive(can_validate_editor_buffer(entry_ro, failed, false));
                        undo_done.set_sensitive(can_undo_editor_buffer(
                            entry_ro,
                            global_ro,
                            failed,
                            false,
                            backup_count,
                        ));

                        match res {
                            Ok(_) => {
                                *loaded_done.borrow_mut() = saved_text;
                                dirty_done.set(false);
                                df_done.set_visible(false);
                                set_badge_state(
                                    &bak_done,
                                    if backup_count > 0 {
                                        BadgeKind::Ok
                                    } else {
                                        BadgeKind::Neutral
                                    },
                                    &format_backup_count_badge(backup_count, loc),
                                );
                                let (reload_warn, msg) =
                                    format_save_success_message(is_polkit, &reload, loc);
                                if reload_warn {
                                    status_done.add_css_class("error");
                                } else {
                                    status_done.remove_css_class("error");
                                }
                                status_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                            Err((err_kind, err_detail)) => {
                                if !err_detail.trim().is_empty() && err_kind != 1 {
                                    df_buf_done.set_text(&err_detail);
                                    df_done.set_visible(true);
                                }
                                let msg = match err_kind {
                                    1 => {
                                        status_done.remove_css_class("error");
                                        match loc {
                                            UiLocale::ZhCn => format!(
                                                "已取消管理员鉴权或受安全策略限制，系统文件未改动：{err_detail}"
                                            ),
                                            UiLocale::EnUs => format!(
                                                "Polkit cancelled or blocked by policy; system file untouched: {err_detail}"
                                            ),
                                        }
                                    }
                                    2 => {
                                        status_done.add_css_class("error");
                                        tr(
                                            loc,
                                            "写入配置文件失败，原文件未改动（详见下方输出）。",
                                            "Write failed; original file untouched (details below).",
                                        )
                                        .to_string()
                                    }
                                    _ => {
                                        status_done.add_css_class("error");
                                        tr(
                                            loc,
                                            "保存已拦截：语法校验未通过，原文件未改动（详见下方输出）。",
                                            "Save blocked: validation failed; original file untouched (details below).",
                                        )
                                        .to_string()
                                    }
                                };
                                status_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });

        let failed_click = Rc::clone(&load_failed);
        let busy_click = Rc::clone(&mutation_busy);
        let coord_click = coord.clone();
        btn_save.connect_clicked(move |btn_clicked| {
            if rt.read_only_mode || busy_click.get() {
                return;
            }
            if failed_click.get() {
                coord_click.toast(tr(
                    loc,
                    "当前配置文件读取失败，已锁定保存以防空内容覆盖。",
                    "Active config failed to load; saving is locked to prevent data loss.",
                ));
                return;
            }
            let sel = dd_w.selected();
            let entry_opt = (sel != gtk4::INVALID_LIST_POSITION)
                .then(|| entries_ref.borrow().get(sel as usize).cloned())
                .flatten();
            let Some(entry) = entry_opt else {
                coord_click.toast(no_selection_msg);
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
        let ed_view = editor_view.clone();
        let df_buf = diff_buffer;
        let status_w = editor_status_lbl;
        let bak_w = backup_count_badge;
        let btn_diff_w = btn_diff;
        let btn_save_w = btn_save.clone();
        let btn_val_w = btn_validate;
        let undo_btn_self = btn_undo.clone();
        let df_sc = diff_scroll;
        let loaded_ref = Rc::clone(&loaded_text);
        let sup_d = Rc::clone(&suppress_dirty);
        let dirty_ref = Rc::clone(&coord.editor_dirty);
        let coord_u = coord.clone();
        let hooks_u = hooks.clone();
        let gen_ref = Rc::clone(&file_gen);
        let cur_spec_ref = Rc::clone(&current_spec_id);
        let failed_ref = Rc::clone(&load_failed);
        let busy_ref = Rc::clone(&mutation_busy);
        let set_nav_u = set_nav_controls_sensitive;
        let global_ro = runtime.read_only_mode;

        let rt_exec = rt.clone();
        let execute_undo: Rc<dyn Fn(ConfigCatalogEntry)> =
            Rc::new(move |entry: ConfigCatalogEntry| {
                if busy_ref.get() || failed_ref.get() || entry.read_only || global_ro {
                    return;
                }
                let target_gen = gen_ref.get();
                let target_spec_id = entry.id.clone();
                let spec_id = entry.id.clone();
                let entry_ro = entry.read_only;
                let is_polkit = entry.requires_polkit;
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

                busy_ref.set(true);
                set_nav_u(false);
                ed_view.set_editable(false);
                btn_diff_w.set_sensitive(false);
                btn_save_w.set_sensitive(false);
                btn_val_w.set_sensitive(false);
                undo_btn_self.set_sensitive(false);
                undo_btn_self.set_label(tr(loc, "撤销中…", "Undoing…"));
                status_w.remove_css_class("error");

                let status_done = status_w.clone();
                let buf_done = ed_buf.clone();
                let view_done = ed_view.clone();
                let df_buf_done = df_buf.clone();
                let bak_done = bak_w.clone();
                let diff_done = btn_diff_w.clone();
                let save_done = btn_save_w.clone();
                let val_done = btn_val_w.clone();
                let undo_done = undo_btn_self.clone();
                let df_done = df_sc.clone();
                let loaded_done = Rc::clone(&loaded_ref);
                let sup_done = Rc::clone(&sup_d);
                let dirty_done = Rc::clone(&dirty_ref);
                let coord_done = coord_u.clone();
                let hooks_done = hooks_u.clone();
                let gen_done = Rc::clone(&gen_ref);
                let cur_spec_done = Rc::clone(&cur_spec_ref);
                let failed_done = Rc::clone(&failed_ref);
                let busy_done = Rc::clone(&busy_ref);
                let set_nav_done = Rc::clone(&set_nav_u);

                coord_u.spawn_scoped(
                    &rt_exec,
                    async move {
                        let res = mgr_bg
                            .undo_last_change(&spec_id)
                            .await
                            .map_err(|e| (classify_undo_error(&e), e.to_string()));
                        let (reload, restored_opt) = if res.is_ok() {
                            let reload = try_live_reload(
                                is_niri,
                                is_fcitx,
                                is_shell_state,
                                niri_client,
                                sock_bg,
                            )
                            .await;
                            let mgr_rd = Arc::clone(&mgr_bg);
                            let spec_rd = spec_id.clone();
                            let read_res = tokio::task::spawn_blocking(move || {
                                mgr_rd
                                    .read_config_text(&spec_rd)
                                    .map_err(|e| e.to_string())
                            })
                            .await
                            .map_err(|e| e.to_string())
                            .and_then(|r| r);
                            (reload, Some(read_res))
                        } else {
                            (LiveReloadOutcome::NotApplicable, None)
                        };
                        let mgr_cnt = Arc::clone(&mgr_bg);
                        let spec_cnt = spec_id.clone();
                        let backup_count = tokio::task::spawn_blocking(move || {
                            mgr_cnt.list_backups(&spec_cnt).len()
                        })
                        .await
                        .unwrap_or(0);
                        let tunables_snap = if res.is_ok() && needs_tunable_sync {
                            tokio::task::spawn_blocking(probe_kernel_tunables).await.ok()
                        } else {
                            None
                        };
                        (res, reload, restored_opt, backup_count, tunables_snap)
                    },
                    move |(res, reload, restored_opt, backup_count, tunables_snap)| {
                        busy_done.set(false);
                        set_nav_done(true);
                        undo_done.set_label(tr(loc, "一键撤销修改", "Undo Last Change"));
                        if let Some(ref snap) = tunables_snap {
                            hooks_done.trigger_sync_tunables(snap);
                        }
                        if !should_apply_async_editor_result(
                            gen_done.get(),
                            target_gen,
                            cur_spec_done.borrow().as_deref(),
                            &target_spec_id,
                        ) {
                            return;
                        }

                        match res {
                            Ok(_) => {
                                match restored_opt {
                                    Some(Ok(restored_txt)) => {
                                        failed_done.set(false);
                                        sup_done.set(true);
                                        buf_done.set_text(&restored_txt);
                                        *loaded_done.borrow_mut() = restored_txt;
                                        sup_done.set(false);
                                        dirty_done.set(false);
                                        df_done.set_visible(false);
                                        view_done.set_editable(can_edit_editor_buffer(
                                            entry_ro, global_ro, false, false,
                                        ));
                                        diff_done.set_sensitive(true);
                                        save_done.set_sensitive(can_save_editor_buffer(
                                            entry_ro, global_ro, false, false,
                                        ));
                                        val_done.set_sensitive(can_validate_editor_buffer(
                                            entry_ro, false, false,
                                        ));
                                        undo_done.set_sensitive(can_undo_editor_buffer(
                                            entry_ro,
                                            global_ro,
                                            false,
                                            false,
                                            backup_count,
                                        ));
                                        set_badge_state(
                                            &bak_done,
                                            if backup_count > 0 {
                                                BadgeKind::Ok
                                            } else {
                                                BadgeKind::Neutral
                                            },
                                            &format_backup_count_badge(backup_count, loc),
                                        );
                                        let (reload_warn, msg) =
                                            format_undo_success_message(&reload, loc);
                                        if reload_warn {
                                            status_done.add_css_class("error");
                                        } else {
                                            status_done.remove_css_class("error");
                                        }
                                        status_done.set_text(&msg);
                                        coord_done.toast(&msg);
                                    }
                                    Some(Err(_)) | None => {
                                        let detail = restored_opt
                                            .and_then(Result::err)
                                            .unwrap_or_else(|| "unknown read error".into());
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
                                        df_buf_done.set_text(&detail);
                                        df_done.set_visible(true);
                                        status_done.add_css_class("error");
                                        let msg = match loc {
                                            UiLocale::ZhCn => format!(
                                                "已恢复备份，但重新读取文件失败，已锁定编辑：{detail}"
                                            ),
                                            UiLocale::EnUs => format!(
                                                "Backup restored, but re-reading file failed; editor locked: {detail}"
                                            ),
                                        };
                                        status_done.set_text(&msg);
                                        coord_done.toast(&msg);
                                    }
                                }
                            }
                            Err((kind, err_detail)) => {
                                let failed = failed_done.get();
                                view_done.set_editable(can_edit_editor_buffer(
                                    entry_ro, global_ro, failed, false,
                                ));
                                diff_done.set_sensitive(!failed);
                                save_done.set_sensitive(can_save_editor_buffer(
                                    entry_ro, global_ro, failed, false,
                                ));
                                val_done.set_sensitive(can_validate_editor_buffer(
                                    entry_ro, failed, false,
                                ));
                                undo_done.set_sensitive(can_undo_editor_buffer(
                                    entry_ro,
                                    global_ro,
                                    failed,
                                    false,
                                    backup_count,
                                ));
                                set_badge_state(
                                    &bak_done,
                                    if backup_count > 0 {
                                        BadgeKind::Ok
                                    } else {
                                        BadgeKind::Neutral
                                    },
                                    &format_backup_count_badge(backup_count, loc),
                                );

                                let msg = match kind {
                                    UndoErrorKind::CancelledOrDenied => {
                                        if is_polkit {
                                            status_done.remove_css_class("error");
                                            match loc {
                                                UiLocale::ZhCn => format!(
                                                    "已取消管理员鉴权或受安全限制，未能恢复历史备份：{err_detail}"
                                                ),
                                                UiLocale::EnUs => format!(
                                                    "Polkit cancelled or blocked by safety policy; backup not restored: {err_detail}"
                                                ),
                                            }
                                        } else {
                                            status_done.add_css_class("error");
                                            df_buf_done.set_text(&err_detail);
                                            df_done.set_visible(true);
                                            match loc {
                                                UiLocale::ZhCn => {
                                                    format!("恢复历史备份被拒绝：{err_detail}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Backup restore denied: {err_detail}")
                                                }
                                            }
                                        }
                                    }
                                    UndoErrorKind::NoBackup => {
                                        status_done.add_css_class("error");
                                        tr(
                                            loc,
                                            "当前文件没有可撤销的历史备份记录。",
                                            "No previous backup found to undo for this file.",
                                        )
                                        .to_string()
                                    }
                                    UndoErrorKind::Other => {
                                        status_done.add_css_class("error");
                                        if !err_detail.trim().is_empty() {
                                            df_buf_done.set_text(&err_detail);
                                            df_done.set_visible(true);
                                        }
                                        match loc {
                                            UiLocale::ZhCn => {
                                                format!("撤销恢复历史备份失败：{err_detail}")
                                            }
                                            UiLocale::EnUs => {
                                                format!("Failed restoring backup: {err_detail}")
                                            }
                                        }
                                    }
                                };
                                status_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });

        let failed_u = Rc::clone(&load_failed);
        let busy_u = Rc::clone(&mutation_busy);
        let coord_u_click = coord.clone();
        btn_undo.connect_clicked(move |btn_clicked| {
            if rt.read_only_mode || busy_u.get() {
                return;
            }
            if failed_u.get() {
                coord_u_click.toast(tr(
                    loc,
                    "当前配置文件读取失败，请先切换到可读文件或刷新重试。",
                    "Active config failed to load; switch files or reload before undoing.",
                ));
                return;
            }
            let sel = dd_w.selected();
            let entry_opt = (sel != gtk4::INVALID_LIST_POSITION)
                .then(|| entries_ref.borrow().get(sel as usize).cloned())
                .flatten();
            let Some(entry) = entry_opt else {
                coord_u_click.toast(no_selection_msg);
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
        let failed_sc = Rc::clone(&load_failed);
        let busy_sc = Rc::clone(&mutation_busy);
        save_sc.add_shortcut(gtk4::Shortcut::new(
            gtk4::ShortcutTrigger::parse_string("<Control>s"),
            Some(gtk4::CallbackAction::new(move |_, _| {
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
                } else if btn_save_sc.is_sensitive() {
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
            let busy_r = Rc::clone(&mutation_busy);
            let status_r = status_sc_key.clone();
            let coord_r = coord.clone();
            save_sc.add_shortcut(gtk4::Shortcut::new(
                gtk4::ShortcutTrigger::parse_string(trigger_str),
                Some(gtk4::CallbackAction::new(move |w, _| {
                    if busy_r.get() {
                        coord_r.toast(tr(
                            loc,
                            "正在保存或撤销，暂不可刷新。",
                            "Save or undo in progress; cannot reload right now.",
                        ));
                        return glib::Propagation::Stop;
                    }
                    let sel = dd_r.selected();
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

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn async_editor_gating_and_read_error_locks_behave_safely() {
        assert!(should_apply_async_editor_result(
            4,
            4,
            Some("niri.layout"),
            "niri.layout"
        ));
        assert!(!should_apply_async_editor_result(
            5,
            4,
            Some("niri.layout"),
            "niri.layout"
        ));
        assert!(!should_apply_async_editor_result(
            4,
            4,
            Some("etc.fstab"),
            "niri.layout"
        ));
        assert!(!should_apply_async_editor_result(4, 4, None, "niri.layout"));

        // Read failure or read-only or busy must lock editing, saving, validating, and undoing.
        assert!(can_edit_editor_buffer(false, false, false, false));
        assert!(!can_edit_editor_buffer(true, false, false, false));
        assert!(!can_edit_editor_buffer(false, true, false, false));
        assert!(!can_edit_editor_buffer(false, false, true, false));
        assert!(!can_edit_editor_buffer(false, false, false, true));

        assert!(can_save_editor_buffer(false, false, false, false));
        assert!(!can_save_editor_buffer(true, false, false, false));
        assert!(!can_save_editor_buffer(false, false, true, false));
        assert!(!can_save_editor_buffer(false, false, false, true));

        assert!(can_validate_editor_buffer(false, false, false));
        assert!(!can_validate_editor_buffer(true, false, false));
        assert!(!can_validate_editor_buffer(false, true, false));
        assert!(!can_validate_editor_buffer(false, false, true));

        assert!(can_undo_editor_buffer(false, false, false, false, 2));
        assert!(!can_undo_editor_buffer(false, false, false, false, 0));
        assert!(!can_undo_editor_buffer(false, false, true, false, 2));
        assert!(!can_undo_editor_buffer(false, false, false, true, 2));
    }

    #[test]
    fn undo_error_classification_and_reload_copy_preserve_truth() {
        assert_eq!(
            classify_undo_error(&SystemOpsError::PermissionDenied("cancelled".into())),
            UndoErrorKind::CancelledOrDenied
        );
        assert_eq!(
            classify_undo_error(&SystemOpsError::Validation(
                "no saved backup found for niri.layout".into()
            )),
            UndoErrorKind::NoBackup
        );
        assert_eq!(
            classify_undo_error(&SystemOpsError::Validation("invalid syntax".into())),
            UndoErrorKind::Other
        );
        assert_eq!(
            classify_undo_error(&SystemOpsError::CommandFailed("helper crashed".into())),
            UndoErrorKind::Other
        );

        for loc in UiLocale::ALL {
            let (warn_ok, ok_msg) =
                format_save_success_message(false, &LiveReloadOutcome::Succeeded, loc);
            assert!(!warn_ok);
            validate_single_language_copy(loc, &ok_msg).unwrap();

            let (warn_fail, fail_msg) = format_save_success_message(
                false,
                &LiveReloadOutcome::Failed("ipc down".into()),
                loc,
            );
            assert!(warn_fail);
            assert!(fail_msg.contains("ipc down"));

            let (undo_warn, undo_msg) =
                format_undo_success_message(&LiveReloadOutcome::MissingTool("fcitx5-remote"), loc);
            assert!(!undo_warn);
            assert!(undo_msg.contains("fcitx5-remote"));
        }
    }
}
