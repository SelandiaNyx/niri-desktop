//! Short, opaque Stage tray IDs. Full bus names and paths stay in the Shell. Stage clips
//! strings at 128 characters, while two valid SNI object paths can share all 128. Never
//! recover a target by trimming a path, vector index, title or PID.

use std::sync::Arc;

use niridesk_ipc::stage::MAX_STAGE_RAIL_TRAY_ITEMS;
use niridesk_sys::{SniItemSnapshot, SniItemStatus};

use super::ShellModel;

#[cfg(test)]
mod tests;

/// The watcher assigns a new namespace off the GTK thread on each registration change.
/// This also separates Shell restarts even when a new bus recycles unique connection IDs.
#[derive(Clone)]
pub struct TrayPublication {
    pub(crate) scope: Arc<str>,
    pub(crate) items: Vec<SniItemSnapshot>,
}

impl TrayPublication {
    /// Build one Shell entry per complete unique owner and object path. The
    /// public watcher roster keeps all aliases. Coalesce only verified snapshots
    /// in the worker, after ownership checks and before GTK counts or routes them.
    pub(crate) fn new(scope: Arc<str>, snapshots: Vec<SniItemSnapshot>) -> Self {
        let mut items: Vec<SniItemSnapshot> = Vec::with_capacity(snapshots.len());
        let mut positions = std::collections::HashMap::with_capacity(snapshots.len());
        for item in snapshots {
            let position = positions
                .entry(item.registered_id.clone())
                .or_insert(items.len());
            if *position == items.len() {
                items.push(item);
            } else if item.bus_name.starts_with(':') {
                // Prefer an explicit direct registration. It survives a transfer
                // of a second, well-known name and remains pinned to this object.
                items[*position] = item;
            }
        }
        Self { scope, items }
    }
}

struct Route {
    key: String,
    address: String,
    bus_name: String,
    menu: Option<String>,
    item_is_menu: bool,
}

impl Route {
    fn matches(&self, item: &SniItemSnapshot) -> bool {
        self.address == item.registered_id
            && self.bus_name == item.bus_name
            && self.menu == item.menu_path
            && self.item_is_menu == item.item_is_menu
    }
}

#[derive(Default)]
pub(super) struct StageTrayRoutes {
    scope: Arc<str>,
    serial: u64,
    routes: Vec<Route>,
}

fn visible(items: &[SniItemSnapshot]) -> impl Iterator<Item = &SniItemSnapshot> {
    items
        .iter()
        .filter(|item| item.status != SniItemStatus::Passive)
        .take(MAX_STAGE_RAIL_TRAY_ITEMS)
}

impl StageTrayRoutes {
    fn refresh(&mut self, items: &[SniItemSnapshot]) {
        if self.scope.is_empty() {
            return;
        }
        // NewIcon and NewToolTip bursts usually leave every action unchanged.
        let mut current = visible(items);
        if self
            .routes
            .iter()
            .all(|route| current.next().is_some_and(|item| route.matches(item)))
            && current.next().is_none()
        {
            return;
        }
        let mut previous = std::mem::take(&mut self.routes);
        self.routes.reserve(MAX_STAGE_RAIL_TRAY_ITEMS);
        for item in visible(items) {
            // Keep an item's ID across cosmetic updates and reordering. Changing click
            // semantics, hiding and re-adding a row, or switching hosts retires it.
            if let Some(index) = previous.iter().position(|route| route.matches(item)) {
                self.routes.push(previous.swap_remove(index));
                continue;
            }
            let Some(serial) = self.serial.checked_add(1) else {
                break;
            };
            self.serial = serial;
            self.routes.push(Route {
                key: format!("sni-{}-{serial:016x}", self.scope),
                address: item.registered_id.clone(),
                bus_name: item.bus_name.clone(),
                menu: item.menu_path.clone(),
                item_is_menu: item.item_is_menu,
            });
        }
    }
}

impl ShellModel {
    pub(crate) fn publish_tray(&mut self, publication: TrayPublication) {
        self.tray_items = publication.items;
        if self.stage_tray.scope != publication.scope {
            self.stage_tray.scope = publication.scope;
            self.stage_tray.routes.clear();
        }
        self.stage_tray.refresh(&self.tray_items);
    }

    pub(crate) fn renew_stage_tray(&mut self) {
        self.stage_tray.routes.clear();
        self.stage_tray.refresh(&self.tray_items);
    }

    pub(crate) fn stage_tray_key(&self, item: &SniItemSnapshot) -> Option<&str> {
        self.stage_tray
            .routes
            .iter()
            .find(|route| route.matches(item))
            .map(|route| route.key.as_str())
    }

    pub(crate) fn stage_tray_item(&self, key: &str) -> Option<&SniItemSnapshot> {
        if !self.snapshot.rail_visible || !self.rail_layout.show_tray {
            return None;
        }
        let route = self
            .stage_tray
            .routes
            .iter()
            .find(|route| route.key == key)?;
        visible(&self.tray_items).find(|item| route.matches(item))
    }

    #[cfg(test)]
    pub(crate) fn prepare_test_tray(&mut self) -> &Self {
        self.stage_tray.scope = Arc::from("test");
        self.stage_tray.refresh(&self.tray_items);
        self
    }
}
