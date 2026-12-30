//! User-requested checks of managed files omitted by the snapshot tool.
//! The original report keeps its own count and pager. Attaching these controls
//! never inspects live or archived files, changes filters, or asks for access.

use super::{
    Rc, SnapperSnapshotRow, UiLocale, View, build_list_row, caption, clear_box_children,
    error_text, make_pill_button, recovery_hint, snapshot_helper_available, tr,
};
use gtk4::prelude::*;
use niridesk_sys::os_convergence::check_managed_snapshot_files;

fn sections(parent: &gtk4::Box, loc: UiLocale) -> (gtk4::Button, gtk4::Box, gtk4::Box) {
    let row = build_list_row(
        Some("document-properties-symbolic"),
        tr(loc, "清单外的配置", "Outside the list"),
        Some(tr(
            loc,
            "按当前权限直接比较可读取的受管文件，包括被快照工具过滤的文件。",
            "Compare readable managed files directly, including those hidden by snapshot filters.",
        )),
        false,
    );
    let button = make_pill_button(tr(loc, "核对受管文件", "Check managed files"), false);
    row.trailing.append(&button);
    let results = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let listed = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    parent.append(&row.root);
    parent.append(&results);
    parent.append(&listed);
    // The native report can be empty precisely when this action is needed.
    // The pager only controls its own box, never this shared parent.
    parent.set_visible(true);
    (button, results, listed)
}

fn summary(loc: UiLocale, checked: usize, additional: usize) -> String {
    if checked == 0 {
        return tr(
            loc,
            "清单外没有可安全核对的文件。仅比较两端都存在且可读取的配置。",
            "No additional files could be verified. Both copies must exist and be readable.",
        )
        .to_owned();
    }
    tr(
        loc,
        "已直接核对 {count} 项配置，另外发现 {extra} 项内容变化。",
        "Checked {count} directly. Found {extra} additional content changes.",
    )
    .replace("{count}", &checked.to_string())
    .replace("{extra}", &additional.to_string())
}

pub(super) fn attach(
    view: &Rc<View>,
    parent: &gtk4::Box,
    snapshot: SnapperSnapshotRow,
) -> gtk4::Box {
    let loc = view.loc;
    let (button, results, listed) = sections(parent, loc);
    let results = results.downgrade();
    let weak = Rc::downgrade(view);
    button.connect_clicked(move |button| {
        let Some(view) = weak.upgrade().filter(|v| v.active_diff_button(button)) else {
            return;
        };
        let Some(rows) = results.upgrade() else {
            return;
        };
        let Some(id) = view.begin(tr(loc, "正在直接核对受管文件…", "Checking managed files…"))
        else {
            return;
        };
        clear_box_children(&rows);
        let weak = Rc::downgrade(&view);
        let results = results.clone();
        let snap = snapshot.clone();
        let selected = snapshot.clone();
        view.coord.spawn_scoped(
            &view.runtime,
            async move {
                check_managed_snapshot_files(&selected)
                    .await
                    .map(|report| (report, snapshot_helper_available()))
            },
            move |result| {
                let Some(view) = weak.upgrade().filter(|v| v.finish(id)) else {
                    return;
                };
                let Some(rows) = results.upgrade().filter(|rows| {
                    view.diffs
                        .upgrade()
                        .is_some_and(|list| rows.is_ancestor(&list))
                }) else {
                    return;
                };
                match result {
                    Ok((report, helper)) => {
                        view.message(
                            recovery_hint(loc, helper, view.runtime.read_only_mode),
                            false,
                        );
                        rows.append(&caption(&summary(
                            loc,
                            report.checked(),
                            report.additional().len(),
                        )));
                        for change in report.additional() {
                            view.append_change(&rows, &snap, change, helper);
                        }
                    }
                    Err(e) => view.message(error_text(loc, &e), true),
                }
            },
        );
    });
    listed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_summary_is_localized_and_separates_unreadable_from_unchanged() {
        for loc in UiLocale::ALL {
            for (checked, additional) in [(0, 0), (2, 0), (3, 2)] {
                let text = summary(loc, checked, additional);
                assert_eq!(
                    niridesk_design::validate_single_language_copy(loc, &text),
                    Ok(())
                );
                assert!(!text.contains('{'));
            }
            assert_ne!(summary(loc, 0, 0), summary(loc, 2, 0));
        }
    }

    #[test]
    fn empty_native_pager_does_not_hide_the_explicit_check_or_keep_rows_alive() {
        crate::run_on_adw_test_thread(|| {
            for loc in UiLocale::ALL {
                let list = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                list.set_visible(false);
                let (button, results, native) = sections(&list, loc);
                super::super::pager::populate(&native, Vec::<()>::new(), 30, loc, |_, _| {});
                assert!(list.is_visible() && button.is_visible() && !native.is_visible());
                assert!(results.first_child().is_none());
                results.append(&caption(&summary(loc, 3, 2)));
                let min = list.measure(gtk4::Orientation::Horizontal, -1).0;
                eprintln!("managed files {loc:?} min={min}px");
                assert!((1..=480).contains(&min));
                let weak = button.downgrade();
                drop(button);
                clear_box_children(&list);
                assert!(weak.upgrade().is_none());
            }
        });
    }
}
