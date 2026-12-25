//! Focused hardening unit tests for `resource_io::net_disk_sampler`.
//!
//! - **What this file owns**: Unit tests verifying saturating/non-finite counter math,
//!   whitespace-first Bidi/control sanitization, `.take(MAX)` placement after `.filter_map`,
//!   path-traversal rejection, and symlink-safe sysfs traversal without `O_NOFOLLOW`.
//! - **Explicitly does NOT own**: Sibling `resource_io/tests.rs` integration fixtures.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use super::proc_parse::{parse_proc_diskstats, parse_proc_net_dev};
use super::sampler::compute_resource_io_snapshot;
use super::sanitize::{
    MAX_DISK_MODEL_CHARS, MAX_DISKSTATS_ROWS, MAX_NET_INTERFACES, MAX_PHYSICAL_DISKS,
    MAX_PROC_NET_DEV_BYTES, clamp_finite_non_neg, delta_rate, delta_sector_bytes_rate,
    read_proc_bounded, sanitize_single_line,
};
use super::sysfs_probe::{classify_net_interface_in, discover_physical_whole_disks_in};
use super::super::types::{
    NetInterfaceKind, PhysicalDiskMeta, RawDiskStatCounters, RawNetDevCounters,
};

struct TempFixture(PathBuf);

impl TempFixture {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-net-disk-hardening-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn hardens_counter_math_zero_dt_wrap_and_non_finite_rates() {
    // Counter reset (`cur < prev`), zero/tiny/negative/non-finite elapsed times all saturate to 0.0.
    assert_eq!(delta_rate(50, 100, 1.0), 0.0);
    assert_eq!(delta_rate(500, 100, 0.0), 0.0);
    assert_eq!(delta_rate(500, 100, 0.01), 0.0);
    assert_eq!(delta_rate(500, 100, -2.0), 0.0);
    assert_eq!(delta_rate(500, 100, f64::NAN), 0.0);
    assert_eq!(delta_rate(500, 100, f64::INFINITY), 0.0);
    assert!(delta_rate(u64::MAX, 0, 1.0).is_finite());

    assert_eq!(clamp_finite_non_neg(f64::NAN), 0.0);
    assert_eq!(clamp_finite_non_neg(f64::INFINITY), 0.0);
    assert_eq!(clamp_finite_non_neg(-12.5), 0.0);
    assert_eq!(clamp_finite_non_neg(42.0), 42.0);

    // High cumulative sector counters near `u64::MAX / 512` still compute accurate delta bytes/s.
    let base_sectors = (u64::MAX / 512) - 10;
    let cur_sectors = base_sectors.saturating_add(2_000);
    assert!((delta_sector_bytes_rate(cur_sectors, base_sectors, 1.0) - 1_024_000.0).abs() < 1.0);
    assert_eq!(delta_sector_bytes_rate(base_sectors, cur_sectors, 1.0), 0.0);

