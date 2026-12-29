//! Passive bounded hidraw enumeration. Only the canonical system scan can
//! issue an in-memory control target. Alternate roots are for diagnostics
//! and fixtures, and never open device nodes or produce live identities.

use std::fs;
use std::path::{Path, PathBuf};

use super::target::{ControlTarget, NodeStamp};
use crate::descriptor::parse_report_descriptor;
use crate::error::RgbError;
use crate::hidraw::HID_MAX_DESCRIPTOR_SIZE;

use super::classify::classify_device;
use super::sysfs::{
    MAX_SYSFS_UEVENT_BYTES, inspect_permissions, parse_hid_id, parse_phys_input_index,
    parse_uevent, read_hex_u8, read_sysfs_bytes_bounded, read_trimmed,
};
use super::types::{HidrawDeviceInfo, KnownDriver};

/// Discover and inspect all `/sys/class/hidraw/hidraw*` devices strictly read-only.
pub fn probe_hidraw_devices() -> Result<Vec<HidrawDeviceInfo>, RgbError> {
    discover(Path::new("/sys/class/hidraw"), Path::new("/dev"), true)
}

/// Alternate roots never issue a control target, including when called with
/// real paths. The former ioctl option is retained for API compatibility but
/// cannot open devices. Passive discovery has no I/O mode switch.
pub fn probe_hidraw_devices_from(
    sysfs_root: &Path,
    dev_root: &Path,
    _query_readonly_ioctl: bool,
) -> Result<Vec<HidrawDeviceInfo>, RgbError> {
    discover(sysfs_root, dev_root, false)
}

fn discover(
    sysfs_root: &Path,
    dev_root: &Path,
    live: bool,
) -> Result<Vec<HidrawDeviceInfo>, RgbError> {
    if !sysfs_root.try_exists()? {
        return Ok(Vec::new());
    }

    let mut entries: Vec<(u32, String, PathBuf)> = Vec::new();
    // A truncated scan might show one candidate where multiple controls
    // exist. Treat enumeration failures and excess entries as indeterminate.
    for (index, entry) in fs::read_dir(sysfs_root)?.enumerate() {
        if index >= 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "hidraw discovery exceeded 1024 entries",
            )
            .into());
        }
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(sort_key) = name
            .strip_prefix("hidraw")
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if name != format!("hidraw{sort_key}") {
            continue;
        }
        entries.push((sort_key, name, entry.path()));
    }
    entries.sort_by_key(|(idx, _, _)| *idx);

    let mut devices = Vec::with_capacity(entries.len());
    for (_, name, sysfs_path) in entries {
        devices.push(inspect_single_hidraw(&name, &sysfs_path, dev_root, live));
    }

    Ok(devices)
}

/// Non-interactive callers cannot disambiguate multiple matching devices.
/// Never silently route a command to the first node or skip a blocked one.
pub(super) fn unique_device(
    devices: Vec<HidrawDeviceInfo>,
    driver: KnownDriver,
) -> Result<HidrawDeviceInfo, RgbError> {
    let mut candidates = devices
        .into_iter()
        .filter(|device| device.driver == driver && device.is_control_interface);
    let only = candidates
        .next()
        .ok_or_else(|| RgbError::DeviceNotFound(driver.display_name().into()))?;
    if candidates.next().is_some() || only.control.is_none() {
        return Err(RgbError::DeviceNotFound(
            "Unverified or ambiguous control interface".into(),
        ));
    }
    Ok(only)
}

pub fn find_razer_control_device() -> Result<HidrawDeviceInfo, RgbError> {
    unique_device(
        probe_hidraw_devices()?,
        KnownDriver::RazerDeathAdderV3HyperSpeed,
    )
}

pub(super) fn inspect_single_hidraw(
    hidraw_name: &str,
    sysfs_path: &Path,
    dev_root: &Path,
    live: bool,
) -> HidrawDeviceInfo {
    let dev_path = dev_root.join(hidraw_name);
    let before = live
        .then(|| NodeStamp::read(sysfs_path, &dev_path))
        .flatten();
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

    // Passive classification is advisory. Device-node checks are performed separately.
    let (driver, is_control_interface, notes) = classify_device(
        vendor_id,
        product_id,
        interface_number,
        report_descriptor.as_ref(),
        &permissions,
    );

    let mut device = HidrawDeviceInfo {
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
        ioctl_info: None,
        control: None,
        report_descriptor,
        driver,
        is_control_interface,
        notes,
    };
    if let Some(before) = before {
        device.control = ControlTarget::issue(&device, before);
    }
    device
}
