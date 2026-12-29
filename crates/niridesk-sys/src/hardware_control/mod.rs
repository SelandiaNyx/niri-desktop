//! Full-System `hwmon` Thermal & Fan Matrix, USB Anti-Autosuspend Control, Laptop Battery
//! Charge Thresholds, `logind` Power/Lid Policies, ZRAM & Memory Guards (`hardware_control`).
//!
//! - **What this file owns**: Thin facade re-exporting all public APIs across:
//!   - [`hwmon_sensors`]: dynamic `hwmon` thermal & active fan sensor probing.
//!   - [`usb_autosuspend`]: USB peripheral discovery and `66-niridesk-usb-no-autosuspend.rules` Polkit writes.
//!   - [`supply`]: pin the system batteries and aggregate like units for all desktop clients.
//!   - [`power_probe`]: battery, `logind`, ZRAM, and maintenance-unit read-only probes.
//!   - [`power_mutations`]: validated Polkit writers for `logind`, battery thresholds.
//!   - [`maintenance`]: exact vendor services with separate start and install checks.
//!   - [`zram`]: review and save a validated swap drop-in without restarting active devices.
//! - **Explicitly does NOT touch**: Never renders GTK UI, never executes `pkexec` or writes to
//!   live `/etc` or `/sys` inside unit tests, never alters HID RGB peripherals (`niridesk-rgb` /
//!   permissions), and never touches unrelated `logind` drop-ins or core units.
//! - **Fault-isolation & safety boundaries**: Dedicated isolated drop-in files (`66-*`, `50-*`,
//!   `98-*`) ensure disabling or removing any edge policy leaves desktop/boot untouched; strict
//!   4-hex USB VID:PID, `BAT*` battery name, ZRAM expression/algorithm, and unit allowlist checks
//!   prevent shell/config injection; backup-first `0600` staged Polkit writes protect `/etc`.

mod hwmon_sensors;
mod maintenance;
mod power_mutations;
mod power_probe;
pub mod supply;
mod usb_autosuspend;
mod zram;

#[cfg(test)]
mod tests;

pub use hwmon_sensors::{
    HwmonSensorReading, SensorCategory, classify_hwmon_chip, probe_all_hwmon_sensors,
    probe_all_hwmon_sensors_in,
};
pub use maintenance::{
    MaintenanceChange, MaintenanceField, MaintenanceIssue, MaintenanceKind,
    MaintenanceOutcome, MaintenanceStatus, read_maintenance_status,
};
pub use power_mutations::{
    apply_logind_power_policy_via_polkit,
    build_battery_threshold_polkit_args, build_logind_power_polkit_args,
    render_battery_threshold_tmpfiles_conf,
    render_logind_power_dropin, set_battery_charge_threshold_via_polkit,
    validate_battery_name,
};
pub use power_probe::{
    BATTERY_THRESHOLD_TMPFILES_PATH, LOGIND_POWER_DROPIN_PATH, PowerHardwareStatus, PowerKeyAction,
    PowerProbePaths, ZRAM_GENERATOR_CONF_PATH, ZRAM_GENERATOR_DROPIN_PATH,
    probe_power_hardware_status, probe_power_hardware_status_in, probe_zram0_runtime,
};
pub use usb_autosuspend::{
    USB_NO_AUTOSUSPEND_RULES_PATH, UsbPeripheralInfo, build_usb_autosuspend_polkit_args,
    parse_usb_no_autosuspend_rules, probe_usb_peripherals, probe_usb_peripherals_in,
    render_usb_no_autosuspend_rules, set_usb_no_autosuspend_via_polkit, validate_usb_hex_id,
};

pub use zram::{ZramConfig, ZramError, ZramReview};
