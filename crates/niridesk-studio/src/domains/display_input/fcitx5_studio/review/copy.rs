//! Bounded, bilingual review text. Show exact fixed targets and actions,
//! never the raw INI, proxy settings, arbitrary provider strings or argv.

use super::*;
use niridesk_sys::fcitx5_manager::Fcitx5Reload as Reload;

pub(super) fn problem(loc: UiLocale, error: Problem) -> &'static str {
    match error {
        Problem::Unsafe => tr(
            loc,
            "路径、权限或文件归属不安全，未写入。",
            "Unsafe path, ownership or permissions. Nothing was written.",
        ),
        Problem::TooLarge => tr(
            loc,
            "文件超过 256 KiB，已保留原文。",
            "The file exceeds 256 KiB. Its contents were preserved.",
        ),
        Problem::InvalidText => tr(
            loc,
            "文件编码或控制字符异常，已保留原文。",
            "Invalid encoding or control characters. The file was preserved.",
        ),
        Problem::InvalidFormat => tr(
            loc,
            "设置有歧义或包含自定义内容，已保留原文。",
            "Ambiguous or customized settings were left intact.",
        ),
        Problem::InvalidChoice => tr(
            loc,
            "请检查输入方案、快捷键或云服务选择。",
            "Check your input methods, shortcuts or cloud service.",
        ),
        Problem::History => tr(
            loc,
            "无法核实备份记录，未写入设置。",
            "Could not verify the backup history. Settings were left untouched.",
        ),
        Problem::Interrupted => tr(
            loc,
            "上次保存中断，请先选择恢复或保留现状。",
            "A previous save was interrupted. Recover or keep the current files first.",
        ),
        Problem::Changed => tr(
            loc,
            "确认后文件发生变化，请刷新并重新核对。",
            "Files changed after review. Refresh and review again.",
        ),
        Problem::Busy => tr(
            loc,
            "另一项更改正在保存，请稍后刷新。",
            "Another change is being saved. Refresh shortly.",
        ),
        Problem::Running => tr(
            loc,
            "输入法正在运行，方案列表暂时只读。",
            "The input method list is read-only while Fcitx5 is running.",
        ),
        Problem::UnknownActivity => tr(
            loc,
            "无法确认输入法是否运行，方案列表暂时只读。",
            "Could not verify whether Fcitx5 is running. The method list is read-only.",
        ),
        Problem::Write => tr(
            loc,
            "保存失败，原文件已保留。",
            "Could not save. The original files were preserved.",
        ),
        Problem::Partial => tr(
            loc,
            "部分更改可能已写入，请刷新并检查恢复选项。",
            "Some files may have changed. Refresh and check the recovery options.",
        ),
        Problem::Unreadable => tr(
            loc,
            "读取失败，已停止本次更改。",
            "Could not read the settings. The change was stopped.",
        ),
    }
}

pub(super) fn status(loc: UiLocale, view: &Readout) -> String {
    let mut lines = Vec::new();
    match view.history {
        Err(e) => lines.push(problem(loc, e).into()),
        Ok(History::Interrupted {
            installed,
            total,
            conflict,
        }) => {
            lines.push(match loc {
                UiLocale::ZhCn => {
                    format!("上次保存中断，已核实 {installed} / {total} 个文件写入。")
                }
                UiLocale::EnUs => {
                    format!("Interrupted save. Verified {installed} of {total} writes.")
                }
            });
            for (file, progress) in &view.progress {
                let label = match progress {
                    Some(true) => tr(loc, "已写入", "Installed"),
                    Some(false) => tr(loc, "未变更", "Original"),
                    None => tr(loc, "内容待核对", "Disputed"),
                };
                lines.push(format!("{label} · {}", file.relative()));
            }
            if conflict {
                lines.push(
                    tr(
                        loc,
                        "其余文件无法确认归属，禁止覆盖。",
                        "Other files could not be verified and will not be overwritten.",
                    )
                    .into(),
                );
            }
        }
        Ok(History::Stale) => lines.push(
            tr(
                loc,
                "上次保存后文件已变动，无法安全撤销。",
                "Files changed since the last save. Undo is unavailable.",
            )
            .into(),
        ),
        _ => (),
    }
    match view.activity {
        Activity::Running(_) => lines.push(problem(loc, Problem::Running).into()),
        Activity::Unknown => lines.push(problem(loc, Problem::UnknownActivity).into()),
        Activity::Stopped => (),
    }
    if view.mixed {
        lines.push(
            tr(
                loc,
                "仅部分浏览器已启用输入支持。",
                "Only some browsers have managed input support.",
            )
            .into(),
        );
    }
    if let Some((slot, error)) = view.broken.first() {
        lines.push(format!("{} · {}", slot.relative(), problem(loc, *error)));
    }
    lines.join("\n")
}

