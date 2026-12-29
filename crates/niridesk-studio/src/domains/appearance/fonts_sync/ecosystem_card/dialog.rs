//! Local review of the immutable worker result. Closing or pressing Enter
//! cancels. A matching file can be opted in without rewriting its contents.

use super::{Change, Snapshot, copy};
use crate::domains::configs_audit::review_pane;
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub(super) fn build(
    snapshot: &Snapshot,
    change: Change,
    loc: UiLocale,
) -> Option<(libadwaita::AlertDialog, gtk4::CheckButton)> {
    let label = copy::path(snapshot.selection.target());
    let mut active = false;
    let mut changed = true;
    let mut paused = false;
    let (title, body, text, accept) = match change {
        Change::Apply(_) => {
            let review = snapshot.review.as_ref().ok()?;
            if review.blocked().is_some() {
                return None;
            }
            active = review.follows();
            paused = review.paused();
            changed = review.changed();
            let detail = if active {
                tr(
                    loc,
                    "取消勾选会在本次保存后停止跟随，其他文件保持不变。",
                    "Uncheck to stop following after this save. Other files stay unchanged.",
                )
            } else {
                tr(
                    loc,
                    "默认只应用一次。开启跟随后，桌面配色变化会更新此文件。手工修改将暂停跟随。",
                    "Apply once by default. Following updates this file when desktop colors change. Manual edits pause updates.",
                )
            };
            (
                if review.exists() {
                    tr(loc, "同步这个文件？", "Sync this file?")
                } else {
                    tr(loc, "创建这个文件？", "Create this file?")
                },
                detail,
                if changed {
                    &snapshot.diff
                } else {
                    tr(
                        loc,
                        "文件已匹配。本次只保存跟随选择。",
                        "This file already matches. Only the follow preference will change.",
                    )
                },
                tr(loc, "保存", "Save"),
            )
        }
        Change::Undo => {
            let review = snapshot.review.as_ref().ok()?;
            if !review.can_undo() {
                return None;
            }
            (
                if review.undo_removes_file() {
                    tr(
                        loc,
                        "移除首次创建的文件？",
                        "Remove the newly created file?",
                    )
                } else {
                    tr(
                        loc,
                        "恢复上次保存前的内容？",
                        "Restore the previous contents?",
                    )
                },
                tr(
                    loc,
                    "只撤销这个文件的上次更改，并停止它的自动更新。",
                    "Undo the last change to this file and stop its automatic updates.",
                ),
                snapshot.reverse.as_str(),
                tr(loc, "确认撤销", "Undo"),
            )
        }
        Change::Stop => (
            tr(loc, "停止自动更新？", "Stop automatic updates?"),
            tr(
                loc,
                "保留文件当前内容。之后切换桌面主题不会再更新这个文件。",
                "Keep its current contents. Future desktop theme changes will leave the file untouched.",
            ),
            tr(
                loc,
                "只更改跟随选择，保留原文件和可用的撤销记录。",
                "Only the follow preference changes. The file and any matching undo record remain in place.",
            ),
            tr(loc, "停止跟随", "Stop Following"),
        ),
    };
    let dialog = libadwaita::AlertDialog::builder()
        .heading(title)
        .body(body)
        .build();
    let pane = review_pane(&label, text, loc);
    if !matches!(change, Change::Stop)
        && let Some(path) = snapshot
            .review
            .as_ref()
            .ok()
            .and_then(|r| r.linked_path())
            .and_then(|p| p.to_str())
    {
        let note=gtk4::Label::builder().label(tr(loc,
            "此文件位于已连接的安装目录。保存会直接修改该目录中的配色文件，桌面可能立即重载。",
            "Saving changes the palette in the linked installation below. Your desktop may reload immediately."))
            .wrap(true).max_width_chars(48).width_chars(1).xalign(0.).build();
        note.add_css_class("nd-caption");
        pane.append(&note);
        let destination = gtk4::Label::builder()
            .label(path)
            .selectable(true)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .max_width_chars(48)
            .width_chars(1)
            .xalign(0.)
            .build();
        destination.add_css_class("nd-user-content");
        pane.append(&destination);
    }
    let follow =
        gtk4::CheckButton::with_label(tr(loc, "跟随桌面外观", "Follow desktop appearance"));
    if matches!(change, Change::Apply(_)) {
        let warning = gtk4::Label::builder()
            .label(copy::warning(snapshot.selection.target(), loc))
            .wrap(true)
            .max_width_chars(48)
            .width_chars(1)
            .xalign(0.)
            .build();
        warning.add_css_class("nd-caption");
        pane.append(&warning);
        follow.set_active(active);
        pane.append(&follow);
    }
    dialog.set_extra_child(Some(&pane));
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("commit", accept);
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("cancel"));
    dialog.set_response_appearance(
        "commit",
        if matches!(change, Change::Undo) {
            libadwaita::ResponseAppearance::Destructive
        } else {
            libadwaita::ResponseAppearance::Suggested
        },
    );
    if !changed && !paused {
        dialog.set_response_enabled("commit", false);
        let weak = dialog.downgrade();
        follow.connect_toggled(move |b| {
            if let Some(dialog) = weak.upgrade() {
                dialog.set_response_enabled("commit", b.is_active() != active);
            }
        });
    }
    Some((dialog, follow))
}
