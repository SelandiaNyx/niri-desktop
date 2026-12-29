//! Bind explicit hardware actions to the USB interface that was reviewed.
//! HID path numbers are reusable. We require a matching root-owned character
//! node, kernel device identity, USB parent, HID descriptor and open fd before
//! transmitting any command. This is hotplug protection, not device attestation.

use super::{
    HidrawDeviceInfo, KnownDriver,
    discover::inspect_single_hidraw,
    sysfs::{read_hex_u8, read_trimmed},
};
use crate::{
    descriptor::{ParsedReportDescriptor, parse_report_descriptor},
    error::RgbError,
    hidraw::{HidrawDevice, HidrawIoctlInfo},
};
use std::{
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
};

const BUS_USB: u16 = 3;

fn changed() -> RgbError {
    RgbError::DeviceNotFound(
        "Control target unavailable or changed. Refresh the device list.".into(),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Node {
    dev: u64,
    ino: u64,
    rdev: u64,
    ctime: (i64, i64),
}

impl Node {
    fn from_metadata(meta: &fs::Metadata) -> Option<Self> {
        if !meta.file_type().is_char_device() || meta.uid() != 0 {
            return None;
        }
        Some(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            rdev: meta.rdev(),
            ctime: (meta.ctime(), meta.ctime_nsec()),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NodeStamp {
    node: Node,
    hid: PathBuf,
    class_ino: u64,
}

impl NodeStamp {
    pub(super) fn read(class: &Path, path: &Path) -> Option<Self> {
        let node = Node::from_metadata(&fs::symlink_metadata(path).ok()?)?;
        let name = class.file_name()?;
        if path != Path::new("/dev").join(name)
            || class != Path::new("/sys/class/hidraw").join(name)
        {
            return None;
        }
        let hid = fs::canonicalize(class.join("device")).ok()?;
        if !hid.starts_with("/sys/devices")
            || fs::canonicalize(class).ok()? != hid.join("hidraw").join(name)
        {
            return None;
        }
        let dev_num = format!("{}:{}", libc::major(node.rdev), libc::minor(node.rdev));
        if read_trimmed(&class.join("dev"))? != dev_num {
            return None;
        }
        Some(Self {
            node,
            hid,
            class_ino: fs::metadata(class).ok()?.ino(),
        })
    }
}

/// A capability generated only by a fresh scan. Its private fields bind one
/// node to one protocol. It is deliberately neither constructible from paths
/// nor serializable. User-visible labels contain no device-provided strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlTarget {
    driver: KnownDriver,
    name: String,
    vendor: u16,
    product: u16,
    interface: u8,
    stamp: NodeStamp,
    descriptor: String,
}

fn protocol_matches(
    driver: KnownDriver,
    subclass: u8,
    protocol: u8,
    descriptor: &ParsedReportDescriptor,
) -> bool {
    // The generic classifier checks the exact transfer shape. The control
    // capability additionally needs the documented USB and HID application.
    let (page, usage) = match driver {
        // 0cf2:7750 also identifies Lian Li fan hubs. No ENE capability
        // until the actual product and a reversible protocol are verified.
        KnownDriver::RazerDeathAdderV3HyperSpeed if (subclass, protocol) == (1, 2) => (1, 2),
        _ => return false,
    };
    descriptor
        .collections
        .iter()
        .any(|c| c.kind == "Application" && c.usage_page == page && c.usage == usage)
}

impl ControlTarget {
    pub(super) fn issue(info: &HidrawDeviceInfo, before: NodeStamp) -> Option<Self> {
        if !info.is_control_interface || info.bus_type != BUS_USB || info.interface_class != Some(3)
        {
            return None;
        }
        let descriptor = info.report_descriptor.as_ref()?;
        if !protocol_matches(
            info.driver,
            info.interface_subclass?,
            info.interface_protocol?,
            descriptor,
        ) {
            return None;
        }
        let iface = before.hid.parent()?;
        let parent = iface.parent()?;
        // HID_PHYS /inputN is a label, not the USB interface index.
        let interface = read_hex_u8(&iface.join("bInterfaceNumber"))?;
        if interface != 0
            || info.interface_number != Some(interface)
            || u16::from_str_radix(&read_trimmed(&parent.join("idVendor"))?, 16).ok()?
                != info.vendor_id
            || u16::from_str_radix(&read_trimmed(&parent.join("idProduct"))?, 16).ok()?
                != info.product_id
            || before != NodeStamp::read(&info.sysfs_path, &info.dev_path)?
        {
            return None;
        }
        Some(Self {
            driver: info.driver,
            name: info.hidraw_name.clone(),
            vendor: info.vendor_id,
            product: info.product_id,
            interface,
            stamp: before,
            descriptor: descriptor.raw_hex.clone(),
        })
    }

    /// Stable public label for the confirmation dialog, including which
    /// interface was selected on systems with several identical devices.
    pub fn label(&self) -> String {
        format!(
            "{:04x}:{:04x} · {} · #{:02x}",
            self.vendor, self.product, self.name, self.interface
        )
    }

    pub fn driver(&self) -> KnownDriver {
        self.driver
    }

    fn verify_current(&self) -> Result<(), RgbError> {
        let current = inspect_single_hidraw(
            &self.name,
            &Path::new("/sys/class/hidraw").join(&self.name),
            Path::new("/dev"),
            true,
        );
        if current.control.as_ref() != Some(self) {
            return Err(changed());
        }
        if !(current.permissions.readable && current.permissions.writable) {
            return Err(RgbError::PermissionDenied {
                path: current.dev_path,
            });
        }
        Ok(())
    }

    fn matches_open(
        &self,
        node: &Node,
        ioctl: &HidrawIoctlInfo,
        descriptor: &ParsedReportDescriptor,
    ) -> bool {
        self.stamp.node == *node
            && ioctl.bustype == u32::from(BUS_USB)
            && (ioctl.vendor_id, ioctl.product_id) == (self.vendor, self.product)
            && ioctl.report_descriptor_size == descriptor.raw_len
            && self.descriptor == descriptor.raw_hex
    }

    /// Call only from a worker after the user requested this action. No
    /// fallback to another endpoint if this device was removed or replaced.
    pub fn open_verified(&self, driver: KnownDriver) -> Result<HidrawDevice, RgbError> {
        if self.driver != driver {
            return Err(changed());
        }
        self.verify_current()?;
        let handle = HidrawDevice::open_read_write(Path::new("/dev").join(&self.name))?;
        let node = Node::from_metadata(&handle.metadata()?).ok_or_else(changed)?;
        if node != self.stamp.node {
            return Err(changed());
        }
        handle.lock_transaction()?;
        let ioctl = handle.query_read_only_info()?;
        let descriptor = parse_report_descriptor(&handle.read_report_descriptor_ioctl()?)?;
        if !self.matches_open(&node, &ioctl, &descriptor) {
            return Err(changed());
        }
        self.verify_current()?;
        Ok(handle)
    }
}

impl HidrawDeviceInfo {
    /// Convenience for explicit CLI operations. Never derives a new token
    /// from a path contained in a serialized or manually constructed record.
    pub fn open_control(&self, driver: KnownDriver) -> Result<HidrawDevice, RgbError> {
        self.control
            .as_ref()
            .ok_or_else(changed)?
            .open_verified(driver)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::{AccessStatus, DevicePermissions, discover::unique_device};

    const MOUSE: KnownDriver = KnownDriver::RazerDeathAdderV3HyperSpeed;
    fn mouse_descriptor() -> ParsedReportDescriptor {
        parse_report_descriptor(&[
            0x05, 1, 0x09, 2, 0xa1, 1, 0x06, 0, 0xff, 0x09, 2, 0x75, 8, 0x95, 90, 0xb1, 1, 0xc0,
        ])
        .unwrap()
    }

    fn target() -> ControlTarget {
        ControlTarget {
            driver: MOUSE,
            name: "hidraw12".into(),
            vendor: 0x1532,
            product: 0xc5,
            interface: 0,
            stamp: NodeStamp {
                node: Node {
                    dev: 9,
                    ino: 7,
                    rdev: 32,
                    ctime: (100, 2),
                },
                hid: "/fixture/usb/1-1".into(),
                class_ino: 7,
            },
            descriptor: mouse_descriptor().raw_hex,
        }
    }

    #[test]
    fn matches_only_reviewed_node_protocol_and_descriptor() {
        let target = target();
        let mut desc = mouse_descriptor();
        let node = &target.stamp.node;
        let mut ioctl = HidrawIoctlInfo {
            bustype: 3,
            vendor_id: 0x1532,
            product_id: 0xc5,
            raw_name: None,
            raw_phys: None,
            raw_uniq: None,
            report_descriptor_size: desc.raw_len,
        };
        assert!(target.matches_open(node, &ioctl, &desc));
        assert!(protocol_matches(MOUSE, 1, 2, &desc));
        assert!(!protocol_matches(MOUSE, 1, 1, &desc));
        assert!(!protocol_matches(
            KnownDriver::MaxsunCompanionHid,
            1,
            2,
            &desc
        ));
        assert!(!protocol_matches(KnownDriver::EneMsArgb, 0, 0, &desc));
        let ene = parse_report_descriptor(&[
            0x06, 0x72, 0xff, 9, 0xa1, 0xa1, 1, 0x85, 0xec, 0x75, 8, 0x95, 64, 0x91, 2, 0xc0,
        ])
        .unwrap();
        assert!(!protocol_matches(KnownDriver::EneMsArgb, 0, 0, &ene));
        assert!(!protocol_matches(MOUSE, 1, 2, &ene));
        for replacement in [
            Node {
                dev: 10,
                ..node.clone()
            },
            Node {
                ino: 9,
                ..node.clone()
            },
            Node {
                rdev: 33,
                ..node.clone()
            },
            Node {
                ctime: (100, 3),
                ..node.clone()
            },
        ] {
            assert!(!target.matches_open(&replacement, &ioctl, &desc));
        }
        for mismatch in ["bus", "vid", "pid", "length"] {
            let saved = ioctl.clone();
            match mismatch {
                "bus" => ioctl.bustype = 5,
                "vid" => ioctl.vendor_id = 0x1234,
                "pid" => ioctl.product_id = 0xc4,
                _ => ioctl.report_descriptor_size -= 1,
            }
            assert!(!target.matches_open(node, &ioctl, &desc));
            ioctl = saved;
        }
        desc.raw_hex.push('0');
        assert!(!target.matches_open(node, &ioctl, &desc));
    }

    #[test]
    fn no_selection_by_first_match_and_no_capability_from_json() {
        let device = HidrawDeviceInfo {
            control: Some(target()),
            hidraw_name: "hidraw12".into(),
            dev_path: "/fixture/hidraw12".into(),
            sysfs_path: "/fixture/sys".into(),
            bus_type: 3,
            vendor_id: 0x1532,
            product_id: 0xc5,
            vid_pid: "1532:00c5".into(),
            kernel_driver: None,
            hid_name: None,
            hid_phys: None,
            hid_uniq: None,
            modalias: None,
            usb_manufacturer: None,
            usb_product: None,
            interface_number: Some(0),
            interface_class: Some(3),
            interface_subclass: Some(1),
            interface_protocol: Some(2),
            permissions: DevicePermissions {
                mode_octal: None,
                has_posix_acl: false,
                readable: true,
                writable: true,
                status: AccessStatus::ReadWrite,
            },
            ioctl_info: None,
            report_descriptor: Some(mouse_descriptor()),
            driver: MOUSE,
            is_control_interface: true,
            notes: None,
        };
        let mut encoded = serde_json::to_value(&device).unwrap();
        assert!(encoded.get("control").is_none());
        encoded["control"] = serde_json::json!({"driver":"razer_deathadder_v3_hyperspeed"});
        let forged: HidrawDeviceInfo = serde_json::from_value(encoded).unwrap();
        assert!(forged.control.is_none());
        assert!(forged.open_control(MOUSE).is_err());
        assert!(unique_device(vec![device.clone()], MOUSE).is_ok());
        assert!(unique_device(vec![device.clone(), forged.clone()], MOUSE).is_err());
        assert!(unique_device(vec![forged, device.clone()], MOUSE).is_err());
        assert!(unique_device(vec![device.clone(), device], MOUSE).is_err());
    }
}
