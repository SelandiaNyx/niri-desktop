//! Bilingual reset descriptions. Files and literal reviewed values are
//! rendered separately as user content. Never attach raw worker errors.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{FactoryAction, FactoryIssue, FactoryScope, FactoryStatus};

pub(super) fn name(scope: FactoryScope, l: UiLocale) -> &'static str {
    match scope {
        FactoryScope::Appearance => tr(l, "外观", "Appearance"),
        FactoryScope::Performance => tr(l, "性能档位", "Performance profile"),
        FactoryScope::NightLight => tr(l, "夜灯", "Night light"),
        FactoryScope::Power => tr(l, "空闲计时器", "Idle timers"),
        FactoryScope::Layout => tr(l, "桌面平铺", "Tiling"),
    }
}

pub(super) fn status(value: FactoryStatus, l: UiLocale) -> &'static str {
    match value {
        FactoryStatus::Change => tr(l, "将更改", "Will change"),
        FactoryStatus::Current => tr(l, "已是默认值", "Already at defaults"),
        FactoryStatus::Missing => tr(l, "文件不存在，跳过", "No file to change"),
        FactoryStatus::NoUndo => tr(l, "没有重置记录", "No reset to undo"),
        FactoryStatus::Superseded => tr(
            l,
            "内容或文件身份已变，保留现状",
            "File changed or replaced, left intact",
        ),
        FactoryStatus::Protected => tr(
            l,
            "含手动配置、未知格式或受保护，跳过",
            "Custom, unsupported or protected file, skipped",
        ),
        FactoryStatus::Unverified => tr(
            l,
            "无法验证完整的平铺配置，跳过",
            "Could not validate the whole tiling configuration, skipped",
        ),
    }
}

pub(super) fn error(issue: FactoryIssue, l: UiLocale) -> &'static str {
    match issue {
        FactoryIssue::NoChanges => tr(l, "没有可保存的更改。", "No changes to save."),
        FactoryIssue::Changed => tr(
            l,
            "文件已变动或正被占用，请重新预览。",
            "A file changed or is busy. Preview again.",
        ),
        FactoryIssue::Storage => tr(
            l,
            "无法安全读取或保存配置与恢复记录。请重新预览。",
            "Could not safely read or save the settings and recovery record. Preview again.",
        ),
        FactoryIssue::Validation => tr(
            l,
            "平铺配置未通过完整校验，未保存。",
            "The full tiling configuration failed validation. Nothing was saved.",
        ),
        FactoryIssue::Cancelled => tr(
            l,
            "预览已关闭，未保存。",
            "Review closed. Nothing was saved.",
        ),
        FactoryIssue::Reverted => tr(
            l,
            "保存中断，本次已写入的设置已还原。",
            "The save was interrupted. Settings written by this operation were restored.",
        ),
        FactoryIssue::Incomplete => tr(
            l,
            "未能确认全部还原。请重新预览撤销，已被其他程序修改的文件将保留。",
            "Recovery could not be fully verified. Preview undo again. Changes from other programs will be preserved.",
        ),
    }
}

pub(super) fn success(action: FactoryAction, count: usize, l: UiLocale) -> String {
    let label = match action {
        FactoryAction::Reset => tr(l, "已重置并核对", "Reset and verified"),
        FactoryAction::Undo => tr(l, "已撤销并核对", "Restored and verified"),
    };
    let unit = tr(l, "份配置", if count == 1 { "file" } else { "files" });
    let detail = tr(
        l,
        "平铺可能自动刷新。其他偏好将在下次会话加载。",
        "Tiling may refresh automatically. Other preferences load next session.",
    );
    format!("{label} {count} {unit} · {detail}")
}
