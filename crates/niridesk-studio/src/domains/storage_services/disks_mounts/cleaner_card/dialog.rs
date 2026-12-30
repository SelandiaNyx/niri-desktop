//! Keep the approval and its checkbox state together. Only the current page
//! has GTK rows. The dialog shows escaped leaf names but no original paths.
//! Cancellation drops the held directory and all selections immediately.

use std::cell::RefCell;

use super::{Cell, CleanupReview, Rc, Request, Target, UiLocale, copy::confirmation, tr};
use crate::i18n_helpers::format_bytes_compact;
use libadwaita::prelude::*;

const PER_PAGE: usize = 6;

struct Choices {
    dialog: glib::WeakRef<libadwaita::AlertDialog>,
    list: glib::WeakRef<gtk4::Box>,
    counter: glib::WeakRef<gtk4::Label>,
    previous: glib::WeakRef<gtk4::Button>,
    next: glib::WeakRef<gtk4::Button>,
    page: Cell<usize>,
    loc: UiLocale,
    review: Rc<RefCell<Option<CleanupReview>>>,
}

impl Choices {
    fn update(&self) {
        let (Some(dialog), Some(counter)) = (self.dialog.upgrade(), self.counter.upgrade()) else {
            return;
        };
        let (selected, items) = {
            let borrow = self.review.borrow();
            let Some(plan) = borrow.as_ref() else { return };
            (plan.selected_items(), plan.summary().items)
        };
        let label = tr(self.loc, "已选 {n} / {total} 项", "Selected {n} of {total}")
            .replace("{n}", &selected.to_string())
            .replace("{total}", &items.to_string());
        let pages = items.div_ceil(PER_PAGE);
        let page = self.page.get();
        let page_label = if pages > 1 {
            tr(self.loc, " · 第 {n} / {pages} 页", " · Page {n} of {pages}")
                .replace("{n}", &(page + 1).to_string())
                .replace("{pages}", &pages.to_string())
        } else {
            String::new()
        };
        counter.set_label(&format!("{label}{page_label}"));
        dialog.set_response_enabled("confirm", selected != 0);
        if let Some(button) = self.previous.upgrade() {
            button.set_visible(pages > 1);
            button.set_sensitive(page != 0);
        }
        if let Some(button) = self.next.upgrade() {
            button.set_visible(pages > 1);
            button.set_sensitive(page + 1 < pages);
        }
    }

    fn render(self: &Rc<Self>, page: usize) {
        let Some(list) = self.list.upgrade() else {
            return;
        };
        let Some(total) = self.review.borrow().as_ref().map(|p| p.summary().items) else {
            return;
        };
        if page >= total.div_ceil(PER_PAGE) {
            return;
        }
        self.page.set(page);
        while let Some(child) = list.first_child() {
            list.remove(&child)
        }
        for index in page * PER_PAGE..((page + 1) * PER_PAGE).min(total) {
            let Some(item) = self
                .review
                .borrow()
                .as_ref()
                .and_then(|p| p.trash_entry(index))
            else {
                continue;
            };
            let button = gtk4::CheckButton::new();
            let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let name = gtk4::Label::new(Some(&item.name));
            name.add_css_class("nd-user-content");
            name.set_xalign(0.0);
            name.set_hexpand(true);
            name.set_max_width_chars(22);
            name.set_ellipsize(pango::EllipsizeMode::Middle);
            name.set_tooltip_text(Some(&item.name));
            let size = format_bytes_compact(item.bytes);
            let kind = if item.folder {
                tr(self.loc, "文件夹", "Folder")
            } else {
                tr(self.loc, "文件", "File")
            };
            let detail = gtk4::Label::new(Some(&format!("{kind} · {size}")));
            detail.add_css_class("nd-caption");
            line.append(&name);
            line.append(&detail);
            button.set_child(Some(&line));
            button.update_property(&[gtk4::accessible::Property::Label(&item.name)]);
            button.set_active(item.selected);
            let state = self.clone();
            // Capture the actual index, never a row offset or a label. No
            // RefCell borrow may survive a callback into GTK.
            button.connect_toggled(move |btn| {
                let ok = state
                    .review
                    .borrow_mut()
                    .as_mut()
                    .is_some_and(|p| p.select_trash(index, btn.is_active()).is_ok());
                if ok {
                    state.update()
                }
            });
            list.append(&button);
        }
        self.update();
    }
}

fn controls(
    dialog: &libadwaita::AlertDialog,
    loc: UiLocale,
    review: Rc<RefCell<Option<CleanupReview>>>,
) {
    let pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let all = gtk4::Button::with_label(tr(loc, "全选", "Select all"));
    let none = gtk4::Button::with_label(tr(loc, "取消全选", "Clear selection"));
    let previous = gtk4::Button::from_icon_name("go-previous-symbolic");
    let next = gtk4::Button::from_icon_name("go-next-symbolic");
    previous.set_tooltip_text(Some(tr(loc, "上一页", "Previous page")));
    next.set_tooltip_text(Some(tr(loc, "下一页", "Next page")));
    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    toolbar.append(&all);
    toolbar.append(&none);
    toolbar.append(&spacer);
    toolbar.append(&previous);
    toolbar.append(&next);
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let counter = gtk4::Label::new(None);
    counter.add_css_class("nd-caption");
    pane.append(&toolbar);
    pane.append(&list);
    pane.append(&counter);
    dialog.set_extra_child(Some(&pane));
    let state = Rc::new(Choices {
        dialog: dialog.downgrade(),
        list: list.downgrade(),
        counter: counter.downgrade(),
        previous: previous.downgrade(),
        next: next.downgrade(),
        loc,
        page: Cell::new(0),
        review,
    });
    for (button, selected) in [(all, true), (none, false)] {
        let state = state.clone();
        button.connect_clicked(move |_| {
            if let Some(plan) = state.review.borrow_mut().as_mut() {
                plan.select_all_trash(selected);
            }
            state.render(state.page.get());
        });
    }
    for (button, forward) in [(previous, false), (next, true)] {
        let state = state.clone();
        button.connect_clicked(move |_| {
            let page = state.page.get();
            state.render(if forward {
                page + 1
            } else {
                page.saturating_sub(1)
            });
        });
    }
    state.render(0);
}

pub(super) fn present(
    request: Request,
    button: &gtk4::Button,
    review: CleanupReview,
    summary: &str,
) {
    let loc = request.row.loc;
    let (title, body) = confirmation(loc, request.row.target, summary);
    let dialog = libadwaita::AlertDialog::builder()
        .heading(title)
        .body(&body)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("confirm", tr(loc, "永久删除", "Delete permanently"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Destructive);
    let plan = Rc::new(RefCell::new(Some(review)));
    if request.row.target == Target::Trash {
        dialog.set_response_enabled("confirm", false);
        controls(&dialog, loc, plan.clone());
    }
    let pending = RefCell::new(Some(request));
    dialog.connect_response(None, move |_, response| {
        let (Some(request), Some(review)) = (pending.take(), plan.take()) else {
            return;
        };
        if response == "confirm" && review.selected_items() > 0 {
            request.apply(review);
        } else {
            request.row.message(tr(
                loc,
                "已取消，未删除任何内容。",
                "Canceled. Nothing was deleted.",
            ));
        }
    });
    dialog.present(Some(button));
}
