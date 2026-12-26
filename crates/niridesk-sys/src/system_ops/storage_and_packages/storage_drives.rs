//! `/proc/mounts` overview, NVMe thermals, and UDisks2/sysfs removable drive management.
//!
//! - **What this file owns**: `RemovableDriveInfo`, `StorageOverview`,
//!   `unescape_proc_mounts_field`, `probe_storage_overview`, `collect_udisks2_removable`,
//!   `udisks2_mount_removable`, and `udisks2_unmount_removable`.
//! - **Safety boundaries**: Strictly rejects unmounting protected system mountpoints (`/`,
//!   `/boot`, `/boot/efi`, `/efi`, `/home`, `/usr`, `/var`, `/.snapshots`) and validates `/dev/`
//!   block device names before constructing D-Bus object paths.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zbus::{Connection, Proxy, Variant};

use super::systemd_journal::sanitize_single_line_text;
use crate::hardware::{DiskTelemetry, ThermalSensor, sample_disk_statvfs, sample_nvme_thermals_only};
use crate::system_ops::SystemOpsError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovableDriveInfo {
    pub block_device: String,
    pub label: String,
    pub fstype: String,
    pub size_bytes: u64,
    pub mountpoint: Option<String>,
    pub removable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageOverview {
    pub mounts: Vec<DiskTelemetry>,
    pub nvme_thermals: Vec<ThermalSensor>,
    pub removable_drives: Vec<RemovableDriveInfo>,
}

const PROTECTED_SYSTEM_MOUNTPOINTS: &[&str] = &[
    "/",
    "/boot",
    "/boot/efi",
    "/efi",
    "/home",
    "/usr",
    "/var",
    "/.snapshots",
];

const MAX_PROC_MOUNTS_BYTES: usize = 1024 * 1024;
const MAX_SYSFS_ATTR_BYTES: usize = 4 * 1024;
const MAX_UDISKS_OBJECTS: usize = 4096;
const MAX_REMOVABLE_DRIVES: usize = 128;
const MAX_PROC_MOUNTS_LINES: usize = 4096;
const MAX_BLOCK_DEV_NAME_BYTES: usize = 128;
const UDISKS_ACTION_TIMEOUT: Duration = Duration::from_secs(60);

/// Decode Linux `/proc/mounts` octal escape sequences (`\040` space, `\011` tab, `\012` newline, `\134` `\`).
pub fn unescape_proc_mounts_field(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4].iter().all(|b| matches!(b, b'0'..=b'7'))
        {
            let val = ((bytes[i + 1] - b'0') << 6)
                | ((bytes[i + 2] - b'0') << 3)
                | (bytes[i + 3] - b'0');
            out.push(val);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Probe filesystem mounts (`statvfs`), NVMe thermals, and removable USB/NVMe drives (`lsblk -J -b`) concurrently.
pub async fn probe_storage_overview() -> StorageOverview {
    let sys_fut = tokio::task::spawn_blocking(|| {
        let mut mounts = Vec::new();
        let mut seen_mps = std::collections::HashSet::new();
        // Do not set `O_NOFOLLOW` on `/proc/*`: `/proc/mounts` is a symlink to `self/mounts`.
        if let Ok(proc_mounts) = crate::fs_safe::read_string_bounded_strict(
            Path::new("/proc/mounts"),
            MAX_PROC_MOUNTS_BYTES,
            false,
        ) {
            for line in proc_mounts.lines().take(MAX_PROC_MOUNTS_LINES) {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() < 3 {
                    continue;
                }
                let dev = unescape_proc_mounts_field(parts[0]);
                let mp = unescape_proc_mounts_field(parts[1]);
                let fstype = parts[2];
                if !dev.starts_with("/dev/")
                    || matches!(fstype, "squashfs" | "tmpfs" | "devtmpfs" | "overlay")
                {
                    continue;
                }
                let mp_path = PathBuf::from(&mp);
                if seen_mps.insert(mp_path.clone())
                    && let Ok(mut stat) = sample_disk_statvfs(&mp_path)
                {
                    stat.device = dev;
                    stat.fs_type = fstype.to_string();
                    mounts.push(stat);
                }
            }
        }
        let nvme_thermals = sample_nvme_thermals_only();
        (mounts, nvme_thermals)
    });

    let udisks_fut = probe_removable_drives_udisks2_or_sysfs();

    let (sys_res, removable_drives) = tokio::join!(sys_fut, udisks_fut);
    let (mounts, nvme_thermals) = sys_res.unwrap_or_default();

    StorageOverview {
        mounts,
        nvme_thermals,
        removable_drives,
    }
}

pub(super) type UdisksManagedObjects = HashMap<
    zbus::OwnedObjectPath,
    HashMap<String, HashMap<String, zbus::OwnedVariant>>,
>;

fn decode_cstr_bytes(bytes: &[u8]) -> String {
    let slice = &bytes[..bytes.len().min(MAX_SYSFS_ATTR_BYTES)];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    sanitize_single_line_text(&String::from_utf8_lossy(&slice[..end]), 512)
}

/// Extract removable/hotplug filesystems from `org.freedesktop.UDisks2` `GetManagedObjects`.
pub fn collect_udisks2_removable(objects: &UdisksManagedObjects) -> Vec<RemovableDriveInfo> {
    let mut out = Vec::new();
    for ifaces in objects.values().take(MAX_UDISKS_OBJECTS) {
        if out.len() >= MAX_REMOVABLE_DRIVES {
            break;
        }
        let Some(block) = ifaces.get("org.freedesktop.UDisks2.Block") else {
            continue;
        };
        if !ifaces.contains_key("org.freedesktop.UDisks2.Filesystem") {
            continue;
        }
        let fstype = block
            .get("IdType")
            .and_then(|v| String::try_from(v.clone()).ok())
            .map(|s| sanitize_single_line_text(&s, 64))
            .unwrap_or_default();
        if fstype.is_empty() || fstype == "swap" {
            continue;
        }
        let dev_path = block
            .get("Device")
            .and_then(|v| Vec::<u8>::try_from(v.clone()).ok())
            .map(|b| decode_cstr_bytes(&b))
            .unwrap_or_default();
        if dev_path.is_empty() {
            continue;
        }
        let mountpoint = ifaces
            .get("org.freedesktop.UDisks2.Filesystem")
            .and_then(|fs_i| fs_i.get("MountPoints"))
            .and_then(|v| Vec::<Vec<u8>>::try_from(v.clone()).ok())
            .and_then(|mps| mps.into_iter().next())
            .map(|b| decode_cstr_bytes(&b))
            .filter(|s| !s.is_empty());
        if let Some(ref m) = mountpoint
            && PROTECTED_SYSTEM_MOUNTPOINTS.contains(&m.as_str())
        {
            continue;
        }

        let is_removable = block
            .get("Drive")
            .and_then(|v| zbus::OwnedObjectPath::try_from(v.clone()).ok())
            .and_then(|drive_path| objects.get(&drive_path))
            .and_then(|d_ifaces| d_ifaces.get("org.freedesktop.UDisks2.Drive"))
            .is_some_and(|drv| {
                let rm = drv
                    .get("Removable")
                    .and_then(|v| bool::try_from(v.clone()).ok())
                    .unwrap_or(false);
                let media_rm = drv
                    .get("MediaRemovable")
                    .and_then(|v| bool::try_from(v.clone()).ok())
                    .unwrap_or(false);
                let bus = drv
                    .get("ConnectionBus")
                    .and_then(|v| String::try_from(v.clone()).ok())
                    .unwrap_or_default();
                rm || media_rm || bus.eq_ignore_ascii_case("usb")
            });

        if !is_removable && mountpoint.as_deref().is_none_or(|m| !m.starts_with("/run/media/")) {
            continue;
        }
        let label = block
            .get("IdLabel")
            .and_then(|v| String::try_from(v.clone()).ok())
            .map(|s| sanitize_single_line_text(&s, 256))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| dev_path.clone());
        let size_bytes = block
            .get("Size")
            .and_then(|v| u64::try_from(v.clone()).ok())
            .unwrap_or(0);
        out.push(RemovableDriveInfo {
            block_device: dev_path,
            label,
            fstype,
            size_bytes,
            mountpoint,
            removable: is_removable,
        });
    }
    out.sort_by(|a, b| a.block_device.cmp(&b.block_device));
    out
}

async fn probe_removable_drives_udisks2_or_sysfs() -> Vec<RemovableDriveInfo> {
    let udisks_res = tokio::time::timeout(Duration::from_secs(3), async {
        let conn = Connection::system().await?;
        let om = Proxy::new(
            &conn,
            "org.freedesktop.UDisks2",
            "/org/freedesktop/UDisks2",
            "org.freedesktop.DBus.ObjectManager",
        )
        .await?;
        let objects: UdisksManagedObjects = om.call("GetManagedObjects", &()).await?;
        Ok::<Vec<RemovableDriveInfo>, zbus::Error>(collect_udisks2_removable(&objects))
    })
    .await;

    if let Ok(Ok(drives)) = udisks_res {
        return drives;
    }

    // Pure-Rust fallback when UDisks2 is unavailable: inspect `/sys/block/*` + `/proc/mounts`.
    tokio::task::spawn_blocking(probe_removable_drives_sysfs_fallback)
        .await
        .unwrap_or_default()
}

fn probe_removable_drives_sysfs_fallback() -> Vec<RemovableDriveInfo> {
    let mut mounts: HashMap<String, (String, String)> = HashMap::new();
    // Do not set `O_NOFOLLOW` on `/proc/*`: `/proc/mounts` is a symlink to `self/mounts`.
    if let Ok(raw) = crate::fs_safe::read_string_bounded_strict(
        Path::new("/proc/mounts"),
        MAX_PROC_MOUNTS_BYTES,
        false,
    ) {
        for line in raw.lines().take(MAX_PROC_MOUNTS_LINES) {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 {
                let dev = unescape_proc_mounts_field(parts[0]);
                let mp = unescape_proc_mounts_field(parts[1]);
                mounts.insert(dev, (mp, parts[2].to_string()));
            }
        }
    }
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/block") else {
        return out;
    };
    for entry in entries.flatten().take(512) {
        if out.len() >= MAX_REMOVABLE_DRIVES {
            break;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("loop")
            || name.starts_with("zram")
            || name.starts_with("ram")
            || validate_removable_block_dev(&format!("/dev/{name}")).is_err()
        {
            continue;
        }
        let bdir = entry.path();
        let rm = crate::fs_safe::read_string_bounded_strict(
            &bdir.join("removable"),
            MAX_SYSFS_ATTR_BYTES,
            false,
        )
        .ok()
        .is_some_and(|v| v.trim() == "1");
        let is_usb = fs::canonicalize(bdir.join("device"))
            .ok()
            .is_some_and(|p| p.to_string_lossy().to_ascii_lowercase().contains("/usb"));
        if !rm && !is_usb {
            continue;
        }
        let dev_path = format!("/dev/{name}");
        let (mountpoint, fstype) = match mounts.get(&dev_path) {
            Some((mp, ft)) => {
                if PROTECTED_SYSTEM_MOUNTPOINTS.contains(&mp.as_str()) {
                    continue;
                }
                (Some(mp.clone()), ft.clone())
            }
            None => (None, String::new()),
        };
        let size_bytes = crate::fs_safe::read_string_bounded_strict(
            &bdir.join("size"),
            MAX_SYSFS_ATTR_BYTES,
            false,
        )
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0)
        .saturating_mul(512);
        out.push(RemovableDriveInfo {
            block_device: dev_path.clone(),
            label: dev_path,
            fstype,
            size_bytes,
            mountpoint,
            removable: rm || is_usb,
        });
    }
    out
}

