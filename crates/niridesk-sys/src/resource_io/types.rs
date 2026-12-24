//! Shared bounds constants and network/physical-disk telemetry structs for `resource_io`.
//!
//! - **What this file owns**: `MAX_PROCESS_FD_INSPECT`, internal scan caps, `NetInterfaceKind`,
//!   `RawNetDevCounters`, `NetInterfaceIoRate`, `RawDiskStatCounters`, `PhysicalDiskMeta`,
//!   `DiskIoRate`, and `ResourceIoSnapshot`.
//! - **Explicitly does NOT own**: `/proc` or `/sys` parsing logic or per-process FD inspection.

use serde::{Deserialize, Serialize};

/// Hard cap on `/proc/<pid>/fd` entries inspected per process to keep UI inspection O(1)-bounded.
pub const MAX_PROCESS_FD_INSPECT: usize = 256;
pub(super) const MAX_PROCESS_FD_DIR_SCAN: usize = 4096;

pub(super) const SECTOR_BYTES: u64 = 512;
pub(super) const MIN_DELTA_SECS: f64 = 0.02;
pub(super) const MAX_DEVICE_PATHS_LISTED: usize = 16;
pub(super) const MAX_NOTABLE_FILES_LISTED: usize = 12;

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
