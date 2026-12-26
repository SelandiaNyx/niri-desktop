//! `fwupd` LVFS firmware health (`zbus`) and read-only Thunderbolt/USB authorization inspector.
//!
//! - **What this file owns**:
//!   - [`probe_fwupd_status`]: pure `zbus` client querying `org.freedesktop.fwupd` `GetDevices`
//!     and `GetUpdates` with a `900 ms` timeout (zero subprocesses).
//!   - [`refresh_fwupd_metadata_via_polkit`]: optional bounded `fwupdmgr refresh --force`.
//!   - [`scan_bus_trust_devices_in`]: zero-subprocess sysfs scanner for Thunderbolt & USB
//!     authorization state (strictly redacts full Thunderbolt UUIDs to last 4 chars).
//! - **Explicitly does NOT own**: PCIe/IOMMU hardware tree (`device_tree.rs`) or USB wakeup rules
//!   (`wakeup_sources.rs`).
//! - **Degradation invariant**: Missing `fwupd`, Thunderbolt, or permission restrictions return
//!   clean empty/unavailable states with zero errors.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zbus::{Connection, OwnedVariant, Proxy};

use crate::polkit::run_pkexec_sync;
use crate::system_ops::SystemOpsError;

use super::map_pkexec_err;

const FWUPD_TIMEOUT: Duration = Duration::from_millis(900);
const FWUPD_UPDATES_TIMEOUT: Duration = Duration::from_millis(450);
const MAX_FWUPD_DEVICES: usize = 256;
const MAX_BUS_TRUST_DEVICES: usize = 512;

/// Return `true` for the canonical 17 Unicode Bidi control/isolate and zero-width format chars.
fn is_bidi_or_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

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
        if is_bidi_or_format_char(ch) {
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
pub struct FirmwareDeviceInfo {
    pub device_id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub update_version: Option<String>,
    pub summary: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FwupdStatus {
    pub daemon_available: bool,
    pub devices: Vec<FirmwareDeviceInfo>,
    pub updates_count: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusTrustDevice {
    pub bus: String,
    pub sys_name: String,
    pub name: String,
    pub vendor: String,
    pub authorized: bool,
    pub id_tag: String,
}

fn map_str(map: &HashMap<String, OwnedVariant>, key: &str, max_chars: usize) -> String {
    let raw = map
        .get(key)
        .and_then(|v| <&str>::try_from(v).ok())
        .unwrap_or("");
    sanitize_single_line(raw, max_chars)
}

/// Query `org.freedesktop.fwupd` over system D-Bus without spawning `fwupdmgr`.
pub async fn probe_fwupd_status() -> FwupdStatus {
    let work = async {
        let conn = Connection::system().await?;
        let proxy = Proxy::new(
            &conn,
            "org.freedesktop.fwupd",
            "/",
            "org.freedesktop.fwupd",
        )
        .await?;
        let devs_raw: Vec<HashMap<String, OwnedVariant>> = proxy.call("GetDevices", &()).await?;
        let mut updates_map: HashMap<String, String> = HashMap::new();
        if let Ok(Ok(upd_raw)) = tokio::time::timeout(
            FWUPD_UPDATES_TIMEOUT,
            proxy.call::<_, _, Vec<HashMap<String, OwnedVariant>>>("GetUpdates", &()),
        )
        .await
        {
            for u in upd_raw.iter().take(MAX_FWUPD_DEVICES) {
                let id = map_str(u, "DeviceId", 128);
                let ver = map_str(u, "Version", 96);
                if !id.is_empty() && !ver.is_empty() {
                    updates_map.insert(id, ver);
                }
            }
        }
        let mut devices = Vec::with_capacity(devs_raw.len().min(MAX_FWUPD_DEVICES));
        for d in devs_raw.iter().take(MAX_FWUPD_DEVICES) {
            let device_id = map_str(d, "DeviceId", 128);
            let name = map_str(d, "Name", 160);
            if name.is_empty() {
                continue;
            }
            let update_version = updates_map.get(&device_id).cloned();
            devices.push(FirmwareDeviceInfo {
                device_id,
                name,
                vendor: map_str(d, "Vendor", 128),
                version: map_str(d, "Version", 96),
                update_version,
                summary: map_str(d, "Summary", 256),
            });
        }
        let updates_count = devices.iter().filter(|d| d.update_version.is_some()).count();
        Ok::<FwupdStatus, zbus::Error>(FwupdStatus {
            daemon_available: true,
            devices,
            updates_count,
            error: None,
        })
    };

    match tokio::time::timeout(FWUPD_TIMEOUT, work).await {
        Ok(Ok(status)) => status,
        _ => FwupdStatus::default(),
    }
}

/// Trigger `fwupdmgr refresh --force` via Polkit when `fwupdmgr` is installed.
pub fn refresh_fwupd_metadata_via_polkit() -> Result<(), SystemOpsError> {
    let has_fwupdmgr = std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|d| {
            let cand = d.join("fwupdmgr");
            !d.as_os_str().is_empty()
                && d.is_absolute()
                && fs::metadata(&cand)
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    });
    if !has_fwupdmgr {
        return Err(SystemOpsError::CommandFailed(
            "fwupdmgr is not installed".into(),
        ));
    }
    let args = vec![
        "fwupdmgr".to_string(),
        "refresh".to_string(),
        "--force".to_string(),
    ];
    let out = run_pkexec_sync(&args, Duration::from_secs(45), "fwupdmgr refresh")
        .map_err(map_pkexec_err)?;
    if !out.status.success() {
        return Err(SystemOpsError::CommandFailed(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(())
}

fn read_trim(path: &Path) -> String {
    let raw = crate::fs_safe::read_string_bounded_strict(path, 16 * 1024, false)
        .unwrap_or_default();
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
                authorized: auth_raw == "1" || auth_raw == "2",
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
                name: if product.is_empty() { sys_name } else { product },
                vendor: mfg,
                authorized: auth_raw.is_empty() || auth_raw == "1",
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
