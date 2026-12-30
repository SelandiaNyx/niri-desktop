//! Independent worker-side hardware controls. Supply identity, current USB
//! and charge values use separate guards and journals. ZRAM and maintenance
//! expose their own readback. Login policy belongs to config_manager.
//! No automatic boot rules, broad device reprobes or session reloads.

pub mod charge;
mod hwmon_sensors;
pub(crate) mod journal;
mod maintenance;
mod power_probe;
pub mod supply;
pub mod usb_autosuspend;
mod zram;

#[cfg(test)]
mod tests;

pub use hwmon_sensors::{
    HwmonSensorReading, SensorCategory, SensorQuery, StudioSensors, classify_hwmon_chip,
    probe_all_hwmon_sensors, probe_all_hwmon_sensors_in, probe_studio_sensors,
};
pub use maintenance::{
    MaintenanceChange, MaintenanceField, MaintenanceIssue, MaintenanceKind, MaintenanceOutcome,
    MaintenanceStatus, read_maintenance_status,
};
pub use power_probe::{ZRAM_GENERATOR_CONF_PATH, ZRAM_GENERATOR_DROPIN_PATH, probe_zram0_runtime};
pub use usb_autosuspend::validate_usb_hex_id;

pub use zram::{ZramConfig, ZramError, ZramReview};
