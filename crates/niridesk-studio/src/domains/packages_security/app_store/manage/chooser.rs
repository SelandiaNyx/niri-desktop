//! Explicit per-launcher choice inside one installed package. The rows show
//! plain names and exact desktop IDs. No command line crosses this boundary.
//! A package without a usable launcher retains its normal uninstall control.

use std::{cell::Cell, rc::Rc};

use gtk4::prelude::*;
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::{Lookup, Outcome, PackageLaunchers};
use crate::domains::packages_security::installed_autostart::package_caption;

fn label(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-user-content");
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_max_width_chars(36);
    label
}

pub(super) fn details(loc: UiLocale, skipped: bool, summary: &str) -> libadwaita::AlertDialog {
    let text = if skipped {
        tr(
            loc,
            "此软件包的应用入口已隐藏、被覆盖或无法核实。仍可在商店查看卸载选项。",
            "The package’s launchers are hidden, overridden or could not be verified. Uninstall options remain in the store.",
        )
    } else {
        tr(
            loc,
            "此软件包没有桌面应用入口。仍可在商店查看卸载选项。",
            "This package has no desktop application launcher. Uninstall options remain in the store.",
        )
    };
    let dialog = libadwaita::AlertDialog::builder()
        .heading(tr(loc, "软件包详情", "Package details"))
        .body(text)
        .extra_child(&label(summary))
        .build();
    dialog.add_response("cancel", tr(loc, "返回商店", "Back to store"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}

pub(super) fn picker<'a>(
    loc: UiLocale,
    skipped: bool,
    labels: impl Iterator<Item = (&'a str, &'a str)>,
) -> (libadwaita::AlertDialog, Rc<Cell<Option<usize>>>) {
    let rows = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .max_content_height(265)
        .propagate_natural_height(true)
        .child(&rows)
        .build();
    let dialog = libadwaita::AlertDialog::builder()
        .heading(tr(loc, "选择要管理的应用", "Choose an application"))
        .body(if skipped {
            tr(
                loc,
                "仅列出可核实的入口。其他入口已隐藏、被覆盖或无法核实。",
                "Only verified launchers are listed. Others are hidden, overridden or could not be verified.",
            )
        } else {
            tr(
                loc,
                "此软件包包含多个应用入口。选择后可以查看设置。",
                "This package includes several launchers. Choose one to view its settings.",
            )
        })
        .extra_child(&scroller)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("manage", tr(loc, "管理", "Manage"));
    dialog.set_response_enabled("manage", false);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let mut first: Option<gtk4::CheckButton> = None;
    let selected = Rc::new(Cell::new(None));
    for (index, (name, id)) in labels.enumerate() {
        let row = gtk4::CheckButton::new();
        if let Some(first) = &first {
            row.set_group(Some(first));
        } else {
            first = Some(row.clone());
        }
        let caption = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        caption.append(&label(name));
        let id = label(id);
        id.add_css_class("nd-caption");
        caption.append(&id);
        row.set_child(Some(&caption));
        let selected = selected.clone();
        let weak = dialog.downgrade();
        row.connect_toggled(move |row| {
            if row.is_active() {
                selected.set(Some(index));
            } else if selected.get() == Some(index) {
                selected.set(None);
            }
            if let Some(dialog) = weak.upgrade() {
                dialog.set_response_enabled("manage", selected.get().is_some());
            }
        });
        rows.append(&row);
    }
    (dialog, selected)
}

pub(super) fn show(anchor: &gtk4::Button, request: Lookup, list: PackageLaunchers) {
    let tile = &request.tile;
    let labels = list.labels(tile.loc.is_zh());
    let skipped = list.skipped() > 0;
    if labels.len() == 0 {
        let summary = package_caption(&tile.package, &tile.shared.installed_pkgs.borrow());
        details(tile.loc, skipped, &summary).choose(
            Some(anchor),
            gtk4::gio::Cancellable::NONE,
            |_| {},
        );
        return;
    }
    let (dialog, selected) = picker(tile.loc, skipped, labels);
    dialog.choose(
        Some(anchor),
        gtk4::gio::Cancellable::NONE,
        move |response| {
            if response == "manage"
                && let Some(index) = selected.get()
            {
                request.query(
                    async move { list.resolve(index).await.map(Box::new).map(Outcome::Open) },
                );
            }
        },
    );
}
