//! Render a bounded page of the in-memory hosts draft. Locked aliases
//! remain visible and unchanged. Every callback rechecks the current page
//! generation so a removed widget cannot act on its old row index.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::CustomHostEntry;
use std::rc::Rc;

use super::super::hosts_card::format_hosts_count_badges;
use super::Editor;
use crate::domains::{clear_box_children, configure_ellipsize, set_pointer};

pub(super) const PAGE_SIZE: usize = 16;

impl Editor {
    pub(super) fn render(self: &Rc<Self>) {
        let Some(container) = self.ui.list.upgrade() else {
            return;
        };
        let epoch = self.rows_epoch.get().wrapping_add(1);
        self.rows_epoch.set(epoch);
        self.sync_actions();
        clear_box_children(&container);
        let source = self.source.borrow();
        let rows = self.draft.borrow();
        let loc = self.loc;
        let (managed, external) = source.as_ref().map_or_else(
            || ("—".to_owned(), "—".to_owned()),
            |source| format_hosts_count_badges(rows.len(), source.external_count(), loc),
        );
        if let Some(label) = self.ui.custom.upgrade() {
            label.set_text(&managed);
        }
        if let Some(label) = self.ui.preserved.upgrade() {
            label.set_text(&external);
        }
        if rows.is_empty() {
            let message = if self.runtime.read_only_mode {
                tr(loc, "只读预览模式", "Read-only preview")
            } else if source.is_none() {
                tr(
                    loc,
                    "无法安全编辑映射。请查看下方提示。",
                    "These entries cannot be edited safely. See the message below.",
                )
            } else {
                tr(
                    loc,
                    "暂无自定义映射。可展开下方编辑区添加。",
                    "No custom entries. Expand the editor below to add one.",
                )
            };
            let caption = gtk4::Label::builder()
                .label(message)
                .xalign(0.)
                .wrap(true)
                .build();
            caption.add_css_class("nd-caption");
            container.append(&caption);
            return;
        }
        let pages = rows.len().div_ceil(PAGE_SIZE);
        let page = self.page.get().min(pages.saturating_sub(1));
        self.page.set(page);
        for (index, row) in rows
            .iter()
            .enumerate()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
        {
            let locked = source.as_ref().is_none_or(|doc| doc.protected(row));
            container.append(&self.row(index, row, locked, epoch));
        }
        if pages > 1 {
            let pager = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            pager.set_halign(gtk4::Align::Center);
            for (target, label, enabled) in [
                (
                    page.saturating_sub(1),
                    tr(loc, "上一页", "Previous"),
                    page > 0,
                ),
                (page + 1, tr(loc, "下一页", "Next"), page + 1 < pages),
            ] {
                let button = gtk4::Button::with_label(label);
                button.set_sensitive(enabled);
                button.add_css_class("nd-pill-btn");
                set_pointer(&button);
                let weak = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(state) = weak
                        .upgrade()
                        .filter(|s| s.ready() && s.rows_epoch.get() == epoch)
                        && enabled
                    {
                        state.page.set(target);
                        state.render();
                    }
                });
                pager.append(&button);
                if target <= page {
                    pager.append(&gtk4::Label::new(Some(&format!("{} / {pages}", page + 1))));
                }
            }
            container.append(&pager);
        }
    }

    fn row(
        self: &Rc<Self>,
        index: usize,
        entry: &CustomHostEntry,
        locked: bool,
        epoch: u64,
    ) -> gtk4::Box {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        let ip = gtk4::Label::new(Some(&entry.ip));
        ip.set_css_classes(&[
            "nd-badge",
            "nd-badge-accent",
            "nd-tabular",
            "nd-user-content",
        ]);
        ip.set_valign(gtk4::Align::Center);
        configure_ellipsize(&ip, 22);
        ip.set_tooltip_text(Some(&entry.ip));
        row.append(&ip);

        let text = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        text.set_hexpand(true);
        let names = entry.hostnames.join("  ");
        let title = gtk4::Label::builder().label(&names).xalign(0.).build();
        title.set_css_classes(&["nd-row-title", "nd-user-content"]);
        title.set_tooltip_text(Some(&names));
        configure_ellipsize(&title, 46);
        text.append(&title);
        if let Some(comment) = &entry.comment {
            let note = gtk4::Label::builder().label(comment).xalign(0.).build();
            note.set_css_classes(&["nd-caption", "nd-user-content"]);
            note.set_tooltip_text(Some(comment));
            configure_ellipsize(&note, 44);
            text.append(&note);
        }
        if locked {
            let note = gtk4::Label::builder()
                .label(tr(
                    self.loc,
                    "与系统名称重合，原样保留",
                    "System name protected",
                ))
                .wrap(true)
                .xalign(0.)
                .build();
            note.add_css_class("nd-caption");
            text.append(&note);
        }
        row.append(&text);
        if !locked {
            for (label, style, remove) in [
                (tr(self.loc, "编辑", "Edit"), "nd-pill-btn", false),
                (tr(self.loc, "移除", "Remove"), "nd-action-danger", true),
            ] {
                let button = gtk4::Button::with_label(label);
                button.add_css_class(style);
                button.set_valign(gtk4::Align::Center);
                button.set_sensitive(self.ready());
                button.update_property(&[gtk4::accessible::Property::Description(&names)]);
                set_pointer(&button);
                let weak = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(state) = weak.upgrade().filter(|s| s.rows_epoch.get() == epoch) {
                        state.edit_row(index, remove);
                    }
                });
                row.append(&button);
            }
        }
        row
    }
}
