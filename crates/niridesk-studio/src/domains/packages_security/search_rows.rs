//! Single search delay for installed applications, the curated store and
//! Android launchers. The entry owns every signal. Only the result container
//! is shielded while editing, so page-specific busy and permission checks on
//! child buttons survive each replacement. Unmapping cancels our idle, and
//! native delayed notifications on hidden pages cannot rebuild the list.

use gtk4::prelude::*;
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Default)]
pub(super) struct Rendered {
    text: Rc<RefCell<Option<glib::GString>>>,
    pending: Rc<RefCell<Option<glib::SourceId>>>,
}

impl Rendered {
    pub(super) fn matches(&self, entry: &gtk4::SearchEntry) -> bool {
        self.text.borrow().as_ref() == Some(&entry.text())
    }

    pub(super) fn complete(
        &self,
        text: glib::GString,
        entry: &gtk4::SearchEntry,
        results: &impl IsA<gtk4::Widget>,
    ) {
        if entry.text() == text {
            self.text.replace(Some(text));
            results.set_sensitive(true);
        }
    }

    fn cancel(&self) {
        if let Some(id) = self.pending.take() {
            id.remove();
        }
    }

    fn flush(&self, entry: &gtk4::SearchEntry, refresh: &Rc<dyn Fn()>) {
        if entry.is_mapped() && !self.matches(entry) {
            refresh();
        }
    }

    fn defer(&self, entry: &gtk4::SearchEntry, refresh: &Rc<dyn Fn()>) {
        if !entry.is_mapped() || self.matches(entry) || self.pending.borrow().is_some() {
            return;
        }
        // Both mapping a newly revealed search box during a render and
        // replacing text via delete/insert can produce transient states.
        // One idle turn coalesces them without another search delay.
        let (done, weak, refresh) = (self.clone(), entry.downgrade(), refresh.clone());
        self.pending
            .replace(Some(glib::idle_add_local_once(move || {
                done.pending.take();
                if let Some(entry) = weak.upgrade() {
                    done.flush(&entry, &refresh);
                }
            })));
    }

    pub(super) fn bind(
        &self,
        entry: &gtk4::SearchEntry,
        results: &impl IsA<gtk4::Widget>,
        refresh: Rc<dyn Fn()>,
        retire: impl Fn() + 'static,
    ) {
        let (done, weak) = (self.clone(), results.as_ref().downgrade());
        entry.connect_changed(move |entry| {
            if !done.matches(entry) {
                // A synchronous clear from set_text may be followed by
                // insertion. Let the native delay handle that final text.
                if !entry.text().is_empty() {
                    done.cancel();
                }
                done.text.take();
                if let Some(results) = weak.upgrade() {
                    results.set_sensitive(false);
                }
                retire();
            }
        });
        {
            let (done, refresh) = (self.clone(), refresh.clone());
            entry.connect_search_changed(move |entry| {
                if entry.text().is_empty() {
                    done.defer(entry, &refresh);
                } else {
                    done.cancel();
                    done.flush(entry, &refresh);
                }
            });
        }
        {
            let (done, refresh) = (self.clone(), refresh.clone());
            entry.connect_activate(move |entry| {
                done.cancel();
                done.flush(entry, &refresh);
            });
        }
        let done = self.clone();
        entry.connect_map(move |entry| done.defer(entry, &refresh));
        let done = self.clone();
        entry.connect_unmap(move |_| done.cancel());
        let done = self.clone();
        entry.connect_destroy(move |_| done.cancel());
    }
}

#[cfg(test)]
mod tests;
