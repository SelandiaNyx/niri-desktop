//! The entry changes immediately but GTK delays search-changed. Revoke
//! the old rows synchronously, keep typing debounced, and flush the current
//! query before keyboard selection. A click on a retired row is never
//! redirected to a new row that happens to have the same numeric index.

use super::actions::JumpOverlayState;
use super::sanitize::sanitize_query_seed;
use super::view::OverlayWidgets;
use gtk4::prelude::*;
use std::rc::Rc;

pub(super) fn wire_activation_signals(
    widgets: &OverlayWidgets,
    state: &JumpOverlayState,
    repopulate: &Rc<dyn Fn(&str)>,
    execute_hit: &Rc<dyn Fn(usize)>,
) -> Rc<dyn Fn()> {
    let entry = &widgets.search_entry;
    let list = &widgets.results_list;
    {
        let rendered = Rc::clone(&state.rendered);
        let rows = Rc::clone(&state.current_hits);
        let list = list.downgrade();
        entry.connect_changed(move |entry| {
            // Clearing an entry can emit search-changed synchronously.
            // Do not retire the freshly rendered default choices.
            if rendered.borrow().as_deref() == Some(sanitize_query_seed(&entry.text()).as_str()) {
                return;
            }
            rendered.take();
            rows.borrow_mut().clear();
            if let Some(list) = list.upgrade() {
                list.unselect_all();
                list.set_sensitive(false);
            }
        });
    }
    let sync: Rc<dyn Fn()> = {
        let entry = entry.downgrade();
        let rendered = Rc::clone(&state.rendered);
        let refresh = Rc::clone(repopulate);
        Rc::new(move || {
            let Some(entry) = entry.upgrade().filter(|e| e.is_mapped()) else {
                return;
            };
            let query = sanitize_query_seed(&entry.text());
            if rendered.borrow().as_deref() != Some(query.as_str()) {
                refresh(&query);
            }
        })
    };
    {
        let sync = Rc::clone(&sync);
        entry.connect_search_changed(move |_| sync());
    }
    {
        let execute = Rc::clone(execute_hit);
        list.connect_row_activated(move |list, row| {
            if list.is_sensitive()
                && row.is_mapped()
                && row.is_activatable()
                && list.row_at_index(row.index()).as_ref() == Some(row)
                && let Ok(idx) = usize::try_from(row.index())
            {
                execute(idx);
            }
        });
    }
    {
        let sync = Rc::clone(&sync);
        let execute = Rc::clone(execute_hit);
        let list = list.downgrade();
        entry.connect_activate(move |_| {
            sync();
            if let Some(row) = list.upgrade().and_then(|list| list.selected_row())
                && let Ok(idx) = usize::try_from(row.index())
            {
                execute(idx);
            }
        });
    }
    sync
}
