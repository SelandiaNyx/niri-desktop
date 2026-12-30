//! Stable bilingual status messages. Validator output and command arguments
//! are private. Only the explicitly requested editor can display commands.

use super::Issue;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub(super) fn problem(l: UiLocale, issue: Issue) -> &'static str {
    match issue {
        Issue::Inactive => tr(
            l,
            "未找到可单独保存的快捷键配置。可在配置编辑器中检查引用。",
            "No active shortcut file can be edited independently. Check the includes in the configuration editor.",
        ),
        Issue::Ambiguous => tr(
            l,
            "两份配置都含有自定义快捷键。请先在配置编辑器中核对两处内容。",
            "Two files contain managed shortcuts. Review both in the configuration editor first.",
        ),
        Issue::Manual => tr(
            l,
            "这组快捷键为手写内容。请在配置编辑器中审阅。",
            "These shortcuts are handwritten. Review them in the configuration editor.",
        ),
        Issue::Format => tr(
            l,
            "无法确认快捷键的管理范围。请在配置编辑器中检查原文。",
            "The managed section could not be verified. Check the original text in the configuration editor.",
        ),
        Issue::Unavailable => tr(
            l,
            "暂时无法核对配置或键名。请刷新后重试。",
            "Could not verify the file or key names. Refresh and try again.",
        ),
        Issue::Chord => tr(
            l,
            "请检查按键名称和修饰键，避免重复或空格。",
            "Check the key name and modifiers. Remove repeated modifiers and spaces.",
        ),
        Issue::Command => tr(
            l,
            "请检查程序、参数长度和引号配对。命令只允许一行。",
            "Check the program, argument lengths and matching quotes. Use one line only.",
        ),
        Issue::Title => tr(
            l,
            "标题最多 256 个字，请移除多余空格和隐藏字符。",
            "Use up to 256 characters for the title. Remove extra spaces and hidden characters.",
        ),
        Issue::Conflict => tr(
            l,
            "此按键组合已被占用。请选择其他组合，或编辑已有的自定义条目。",
            "This key combination is in use. Choose another or edit the existing custom shortcut.",
        ),
        Issue::LockedOverlap => tr(
            l,
            "更改此快捷键可能启用另一条锁屏命令。请先在配置编辑器中核对重叠的快捷键。",
            "Changing this shortcut could activate another command while locked. Review the overlapping shortcuts in the configuration editor first.",
        ),
        Issue::Limit => tr(
            l,
            "快捷键数量已达上限。请先移除不再需要的条目。",
            "The shortcut limit has been reached. Remove an unused shortcut first.",
        ),
        Issue::Unchanged => tr(l, "没有需要保存的更改。", "There are no changes to save."),
        Issue::NoUndo => tr(
            l,
            "未找到可单独撤销的快捷键修改。",
            "No individual shortcut change is available to undo.",
        ),
        Issue::Locked => tr(
            l,
            "未授权在锁屏时执行，未保存。",
            "Permission to run while locked was not granted. Nothing was saved.",
        ),
        Issue::Validation => tr(
            l,
            "未能通过配置校验。请核对输入和相关配置后重试。",
            "Configuration validation failed. Check your input and related files before trying again.",
        ),
        Issue::Changed => tr(
            l,
            "配置或撤销记录已变化。请取消编辑并刷新，再重新核对。",
            "The configuration or undo record changed. Cancel editing and refresh to review again.",
        ),
        Issue::Unconfirmed => tr(
            l,
            "保存结果尚未确认。请先刷新核对，避免重复提交。",
            "The save could not be verified. Refresh and check the file before trying again.",
        ),
    }
}

pub(super) fn finish_first(l: UiLocale) -> &'static str {
    tr(
        l,
        "请先保存或取消当前编辑。",
        "Save or cancel the current edit first.",
    )
}

pub(super) fn status(l: UiLocale, legacy: bool, saved: Option<bool>) -> &'static str {
    match saved {
        Some(true) => tr(
            l,
            "已撤销并核对文件。配置会在桌面下次载入时生效。",
            "Undone and verified. Changes take effect when the desktop loads the configuration.",
        ),
        Some(false) => tr(
            l,
            "已保存并核对文件。配置会在桌面下次载入时生效。",
            "Saved and verified. Changes take effect when the desktop loads the configuration.",
        ),
        None if legacy => tr(
            l,
            "沿用本地覆盖文件中的原有分段，其他内容保持不变。",
            "Edits stay in the existing section of your local overrides. Other settings stay intact.",
        ),
        None => tr(
            l,
            "自定义快捷键独立保存，可撤销上次修改。",
            "Custom shortcuts are saved separately. You can undo the last change.",
        ),
    }
}
