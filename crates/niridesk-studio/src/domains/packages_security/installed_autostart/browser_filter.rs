//! Keep an exact application result attached only to the selected cache
//! publication. The shared input lifecycle lives in search_rows.

use crate::runtime::applications::{AppPick, Library};
use gtk4::prelude::*;
use std::{cell::RefCell, rc::Rc};

/// A catalog refresh may keep the same filename but replace its owner.
/// Immediately retire the old app's controls, including on publications
/// originating outside the software page. Other lists keep their own hooks.
pub(super) fn watch_selection(
    library: &Library,
    search: &gtk4::SearchEntry,
    exact: Rc<RefCell<Option<AppPick>>>,
    render: &Rc<dyn Fn()>,
) {
    let render = Rc::downgrade(render);
    let update: Rc<dyn Fn()> = Rc::new(move || {
        if exact.borrow().is_some()
            && let Some(render) = render.upgrade()
        {
            render();
        }
    });
    library.picks_invalidated.observe(&update);
    let lifetime = RefCell::new(Some(update));
    search.connect_destroy(move |_| {
        lifetime.take();
    });
}