    // Verify `compute_resource_io_snapshot` saturates cleanly on `NaN`, `0.0`, and counter reset.
    let tmp = TempFixture::new("math");
    let prev_net = HashMap::from([(
        "enp1s0".to_string(),
        RawNetDevCounters {
            interface: "enp1s0".to_string(),
            rx_bytes: 5_000,
            rx_packets: 50,
            rx_errs: 0,
            rx_drop: 0,
            tx_bytes: 2_000,
            tx_packets: 20,
            tx_errs: 0,
            tx_drop: 0,
        },
    )]);
    let cur_net = vec![RawNetDevCounters {
        interface: "enp1s0".to_string(),
        rx_bytes: 1_000, // reset below prev
        rx_packets: 10,
        rx_errs: 0,
        rx_drop: 0,
        tx_bytes: 4_000,
        tx_packets: 40,
        tx_errs: 0,
        tx_drop: 0,
    }];
    let prev_disks = HashMap::from([(
        "nvme0n1".to_string(),
        RawDiskStatCounters {
            major: 259,
            minor: 0,
            device: "nvme0n1".to_string(),
            reads_completed: 100,
            sectors_read: base_sectors,
            read_time_ms: 0,
            writes_completed: 50,
            sectors_written: 1_000,
            write_time_ms: 0,
            io_in_progress: 0,
            io_time_ms: 0,
        },
    )]);
    let cur_disks = vec![RawDiskStatCounters {
        major: 259,
        minor: 0,
        device: "nvme0n1".to_string(),
        reads_completed: 110,
        sectors_read: cur_sectors,
        read_time_ms: 0,
        writes_completed: 10, // reset below prev
        sectors_written: 500,
        write_time_ms: 0,
        io_in_progress: 1,
        io_time_ms: 0,
    }];
    let meta = HashMap::from([(
        "nvme0n1".to_string(),
        PhysicalDiskMeta {
            name: "nvme0n1".to_string(),
            model: Some("SSD\t\n\u{202E} Pro\x07".to_string()),
            size_bytes: 1024 * 1024,
            rotational: false,
        },
    )]);

    for bad_dt in [None, Some(0.0), Some(-1.0), Some(f64::NAN), Some(f64::INFINITY)] {
        let snap = compute_resource_io_snapshot(
            &cur_net,
            &prev_net,
            &tmp.0,
            &cur_disks,
            &prev_disks,
            &meta,
            bad_dt,
        );
        assert_eq!(snap.total_rx_bytes_per_sec, 0.0);
        assert_eq!(snap.total_tx_bytes_per_sec, 0.0);
        assert_eq!(snap.total_disk_read_bytes_per_sec, 0.0);
        assert_eq!(snap.total_disk_write_bytes_per_sec, 0.0);
        assert_eq!(snap.physical_disks[0].model.as_deref(), Some("SSD Pro"));
    }

