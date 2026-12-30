//! Bounded snapshot inventory. Each action captures its original row proof,
//! never a mutable index or metadata path. Deleted records have their own
//! view, making it harder to accidentally purge a recoverable snapshot.

use super::{
    View,
    card_build::label,
    helpers::{INITIAL_SNAPSHOT_CAP, localize_snapshot_title},
};
use crate::domains::{
    build_disclosure, build_list, clear_box_children, configure_ellipsize, make_pill_button,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{KdlBackup, KdlBackupIndex};
use std::rc::Rc;

fn timestamp(row: &KdlBackup) -> String {
    i64::try_from(row.meta().created_at_ms / 1000)
        .ok()
        .and_then(|seconds| glib::DateTime::from_unix_local(seconds).ok())
        .and_then(|time| time.format("%Y-%m-%d %H:%M:%S").ok())
        .map(|v| v.to_string())
        .unwrap_or_default()
}

pub(super) fn title(row: &KdlBackup, i: usize, l: UiLocale) -> String {
    if row.interrupted() {
        tr(l, "中断前的备份", "Interrupted restore").to_owned()
    } else if row.automatic() {
        tr(l, "恢复前的备份", "Before restore").to_owned()
    } else if row.scheduled() {
        tr(l, "计划快照", "Scheduled snapshot").to_owned()
    } else {
        localize_snapshot_title(row.meta(), i, l)
    }
}

pub(super) fn identity(row: &KdlBackup, l: UiLocale) -> String {
    let name = if row.automatic() || row.scheduled() || row.meta().label.is_empty() {
        title(row, 0, l)
    } else {
        row.meta().label.clone()
    };
    format!("{name}\n{} · {}", timestamp(row), row.meta().id)
}

impl View {
    fn row(self: &Rc<Self>, record: &KdlBackup, i: usize) -> gtk4::Box {
        let l = self.loc;
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        row.add_css_class("compact");
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);
        let name = title(record, i, l);
        let heading = gtk4::Label::new(Some(&name));
        heading.set_xalign(0.0);
        heading.add_css_class("nd-row-title");
        heading.add_css_class("nd-user-content");
        configure_ellipsize(&heading, 42);
        col.append(&heading);
        let count = record.meta().file_count;
        let stamp = timestamp(record);
        let detail = if l.is_zh() {
            format!("{stamp} · {count} 个文件")
        } else {
            format!("{stamp} · {count} files")
        };
        col.append(&label(&detail));
        if record.is_legacy() {
            col.append(&label(tr(
                l,
                "目录式快照，仅可查看",
                "Folder snapshot, view only",
            )));
        }
        if record.skipped_links() != 0 {
            let n = record.skipped_links();
            let text = if l.is_zh() {
                format!("已跳过 {n} 个链接")
            } else {
                format!("{n} links skipped")
            };
            col.append(&label(&text));
        }
        row.append(&col);
        let primary = if record.removed() {
            tr(l, "取回", "Recover")
        } else if record.automatic() {
            tr(l, "查看撤销", "Review undo")
        } else {
            tr(l, "查看", "Review")
        };
        let action = make_pill_button(primary, false);
        let suffix = format!("{primary} · {name} · {stamp}");
        action.update_property(&[gtk4::accessible::Property::Label(&suffix)]);
        action.set_sensitive(!record.removed() || !self.rt.read_only_mode);
        let view = self.clone();
        let backup = record.clone();
        action.connect_clicked(move |_| {
            if backup.removed() {
                view.change_archive(backup.clone(), false);
            } else {
                view.inspect(backup.clone());
            }
        });
        row.append(&action);
        if record.scheduled() && !record.removed() {
            let keep = make_pill_button(tr(l, "保留", "Keep"), false);
            keep.set_sensitive(!self.rt.read_only_mode);
            let help = tr(
                l,
                "转为手动快照，不再自动清理",
                "Keep indefinitely as a manual snapshot",
            );
            keep.set_tooltip_text(Some(help));
            let suffix = format!("{help} · {stamp}");
            keep.update_property(&[gtk4::accessible::Property::Label(&suffix)]);
            let view = self.clone();
            let backup = record.clone();
            keep.connect_clicked(move |_| view.keep(backup.clone()));
            row.append(&keep);
        }
        if !record.is_legacy() {
            let caption = if record.removed() {
                tr(l, "永久删除", "Erase")
            } else {
                tr(l, "删除", "Delete")
            };
            let delete = make_pill_button(caption, false);
            delete.set_sensitive(!self.rt.read_only_mode);
            let suffix = format!("{caption} · {name} · {stamp}");
            delete.update_property(&[gtk4::accessible::Property::Label(&suffix)]);
            let view = self.clone();
            let backup = record.clone();
            delete.connect_clicked(move |_| view.change_archive(backup.clone(), backup.removed()));
            row.append(&delete);
        }
        row
    }

    pub(super) fn render(self: &Rc<Self>, index: Rc<KdlBackupIndex>, deleted: bool, page: usize) {
        let Some(list) = self.list.upgrade() else {
            return;
        };
        let l = self.loc;
        clear_box_children(&list);
        let visible = index
            .entries
            .iter()
            .filter(|r| r.removed() == deleted)
            .collect::<Vec<_>>();
        let other = index.entries.len() - visible.len();
        if let Some(count) = self.count.upgrade() {
            count.set_text(&visible.len().to_string());
        }
        if !deleted && !index.factory_bundles.is_empty() {
            let details = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            details.append(&label(tr(l,
                "早期版本在重置前保存了这些文件。这里只显示清单，保留原件，不按旧路径恢复，也不参与自动清理。",
                "Saved before a reset by an earlier version. Only the inventory is shown. The original files are preserved, excluded from automatic cleanup and never restored to old paths.")));
            for (id, count) in &index.factory_bundles {
                let line = tr(l, "{id} · 清单内有 {n} 个文件", "{id} · {n} files listed")
                    .replace("{id}", id)
                    .replace("{n}", &count.to_string());
                details.append(&label(&line));
            }
            let total = index.factory_bundles.len().to_string();
            list.append(&build_disclosure(
                tr(l, "早期重置备份", "Earlier reset backups"),
                Some(&total),
                false,
                &details,
            ));
        }
        if index.unreadable > 0 || index.limited {
            let text = tr(
                l,
                "部分快照无法核实或超出读取上限，列表可能不完整。",
                "Some snapshots could not be verified or exceeded the read limit. This list may be incomplete.",
            );
            list.append(&label(text));
        }
        if deleted || other > 0 {
            let other_tab = if deleted {
                tr(l, "返回快照", "Back to snapshots").to_owned()
            } else {
                format!("{} ({other})", tr(l, "已删除", "Deleted"))
            };
            let action = make_pill_button(&other_tab, false);
            action.set_halign(gtk4::Align::Start);
            let view = self.clone();
            let copy = index.clone();
            action.connect_clicked(move |_| view.render(copy.clone(), !deleted, 0));
            list.append(&action);
        }
        if visible.is_empty() {
            list.append(&label(if deleted {
                tr(l, "没有已删除的快照。", "No deleted snapshots.")
            } else {
                tr(l, "暂无可查看的快照。", "No snapshots to review.")
            }));
            return;
        }
        let pages = visible.len().div_ceil(INITIAL_SNAPSHOT_CAP);
        let page = page.min(pages - 1);
        let records = build_list();
        for (i, item) in visible
            .iter()
            .enumerate()
            .skip(page * INITIAL_SNAPSHOT_CAP)
            .take(INITIAL_SNAPSHOT_CAP)
        {
            records.append(&self.row(item, i));
        }
        list.append(&records);
        if pages > 1 {
            let controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let current = gtk4::Label::new(Some(&format!("{} / {pages}", page + 1)));
            current.set_hexpand(true);
            for (text, next, enabled) in [
                (
                    tr(l, "上一页", "Previous"),
                    page.saturating_sub(1),
                    page > 0,
                ),
                (tr(l, "下一页", "Next"), page + 1, page + 1 < pages),
            ] {
                let button = make_pill_button(text, false);
                button.set_sensitive(enabled);
                let view = self.clone();
                let copy = index.clone();
                button.connect_clicked(move |_| view.render(copy.clone(), deleted, next));
                controls.append(&button);
                if current.parent().is_none() {
                    controls.append(&current);
                }
            }
            list.append(&controls);
        }
    }
}
