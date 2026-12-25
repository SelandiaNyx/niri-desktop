//! 100% read-only Linux `/sys/class/hidraw` device discovery & permission inspection.
//!
//! Hardware Safety Iron Rule:
//! `probe` ONLY reads `/sys/class/hidraw/*/device/{uevent,report_descriptor}`, parent USB
//! sysfs attributes, `/dev/hidraw*` filesystem metadata/ACL, and safe `O_RDONLY` ioctls
//! (`HIDIOCGRAWINFO`, `HIDIOCGRDESCSIZE`, `HIDIOCGRAWNAME/PHYS/UNIQ`).
//! It NEVER opens a device for writing and NEVER transmits a single byte to hardware.
//!
//! Module layout:
//! - [`types`] — driver enum, permission state, and `HidrawDeviceInfo` record.
//! - [`classify`] — VID/PID, interface, and report descriptor signature matching.
//! - [`sysfs`] — bounded non-blocking sysfs readers, uevent/HID_ID parsing, Bidi sanitization,
//!   and POSIX ACL / `access(2)` permission checks.
//! - [`discover`] — directory enumeration and target device lookup helpers.

mod classify;
mod discover;
mod sysfs;
mod types;

#[cfg(test)]
mod tests;

pub use self::classify::classify_device;
pub use self::discover::{
    find_ene_ms_argb_device, find_razer_control_device, probe_hidraw_devices,
    probe_hidraw_devices_from,
};
pub use self::sysfs::parse_hid_id;
pub use self::types::{
    AccessStatus, DevicePermissions, HidrawDeviceInfo, KnownDriver, MAXSUN_COMPANION_PID,
    MAXSUN_COMPANION_VID,
};