#[allow(dead_code)]
fn collect_lsblk_removable(nodes: &[Value], out: &mut Vec<RemovableDriveInfo>) {
    for node in nodes {
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            collect_lsblk_removable(children, out);
        }
        let dev_type = node.get("type").and_then(Value::as_str).unwrap_or("");
        let fstype = node
            .get("fstype")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if fstype.is_empty()
            || fstype == "swap"
            || (dev_type == "disk" && node.get("children").is_some())
        {
            continue;
        }
        let rm = node.get("rm").and_then(Value::as_bool).unwrap_or(false)
            || node.get("hotplug").and_then(Value::as_bool).unwrap_or(false);
        let mp = node
            .get("mountpoint")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if let Some(ref m) = mp
            && PROTECTED_SYSTEM_MOUNTPOINTS.contains(&m.as_str())
        {
            continue;
        }
        if !rm && mp.as_deref().is_none_or(|m| !m.starts_with("/run/media/")) {
            continue;
        }
        let Some(path) = node.get("path").and_then(Value::as_str) else {
            continue;
        };
        let label = node
            .get("label")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(path)
            .to_string();
        let size_bytes = node
            .get("size")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            })
            .unwrap_or(0);

        out.push(RemovableDriveInfo {
            block_device: path.to_string(),
            label,
            fstype,
            size_bytes,
            mountpoint: mp,
            removable: true,
        });
    }
}

