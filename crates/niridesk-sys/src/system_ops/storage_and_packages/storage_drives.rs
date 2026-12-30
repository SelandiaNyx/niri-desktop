//! Passive storage inventory and explicit per-device requests. Listing
//! disks never opens mounted paths, reads temperatures, invokes tools,
//! connects to a system service or activates a drive. Receipts for later
//! actions are available only in the current process and are never serialized.

mod mounts;
pub(super) use mounts::RootScope;
mod removable;
#[cfg(test)]
mod tests;
mod udisks;

use crate::hardware::DiskTelemetry;
use crate::timers_smart::block_identity::BlockIdentity;
pub use mounts::CapacityQuery;
pub use removable::{MediaAction, RemovableQuery, RemovableReview};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageIssue {
    Changed,
    Protected,
    Unavailable,
    Unconfirmed,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovableDriveInfo {
    pub block_device: String,
    pub label: String,
    pub fstype: String,
    pub size_bytes: u64,
    pub mountpoint: Option<String>,
    pub removable: bool,
    #[serde(skip)]
    query: Option<RemovableQuery>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StorageOverview {
    pub mounts: Vec<DiskTelemetry>,
    pub removable_drives: Vec<RemovableDriveInfo>,
    pub mounts_available: bool,
    pub removable_available: bool,
    #[serde(skip)]
    measurements: BTreeMap<PathBuf, CapacityQuery>,
}

impl StorageOverview {
    pub fn capacity(&self, disk: &DiskTelemetry) -> Option<CapacityQuery> {
        let query = self.measurements.get(&disk.mount_point)?;
        query.matches(disk).then(|| query.clone())
    }
}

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
            let val = (u16::from(bytes[i + 1] - b'0') << 6)
                | (u16::from(bytes[i + 2] - b'0') << 3)
                | u16::from(bytes[i + 3] - b'0');
            if let Ok(byte) = u8::try_from(val) {
                out.push(byte);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn overview() -> StorageOverview {
    let mut result = StorageOverview::default();
    let mounts = mounts::read().ok();
    if let Some(table) = &mounts {
        mounts::populate(table, &mut result);
    }
    if let Some(list) = removable::inventory(
        Path::new("/sys/class/block"),
        mounts.as_deref(),
        BlockIdentity::capture,
    ) {
        result.removable_drives = list;
        result.removable_available = true;
    }
    result
}

pub async fn probe_storage_overview() -> StorageOverview {
    tokio::task::spawn_blocking(overview)
        .await
        .unwrap_or_default()
}
