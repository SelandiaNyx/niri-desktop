//! Directory enumeration and target lookup over `/sys/class/hidraw/hidraw*`.
//!
//! Strictly read-only: queries `O_RDONLY` ioctls only when `query_readonly_ioctl` is enabled
//! and the current user has read permission on `/dev/hidraw*`. Missing sysfs roots return an
//! empty device list rather than failing.

use std::fs;
use std::path::{Path, PathBuf};

use crate::descriptor::parse_report_descriptor;
use crate::ene_argb::{ENE_MS_ARGB_PID, ENE_VID};
use crate::error::RgbError;
use crate::hidraw::{HID_MAX_DESCRIPTOR_SIZE, HidrawDevice};
use crate::razer::{
    RAZER_DA_V3_HYPERSPEED_WIRED_PID, RAZER_DA_V3_HYPERSPEED_WIRELESS_PID, RAZER_VID,
};

use super::classify::classify_device;
use super::sysfs::{
    MAX_SYSFS_UEVENT_BYTES, inspect_permissions, parse_hid_id, parse_phys_input_index,
    parse_uevent, read_hex_u8, read_sysfs_bytes_bounded, read_trimmed,
};
use super::types::{HidrawDeviceInfo, KnownDriver};

/// Discover and inspect all `/sys/class/hidraw/hidraw*` devices strictly read-only.
pub fn probe_hidraw_devices() -> Result<Vec<HidrawDeviceInfo>, RgbError> {
    probe_hidraw_devices_from(Path::new("/sys/class/hidraw"), Path::new("/dev"), true)
}

/// Discover hidraw devices from custom sysfs/dev roots (enables deterministic unit testing).
pub fn probe_hidraw_devices_from(
    sysfs_root: &Path,
    dev_root: &Path,
    query_readonly_ioctl: bool,
) -> Result<Vec<HidrawDeviceInfo>, RgbError> {
    if !sysfs_root.exists() {
        return Ok(Vec::new());
    }

    let mut entries: Vec<(u32, String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(sysfs_root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("hidraw") {
            continue;
        }
        let sort_key = name
            .strip_prefix("hidraw")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(u32::MAX);
        entries.push((sort_key, name, entry.path()));
    }
    entries.sort_by_key(|(idx, _, _)| *idx);

    let mut devices = Vec::with_capacity(entries.len());
    for (_, name, sysfs_path) in entries {
        devices.push(inspect_single_hidraw(
            &name,
            &sysfs_path,
            dev_root,
            query_readonly_ioctl,
        ));
    }

    Ok(devices)
}

/// Locate the ENE MS-ARGB (`0cf2:7750`) controller endpoint via read-only probe.
pub fn find_ene_ms_argb_device() -> Result<HidrawDeviceInfo, RgbError> {
    let devices = probe_hidraw_devices()?;
    devices
        .into_iter()
        .find(|d| d.driver == KnownDriver::EneMsArgb && d.is_control_interface)
        .ok_or_else(|| {
            RgbError::DeviceNotFound(format!(
                "ENE MS-ARGB ({ENE_VID:04x}:{ENE_MS_ARGB_PID:04x}) not found in /sys/class/hidraw"
            ))
        })
}

/// Locate the Razer DeathAdder V3 HyperSpeed (`1532:00c5` / `1532:00c4`) Feature Report control endpoint.
pub fn find_razer_control_device() -> Result<HidrawDeviceInfo, RgbError> {
    let devices = probe_hidraw_devices()?;
    devices
        .into_iter()
        .find(|d| d.driver == KnownDriver::RazerDeathAdderV3HyperSpeed && d.is_control_interface)
        .ok_or_else(|| {
            RgbError::DeviceNotFound(format!(
                "Razer DeathAdder V3 HyperSpeed control interface ({RAZER_VID:04x}:{RAZER_DA_V3_HYPERSPEED_WIRELESS_PID:04x} or {RAZER_DA_V3_HYPERSPEED_WIRED_PID:04x}) not found"
            ))
        })
}

fn inspect_single_hidraw(
    hidraw_name: &str,
    sysfs_path: &Path,
    dev_root: &Path,
    query_readonly_ioctl: bool,
) -> HidrawDeviceInfo {
    let dev_path = dev_root.join(hidraw_name);
    let device_dir = sysfs_path.join("device");

    let uevent_text = read_sysfs_bytes_bounded(&device_dir.join("uevent"), MAX_SYSFS_UEVENT_BYTES)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let uevent = parse_uevent(&uevent_text);

    let (bus_type, vendor_id, product_id) = uevent
        .hid_id
        .as_deref()
        .and_then(parse_hid_id)
        .unwrap_or((0, 0, 0));

    // Resolve parent USB interface (`device/..`) and parent USB device (`device/../..`).
    let canonical_dev = fs::canonicalize(&device_dir).ok();
    let usb_iface_dir = canonical_dev.as_deref().and_then(Path::parent);
    let usb_dev_dir = usb_iface_dir.and_then(Path::parent);

    let interface_number = usb_iface_dir
        .and_then(|d| read_hex_u8(&d.join("bInterfaceNumber")))
        .or_else(|| parse_phys_input_index(uevent.hid_phys.as_deref()));
    let interface_class = usb_iface_dir.and_then(|d| read_hex_u8(&d.join("bInterfaceClass")));
    let interface_subclass = usb_iface_dir.and_then(|d| read_hex_u8(&d.join("bInterfaceSubClass")));
    let interface_protocol = usb_iface_dir.and_then(|d| read_hex_u8(&d.join("bInterfaceProtocol")));

    let usb_manufacturer = usb_dev_dir.and_then(|d| read_trimmed(&d.join("manufacturer")));
    let usb_product = usb_dev_dir.and_then(|d| read_trimmed(&d.join("product")));

    let permissions = inspect_permissions(&dev_path);

    // Read-only report descriptor directly from sysfs (world-readable on Linux even for root-only /dev/hidraw*).
    let report_descriptor = read_sysfs_bytes_bounded(
        &device_dir.join("report_descriptor"),
        HID_MAX_DESCRIPTOR_SIZE as u64,
    )
    .and_then(|bytes| parse_report_descriptor(&bytes).ok());

    // Safe read-only ioctl verification ONLY when current user can open O_RDONLY.
    let ioctl_info = if query_readonly_ioctl && permissions.readable {
        HidrawDevice::open_read_only(&dev_path)
            .ok()
            .and_then(|h| h.query_read_only_info().ok())
    } else {
        None
    };

    let (driver, is_control_interface, notes) = classify_device(
        vendor_id,
        product_id,
        interface_number,
        report_descriptor.as_ref(),
        &permissions,
    );

    HidrawDeviceInfo {
        hidraw_name: hidraw_name.to_string(),
        dev_path,
        sysfs_path: sysfs_path.to_path_buf(),
        bus_type,
        vendor_id,
        product_id,
        vid_pid: format!("{vendor_id:04x}:{product_id:04x}"),
        kernel_driver: uevent.driver,
        hid_name: uevent.hid_name,
        hid_phys: uevent.hid_phys,
        hid_uniq: uevent.hid_uniq,
        modalias: uevent.modalias,
        usb_manufacturer,
        usb_product,
        interface_number,
        interface_class,
        interface_subclass,
        interface_protocol,
        permissions,
        ioctl_info,
        report_descriptor,
        driver,
        is_control_interface,
        notes,
    }
}