fn validate_removable_block_dev(block_dev: &str) -> Result<&str, SystemOpsError> {
    let Some(name) = block_dev.strip_prefix("/dev/") else {
        return Err(SystemOpsError::Validation(
            "block device must start with /dev/".into(),
        ));
    };
    if name.is_empty()
        || name.len() > MAX_BLOCK_DEV_NAME_BYTES
        || name.contains('/')
        || name.contains("..")
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid block device name for UDisks2 object path: {block_dev}"
        )));
    }
    Ok(name)
}

/// Mount a removable drive via `org.freedesktop.UDisks2.Filesystem.Mount` (`zbus 6.6` system bus).
pub async fn udisks2_mount_removable(block_dev: &str) -> Result<String, SystemOpsError> {
    let dev_name = validate_removable_block_dev(block_dev)?;
    let obj_path = format!("/org/freedesktop/UDisks2/block_devices/{dev_name}");
    tokio::time::timeout(UDISKS_ACTION_TIMEOUT, async {
        let conn = Connection::system().await?;
        let proxy = Proxy::new(&conn, "org.freedesktop.UDisks2", obj_path.as_str(), "org.freedesktop.UDisks2.Filesystem").await?;
        let opts: HashMap<&str, Variant<'_>> = HashMap::new();
        let mount_path: String = proxy.call("Mount", &(opts,)).await?;
        Ok::<String, SystemOpsError>(mount_path)
    })
    .await
    .map_err(|_| SystemOpsError::CommandFailed("UDisks2 mount timed out".into()))?
}

