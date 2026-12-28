//! Foreign package disclosure is always opt-in. Enumerate locally on a worker,
//! select a subset from that immutable snapshot and send only after confirmation.
//! Render at most one page of rows. Dismissal, navigation and read-only views send nothing.

use gtk4::prelude::*;
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ForeignInventory, ForeignSelection, probe_foreign_inventory};
use std::cell::RefCell;
use std::rc::Rc;

use crate::domains::app_controls::pagination::BrowserPager;
use crate::domains::{DomainCoordinator, clear_box_children, make_pill_button};
use crate::runtime::StudioRuntime;

pub(super) fn wire(
    button: &gtk4::Button,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    submit: Rc<dyn Fn(ForeignSelection)>,
) {
    if runtime.read_only_mode {
        button.set_sensitive(false);
        return;
    }
    let rt = runtime.clone();
    let coord = coord.clone();
    button.connect_clicked(move |btn| {
        let anchor = btn.downgrade();
        let coord_done = coord.clone();
        let submit = submit.clone();
        btn.set_sensitive(false);
        coord.spawn_scoped(&rt, probe_foreign_inventory(), move |result| {
            let Some(button) = anchor.upgrade() else {
                return;
            };
            button.set_sensitive(true);
            if !button.is_mapped() {
                return;
            }
            let inventory = match result {
                Err(_) => {
                    coord_done.toast(tr(
                        loc,
                        "无法读取本机外部软件包。",
                        "Could not read the local package list.",
                    ));
                    return;
                }
                Ok(inventory) if inventory.packages().is_empty() => {
                    coord_done.toast(tr(
                        loc,
                        "没有需要核验的外部包。",
                        "No foreign packages to review.",
                    ));
                    return;
                }
                Ok(inventory) => inventory,
            };
            let source = button.downgrade();
            let generation = coord_done.generation();
            choose(&button, inventory, loc, move |selected| {
                if coord_done.generation() == generation
                    && source.upgrade().is_some_and(|b| b.is_mapped())
                {
                    submit(selected);
                }
            });
        });
    });
}

fn choose(
    button: &gtk4::Button,
    inventory: ForeignInventory,
    loc: UiLocale,
    confirm: impl FnOnce(ForeignSelection) + 'static,
) {
    let names: Rc<Vec<_>> = Rc::new(
        inventory
            .packages()
            .iter()
            .map(|p| p.name.clone())
            .collect(),
    );
    let selected = Rc::new(RefCell::new(vec![false; names.len()]));
    let layout = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let all = make_pill_button(tr(loc, "全选", "Select all"), false);
    let none = make_pill_button(tr(loc, "清空", "Clear"), false);
    bar.append(&all);
    bar.append(&none);
    let rows = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .max_content_height(235)
        .propagate_natural_height(true)
        .child(&rows)
        .build();
    let pager = BrowserPager::new(&bar, &scroller, loc);
    layout.append(&bar);
    layout.append(&scroller);
    let dialog = libadwaita::AlertDialog::builder()
        .heading(tr(loc, "选择要在线核验的软件包", "Choose packages to check online"))
        .body(tr(
            loc,
            "仅向 aur.archlinux.org 查询勾选的包名和相关的替代包关键词。请排除私有软件包。不会上传版本或描述。",
            "Only selected names and related replacement searches go to aur.archlinux.org. Exclude private packages. Versions and descriptions stay local.",
        ))
        .extra_child(&layout)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("lookup", tr(loc, "在线核验", "Check online"));
    dialog.set_response_appearance("lookup", libadwaita::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let update = {
        let dialog = dialog.downgrade();
        let state = selected.clone();
        Rc::new(move || {
            let Some(dialog) = dialog.upgrade() else {
                return;
            };
            let state = state.borrow();
            let count = state.iter().filter(|c| **c).count();
            dialog.set_response_enabled("lookup", count > 0);
            let label = tr(loc, "在线核验", "Check online");
            dialog.set_response_label("lookup", &format!("{label} ({count}/{})", state.len()));
        })
    };
    let render: Rc<dyn Fn()> = {
        let rows = rows.downgrade();
        let pager = pager.clone();
        let selected = selected.clone();
        Rc::new(move || {
            let Some(rows) = rows.upgrade() else { return };
            clear_box_children(&rows);
            for index in pager.window(names.len()) {
                let label = gtk4::Label::new(Some(&names[index]));
                label.add_css_class("nd-user-content");
                label.set_xalign(0.0);
                label.set_wrap(true);
                label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
                label.set_max_width_chars(32);
                let check = gtk4::CheckButton::new();
                check.set_child(Some(&label));
                check.set_active(selected.borrow()[index]);
                let update = update.clone();
                let state = selected.clone();
                check.connect_toggled(move |btn| {
                    state.borrow_mut()[index] = btn.is_active();
                    update();
                });
                rows.append(&check);
            }
            update();
        })
    };
    for (control, value) in [(all, true), (none, false)] {
        let selected = selected.clone();
        let render = render.clone();
        control.connect_clicked(move |_| {
            selected.borrow_mut().fill(value);
            render();
        });
    }
    pager.connect(&render);
    render();
    dialog.choose(
        Some(button),
        gtk4::gio::Cancellable::NONE,
        move |response| {
            if response == "lookup"
                && let Some(subset) = inventory.select(&selected.borrow())
            {
                confirm(subset);
            }
        },
    );
}
