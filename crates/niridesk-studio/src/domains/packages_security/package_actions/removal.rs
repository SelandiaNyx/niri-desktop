//! Native removal confirmation. Names and versions are plain text from the checked plan.
//! The UI can narrow a batch, never add targets. Closing or pressing Enter defaults to cancel.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopAppEntry, RemovalPlan};

use crate::domains::sanitize::sanitize_single_line;

use crate::i18n_helpers::format_bytes_compact;

fn review_text(count: usize, bytes: u64, batch: usize, total: usize, loc: UiLocale) -> String {
    let size = format_bytes_compact(bytes);
    let mut summary = match loc {
        UiLocale::ZhCn => format!("已选 {count} 个包，预计释放 {size}。"),
        UiLocale::EnUs => format!("Selected {count}. Estimated space freed is {size}."),
    };
    if batch < total {
        summary.push_str(&match loc {
            UiLocale::ZhCn => format!("本批显示 {batch} 个，共 {total} 个。"),
            UiLocale::EnUs => format!(" Showing {batch} of {total} in this batch."),
        });
    }
    summary.push_str(tr(
        loc,
        "\n仅卸载所选包，不会一并移除其他依赖。此操作无法直接撤销。",
        "\nOnly selected packages will be removed. Other dependencies stay installed. This action cannot be undone here.",
    ));
    summary
}

/// Match the exact packaged paths. A user override with the same file name must
/// never lend its title to an unrelated package during a destructive operation.
pub(super) fn launcher_labels(
    paths: &[PathBuf],
    apps: &[DesktopAppEntry],
    loc: UiLocale,
) -> Vec<String> {
    if paths.len() < 2 {
        return Vec::new();
    }
    let by_path: std::collections::HashMap<_, _> = apps
        .iter()
        .map(|app| (&app.desktop_path, app.localized_name(loc.as_code())))
        .collect();
    paths
        .iter()
        .map(|path| {
            let leaf = path.file_name().unwrap_or_default().to_string_lossy();
            let name = sanitize_single_line(&leaf, 255);
            match by_path.get(path).map(|s| sanitize_single_line(s, 128)) {
                Some(title) if !title.is_empty() => format!("{title} · {name}"),
                _ => name,
            }
        })
        .collect()
}

pub(super) fn choose(
    parent: &gtk4::Window,
    plan: RemovalPlan,
    launchers: &[String],
    total: usize,
    loc: UiLocale,
    on_confirm: impl FnOnce(RemovalPlan) + 'static,
) {
    let batch = plan.targets().len();
    let rows = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    if let Some((name, version)) = plan.replacement() {
        let prefix = tr(loc, "已安装替代包", "Replacement installed");
        let label = gtk4::Label::new(Some(&format!("{prefix} · {name} {version}")));
        label.add_css_class("nd-user-content");
        label.set_xalign(0.0);
        label.set_wrap(true);
        label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        label.set_max_width_chars(38);
        rows.append(&label);
    }
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .max_content_height(265)
        .propagate_natural_height(true)
        .child(&rows)
        .build();
    let dialog = libadwaita::AlertDialog::builder()
        .heading(tr(loc, "确认卸载清单", "Review removal"))
        .body(review_text(
            batch,
            plan.installed_bytes(),
            batch,
            total,
            loc,
        ))
        .extra_child(&scroller)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("remove", tr(loc, "授权卸载", "Uninstall"));
    dialog.set_response_appearance("remove", libadwaita::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let selection = Rc::new(RefCell::new(vec![true; batch]));
    let sizes: Rc<Vec<u64>> = Rc::new(plan.targets().iter().map(|t| t.installed_bytes).collect());
    for (i, target) in plan.targets().iter().enumerate() {
        let label = gtk4::Label::new(Some(&format!(
            "{}   {}   ·   {}",
            target.name,
            target.version,
            format_bytes_compact(target.installed_bytes),
        )));
        label.add_css_class("nd-user-content");
        label.set_xalign(0.0);
        label.set_wrap(true);
        label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        label.set_max_width_chars(38);
        if batch == 1 {
            label.set_selectable(true);
            rows.append(&label);
            continue;
        }
        let check = gtk4::CheckButton::new();
        check.set_child(Some(&label));
        check.set_active(true);
        let dialog_w = dialog.downgrade();
        let selected = Rc::clone(&selection);
        let sizes = Rc::clone(&sizes);
        check.connect_toggled(move |row| {
            let Some(dialog) = dialog_w.upgrade() else {
                return;
            };
            let mut selected = selected.borrow_mut();
            selected[i] = row.is_active();
            let count = selected.iter().filter(|v| **v).count();
            let bytes = selected
                .iter()
                .zip(sizes.iter())
                .filter_map(|(on, size)| on.then_some(size))
                .sum();
            drop(selected);
            dialog.set_response_enabled("remove", count > 0);
            dialog.set_body(&review_text(count, bytes, batch, total, loc));
        });
        rows.append(&check);
    }
    if !launchers.is_empty() {
        let heading = gtk4::Label::new(Some(tr(
            loc,
            "卸载这个软件包会一并移除以下应用入口",
            "Removing this package removes all these launchers",
        )));
        heading.set_xalign(0.0);
        heading.set_wrap(true);
        heading.set_max_width_chars(38);
        rows.append(&heading);
        let list = gtk4::Label::new(Some(&launchers.join("\n")));
        list.set_xalign(0.0);
        list.set_wrap(true);
        list.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        list.set_max_width_chars(38);
        list.set_selectable(true);
        list.add_css_class("nd-user-content");
        rows.append(&list);
    }
    dialog.choose(
        Some(parent),
        gtk4::gio::Cancellable::NONE,
        move |response| {
            if response == "remove"
                && let Ok(subset) = plan.keep_selected(&selection.borrow())
            {
                on_confirm(subset);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sibling_launchers_include_unindexed_names_with_no_format_controls() {
        let paths = [
            PathBuf::from("/usr/share/applications/viewer.desktop"),
            PathBuf::from("/usr/share/applications/\u{202e}editor.desktop"),
        ];
        assert!(launcher_labels(&paths[..1], &[], UiLocale::EnUs).is_empty());
        assert_eq!(
            launcher_labels(&paths, &[], UiLocale::ZhCn),
            ["viewer.desktop", "editor.desktop"]
        );
    }

    #[test]
    fn review_separates_selected_size_from_batch_limit_and_total() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let body = review_text(5, 1024 * 1024, 128, 210, loc);
            for fragment in ["5", "1.0MiB", "128", "210"] {
                assert!(body.contains(fragment));
            }
            let full = review_text(5, 1024 * 1024, 128, 128, loc);
            assert!(!full.contains("128"));
            assert_eq!(niridesk_design::contains_cjk(&body), loc == UiLocale::ZhCn);
        }
    }
}
