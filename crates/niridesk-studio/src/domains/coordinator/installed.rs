//! Route the shared installed-software card to one browser page. Reuse
//! its existing tab buttons so pagination, selection, and keyboard focus
//! agree. Keep weak handles only. No launcher, service or file is opened.

use super::DomainCoordinator;
use crate::search_jump::InstalledSection;
use gtk4::prelude::*;
use niridesk_ipc::StudioTab;

#[derive(Default)]
pub(super) struct Browser {
    apps: glib::WeakRef<gtk4::Button>,
    login: glib::WeakRef<gtk4::Button>,
    packages: glib::WeakRef<gtk4::Button>,
    search: glib::WeakRef<gtk4::SearchEntry>,
}

impl Browser {
    pub(super) fn clear(&self) {
        self.apps.set(None);
        self.login.set(None);
        self.packages.set(None);
        self.search.set(None);
    }
}

impl DomainCoordinator {
    pub(crate) fn bind_installed_browser(
        &self,
        apps: &gtk4::Button,
        login: &gtk4::Button,
        packages: &gtk4::Button,
        search: &gtk4::SearchEntry,
    ) {
        let browser = &self.installed_jump;
        browser.apps.set(Some(apps));
        browser.login.set(Some(login));
        browser.packages.set(Some(packages));
        browser.search.set(Some(search));
    }

    /// A library jump must leave any filter previously entered for another
    /// section behind. Never reuse these handles after a page goes away.
    pub(crate) fn select_installed_section(&self, section: InstalledSection) -> bool {
        if *self.active_tab.borrow() != StudioTab::PackagesSecurity {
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
        search.set_text("");
        tab.emit_clicked();
        // Keeping an editable focused also preserves this view when initial
        // background data arrives while the user starts typing an app name.
        let _ = search.grab_focus();
        true
    }
}
