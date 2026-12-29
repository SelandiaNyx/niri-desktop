//! Hardware driver classification from VID/PID, interface index, and report descriptor.
//!
//! Pure function with zero I/O side effects. Unknown devices degrade to `KnownDriver::Unknown`
//! with `is_control_interface = false`; documented read-only companion devices are never marked
//! writable control interfaces.

use crate::descriptor::{HidReportKind, ParsedReportDescriptor};
use crate::ene_argb::{ENE_MS_ARGB_PID, ENE_PAYLOAD_LEN, ENE_REPORT_ID, ENE_USAGE_PAGE, ENE_VID};
use crate::razer::{
    RAZER_DA_V3_HYPERSPEED_WIRED_PID, RAZER_DA_V3_HYPERSPEED_WIRELESS_PID, RAZER_REPORT_LEN,
    RAZER_VID,
};

use super::types::{
    AccessStatus, DevicePermissions, KnownDriver, MAXSUN_COMPANION_PID, MAXSUN_COMPANION_VID,
};

/// Match VID/PID, interface number, and report descriptor signature to a known driver.
pub fn classify_device(
    vendor_id: u16,
    product_id: u16,
    interface_number: Option<u8>,
    descriptor: Option<&ParsedReportDescriptor>,
    permissions: &DevicePermissions,
) -> (KnownDriver, bool, Option<String>) {
    match (vendor_id, product_id) {
        (ENE_VID, ENE_MS_ARGB_PID) => {
            let has_ec_desc = descriptor.is_some_and(|d| {
                d.uses_numbered_reports
                    && d.find_report(ENE_REPORT_ID, HidReportKind::Output)
                        .is_some_and(|report| {
                            report.numbered
                                && report.usage_pages.as_slice() == [ENE_USAGE_PAGE]
                                && report.bit_length as usize == ENE_PAYLOAD_LEN * 8
                        })
            });
            let note = if has_ec_desc {
                "Preview only. Shared ENE product ID with usage page 0xFF72 / Report ID 0xEC (64B payload + 1B ID = 65B wire)".to_string()
            } else {
                "Unverified ENE USB device (0cf2:7750)".to_string()
            };
            (KnownDriver::EneMsArgb, false, Some(note))
        }
        (RAZER_VID, RAZER_DA_V3_HYPERSPEED_WIRELESS_PID | RAZER_DA_V3_HYPERSPEED_WIRED_PID) => {
            let has_90b_feature = descriptor.is_some_and(|d| {
                !d.uses_numbered_reports
                    && d.find_report(0, HidReportKind::Feature)
                        .is_some_and(|report| {
                            !report.numbered
                                && report.usage_pages.as_slice() == [0xff00]
                                && report.bit_length as usize == RAZER_REPORT_LEN * 8
                        })
            });
            let is_ctrl = has_90b_feature && interface_number == Some(0);
            let mode_label = if product_id == RAZER_DA_V3_HYPERSPEED_WIRELESS_PID {
                "Wireless"
            } else {
                "Wired"
            };
            let note = if is_ctrl {
                if permissions.status == AccessStatus::RootOnlyNeedsUdev {
                    format!(
                        "Razer DeathAdder V3 HyperSpeed ({mode_label}) 90B Vendor Feature Report control interface; no access for this user"
                    )
                } else {
                    format!(
                        "Razer DeathAdder V3 HyperSpeed ({mode_label}) 90B Vendor Feature Report control interface"
                    )
                }
            } else {
                format!(
                    "Razer DeathAdder V3 HyperSpeed ({mode_label}) auxiliary HID interface (non-control)"
                )
            };
            (
                KnownDriver::RazerDeathAdderV3HyperSpeed,
                is_ctrl,
                Some(note),
            )
        }
        (MAXSUN_COMPANION_VID, MAXSUN_COMPANION_PID) => {
            let desc_hint = descriptor
                .and_then(|d| d.reports.first())
                .map(|r| format!("{}B unnumbered report", r.payload_bytes))
                .unwrap_or_else(|| "undocumented HID endpoint".into());
            let note = format!(
                "Winbond/Maxsun motherboard companion USB_HID ({desc_hint}); read-only documented (never written)"
            );
            (KnownDriver::MaxsunCompanionHid, false, Some(note))
        }
        _ => (KnownDriver::Unknown, false, None),
    }
}
