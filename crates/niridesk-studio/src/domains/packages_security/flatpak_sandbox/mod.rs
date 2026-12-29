//! Native installed-app card under pkg-flatpak-sandbox. The toolbar owns
//! one controller. All other handlers and background callbacks use weak
//! references, and each new selection invalidates older async results.
//! The system backend owns all I/O, snapshot validation and deployment checks.

mod app_list;
mod card_build;
mod helpers;
mod inspector;
#[cfg(test)]
mod widget_tests;

use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;
use niridesk_ipc::UiLocale;
use niridesk_sys::{FlatpakAppInfo, FlatpakAppsReport, FlatpakReview};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub(in crate::domains::packages_security) use card_build::build_flatpak_sandbox_card;
#[cfg(test)]
pub(in crate::domains::packages_security) use helpers::{
    filter_flatpak_apps, flatpak_permission_meta, format_flatpak_count_badge,
    format_flatpak_scope_label,
};

struct View {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    sync: Rc<dyn Fn()>,
    epoch: Cell<u64>,
    busy: Cell<bool>,
    report: RefCell<FlatpakAppsReport>,
    selected: RefCell<Option<FlatpakAppInfo>>,
    review: RefCell<Option<Rc<FlatpakReview>>>,
    refresh: glib::WeakRef<gtk4::Button>,
    update: glib::WeakRef<gtk4::Button>,
    badge: glib::WeakRef<gtk4::Label>,
    message: glib::WeakRef<gtk4::Label>,
    install: glib::WeakRef<gtk4::Button>,
    split: glib::WeakRef<gtk4::Box>,
    search: glib::WeakRef<gtk4::SearchEntry>,
    list: glib::WeakRef<gtk4::Box>,
    inspector: glib::WeakRef<gtk4::Box>,
}

impl View {
    fn advance(&self) -> u64 {
        let epoch = self.epoch.get().saturating_add(1);
        self.epoch.set(epoch);
        epoch
    }
}
