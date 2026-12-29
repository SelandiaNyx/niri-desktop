//! Public data types and hardware identifier constants for read-only hidraw probing.
//!
//! Does not perform filesystem I/O or ioctl calls; safe to serialize and share across
//! `niridesk-rgb`, `niridesk-studio`, and CLI reporting paths.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::descriptor::ParsedReportDescriptor;
use crate::hidraw::HidrawIoctlInfo;

/// Winbond / Maxsun motherboard companion USB_HID VID (`0x0416`) & PID (`0x5021`).
pub const MAXSUN_COMPANION_VID: u16 = 0x0416;
pub const MAXSUN_COMPANION_PID: u16 = 0x5021;

/// Known hardware driver classification matched during read-only probing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnownDriver {
    /// ENE Technology, Inc. MS-ARGB (`0cf2:7750`) motherboard ARGB USB HID controller.
    EneMsArgb,
    /// Razer DeathAdder V3 HyperSpeed (`1532:00c5` wireless / `1532:00c4` wired).
    #[serde(rename = "razer_deathadder_v3_hyperspeed")]
    RazerDeathAdderV3HyperSpeed,
    /// Winbond / Maxsun `USB_HID` companion controller (`0416:5021`) — read-only documented.
    MaxsunCompanionHid,
    /// Unmatched generic HID device.
    Unknown,
}

impl KnownDriver {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EneMsArgb => "ene_ms_argb",
            Self::RazerDeathAdderV3HyperSpeed => "razer_deathadder_v3_hyperspeed",
            Self::MaxsunCompanionHid => "maxsun_companion_hid",
            Self::Unknown => "unknown",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::EneMsArgb => "ENE USB lighting candidate (preview only)",
            Self::RazerDeathAdderV3HyperSpeed => "Razer DeathAdder V3 HyperSpeed",
            Self::MaxsunCompanionHid => "Maxsun Companion USB_HID (Read-Only Documented)",
            Self::Unknown => "Unmatched HID Device",
        }
    }
}

/// Access & `uaccess` permission state of `/dev/hidraw*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessStatus {
    /// Current user has both read and write access (e.g. via `uaccess` POSIX ACL or group).
    ReadWrite,
    /// Current user has read-only access.
    ReadOnly,
    /// Device inaccessible to the current user. Retain the serialized variant for compatibility.
    RootOnlyNeedsUdev,
    /// `/dev/hidraw*` node does not exist.
    MissingNode,
}

/// Detailed permission and POSIX ACL (`uaccess`) status for a `/dev/hidraw*` node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePermissions {
    pub mode_octal: Option<String>,
    pub has_posix_acl: bool,
    pub readable: bool,
    pub writable: bool,
    pub status: AccessStatus,
}

/// Complete read-only probe record for a single Linux `/dev/hidraw*` endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HidrawDeviceInfo {
    pub hidraw_name: String,
    pub dev_path: PathBuf,
    pub sysfs_path: PathBuf,
    pub bus_type: u16,
    pub vendor_id: u16,
    pub product_id: u16,
    pub vid_pid: String,
    pub kernel_driver: Option<String>,
    pub hid_name: Option<String>,
    pub hid_phys: Option<String>,
    pub hid_uniq: Option<String>,
    pub modalias: Option<String>,
    pub usb_manufacturer: Option<String>,
    pub usb_product: Option<String>,
    pub interface_number: Option<u8>,
    pub interface_class: Option<u8>,
    pub interface_subclass: Option<u8>,
    pub interface_protocol: Option<u8>,
    pub permissions: DevicePermissions,
    pub ioctl_info: Option<HidrawIoctlInfo>,
    pub report_descriptor: Option<ParsedReportDescriptor>,
    pub driver: KnownDriver,
    pub is_control_interface: bool,
    /// A live local identity cannot be reconstructed from JSON or fixture roots.
    /// An interface classification alone is insufficient to authorize hardware I/O.
    #[serde(skip)]
    pub control: Option<super::ControlTarget>,
    pub notes: Option<String>,
}
