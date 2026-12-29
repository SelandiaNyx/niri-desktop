//! Confirmation and exact-revision undo for the displayed immutable review.
//! Neither button can rebuild a baseline, pass a path to root or remove
//! the candidate. The last undo remains available after closing or rescanning.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{PacFileReview, PacReviewError, PacUndo};
use std::rc::Rc;

use super::{PacnewRowCtx, append_text, caption, header};
use crate::domains::{clear_box_children, confirm_destructive, make_pill_button};

#[derive(Clone)]
pub(super) enum Action {
    Apply(PacFileReview),
    Undo(PacUndo),
}

impl Action {
    async fn run(self) -> Result<Option<PacUndo>, PacReviewError> {
        match self {
            Self::Apply(review) => review.apply().await.map(Some),
            Self::Undo(receipt) => receipt.undo().await.map(|()| None),
        }
    }
}

pub(super) fn action_button(view: &Rc<PacnewRowCtx>, path: &str, action: Action) {
    if view.rt.read_only_mode || !view.gate.idle() {
        return;
    }
    let loc = view.loc;
    let undo = matches!(action, Action::Undo(_));
    let title = if undo {
        tr(loc, "撤销本次增补", "Undo this addition")
    } else {
        tr(loc, "备份并应用", "Back up and apply")
    };
    let note = if undo {
        tr(
            loc,
            "将请求管理员授权，恢复此版本对应的原文。候选文件不变。",
            "Authorization is required to restore the original text for this revision. The candidate is kept.",
        )
    } else {
        tr(
            loc,
            "将请求管理员授权，先创建可撤销的快照，再写入刚才审阅的候选全文。原候选文件会保留。",
            "Authorization is required to save a recovery snapshot and install the exact candidate text you reviewed. The candidate file is kept.",
        )
    };
    let button = make_pill_button(title, true);
    button.set_halign(gtk4::Align::End);
    let weak = Rc::downgrade(view);
    let target = path.to_owned();
    let ticket = view.gate.advance();
    button.connect_clicked(move |button| {
        if !button.is_mapped()
            || !button.is_sensitive()
            || !weak.upgrade().is_some_and(|view| view.gate.current(ticket))
        {
            return;
        }
        let prompt = format!("{target}\n\n{note}");
        let pending = weak.clone();
        let trigger = button.downgrade();
        let request = action.clone();
        let target = target.clone();
        confirm_destructive(Some(button), title, &prompt, title, move || {
            let Some(view) = pending.upgrade() else {
                return;
            };
            // The preview may have been closed, refreshed or replaced while
            // the dialog was open. Never approve its replacement implicitly.
            if view.rt.read_only_mode
                || !view.gate.current(ticket)
                || !trigger
                    .upgrade()
                    .is_some_and(|b| b.is_mapped() && b.is_sensitive())
            {
                return;
            }
            let Some(epoch) = view.begin() else { return };
            view.meta.set_text(tr(
                loc,
                "正在核对文件版本并请求授权…",
                "Checking file versions and requesting authorization…",
            ));
            let reply = Rc::downgrade(&view);
            view.coord
                .spawn_scoped(&view.rt, request.run(), move |result| {
                    if let Some(view) = reply.upgrade().filter(|v| v.finish(epoch)) {
                        finish_change(&view, &target, undo, result);
                    }
                });
        });
    });
    view.panel.append(&button);
}

