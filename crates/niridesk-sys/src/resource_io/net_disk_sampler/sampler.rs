//! Stateful zero-subprocess network/disk delta sampler and snapshot computation.
//!
//! - **What this file owns**: [`ResourceIoSampler`] and [`compute_resource_io_snapshot`].
//! - **Explicitly does NOT own**: `/proc` line parsing (`proc_parse.rs`), sysfs classification
//!   (`sysfs_probe.rs`), or low-level sanitization/bounded I/O helpers (`sanitize.rs`).
//! - **Safety & degradation boundaries**: All `/proc` reads are bounded `O_NONBLOCK` reads; delta
//!   intervals that are missing, zero, sub-20ms, or non-finite saturate all rates to `0.0`.
//!   Counter wraps/resets (`cur < prev`) saturate cleanly to `0.0`, and aggregate/sort values pass
//!   through `clamp_finite_non_neg` with `f64::total_cmp` (zero `NaN` ordering panics).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::super::types::{
    DiskIoRate, MIN_DELTA_SECS, NetInterfaceIoRate, NetInterfaceKind, PhysicalDiskMeta,
    RawDiskStatCounters, RawNetDevCounters, ResourceIoSnapshot, SECTOR_BYTES,
};
use super::proc_parse::{parse_proc_diskstats, parse_proc_net_dev};
use super::sanitize::{
    MAX_DISK_MODEL_CHARS, MAX_DISK_NAME_CHARS, MAX_IFACE_NAME_CHARS, MAX_PROC_DISKSTATS_BYTES,
    MAX_PROC_NET_DEV_BYTES, clamp_finite_non_neg, delta_rate, delta_sector_bytes_rate,
    read_proc_bounded, sanitize_single_line,
};
use super::sysfs_probe::{classify_net_interface_in, discover_physical_whole_disks_in};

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
        self.prev_net = read_proc_bounded(&self.proc_net_dev_path, MAX_PROC_NET_DEV_BYTES)
            .map(|raw| {
                parse_proc_net_dev(&raw)
                    .into_iter()
                    .map(|c| (c.interface.clone(), c))
                    .collect()
            })
            .unwrap_or_default();
        self.prev_disks = read_proc_bounded(&self.proc_diskstats_path, MAX_PROC_DISKSTATS_BYTES)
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
            .filter(|&dt| dt.is_finite() && dt >= MIN_DELTA_SECS);

        let raw_net = read_proc_bounded(&self.proc_net_dev_path, MAX_PROC_NET_DEV_BYTES)
            .map(|raw| parse_proc_net_dev(&raw))
            .unwrap_or_default();
        let raw_disks = read_proc_bounded(&self.proc_diskstats_path, MAX_PROC_DISKSTATS_BYTES)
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
    let valid_dt = dt_secs.filter(|&dt| dt.is_finite() && dt >= MIN_DELTA_SECS);

    let (net_interfaces, total_rx_bps, total_tx_bps, total_rx_pps, total_tx_pps) =
        compute_net_snapshot(cur_net, prev_net, sys_class_net_root, valid_dt);
    let (physical_disks, total_r_bps, total_w_bps, total_r_iops, total_w_iops) =
        compute_disk_snapshot(cur_disks, prev_disks, phys_disk_meta, valid_dt);

    ResourceIoSnapshot {
        total_rx_bytes_per_sec: clamp_finite_non_neg(total_rx_bps),
        total_tx_bytes_per_sec: clamp_finite_non_neg(total_tx_bps),
        total_rx_packets_per_sec: clamp_finite_non_neg(total_rx_pps),
        total_tx_packets_per_sec: clamp_finite_non_neg(total_tx_pps),
        total_disk_read_bytes_per_sec: clamp_finite_non_neg(total_r_bps),
        total_disk_write_bytes_per_sec: clamp_finite_non_neg(total_w_bps),
        total_disk_read_iops: clamp_finite_non_neg(total_r_iops),
        total_disk_write_iops: clamp_finite_non_neg(total_w_iops),
        net_interfaces,
        physical_disks,
    }
}

