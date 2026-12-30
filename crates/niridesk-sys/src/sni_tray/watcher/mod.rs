//! Native `StatusNotifierWatcher` (`org.kde.*` and `org.freedesktop.*`) D-Bus service
//! split into focused submodules for registry bounds, D-Bus interface glue, and daemon lifecycle.
//!
//! Publicly exports [`SniWatcherEvent`] and [`StatusNotifierWatcherHandle`].
//! Does NOT decode item pixmaps or manage GTK tray widgets.

mod dbus_ifaces;
mod handle;
mod ownership;
mod registry;

#[cfg(test)]
mod tests;

pub use handle::StatusNotifierWatcherHandle;
pub use registry::SniWatcherEvent;
