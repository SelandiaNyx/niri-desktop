//! Resolve the currently selected store package without scanning on tile
//! creation. Keep package lookup and the chooser read-only. Opening the shared
//! application editor never invokes the launcher or changes the package.

mod chooser;
#[cfg(test)]
mod tests;

use std::{cell::Cell, rc::Rc};

use gtk4::{glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DesktopAppEntry,
    app_store_and_netsec::repo_upgrade::{PackageError, PackageLaunchers},
};

use super::super::{
    installed_autostart::open_controls,
    shared::{AppControlShared, DomainSyncHooks},
};
use crate::domains::{DomainCoordinator, app_controls::Controls, make_pill_button};
use crate::runtime::StudioRuntime;

#[derive(Clone)]
struct Tile {
    package: String,
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    shared: AppControlShared,
    hooks: DomainSyncHooks,
    loc: UiLocale,
    anchor: glib::WeakRef<gtk4::Button>,
    active: Rc<Cell<Option<u64>>>,
}

struct Lookup {
    tile: Tile,
    generation: u64,
    ticket: u64,
}

enum Outcome {
    Open(Box<DesktopAppEntry>),
    List(PackageLaunchers),
}

/// A cold or filtered library can omit a launcher. A different entry under
/// the exact ID would reuse the same editable record and must be refreshed.
fn conflicts_with_catalog(app: &DesktopAppEntry, catalog: &[DesktopAppEntry]) -> bool {
    catalog
        .iter()
        .any(|other| other.desktop_id == app.desktop_id && other != app)
}

pub(super) fn button(
    package: &str,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Button {
    let caption = tr(loc, "管理", "Manage");
    let button = make_pill_button(caption, false);
    button.set_tooltip_text(Some(tr(
        loc,
        "查看应用控制或软件包详情",
        "View application controls or package details",
    )));
    let active = Rc::new(Cell::new(None));
    let tile = Tile {
        package: package.to_owned(),
        runtime: runtime.clone(),
        coord: coord.clone(),
        shared: shared.clone(),
        hooks: hooks.clone(),
        loc,
        anchor: button.downgrade(),
        active: active.clone(),
    };
    button.connect_unmap(move |anchor| {
        // A tab can be mapped again before a pending worker finishes.
        if active.take().is_some() {
            anchor.set_label(caption);
            anchor.set_sensitive(true);
        }
    });
    button.connect_clicked(move |anchor| {
        if !anchor.is_mapped() || !anchor.is_sensitive() {
            return;
        }
        let ticket = tile.shared.scans.begin_store_lookup();
        tile.active.set(Some(ticket));
        let request = Lookup {
            tile: tile.clone(),
            generation: tile.coord.generation(),
            ticket,
        };
        let package = tile.package.clone();
        request.query(async move {
            let list = PackageLaunchers::inspect(&package).await?;
            // A skipped sibling may be the intended application. Make the
            // choice explicit even when only one visible sibling remains.
            if list.is_unambiguous() {
                return list.resolve(0).await.map(Box::new).map(Outcome::Open);
            }
            Ok(Outcome::List(list))
        });
    });
    button
}

impl Lookup {
    fn current(&self) -> bool {
        self.tile.active.get() == Some(self.ticket)
            && self.tile.shared.scans.owns_store_lookup(self.ticket)
            && self.tile.coord.generation() == self.generation
    }

    fn query(self, worker: impl Future<Output = Result<Outcome, PackageError>> + Send + 'static) {
        let Some(anchor) = self.tile.anchor.upgrade() else {
            return;
        };
        if !self.current() || !anchor.is_mapped() {
            return;
        }
        // Keep progress on this tile. A filtered card or a hidden tab must
        // never leave a delayed global notice on an unrelated screen.
        anchor.set_sensitive(false);
        anchor.set_label(tr(self.tile.loc, "核对中", "Checking"));
        let coord = self.tile.coord.clone();
        let runtime = self.tile.runtime.clone();
        coord.spawn_scoped(&runtime, worker, move |result| {
            let Some(anchor) = self.tile.anchor.upgrade() else {
                return;
            };
            // Restore only this button's own request. A different tile or a
            // manifest refresh can supersede it without removing the button.
            if self.tile.active.get() != Some(self.ticket) {
                return;
            }
            anchor.set_label(tr(self.tile.loc, "管理", "Manage"));
            anchor.set_sensitive(true);
            if !self.current() || !anchor.is_mapped() {
                return;
            }
            let tile = &self.tile;
            let result = match result {
                Ok(Outcome::Open(ref app))
                    if conflicts_with_catalog(app, &tile.shared.library.apps.borrow()) =>
                {
                    Err(PackageError::Changed)
                }
                other => other,
            };
            match result {
                Ok(Outcome::Open(app)) => open_controls(
                    &anchor,
                    &Controls::new(&app, &tile.runtime, &tile.coord, tile.loc),
                    &tile.shared,
                    &tile.hooks,
                    &tile.coord,
                ),
                Ok(Outcome::List(list)) => chooser::show(&anchor, self, list),
                Err(PackageError::Changed) => tile.coord.toast(tr(
                    tile.loc,
                    "软件包或应用入口已变化，请刷新商店后重试",
                    "The package or launcher changed. Refresh the store and try again.",
                )),
                Err(_) => tile.coord.toast(tr(
                    tile.loc,
                    "无法核实此软件包的应用入口，请刷新商店后重试",
                    "Could not verify this package’s launchers. Refresh the store and try again.",
                )),
            }
        });
    }
}
