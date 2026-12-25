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
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zbus::{Connection, OwnedVariant, Proxy};

use crate::polkit::run_pkexec_sync;
use crate::system_ops::SystemOpsError;

use super::map_pkexec_err;

const FWUPD_TIMEOUT: Duration = Duration::from_millis(900);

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

fn map_str(map: &HashMap<String, OwnedVariant>, key: &str) -> String {
    map.get(key)
        .and_then(|v| <&str>::try_from(v).ok())
        .unwrap_or("")
        .to_string()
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
        if let Ok(upd_raw) = proxy
            .call::<_, _, Vec<HashMap<String, OwnedVariant>>>("GetUpdates", &())
            .await
        {
            for u in &upd_raw {
                let id = map_str(u, "DeviceId");
                let ver = map_str(u, "Version");
                if !id.is_empty() && !ver.is_empty() {
                    updates_map.insert(id, ver);
                }
            }
        }
        let mut devices = Vec::with_capacity(devs_raw.len());
        for d in &devs_raw {
            let device_id = map_str(d, "DeviceId");
            let name = map_str(d, "Name");
            if name.is_empty() {
                continue;
            }
            let update_version = updates_map.get(&device_id).cloned();
            devices.push(FirmwareDeviceInfo {
                device_id,
                name,
                vendor: map_str(d, "Vendor"),
                version: map_str(d, "Version"),
                update_version,
                summary: map_str(d, "Summary"),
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
        std::env::split_paths(&paths)
            .any(|d| !d.as_os_str().is_empty() && d.is_absolute() && d.join("fwupdmgr").is_file())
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
    crate::fs_safe::read_string_bounded_strict(path, 16 * 1024, false)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn redact_tb_uuid(uuid: &str) -> String {
    let clean = uuid.trim();
    if clean.len() <= 4 {
        return clean.to_string();
    }
    format!("…{}", &clean[clean.len() - 4..])
}

/// Zero-subprocess sysfs scan for Thunderbolt & USB authorization state (redacts full UUIDs).
pub fn scan_bus_trust_devices_in(tb_root: &Path, usb_root: &Path) -> Vec<BusTrustDevice> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(tb_root) {
        for entry in rd.flatten() {
            let p = entry.path();
            let auth_raw = read_trim(&p.join("authorized"));
            if auth_raw.is_empty() {
                continue;
            }
            let sys_name = entry.file_name().to_string_lossy().into_owned();
            let name = read_trim(&p.join("device_name"));
            let vendor = read_trim(&p.join("vendor_name"));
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
            let sys_name = entry.file_name().to_string_lossy().into_owned();
            if sys_name.starts_with("usb") || sys_name.contains(':') {
                continue;
            }
            let p = entry.path();
            let vid = read_trim(&p.join("idVendor"));
            let pid = read_trim(&p.join("idProduct"));
            if vid.is_empty() || pid.is_empty() || vid == "1d6b" {
                continue;
            }
            let auth_raw = read_trim(&p.join("authorized"));
            let product = read_trim(&p.join("product"));
            let mfg = read_trim(&p.join("manufacturer"));
            out.push(BusTrustDevice {
                bus: "USB".into(),
                sys_name: sys_name.clone(),
                name: if product.is_empty() { sys_name } else { product },
                vendor: mfg,
                authorized: auth_raw.is_empty() || auth_raw == "1",
                id_tag: format!("{vid}:{pid}"),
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
