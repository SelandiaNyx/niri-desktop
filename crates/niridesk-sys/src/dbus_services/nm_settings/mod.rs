//! Pure `zbus` async client for `org.freedesktop.NetworkManager` device telemetry, saved
//! connection governance, and live DNS profile updates (`Reapply` with `ActivateConnection`
//! fallback), replacing all `nmcli` subprocess text parsing.
//!
//! # Responsibilities
//! - `types_and_encode`: D-Bus constants, slug mappers, DNS wire encoders, UUID/name validators,
//!   and active-connection matching helper.
//! - `probe`: read-only device and saved connection enumeration over system D-Bus.
//! - `mutate`: validated DNS updates, active/autoconnect toggling, and safe inactive-only delete.
//!
//! # Safety & Invariants
//! - Strict timeouts on every D-Bus call; validates UUIDs and connection names upfront.
//! - Refuses to delete active NetworkManager connections (matching both UUID and object path).

mod mutate;
mod probe;
mod types_and_encode;

#[cfg(test)]
mod tests;

pub use mutate::{
    apply_nm_connection_dns_dbus, delete_nm_saved_connection_dbus, set_nm_connection_active_dbus,
    set_nm_connection_autoconnect_dbus,
};
pub use probe::{probe_nm_devices_dbus, probe_nm_saved_connections_dbus};
