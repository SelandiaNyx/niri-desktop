//! Reconcile all package views after a manual refresh or privileged operation.
//! A new request supersedes older snapshots, including the initial store probe.
//! Login entries have a separate generation because they can change independently.

use std::cell::Cell;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    probe_arch_packages, probe_curated_app_store, scan_autostart_entries_for_locale,
    scan_desktop_apps,
};

use super::shared::{AppControlShared, DomainSyncHooks, format_hero_pkg_badge};
use crate::domains::{DesktopAppIndex, DomainCoordinator};
use crate::runtime::StudioRuntime;

#[derive(Default)]
pub(super) struct CatalogScans {
    latest: Cell<u64>,
    store_lookup: Cell<u64>,
    clear_updates: Cell<bool>,
    mutation: Cell<bool>,
}

#[derive(Clone, Copy)]
enum Origin {
    Manual,
    Mutation { clear_updates: bool },
}

impl CatalogScans {
    /// Clicking a second tile supersedes an earlier lookup, even while the
    /// first is waiting for a package query. Neither click refreshes the store.
    pub(super) fn begin_store_lookup(&self) -> u64 {
        let next = self.store_lookup.get().wrapping_add(1);
        self.store_lookup.set(next);
        next
    }

    pub(super) fn owns_store_lookup(&self, ticket: u64) -> bool {
        self.store_lookup.get() == ticket
    }

    pub(super) fn current(&self) -> u64 {
        self.latest.get()
    }

    fn start(&self, origin: Origin) -> u64 {
        self.begin_store_lookup();
        if let Origin::Mutation { clear_updates } = origin {
            self.clear_updates
                .set(clear_updates || self.clear_updates.get());
            self.mutation.set(true);
        }
        self.latest.set(self.latest.get().wrapping_add(1));
        self.current()
    }

    fn finish(&self, generation: u64) -> Option<Origin> {
        if self.current() != generation {
            return None;
        }
        // A manual refresh can supersede a post-upgrade scan. It still needs to clear
        // the old updates badge and synchronize the tools affected by that upgrade.
        Some(if self.mutation.replace(false) {
            Origin::Mutation {
                clear_updates: self.clear_updates.replace(false),
            }
        } else {
            Origin::Manual
        })
    }
}

pub(super) fn wire_refresh(
    button: &gtk4::Button,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) {
    let (runtime, coord, shared, hooks) = (
        runtime.clone(),
        coord.clone(),
        shared.clone(),
        hooks.clone(),
    );
    button.connect_clicked(move |btn| {
        btn.set_sensitive(false);
        refresh(
            &runtime,
            &coord,
            &shared,
            &hooks,
            loc,
            Origin::Manual,
            Some(btn.downgrade()),
        );
    });
}

pub(in crate::domains::packages_security) fn sync_after_package_mutation(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
    clear_pending_updates: bool,
) {
    refresh(
        runtime,
        coord,
        shared,
        hooks,
        loc,
        Origin::Mutation {
            clear_updates: clear_pending_updates,
        },
        None,
    );
}

fn refresh(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
    origin: Origin,
    button: Option<glib::WeakRef<gtk4::Button>>,
) {
    let generation = shared.scans.start(origin);
    let apps_generation = shared.library.start_scan();
    let login_generation = shared.autostart.start_scan();
    let shared = shared.clone();
    let hooks = hooks.clone();
    let feedback = coord.clone();

    coord.spawn_scoped(
        runtime,
        async move {
            let (curated, apps, login, inventory) = tokio::join!(
                tokio::task::spawn_blocking(probe_curated_app_store),
                tokio::task::spawn_blocking(|| {
                    let apps = scan_desktop_apps();
                    let index = DesktopAppIndex::from_apps(&apps);
                    (apps, index)
                }),
                tokio::task::spawn_blocking(move || scan_autostart_entries_for_locale(
                    loc.as_code()
                )),
                probe_arch_packages(false),
            );
            (curated.ok(), apps.ok(), login.ok(), inventory)
        },
        move |(curated, apps, login, rep)| {
            // Even superseded refresh buttons become usable again. A detached button
            // cannot keep the page alive or suppress an otherwise valid inventory.
            if let Some(btn) = button.as_ref().and_then(glib::WeakRef::upgrade) {
                btn.set_sensitive(true);
            }
            let Some(effective) = shared.scans.finish(generation) else {
                return;
            };
            let incomplete = curated.is_none() || apps.is_none() || login.is_none();
            if let Some(entries) = login {
                shared.autostart.publish_scan(login_generation, entries);
            }
            if let Some(entries) = curated {
                *shared.curated_entries.borrow_mut() = entries;
            }
            shared.curated_loaded.set(true);
            if let Some((apps, index)) = apps {
                shared.library.publish(apps_generation, apps, index);
            }
            *shared.installed_pkgs.borrow_mut() = rep.installed_packages.clone();
            *shared.orphan_pkgs.borrow_mut() = rep.orphan_packages.clone();
            *shared.aur_helper.borrow_mut() = rep.aur_helper.clone();
            if let Some(badge) = hooks.hero_badge.upgrade() {
                badge.set_text(&format_hero_pkg_badge(rep.installed_count, loc));
            }

            hooks.trigger_store();
            hooks.trigger_repo();
            hooks.trigger_inventory(
                rep,
                matches!(
                    effective,
                    Origin::Mutation {
                        clear_updates: true
                    }
                ),
            );
            hooks.trigger_browser();
            if matches!(effective, Origin::Mutation { .. }) {
                hooks.trigger_ports_rules();
                hooks.trigger_aur_onboarding();
                hooks.trigger_deprecated_migration();
            }
            if incomplete {
                feedback.toast(tr(
                    loc,
                    "部分列表未能刷新，已保留原有内容。",
                    "Some lists could not refresh. Their previous entries were kept.",
                ));
            } else if button.is_some() {
                feedback.toast(tr(
                    loc,
                    "已刷新应用、自启项和软件包。",
                    "Refreshed apps, login entries and packages.",
                ));
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_choices_are_exclusive_and_never_start_or_consume_a_scan() {
        let scans = CatalogScans::default();
        let catalogue = scans.current();
        let first = scans.begin_store_lookup();
        let second = scans.begin_store_lookup();
        assert!(!scans.owns_store_lookup(first));
        assert!(scans.owns_store_lookup(second));
        assert_eq!(scans.current(), catalogue);
        let refresh = scans.start(Origin::Mutation {
            clear_updates: true,
        });
        assert!(!scans.owns_store_lookup(second));
        let third = scans.begin_store_lookup();
        assert!(matches!(
            scans.finish(refresh),
            Some(Origin::Mutation {
                clear_updates: true
            })
        ));
        assert!(scans.owns_store_lookup(third));
    }

    #[test]
    fn slow_probes_never_replace_a_newer_catalog_or_consume_upgrade_state() {
        let scans = CatalogScans::default();
        let startup = scans.current();
        let old = scans.start(Origin::Manual);
        let upgrade = scans.start(Origin::Mutation {
            clear_updates: true,
        });
        let later = scans.start(Origin::Manual);
        for stale in [startup, upgrade, old] {
            assert!(scans.finish(stale).is_none());
        }
        assert!(matches!(
            scans.finish(later),
            Some(Origin::Mutation {
                clear_updates: true
            })
        ));
        let newest = scans.start(Origin::Manual);
        assert!(matches!(scans.finish(newest), Some(Origin::Manual)));
    }
}
