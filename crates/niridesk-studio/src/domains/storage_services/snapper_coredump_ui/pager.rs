//! Page data are immutable and kept only by the current navigation buttons.
//! The page holds a weak parent so clearing either list releases every row,
//! even when the underlying status report contains thousands of changes.

use crate::domains::{clear_box_children, make_pill_button};
use gtk4::{glib::WeakRef, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use std::rc::Rc;

struct Page<T, F> {
    parent: WeakRef<gtk4::Box>,
    rows: Vec<T>,
    render: F,
    size: usize,
    loc: UiLocale,
}

impl<T: 'static, F: Fn(&T, &gtk4::Box) + 'static> Page<T, F> {
    fn show(self: &Rc<Self>, page: usize) {
        let Some(parent) = self.parent.upgrade() else {
            return;
        };
        clear_box_children(&parent);
        parent.set_visible(!self.rows.is_empty());
        for row in self.rows.iter().skip(page * self.size).take(self.size) {
            (self.render)(row, &parent);
        }
        let pages = self.rows.len().div_ceil(self.size);
        if pages <= 1 {
            return;
        }
        let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        footer.set_halign(gtk4::Align::Center);
        let prev = make_pill_button(tr(self.loc, "上一页", "Previous"), false);
        let next = make_pill_button(tr(self.loc, "下一页", "Next"), false);
        prev.set_sensitive(page > 0);
        next.set_sensitive(page + 1 < pages);
        let previous = self.clone();
        prev.connect_clicked(move |_| previous.show(page.saturating_sub(1)));
        let following = self.clone();
        next.connect_clicked(move |_| following.show((page + 1).min(pages - 1)));
        footer.append(&prev);
        footer.append(&gtk4::Label::new(Some(&format!("{} / {pages}", page + 1))));
        footer.append(&next);
        parent.append(&footer);
    }
}

pub(in crate::domains::storage_services) fn populate<T: 'static>(
    parent: &gtk4::Box,
    rows: Vec<T>,
    size: usize,
    loc: UiLocale,
    render: impl Fn(&T, &gtk4::Box) + 'static,
) {
    Rc::new(Page {
        parent: parent.downgrade(),
        rows,
        render,
        size: size.max(1),
        loc,
    })
    .show(0);
}
