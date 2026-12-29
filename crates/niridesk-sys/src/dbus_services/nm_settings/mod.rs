//! NetworkManager D-Bus client. Device and profile discovery is separate
//! from explicit activation. DNS uses a unique owner, selected device and
//! profile identity, and independent applied and stored versions.

pub mod dns;
mod mutate;
mod probe;
mod types_and_encode;

#[cfg(test)]
mod tests;

pub use mutate::{
    delete_nm_saved_connection_dbus, set_nm_connection_active_dbus,
    set_nm_connection_autoconnect_dbus,
};
pub use probe::{probe_nm_devices_dbus, probe_nm_saved_connections_dbus};