/// Unmount a removable drive via `org.freedesktop.UDisks2.Filesystem.Unmount` (`zbus 6.6` system bus),
/// refusing protected OS partitions (`/`, `/boot`, `/home`, `/usr`, `/var`).
pub async fn udisks2_unmount_removable(block_dev: &str) -> Result<(), SystemOpsError> {
    let dev_name = validate_removable_block_dev(block_dev)?;
    let target_canon = fs::canonicalize(block_dev).ok();
    // Do not set `O_NOFOLLOW` on `/proc/*`: `/proc/mounts` is a symlink to `self/mounts`.
    // Fail closed if `/proc/mounts` cannot be read so protected OS partitions are never unmounted blind.
    let mounts = tokio::task::spawn_blocking(|| {
        crate::fs_safe::read_string_bounded_strict(Path::new("/proc/mounts"), MAX_PROC_MOUNTS_BYTES, false)
    })
    .await
    .map_err(|e| SystemOpsError::CommandFailed(format!("failed to inspect /proc/mounts: {e}")))?
    .map_err(|e| SystemOpsError::PermissionDenied(format!("refusing unmount without /proc/mounts: {e}")))?;
    for line in mounts.lines().take(MAX_PROC_MOUNTS_LINES) {
        let mut parts = line.split_whitespace();
        let dev = unescape_proc_mounts_field(parts.next().unwrap_or(""));
        let mp = unescape_proc_mounts_field(parts.next().unwrap_or(""));
        let matches_dev = dev == block_dev
            || (target_canon.is_some() && fs::canonicalize(&dev).ok() == target_canon);
        if matches_dev && PROTECTED_SYSTEM_MOUNTPOINTS.contains(&mp.as_str()) {
            return Err(SystemOpsError::PermissionDenied(format!(
                "refusing to unmount protected system partition {mp}"
            )));
        }
    }
    let obj_path = format!("/org/freedesktop/UDisks2/block_devices/{dev_name}");
    tokio::time::timeout(UDISKS_ACTION_TIMEOUT, async {
        let conn = Connection::system().await?;
        let proxy = Proxy::new(&conn, "org.freedesktop.UDisks2", obj_path.as_str(), "org.freedesktop.UDisks2.Filesystem").await?;
        let opts: HashMap<&str, Variant<'_>> = HashMap::new();
        proxy.call::<_, _, ()>("Unmount", &(opts,)).await?;
        Ok::<(), SystemOpsError>(())
    })
    .await
    .map_err(|_| SystemOpsError::CommandFailed("UDisks2 unmount timed out".into()))?
}
