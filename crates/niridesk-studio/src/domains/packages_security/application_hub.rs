//! Connect both application views to the same inventory and mutation hooks,
//! regardless of which page gets built first. A view owns a lease for its
//! lifetime. The coordinator stores a weak handle, cleared on generation
//! changes. Constructing the performance page never opens a package browser
//! or calls a package manager.

use gtk4::prelude::*;
use niridesk_sys::{detect_cpu_topology, scan_autostart_entries_for_locale};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use super::shared::{AppControlShared, DomainSyncHooks};
use crate::domains::DomainCoordinator;
use crate::domains::app_controls::{Controls, LaunchTools};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(in crate::domains) struct ApplicationHub {
    pub(super) shared: AppControlShared,
    pub(super) hooks: DomainSyncHooks,
}

impl ApplicationHub {
    pub(in crate::domains) fn attach(
        runtime: &StudioRuntime,
        initial: &StudioInitialData,
        coord: &DomainCoordinator,
        owner: &impl IsA<gtk4::Widget>,
    ) -> Rc<Self> {
        let prior = coord.applications.borrow().upgrade();
        let hub = prior.unwrap_or_else(|| {
            let hub = Rc::new(Self::new(runtime, initial, coord));
            coord.applications.replace(Rc::downgrade(&hub));
            hub
        });
        let lease = RefCell::new(Some(hub.clone()));
        owner.connect_destroy(move |_| {
            lease.take();
        });
        hub
    }

    fn new(
        runtime: &StudioRuntime,
        initial: &StudioInitialData,
        coord: &DomainCoordinator,
    ) -> Self {
        let need_cpu_probe = initial.cpu_topology.all_online_ids.is_empty();
        let shared = AppControlShared {
            scans: Rc::default(),
            tools: LaunchTools {
                gamemode: initial.gaming_sched.gamemoderun_available == Some(true),
                mangohud: initial.mangohud.installed,
            },
            library: runtime.applications.clone(),
            app_index: runtime.applications.index.clone(),
            installed_pkgs: Rc::new(RefCell::new(
                initial.arch_packages.installed_packages.clone(),
            )),
            orphan_pkgs: Rc::new(RefCell::new(initial.arch_packages.orphan_packages.clone())),
            autostart: Rc::default(),
            cpu_topo: Rc::new(RefCell::new(initial.cpu_topology.clone())),
            curated_entries: Rc::new(RefCell::new(Vec::new())),
            curated_loaded: Rc::new(Cell::new(false)),
            aur_helper: Rc::new(RefCell::new(initial.arch_packages.aur_helper.clone())),
        };
        let hooks = DomainSyncHooks::new();
        let loc = runtime.theme_state.borrow().locale;
        let generation = shared.autostart.start_scan();
        let login = shared.autostart.clone();
        let reload = hooks.clone();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || {
                    scan_autostart_entries_for_locale(loc.as_code())
                })
                .await
            },
            move |result| {
                if let Ok(entries) = result {
                    login.publish_scan(generation, entries);
                    reload.trigger_browser();
                }
            },
        );
        if need_cpu_probe {
            let topology = shared.cpu_topo.clone();
            let reload = hooks.clone();
            coord.spawn_scoped(
                runtime,
                async move { tokio::task::spawn_blocking(detect_cpu_topology).await },
                move |result| {
                    if let Ok(topo) = result {
                        *topology.borrow_mut() = topo;
                        reload.trigger_browser();
                    }
                },
            );
        }
        Self { shared, hooks }
    }

    pub(in crate::domains) fn button(
        &self,
        controls: &Rc<Controls>,
        coord: &DomainCoordinator,
    ) -> gtk4::Button {
        super::installed_autostart::manage_button(controls, &self.shared, &self.hooks, coord)
    }

    pub(in crate::domains) fn tools(&self) -> LaunchTools {
        self.shared.tools
    }
}
