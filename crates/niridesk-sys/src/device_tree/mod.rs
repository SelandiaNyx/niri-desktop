//! Zero-Subprocess PCIe / IOMMU & USB Hardware Device Tree, Sanitized System Diagnostic
//! Report Generator, and Unified Per-App Launch Recipes (`device_tree`).
//!
//! - **Submodule layout**:
//!   - `pcie`: `/sys/bus/pci/devices` + bounded `/usr/share/hwdata/pci.ids` topology engine.
//!   - `usb`: `/sys/bus/usb/devices` + bounded `/usr/share/hwdata/usb.ids` topology & speed inspector.
//!   - `redact`: diagnostic PII & network redaction pipeline (`$HOME`, `$USER`, serials, MAC, IPv4/IPv6).
//!   - `report`: structured Markdown diagnostic snapshot & host probe renderer.
//!   - `launch_profiles`: `$XDG_STATE_HOME/niridesk/app_launch_profiles.json` validation & atomic store.
//! - **Explicitly does NOT touch**: Never invokes `lspci`, `lsusb`, `pkexec`, or subprocesses,
//!   never reads `/sys/.../serial` or `/etc/machine-id`, and never alters live `/sys` or `/etc`.
//! - **Fault-isolation & safety boundaries**: Bounded reads (`8 MiB` hwdata IDs, `2 MiB` profile
//!   JSON), strict `^[A-Z_][A-Z0-9_]*$` env var naming rejecting `LD_*`/`PATH`/`BASH_ENV`/newlines/NUL,
//!   and atomic `0o600` profile persistence isolated from other state files.

mod launch_profiles;
mod pcie;
mod redact;
mod report;
mod sanitize_hw;
mod usb;

#[cfg(test)]
mod tests;

pub const PCI_SYSFS_ROOT: &str = "/sys/bus/pci/devices";
pub const USB_SYSFS_ROOT: &str = "/sys/bus/usb/devices";
pub const PCI_IDS_PATH: &str = "/usr/share/hwdata/pci.ids";
pub const USB_IDS_PATH: &str = "/usr/share/hwdata/usb.ids";
pub const APP_LAUNCH_PROFILES_FILENAME: &str = "app_launch_profiles.json";

pub(super) const MAX_HWDATA_IDS_BYTES: u64 = 8 * 1024 * 1024;
pub(super) const MAX_PROFILE_JSON_BYTES: u64 = 2 * 1024 * 1024;
pub(super) const MAX_CUSTOM_ENV_VALUE_BYTES: usize = 4096;
pub(crate) const MAX_CUSTOM_ENV_OVERRIDES: usize = 128;
pub(super) const MAX_CUSTOM_ENV_NAME_BYTES: usize = 128;

pub use launch_profiles::{
    AppLaunchProfile, load_app_launch_profiles, set_app_launch_profile,
    validate_app_launch_profile, validate_env_var_name, validate_env_var_value,
};
pub use pcie::{PcieDeviceInfo, probe_pcie_devices, probe_pcie_devices_in};
pub use redact::sanitize_diagnostic_text;
pub use report::{
    DiagnosticGpuSummary, DiagnosticReportSnapshot, generate_sanitized_diagnostic_report,
    render_sanitized_diagnostic_report,
};
pub use usb::{UsbDeviceNode, probe_usb_tree, probe_usb_tree_in};
