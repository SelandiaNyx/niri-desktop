//! Bound GTK row creation on the task card, even after a broad search or
//! expanding every visible group. Page cursors store offsets in the current
//! snapshot, never processes, arguments, widgets or permission to act.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;

use super::{ProcessRowContext, card_shell::invoke_weak_slot};
use crate::domains::{clear_box_children, set_pointer};

pub const FLAT_ROWS: usize = 80;
pub const GROUP_ROWS: usize = 24;
const CHILD_ROWS: usize = 120;

/// Reserve a share even for currently collapsed groups. Lazy expansion can
/// then never exceed the budget without rebuilding the other groups.
pub fn child_capacity(expandable: usize) -> usize {
    (CHILD_ROWS / expandable.max(1)).clamp(1, 60)
}

#[derive(Default)]
pub struct ProcessPages {
    first: Cell<usize>,
    children: RefCell<HashMap<String, usize>>,
    revision: Cell<u64>,
    scroll_to_start: Cell<bool>,
}

#[derive(Clone, Copy)]
struct Page {
    first: usize,
    end: usize,
    size: usize,
    total: usize,
}

impl Page {
    fn new(item: usize, total: usize, size: usize) -> Self {
        let size = size.max(1);
        // A live refresh may remove the last page or change the child
        // capacity. Preserve the first visible rank as long as it exists.
        let first = item.min(total.saturating_sub(1)) / size * size;
        Self {
            first,
            end: first.saturating_add(size).min(total),
            size,
            total,
        }
    }

    fn range(self) -> Range<usize> {
        self.first..self.end
    }
}

impl ProcessPages {
    pub fn reset(&self) {
        self.first.set(0);
        self.children.borrow_mut().clear();
        self.scroll_to_start.set(true);
        self.invalidate();
    }

    fn invalidate(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
    }

    pub fn retain_groups(&self, keys: &HashSet<&str>) {
        self.children
            .borrow_mut()
            .retain(|key, _| keys.contains(key.as_str()));
    }

    pub fn top(
        self: &Rc<Self>,
        pager: &gtk4::Box,
        list: &gtk4::Box,
        total: usize,
        size: usize,
        ctx: &ProcessRowContext<'_>,
    ) -> Range<usize> {
        self.invalidate();
        let page = Page::new(self.first.get(), total, size);
        self.first.set(page.first);
        clear_box_children(pager);
        pager.set_visible(total > page.size);
        if total > page.size {
            self.navigation(pager, None, page, ctx);
        }
        // New pages and filters begin at the top. A periodic refresh of
        // the same list must never pull the reader away from a row.
        if self.scroll_to_start.replace(false)
            && let Some(scroller) = list
                .ancestor(gtk4::ScrolledWindow::static_type())
                .and_then(|w| w.downcast::<gtk4::ScrolledWindow>().ok())
        {
            let adjustment = scroller.vadjustment();
            adjustment.set_value(adjustment.lower());
        }
        page.range()
    }

    pub fn child(
        self: &Rc<Self>,
        container: &gtk4::Box,
        key: &str,
        total: usize,
        size: usize,
        direct_match: Option<usize>,
        ctx: &ProcessRowContext<'_>,
    ) -> Range<usize> {
        // Preserve tree order for a direct PID hit. Open its page until
        // the reader explicitly navigates to another part of this group.
        let item = self
            .children
            .borrow()
            .get(key)
            .copied()
            .or(direct_match)
            .unwrap_or(0);
        let page = Page::new(item, total, size);
        if let Some(offset) = self.children.borrow_mut().get_mut(key) {
            *offset = page.first;
        }
        if total > page.size {
            let pager = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
            pager.set_halign(gtk4::Align::Center);
            self.navigation(&pager, Some(key), page, ctx);
            container.append(&pager);
        }
        page.range()
    }

    fn navigation(
        self: &Rc<Self>,
        pager: &gtk4::Box,
        group: Option<&str>,
        page: Page,
        ctx: &ProcessRowContext<'_>,
    ) {
        let locale = ctx.locale;
        let revision = self.revision.get();
        let button = |icon: &str, label: &str, offset: Option<usize>| {
            let button = gtk4::Button::from_icon_name(icon);
            button.add_css_class("nd-proc-chevron");
            button.set_tooltip_text(Some(label));
            button.update_property(&[gtk4::accessible::Property::Label(label)]);
            button.set_sensitive(offset.is_some());
            if let Some(offset) = offset {
                set_pointer(&button);
                let state = Rc::downgrade(self);
                let key = group.map(str::to_owned);
                let render = ctx.render_slot.clone();
                button.connect_clicked(move |_| {
                    let Some(pages) = state.upgrade() else {
                        return;
                    };
                    // An old button can live past unmap or a live refresh.
                    // Never apply an offset computed for another snapshot.
                    if pages.revision.get() != revision {
                        return;
                    }
                    pages.invalidate();
                    if let Some(key) = &key {
                        pages.children.borrow_mut().insert(key.clone(), offset);
                    } else {
                        pages.first.set(offset);
                        pages.scroll_to_start.set(true);
                    }
                    invoke_weak_slot(&render);
                });
            }
            button
        };
        pager.append(&button(
            "go-previous-symbolic",
            tr(locale, "上一页", "Previous page"),
            page.first.checked_sub(page.size),
        ));
        let range = gtk4::Label::new(Some(&format!(
            "{}–{} / {}",
            page.first + 1,
            page.end,
            page.total
        )));
        range.add_css_class("nd-caption");
        range.add_css_class("nd-tabular");
        pager.append(&range);
        pager.append(&button(
            "go-next-symbolic",
            tr(locale, "下一页", "Next page"),
            (page.end < page.total).then_some(page.end),
        ));
    }

    #[cfg(test)]
    pub(super) fn first_offset(&self) -> &Cell<usize> {
        &self.first
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_keep_visible_rank_without_exceeding_the_snapshot_or_budget() {
        assert_eq!(Page::new(35, 0, 0).range(), 0..0);
        assert_eq!(Page::new(200, 117, 40).range(), 80..117);
        assert_eq!(Page::new(128, 192, 45).range(), 90..135);
        assert_eq!(
            Page::new(usize::MAX, usize::MAX, 2).range(),
            usize::MAX - 1..usize::MAX
        );
        for count in 0..=GROUP_ROWS {
            assert!(count * child_capacity(count) <= CHILD_ROWS);
        }
    }
}
