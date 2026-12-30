//! Immutable, connection-bound SNI destinations shared by GTK and the async worker.
//! Never route a command directly to an arbitrary Stage string or a transferable bus name.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use niridesk_sys::{SniItemSnapshot, SniItemStatus};
use tokio::sync::Notify;

use super::ShellModel;

/// The watcher records a unique owner/path as the action address and retains the original
/// bus name for revalidation. Identity is independent of labels, icons and process IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayDestination {
    pub(crate) address: String,
    pub(crate) bus_name: String,
}

impl TrayDestination {
    pub(crate) fn lookup(model: &ShellModel, address: &str) -> Option<Self> {
        let item = visible_item(model, address)?;
        Some(Self {
            address: item.registered_id.clone(),
            bus_name: item.bus_name.clone(),
        })
    }
}

fn visible_item<'a>(model: &'a ShellModel, address: &str) -> Option<&'a SniItemSnapshot> {
    if !model.snapshot.rail_visible || !model.rail_layout.show_tray || !address.starts_with(':') {
        return None;
    }
    model
        .tray_items
        .iter()
        .find(|item| item.registered_id == address && item.status != SniItemStatus::Passive)
}

/// A fresh Arc allocation is the request ID. While a reply or a row closure holds that Arc,
/// its address cannot be reused for a later request, even for the same menu and anchor.
#[derive(Debug)]
pub struct TrayMenuRequest {
    pub(crate) target: TrayDestination,
    pub(crate) menu_path: Option<String>,
    pub(crate) xy: (i32, i32),
    pub(crate) stage: bool,
    stale: AtomicBool,
    wake: Notify,
}

impl TrayMenuRequest {
    pub(crate) fn new(
        target: TrayDestination,
        menu_path: Option<String>,
        xy: (i32, i32),
        stage: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            target,
            menu_path,
            xy,
            stage,
            stale: AtomicBool::new(false),
            wake: Notify::new(),
        })
    }

    pub(crate) fn matches(&self, model: &ShellModel, stage: bool) -> bool {
        self.stage == stage
            && !self.cancelled()
            && visible_item(model, &self.target.address).is_some_and(|item| {
                item.bus_name == self.target.bus_name && item.menu_path == self.menu_path
            })
    }

    pub(crate) fn cancel(&self) {
        self.stale.store(true, Ordering::Release);
        // At most one worker can own this request. A permit also covers cancellation just
        // before the worker starts waiting, and an old response cannot wake its successor.
        self.wake.notify_one();
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.stale.load(Ordering::Acquire)
    }

    pub(crate) async fn cancellation(&self) {
        if !self.cancelled() {
            self.wake.notified().await;
        }
    }
}
