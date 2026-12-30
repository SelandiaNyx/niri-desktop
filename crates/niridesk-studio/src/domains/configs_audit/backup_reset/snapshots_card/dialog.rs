//! Selection and confirmation are separate. File paths and the redacted
//! preview are plain user content. The keyboard default always cancels.
//! Choices are bound to the immutable order of the reviewed backend object.

use super::{card_build::label, copy, row_build};
use crate::domains::configs_audit::review_pane;
use gtk4::prelude::*;
use libadwaita::{AlertDialog, ResponseAppearance, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{KdlBackup, KdlBackupDraft, KdlFileStatus, KdlRestoreReview};
use std::{cell::RefCell, collections::BTreeSet, fmt::Write, rc::Rc};

type Selection = Rc<RefCell<BTreeSet<usize>>>;

fn base(l: UiLocale, title: &str, body: &str) -> AlertDialog {
    let dialog = AlertDialog::builder().heading(title).body(body).build();
    dialog.add_response("cancel", tr(l, "关闭", "Close"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}

fn commit(dialog: &AlertDialog, caption: &str, destructive: bool) {
    dialog.add_response("apply", caption);
    dialog.set_response_appearance(
        "apply",
        if destructive {
            ResponseAppearance::Destructive
        } else {
            ResponseAppearance::Suggested
        },
    );
}

pub(super) fn create(draft: &KdlBackupDraft, name: &str, l: UiLocale) -> AlertDialog {
    let dialog = base(
        l,
        tr(l, "创建本地快照", "Create local snapshot"),
        copy::private_notice(l),
    );
    let files = draft.paths().collect::<Vec<_>>();
    let summary = if l.is_zh() {
        format!(
            "{} 个文件 · {} 字节 · 跳过 {} 个链接",
            files.len(),
            draft.bytes(),
            draft.skipped_links()
        )
    } else {
        format!(
            "{} files · {} bytes · {} links skipped",
            files.len(),
            draft.bytes(),
            draft.skipped_links()
        )
    };
    let pane = review_pane(&format!("{name}\n{summary}"), &files.join("\n"), l);
    dialog.set_extra_child(Some(&pane));
    commit(&dialog, tr(l, "保存快照", "Save snapshot"), false);
    dialog
}

pub(super) fn archive(row: &KdlBackup, erase: bool, l: UiLocale) -> AlertDialog {
    let (title, body, action) = if erase {
        (
            tr(l, "永久删除此快照？", "Permanently erase this snapshot?"),
            tr(
                l,
                "将移除备份原文和相关撤销记录。此操作不可撤销，当前桌面配置将保留。",
                "The backup and its undo record will be lost. This cannot be undone. Current desktop settings are kept.",
            ),
            tr(l, "永久删除", "Erase permanently"),
        )
    } else if row.removed() {
        (
            tr(l, "取回这份快照？", "Recover this snapshot?"),
            tr(
                l,
                "仅放回快照列表，不改动桌面配置。",
                "Only the snapshot list changes. Desktop files stay as they are.",
            ),
            tr(l, "取回", "Recover"),
        )
    } else {
        (
            tr(l, "删除这份快照？", "Delete this snapshot?"),
            tr(
                l,
                "将移入“已删除”，仍可取回。快照原文会继续保存在本机。",
                "Move it to Deleted. The private copy stays on this computer and can be recovered.",
            ),
            tr(l, "移入已删除", "Move to Deleted"),
        )
    };
    let dialog = base(l, title, body);
    let identity = label(&row_build::identity(row, l));
    identity.add_css_class("nd-user-content");
    dialog.set_extra_child(Some(&identity));
    commit(&dialog, action, erase || !row.removed());
    dialog
}

pub(super) fn select(
    review: &KdlRestoreReview,
    readonly: bool,
    dirty: bool,
    l: UiLocale,
) -> (AlertDialog, Selection) {
    let rows = review
        .files()
        .iter()
        .map(|f| (f.path(), f.status(), f.diff()));
    choices(rows, readonly, dirty, l)
}

pub(super) fn choices<'a>(
    rows: impl Iterator<Item = (&'a str, KdlFileStatus, &'a str)>,
    readonly: bool,
    dirty: bool,
    l: UiLocale,
) -> (AlertDialog, Selection) {
    let info = if readonly {
        tr(
            l,
            "只读模式。仅显示可安全查看的差异。",
            "Read-only preview. Only safe changes are shown.",
        )
    } else if dirty {
        tr(
            l,
            "编辑器有未保存的内容。保存或放弃编辑后再恢复。",
            "The editor has unsaved changes. Save or discard them before restoring.",
        )
    } else {
        tr(
            l,
            "仅显示可核实的设置差异。命令、凭据和其他私密内容不会显示或替换。",
            "Only verified changes are shown. Commands, credentials and other private content are protected.",
        )
    };
    let dialog = base(l, tr(l, "查看快照文件", "Review snapshot files"), info);
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    let selected = Selection::default();
    let mut eligible = false;
    for (index, (path, status, diff)) in rows.enumerate() {
        let group = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        let name = label(path);
        name.add_css_class("nd-user-content");
        let text = copy::status(l, status);
        if status.selectable() && !readonly && !dirty {
            eligible = true;
            let check = gtk4::CheckButton::builder().child(&name).build();
            check.update_property(&[gtk4::accessible::Property::Label(&format!(
                "{path} · {text}"
            ))]);
            let choices = selected.clone();
            let weak = dialog.downgrade();
            check.connect_toggled(move |button| {
                let active = {
                    let mut ids = choices.borrow_mut();
                    if button.is_active() {
                        ids.insert(index);
                    } else {
                        ids.remove(&index);
                    }
                    !ids.is_empty()
                };
                if let Some(dialog) = weak.upgrade() {
                    dialog.set_response_enabled("apply", active);
                }
            });
            group.append(&check);
        } else {
            group.append(&name);
        }
        group.append(&label(text));
        if !diff.is_empty() {
            let detail = gtk4::Expander::new(Some(tr(l, "查看差异", "Show changes")));
            let text = diff.to_owned();
            detail.connect_expanded_notify(move |expander| {
                if expander.is_expanded() && expander.child().is_none() {
                    let code = label(&text);
                    code.add_css_class("nd-user-content");
                    code.set_selectable(true);
                    expander.set_child(Some(&code));
                }
            });
            group.append(&detail);
        }
        list.append(&group);
    }
    let pane = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(228)
        .min_content_width(280)
        .hexpand(true)
        .child(&list)
        .build();
    dialog.set_extra_child(Some(&pane));
    if eligible {
        commit(&dialog, tr(l, "核对所选文件", "Review selected"), false);
        dialog.set_response_enabled("apply", false);
    }
    (dialog, selected)
}

pub(super) fn restore(
    review: &KdlRestoreReview,
    indices: &[usize],
    undo: bool,
    l: UiLocale,
) -> Option<AlertDialog> {
    if indices.is_empty() {
        return None;
    }
    let mut details = String::new();
    for &index in indices {
        let file = review.files().get(index)?;
        if !file.status().selectable() {
            return None;
        }
        writeln!(
            details,
            "{} · {}\n{}\n",
            file.path(),
            copy::status(l, file.status()),
            file.diff()
        )
        .ok()?;
    }
    let (title, button) = if undo {
        (
            tr(l, "撤销所选更改？", "Undo selected changes?"),
            tr(l, "确认撤销", "Undo selected"),
        )
    } else {
        (
            tr(l, "恢复所选文件？", "Restore selected files?"),
            tr(l, "确认恢复", "Restore selected"),
        )
    };
    let warning = format!("{}\n{}", copy::restore_notice(l), copy::private_notice(l));
    let dialog = base(l, title, &warning);
    let pane = review_pane(
        tr(l, "所选文件与差异", "Selected files and changes"),
        &details,
        l,
    );
    dialog.set_extra_child(Some(&pane));
    commit(&dialog, button, true);
    Some(dialog)
}
