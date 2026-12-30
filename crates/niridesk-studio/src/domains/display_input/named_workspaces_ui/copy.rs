//! Single-language feedback and immutable change summaries. Only selected
//! workspace names and connector labels are shown. No surrounding commands,
//! parser diagnostics, raw IPC payloads or unrelated include contents.

use crate::domains::{config_write_error_text, configs_audit::review_pane};
use libadwaita::{AlertDialog, ResponseAppearance, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NamedWorkspaceSpec as Item, SystemOpsError,
    niri::workspace_session::{Change as Live, Issue},
    workspaces_config::Change,
};

pub(super) fn config_error(l: UiLocale, error: &SystemOpsError) -> &'static str {
    if let SystemOpsError::Validation(code) = error {
        match code.as_str() {
            "workspace-invalid" => {
                return tr(
                    l,
                    "请输入 1 至 32 个字符，首尾不能有空格。",
                    "Use 1 to 32 characters with no leading or trailing spaces.",
                );
            }
            "workspace-duplicate" => {
                return tr(
                    l,
                    "配置中已有同名工作区，请换一个名称。",
                    "That workspace name is already configured. Choose another.",
                );
            }
            "workspace-format" => {
                return tr(
                    l,
                    "无法安全识别工作区声明。请在配置编辑器中检查原文。",
                    "Workspace declarations are unclear. Check the source in the configuration editor.",
                );
            }
            "workspace-unchanged" => {
                return tr(
                    l,
                    "名称和显示器均未变化。",
                    "The name and display are unchanged.",
                );
            }
            "workspace-limit" => {
                return tr(
                    l,
                    "最多可添加 16 个固定工作区。",
                    "You can add up to 16 saved workspaces.",
                );
            }
            _ => {}
        }
    }
    config_write_error_text(l, error)
}

pub(super) fn session_error(l: UiLocale, err: Issue) -> &'static str {
    match err {
        Issue::Unavailable => tr(
            l,
            "无法读取当前桌面会话。固定工作区仍可单独管理。",
            "This session is unavailable. Saved workspaces can still be managed separately.",
        ),
        Issue::Invalid => tr(
            l,
            "请选择工作区并输入不同的有效名称，最多 32 个字符。",
            "Choose a workspace and a different valid name of up to 32 characters.",
        ),
        Issue::Duplicate => tr(
            l,
            "已有同名工作区，名称不区分英文字母大小写。",
            "This name is in use. Letter case alone cannot distinguish workspaces.",
        ),
        Issue::Busy => tr(
            l,
            "另一个窗口正在更改工作区名称，请稍后刷新。",
            "Another window is changing a workspace name. Refresh shortly.",
        ),
        Issue::Changed => tr(
            l,
            "会话或工作区已变化，请刷新后重新选择。",
            "The session or workspace changed. Refresh and select again.",
        ),
        Issue::Unverified => tr(
            l,
            "未能核实更改结果，请刷新后检查名称。",
            "The change could not be verified. Refresh and check the name.",
        ),
    }
}

fn alert(
    l: UiLocale,
    heading: &str,
    body: &str,
    target: &str,
    change: &str,
    destructive: bool,
) -> AlertDialog {
    let dialog = AlertDialog::builder().heading(heading).body(body).build();
    dialog.set_extra_child(Some(&review_pane(target, change, l)));
    dialog.add_response("cancel", tr(l, "取消", "Cancel"));
    dialog.add_response("apply", tr(l, "确认", "Confirm"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance(
        "apply",
        if destructive {
            ResponseAppearance::Destructive
        } else {
            ResponseAppearance::Suggested
        },
    );
    dialog
}

fn item(i: &Item, l: UiLocale) -> String {
    format!(
        "{:?} · {}",
        i.name,
        i.open_on_output
            .as_deref()
            .unwrap_or_else(|| tr(l, "自动分配", "Automatic"))
    )
}

pub(super) fn saved(l: UiLocale, action: &Change) -> AlertDialog {
    let heading = if action.removes_file() {
        tr(
            l,
            "撤销首次创建并移除工作区文件？",
            "Undo creation of the workspace file?",
        )
    } else if action.undoing() {
        tr(
            l,
            "撤销上次工作区配置更改？",
            "Undo the last workspace change?",
        )
    } else if action.after().is_none() {
        tr(l, "移除固定工作区？", "Remove this saved workspace?")
    } else {
        tr(l, "保存工作区配置？", "Save workspace settings?")
    };
    let linked = action.linked_destination();
    let detail = if linked.is_some() {
        tr(
            l,
            "正在修改链接指向的安装目录。桌面可能立即重载，工作区编号可能变化。",
            "This changes the linked installation. Your desktop may reload and workspace numbers may change.",
        )
    } else {
        tr(
            l,
            "只修改固定工作区配置。桌面可能立即重载，工作区编号可能变化。",
            "Only saved workspace settings will change. Your desktop may reload and workspace numbers may change.",
        )
    };
    let mut summary = String::new();
    if let Some(before) = action.before() {
        summary.push_str(&format!("− {}\n", item(before, l)));
    }
    if let Some(after) = action.after() {
        summary.push_str(&format!("+ {}", item(after, l)));
    }
    let path = linked
        .as_deref()
        .and_then(|path| path.to_str())
        .unwrap_or(niridesk_sys::NAMED_WORKSPACES_REL_PATH);
    alert(
        l,
        heading,
        detail,
        path,
        &summary,
        action.after().is_none() || action.undoing(),
    )
}

pub(super) fn live(l: UiLocale, action: &Live) -> Option<AlertDialog> {
    let ws = action.target()?;
    let heading = if action.undoing() {
        tr(l, "撤销临时名称更改？", "Undo this temporary name change?")
    } else if action.desired().is_none() {
        tr(l, "清除工作区名称？", "Clear the workspace name?")
    } else {
        tr(l, "只在当前会话更改名称？", "Rename for this session only?")
    };
    let detail = if action.desired().is_none() {
        tr(
            l,
            "不会改动配置文件。桌面可能收起空工作区，收起后无法撤销。",
            "No file will change. An empty workspace may disappear and cannot then be restored here.",
        )
    } else {
        tr(
            l,
            "不会改动配置文件。重新加载配置后，临时名称可能被替换。",
            "No file will change. Reloading the configuration may replace this temporary name.",
        )
    };
    let unnamed = tr(l, "未命名", "Unnamed");
    let description = format!(
        "{} · #{}",
        ws.output
            .as_deref()
            .unwrap_or_else(|| tr(l, "当前桌面", "Desktop")),
        ws.idx
    );
    let diff = format!(
        "− {}\n+ {}",
        ws.name.as_deref().unwrap_or(unnamed),
        action.desired().unwrap_or(unnamed)
    );
    Some(alert(
        l,
        heading,
        detail,
        &description,
        &diff,
        action.desired().is_none(),
    ))
}
