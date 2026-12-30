//! Localized outcomes only. Never echo a raw validator error, file content,
//! absolute location or control sequence into a notification.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::KdlFileStatus;
use std::io::ErrorKind;

pub(super) fn status(l: UiLocale, state: KdlFileStatus) -> &'static str {
    use KdlFileStatus::*;
    match state {
        Ready => tr(l, "可恢复", "Can restore"),
        Create => tr(l, "将创建可选配置", "Will create an optional file"),
        Remove => tr(l, "将撤销新增的文件", "Will undo file creation"),
        Unchanged => tr(l, "与当前配置一致", "Already matches"),
        Inactive => tr(
            l,
            "当前主配置未引用此文件",
            "Outside the current configuration",
        ),
        Screen => tr(
            l,
            "显示设置需在显示器页面试用",
            "Use the display page to test screen settings",
        ),
        Protected => tr(
            l,
            "包含无法单独安全恢复的更改",
            "Includes changes that cannot be restored safely",
        ),
        Unverified => tr(
            l,
            "无法核实文件或引用关系",
            "File or references could not be verified",
        ),
        DifferentInstallation => tr(
            l,
            "配置目录或安装链接已变动",
            "Configuration directory or installation link changed",
        ),
        Legacy => tr(
            l,
            "未记录安装来源，仅供查看",
            "The original installation cannot be verified",
        ),
        Superseded => tr(l, "文件后来有变动，已保留新版", "A later edit is protected"),
        Unconfirmed => tr(
            l,
            "上次写入未经核实，已保留现状",
            "Previous write unverified. Current file kept.",
        ),
    }
}

pub(super) fn error(l: UiLocale, kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Interrupted => tr(
            l,
            "恢复中断，部分文件可能已生效。请先查看中断前的备份，仅可撤销已核实的写入。",
            "Restore interrupted. Some changes may be active. Check the interrupted restore to undo verified writes.",
        ),
        ErrorKind::AlreadyExists => tr(
            l,
            "文件或目录已变动，请刷新后重新核对。",
            "A file or directory changed. Refresh and review it again.",
        ),
        ErrorKind::WouldBlock => tr(
            l,
            "另一项操作正在保存，请稍后刷新。",
            "Another write is in progress. Refresh shortly.",
        ),
        ErrorKind::PermissionDenied => tr(
            l,
            "无法确认目录归属、权限或链接安全，请保留当前配置。",
            "The owner, permissions or links could not be verified. Keep the current files.",
        ),
        ErrorKind::FileTooLarge => tr(
            l,
            "文件大小或数量超出安全上限。",
            "Too many files or too much data to verify safely.",
        ),
        ErrorKind::InvalidData => tr(
            l,
            "配置、快照或语法检查未通过。请核对后再试。",
            "The configuration, snapshot or syntax check failed. Review before retrying.",
        ),
        ErrorKind::NotFound => tr(
            l,
            "缺少配置文件、快照或校验工具。请刷新后再检查。",
            "A configuration file, snapshot or validator is missing. Refresh and check again.",
        ),
        _ => tr(
            l,
            "未能核实操作结果。请先刷新并核对现状。",
            "Result unverified. Refresh and check the current state before retrying.",
        ),
    }
}

pub(super) fn private_notice(l: UiLocale) -> &'static str {
    tr(
        l,
        "快照包含原文，可能有启动命令、凭据和设备信息。仅在本机私有目录保存，请勿分享。",
        "Snapshots may contain startup commands, credentials and device details. They stay in a private local folder. Keep them private.",
    )
}

pub(super) fn restore_notice(l: UiLocale) -> &'static str {
    tr(
        l,
        "将先校验并备份所选文件。桌面可能自动刷新，不会强制重载。可在恢复前的备份中逐项撤销。",
        "Selected files are validated and backed up first. The desktop may refresh automatically. No reload is forced. Use the new backup to undo individual files.",
    )
}
