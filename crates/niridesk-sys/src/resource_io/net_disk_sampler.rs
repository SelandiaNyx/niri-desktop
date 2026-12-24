//! Zero-subprocess `/proc/net/dev`, `/sys/class/net`, `/proc/diskstats`, and `/sys/block` sampler.
//!
//! - **What this file owns**: [`ResourceIoSampler`], [`compute_resource_io_snapshot`],
//!   [`parse_proc_net_dev`], [`classify_net_interface_in`], [`parse_proc_diskstats`], and
//!   [`discover_physical_whole_disks_in`].
//! - **Explicitly does NOT own**: Per-process FD or socket inspection (`process_sockets.rs`,
//!   `process_inspect.rs`).
//! - **Hardware-zero-hardcoding boundary**: Discovers NICs and physical whole disks dynamically;
//!   counter resets or sub-20ms delta intervals saturate cleanly to `0.0`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::types::{
    DiskIoRate, MIN_DELTA_SECS, NetInterfaceIoRate, NetInterfaceKind, PhysicalDiskMeta,
    RawDiskStatCounters, RawNetDevCounters, ResourceIoSnapshot, SECTOR_BYTES,
};

/// Stateful zero-subprocess sampler computing delta Network & Disk I/O rates from `/proc` + `/sys`.
pub struct ResourceIoSampler {
    proc_net_dev_path: PathBuf,
    proc_diskstats_path: PathBuf,
    sys_class_net_root: PathBuf,
    sys_block_root: PathBuf,
    sys_nvme_root: PathBuf,
    prev_at: Option<Instant>,
    prev_net: HashMap<String, RawNetDevCounters>,
    prev_disks: HashMap<String, RawDiskStatCounters>,
}

impl Default for ResourceIoSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl ResourceIoSampler {
    /// Construct a sampler targeting standard Linux `/proc` and `/sys` roots and prime `t0` baselines.
    pub fn new() -> Self {
        Self::with_paths(
            PathBuf::from("/proc/net/dev"),
            PathBuf::from("/proc/diskstats"),
            PathBuf::from("/sys/class/net"),
            PathBuf::from("/sys/block"),
            PathBuf::from("/sys/class/nvme"),
        )
    }

    /// Construct a sampler against custom fixture paths (used by temp-dir unit tests) and prime `t0`.
    pub fn with_paths(
        proc_net_dev_path: PathBuf,
        proc_diskstats_path: PathBuf,
        sys_class_net_root: PathBuf,
        sys_block_root: PathBuf,
        sys_nvme_root: PathBuf,
    ) -> Self {
        let mut sampler = Self {
            proc_net_dev_path,
            proc_diskstats_path,
            sys_class_net_root,
            sys_block_root,
            sys_nvme_root,
            prev_at: None,
            prev_net: HashMap::new(),
            prev_disks: HashMap::new(),
        };
        sampler.prime();
        sampler
    }

    /// Capture a fresh `t0` baseline without computing stale deltas across long sleep/pause intervals.
    pub fn prime(&mut self) {
        self.prime_at(Instant::now());
    }

    /// Capture a fresh `t0` baseline at an explicit timestamp.
    pub fn prime_at(&mut self, at: Instant) {
        self.prev_net = fs::read_to_string(&self.proc_net_dev_path)
            .map(|raw| {
                parse_proc_net_dev(&raw)
                    .into_iter()
                    .map(|c| (c.interface.clone(), c))
                    .collect()
            })
            .unwrap_or_default();
        self.prev_disks = fs::read_to_string(&self.proc_diskstats_path)
            .map(|raw| {
                parse_proc_diskstats(&raw)
                    .into_iter()
                    .map(|c| (c.device.clone(), c))
                    .collect()
            })
            .unwrap_or_default();
        self.prev_at = Some(at);
    }

    /// Sample live delta network throughput, disk throughput, and IOPS cleanly.
    pub fn sample(&mut self) -> ResourceIoSnapshot {
        self.sample_at(Instant::now())
    }

