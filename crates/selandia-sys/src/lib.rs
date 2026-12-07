//! System FFI & persistence foundation for Selandia Nyx:
//! - `pam`: Direct safe/raw FFI bindings to Linux-PAM 1.7.3 (`libpam.so`).
//! - `db`: SQLite 3.54 WAL persistence via `rusqlite`.
//! - `telemetry`: Zero-subprocess `/proc/self` RSS/FD monitoring and `zbus` 6.6 D-Bus names.

pub mod db;
pub mod pam;
pub mod telemetry;

pub use db::{ClipboardRow, StateStore, StoreError};
pub use pam::{PamError, strerror as pam_strerror, verify_user_password};
pub use telemetry::{ProcessHealth, dbus_names, parse_well_known_bus_name};
