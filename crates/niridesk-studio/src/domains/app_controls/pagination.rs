//! Pagination for applications, login entries and packages, independent of search ranking.
//! Always filter the entire model first. Bound GTK row construction even for one-letter
//! searches and clamp the current page if a refresh or uninstall shortened the list.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::make_pill_button;

const PAGE_SIZE: usize = 64;

fn page_window(page: usize, total: usize) -> Range<usize> {
    let last = total.saturating_sub(1) / PAGE_SIZE;
    let start = page.min(last) * PAGE_SIZE;
    start..start.saturating_add(PAGE_SIZE).min(total)
}

pub(crate) struct BrowserPager {
    page: Cell<usize>,
    prev: glib::WeakRef<gtk4::Button>,
    next: glib::WeakRef<gtk4::Button>,
    scroller: glib::WeakRef<gtk4::ScrolledWindow>,
}

impl BrowserPager {
    pub(crate) fn new(bar: &gtk4::Box, scroller: &gtk4::ScrolledWindow, loc: UiLocale) -> Rc<Self> {
        let prev = make_pill_button(tr(loc, "上一页", "Previous"), false);
        let next = make_pill_button(tr(loc, "下一页", "Next"), false);
        bar.append(&prev);
        bar.append(&next);
        Rc::new(Self {
            page: Cell::new(0),
            prev: prev.downgrade(),
            next: next.downgrade(),
            scroller: scroller.downgrade(),
        })
    }

    pub(crate) fn connect(self: &Rc<Self>, render: &Rc<dyn Fn()>) {
        for (button, forward) in [(&self.prev, false), (&self.next, true)] {
            let Some(button) = button.upgrade() else {
                continue;
            };
            let pager = self.clone();
            let render = render.clone();
            button.connect_clicked(move |_| {
                let page = pager.page.get();
                pager.jump(if forward {
                    page.saturating_add(1)
                } else {
                    page.saturating_sub(1)
                });
                render();
            });
        }
    }

    pub(crate) fn jump(&self, page: usize) {
        self.page.set(page);
        if let Some(scroller) = self.scroller.upgrade() {
            let adjust = scroller.vadjustment();
            adjust.set_value(adjust.lower());
        }
    }

    pub(crate) fn window(&self, total: usize) -> Range<usize> {
        let page = page_window(self.page.get(), total);
        if page.start / PAGE_SIZE != self.page.get() {
            self.jump(page.start / PAGE_SIZE);
        }
        for (button, active) in [(&self.prev, page.start > 0), (&self.next, page.end < total)] {
            if let Some(button) = button.upgrade() {
                button.set_visible(total > PAGE_SIZE);
                button.set_sensitive(active);
            }
        }
        page
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_match_is_reachable_once_with_bounded_rows() {
        for n in [
            0,
            1,
            PAGE_SIZE - 1,
            PAGE_SIZE,
            PAGE_SIZE + 1,
            PAGE_SIZE * 2,
            20_000,
        ] {
            let all = (0..n.div_ceil(PAGE_SIZE)).flat_map(|p| {
                let page = page_window(p, n);
                assert!(page.len() <= PAGE_SIZE);
                page
            });
            assert!(all.eq(0..n));
        }
    }

    #[test]
    fn disposing_last_row_never_strands_an_empty_page() {
        assert_eq!(page_window(1, PAGE_SIZE + 1), PAGE_SIZE..PAGE_SIZE + 1);
        assert_eq!(page_window(1, PAGE_SIZE), 0..PAGE_SIZE);
        assert_eq!(page_window(usize::MAX, 0), 0..0);
        assert_eq!(page_window(usize::MAX, usize::MAX).end, usize::MAX);
    }
}
