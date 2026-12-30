//! Search only the current task snapshot. Detach old controls synchronously
//! on GtkEditable changes, then render the latest text once on the main loop.
//! No sampling request is issued here. Unmap cancels queued work.

use std::rc::Rc;

use gtk4::prelude::*;

use super::state::{TaskCardState, WeakCardWidgets, clear_source_id, invoke_weak_slot};
use crate::domains::{DomainCoordinator, clear_box_children};

fn retire_rows(widgets: &WeakCardWidgets) {
    // A mismatched count or page control is misleading even when
    // the previous rows themselves are no longer clickable.
    if let Some(pager) = widgets.pager.upgrade() {
        clear_box_children(&pager);
        pager.set_visible(false);
    }
    if let Some(label) = widgets.count_lbl.upgrade() {
        label.set_text("");
        label.set_tooltip_text(None);
    }
    if let Some(list) = widgets.list_box.upgrade() {
        clear_box_children(&list);
    }
}

pub(super) fn wire_search(
    coord: &DomainCoordinator,
    state: &TaskCardState,
    entry: &gtk4::SearchEntry,
    widgets: &WeakCardWidgets,
) {
    let expected = coord.generation();
    let session = Rc::clone(&state.session);
    let coordinator = coord.clone();
    let render = state.render_procs_weak.clone();
    let entry_weak = entry.downgrade();
    let render_current = Rc::new(move || {
        if coordinator.generation() == expected
            && session.mapped.get()
            && entry_weak.upgrade().is_some_and(|w| w.is_mapped())
        {
            invoke_weak_slot(&render);
        }
    });

    // GTK already delays search-changed. Editable::changed runs in the
    // input event, before the user can act on a stale result. Multiple
    // edits in this dispatch need only one callback reading the final text.
    let idle = Rc::clone(&state.search_idle);
    let controls = widgets.clone();
    let session = Rc::clone(&state.session);
    let pages = Rc::clone(&state.pages);
    let update = Rc::clone(&render_current);
    entry.connect_changed(move |entry| {
        if !session.mapped.get() {
            return;
        }
        pages.reset();
        retire_rows(&controls);
        if !entry.is_mapped() || idle.borrow().is_some() {
            return;
        }
        let update = Rc::clone(&update);
        let slot = Rc::downgrade(&idle);
        let source = glib::idle_add_local_once(move || {
            if let Some(slot) = slot.upgrade() {
                slot.take();
                update();
            }
        });
        *idle.borrow_mut() = Some(source);
    });

    // If only this entry was hidden, the card still holds its snapshot.
    // Full-page remaps get a new snapshot through the card lifecycle.
    let session = Rc::clone(&state.session);
    entry.connect_map(move |_| {
        if !session.snapshot.borrow().entries.is_empty() {
            render_current();
        }
    });
    let cancel = Rc::clone(&state.search_idle);
    entry.connect_unmap(move |_| clear_source_id(&cancel));
    let cancel = Rc::clone(&state.search_idle);
    entry.connect_destroy(move |_| clear_source_id(&cancel));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_query_immediately_retires_its_previous_controls() {
        crate::run_on_adw_test_thread(|| {
            let entry = gtk4::SearchEntry::new();
            let list = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            let stale = gtk4::Button::new();
            list.append(&stale);
            let count = gtk4::Label::new(Some("42"));
            let pager = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
            let widgets = WeakCardWidgets::new(
                &entry,
                &list,
                &count,
                &pager,
                &gtk4::Button::new(),
                &gtk4::Label::new(None),
            );
            let coord = DomainCoordinator::new(
                libadwaita::ToastOverlay::new(),
                gtk4::Overlay::new(),
                niridesk_ipc::StudioTab::PerformanceGaming,
            );
            let state = TaskCardState::new();
            state.session.mapped.set(true);
            state.pages.first_offset().set(80);
            wire_search(&coord, &state, &entry, &widgets);
            entry.set_text("7316");
            assert!(stale.parent().is_none());
            assert!(list.first_child().is_none());
            assert!(count.text().is_empty());
            assert!(!pager.property::<bool>("visible"));
            assert_eq!(state.pages.first_offset().get(), 0);
            assert!(state.search_idle.borrow().is_none());
        });
    }
}
