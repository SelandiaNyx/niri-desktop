//! Single-use confirmation of a captured review. The primary action is never
//! the default. Read-only mode and empty plans offer only the close action.

use super::copy;
use crate::domains::configs_audit::review_pane;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{FactoryAction, FactoryItem, FactoryReview};
use std::fmt::Write;

fn details(items: &[FactoryItem], l: UiLocale) -> String {
    let mut text = String::new();
    for item in items {
        let _ = writeln!(
            text,
            "{} · {}\n{}",
            copy::name(item.scope, l),
            copy::status(item.status, l),
            item.scope.file()
        );
        text.push_str(&item.diff);
        text.push('\n');
    }
    text
}

pub(super) fn build(
    review: &FactoryReview,
    read_only: bool,
    l: UiLocale,
) -> libadwaita::AlertDialog {
    render(
        review.items(),
        review.action(),
        review.interrupted(),
        read_only,
        l,
    )
}

pub(super) fn render(
    items: &[FactoryItem],
    action: FactoryAction,
    interrupted: bool,
    read_only: bool,
    l: UiLocale,
) -> libadwaita::AlertDialog {
    let eligible = items
        .iter()
        .any(|row| row.status == niridesk_sys::FactoryStatus::Change);
    let mut body = if read_only {
        tr(
            l,
            "只读模式。可查看差异，不能保存。",
            "Read-only mode. You can review changes but cannot save.",
        )
        .to_owned()
    } else if !eligible {
        tr(l, "没有可更改的项目。", "No eligible changes.").to_owned()
    } else {
        tr(l,
            "仅保存下方标为将更改的项目。平铺可能自动刷新，其他偏好将在下次会话加载。重置前会备份，平铺仅记录改动的字段。",
            "Only items marked Will change will be saved. Tiling may refresh automatically. Other preferences load next session. The pre-reset backup keeps only changed fields for tiling.",
        ).to_owned()
    };
    if interrupted {
        body.push_str(tr(l,
            "\n上次操作中断。仅有已核对且未再变动的记录可撤销。",
            "\nA previous operation was interrupted. Only verified and unchanged entries can be undone.",
        ));
    }
    let (title, label) = match action {
        FactoryAction::Reset => (
            tr(l, "恢复出厂设置", "Restore factory defaults"),
            tr(l, "确认重置", "Reset selected"),
        ),
        FactoryAction::Undo => (
            tr(l, "撤销最近的重置", "Undo the last reset"),
            tr(l, "确认撤销", "Undo selected"),
        ),
    };
    let pane = review_pane(
        tr(l, "所选范围与文件差异", "Selected groups and changes"),
        &details(items, l),
        l,
    );
    let dialog = libadwaita::AlertDialog::builder()
        .heading(title)
        .body(body)
        .build();
    dialog.set_extra_child(Some(&pane));
    dialog.add_response("cancel", tr(l, "关闭", "Close"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    if !read_only && eligible {
        dialog.add_response("apply", label);
        dialog.set_response_appearance("apply", libadwaita::ResponseAppearance::Destructive);
    }
    dialog
}
