//! Present the backend's public comparison, never raw mount tables,
//! credentials or errors. The collapsed summary distinguishes unavailable
//! data, confirmed differences and comparisons requiring more evidence.

use super::*;
use niridesk_sys::timers_smart::{FstabDifference as Diff, FstabReport, FstabStatus as Status};

fn badge(status: Status, loc: UiLocale) -> (BadgeKind, &'static str) {
    use Status::*;
    match status {
        Matched => (BadgeKind::Ok, tr(loc, "核对相符", "Checks match")),
        Different => (BadgeKind::Warn, tr(loc, "有差异", "Differs")),
        Ambiguous => (BadgeKind::Warn, tr(loc, "多条记录", "Multiple entries")),
        Inactive => (BadgeKind::Neutral, tr(loc, "未启用", "Inactive")),
        Optional => (
            BadgeKind::Neutral,
            tr(loc, "可选项未启用", "Optional, inactive"),
        ),
        Unverified => (BadgeKind::Neutral, tr(loc, "无法核实", "Unverified")),
        Unavailable => (
            BadgeKind::Neutral,
            tr(loc, "缺少实时数据", "Live data missing"),
        ),
    }
}

fn summary(report: &FstabReport, loc: UiLocale) -> String {
    if !report.available {
        return tr(
            loc,
            "无法读取启动挂载表。",
            "The boot mount table could not be read.",
        )
        .into();
    }
    let mut parts = Vec::new();
    let changed = report
        .entries
        .iter()
        .filter(|r| r.status == Status::Different)
        .count();
    let unclear = report
        .entries
        .iter()
        .filter(|r| {
            matches!(
                r.status,
                Status::Ambiguous | Status::Unverified | Status::Unavailable
            )
        })
        .count();
    let inactive = report
        .entries
        .iter()
        .filter(|r| r.status == Status::Inactive)
        .count();
    if report.entries.is_empty() {
        parts.push(tr(loc, "未找到可核查的启动挂载项", "No boot entries to check").into());
    } else {
        parts.push(match loc {
            UiLocale::ZhCn => {
                format!("挂载核查 · {changed} 项有差异 · {unclear} 项待核实 · {inactive} 项未启用")
            }
            UiLocale::EnUs => format!(
                "Mount checks · {changed} differing · {unclear} unverified · {inactive} inactive"
            ),
        });
    }
    if report.skipped > 0 {
        parts.push(match loc {
            UiLocale::ZhCn => format!("已跳过 {} 条格式异常的记录", report.skipped),
            UiLocale::EnUs => format!("Invalid entries skipped · {}", report.skipped),
        });
    }
    if report.truncated {
        parts.push(tr(loc, "仅显示部分记录", "Partial list").into());
    }
    parts.join(" · ")
}

fn detail(entry: &FstabEntry, loc: UiLocale) -> String {
    let mut parts = Vec::new();
    if entry.status == Status::Ambiguous {
        parts.push(
            tr(
                loc,
                "同一位置有多条记录，无法确认当前使用哪一条",
                "Several entries share this location",
            )
            .into(),
        );
    }
    for diff in &entry.differences {
        parts.push(match diff {
            Diff::Source => tr(loc, "设备不同", "Different device").into(),
            Diff::FileSystem => tr(loc, "文件系统不同", "Different filesystem").into(),
            Diff::Subvolume => tr(loc, "子卷不符", "Subvolume differs").into(),
            Diff::Priority => tr(loc, "交换优先级不同", "Swap priority differs").into(),
            Diff::Option(name) => format!("{} {name}", tr(loc, "实际选项不符", "Option differs")),
        });
    }
    if entry.source_unverified {
        parts.push(tr(loc, "无法确认来源", "Source not verified").into());
    }
    let source = |text: &str| {
        if text == "…" {
            tr(loc, "来源已隐藏", "Source hidden").to_owned()
        } else {
            text.to_owned()
        }
    };
    parts.push(format!(
        "{} {} · {}",
        tr(loc, "配置", "Configured"),
        source(&entry.source),
        entry.fs_type
    ));
    if let (Some(device), Some(kind)) = (&entry.live_source, &entry.live_fs_type)
        && (device != &entry.source || kind != &entry.fs_type)
    {
        parts.push(format!(
            "{} {} · {kind}",
            tr(loc, "当前", "Live"),
            source(device)
        ));
    }
    if !entry.options.is_empty() {
        parts.push(entry.options.clone());
    }
    if entry.options_hidden {
        parts.push(tr(loc, "部分参数已隐藏", "Some settings hidden").into());
    }
    parts.join(" · ")
}

pub(super) fn populate(
    container: &gtk4::Box,
    note: &gtk4::Label,
    report: &FstabReport,
    loc: UiLocale,
) {
    clear_box_children(container);
    note.set_text(&summary(report, loc));
    let list = build_list();
    for entry in &report.entries {
        let title = if entry.fs_type.eq_ignore_ascii_case("swap") {
            tr(loc, "交换空间", "Swap space")
        } else {
            &entry.mountpoint
        };
        let row = build_list_row(None, title, Some(&detail(entry, loc)), false);
        row.root.add_css_class("compact");
        row.title.add_css_class("nd-user-content");
        if let Some(s) = row.subtitle {
            s.add_css_class("nd-user-content");
        }
        let pill = gtk4::Label::new(None);
        let (kind, label) = badge(entry.status, loc);
        set_badge_state(&pill, kind, label);
        row.trailing.append(&pill);
        list.append(&row.root);
    }
    if !report.entries.is_empty() {
        container.append(&list);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_sys::parse_fstab_with_live_mounts;

    fn fixture() -> FstabReport {
        FstabReport {
            available: true,
            entries: parse_fstab_with_live_mounts(
                "//user:private@remote/share /data cifs username=private,noexec\n/dev/a /home ext4 defaults\n",
                "//user:private@remote/share /data cifs rw\n/dev/b /home btrfs rw\n",
                None,
            ),
            ..Default::default()
        }
    }

    #[test]
    fn label_and_tooltip_copy_explains_differences_in_each_language_without_secrets() {
        let report = fixture();
        for loc in UiLocale::ALL {
            let labels = report
                .entries
                .iter()
                .map(|r| detail(r, loc))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                labels.contains("noexec") && labels.contains("/dev/a") && labels.contains("/dev/b")
            );
            assert!(!labels.contains("private") && !labels.contains("remote"));
            assert!(summary(&report, loc).contains('2'));
            assert_ne!(summary(&report, loc), summary(&FstabReport::default(), loc));
            assert_eq!(labels.contains("设备不同"), loc == UiLocale::ZhCn);
            assert_eq!(labels.contains("Different device"), loc == UiLocale::EnUs);
        }
    }

    #[test]
    fn mount_disclosure_updates_without_growing_the_page() {
        crate::run_on_adw_test_thread(|| {
            for loc in UiLocale::ALL {
                let container = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
                let note = gtk4::Label::new(None);
                populate(&container, &note, &fixture(), loc);
                let width = container.measure(gtk4::Orientation::Horizontal, -1).0;
                assert!(width <= 728);
                eprintln!("FSTAB_GTK_COMPLETED {loc:?} min={width}");
                assert!(container.first_child().is_some());
                populate(&container, &note, &FstabReport::default(), loc);
                assert!(container.first_child().is_none());
            }
        });
    }
}
