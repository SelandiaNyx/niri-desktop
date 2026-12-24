//! Universal read-only Razer `hidraw` (`VID 0x1532`) 90-byte battery reader and
//! peripheral `uaccess` udev rule remediation (`/etc/udev/rules.d/65-niridesk-rgb.rules`).
//!
//! Decomposed into cohesive submodules:
//! - `protocol`: CRC-8, strictly read-only `0x07/0x80` & `0x07/0x84` framing, bounded descriptor parser, Bidi sanitizer.
//! - `hidraw_io`: `O_NOFOLLOW` + char-device transport, bounded sysfs scanning, live battery probing.
//! - `udev_rules`: Symlink-guarded Polkit udev installation & bounded rule probing.
//! - `tests`: Non-char-device/symlink rejection, push-stack cap, Bidi sanitization, and udev script guards.
//!
//! Safety invariant: strictly read-only `0x07/0x80` and `0x07/0x84` commands; never sends write/LED/DPI
//! opcodes. Missing `/dev/hidraw*` ACLs degrade cleanly to `needs_udev_permission: true`.

mod hidraw_io;
mod protocol;
mod udev_rules;

#[cfg(test)]
mod tests;

pub use hidraw_io::{
    probe_razer_hidraw_devices, probe_razer_hidraw_devices_in, scan_razer_hidraw_candidates_in,
};
pub use protocol::{
    build_razer_readonly_report, has_razer_90b_feature_report, razer_raw_battery_to_percent,
    razer_report_crc8,
};
#[cfg(test)]
pub(super) use protocol::{RazerFeatureTransport, infer_razer_kind, query_razer_battery_over_transport};
pub use udev_rules::{
    build_peripheral_udev_polkit_args, install_peripheral_udev_rules_via_polkit,
    probe_peripheral_udev_rule_installed, probe_peripheral_udev_rule_installed_in,
    render_universal_peripheral_udev_rules,
};
