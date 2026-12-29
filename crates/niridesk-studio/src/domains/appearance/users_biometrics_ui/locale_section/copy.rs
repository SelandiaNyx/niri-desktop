//! Plain-language scope and consequences of the single setting being
//! reviewed. Only verified literal identifiers may be interpolated, never
//! backend diagnostics, custom lines, file paths or environment variables.

use super::{Change, Field, Issue, UiLocale, tr};

pub(super) fn title(loc: UiLocale, field: Field) -> &'static str {
    match field {
        Field::Language => tr(loc, "系统默认语言", "Default system language"),
        Field::Keymap => tr(loc, "控制台键盘布局", "Console keymap"),
        Field::Font => tr(loc, "控制台字体", "Console font"),
    }
}
pub(super) fn default_choice(loc: UiLocale) -> &'static str {
    tr(loc, "使用系统默认值", "Use system default")
}
pub(super) fn value(loc: UiLocale, item: Option<&str>) -> &str {
    match item {
        Some("") => tr(loc, "已留空", "Empty value"),
        Some(s) => s,
        None => tr(loc, "未指定", "Unspecified"),
    }
}
pub(super) fn hint(loc: UiLocale, field: Field) -> &'static str {
    match field {
        Field::Language => tr(
            loc,
            "设置以后的系统默认语言，保留单独指定的日期和数字格式。当前会话和界面语言不变。",
            "Set the language for future sessions. Separate date and number formats are preserved. The current session and Studio language stay unchanged.",
        ),
        Field::Keymap => tr(
            loc,
            "只影响文本控制台。请确认能用新布局输入密码。桌面布局不变，启动时的磁盘解锁可能仍用原布局。",
            "Only the text console is affected. Check that you can type your password. The desktop layout stays unchanged. Disk unlock may still use the old layout.",
        ),
        Field::Font => tr(
            loc,
            "只设置文本控制台的字体。系统初始化控制台时读取，桌面字体不变。",
            "The system reads this font when it initializes the text console. Desktop fonts stay unchanged.",
        ),
    }
}
pub(super) fn reason(loc: UiLocale, issue: Issue) -> &'static str {
    match issue {
        Issue::Duplicate => tr(
            loc,
            "发现重复设置，已保留原文件。",
            "There are duplicate settings. The original file has been kept.",
        ),
        Issue::Unsupported => tr(
            loc,
            "部分内容无法安全识别，请在配置页查看原文。",
            "Some lines cannot be edited safely. View the file on the configuration page.",
        ),
        Issue::NotInstalled => tr(
            loc,
            "未找到当前设置对应的资源，暂时无法保证撤销。",
            "The current resource could not be found. It might not be possible to restore it.",
        ),
        Issue::Unchanged => tr(loc, "设置没有变化。", "No change to review."),
        Issue::Unavailable | Issue::Unrelated => tr(
            loc,
            "无法核实配置或可用选项。",
            "The file or available choices could not be verified.",
        ),
    }
}
pub(super) fn body(loc: UiLocale, change: &Change) -> String {
    let old = value(loc, change.before());
    let new = value(loc, change.after());
    let scope = if change.removes() {
        tr(
            loc,
            "将移除上次新建的文件。",
            "This removes the file created by the last change.",
        )
    } else if change.creates() {
        tr(
            loc,
            "将新建配置文件。",
            "This creates a configuration file.",
        )
    } else if change.after().is_none() {
        tr(
            loc,
            "仅移除这一项，保留文件的其他内容。",
            "Only this setting will be removed. Other lines stay intact.",
        )
    } else {
        tr(loc, "只更改这一项。", "Only this setting will change.")
    };
    let remark = if change.undo() {
        tr(
            loc,
            "撤销后将清除这份恢复记录。",
            "Undo clears this recovery record.",
        )
    } else if change.field() == Field::Language {
        tr(
            loc,
            "保存后可以撤销最近一次语言更改。",
            "You can undo the last language change.",
        )
    } else {
        tr(
            loc,
            "键盘和字体共用一份文件，只保留最近一次更改的撤销记录。",
            "Keymap and font share a file. Only the latest change to either can be undone.",
        )
    };
    format!(
        "{old}  →  {new}\n\n{scope}\n{}\n\n{remark}",
        hint(loc, change.field())
    )
}
