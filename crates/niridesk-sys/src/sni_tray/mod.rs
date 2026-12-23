//! Native Freedesktop & KDE StatusNotifier (`StatusNotifierWatcher`, `StatusNotifierHost`,
//! `StatusNotifierItem`) and Canonical `com.canonical.dbusmenu` engine built on `zbus 6.6`.
//!
//! Does NOT render GTK tray button widgets (owned by `niridesk-shell`) or upload stage icons directly.
//! Safety invariant: bounded D-Bus and `/proc` byte reads; vanished PIDs degrade cleanly to `None`.

use std::pin::Pin;
use std::time::Duration;

use thiserror::Error;
use zbus::export::futures_core::Stream;

mod dbusmenu;
mod icon_decode;
mod item_proxy;
mod proc_identity;
mod watcher;

#[cfg(test)]
mod tests;

pub use dbusmenu::{
    DbusMenuClient, TrayMenuNode, TrayMenuToggleType, parse_dbusmenu_layout_owned,
    parse_dbusmenu_layout_variant, parse_dbusmenu_structure, strip_dbusmenu_mnemonic,
};
pub use icon_decode::{
    SniIconPixmap, SniServiceAddress, argb32_be_to_cairo_bgra8_premultiplied,
    argb32_be_to_rgba8_straight, parse_sni_service_registration, select_best_sni_pixmap,
    split_registered_sni_id,
};
pub use item_proxy::{
    SniItemCategory, SniItemClient, SniItemSnapshot, SniItemStatus, SniScrollOrientation,
    SniToolTip,
};
pub use proc_identity::resolve_process_name_from_proc_in;
pub use watcher::{SniWatcherEvent, StatusNotifierWatcherHandle};

pub const SNI_WATCHER_OBJECT_PATH: &str = "/StatusNotifierWatcher";
pub const SNI_WATCHER_KDE_BUS_NAME: &str = "org.kde.StatusNotifierWatcher";
pub const SNI_WATCHER_FDO_BUS_NAME: &str = "org.freedesktop.StatusNotifierWatcher";

pub const SNI_ITEM_KDE_INTERFACE: &str = "org.kde.StatusNotifierItem";
pub const SNI_ITEM_FDO_INTERFACE: &str = "org.freedesktop.StatusNotifierItem";
pub const SNI_DEFAULT_ITEM_OBJECT_PATH: &str = "/StatusNotifierItem";
pub const DBUSMENU_INTERFACE: &str = "com.canonical.dbusmenu";

pub(super) const MAX_MENU_RECURSION_DEPTH: usize = 16;
pub(super) const MAX_MENU_TOTAL_NODES: usize = 512;
pub(super) const MAX_PIXMAP_DIMENSION: i32 = 512;
pub(super) const MAX_PIXMAP_CANDIDATES: usize = 16;
pub(super) const OWNER_PID_QUERY_TIMEOUT: Duration = Duration::from_millis(250);
pub(super) const MAX_PROC_COMM_BYTES: u64 = 128;
pub(super) const MAX_PROC_CMDLINE_BYTES: u64 = 4096;
pub(super) const MAX_PROCESS_NAME_CHARS: usize = 64;

/// Requested `com.canonical.dbusmenu.GetLayout` property names.
pub const DBUSMENU_LAYOUT_PROPERTIES: &[&str] = &[
    "label",
    "enabled",
    "visible",
    "type",
    "toggle-type",
    "toggle-state",
    "children-display",
    "icon-name",
    "disposition",
];

#[derive(Debug, Error)]
pub enum SniError {
    #[error("SNI D-Bus error: {0}")]
    Zbus(#[from] zbus::Error),

    #[error("SNI standard D-Bus error: {0}")]
    Fdo(#[from] zbus::fdo::Error),

    #[error("invalid SNI item service address: {0}")]
    InvalidServiceAddress(String),

    #[error("malformed DBusMenu layout payload: {0}")]
    MalformedMenuLayout(String),
}

pub(super) async fn next_stream_item<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}
