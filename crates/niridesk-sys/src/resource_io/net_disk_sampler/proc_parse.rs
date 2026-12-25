//! Bounded line parsers for `/proc/net/dev` and `/proc/diskstats`.
//!
//! - **What this file owns**: [`parse_proc_net_dev`] and [`parse_proc_diskstats`].
//! - **Explicitly does NOT own**: File I/O (`sanitize.rs`), sysfs device discovery
//!   (`sysfs_probe.rs`), or rate aggregation (`sampler.rs`).
//! - **Safety & degradation boundaries**: Malformed/short/header lines are skipped before applying
//!   `.take(MAX_*)`, so noise rows never starve valid interfaces or disks. Interface and disk names
//!   pass through whitespace-first Bidi/control sanitization.

use super::super::types::{RawDiskStatCounters, RawNetDevCounters};
use super::sanitize::{
    MAX_DISK_NAME_CHARS, MAX_DISKSTATS_ROWS, MAX_IFACE_NAME_CHARS, MAX_NET_INTERFACES,
    sanitize_single_line,
};

/// Maximum numeric columns parsed per `/proc/net/dev` row (we consume indices `0..=11`).
const MAX_NET_DEV_COLS: usize = 16;
/// Minimum numeric columns required for rx/tx byte, packet, error, and drop fields.
const MIN_NET_DEV_COLS: usize = 12;
/// Minimum whitespace-delimited columns required for a `/proc/diskstats` row.
const MIN_DISKSTATS_COLS: usize = 14;

/// Parse `/proc/net/dev` text into per-interface raw byte/packet/error counters.
/// Applies `.take(MAX_NET_INTERFACES)` strictly *after* filtering out headers and malformed rows.
pub fn parse_proc_net_dev(raw: &str) -> Vec<RawNetDevCounters> {
    raw.lines()
        .filter_map(parse_proc_net_dev_line)
        .take(MAX_NET_INTERFACES)
        .collect()
}

fn parse_proc_net_dev_line(line: &str) -> Option<RawNetDevCounters> {
    if line.contains('|') {
        return None;
    }
    let (iface_part, stats_part) = line.split_once(':')?;
    let interface = sanitize_single_line(iface_part, MAX_IFACE_NAME_CHARS)?;
    let cols: Vec<u64> = stats_part
        .split_whitespace()
        .take(MAX_NET_DEV_COLS)
        .map(|s| s.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    if cols.len() < MIN_NET_DEV_COLS {
        return None;
    }
    Some(RawNetDevCounters {
        interface,
        rx_bytes: cols[0],
        rx_packets: cols[1],
        rx_errs: cols[2],
        rx_drop: cols[3],
        tx_bytes: cols[8],
        tx_packets: cols[9],
        tx_errs: cols[10],
        tx_drop: cols[11],
    })
}

/// Parse `/proc/diskstats` text into raw block-device counter rows.
/// Applies `.take(MAX_DISKSTATS_ROWS)` strictly *after* filtering out malformed lines.
pub fn parse_proc_diskstats(raw: &str) -> Vec<RawDiskStatCounters> {
    raw.lines()
        .filter_map(parse_proc_diskstats_line)
        .take(MAX_DISKSTATS_ROWS)
        .collect()
}

fn parse_proc_diskstats_line(line: &str) -> Option<RawDiskStatCounters> {
    let cols: Vec<&str> = line.split_whitespace().take(MIN_DISKSTATS_COLS).collect();
    if cols.len() < MIN_DISKSTATS_COLS {
        return None;
    }
    let major = cols[0].parse::<u32>().ok()?;
    let minor = cols[1].parse::<u32>().ok()?;
    let device = sanitize_single_line(cols[2], MAX_DISK_NAME_CHARS)?;

    let reads_completed = cols[3].parse::<u64>().ok()?;
    let sectors_read = cols[5].parse::<u64>().ok()?;
    let read_time_ms = cols[6].parse::<u64>().ok()?;
    let writes_completed = cols[7].parse::<u64>().ok()?;
    let sectors_written = cols[9].parse::<u64>().ok()?;
    let write_time_ms = cols[10].parse::<u64>().ok()?;
    let io_in_progress = cols[11].parse::<u64>().ok()?;
    let io_time_ms = cols[12].parse::<u64>().ok()?;

    Some(RawDiskStatCounters {
        major,
        minor,
        device,
        reads_completed,
        sectors_read,
        read_time_ms,
        writes_completed,
        sectors_written,
        write_time_ms,
        io_in_progress,
        io_time_ms,
    })
}
