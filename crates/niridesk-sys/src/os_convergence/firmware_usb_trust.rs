//! Firmware service discovery and the USB/Thunderbolt authorization view.
//! No default scan activates firmware services or installs an update.
//! Only the explicit metadata action is privileged. Missing authorization
//! data is unknown, never assumed trusted. Thunderbolt IDs stay redacted.

mod fwupd;
mod metadata;

pub use fwupd::*;
pub use metadata::*;

use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

const MAX_BUS_TRUST_DEVICES: usize = 512;

/// Strip canonical Bidi/format chars, collapse whitespace BEFORE `is_control()`, strip remaining
/// control chars, trim, and cap length at `max_chars`.
pub(super) fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut prev_ws = true;
    let mut count = 0_usize;

    for ch in raw.chars() {
        if crate::text_sanitize::is_bidi_or_invisible_format(ch) {
            continue;
        }
        // Check whitespace BEFORE `is_control()` so `\t`/`\n`/`\r` collapse to spaces.
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }

    if out.ends_with(' ') {
        out.pop();
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusTrustDevice {
    pub bus: String,
    pub sys_name: String,
    pub name: String,
    pub vendor: String,
    pub authorized: Option<bool>,
    pub id_tag: String,
}

fn authorization(value: &str, thunderbolt: bool) -> Option<bool> {
    match value {
        "1" => Some(true),
        "2" if thunderbolt => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

fn read_trim(path: &Path) -> String {
    let raw =
        crate::fs_safe::read_string_bounded_strict(path, 16 * 1024, false).unwrap_or_default();
    sanitize_single_line(&raw, 256)
}

fn redact_tb_uuid(uuid: &str) -> String {
    let clean = sanitize_single_line(uuid, 128);
    let char_count = clean.chars().count();
    if char_count <= 4 {
        return clean;
    }
    let tail: String = clean.chars().skip(char_count - 4).collect();
    format!("…{tail}")
}

/// Zero-subprocess sysfs scan for Thunderbolt & USB authorization state (redacts full UUIDs).
pub fn scan_bus_trust_devices_in(tb_root: &Path, usb_root: &Path) -> Vec<BusTrustDevice> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(tb_root) {
        for entry in rd.flatten() {
            if out.len() >= MAX_BUS_TRUST_DEVICES {
                break;
            }
            let p = entry.path();
            let auth_raw = read_trim(&p.join("authorized"));
            if auth_raw.is_empty() {
                continue;
            }
            let sys_name = sanitize_single_line(&entry.file_name().to_string_lossy(), 64);
            let name = sanitize_single_line(&read_trim(&p.join("device_name")), 160);
            let vendor = sanitize_single_line(&read_trim(&p.join("vendor_name")), 128);
            let uuid = read_trim(&p.join("unique_id"));
            out.push(BusTrustDevice {
                bus: "Thunderbolt".into(),
                sys_name: sys_name.clone(),
                name: if name.is_empty() { sys_name } else { name },
                vendor,
                authorized: authorization(&auth_raw, true),
                id_tag: redact_tb_uuid(&uuid),
            });
        }
    }
    if let Ok(rd) = fs::read_dir(usb_root) {
        for entry in rd.flatten() {
            if out.len() >= MAX_BUS_TRUST_DEVICES {
                break;
            }
            let raw_name = entry.file_name().to_string_lossy().into_owned();
            if raw_name.starts_with("usb") || raw_name.contains(':') {
                continue;
            }
            let sys_name = sanitize_single_line(&raw_name, 64);
            let p = entry.path();
            let vid = sanitize_single_line(&read_trim(&p.join("idVendor")), 16);
            let pid = sanitize_single_line(&read_trim(&p.join("idProduct")), 16);
            if vid.is_empty() || pid.is_empty() || vid == "1d6b" {
                continue;
            }
            let auth_raw = read_trim(&p.join("authorized"));
            let product = sanitize_single_line(&read_trim(&p.join("product")), 160);
            let mfg = sanitize_single_line(&read_trim(&p.join("manufacturer")), 128);
            out.push(BusTrustDevice {
                bus: "USB".into(),
                sys_name: sys_name.clone(),
                name: if product.is_empty() {
                    sys_name
                } else {
                    product
                },
                vendor: mfg,
                authorized: authorization(&auth_raw, false),
                id_tag: sanitize_single_line(&format!("{vid}:{pid}"), 64),
            });
        }
    }
    out.sort_by(|a, b| a.bus.cmp(&b.bus).then_with(|| a.sys_name.cmp(&b.sys_name)));
    out
}

/// Live sysfs scan of Thunderbolt & USB trust states.
pub fn scan_bus_trust_devices() -> Vec<BusTrustDevice> {
    scan_bus_trust_devices_in(
        Path::new("/sys/bus/thunderbolt/devices"),
        Path::new("/sys/bus/usb/devices"),
    )
}
