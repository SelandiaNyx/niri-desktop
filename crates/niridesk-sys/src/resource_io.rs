//! Zero-subprocess live Network & Block Device I/O telemetry sampler and Per-Process
//! I/O, Open File Descriptors (`FD`), and TCP/UDP Socket inspector for `x86_64` Arch Linux.
//!
//! - **What this file owns**:
//!   1. **Network interface throughput** (`parse_proc_net_dev`, `classify_net_interface_in`,
//!      `ResourceIoSampler`): parses `/proc/net/dev` and `/sys/class/net` dynamically (no
//!      hardcoded NIC names; cleanly tags loopback `lo` and filters physical Ethernet, wireless,
//!      and VPN interfaces) to compute per-interface RX/TX bytes/sec and packet rates.
//!   2. **Physical disk throughput & IOPS** (`parse_proc_diskstats`,
//!      `discover_physical_whole_disks_in`, `ResourceIoSampler`): discovers real whole-disk block
//!      devices via `/sys/block` (no hardcoded `nvme0n1`/`sda`; excludes `loop*`/`zram*`/partitions)
//!      and computes delta read/write bytes/sec (512-byte kernel sector units) and read/write IOPS.
//!   3. **Per-process I/O, open FD & socket inspector** (`inspect_process_resources`,
//!      `inspect_process_resources_in`): parses `/proc/<pid>/io` (`read_bytes`, `write_bytes`,
//!      `rchar`, `wchar`), scans `/proc/<pid>/fd` bounded to `MAX_PROCESS_FD_INSPECT` (`256`),
//!      categorizes regular files, pipes, sockets, `anon_inode` (`epoll`/`eventfd`), and `/dev/*`
//!      devices, and matches `socket:[inode]` against `/proc/net/{tcp,tcp6,udp,udp6}` to resolve
//!      local/remote endpoints and connection states.
//! - **Explicitly does NOT touch**: Never spawns `iotop`, `iftop`, `ss`, `lsof`, `iostat`, `lsblk`,
//!   `sudo`, or `pkexec`, never mutates `/proc` or `/sys`, and never panics on missing/virtual paths.
//! - **Fault-isolation & safety boundaries**: Root-owned or protected processes returning `EACCES`
//!   / `EPERM` on `/proc/<pid>/io` or `/proc/<pid>/fd` yield explicit `PermissionDenied` status
//!   without failing; `/proc/<pid>/fd` scans stop cleanly at `256` entries (`truncated = true`);
//!   counter resets or sub-20ms delta intervals saturate cleanly to `0.0`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

/// Hard cap on `/proc/<pid>/fd` entries inspected per process to keep UI inspection O(1)-bounded.
pub const MAX_PROCESS_FD_INSPECT: usize = 256;
const MAX_PROCESS_FD_DIR_SCAN: usize = 4096;

const SECTOR_BYTES: u64 = 512;
const MIN_DELTA_SECS: f64 = 0.02;
const MAX_DEVICE_PATHS_LISTED: usize = 16;
const MAX_NOTABLE_FILES_LISTED: usize = 12;

/// Classification of a Linux network interface probed from `/sys/class/net`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetInterfaceKind {
    Ethernet,
    Wireless,
    Vpn,
    VirtualBridge,
    Loopback,
    Other,
}

/// Raw cumulative byte/packet counters parsed from one line of `/proc/net/dev`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawNetDevCounters {
    pub interface: String,
    pub rx_bytes: u64,
    pub rx_packets: u64,
    pub rx_errs: u64,
    pub rx_drop: u64,
    pub tx_bytes: u64,
    pub tx_packets: u64,
    pub tx_errs: u64,
    pub tx_drop: u64,
}

/// Computed per-interface throughput and packet rate snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetInterfaceIoRate {
    pub interface: String,
    pub kind: NetInterfaceKind,
    pub is_loopback: bool,
    pub is_up: bool,
    pub operstate: String,
    pub rx_bytes_per_sec: f64,
    pub tx_bytes_per_sec: f64,
    pub rx_packets_per_sec: f64,
    pub tx_packets_per_sec: f64,
    pub total_rx_bytes: u64,
    pub total_tx_bytes: u64,
}

/// Raw cumulative block counters parsed from one line of `/proc/diskstats`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawDiskStatCounters {
    pub major: u32,
    pub minor: u32,
    pub device: String,
    pub reads_completed: u64,
    pub sectors_read: u64,
    pub read_time_ms: u64,
    pub writes_completed: u64,
    pub sectors_written: u64,
    pub write_time_ms: u64,
    pub io_in_progress: u64,
    pub io_time_ms: u64,
}

/// Whole-disk metadata dynamically discovered from `/sys/block/<dev>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalDiskMeta {
    pub name: String,
    pub model: Option<String>,
    pub size_bytes: u64,
    pub rotational: bool,
}

