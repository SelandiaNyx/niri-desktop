//! Confirmation for one action, bound to the immutable review held by the
//! clicked widget. The default response always closes. Never show a local
//! path, raw manifest text, external command or unfiltered JSON.

use super::copy_and_sanitize as copy;
use crate::domains::configs_audit::review_pane;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    PortableBundleAction as Action, PortableBundleItem as Item, PortableBundleStatus as Status,
    PortableScope as Scope,
};
use std::fmt::Write;

fn warning(scope: Scope, l: UiLocale) -> &'static str {
    match scope {
        Scope::Idle => tr(
            l,
            "会改变自动锁屏、熄屏或休眠的等待时间。只保存偏好，下次会话生效。",
            "Changes idle delays for locking, display sleep or suspend. Saved for the next session.",
        ),
        Scope::Performance => tr(
            l,
            "只保存性能偏好，不会立即切换本机档位或开启自动模式。",
            "Saves the preference without switching the current profile or enabling automatic mode.",
        ),
        Scope::DayNight => tr(
            l,
            "从下次会话起使用本机时间。不会立即切换配色。",
            "Uses local time from the next session. Colors will not switch immediately.",
        ),
        Scope::Terminal | Scope::ThemeTerminal => tr(
            l,
            "只修改已存在的色值。终端可能立即重新加载配色。",
            "Only existing colors change. The terminal may reload them immediately.",
        ),
        Scope::Input | Scope::Layout | Scope::Desktop | Scope::Animation | Scope::DisplayColors => {
            tr(
                l,
                "只修改所列声明。本机桌面可能立即重新加载配置。请先保存正在编辑的内容。",
                "Only listed settings change. The desktop may reload them immediately. Save open edits first.",
            )
        }
        _ => tr(
            l,
            "只保存所列偏好。部分变化需要重新打开应用或重新登录。",
            "Only the listed settings are saved. Some take effect after reopening the app or signing in again.",
        ),
    }
}

pub(super) fn build(
    action: Action,
    items: &[Item],
    choice: Option<Scope>,
    read_only: bool,
    l: UiLocale,
) -> libadwaita::AlertDialog {
    let mut text = String::new();
    let mut allowed = false;
    let mut description = String::new();
    let mut title = tr(l, "核对导出内容", "Review export");
    let mut button = tr(l, "新建迁移包", "Create bundle");
    if action == Action::Export && choice.is_none() {
        description = format!(
            "{}\n{}",
            tr(
                l,
                "只新建一个未加密的迁移包。请妥善保管，不会覆盖已有文件。",
                "Creates one unencrypted bundle. Keep it private. Existing files will be preserved."
            ),
            copy::excluded(l)
        );
        for item in items {
            let _ = writeln!(text, "{} · {}", copy::label(item, l), copy::reason(item, l));
            text.push_str(&item.details);
            text.push('\n');
            allowed |= item.status == Status::Ready;
        }
    } else if action != Action::Export
        && let Some(scope) = choice
        && let Some(item) = items.iter().find(|i| i.scope == Some(scope))
    {
        title = copy::scope_name(scope, l);
        button = if action == Action::Import {
            tr(l, "导入这一项", "Import this group")
        } else {
            tr(l, "撤销这次导入", "Undo this import")
        };
        allowed = item.status == Status::Ready;
        description = format!("{}\n{}", copy::reason(item, l), warning(scope, l));
        text.push_str(&item.details);
    }
    let dialog = libadwaita::AlertDialog::builder()
        .heading(title)
        .body(description)
        .build();
    let pane = review_pane(tr(l, "设置与差异", "Settings and changes"), &text, l);
    dialog.set_extra_child(Some(&pane));
    dialog.add_response("cancel", tr(l, "关闭", "Close"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    if allowed && !read_only {
        dialog.add_response("apply", button);
        if action != Action::Export {
            dialog.set_response_appearance("apply", libadwaita::ResponseAppearance::Destructive);
        }
    }
    dialog
}
