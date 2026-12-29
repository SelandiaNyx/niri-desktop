//! Module identity and the minimum blacklist safety floor shared by both
//! sides of the transaction. This module never probes host hardware.
//! Active dependencies need a separate read-only check in the Studio backend.

// Linux __MODULE_NAME_LEN is 64 - sizeof(unsigned long), including the NUL.
// The supported x86_64 kernels have 8-byte longs.
pub const MAX_MODULE_NAME_LEN: usize = 55;

/// Essential filesystem, storage, boot console and input drivers. This is
/// a safety floor across different machines, not a hardware inventory.
#[rustfmt::skip]
pub const CRITICAL_PROTECTED_MODULES: &[&str] = &[
    "ext2", "ext3", "ext4", "jbd2", "btrfs", "xfs", "f2fs", "bcachefs", "zfs",
    "fat", "vfat", "overlay", "squashfs", "loop", "nfs", "nfs_root",
    "nvme", "nvme_core", "nvme_fabrics", "vmd", "ahci", "libahci", "libata",
    "ata_piix", "sd_mod", "scsi_mod", "scsi_common", "sr_mod", "uas", "usb_storage",
    "dm_mod", "dm_crypt", "dm_integrity", "dm_mirror", "dm_raid", "dm_snapshot",
    "dm_thin_pool", "dm_verity", "md_mod", "raid0", "raid1", "raid10", "raid456",
    "mmc_core", "mmc_block", "sdhci", "sdhci_pci", "sdhci_acpi",
    "virtio", "virtio_ring", "virtio_pci", "virtio_blk", "virtio_scsi", "virtio_input",
    "xen_blkfront", "hv_storvsc", "thunderbolt",
    "usbcore", "usb_common", "xhci_hcd", "xhci_pci", "ehci_hcd", "ehci_pci",
    "ohci_hcd", "ohci_pci", "uhci_hcd", "hid", "hid_generic", "usbhid", "evdev",
    "i8042", "atkbd", "serio", "serio_raw", "psmouse", "i2c_hid", "i2c_hid_acpi",
    "i2c_core", "input_core", "drm", "drm_kms_helper", "fbcon", "simpledrm",
];

pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > MAX_MODULE_NAME_LEN
        || name.starts_with('-')
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err("invalid kernel module name".into());
    }
    Ok(())
}

// libkmod normalizes hyphens but preserves case, including in real module
// names such as iTCO_wdt. Never remove a differently cased handwritten row.
pub(super) fn key(name: &str) -> String {
    name.replace('-', "_")
}

pub fn same_module(left: &str, right: &str) -> bool {
    left.bytes()
        .map(normalized)
        .eq(right.bytes().map(normalized))
}

fn normalized(byte: u8) -> u8 {
    if byte == b'-' { b'_' } else { byte }
}

/// Be deliberately conservative for the protection check even when a
/// differently cased name would not match the real module on this machine.
pub fn is_critical(name: &str) -> bool {
    let key = key(name.trim());
    CRITICAL_PROTECTED_MODULES
        .iter()
        .any(|protected| protected.eq_ignore_ascii_case(&key))
}
