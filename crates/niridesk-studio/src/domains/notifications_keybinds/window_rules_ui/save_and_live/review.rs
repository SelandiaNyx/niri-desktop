//! Only the selected generated rule appears in the review. Avoid exposing
//! unrelated source or diagnostics. A separate, default-cancel decision
//! is required for changes that can reveal a formerly hidden window.

use crate::domains::configs_audit::{review_pane, review_path};
use libadwaita::{AlertDialog, ResponseAppearance, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::window_rules::{Change, Issue};

pub(super) fn issue(loc: UiLocale, error: Issue) -> &'static str {
    match error {
        Issue::Changed => tr(
            loc,
            "文件或规则已变化。请刷新后重新选择规则。",
            "The file or rule changed. Refresh and select the rule again.",
        ),
        Issue::Protected => tr(
            loc,
            "无法核实规则文件、引用关系或手动修改。可在配置编辑器中查看原文。",
            "The file, includes or manual edits could not be verified. Open the source in the config editor.",
        ),
        Issue::Invalid => tr(
            loc,
            "请检查规则、匹配条件和数值范围。",
            "Check the rule, match conditions and value ranges.",
        ),
        Issue::NoChange => tr(loc, "没有更改。", "No changes."),
        Issue::NoUndo => tr(
            loc,
            "当前版本没有可单独撤销的规则。",
            "This version has no single rule to undo.",
        ),
        Issue::Validation => tr(
            loc,
            "未通过完整配置校验。请检查规则和配置原文。",
            "The configuration did not pass validation. Check the rule and the source.",
        ),
        Issue::Privacy => tr(
            loc,
            "尚未确认更改窗口遮蔽范围。",
            "The capture protection change was not confirmed.",
        ),
        Issue::Unverified => tr(
            loc,
            "无法核实文件状态。请先刷新，避免重复保存。",
            "File state unverified. Refresh before trying to save again.",
        ),
    }
}

pub(super) fn saved(loc: UiLocale, observed: bool) -> &'static str {
    if observed {
        tr(
            loc,
            "已核对保存结果，并观察到桌面重载。新窗口的布局需重新打开应用后检查。",
            "Saved and verified. A desktop reload was observed. Check opening behavior in a new window.",
        )
    } else {
        tr(
            loc,
            "已核对保存结果，尚未观察到桌面重载。共享前请先检查遮蔽效果。",
            "Saved and verified. No desktop reload was observed. Check protection before sharing.",
        )
    }
}

pub(super) fn dialog(loc: UiLocale, change: &Change, privacy: bool) -> AlertDialog {
    let title = if privacy {
        tr(loc, "缩小窗口遮蔽范围？", "Reduce capture protection?")
    } else if change.removes_file() {
        tr(
            loc,
            "撤销创建并移除规则文件？",
            "Undo creation and remove the rules file?",
        )
    } else if change.undo() {
        tr(loc, "撤销上次规则更改？", "Undo the last rule change?")
    } else if change.removes_rule() {
        tr(loc, "删除这条规则？", "Delete this rule?")
    } else if change.creates_file() {
        tr(
            loc,
            "创建文件并保存规则？",
            "Create the file and save this rule?",
        )
    } else {
        tr(loc, "保存这条窗口规则？", "Save this window rule?")
    };
    let mut text = if privacy {
        tr(loc, "更改匹配条件、停用或移除遮蔽后，原先受保护的窗口内容可能出现在截图、录屏或正在共享的画面中。",
            "Changing a match, disabling a rule or removing protection may reveal previously hidden content in screenshots, recordings or ongoing screen shares.")
    } else {
        tr(loc, "语法校验通过。下方仅显示所选规则的变动。保存后桌面可能立即重载。",
            "Validation passed. Only the selected rule is shown. The desktop may reload immediately.")
    }.to_owned();
    let destination = change.linked_destination();
    if destination.is_some() {
        text.push_str(tr(
            loc,
            "将修改链接指向的文件。",
            " This changes the linked file.",
        ));
    }
    let target = review_path(destination.as_deref().unwrap_or(change.path()));
    let prompt = AlertDialog::builder()
        .heading(title)
        .body(text)
        .body_use_markup(false)
        .build();
    prompt.set_extra_child(Some(&review_pane(&target, change.diff(), loc)));
    prompt.add_response("cancel", tr(loc, "取消", "Cancel"));
    prompt.add_response(
        "apply",
        if privacy {
            tr(loc, "确认更改遮蔽", "Change protection")
        } else if change.reduces_privacy() {
            tr(loc, "检查隐私影响", "Review privacy")
        } else if change.undo() {
            tr(loc, "确认撤销", "Undo")
        } else if change.removes_rule() {
            tr(loc, "确认删除", "Delete")
        } else {
            tr(loc, "确认保存", "Save")
        },
    );
    prompt.set_default_response(Some("cancel"));
    prompt.set_close_response("cancel");
    prompt.set_response_appearance(
        "apply",
        if privacy || change.undo() || change.removes_rule() {
            ResponseAppearance::Destructive
        } else {
            ResponseAppearance::Suggested
        },
    );
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn issue_and_observation_messages_are_localized_without_backend_details() {
        for loc in UiLocale::ALL {
            for error in [
                Issue::Changed,
                Issue::Invalid,
                Issue::NoChange,
                Issue::NoUndo,
                Issue::Privacy,
                Issue::Protected,
                Issue::Validation,
                Issue::Unverified,
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, issue(loc, error)),
                    Ok(())
                );
            }
            for observed in [false, true] {
                assert_eq!(
                    validate_single_language_copy(loc, saved(loc, observed)),
                    Ok(())
                );
            }
        }
    }
}
