//! Window-local application library. Package and performance pages share the
//! installed catalog and the same committed preferences, including across locale
//! changes and page rebuilds. Only Seed is constructed off the GTK thread.
//! Process matching for control lives separately in niridesk_sys, never in the icon index.

mod portal;
mod quick;
mod record;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use niridesk_sys::{
    DesktopAppEntry, load_app_launch_profiles, load_cpu_affinity_prefs, load_gpu_app_routing_prefs,
};

use crate::domains::DesktopAppIndex;
pub(crate) use quick::AppPick;
pub(crate) use record::{AppRecord, Settings};

/// A renderer is owned by its widget. Store only weak handles and snapshot
/// them before emission so a callback may safely create or retire other rows.
#[derive(Default)]
pub(crate) struct Changes(RefCell<Vec<Weak<dyn Fn()>>>);

impl Changes {
    pub(crate) fn observe(&self, renderer: &Rc<dyn Fn()>) {
        let mut callbacks = self.0.borrow_mut();
        callbacks.retain(|r| r.strong_count() != 0);
        callbacks.push(Rc::downgrade(renderer));
    }

    pub(crate) fn emit(&self) {
        let live = self
            .0
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .collect::<Vec<_>>();
        for update in live {
            update();
        }
    }
}

/// Load just once on the startup worker. Do not put launch environment
/// variables in StudioInitialData, which unrelated pages clone for hydration.
#[derive(Default)]
pub(crate) struct Seed(HashMap<String, Settings>);

impl Seed {
    pub(crate) fn load(path: &Path) -> Self {
        let mut seed = Self::default();
        for (id, value) in load_gpu_app_routing_prefs(path) {
            seed.0.entry(id).or_default().gpu = value;
        }
        for (id, value) in load_cpu_affinity_prefs(path) {
            seed.0.entry(id).or_default().cpu = value;
        }
        for (id, value) in load_app_launch_profiles(path) {
            seed.0.entry(id).or_default().launch = value;
        }
        seed
    }

    pub(crate) fn attach(self) -> Library {
        let records = self
            .0
            .into_iter()
            .map(|(key, settings)| (key, Rc::new(AppRecord::new(settings))))
            .collect();
        Library {
            records: RefCell::new(records),
            ..Library::default()
        }
    }
}

#[derive(Default)]
pub(crate) struct Library {
    search_epoch: Cell<u64>,
    pub(crate) picks_invalidated: Changes,
    records: RefCell<HashMap<String, Rc<AppRecord>>>,
    pub(crate) apps: RefCell<Vec<DesktopAppEntry>>,
    // Workers may retain a read-only version while package updates publish
    // the next one. Copying every launcher on GTK for a live sample is costly.
    pub(crate) index: Rc<RefCell<Arc<DesktopAppIndex>>>,
    pub(crate) catalog_changed: Changes,
    revision: Cell<u64>,
}

impl Library {
    pub(crate) fn record(&self, id: &str) -> Rc<AppRecord> {
        if let Some(record) = self.records.borrow().get(id) {
            return record.clone();
        }
        self.records
            .borrow_mut()
            .entry(id.into())
            .or_default()
            .clone()
    }

    /// Filtering 20,000 launchers should not allocate 20,000 editable records.
    pub(crate) fn customized(&self, id: &str) -> bool {
        self.records
            .borrow()
            .get(id)
            .is_some_and(|r| r.customized())
    }

    pub(crate) fn start_scan(&self) -> u64 {
        let ticket = self.revision.get().wrapping_add(1);
        self.revision.set(ticket);
        self.invalidate_search();
        ticket
    }

    /// Startup hydration uses ticket zero. An explicit package refresh or a
    /// Flatpak uninstall may already have produced a more recent catalog.
    pub(crate) fn publish(
        &self,
        ticket: u64,
        apps: Vec<DesktopAppEntry>,
        index: DesktopAppIndex,
    ) -> bool {
        if ticket != self.revision.get() {
            return false;
        }
        *self.apps.borrow_mut() = apps;
        *self.index.borrow_mut() = Arc::new(index);
        self.invalidate_search();
        self.catalog_changed.emit();
        true
    }
}
