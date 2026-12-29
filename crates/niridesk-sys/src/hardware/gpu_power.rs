//! Read-only eligibility checks for DRM and hwmon. Queries such as
//! Intel xe fdinfo, PCIe link width, or an NVIDIA management client can
//! resume hardware or prevent runtime suspend, even without writing files.
//! No changes to power/control, PCI config, DRM clients or driver settings.

use super::types::read_trimmed_sysfs;
use crate::fs_safe::runtime_power::{State, may_sample};
use crate::hardware_control::{SensorCategory, classify_hwmon_chip};
use std::{fs, path::Path};

fn driving_display(device: &Path) -> bool {
    let Ok(entries) = fs::read_dir(device.join("drm")) else {
        return false;
    };
    for card in entries.flatten() {
        let name = card.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name
            .strip_prefix("card")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let Ok(ports) = fs::read_dir(card.path()) else {
            continue;
        };
        let prefix = format!("{name}-");
        // Both attributes are cached connector state. "connected" alone
        // also describes an unused cable or a disabled internal panel.
        if ports.flatten().any(|port| {
            port.file_name()
                .as_encoded_bytes()
                .starts_with(prefix.as_bytes())
                && read_trimmed_sysfs(&port.path().join("enabled")).as_deref() == Some("enabled")
                && read_trimmed_sysfs(&port.path().join("status")).as_deref() == Some("connected")
        }) {
            return true;
        }
    }
    false
}

pub(super) fn may_poll(device: &Path) -> bool {
    if !may_sample(device) {
        return false;
    }
    // An auto-managed render-only GPU may be active *because* an earlier
    // query woke it. Don't keep it running with the next periodic read.
    match read_trimmed_sysfs(&device.join("power/control")).as_deref() {
        Some("on") => true,
        Some("auto") => driving_display(device),
        _ => false,
    }
}

pub(crate) fn hwmon_allowed(hwmon: &Path, name: &str) -> bool {
    let device = hwmon.join("device");
    if classify_hwmon_chip(name) == SensorCategory::Gpu || device.join("drm").is_dir() {
        return may_poll(&device);
    }
    // A PCI endpoint can be the parent of a class device (notably NVMe).
    // Platform and virtual hwmon nodes have no PCI power_state. Requiring
    // runtime PM support there would hide e.g. motherboard temperatures.
    if device.join("power_state").exists() {
        return may_sample(&device);
    }
    if State::read(&device) == State::Suspended {
        return false;
    }
    if name == "nvme" {
        let pci = device.join("device");
        if pci.exists() {
            return may_sample(&pci);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::sockets::SocketWorkspace;

    #[test]
    fn polling_does_not_pin_an_auto_managed_render_only_gpu() {
        let root = SocketWorkspace::new().unwrap();
        let dev = root.join("device");
        let port = dev.join("drm/card53/card53-DP-17");
        fs::create_dir_all(dev.join("power")).unwrap();
        fs::write(dev.join("power/runtime_status"), "active\n").unwrap();
        assert!(!may_poll(&dev));
        fs::write(dev.join("power/control"), "auto\n").unwrap();
        assert!(!hwmon_allowed(&root, "amdgpu"));
        fs::create_dir_all(&port).unwrap();
        fs::write(port.join("status"), "connected\n").unwrap();
        fs::write(port.join("enabled"), "disabled\n").unwrap();
        assert!(!hwmon_allowed(&root, "new_driver"));
        fs::write(port.join("enabled"), "enabled\n").unwrap();
        assert!(may_poll(&dev));
        fs::write(dev.join("power/runtime_status"), "suspending\n").unwrap();
        assert!(!may_poll(&dev));
        fs::write(dev.join("power/control"), "on\n").unwrap();
        assert!(!may_poll(&dev));
        fs::write(dev.join("power/runtime_status"), "active\n").unwrap();
        fs::remove_file(port.join("enabled")).unwrap();
        assert!(may_poll(&dev));
        fs::write(dev.join("power_state"), "D3cold\n").unwrap();
        assert!(!may_poll(&dev));
    }
}