/// Computed per-physical-drive read/write throughput and IOPS snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskIoRate {
    pub device: String,
    pub model: Option<String>,
    pub size_bytes: u64,
    pub rotational: bool,
    pub read_bytes_per_sec: f64,
    pub write_bytes_per_sec: f64,
    pub read_iops: f64,
    pub write_iops: f64,
    pub total_iops: f64,
    pub io_in_progress: u64,
    pub total_read_bytes: u64,
    pub total_write_bytes: u64,
}

/// Unified network + physical disk live I/O telemetry snapshot.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ResourceIoSnapshot {
    pub total_rx_bytes_per_sec: f64,
    pub total_tx_bytes_per_sec: f64,
    pub total_rx_packets_per_sec: f64,
    pub total_tx_packets_per_sec: f64,
    pub total_disk_read_bytes_per_sec: f64,
    pub total_disk_write_bytes_per_sec: f64,
    pub total_disk_read_iops: f64,
    pub total_disk_write_iops: f64,
    pub net_interfaces: Vec<NetInterfaceIoRate>,
    pub physical_disks: Vec<DiskIoRate>,
}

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
    let if_type = read_trimmed(&iface_dir.join("type"))
        .and_then(|s| s.parse::<u32>().ok());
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
    let is_up = operstate == "up" || (kind == NetInterfaceKind::Vpn && operstate == "unknown" && iff_up);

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

// ============================================================================
// Per-Process I/O, Open FDs & TCP/UDP Socket Inspector
// ============================================================================

/// Cumulative byte and syscall I/O counters parsed from `/proc/<pid>/io`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessIoCounters {
    pub rchar: u64,
    pub wchar: u64,
    pub syscr: u64,
    pub syscw: u64,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub cancelled_write_bytes: u64,
}

/// Access outcome for `/proc/<pid>/io` (root-owned processes degrade cleanly to `PermissionDenied`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessIoAccess {
    Available(ProcessIoCounters),
    PermissionDenied,
    NotFound,
}

/// Kernel socket table protocol parsed from `/proc/net/{tcp,tcp6,udp,udp6}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketProtocol {
    Tcp,
    Tcp6,
    Udp,
    Udp6,
}

impl SocketProtocol {
    pub const fn as_badge(self) -> &'static str {
        match self {
            Self::Tcp => "TCP",
            Self::Tcp6 => "TCP6",
            Self::Udp => "UDP",
            Self::Udp6 => "UDP6",
        }
    }
}

/// Kernel TCP/UDP socket state decoded from `/proc/net/{tcp,tcp6,udp,udp6}` hex state code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocketState {
    Listen,
    Established,
    SynSent,
    SynRecv,
    FinWait1,
    FinWait2,
    TimeWait,
    Close,
    CloseWait,
    LastAck,
    Closing,
    Bound,
    Unknown(u8),
}

impl SocketState {
    pub fn rank(self) -> u8 {
        match self {
            Self::Listen => 0,
            Self::Bound => 1,
            Self::Established => 2,
            Self::SynSent | Self::SynRecv => 3,
            _ => 4,
        }
    }
}

/// Resolved TCP/UDP socket entry matched by `inode` from `/proc/net/*`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcNetSocketEntry {
    pub protocol: SocketProtocol,
    pub local_endpoint: String,
    pub remote_endpoint: String,
    pub state: SocketState,
    pub uid: u32,
    pub inode: u64,
}

/// Open file descriptor classification for `/proc/<pid>/fd/*` symlink targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FdCategory {
    RegularFile,
    Pipe,
    Socket,
    AnonInode,
    Device,
    Other,
}

/// Single categorized open FD entry from `/proc/<pid>/fd/<n>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenFdEntry {
    pub fd: i32,
    pub category: FdCategory,
    pub target: String,
    pub socket_inode: Option<u64>,
    pub socket: Option<ProcNetSocketEntry>,
}

/// Bounded summary and categorized breakdown of `/proc/<pid>/fd` (max 256 entries).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenFdBreakdown {
    pub scanned_total: usize,
    pub truncated: bool,
    pub regular_files: usize,
    pub pipes: usize,
    pub sockets: usize,
    pub anon_inodes: usize,
    pub epoll_count: usize,
    pub eventfd_count: usize,
    pub devices: usize,
    pub other: usize,
    pub device_paths: Vec<String>,
    pub notable_files: Vec<String>,
    pub resolved_sockets: Vec<ProcNetSocketEntry>,
    pub entries: Vec<OpenFdEntry>,
}

/// Access outcome for `/proc/<pid>/fd` (root-owned processes degrade cleanly to `PermissionDenied`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessFdAccess {
    Available(OpenFdBreakdown),
    PermissionDenied,
    NotFound,
}

