//! Cached discovery and explicit one-drive health checks. Discovery
//! never runs a tool or reads live sensors. The selected device must
//! retain its kernel and node identity through every stage of the query.

use super::{BlockDeviceHealthInfo as Device, BlockHealthReport, smartctl_lsblk, sysfs_probe};
use crate::timers_smart::block_identity::BlockIdentity;
use std::path::Path;

const BLOCKS: &str = "/sys/block";
const CONTROLLERS: &str = "/sys/class/nvme";

#[derive(Clone, Debug, PartialEq)]
pub struct DriveQuery {
    row: Device,
    pin: BlockIdentity,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum DriveQueryError {
    Changed,
    Unavailable,
}

impl BlockHealthReport {
    /// A deserialized or forged row never grants access to a device path.
    pub fn query(&self, row: &Device) -> Option<DriveQuery> {
        let query = self.targets.get(&row.name)?;
        (query.row.dev_path == row.dev_path
            && query.row.model == row.model
            && query.row.size_bytes == row.size_bytes
            && query.row.media_kind == row.media_kind)
            .then(|| query.clone())
    }
}

impl DriveQuery {
    fn prepare(&self) -> Result<Device, DriveQueryError> {
        let blocks = Path::new(BLOCKS);
        let controllers = Path::new(CONTROLLERS);
        if !self.pin.current()
            || sysfs_probe::cached(blocks, controllers, self.row.name.clone()).as_ref()
                != Some(&self.row)
        {
            return Err(DriveQueryError::Changed);
        }
        let mut result = self.row.clone();
        sysfs_probe::details(&mut result, blocks, controllers);
        if !self.pin.current() {
            return Err(DriveQueryError::Changed);
        }
        Ok(result)
    }

    /// Only a direct user action should call this. Temperature and SMART
    /// queries may wake a disk even if a tool's standby option is present.
    pub async fn read(self) -> Result<Device, DriveQueryError> {
        let copy = self.clone();
        let mut result = tokio::task::spawn_blocking(move || copy.prepare())
            .await
            .map_err(|_| DriveQueryError::Unavailable)??;
        let report =
            smartctl_lsblk::probe_single_smartctl_readonly(&result.dev_path, Some(&self.pin)).await;
        // A child can outlive a hot-unplug. Never attach its result to a
        // new drive that now happens to have the same /dev name.
        let valid = tokio::task::spawn_blocking(move || self.pin.current())
            .await
            .map_err(|_| DriveQueryError::Unavailable)?;
        if !valid {
            return Err(DriveQueryError::Changed);
        }
        result.smart_status = report.status;
        result.temp_c = result.temp_c.or(report.temp_c);
        result.nvme_wear_percent_used = report.nvme_wear_percent_used;
        result.nvme_available_spare_percent = report.nvme_available_spare_percent;
        result.power_on_hours = report.power_on_hours;
        result.media_errors = report.media_errors;
        Ok(result)
    }
}

fn inventory(
    blocks: &Path,
    controllers: &Path,
    pin: impl Fn(&str) -> Option<BlockIdentity>,
) -> BlockHealthReport {
    let mut report = BlockHealthReport::default();
    for name in sysfs_probe::names(blocks) {
        let before = pin(&name).filter(BlockIdentity::is_disk);
        let Some(row) = sysfs_probe::cached(blocks, controllers, name) else {
            continue;
        };
        if let Some(pin) = before
            && pin.current()
        {
            report.targets.insert(
                row.name.clone(),
                DriveQuery {
                    row: row.clone(),
                    pin,
                },
            );
        }
        report.devices.push(row);
    }
    report
}

pub async fn probe_block_devices_health() -> BlockHealthReport {
    tokio::task::spawn_blocking(|| {
        let mut report = inventory(
            Path::new(BLOCKS),
            Path::new(CONTROLLERS),
            BlockIdentity::capture,
        );
        report.smartctl_installed = crate::cmd_env::resolve_polkit_target("smartctl")
            .is_some_and(|path| crate::polkit::trusted_executable(&path));
        report
    })
    .await
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_ops::create_unique_stage_dir;
    use std::fs;

    #[test]
    fn refreshing_inventory_never_collects_live_temperature_serial_or_link_information() {
        let stage = create_unique_stage_dir("health-metadata").unwrap();
        let root = &stage.0;
        for disk in ["sda", "sdb"] {
            let dir = root.join(disk);
            fs::create_dir_all(dir.join("device/hwmon0")).unwrap();
            fs::write(dir.join("device/serial"), "private").unwrap();
            fs::write(dir.join("device/firmware_rev"), "not-cached").unwrap();
            fs::write(dir.join("device/hwmon0/temp1_input"), "50000").unwrap();
        }
        let report = inventory(root, root, |_| None);
        assert_eq!(report.devices.len(), 2);
        for row in &report.devices {
            assert_eq!(
                row.smart_status,
                crate::timers_smart::SmartHealthStatus::NotChecked
            );
            assert!(row.serial.is_none() && row.firmware_rev.is_none() && row.temp_c.is_none());
            assert!(report.query(row).is_none());
        }
        let mut one = report.devices[0].clone();
        sysfs_probe::details(&mut one, root, root);
        assert_eq!(one.temp_c, Some(50.0));
        assert!(one.serial.is_none() && report.devices[1].temp_c.is_none());
        let public = serde_json::to_string(&report).unwrap();
        assert!(
            !public.contains("private")
                && !public.contains("targets")
                && !public.contains("not-cached")
        );
    }
}
