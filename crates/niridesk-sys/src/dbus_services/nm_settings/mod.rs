//! NetworkManager D-Bus client. Device and profile discovery is separate
//! from explicit activation. DNS uses a unique owner, selected device and
//! profile identity, and independent applied and stored versions.

pub mod dns;
mod access;
pub mod profiles;
mod probe;
mod types_and_encode;

#[cfg(test)]
mod tests;

pub use probe::probe_nm_devices_dbus;