/// Combined per-process I/O counters, FD breakdown, and resolved TCP/UDP sockets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessResourceInspection {
    pub pid: i32,
    pub io: ProcessIoAccess,
    pub fds: ProcessFdAccess,
}

/// Parse `/proc/<pid>/io` key-value lines cleanly.
pub fn parse_proc_pid_io(raw: &str) -> ProcessIoCounters {
    let mut out = ProcessIoCounters::default();
    for line in raw.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let Ok(val) = v.trim().parse::<u64>() else {
            continue;
        };
        match k.trim() {
            "rchar" => out.rchar = val,
            "wchar" => out.wchar = val,
            "syscr" => out.syscr = val,
            "syscw" => out.syscw = val,
            "read_bytes" => out.read_bytes = val,
            "write_bytes" => out.write_bytes = val,
            "cancelled_write_bytes" => out.cancelled_write_bytes = val,
            _ => {}
        }
    }
    out
}

/// Decode a Linux `/proc/net/{tcp,tcp6,udp,udp6}` socket hex `ADDR:PORT` token.
pub fn decode_proc_net_endpoint(raw: &str, is_v6: bool) -> Option<String> {
    let (addr_hex, port_hex) = raw.trim().split_once(':')?;
    let port = u16::from_str_radix(port_hex, 16).ok()?;
    if is_v6 {
        if addr_hex.len() != 32 || !addr_hex.is_ascii() {
            return None;
        }
        let mut bytes = [0_u8; 16];
        let (chunks, _) = bytes.as_chunks_mut::<4>();
        for (i, chunk) in chunks.iter_mut().enumerate() {
            let word = u32::from_str_radix(&addr_hex[i * 8..(i + 1) * 8], 16).ok()?;
            chunk.copy_from_slice(&word.to_ne_bytes());
        }
        let ip = Ipv6Addr::from(bytes);
        Some(format!("[{ip}]:{port}"))
    } else {
        if addr_hex.len() != 8 {
            return None;
        }
        let word = u32::from_str_radix(addr_hex, 16).ok()?;
        let ip = Ipv4Addr::from(word.to_ne_bytes());
        Some(format!("{ip}:{port}"))
    }
}

fn decode_socket_state(hex_code: &str, proto: SocketProtocol) -> SocketState {
    let code = u8::from_str_radix(hex_code.trim(), 16).unwrap_or(0);
    match code {
        0x01 => SocketState::Established,
        0x02 => SocketState::SynSent,
        0x03 => SocketState::SynRecv,
        0x04 => SocketState::FinWait1,
        0x05 => SocketState::FinWait2,
        0x06 => SocketState::TimeWait,
        0x07 => {
            if matches!(proto, SocketProtocol::Udp | SocketProtocol::Udp6) {
                SocketState::Bound
            } else {
                SocketState::Close
            }
        }
        0x08 => SocketState::CloseWait,
        0x09 => SocketState::LastAck,
        0x0A => SocketState::Listen,
        0x0B => SocketState::Closing,
        other => SocketState::Unknown(other),
    }
}

/// Parse one `/proc/net/{tcp,tcp6,udp,udp6}` table into socket entries keyed by `inode`.
pub fn parse_proc_net_sockets_into(
    raw: &str,
    protocol: SocketProtocol,
    out: &mut HashMap<u64, ProcNetSocketEntry>,
) {
    let is_v6 = matches!(protocol, SocketProtocol::Tcp6 | SocketProtocol::Udp6);
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("sl ") || !trimmed.contains(':') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 10 {
            continue;
        }
        let Ok(inode) = cols[9].parse::<u64>() else {
            continue;
        };
        if inode == 0 {
            continue;
        }
        let Some(local_endpoint) = decode_proc_net_endpoint(cols[1], is_v6) else {
            continue;
        };
        let Some(remote_endpoint) = decode_proc_net_endpoint(cols[2], is_v6) else {
            continue;
        };
        let uid = cols[7].parse::<u32>().unwrap_or(0);
        let state = decode_socket_state(cols[3], protocol);

        out.entry(inode).or_insert(ProcNetSocketEntry {
            protocol,
            local_endpoint,
            remote_endpoint,
            state,
            uid,
            inode,
        });
    }
}

/// Load combined TCP/TCP6/UDP/UDP6 socket inode table from `<proc_root>/net/*`.
pub fn load_proc_net_socket_table_in(proc_root: &Path) -> HashMap<u64, ProcNetSocketEntry> {
    let mut table = HashMap::new();
    let net_dir = proc_root.join("net");
    for (file, proto) in [
        ("tcp", SocketProtocol::Tcp),
        ("tcp6", SocketProtocol::Tcp6),
        ("udp", SocketProtocol::Udp),
        ("udp6", SocketProtocol::Udp6),
    ] {
        if let Ok(raw) = fs::read_to_string(net_dir.join(file)) {
            parse_proc_net_sockets_into(&raw, proto, &mut table);
        }
    }
    table
}