    let snap = compute_resource_io_snapshot(
        &cur_net,
        &prev_net,
        &tmp.0,
        &cur_disks,
        &prev_disks,
        &meta,
        Some(1.0),
    );
    assert_eq!(snap.total_rx_bytes_per_sec, 0.0);
    assert!((snap.total_tx_bytes_per_sec - 2_000.0).abs() < 0.1);
    assert!((snap.total_disk_read_bytes_per_sec - 1_024_000.0).abs() < 1.0);
    assert_eq!(snap.total_disk_write_bytes_per_sec, 0.0);
    assert!((snap.total_disk_read_iops - 10.0).abs() < 0.1);
    assert_eq!(snap.total_disk_write_iops, 0.0);
}

#[test]
fn sanitizes_bidi_control_caps_filter_map_and_follows_sysfs_symlinks() {
    // Whitespace-first ordering prevents `\t`/`\n`/`\r` from gluing tokens together.
    assert_eq!(
        sanitize_single_line("  Intel\n\tWi-Fi\r\n\x07\x1B\u{202E}7\u{200B}  ", MAX_DISK_MODEL_CHARS)
            .as_deref(),
        Some("Intel Wi-Fi 7")
    );
    assert_eq!(sanitize_single_line("\u{202E}\u{2066}\x07\t\n ", 32), None);

    // `/proc/net/dev` and `/proc/diskstats` sanitize names and apply `.take(MAX)` AFTER filtering.
    let mut net_raw = String::from("Inter-| Receive | Transmit\nface |bytes\n");
    for i in 0..30 {
        net_raw.push_str(&format!("malformed line {i}\n"));
    }
    net_raw.push_str("en\u{202E}p0\x07: 100 1 0 0 0 0 0 0 200 2 0 0 0 0 0 0\n");
    for i in 0..(MAX_NET_INTERFACES + 20) {
        net_raw.push_str(&format!("eth{i}: 1 1 0 0 0 0 0 0 1 1 0 0 0 0 0 0\n"));
    }
    let parsed_net = parse_proc_net_dev(&net_raw);
    assert_eq!(parsed_net.len(), MAX_NET_INTERFACES);
    assert_eq!(parsed_net[0].interface, "enp0");

    let mut disk_raw = String::new();
    for i in 0..20 {
        disk_raw.push_str(&format!("bad {i}\n"));
    }
    disk_raw.push_str(" 259 0 nv\u{202E}me0n1\x07 1 0 2 0 3 0 4 0 0 0 0\n");
    for i in 0..(MAX_DISKSTATS_ROWS + 20) {
        disk_raw.push_str(&format!(" 8 {i} sd{i} 1 0 2 0 3 0 4 0 0 0 0\n"));
    }
    let parsed_disks = parse_proc_diskstats(&disk_raw);
    assert_eq!(parsed_disks.len(), MAX_DISKSTATS_ROWS);
    assert_eq!(parsed_disks[0].device, "nvme0n1");

    let tmp = TempFixture::new("sysfs");
    let sys_net = tmp.0.join("sys_net");
    let sys_block = tmp.0.join("sys_block");
    let sys_nvme = tmp.0.join("sys_nvme");
    let backing_net = tmp.0.join("devices_net_enp3s0");
    let backing_disk = tmp.0.join("devices_pci_nvme0n1");
    fs::create_dir_all(&sys_net).unwrap();
    fs::create_dir_all(&sys_block).unwrap();
    fs::create_dir_all(&sys_nvme).unwrap();
    fs::create_dir_all(backing_net.join("device")).unwrap();
    fs::write(backing_net.join("operstate"), "up\u{202E}\n").unwrap();
    fs::write(backing_net.join("type"), "1\n").unwrap();
    fs::write(backing_net.join("flags"), "0x1003\n").unwrap();
    symlink(&backing_net, sys_net.join("enp3s0")).unwrap();

    // Symlinked `/sys/class/net/<iface>` resolves cleanly (no `O_NOFOLLOW`), while traversal rejects.
    let (kind, state, is_up) = classify_net_interface_in(&sys_net, "enp3s0");
    assert_eq!(kind, NetInterfaceKind::Ethernet);
    assert_eq!(state, "up");
    assert!(is_up);
    assert_eq!(
        classify_net_interface_in(&sys_net, "../etc"),
        (NetInterfaceKind::Other, "unknown".to_string(), false)
    );

    // > MAX_PHYSICAL_DISKS virtual `loop*` entries must NOT starve the real symlinked disk.
    for i in 0..(MAX_PHYSICAL_DISKS + 30) {
        let lp = sys_block.join(format!("loop{i}"));
        fs::create_dir_all(&lp).unwrap();
        fs::write(lp.join("size"), "4096\n").unwrap();
    }
    fs::create_dir_all(backing_disk.join("device")).unwrap();
    fs::create_dir_all(backing_disk.join("queue")).unwrap();
    fs::write(backing_disk.join("size"), "1000\n").unwrap();
    fs::write(backing_disk.join("queue/rotational"), "0\n").unwrap();
    fs::write(
        backing_disk.join("device/model"),
        "Samsung\t\n\u{202E}990\x07PRO\n",
    )
    .unwrap();
    symlink(&backing_disk, sys_block.join("nvme0n1")).unwrap();

    let disks = discover_physical_whole_disks_in(&sys_block, &sys_nvme);
    let nvme = disks.get("nvme0n1").expect("symlinked physical disk must be found");
    assert_eq!(nvme.model.as_deref(), Some("Samsung 990PRO"));

    // Oversized `/proc` fixture is cleanly rejected by `read_proc_bounded`.
    let huge = tmp.0.join("huge_proc_net_dev");
    fs::write(&huge, vec![b'a'; MAX_PROC_NET_DEV_BYTES + 1]).unwrap();
    assert!(read_proc_bounded(&huge, MAX_PROC_NET_DEV_BYTES).is_none());
}