fn compute_net_snapshot(
    cur_net: &[RawNetDevCounters],
    prev_net: &HashMap<String, RawNetDevCounters>,
    sys_class_net_root: &Path,
    valid_dt: Option<f64>,
) -> (Vec<NetInterfaceIoRate>, f64, f64, f64, f64) {
    let mut primary_ifaces = Vec::new();
    let mut virtual_fallback_ifaces = Vec::new();

    for cur in cur_net {
        let Some(display_iface) = sanitize_single_line(&cur.interface, MAX_IFACE_NAME_CHARS) else {
            continue;
        };
        let (kind, operstate, is_up) = classify_net_interface_in(sys_class_net_root, &display_iface);
        let is_loopback = kind == NetInterfaceKind::Loopback;
        if is_loopback {
            continue;
        }

        let (rx_bps, tx_bps, rx_pps, tx_pps) = match (valid_dt, prev_net.get(&cur.interface)) {
            (Some(dt), Some(prev)) => (
                delta_rate(cur.rx_bytes, prev.rx_bytes, dt),
                delta_rate(cur.tx_bytes, prev.tx_bytes, dt),
                delta_rate(cur.rx_packets, prev.rx_packets, dt),
                delta_rate(cur.tx_packets, prev.tx_packets, dt),
            ),
            _ => (0.0, 0.0, 0.0, 0.0),
        };

        let entry = NetInterfaceIoRate {
            interface: display_iface,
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
        } else if kind == NetInterfaceKind::VirtualBridge && (rx_bps > 0.0 || tx_bps > 0.0) {
            virtual_fallback_ifaces.push(entry);
        }
    }

    let mut net_interfaces = if !primary_ifaces.is_empty() {
        primary_ifaces
    } else {
        virtual_fallback_ifaces
    };

    net_interfaces.sort_by(|a, b| {
        let a_rate = clamp_finite_non_neg(a.rx_bytes_per_sec + a.tx_bytes_per_sec);
        let b_rate = clamp_finite_non_neg(b.rx_bytes_per_sec + b.tx_bytes_per_sec);
        b.is_up
            .cmp(&a.is_up)
            .then_with(|| b_rate.total_cmp(&a_rate))
            .then_with(|| a.interface.cmp(&b.interface))
    });

    let (mut total_rx_bps, mut total_tx_bps, mut total_rx_pps, mut total_tx_pps) =
        (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
    for nic in &net_interfaces {
        if nic.is_up || nic.rx_bytes_per_sec > 0.0 || nic.tx_bytes_per_sec > 0.0 {
            total_rx_bps += clamp_finite_non_neg(nic.rx_bytes_per_sec);
            total_tx_bps += clamp_finite_non_neg(nic.tx_bytes_per_sec);
            total_rx_pps += clamp_finite_non_neg(nic.rx_packets_per_sec);
            total_tx_pps += clamp_finite_non_neg(nic.tx_packets_per_sec);
        }
    }

    (
        net_interfaces,
        total_rx_bps,
        total_tx_bps,
        total_rx_pps,
        total_tx_pps,
    )
}

fn compute_disk_snapshot(
    cur_disks: &[RawDiskStatCounters],
    prev_disks: &HashMap<String, RawDiskStatCounters>,
    phys_disk_meta: &HashMap<String, PhysicalDiskMeta>,
    valid_dt: Option<f64>,
) -> (Vec<DiskIoRate>, f64, f64, f64, f64) {
    let mut physical_disks = Vec::new();
    let (mut total_r_bps, mut total_w_bps, mut total_r_iops, mut total_w_iops) =
        (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);

    for cur in cur_disks {
        let Some(meta) = phys_disk_meta.get(&cur.device) else {
            continue;
        };
        let Some(display_device) = sanitize_single_line(&cur.device, MAX_DISK_NAME_CHARS) else {
            continue;
        };
        let display_model = meta
            .model
            .as_deref()
            .and_then(|m| sanitize_single_line(m, MAX_DISK_MODEL_CHARS));

        let (r_bps, w_bps, r_iops, w_iops) = match (valid_dt, prev_disks.get(&cur.device)) {
            (Some(dt), Some(prev)) => (
                delta_sector_bytes_rate(cur.sectors_read, prev.sectors_read, dt),
                delta_sector_bytes_rate(cur.sectors_written, prev.sectors_written, dt),
                delta_rate(cur.reads_completed, prev.reads_completed, dt),
                delta_rate(cur.writes_completed, prev.writes_completed, dt),
            ),
            _ => (0.0, 0.0, 0.0, 0.0),
        };

        total_r_bps += r_bps;
        total_w_bps += w_bps;
        total_r_iops += r_iops;
        total_w_iops += w_iops;

        physical_disks.push(DiskIoRate {
            device: display_device,
            model: display_model,
            size_bytes: meta.size_bytes,
            rotational: meta.rotational,
            read_bytes_per_sec: r_bps,
            write_bytes_per_sec: w_bps,
            read_iops: r_iops,
            write_iops: w_iops,
            total_iops: clamp_finite_non_neg(r_iops + w_iops),
            io_in_progress: cur.io_in_progress,
            total_read_bytes: cur.sectors_read.saturating_mul(SECTOR_BYTES),
            total_write_bytes: cur.sectors_written.saturating_mul(SECTOR_BYTES),
        });
    }

    physical_disks.sort_by(|a, b| a.device.cmp(&b.device));
    (
        physical_disks,
        total_r_bps,
        total_w_bps,
        total_r_iops,
        total_w_iops,
    )
}
