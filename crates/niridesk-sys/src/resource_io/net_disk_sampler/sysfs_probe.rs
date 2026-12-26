//! Symlink-safe `/sys/class/net` interface classification and `/sys/block` whole-disk discovery.
//!
//! - **What this file owns**: [`classify_net_interface_in`] and [`discover_physical_whole_disks_in`].
//! - **Explicitly does NOT own**: `/proc` text parsing (`proc_parse.rs`) or delta rate math
//!   (`sampler.rs`).
//! - **Safety & degradation boundaries**: All sysfs attribute reads use `O_NONBLOCK` bounded reads
//!   without `O_NOFOLLOW` so `/sys/class/*` and `/sys/block/*` symlinks resolve cleanly. Entry names
//!   are validated against path traversal (`..`, `/`, `\`, NUL) before joining onto sysfs roots.
//!   `.take(MAX_PHYSICAL_DISKS)` runs strictly *after* filtering out virtual, optical, hidden, and
//!   partition nodes.

use std::collections::HashMap;
use std::fs::{self, DirEntry};
use std::path::Path;

use super::super::types::{NetInterfaceKind, PhysicalDiskMeta, SECTOR_BYTES};
use super::sanitize::{
    MAX_DISK_MODEL_CHARS, MAX_DISK_NAME_CHARS, MAX_IFACE_NAME_CHARS, MAX_OPERSTATE_CHARS,
    MAX_PHYSICAL_DISKS, MAX_SYS_BLOCK_DIR_SCAN, MAX_SYSFS_ATTR_BYTES, MAX_UEVENT_LINES,
    is_safe_sysfs_entry_name, read_sysfs_bounded, read_sysfs_sanitized, read_sysfs_trimmed,
    sanitize_single_line,
};

/// Classify a network interface dynamically using `<sys_net_root>/<iface>` metadata.
pub fn classify_net_interface_in(
    sys_net_root: &Path,
    iface: &str,
) -> (NetInterfaceKind, String, bool) {
    let clean_iface = sanitize_single_line(iface, MAX_IFACE_NAME_CHARS).unwrap_or_default();
    if clean_iface != iface || !is_safe_sysfs_entry_name(&clean_iface, MAX_IFACE_NAME_CHARS) {
        return (NetInterfaceKind::Other, "unknown".to_string(), false);
    }

    let iface_dir = sys_net_root.join(&clean_iface);
    let operstate = read_sysfs_sanitized(&iface_dir.join("operstate"), MAX_OPERSTATE_CHARS)
        .unwrap_or_else(|| "unknown".to_string())
        .to_ascii_lowercase();
    let if_type = read_sysfs_trimmed(&iface_dir.join("type")).and_then(|s| s.parse::<u32>().ok());
    let flags = read_sysfs_trimmed(&iface_dir.join("flags")).and_then(|s| {
        let hex = s.trim_start_matches("0x").trim_start_matches("0X");
        u32::from_str_radix(hex, 16).ok()
    });
    let uevent = read_sysfs_bounded(&iface_dir.join("uevent"), MAX_SYSFS_ATTR_BYTES)
        .unwrap_or_default();
    let devtype = uevent.lines().take(MAX_UEVENT_LINES).find_map(|line| {
        line.strip_prefix("DEVTYPE=")
            .and_then(|v| sanitize_single_line(v, MAX_OPERSTATE_CHARS))
            .map(|v| v.to_ascii_lowercase())
    });

    let kind = if clean_iface == "lo" || if_type == Some(772) {
        NetInterfaceKind::Loopback
    } else if iface_dir.join("wireless").exists()
        || devtype.as_deref() == Some("wlan")
        || clean_iface.starts_with("wl")
    {
        NetInterfaceKind::Wireless
    } else if devtype.as_deref() == Some("wireguard")
        || if_type == Some(65534)
        || is_vpn_interface_name(&clean_iface)
    {
        NetInterfaceKind::Vpn
    } else if devtype.as_deref() == Some("bridge") || is_virtual_bridge_name(&clean_iface) {
        NetInterfaceKind::VirtualBridge
    } else if iface_dir.join("device").exists()
        || clean_iface.starts_with("en")
        || clean_iface.starts_with("eth")
    {
        NetInterfaceKind::Ethernet
    } else {
        NetInterfaceKind::Other
    };

    // Kernel tunnel/VPN devices (WireGuard/TUN/Tailscale) often report `operstate = "unknown"`
    // while `IFF_UP` (`0x1`) is active in `flags`.
    let iff_up = flags.is_some_and(|f| (f & 0x1) != 0);
    let is_up =
        operstate == "up" || (kind == NetInterfaceKind::Vpn && operstate == "unknown" && iff_up);

    (kind, operstate, is_up)
}