fn finish_change(
    view: &Rc<PacnewRowCtx>,
    target: &str,
    undo: bool,
    result: Result<Option<PacUndo>, PacReviewError>,
) {
    let loc = view.loc;
    view.clear_preview();
    let note = match result {
        Err(error) => {
            // A dismissed prompt can be retried against the existing
            // version. An uncertain or superseded receipt cannot.
            if undo && matches!(error, PacReviewError::Changed | PacReviewError::Unconfirmed) {
                clear_box_children(&view.undo_bar);
                view.undo_bar.set_visible(false);
            }
            message(error, loc)
        }
        Ok(inverse) => {
            clear_box_children(&view.undo_bar);
            view.undo_bar.set_visible(inverse.is_some());
            view.hooks.trigger_refresh_editor_catalog();
            view.hooks.trigger_refresh_backup_archive();
            if let Some(inverse) = inverse {
                install_undo(view, target, &inverse);
                tr(
                    loc,
                    "已核对写入结果。原候选文件已保留。",
                    "The installed text was verified. The candidate is kept.",
                )
            } else {
                tr(
                    loc,
                    "已恢复原文并核对结果。候选文件不变。",
                    "The original text was restored and verified. The candidate is unchanged.",
                )
            }
        }
    };
    view.meta.set_text(note);
    view.coord.toast(note);
}

fn install_undo(view: &Rc<PacnewRowCtx>, path: &str, receipt: &PacUndo) {
    let loc = view.loc;
    let button = make_pill_button(tr(loc, "查看撤销内容", "Review undo"), false);
    let weak = Rc::downgrade(view);
    let target = path.to_owned();
    let receipt = receipt.clone();
    button.connect_clicked(move |button| {
        if !button.is_mapped() || !button.is_sensitive() {
            return;
        }
        let Some(view) = weak.upgrade().filter(|v| v.gate.idle() && !v.rt.read_only_mode) else {
            return;
        };
        header(&view, &target);
        let note = tr(
            loc,
            "仅恢复上次增补前的版本。外部改动会使本次撤销失效。",
            "Restores the version before your last addition. Any intervening change invalidates this undo.",
        );
        view.panel.append(&caption(note));
        append_text(
            &view,
            tr(loc, "待恢复的全文", "Full text to restore"),
            receipt.original(),
        );
        action_button(&view, &target, Action::Undo(receipt.clone()));
    });
    let label = caption(path);
    label.add_css_class("nd-user-content");
    label.set_hexpand(true);
    view.undo_bar.append(&label);
    view.undo_bar.append(&button);
}

pub(super) fn message(error: PacReviewError, loc: UiLocale) -> &'static str {
    use PacReviewError::*;
    match error {
        Unavailable => tr(
            loc,
            "无法安全读取。请重新扫描并检查文件状态。",
            "Cannot safely read these files. Rescan to check their status.",
        ),
        ProtectedContent => tr(
            loc,
            "可能包含登录凭据，已隐藏这组文件。",
            "These files may contain credentials. Both previews are hidden.",
        ),
        UnsupportedText => tr(
            loc,
            "文本过长、编码无效或含有隐藏字符，无法完整显示。",
            "Text is too long, incorrectly encoded or contains hidden characters. A full preview is unavailable.",
        ),
        Changed => tr(
            loc,
            "文件或版本已变化。请重新对比。",
            "A file or revision changed. Compare again.",
        ),
        CompareOnly => tr(loc, "此项仅供对比。", "This item is for comparison only."),
        Cancelled => tr(loc, "已取消授权。", "Authorization was cancelled."),
        HelperMissing => tr(
            loc,
            "系统配置助手不可用，无法提交。",
            "The system configuration helper is unavailable.",
        ),
        Rejected => tr(
            loc,
            "授权或文件校验未通过。请重新对比。",
            "Authorization or file checks failed. Compare again.",
        ),
        Unconfirmed => tr(
            loc,
            "无法确认写入结果。请重新对比后再决定是否操作。",
            "The result could not be verified. Compare again before making another change.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;
    #[test]
    fn stable_errors_are_localized_without_path_or_content_echo() {
        use PacReviewError::*;
        for kind in [
            Unavailable,
            UnsupportedText,
            ProtectedContent,
            Changed,
            CompareOnly,
            Cancelled,
            HelperMissing,
            Rejected,
            Unconfirmed,
        ] {
            for loc in UiLocale::ALL {
                let text = message(kind, loc);
                assert!(!text.contains('/') && !text.is_empty());
                validate_single_language_copy(loc, text).unwrap();
            }
        }
    }
}
