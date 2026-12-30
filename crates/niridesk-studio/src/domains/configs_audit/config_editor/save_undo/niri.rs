//! KDL-only review copy and display handoff. Confirm executable changes
//! separately from the diff, including undo. Do not expose command values
//! in notifications or run a fallback reload for a different session.

use super::super::session::{Editor, Phase};
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::niri::raw_editor::{Review, Warning};
use std::rc::Rc;

pub(super) fn receipt(loc: UiLocale, included: bool, observed: bool) -> &'static str {
    if !included {
        tr(
            loc,
            "此文件未被主配置引用。",
            " The main configuration does not include this file.",
        )
    } else if observed {
        tr(
            loc,
            "已观察到桌面重新载入配置。",
            " A desktop configuration reload was observed.",
        )
    } else {
        tr(
            loc,
            "尚未确认桌面是否重新载入。",
            " A desktop reload was not confirmed.",
        )
    }
}

pub(super) fn explain(loc: UiLocale, review: &Review) -> &'static str {
    match (review.included(), review.warning().requires_confirmation()) {
        (true, true) => tr(
            loc,
            "桌面可能立即重新载入。核对差异后，还需确认命令或引用的变化。",
            "The desktop may reload immediately. Review the changes, then confirm command or include changes separately.",
        ),
        (false, true) => tr(
            loc,
            "主配置未引用此文件。启用后可能执行命令，下一步还需确认。",
            "This file is not included. Enabling it could run commands. A second confirmation follows.",
        ),
        (true, false) => tr(
            loc,
            "桌面可能立即重新载入。请核对目标和差异。",
            "The desktop may reload immediately. Check the target and changes.",
        ),
        (false, false) => tr(
            loc,
            "主配置未引用此文件。请核对目标和差异。",
            "This file is not included. Check the target and changes.",
        ),
    }
}

pub(super) fn risk_dialog(loc: UiLocale, risk: Warning, undo: bool) -> libadwaita::AlertDialog {
    let mut lines = Vec::new();
    if risk.locked {
        lines.push(tr(
            loc,
            "锁屏时也可能执行快捷键命令。",
            "Shortcut commands may run while the screen is locked.",
        ));
    }
    if risk.startup {
        lines.push(tr(
            loc,
            "登录桌面时可能自动运行程序。",
            "Programs may run automatically when you sign in.",
        ));
    }
    if risk.references {
        lines.push(tr(
            loc,
            "引用的文件发生变化，可能启用其他设置或命令。",
            "Changed includes may enable other settings or commands.",
        ));
    }
    if risk.actions {
        lines.push(tr(
            loc,
            "命令或快捷键的行为可能改变。",
            "Commands or shortcuts may behave differently.",
        ));
    }
    lines.push(tr(
        loc,
        "只确认你信任的内容。",
        "Confirm only changes you trust.",
    ));
    let heading = if undo {
        tr(
            loc,
            "确认撤销带来的执行权限变化？",
            "Confirm what undo may allow to run?",
        )
    } else {
        tr(
            loc,
            "允许这些命令或文件引用变化？",
            "Allow these command or include changes?",
        )
    };
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(lines.join("\n"))
        .body_use_markup(false)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response(
        "commit",
        if undo {
            tr(loc, "允许并撤销", "Allow and Undo")
        } else {
            tr(loc, "允许并保存", "Allow and Save")
        },
    );
    dialog.set_response_appearance("commit", libadwaita::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}

fn display_dialog(loc: UiLocale) -> libadwaita::AlertDialog {
    let dialog = libadwaita::AlertDialog::builder()
        .heading(tr(loc, "在显示器面板中试用更改？", "Try the changes in Displays?"))
        .body(tr(
            loc,
            "直接更改正在使用的显示规则可能导致黑屏。文件未写入，草稿已保留。请在显示器面板调整，若未确认会自动恢复。",
            "Editing active display rules could leave the screen blank. Your draft was kept and the file is unchanged. Adjust the settings in Displays for a timed trial with automatic recovery.",
        ))
        .build();
    dialog.add_response("cancel", tr(loc, "继续编辑", "Keep Editing"));
    dialog.add_response("display", tr(loc, "前往显示器", "Open Displays"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}

impl Editor {
    pub(in super::super) fn offer_display_panel(self: &Rc<Self>) {
        let loc = self.loc;
        self.status(
            tr(
                loc,
                "请在显示器面板试用显示规则。草稿已保留。",
                "Try display rules in Displays. Your draft was kept.",
            ),
            true,
        );
        let Some(window) = self
            .ui
            .card
            .upgrade()
            .and_then(|c| c.root())
            .and_then(|r| r.downcast::<gtk4::Window>().ok())
        else {
            self.finish();
            return;
        };
        let ticket = self.start(Phase::Confirming);
        let weak = Rc::downgrade(self);
        let dialog = display_dialog(loc);
        self.review_prompt.set(Some(&dialog));
        dialog.choose(Some(&window), gio::Cancellable::NONE, move |answer| {
            let Some(ed) = weak.upgrade().filter(|ed| ed.gate.current(ticket)) else {
                return;
            };
            ed.finish();
            if answer == "display" {
                ed.coord
                    .navigate_to(StudioTab::DisplayInput, "display-canvas");
            }
        });
    }
}