pub(super) fn prompt(
    loc: UiLocale,
    operation: Operation,
    sending: bool,
) -> (&'static str, &'static str) {
    if sending {
        let accept = match operation {
            Operation::Save => tr(loc, "同意发送并保存", "Allow sending and save"),
            _ => tr(loc, "同意发送并恢复", "Allow sending and restore"),
        };
        return (
            tr(
                loc,
                "允许云拼音发送输入内容？",
                "Allow Cloud Pinyin to send your input?",
            ),
            accept,
        );
    }
    match operation {
        Operation::Save => (
            tr(loc, "确认输入法设置", "Review input settings"),
            tr(loc, "保存", "Save"),
        ),
        Operation::Undo => (
            tr(loc, "撤销上次更改？", "Undo the last change?"),
            tr(loc, "撤销", "Undo"),
        ),
        Operation::Recover => (
            tr(loc, "恢复中断前的设置？", "Recover the previous settings?"),
            tr(loc, "恢复", "Recover"),
        ),
        Operation::Keep => (
            tr(loc, "保留现有文件？", "Keep the current files?"),
            tr(loc, "放弃恢复", "Discard recovery"),
        ),
    }
}

pub(super) fn summary(loc: UiLocale, review: &Review, recipient: Option<&str>) -> String {
    let mut lines = Vec::new();
    if let Some(name) = recipient {
        let recipient = match name {
            "GoogleCN" => tr(loc, "谷歌中国", "GoogleCN"),
            "Google" => tr(loc, "谷歌", "Google"),
            "Baidu" => tr(loc, "百度", "Baidu"),
            _ => tr(loc, "未核实的服务", "an unverified service"),
        };
        lines.push(match loc {
            UiLocale::ZhCn => {
                format!("启用云拼音后，输入的拼音可能发送给{recipient}以获取候选词。")
            }
            UiLocale::EnUs => {
                format!("Cloud Pinyin can send the text you type to {recipient} for suggestions.")
            }
        });
    }
    if review.operation() == Operation::Keep {
        lines.push(tr(loc,"保留所有当前文件，放弃这次中断操作的恢复记录。","Keep all current files and discard the recovery record for this interrupted operation.").into());
    } else if review.files().len() == 0 {
        lines.push(
            tr(
                loc,
                "没有已发布的更改，仅清除中断标记。",
                "No changes were published. Clear the interruption notice only.",
            )
            .into(),
        );
    } else {
        lines.push(
            tr(
                loc,
                "将核对并备份下列文件，保留手写项。",
                "These files will be checked and backed up. Custom entries are preserved.",
            )
            .into(),
        );
    }
    for slot in review.files() {
        let action = if review.operation() == Operation::Keep {
            tr(loc, "保留", "Keep")
        } else {
            match (review.before(slot), review.after(slot)) {
                (_, None) => tr(loc, "删除首次创建的文件", "Remove newly created file"),
                (_, Some("")) => tr(loc, "恢复空文件", "Restore empty file"),
                (None, _) => tr(loc, "新建", "Create"),
                _ => tr(loc, "更新", "Update"),
            }
        };
        lines.push(format!("{action} · {}", slot.relative()));
        if slot == File::Profile && review.operation() != Operation::Keep {
            let before = review
                .before(slot)
                .map(niridesk_sys::parse_fcitx5_profile)
                .unwrap_or_default();
            let after = review
                .after(slot)
                .map(niridesk_sys::parse_fcitx5_profile)
                .unwrap_or_default();
            let count = |p: &niridesk_sys::Fcitx5ProfileSummary| {
                p.groups.first().map_or(0, |g| g.items.len())
            };
            let (old, new) = (count(&before), count(&after));
            lines.push(match loc {
                UiLocale::ZhCn => format!("当前组的输入法数量 {old} → {new}。不更改桌面键盘布局。"),
                UiLocale::EnUs => format!(
                    "Current group size {old} → {new}. The desktop keyboard layout is unchanged."
                ),
            });
        }
    }
    if review.files().any(|s| File::FLAGS.contains(&s)) && review.operation() != Operation::Keep {
        lines.push(
            tr(
                loc,
                "应用下次启动时读取浏览器选项。",
                "Browser settings take effect when each app next starts.",
            )
            .into(),
        );
    }
    lines.join("\n")
}

pub(super) fn completion(loc: UiLocale, operation: Operation, reload: Reload) -> &'static str {
    match (operation, reload) {
        (Operation::Keep, _) => tr(
            loc,
            "已保留现有文件并清除中断标记。",
            "Kept the current files and cleared the interruption notice.",
        ),
        (_, Reload::Unconfirmed) => tr(
            loc,
            "文件已保存，但无法确认重载。未重启输入法。",
            "Files saved. Reload was not confirmed. Fcitx5 was left running.",
        ),
        (_, Reload::Stopped) => tr(
            loc,
            "文件已保存，输入法下次启动时生效。",
            "Saved. Changes take effect next time Fcitx5 starts.",
        ),
        (_, Reload::Requested) => tr(
            loc,
            "文件已保存，已请求重载相关设置。",
            "Saved. A reload was requested for the affected settings.",
        ),
        (Operation::Recover | Operation::Undo, _) => {
            tr(loc, "已恢复原设置。", "Original settings restored.")
        }
        _ => tr(loc, "设置已保存。", "Settings saved."),
    }
}