    /// Deterministic sampling entry point taking an explicit `Instant` for unit tests.
    pub fn sample_at(&mut self, now: Instant) -> ResourceIoSnapshot {
        let dt_secs = self
            .prev_at
            .map(|prev| now.saturating_duration_since(prev).as_secs_f64())
            .filter(|&dt| dt >= MIN_DELTA_SECS);

        let raw_net = fs::read_to_string(&self.proc_net_dev_path)
            .map(|raw| parse_proc_net_dev(&raw))
            .unwrap_or_default();
        let raw_disks = fs::read_to_string(&self.proc_diskstats_path)
            .map(|raw| parse_proc_diskstats(&raw))
            .unwrap_or_default();

        let phys_disk_meta =
            discover_physical_whole_disks_in(&self.sys_block_root, &self.sys_nvme_root);

        let snapshot = compute_resource_io_snapshot(
            &raw_net,
            &self.prev_net,
            &self.sys_class_net_root,
            &raw_disks,
            &self.prev_disks,
            &phys_disk_meta,
            dt_secs,
        );

        self.prev_net = raw_net
            .into_iter()
            .map(|c| (c.interface.clone(), c))
            .collect();
        self.prev_disks = raw_disks
            .into_iter()
            .map(|c| (c.device.clone(), c))
            .collect();
        self.prev_at = Some(now);

        snapshot
    }
}

