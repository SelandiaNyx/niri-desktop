//! Shared bilingual field names and confirmation text. Show the exact
//! checked destination and edited values. Never render a source line,
//! neighbouring launch command or untrusted validator diagnostics.

use super::*;
use crate::domains::configs_audit::{review_pane, review_path};
use libadwaita::{AlertDialog, ResponseAppearance};
use std::fmt::Write;

pub(in crate::domains) fn title(l: UiLocale, key: Key) -> &'static str {
    match key {
        Key::Column => tr(l, "默认列宽比例", "Default column width"),
        Key::Gaps => tr(l, "窗口间距", "Window gaps"),
        Key::Ring => tr(l, "焦点环宽度", "Focus ring width"),
        Key::Focus => tr(l, "焦点跟随鼠标", "Focus follows mouse"),
        Key::Motion => tr(l, "窗口与工作区动画", "Window and workspace animations"),
        Key::Slowdown => tr(l, "动画时长倍率", "Animation duration"),
        Key::Keyboard => tr(l, "键盘布局", "Keyboard layout"),
        Key::Delay => tr(l, "连发延迟", "Repeat delay"),
        Key::Rate => tr(l, "连发速率", "Repeat rate"),
        Key::NumLock => tr(l, "启动时开启数字锁定", "Enable Num Lock at startup"),
        Key::MouseCurve => tr(l, "指针加速曲线", "Pointer acceleration"),
        Key::MouseSpeed => tr(l, "指针速度", "Pointer speed"),
        Key::MouseNatural => tr(l, "鼠标自然滚动", "Natural mouse scrolling"),
        Key::HideDelay => tr(l, "静止后隐藏指针", "Hide idle pointer"),
        Key::Warp => tr(l, "指针跟随焦点", "Move pointer to focus"),
        Key::TouchSpeed => tr(l, "触控板速度", "Touchpad speed"),
        Key::Tap => tr(l, "轻点以点击", "Tap to click"),
        Key::DisableWhileTyping => tr(l, "打字时停用触控板", "Disable while typing"),
        Key::TouchNatural => tr(l, "触控板自然滚动", "Natural touchpad scrolling"),
        Key::TapMap => tr(l, "多指轻点映射", "Multi-finger taps"),
        Key::Zoom => tr(l, "总览缩放比例", "Overview zoom"),
        Key::Backdrop => tr(l, "总览背景色", "Overview background"),
        Key::Shadow => tr(l, "工作区阴影", "Workspace shadows"),
        Key::Corners => tr(l, "屏幕热角", "Hot corners"),
        Key::ViewScroll => tr(l, "拖到左右边缘滚动", "Scroll at left and right edges"),
        Key::WorkspaceSwitch => tr(
            l,
            "拖到上下边缘切换工作区",
            "Switch at top and bottom edges",
        ),
    }
}

pub(super) fn scope(l: UiLocale, group: Group) -> &'static str {
    match group {
        Group::Motion | Group::Layout => tr(
            l,
            "这里显示布局文件中的设置。其他配置也可能影响桌面。",
            "These values come from the layout file. Other settings may also affect the desktop.",
        ),
        Group::Overview => tr(
            l,
            "只保存总览设置。手势请单独确认。",
            "Save overview settings here. Review gestures separately.",
        ),
        Group::Gestures => tr(
            l,
            "只保存手势设置。各屏幕还可有独立热角。",
            "Only gesture settings will change. Displays may have their own hot corners.",
        ),
        Group::Input => tr(
            l,
            "这里显示输入文件中的设置。设备可有独立配置。",
            "These values come from the input file. Devices may have their own settings.",
        ),
    }
}

pub(super) fn issue(l: UiLocale, err: Issue) -> &'static str {
    match err {
        Issue::Protected => tr(
            l,
            "无法安全编辑这份配置。可在配置编辑器中核对原文。",
            "This file cannot be edited safely here. Check the original in the config editor.",
        ),
        Issue::Invalid => tr(
            l,
            "请核对数值范围或颜色格式。",
            "Check the number range or color format.",
        ),
        Issue::NoChange => tr(l, "没有更改。", "No changes."),
        Issue::NoUndo => tr(
            l,
            "没有可单独撤销的更改。",
            "No change can be undone separately here.",
        ),
        Issue::Changed => tr(
            l,
            "文件已变化或正被使用。请刷新后重试。",
            "The files changed or are busy. Refresh and try again.",
        ),
        Issue::Validation => tr(
            l,
            "配置未通过校验。请核对更改和关联文件。",
            "Validation failed. Check your changes and the included files.",
        ),
        Issue::Unverified => tr(
            l,
            "未能确认文件状态。请刷新后核对。",
            "File status is uncertain. Refresh to check it.",
        ),
    }
}

