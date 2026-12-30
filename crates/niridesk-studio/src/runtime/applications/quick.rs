//! Bounded lookups into the library's existing name index. A selection is
//! local to one library publication. Do not retain desktop entries, launcher
//! paths, preferences or arguments in UI rows, even after a refresh.

use super::{Library, Rc, Weak};
use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopAppEntry, text_sanitize::sanitize_single_line};

#[derive(Clone)]
pub(crate) struct AppPick {
    source: Weak<Library>,
    epoch: u64,
    position: usize,
    id: String,
    pub(crate) title: String,
    pub(crate) exact: bool,
}

impl AppPick {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn current(&self) -> bool {
        self.source
            .upgrade()
            .is_some_and(|library| self.resolve(&library, &library.apps.borrow()).is_some())
    }

    pub(crate) fn resolve<'a>(
        &self,
        library: &Library,
        apps: &'a [DesktopAppEntry],
    ) -> Option<&'a DesktopAppEntry> {
        let source = self.source.upgrade()?;
        if !std::ptr::eq(source.as_ref(), library) || self.epoch != library.search_epoch.get() {
            return None;
        }
        apps.get(self.position)
            .filter(|app| app.desktop_id == self.id)
    }
}

impl Library {
    pub(crate) fn find_apps(self: &Rc<Self>, query: &str, loc: UiLocale) -> Vec<AppPick> {
        let apps = self.apps.borrow();
        self.index
            .borrow()
            .named_apps(&apps, query, 5)
            .into_iter()
            .filter_map(|(position, exact)| {
                let app = apps.get(position)?;
                let title = sanitize_single_line(app.localized_name(loc.as_code()), 96);
                Some(AppPick {
                    source: Rc::downgrade(self),
                    epoch: self.search_epoch.get(),
                    position,
                    id: app.desktop_id.clone(),
                    title: if title.is_empty() {
                        app.desktop_id.clone()
                    } else {
                        title
                    },
                    exact,
                })
            })
            .collect()
    }

    pub(super) fn invalidate_search(&self) {
        // A refresh in flight retires an old result immediately. Publishing
        // the new list retires results selected while that refresh was
        // pending, including a second publication with startup ticket zero.
        self.search_epoch
            .set(self.search_epoch.get().wrapping_add(1));
        self.picks_invalidated.emit();
    }
}