/// Compute delta network and physical-disk I/O rates from raw `prev`/`cur` counter sets.
pub fn compute_resource_io_snapshot(
    cur_net: &[RawNetDevCounters],
    prev_net: &HashMap<String, RawNetDevCounters>,
    sys_class_net_root: &Path,
    cur_disks: &[RawDiskStatCounters],
    prev_disks: &HashMap<String, RawDiskStatCounters>,
    phys_disk_meta: &HashMap<String, PhysicalDiskMeta>,
    dt_secs: Option<f64>,
) -> ResourceIoSnapshot {
    let mut primary_ifaces = Vec::new();
    let mut virtual_fallback_ifaces = Vec::new();

    for cur in cur_net {
        let (kind, operstate, is_up) = classify_net_interface_in(sys_class_net_root, &cur.interface);
        let is_loopback = kind == NetInterfaceKind::Loopback;
        if is_loopback {
            continue;
        }

        let (rx_bps, tx_bps, rx_pps, tx_pps) = match (dt_secs, prev_net.get(&cur.interface)) {
            (Some(dt), Some(prev)) if dt >= MIN_DELTA_SECS => (
                delta_rate(cur.rx_bytes, prev.rx_bytes, dt),
                delta_rate(cur.tx_bytes, prev.tx_bytes, dt),
                delta_rate(cur.rx_packets, prev.rx_packets, dt),
                delta_rate(cur.tx_packets, prev.tx_packets, dt),
            ),
            _ => (0.0, 0.0, 0.0, 0.0),
        };

        let entry = NetInterfaceIoRate {
            interface: cur.interface.clone(),
            kind,
            is_loopback,
            is_up,
            operstate,
            rx_bytes_per_sec: rx_bps,
            tx_bytes_per_sec: tx_bps,
            rx_packets_per_sec: rx_pps,
            tx_packets_per_sec: tx_pps,
            total_rx_bytes: cur.rx_bytes,
            total_tx_bytes: cur.tx_bytes,
        };

        if matches!(
            kind,
            NetInterfaceKind::Ethernet | NetInterfaceKind::Wireless | NetInterfaceKind::Vpn
        ) || (kind == NetInterfaceKind::Other && (is_up || cur.rx_bytes > 0 || cur.tx_bytes > 0))
        {
            primary_ifaces.push(entry);
        } else if kind == NetInterfaceKind::VirtualBridge
            && (rx_bps > 0.0 || tx_bps > 0.0)
        {
            virtual_fallback_ifaces.push(entry);
        }
    }

    let mut net_interfaces = if !primary_ifaces.is_empty() {
        primary_ifaces
    } else {
        virtual_fallback_ifaces
    };

    net_interfaces.sort_by(|a, b| {
        let a_rate = a.rx_bytes_per_sec + a.tx_bytes_per_sec;
        let b_rate = b.rx_bytes_per_sec + b.tx_bytes_per_sec;
        b.is_up
            .cmp(&a.is_up)
            .then_with(|| {
                b_rate
                    .partial_cmp(&a_rate)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.interface.cmp(&b.interface))
    });

    let mut total_rx_bytes_per_sec = 0.0_f64;
    let mut total_tx_bytes_per_sec = 0.0_f64;
    let mut total_rx_packets_per_sec = 0.0_f64;
    let mut total_tx_packets_per_sec = 0.0_f64;
    for nic in &net_interfaces {
        if nic.is_up || nic.rx_bytes_per_sec > 0.0 || nic.tx_bytes_per_sec > 0.0 {
            total_rx_bytes_per_sec += nic.rx_bytes_per_sec;
            total_tx_bytes_per_sec += nic.tx_bytes_per_sec;
            total_rx_packets_per_sec += nic.rx_packets_per_sec;
            total_tx_packets_per_sec += nic.tx_packets_per_sec;
        }
    }

    let mut physical_disks = Vec::new();
    let mut total_disk_read_bytes_per_sec = 0.0_f64;
    let mut total_disk_write_bytes_per_sec = 0.0_f64;
    let mut total_disk_read_iops = 0.0_f64;
    let mut total_disk_write_iops = 0.0_f64;

    for cur in cur_disks {
        let Some(meta) = phys_disk_meta.get(&cur.device) else {
            continue;
        };
        let (r_bps, w_bps, r_iops, w_iops) = match (dt_secs, prev_disks.get(&cur.device)) {
            (Some(dt), Some(prev)) if dt >= MIN_DELTA_SECS => (
                delta_rate(
                    cur.sectors_read.saturating_mul(SECTOR_BYTES),
                    prev.sectors_read.saturating_mul(SECTOR_BYTES),
                    dt,
                ),
                delta_rate(
                    cur.sectors_written.saturating_mul(SECTOR_BYTES),
                    prev.sectors_written.saturating_mul(SECTOR_BYTES),
                    dt,
                ),
                delta_rate(cur.reads_completed, prev.reads_completed, dt),
                delta_rate(cur.writes_completed, prev.writes_completed, dt),
            ),
            _ => (0.0, 0.0, 0.0, 0.0),
        };

        total_disk_read_bytes_per_sec += r_bps;
        total_disk_write_bytes_per_sec += w_bps;
        total_disk_read_iops += r_iops;
        total_disk_write_iops += w_iops;

        physical_disks.push(DiskIoRate {
            device: cur.device.clone(),
            model: meta.model.clone(),
            size_bytes: meta.size_bytes,
            rotational: meta.rotational,
            read_bytes_per_sec: r_bps,
            write_bytes_per_sec: w_bps,
            read_iops: r_iops,
            write_iops: w_iops,
            total_iops: r_iops + w_iops,
            io_in_progress: cur.io_in_progress,
            total_read_bytes: cur.sectors_read.saturating_mul(SECTOR_BYTES),
            total_write_bytes: cur.sectors_written.saturating_mul(SECTOR_BYTES),
        });
    }

    physical_disks.sort_by(|a, b| a.device.cmp(&b.device));

    ResourceIoSnapshot {
        total_rx_bytes_per_sec,
        total_tx_bytes_per_sec,
        total_rx_packets_per_sec,
        total_tx_packets_per_sec,
        total_disk_read_bytes_per_sec,
        total_disk_write_bytes_per_sec,
        total_disk_read_iops,
        total_disk_write_iops,
        net_interfaces,
        physical_disks,
    }
}

fn delta_rate(cur: u64, prev: u64, dt_secs: f64) -> f64 {
    if cur < prev || dt_secs < MIN_DELTA_SECS {
        return 0.0;
    }
    (cur - prev) as f64 / dt_secs
}

/// Parse `/proc/net/dev` text into per-interface raw byte/packet/error counters.
pub fn parse_proc_net_dev(raw: &str) -> Vec<RawNetDevCounters> {
    let mut out = Vec::new();
    for line in raw.lines() {
        if line.contains('|') {
            continue;
        }
        let Some((iface_part, stats_part)) = line.split_once(':') else {
            continue;
        };
        let iface = iface_part.trim();
        if iface.is_empty() {
            continue;
        }
        let cols: Vec<u64> = stats_part
            .split_whitespace()
            .filter_map(|s| s.parse::<u64>().ok())
            .collect();
        if cols.len() < 12 {
            continue;
        }
        out.push(RawNetDevCounters {
            interface: iface.to_string(),
            rx_bytes: cols[0],
            rx_packets: cols[1],
            rx_errs: cols[2],
            rx_drop: cols[3],
            tx_bytes: cols[8],
            tx_packets: cols[9],
            tx_errs: cols[10],
            tx_drop: cols[11],
        });
    }
    out
}

/// Classify a network interface dynamically using `<sys_net_root>/<iface>` metadata.
pub fn classify_net_interface_in(
    sys_net_root: &Path,
    iface: &str,
) -> (NetInterfaceKind, String, bool) {
    let iface_dir = sys_net_root.join(iface);
    let operstate = read_trimmed(&iface_dir.join("operstate"))
        .unwrap_or_else(|| "unknown".to_string())
        .to_ascii_lowercase();
    let if_type = read_trimmed(&iface_dir.join("type")).and_then(|s| s.parse::<u32>().ok());
    let flags = read_trimmed(&iface_dir.join("flags")).and_then(|s| {
        let hex = s.trim_start_matches("0x").trim_start_matches("0X");
        u32::from_str_radix(hex, 16).ok()
    });
    let uevent = fs::read_to_string(iface_dir.join("uevent")).unwrap_or_default();
    let devtype = uevent.lines().find_map(|line| {
        line.strip_prefix("DEVTYPE=")
            .map(|v| v.trim().to_ascii_lowercase())
    });

    let kind = if iface == "lo" || if_type == Some(772) {
        NetInterfaceKind::Loopback
    } else if iface_dir.join("wireless").exists()
        || devtype.as_deref() == Some("wlan")
        || iface.starts_with("wl")
    {
        NetInterfaceKind::Wireless
    } else if devtype.as_deref() == Some("wireguard")
        || if_type == Some(65534)
        || is_vpn_interface_name(iface)
    {
        NetInterfaceKind::Vpn
    } else if devtype.as_deref() == Some("bridge") || is_virtual_bridge_name(iface) {
        NetInterfaceKind::VirtualBridge
    } else if iface_dir.join("device").exists()
        || iface.starts_with("en")
        || iface.starts_with("eth")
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

/// Parse `/proc/diskstats` text into raw block-device counter rows.
pub fn parse_proc_diskstats(raw: &str) -> Vec<RawDiskStatCounters> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 14 {
            continue;
        }
        let Ok(major) = cols[0].parse::<u32>() else {
            continue;
        };
        let Ok(minor) = cols[1].parse::<u32>() else {
            continue;
        };
        let device = cols[2].trim();
        if device.is_empty() {
            continue;
        }
        let (
            Ok(reads_completed),
            Ok(sectors_read),
            Ok(read_time_ms),
            Ok(writes_completed),
            Ok(sectors_written),
            Ok(write_time_ms),
            Ok(io_in_progress),
            Ok(io_time_ms),
        ) = (
            cols[3].parse::<u64>(),
            cols[5].parse::<u64>(),
            cols[6].parse::<u64>(),
            cols[7].parse::<u64>(),
            cols[9].parse::<u64>(),
            cols[10].parse::<u64>(),
            cols[11].parse::<u64>(),
            cols[12].parse::<u64>(),
        )
        else {
            continue;
        };
        out.push(RawDiskStatCounters {
            major,
            minor,
            device: device.to_string(),
            reads_completed,
            sectors_read,
            read_time_ms,
            writes_completed,
            sectors_written,
            write_time_ms,
            io_in_progress,
            io_time_ms,
        });
    }
    out
}

