//! Firmware queries have three permissions. The default looks only at the
//! bus directory. Explicit inspection can start fwupd once. A post-refresh
//! read may reuse an existing daemon but never restarts it. Data calls are
//! always directed at the same root-owned unique name without activation.

mod bus;
#[cfg(test)]
mod tests;

use super::sanitize_single_line;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, time::Duration};
use tokio::time::timeout;
use zbus::OwnedVariant;

const MAX_DEVICES: usize = 128;
const MAX_RELEASES: usize = 256;
const UPGRADE_BUDGET: Duration = Duration::from_secs(4);
const SINGLE_UPGRADE: Duration = Duration::from_millis(600);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FirmwareService {
    #[default]
    Unavailable,
    NotActivatable,
    Stopped,
    Running,
    Ready,
    Changed,
    QueryFailed,
    TimedOut,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwareDeviceInfo {
    pub device_id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub update_version: Option<String>,
    /// A missing version alone does not mean a successful check.
    #[serde(default)]
    pub upgrade_known: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FwupdStatus {
    #[serde(default)]
    pub service: FirmwareService,
    pub devices: Vec<FirmwareDeviceInfo>,
    /// Count devices with listed upgrades, only when all checks completed.
    pub updates_count: Option<usize>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Query {
    Passive,
    Inspect,
    ReadBack,
}

type Fields = HashMap<String, OwnedVariant>;
type State = FirmwareService;
type Reply<T> = Result<T, State>;

/// This small boundary also lets tests prove that passive discovery sends
/// no message to fwupd, even if a service is already running.
trait Provider {
    async fn owner(&self) -> Reply<Option<String>>;
    async fn activatable(&self) -> Reply<bool>;
    async fn start(&self) -> Reply<()>;
    async fn devices(&self, owner: &str) -> Reply<Vec<Fields>>;
    async fn upgrades(&self, owner: &str, device: &str) -> Reply<Vec<Fields>>;
}

fn field<'a>(fields: &'a Fields, key: &str) -> Option<&'a str> {
    fields
        .get(key)
        .and_then(|value| <&str>::try_from(value).ok())
}

fn display(fields: &Fields, key: &str, max: usize) -> String {
    sanitize_single_line(field(fields, key).unwrap_or_default(), max)
}

/// fwupd_device_id_is_valid() requires a full lowercase hexadecimal ID.
/// Never normalize, truncate, or pass wildcard/partial IDs to GetUpgrades.
fn valid_id(id: &str) -> bool {
    id.len() == 40
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn inventory(rows: &[Fields]) -> FwupdStatus {
    let mut counts = HashMap::new();
    for row in rows.iter().take(MAX_DEVICES) {
        if let Some(id) = field(row, "DeviceId").filter(|id| valid_id(id)) {
            *counts.entry(id).or_insert(0usize) += 1;
        }
    }
    let mut devices = Vec::new();
    let mut truncated = rows.len() > MAX_DEVICES;
    for row in rows.iter().take(MAX_DEVICES) {
        let name = display(row, "Name", 160);
        if name.is_empty() {
            truncated = true;
            continue;
        }
        let id = field(row, "DeviceId")
            .filter(|id| counts.get(id) == Some(&1))
            .unwrap_or_default();
        devices.push(FirmwareDeviceInfo {
            device_id: id.to_owned(),
            name,
            vendor: display(row, "Vendor", 128),
            version: display(row, "Version", 96),
            update_version: None,
            upgrade_known: false,
            summary: display(row, "Summary", 256),
        });
    }
    FwupdStatus {
        service: State::Ready,
        devices,
        truncated,
        updates_count: None,
    }
}

async fn check_upgrades<P: Provider>(
    provider: &P,
    owner: &str,
    devices: &mut [FirmwareDeviceInfo],
) {
    // Keep one request in flight. Slow hardware only leaves unqueried rows
    // unknown. A single denied call must not discard other device results.
    for device in devices {
        if device.device_id.is_empty() {
            continue;
        }
        let Ok(Ok(releases)) =
            timeout(SINGLE_UPGRADE, provider.upgrades(owner, &device.device_id)).await
        else {
            continue;
        };
        if releases.len() > MAX_RELEASES {
            continue;
        }
        if let Some(first) = releases.first() {
            let version = display(first, "Version", 96);
            if version.is_empty() {
                continue;
            }
            device.update_version = Some(version);
        }
        device.upgrade_known = true;
    }
}

async fn inspect<P: Provider>(source: &P, mode: Query) -> Reply<FwupdStatus> {
    let owner = match source.owner().await? {
        Some(_) if mode == Query::Passive => return Err(State::Running),
        Some(owner) => owner,
        None if !source.activatable().await? => return Err(State::NotActivatable),
        None if mode == Query::Inspect => {
            source.start().await?;
            source.owner().await?.ok_or(State::QueryFailed)?
        }
        None => return Err(State::Stopped),
    };
    let mut report = inventory(&source.devices(&owner).await?);
    let _ = timeout(
        UPGRADE_BUDGET,
        check_upgrades(source, &owner, &mut report.devices),
    )
    .await;
    if source.owner().await?.as_ref() != Some(&owner) {
        return Err(State::Changed);
    }
    if !report.truncated && report.devices.iter().all(|d| d.upgrade_known) {
        report.updates_count = Some(
            report
                .devices
                .iter()
                .filter(|d| d.update_version.is_some())
                .count(),
        );
    }
    Ok(report)
}

async fn read(mode: Query) -> FwupdStatus {
    let limit = match mode {
        Query::Passive => Duration::from_millis(1200),
        Query::Inspect | Query::ReadBack => Duration::from_secs(15),
    };
    timeout(limit, bus::run(mode))
        .await
        .unwrap_or(Err(State::TimedOut))
        .unwrap_or_else(|service| FwupdStatus {
            service,
            ..FwupdStatus::default()
        })
}

/// Safe for automatic discovery. Only asks the bus about names and owners.
pub async fn probe_fwupd_status() -> FwupdStatus {
    read(Query::Passive).await
}

/// Call only after disclosing and confirming possible local daemon startup.
pub async fn inspect_fwupd_devices() -> FwupdStatus {
    read(Query::Inspect).await
}

/// Used after a separately authorized metadata action. Does not start fwupd.
pub async fn read_active_fwupd_devices() -> FwupdStatus {
    read(Query::ReadBack).await
}
