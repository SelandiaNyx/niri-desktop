//! Route the shared installed-software card to one browser page. Reuse
//! its existing tab buttons so pagination, selection, and keyboard focus
//! agree. Keep weak handles only. No launcher, service or file is opened.

use super::DomainCoordinator;
use crate::runtime::applications::AppPick;
use crate::search_jump::InstalledSection;
use gtk4::prelude::*;
use niridesk_ipc::StudioTab;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

#[derive(Default)]
pub(super) struct Browser {
    apps: glib::WeakRef<gtk4::Button>,
    login: glib::WeakRef<gtk4::Button>,
    packages: glib::WeakRef<gtk4::Button>,
    search: glib::WeakRef<gtk4::SearchEntry>,
    exact: RefCell<Weak<RefCell<Option<AppPick>>>>,
}

impl Browser {
    pub(super) fn clear(&self) {
        self.apps.set(None);
        self.login.set(None);
        self.packages.set(None);
        self.search.set(None);
        self.exact.take();
    }
}

impl DomainCoordinator {
    pub(crate) fn bind_installed_browser(
        &self,
        apps: &gtk4::Button,
        login: &gtk4::Button,
        packages: &gtk4::Button,
        search: &gtk4::SearchEntry,
    ) -> Rc<RefCell<Option<AppPick>>> {
        let browser = &self.installed_jump;
        browser.apps.set(Some(apps));
        browser.login.set(Some(login));
        browser.packages.set(Some(packages));
        browser.search.set(Some(search));
        // Only this exact widget can clear its identity filter. An old
        // page finishing a rebuild cannot unpin the new page’s selection.
        let exact = Rc::new(RefCell::new(None));
        browser.exact.replace(Rc::downgrade(&exact));
        let filter = exact.clone();
        search.connect_changed(move |_| {
            filter.take();
        });
        exact
    }

    /// A library jump must leave any filter previously entered for another
    /// section behind. Never reuse these handles after a page goes away.
    pub(crate) fn select_installed_section(&self, section: InstalledSection) -> bool {
        self.select_browser(section, None)
    }

    pub(crate) fn select_installed_app(&self, app: AppPick) -> bool {
        self.select_browser(InstalledSection::Apps, Some(app))
    }

    fn select_browser(&self, section: InstalledSection, app: Option<AppPick>) -> bool {
        if *self.active_tab.borrow() != StudioTab::PackagesSecurity
            || app.as_ref().is_some_and(|a| !a.current())
        {
            return false;
        }
        let browser = &self.installed_jump;
        let tab = match section {
            InstalledSection::Apps => &browser.apps,
            InstalledSection::Login => &browser.login,
            InstalledSection::Packages => &browser.packages,
        };
        let (Some(tab), Some(search)) = (tab.upgrade(), browser.search.upgrade()) else {
            return false;
        };
        if !tab.is_mapped() || !tab.is_sensitive() || !search.is_mapped() {
            return false;
        }
        let Some(exact) = browser.exact.borrow().upgrade() else {
            return false;
        };
        let id = app.as_ref().map_or("", AppPick::id);
        search.set_text(id);
        // A change handler can refresh the catalog synchronously. The
        // browser will also check this identity on every later render.
        if search.text().as_str() != id || app.as_ref().is_some_and(|a| !a.current()) {
            return false;
        }
        exact.replace(app);
        tab.emit_clicked();
        // Keeping an editable focused also preserves this view when initial
        // background data arrives while the user starts typing an app name.
        let _ = search.grab_focus();
        true
    }
}