/// Discover real physical whole-disk block devices dynamically from `/sys/block` without
/// hardcoding any device names (`nvme0n1`, `sda`, `vda`, `mmcblk0`, etc.).
pub fn discover_physical_whole_disks_in(
    sys_block_root: &Path,
    sys_nvme_root: &Path,
) -> HashMap<String, PhysicalDiskMeta> {
    let mut out = HashMap::new();
    let Ok(entries) = fs::read_dir(sys_block_root) else {
        return out;
    };

    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        if name.is_empty() || name.contains('/') || name.contains("..") {
            continue;
        }
        if is_excluded_virtual_or_optical_block(&name) {
            continue;
        }

        let block_dir = entry.path();
        // Exclude partition nodes, hidden nodes, and virtual block devices (`/devices/virtual/block`).
        if block_dir.join("partition").exists() {
            continue;
        }
        if read_trimmed(&block_dir.join("hidden")).as_deref() == Some("1") {
            continue;
        }
        if let Ok(canon) = fs::canonicalize(&block_dir)
            && canon.to_string_lossy().contains("/devices/virtual/block")
        {
            continue;
        }
        let dev_dir = block_dir.join("device");
        if !dev_dir.exists() {
            continue;
        }
        // Skip SCSI CD/DVD-ROM devices (`TYPE_ROM == 5`).
        if read_trimmed(&dev_dir.join("type")).as_deref() == Some("5") {
            continue;
        }

        let sectors = read_trimmed(&block_dir.join("size"))
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        if sectors == 0 {
            continue;
        }

        let rotational = read_trimmed(&block_dir.join("queue/rotational"))
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
            != 0;
        let model = read_trimmed(&dev_dir.join("model"))
            .or_else(|| {
                nvme_controller_stem(&name)
                    .and_then(|ctrl| read_trimmed(&sys_nvme_root.join(ctrl).join("model")))
            })
            .filter(|m| !m.is_empty());

        out.insert(
            name.clone(),
            PhysicalDiskMeta {
                name,
                model,
                size_bytes: sectors.saturating_mul(SECTOR_BYTES),
                rotational,
            },
        );
    }

    out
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

fn read_trimmed(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}
