//! Universal peripheral `uaccess` udev rule template, bounded rule probe, and symlink-guarded
//! Polkit installation helper for `/etc/udev/rules.d/65-niridesk-rgb.rules`.

use std::path::Path;

use crate::deep_kernel::{backup_etc_file_if_readable, run_pkexec_sync};
use crate::fs_safe;
use crate::system_ops::{
    SystemOpsError, ensure_command_available, validate_ini_or_conf_text,
    validate_staged_polkit_file, write_staged_polkit_file,
};
use crate::wireless_battery::types::PERIPHERAL_UDEV_RULES_PATH;

const MAX_UDEV_RULE_BYTES: usize = 64 * 1024;

pub(super) const PERIPHERAL_UDEV_PKEXEC_SCRIPT: &str = "\
set -eu; \
[ ! -L /etc/udev/rules.d/65-niridesk-rgb.rules ]; \
install -Dm0644 \"$1\" /etc/udev/rules.d/65-niridesk-rgb.rules; \
udevadm control --reload-rules; \
udevadm trigger --action=change --subsystem-match=hidraw --property-match=ID_VENDOR_ID=0cf2 || true; \
udevadm trigger --action=change --subsystem-match=hidraw --property-match=ID_VENDOR_ID=0416 || true; \
udevadm trigger --action=change --subsystem-match=hidraw --property-match=ID_VENDOR_ID=1532 || true; \
udevadm trigger --action=change --subsystem-match=usb --attr-match=idVendor=0cf2 || true; \
udevadm trigger --action=change --subsystem-match=usb --attr-match=idVendor=0416 || true; \
udevadm settle --timeout=3 || true";

const UNIVERSAL_PERIPHERAL_UDEV_RULES: &str = "\
# NiriDesk · Unprivileged active-seat access (`uaccess`) for motherboard ARGB,\n\
# Maxsun USB HID, and Razer wired/wireless mice & dongles (`niridesk-rgb` & `niridesk-sys`).\n\
# Install target: /etc/udev/rules.d/65-niridesk-rgb.rules (must sort before 73-seat-late.rules for uaccess ACL)\n\
\n\
# ENE Technology, Inc. MS-ARGB (motherboard ARGB USB HID controller)\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"0cf2\", ATTRS{idProduct}==\"7750\", MODE=\"0660\", TAG+=\"uaccess\"\n\
SUBSYSTEM==\"usb\", ENV{DEVTYPE}==\"usb_device\", ATTR{idVendor}==\"0cf2\", ATTR{idProduct}==\"7750\", MODE=\"0660\", TAG+=\"uaccess\"\n\
\n\
# Winbond Electronics Corp. / Maxsun USB_HID\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"0416\", ATTRS{idProduct}==\"5021\", MODE=\"0660\", TAG+=\"uaccess\"\n\
SUBSYSTEM==\"usb\", ENV{DEVTYPE}==\"usb_device\", ATTR{idVendor}==\"0416\", ATTR{idProduct}==\"5021\", MODE=\"0660\", TAG+=\"uaccess\"\n\
\n\
# Razer USA, Ltd. (1532:*) mouse HID interface only (bInterfaceClass 03 / SubClass 01 / Protocol 02)\n\
# Matches modalias on the single USB interface device (ATTRS across parent+grandparent never matches).\n\
# Avoids exposing Razer keyboard/macro HID interfaces (Protocol 01) or raw usbfs to unprivileged apps.\n\
KERNEL==\"hidraw*\", SUBSYSTEM==\"hidraw\", SUBSYSTEMS==\"usb\", ATTRS{modalias}==\"usb:v1532p*ic03isc01ip02*\", MODE=\"0660\", TAG+=\"uaccess\"\n";

/// Return the exact universal peripheral `uaccess` udev rules matching `systemd/udev/65-niridesk-rgb.rules`
/// (ENE MS-ARGB `0cf2:7750`, Maxsun `0416:5021`, and universal Razer `1532:*`).
pub fn render_universal_peripheral_udev_rules() -> &'static str {
    UNIVERSAL_PERIPHERAL_UDEV_RULES
}

/// Return `true` when `path` exists and contains an active Razer mouse rule (`1532` + mouse interface).
pub fn probe_peripheral_udev_rule_installed_in(path: &Path) -> bool {
    let Ok(raw) = fs_safe::read_string_bounded_strict(path, MAX_UDEV_RULE_BYTES, false) else {
        return false;
    };
    raw.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && (trimmed.contains("ATTRS{modalias}==\"usb:v1532p*ic03isc01ip02*\"")
                || trimmed.contains("ATTRS{idVendor}==\"1532\""))
    })
}

/// Return `true` when `/etc/udev/rules.d/65-niridesk-rgb.rules` exists and contains the active Razer rule.
pub fn probe_peripheral_udev_rule_installed() -> bool {
    probe_peripheral_udev_rule_installed_in(Path::new(PERIPHERAL_UDEV_RULES_PATH))
}

/// Build validated `pkexec` argv for installing `/etc/udev/rules.d/65-niridesk-rgb.rules` and
/// reloading/triggering `hidraw` + `usb` udev rules.
pub fn build_peripheral_udev_polkit_args(
    staged_path: &Path,
) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        PERIPHERAL_UDEV_PKEXEC_SCRIPT.to_string(),
        "niridesk-udev-periph".to_string(),
        staged_path.to_string_lossy().into_owned(),
    ])
}

/// Install the universal peripheral `uaccess` udev rules (`65-niridesk-rgb.rules`), backing up any
/// existing file first and reloading `hidraw` + `usb` ACLs via Polkit.
pub fn install_peripheral_udev_rules_via_polkit() -> Result<(), SystemOpsError> {
    if !ensure_command_available("install") || !ensure_command_available("udevadm") {
        return Err(SystemOpsError::CommandFailed(
            "install or udevadm is unavailable".into(),
        ));
    }

    let rules_path = Path::new(PERIPHERAL_UDEV_RULES_PATH);
    let rendered = render_universal_peripheral_udev_rules();
    validate_ini_or_conf_text(rendered)?;
    backup_etc_file_if_readable(rules_path, "etc.udev_peripheral_rgb")?;

    let staged = write_staged_polkit_file(rendered.as_bytes())?;
    let args = build_peripheral_udev_polkit_args(&staged.file_path)?;
    let _ = run_pkexec_sync(&args)?;
    Ok(())
}