/// Classify a `/proc/<pid>/fd/<n>` symlink target string into its FD category and optional socket inode.
pub fn categorize_fd_target(target: &str) -> (FdCategory, Option<u64>) {
    let t = target.trim();
    if let Some(rest) = t.strip_prefix("socket:[")
        && let Some(num) = rest.strip_suffix(']')
        && let Ok(inode) = num.parse::<u64>()
    {
        return (FdCategory::Socket, Some(inode));
    }
    if t.starts_with("socket:[") {
        return (FdCategory::Socket, None);
    }
    if t.starts_with("pipe:[") {
        return (FdCategory::Pipe, None);
    }
    if t.starts_with("anon_inode:") {
        return (FdCategory::AnonInode, None);
    }
    if t.starts_with("/dev/") && !t.starts_with("/dev/shm/") {
        return (FdCategory::Device, None);
    }
    if t.starts_with('/') {
        return (FdCategory::RegularFile, None);
    }
    (FdCategory::Other, None)
}

/// Inspect per-process `/proc/<pid>/io`, `/proc/<pid>/fd` (max 256), and resolved TCP/UDP sockets
/// on the live `/proc` filesystem, degrading cleanly on `EACCES` for root-owned processes.
pub fn inspect_process_resources(pid: i32) -> ProcessResourceInspection {
    inspect_process_resources_in(pid, Path::new("/proc"))
}

/// Inspect per-process I/O, FDs, and sockets under an arbitrary `proc_root` (enabling temp-dir tests).
pub fn inspect_process_resources_in(pid: i32, proc_root: &Path) -> ProcessResourceInspection {
    if pid <= 0 {
        return ProcessResourceInspection {
            pid,
            io: ProcessIoAccess::NotFound,
            fds: ProcessFdAccess::NotFound,
        };
    }

    let pid_dir = proc_root.join(pid.to_string());
    let io_access = match fs::read_to_string(pid_dir.join("io")) {
        Ok(raw) => ProcessIoAccess::Available(parse_proc_pid_io(&raw)),
        Err(err) if is_permission_err(&err) => ProcessIoAccess::PermissionDenied,
        Err(_) => ProcessIoAccess::NotFound,
    };

    let fds_access = inspect_pid_fds_in(&pid_dir, proc_root);

    ProcessResourceInspection {
        pid,
        io: io_access,
        fds: fds_access,
    }
}

fn is_permission_err(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::PermissionDenied
        || matches!(err.raw_os_error(), Some(libc::EACCES | libc::EPERM))
}

