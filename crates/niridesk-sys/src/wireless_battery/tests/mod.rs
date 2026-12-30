//! Unit and read-only fixture tests for `niridesk_sys::wireless_battery`.
//!
//! Never sends hidraw writes, mutates `/etc`, or invokes `pkexec`.

mod format_and_edges;
mod hid_and_upower;