pub(super) fn saved(l: UiLocale, observed: bool) -> &'static str {
    if observed {
        tr(
            l,
            "文件已保存，已收到桌面重载通知。",
            "File saved. The desktop reported a reload.",
        )
    } else {
        tr(
            l,
            "文件已保存，未确认桌面是否已重载。",
            "File saved. A desktop reload was not confirmed.",
        )
    }
}

pub(in crate::domains) fn corners(l: UiLocale) -> [&'static str; 4] {
    [
        tr(l, "左上", "Top left"),
        tr(l, "右上", "Top right"),
        tr(l, "左下", "Bottom left"),
        tr(l, "右下", "Bottom right"),
    ]
}

pub(super) fn value(l: UiLocale, key: Key, state: &Value) -> String {
    let off = tr(l, "关闭", "Off");
    match state {
        Value::Unset => tr(l, "未指定", "Unset").to_owned(),
        Value::On(true) => tr(l, "开启", "On").to_owned(),
        Value::On(false) | Value::Corners(0) => off.to_owned(),
        Value::Number(n) => match key {
            Key::ViewScroll | Key::WorkspaceSwitch if *n == 0. => off.to_owned(),
            Key::Gaps | Key::Ring | Key::ViewScroll | Key::WorkspaceSwitch => {
                format!("{n} {}", tr(l, "像素", "px"))
            }
            Key::Delay | Key::HideDelay => format!("{n} {}", tr(l, "毫秒", "ms")),
            Key::Rate => format!("{n} {}", tr(l, "次/秒", "per second")),
            Key::Slowdown | Key::Zoom => format!("{n}×"),
            _ => n.to_string(),
        },
        Value::Choice(text) => match (key, text.as_str()) {
            (Key::MouseCurve, "adaptive") => tr(l, "自适应", "Adaptive").to_owned(),
            (Key::MouseCurve, "flat") => tr(l, "恒定", "Flat").to_owned(),
            (Key::TapMap, "left-right-middle") => {
                tr(l, "双指右键，三指中键", "Two fingers right, three middle").to_owned()
            }
            (Key::TapMap, "left-middle-right") => {
                tr(l, "双指中键，三指右键", "Two fingers middle, three right").to_owned()
            }
            (Key::Warp, "") => tr(l, "标准", "Standard").to_owned(),
            (Key::Warp, "center-xy") => tr(l, "居中", "Center").to_owned(),
            (Key::Warp, "center-xy-always") => tr(l, "始终居中", "Always center").to_owned(),
            _ => text.clone(),
        },
        Value::Keyboard { layout, variant } => {
            if variant.is_empty() {
                layout.clone()
            } else {
                format!("{layout} ({variant})")
            }
        }
        Value::Corners(mask) => corners(l)
            .into_iter()
            .enumerate()
            .filter_map(|(i, name)| (mask & (1 << i) != 0).then_some(name))
            .collect::<Vec<_>>()
            .join(" · "),
    }
}

pub(super) fn dialog(l: UiLocale, review: &Review, undo: bool) -> AlertDialog {
    let heading = if review.removes_file() {
        tr(
            l,
            "撤销首次创建并移除文件？",
            "Undo creation and remove this file?",
        )
    } else if undo {
        tr(l, "撤销上次更改？", "Undo the last change?")
    } else if review.creates_file() {
        tr(
            l,
            "创建文件并保存设置？",
            "Create a file for these settings?",
        )
    } else {
        tr(l, "保存这些设置？", "Save these settings?")
    };
    let mut detail = tr(
        l,
        "桌面可能立即重载。仅修改以下设置。",
        "The desktop may reload immediately. Only the settings below will change.",
    )
    .to_owned();
    let target = if let Some(path) = review.linked_destination() {
        detail.push_str(tr(
            l,
            "将写入链接指向的安装目录。",
            " This changes the linked installation.",
        ));
        review_path(path)
    } else {
        review.group().relative().to_owned()
    };
    let mut edits = String::new();
    for change in review.changes() {
        let _ = writeln!(
            edits,
            "{}\n  {} → {}",
            title(l, change.key),
            value(l, change.key, &change.from),
            value(l, change.key, &change.to)
        );
    }
    let dialog = AlertDialog::builder().heading(heading).body(detail).build();
    dialog.set_extra_child(Some(&review_pane(&target, &edits, l)));
    dialog.add_response("cancel", tr(l, "取消", "Cancel"));
    dialog.add_response(
        "apply",
        if undo {
            tr(l, "确认撤销", "Undo")
        } else {
            tr(l, "保存", "Save")
        },
    );
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance(
        "apply",
        if undo {
            ResponseAppearance::Destructive
        } else {
            ResponseAppearance::Suggested
        },
    );
    dialog
}