fn inspect_pid_fds_in(pid_dir: &Path, proc_root: &Path) -> ProcessFdAccess {
    let fd_dir = pid_dir.join("fd");
    let entries = match fs::read_dir(&fd_dir) {
        Ok(rd) => rd,
        Err(err) if is_permission_err(&err) => return ProcessFdAccess::PermissionDenied,
        Err(_) => return ProcessFdAccess::NotFound,
    };

    let mut fd_candidates: Vec<(i32, PathBuf)> = Vec::new();
    let mut truncated = false;

    for entry in entries.flatten() {
        let Some(fd_num) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
            .filter(|&n| n >= 0)
        else {
            continue;
        };
        if fd_candidates.len() >= MAX_PROCESS_FD_DIR_SCAN {
            truncated = true;
            break;
        }
        fd_candidates.push((fd_num, entry.path()));
    }

    fd_candidates.sort_by_key(|(fd, _)| *fd);
    if fd_candidates.len() > MAX_PROCESS_FD_INSPECT {
        truncated = true;
        fd_candidates.truncate(MAX_PROCESS_FD_INSPECT);
    }

    let mut raw_links: Vec<(i32, String)> = Vec::with_capacity(fd_candidates.len());
    let mut saw_perm_denied = false;
    let mut saw_socket = false;

    for (fd_num, path) in fd_candidates {
        match fs::read_link(&path) {
            Ok(target_path) => {
                let target = target_path.to_string_lossy().into_owned();
                if target.starts_with("socket:[") {
                    saw_socket = true;
                }
                raw_links.push((fd_num, target));
            }
            Err(err) if is_permission_err(&err) => {
                saw_perm_denied = true;
            }
            Err(_) => {
                // FD closed concurrently between `read_dir` and `read_link`.
            }
        }
    }

    if raw_links.is_empty() && saw_perm_denied {
        return ProcessFdAccess::PermissionDenied;
    }

    let socket_table = if saw_socket {
        load_proc_net_socket_table_in(proc_root)
    } else {
        HashMap::new()
    };

    let mut breakdown = OpenFdBreakdown {
        scanned_total: raw_links.len(),
        truncated,
        ..OpenFdBreakdown::default()
    };
    let mut seen_devices = HashSet::new();
    let mut seen_files = HashSet::new();
    let mut seen_sockets = HashSet::new();

    for (fd, target) in raw_links {
        let (category, socket_inode) = categorize_fd_target(&target);
        let socket = socket_inode.and_then(|ino| socket_table.get(&ino).cloned());

        match category {
            FdCategory::RegularFile => {
                breakdown.regular_files += 1;
                let clean = target.trim_end_matches(" (deleted)").to_string();
                if breakdown.notable_files.len() < MAX_NOTABLE_FILES_LISTED
                    && seen_files.insert(clean.clone())
                {
                    breakdown.notable_files.push(clean);
                }
            }
            FdCategory::Pipe => {
                breakdown.pipes += 1;
            }
            FdCategory::Socket => {
                breakdown.sockets += 1;
                if let Some(ref sock) = socket
                    && seen_sockets.insert((sock.inode, sock.protocol))
                {
                    breakdown.resolved_sockets.push(sock.clone());
                }
            }
            FdCategory::AnonInode => {
                breakdown.anon_inodes += 1;
                let lower = target.to_ascii_lowercase();
                if lower.contains("eventpoll") || lower.contains("epoll") {
                    breakdown.epoll_count += 1;
                } else if lower.contains("eventfd") {
                    breakdown.eventfd_count += 1;
                }
            }
            FdCategory::Device => {
                breakdown.devices += 1;
                if breakdown.device_paths.len() < MAX_DEVICE_PATHS_LISTED
                    && seen_devices.insert(target.clone())
                {
                    breakdown.device_paths.push(target.clone());
                }
            }
            FdCategory::Other => {
                breakdown.other += 1;
            }
        }

        breakdown.entries.push(OpenFdEntry {
            fd,
            category,
            target,
            socket_inode,
            socket,
        });
    }

    breakdown.resolved_sockets.sort_by(|a, b| {
        a.state
            .rank()
            .cmp(&b.state.rank())
            .then_with(|| a.protocol.cmp(&b.protocol))
            .then_with(|| a.local_endpoint.cmp(&b.local_endpoint))
            .then_with(|| a.remote_endpoint.cmp(&b.remote_endpoint))
    });

    ProcessFdAccess::Available(breakdown)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::time::Duration;

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "niridesk-resource-io-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn parses_proc_net_dev_and_computes_interface_deltas_excluding_loopback() {
        let tmp = TempRoot::new("net");
        let sys_net = tmp.0.join("sys_net");
        let proc_net_dev = tmp.0.join("proc_net_dev");
        let proc_diskstats = tmp.0.join("proc_diskstats");
        let sys_block = tmp.0.join("sys_block");
        let sys_nvme = tmp.0.join("sys_nvme");
        fs::create_dir_all(&sys_block).unwrap();
        fs::create_dir_all(&sys_nvme).unwrap();

        // Physical NIC, Wireless NIC, WireGuard VPN, Bridge, and Loopback
        for (iface, oper, kind_type, flags, devtype, has_device, has_wireless) in [
            ("lo", "unknown", "772", "0x9", None, false, false),
            ("enp9s0", "up", "1", "0x1003", None, true, false),
            ("wlan0", "down", "1", "0x1003", Some("wlan"), true, true),
            ("wg0", "unknown", "65534", "0x91", Some("wireguard"), false, false),
            ("docker0", "up", "1", "0x1003", Some("bridge"), false, false),
        ] {
            let d = sys_net.join(iface);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("operstate"), format!("{oper}\n")).unwrap();
            fs::write(d.join("type"), format!("{kind_type}\n")).unwrap();
            fs::write(d.join("flags"), format!("{flags}\n")).unwrap();
            if let Some(dt) = devtype {
                fs::write(d.join("uevent"), format!("DEVTYPE={dt}\nINTERFACE={iface}\n")).unwrap();
            }
            if has_device {
                fs::create_dir_all(d.join("device")).unwrap();
            }
            if has_wireless {
                fs::create_dir_all(d.join("wireless")).unwrap();
            }
        }

        let t0_raw = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 9000000   1000    0    0    0     0          0         0 9000000   1000    0    0    0     0       0          0
enp9s0: 1000000    500    0    0    0     0          0         0  500000    250    0    0    0     0       0          0
 wlan0:       0      0    0    0    0     0          0         0       0      0    0    0    0     0       0          0
   wg0:  200000    100    0    0    0     0          0         0  100000     50    0    0    0     0       0          0
docker0: 5000000   5000    0    0    0     0          0         0 5000000   5000    0    0    0     0       0          0
";
        let t1_raw = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 9999999   2000    0    0    0     0          0         0 9999999   2000    0    0    0     0       0          0
