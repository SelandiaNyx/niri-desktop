//! Passive enumeration reads bounded sysfs attributes and /dev metadata.
//! Opening even a read-only hidraw descriptor can wake a suspended device.
//! Only explicitly requested operations pass through target::ControlTarget.

mod classify;
mod discover;
mod sysfs;
mod target;
mod types;

pub use target::ControlTarget;

#[cfg(test)]
mod tests;

pub use self::classify::classify_device;
pub use self::discover::{
    find_razer_control_device, probe_hidraw_devices, probe_hidraw_devices_from,
};
pub use self::sysfs::parse_hid_id;
pub use self::types::{
    AccessStatus, DevicePermissions, HidrawDeviceInfo, KnownDriver, MAXSUN_COMPANION_PID,
    MAXSUN_COMPANION_VID,
};