fn is_vpn_interface_name(iface: &str) -> bool {
    iface.starts_with("wg")
        || iface.starts_with("tailscale")
        || iface.starts_with("tun")
        || iface.starts_with("tap")
        || iface.starts_with("ppp")
        || iface.starts_with("zt")
        || iface.starts_with("proton")
        || iface.starts_with("mullvad")
}

fn is_virtual_bridge_name(iface: &str) -> bool {
    iface.starts_with("docker")
        || iface.starts_with("br-")
        || iface.starts_with("veth")
        || iface.starts_with("virbr")
        || iface.starts_with("waydroid")
        || iface.starts_with("cni-")
        || iface.starts_with("podman")
        || iface.starts_with("lxc")
}

/// Discover real physical whole-disk block devices dynamically from `/sys/block` without
/// hardcoding any device names (`nvme0n1`, `sda`, `vda`, `mmcblk0`, etc.).
///
/// `.take(MAX_PHYSICAL_DISKS)` is applied strictly *after* `.filter_map` so virtual/loop/zram
/// noise entries never starve real physical drives.
pub fn discover_physical_whole_disks_in(
    sys_block_root: &Path,
    sys_nvme_root: &Path,
) -> HashMap<String, PhysicalDiskMeta> {
    let Ok(entries) = fs::read_dir(sys_block_root) else {
        return HashMap::new();
    };

    entries
        .flatten()
        .take(MAX_SYS_BLOCK_DIR_SCAN)
        .filter_map(|entry| probe_physical_whole_disk(&entry, sys_nvme_root))
        .take(MAX_PHYSICAL_DISKS)
        .collect()
}

fn probe_physical_whole_disk(
    entry: &DirEntry,
    sys_nvme_root: &Path,
) -> Option<(String, PhysicalDiskMeta)> {
    let raw_name = entry.file_name().to_str()?.to_owned();
    let name = sanitize_single_line(&raw_name, MAX_DISK_NAME_CHARS)?;
    if !is_safe_sysfs_entry_name(&raw_name, MAX_DISK_NAME_CHARS)
        || !is_safe_sysfs_entry_name(&name, MAX_DISK_NAME_CHARS)
        || is_excluded_virtual_or_optical_block(&name)
    {
        return None;
    }

    let block_dir = entry.path();
    // Exclude partition nodes, hidden nodes, and virtual block devices (`/devices/virtual/block`).
    if block_dir.join("partition").exists() {
        return None;
    }
    if read_sysfs_trimmed(&block_dir.join("hidden")).as_deref() == Some("1") {
        return None;
    }
    if let Ok(canon) = fs::canonicalize(&block_dir)
        && canon.to_string_lossy().contains("/devices/virtual/block")
    {
        return None;
    }
    let dev_dir = block_dir.join("device");
    if !dev_dir.exists() {
        return None;
    }
    // Skip SCSI CD/DVD-ROM devices (`TYPE_ROM == 5`).
    if read_sysfs_trimmed(&dev_dir.join("type")).as_deref() == Some("5") {
        return None;
    }

    let sectors = read_sysfs_trimmed(&block_dir.join("size"))
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    if sectors == 0 {
        return None;
    }

    let rotational = read_sysfs_trimmed(&block_dir.join("queue/rotational"))
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0)
        != 0;
    let model = read_sysfs_sanitized(&dev_dir.join("model"), MAX_DISK_MODEL_CHARS).or_else(|| {
        nvme_controller_stem(&name).and_then(|ctrl| {
            read_sysfs_sanitized(&sys_nvme_root.join(ctrl).join("model"), MAX_DISK_MODEL_CHARS)
        })
    });

    Some((
        name.clone(),
        PhysicalDiskMeta {
            name,
            model,
            size_bytes: sectors.saturating_mul(SECTOR_BYTES),
            rotational,
        },
    ))
}

fn is_excluded_virtual_or_optical_block(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "loop", "zram", "ram", "dm-", "md", "nbd", "sr", "fd", "brd",
    ];
    PREFIXES.iter().any(|p| name.starts_with(p))
}

fn nvme_controller_stem(block_name: &str) -> Option<String> {
    let rest = block_name.strip_prefix("nvme")?;
    let (ctrl, _) = rest.split_once('n')?;
    if !ctrl.is_empty() && ctrl.chars().all(|c| c.is_ascii_digit()) {
        Some(format!("nvme{ctrl}"))
    } else {
        None
    }
}