enp9s0: 3000000   1500    0    0    0     0          0         0 1500000    750    0    0    0     0       0          0
 wlan0:       0      0    0    0    0     0          0         0       0      0    0    0    0     0       0          0
   wg0:  700000    350    0    0    0     0          0         0  350000    150    0    0    0     0       0          0
docker0: 9000000   9000    0    0    0     0          0         0 9000000   9000    0    0    0     0       0          0
";
        fs::write(&proc_net_dev, t0_raw).unwrap();
        fs::write(&proc_diskstats, "").unwrap();

        let mut sampler = ResourceIoSampler::with_paths(
            proc_net_dev.clone(),
            proc_diskstats,
            sys_net,
            sys_block,
            sys_nvme,
        );
        let t0 = Instant::now();
        sampler.prime_at(t0);

        fs::write(&proc_net_dev, t1_raw).unwrap();
        let snap = sampler.sample_at(t0 + Duration::from_secs(2));

        // Loopback (`lo`) and virtual bridge (`docker0`) are excluded from primary metrics
        assert!(snap.net_interfaces.iter().all(|n| !n.is_loopback && n.interface != "lo"));
        assert!(snap.net_interfaces.iter().all(|n| n.interface != "docker0"));
        assert_eq!(snap.net_interfaces.len(), 3);

        let eth = snap.net_interfaces.iter().find(|n| n.interface == "enp9s0").unwrap();
        assert_eq!(eth.kind, NetInterfaceKind::Ethernet);
        assert!(eth.is_up);
        assert!((eth.rx_bytes_per_sec - 1_000_000.0).abs() < 1.0);
        assert!((eth.tx_bytes_per_sec - 500_000.0).abs() < 1.0);
        assert!((eth.rx_packets_per_sec - 500.0).abs() < 0.5);
        assert!((eth.tx_packets_per_sec - 250.0).abs() < 0.5);

        let vpn = snap.net_interfaces.iter().find(|n| n.interface == "wg0").unwrap();
        assert_eq!(vpn.kind, NetInterfaceKind::Vpn);
        assert!(vpn.is_up);
        assert!((vpn.rx_bytes_per_sec - 250_000.0).abs() < 1.0);
        assert!((vpn.tx_bytes_per_sec - 125_000.0).abs() < 1.0);

        assert!((snap.total_rx_bytes_per_sec - 1_250_000.0).abs() < 1.0);
        assert!((snap.total_tx_bytes_per_sec - 625_000.0).abs() < 1.0);
    }

    #[test]
    fn discovers_physical_disks_via_sys_block_and_computes_diskstats_rates_and_iops() {
        let tmp = TempRoot::new("disk");
        let sys_net = tmp.0.join("sys_net");
        let proc_net_dev = tmp.0.join("proc_net_dev");
        let proc_diskstats = tmp.0.join("proc_diskstats");
        let sys_block = tmp.0.join("sys_block");
        let sys_nvme = tmp.0.join("sys_nvme");
        fs::create_dir_all(&sys_net).unwrap();
        fs::write(&proc_net_dev, "").unwrap();

        // Real NVMe drive (arbitrary name e.g. `nvme4n1`), real virtio disk (`vda`), plus virtual `loop0` & `zram0`
        let nvme_blk = sys_block.join("nvme4n1");
        fs::create_dir_all(nvme_blk.join("device")).unwrap();
        fs::create_dir_all(nvme_blk.join("queue")).unwrap();
        fs::write(nvme_blk.join("size"), "2000000\n").unwrap();
        fs::write(nvme_blk.join("queue/rotational"), "0\n").unwrap();
        fs::create_dir_all(sys_nvme.join("nvme4")).unwrap();
        fs::write(sys_nvme.join("nvme4/model"), "Crucial T700\n").unwrap();

        let vda_blk = sys_block.join("vda");
        fs::create_dir_all(vda_blk.join("device")).unwrap();
        fs::create_dir_all(vda_blk.join("queue")).unwrap();
        fs::write(vda_blk.join("size"), "1000000\n").unwrap();
        fs::write(vda_blk.join("queue/rotational"), "0\n").unwrap();
        fs::write(vda_blk.join("device/model"), "VirtIO Block\n").unwrap();

        let loop_blk = sys_block.join("loop0");
        fs::create_dir_all(loop_blk.join("queue")).unwrap();
        fs::write(loop_blk.join("size"), "4096\n").unwrap();

        let zram_blk = sys_block.join("zram0");
        fs::create_dir_all(zram_blk.join("queue")).unwrap();
        fs::write(zram_blk.join("size"), "8192\n").unwrap();

        let d0 = "\
 259 0 nvme4n1 100 0 2000 10 50 0 1000 5 1 15 15
 259 1 nvme4n1p1 100 0 2000 10 50 0 1000 5 0 15 15
 252 0 vda 200 0 4000 20 100 0 2000 10 0 20 30
   7 0 loop0 500 0 10000 10 0 0 0 0 0 10 10
 253 0 zram0 300 0 6000 5 400 0 8000 5 0 10 10
";
        let d1 = "\
 259 0 nvme4n1 300 0 10000 30 150 0 5000 15 2 35 50
 259 1 nvme4n1p1 300 0 10000 30 150 0 5000 15 0 35 50
 252 0 vda 240 0 4800 24 120 0 2400 12 0 24 36
   7 0 loop0 999 0 99999 20 0 0 0 0 0 20 20
 253 0 zram0 999 0 99999 15 999 0 99999 15 0 20 20
";
        fs::write(&proc_diskstats, d0).unwrap();

        let mut sampler = ResourceIoSampler::with_paths(
            proc_net_dev,
            proc_diskstats.clone(),
            sys_net,
            sys_block,
            sys_nvme,
        );
        let t0 = Instant::now();
        sampler.prime_at(t0);

        fs::write(&proc_diskstats, d1).unwrap();
        let snap = sampler.sample_at(t0 + Duration::from_secs(2));

        // Only whole physical drives (`nvme4n1`, `vda`) — never partitions (`nvme4n1p1`), `loop0`, or `zram0`!
        assert_eq!(snap.physical_disks.len(), 2);
        let nvme = snap.physical_disks.iter().find(|d| d.device == "nvme4n1").unwrap();
        assert_eq!(nvme.model.as_deref(), Some("Crucial T700"));
        assert_eq!(nvme.size_bytes, 2_000_000 * 512);
        // Delta sectors read = 8000 -> 8000 * 512 = 4_096_000 bytes over 2s = 2_048_000 B/s
        assert!((nvme.read_bytes_per_sec - 2_048_000.0).abs() < 1.0);
        // Delta sectors written = 4000 -> 4000 * 512 = 2_048_000 bytes over 2s = 1_024_000 B/s
        assert!((nvme.write_bytes_per_sec - 1_024_000.0).abs() < 1.0);
        // Delta reads = 200 over 2s = 100 IOPS; writes = 100 over 2s = 50 IOPS
        assert!((nvme.read_iops - 100.0).abs() < 0.1);
        assert!((nvme.write_iops - 50.0).abs() < 0.1);
        assert!((nvme.total_iops - 150.0).abs() < 0.1);
        assert_eq!(nvme.io_in_progress, 2);

        let vda = snap.physical_disks.iter().find(|d| d.device == "vda").unwrap();
        assert_eq!(vda.model.as_deref(), Some("VirtIO Block"));
        assert!((vda.read_iops - 20.0).abs() < 0.1);
        assert!((vda.write_iops - 10.0).abs() < 0.1);
    }

    #[test]
    fn inspects_process_io_fds_bound_256_and_resolves_tcp_udp_sockets() {
        let tmp = TempRoot::new("proc");
        let proc_root = &tmp.0;
        let pid_dir = proc_root.join("4242");
        let fd_dir = pid_dir.join("fd");
        let net_dir = proc_root.join("net");
        fs::create_dir_all(&fd_dir).unwrap();
        fs::create_dir_all(&net_dir).unwrap();

        fs::write(
            pid_dir.join("io"),
            "rchar: 102400\nwchar: 4096\nsyscr: 120\nsyscw: 15\nread_bytes: 81920\nwrite_bytes: 16384\ncancelled_write_bytes: 0\n",
        )
        .unwrap();

        // Write IPv4 TCP + IPv6 UDP tables matching two socket inodes
        fs::write(
            net_dir.join("tcp"),
            "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 555001 1 00000000 100 0 0 10 0
   1: B906A8C0:9260 0101A8C0:01BB 01 00000000:00000000 00:00000000 00000000  1000        0 555002 1 00000000 100 0 0 10 0
",
        )
        .unwrap();
        fs::write(
            net_dir.join("udp6"),
            "\
  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops
   0: 00000000000000000000000001000000:14E9 00000000000000000000000000000000:0000 07 00000000:00000000 00:00000000 00000000  1000        0 555003 2 00000000 0
",
        )
        .unwrap();

        // Create categorized FD symlinks + >256 total entries to verify bounded scan
        symlink("/dev/dri/renderD128", fd_dir.join("0")).unwrap();
        symlink("pipe:[11111]", fd_dir.join("1")).unwrap();
        symlink("anon_inode:[eventpoll]", fd_dir.join("2")).unwrap();
        symlink("anon_inode:[eventfd]", fd_dir.join("3")).unwrap();
        symlink("socket:[555001]", fd_dir.join("4")).unwrap();
        symlink("socket:[555002]", fd_dir.join("5")).unwrap();
        symlink("socket:[555003]", fd_dir.join("6")).unwrap();
        symlink("socket:[999999]", fd_dir.join("7")).unwrap(); // Unix/unmatched socket
        for fd in 8..270 {
            symlink(format!("/tmp/data-{fd}.bin"), fd_dir.join(fd.to_string())).unwrap();
        }

        let res = inspect_process_resources_in(4242, proc_root);
        assert_eq!(res.pid, 4242);
        match res.io {
            ProcessIoAccess::Available(io) => {
                assert_eq!(io.read_bytes, 81_920);
                assert_eq!(io.write_bytes, 16_384);
                assert_eq!(io.rchar, 102_400);
                assert_eq!(io.wchar, 4_096);
            }
            other => panic!("expected available io, got {other:?}"),
        }

        match res.fds {
            ProcessFdAccess::Available(b) => {
                assert_eq!(b.scanned_total, MAX_PROCESS_FD_INSPECT);
                assert!(b.truncated);
                assert_eq!(b.devices, 1);
                assert_eq!(b.device_paths, vec!["/dev/dri/renderD128"]);
                assert_eq!(b.pipes, 1);
                assert_eq!(b.anon_inodes, 2);
                assert_eq!(b.epoll_count, 1);
                assert_eq!(b.eventfd_count, 1);
                assert_eq!(b.sockets, 4);
                assert_eq!(b.resolved_sockets.len(), 3);

                let listen = &b.resolved_sockets[0];
                assert_eq!(listen.protocol, SocketProtocol::Tcp);
                assert_eq!(listen.state, SocketState::Listen);
                assert_eq!(listen.local_endpoint, "127.0.0.1:8080");

                let udp6 = &b.resolved_sockets[1];
                assert_eq!(udp6.protocol, SocketProtocol::Udp6);
                assert_eq!(udp6.state, SocketState::Bound);
                assert_eq!(udp6.local_endpoint, "[::1]:5353");

                let est = &b.resolved_sockets[2];
                assert_eq!(est.protocol, SocketProtocol::Tcp);
                assert_eq!(est.state, SocketState::Established);
                assert_eq!(est.local_endpoint, "192.168.6.185:37472");
                assert_eq!(est.remote_endpoint, "192.168.1.1:443");
            }
            other => panic!("expected available fd breakdown, got {other:?}"),
        }
    }

    #[test]
    fn inspects_live_self_process_resources_and_handles_missing_pid_gracefully() {
        let self_pid = std::process::id() as i32;
        let res = inspect_process_resources(self_pid);
        assert!(matches!(res.io, ProcessIoAccess::Available(_)));
        assert!(matches!(res.fds, ProcessFdAccess::Available(_)));

        let missing = inspect_process_resources(0);
        assert_eq!(missing.io, ProcessIoAccess::NotFound);
        assert_eq!(missing.fds, ProcessFdAccess::NotFound);

        // Live host sampler check (zero subprocesses, zero hardcoded disk/NIC names)
        let mut live_sampler = ResourceIoSampler::new();
        let t0 = Instant::now();
        live_sampler.prime_at(t0);
        let snap = live_sampler.sample_at(t0 + Duration::from_millis(50));
        assert!(snap.net_interfaces.iter().all(|n| !n.is_loopback));
        assert!(
            snap.physical_disks
                .iter()
                .all(|d| !d.device.starts_with("loop") && !d.device.starts_with("zram"))
        );

        // Unprivileged check against PID 1 when not running as root
        if unsafe { libc::geteuid() } != 0 {
            let root_res = inspect_process_resources(1);
            assert!(matches!(
                root_res.io,
                ProcessIoAccess::PermissionDenied | ProcessIoAccess::NotFound
            ));
            assert!(matches!(
                root_res.fds,
                ProcessFdAccess::PermissionDenied | ProcessFdAccess::NotFound
            ));
        }
    }

    #[test]
    fn handles_eacces_permission_boundary_in_temp_fixture() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempRoot::new("eacces");
        let pid_dir = tmp.0.join("999");
        let io_path = pid_dir.join("io");
        let fd_dir = pid_dir.join("fd");
        fs::create_dir_all(&fd_dir).unwrap();
        fs::write(&io_path, "read_bytes: 100\n").unwrap();
        fs::set_permissions(&io_path, fs::Permissions::from_mode(0o000)).unwrap();
        fs::set_permissions(&fd_dir, fs::Permissions::from_mode(0o000)).unwrap();

        let res = inspect_process_resources_in(999, &tmp.0);
        // Restore permissions before drop cleanup
        let _ = fs::set_permissions(&io_path, fs::Permissions::from_mode(0o644));
        let _ = fs::set_permissions(&fd_dir, fs::Permissions::from_mode(0o755));

        if unsafe { libc::geteuid() } != 0 {
            assert_eq!(res.io, ProcessIoAccess::PermissionDenied);
            assert_eq!(res.fds, ProcessFdAccess::PermissionDenied);
        }
    }
}
