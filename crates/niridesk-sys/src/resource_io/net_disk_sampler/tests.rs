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
    MAX_DISK_MODEL_CHARS, MAX_DISK_NAME_CHARS, MAX_DISKSTATS_ROWS, MAX_IFACE_NAME_CHARS,
    MAX_NET_INTERFACES, MAX_PHYSICAL_DISKS, MAX_PROC_NET_DEV_BYTES, MAX_UEVENT_LINES,
    clamp_finite_non_neg, delta_rate, delta_sector_bytes_rate, is_safe_sysfs_entry_name,
    read_proc_bounded, sanitize_single_line,
};
use super::sysfs_probe::{classify_net_interface_in, discover_physical_whole_disks_in};
use super::super::types::{
    MIN_DELTA_SECS, NetInterfaceKind, PhysicalDiskMeta, RawDiskStatCounters, RawNetDevCounters,
    SECTOR_BYTES,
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

#[test]
fn sanitize_single_line_edge_cases_and_char_caps() {
    const ALL_17_BIDI: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];

    assert_eq!(sanitize_single_line("abc", 0), None);
    assert_eq!(sanitize_single_line("", 8), None);
    // Truncation is hard-capped at `max_chars` (no ellipsis) and strips trailing space.
    assert_eq!(sanitize_single_line("ab c", 3).as_deref(), Some("ab"));
    assert_eq!(sanitize_single_line("abcdef", 3).as_deref(), Some("abc"));
    assert_eq!(sanitize_single_line("你好世界", 2).as_deref(), Some("你好"));
    assert_eq!(sanitize_single_line("a b", 1).as_deref(), Some("a"));
    assert_eq!(sanitize_single_line("ab", 1).as_deref(), Some("a"));
    assert_eq!(sanitize_single_line("  a", 1).as_deref(), Some("a"));
    assert_eq!(sanitize_single_line("\u{200B}a", 1).as_deref(), Some("a"));
    assert_eq!(sanitize_single_line("\u{200B}", 1), None);

    // Every canonical Bidi/invisible format scalar is stripped both wrapped and standalone.
    for ch in ALL_17_BIDI {
        let wrapped = format!("a{ch}b");
        assert_eq!(sanitize_single_line(&wrapped, 8).as_deref(), Some("ab"));
        let only = ch.to_string();
        assert_eq!(sanitize_single_line(&only, 8), None);
    }

    // Whitespace-control characters collapse to single ASCII spaces instead of fusing words.
    assert_eq!(
        sanitize_single_line("a\tb\nc\rd\u{000B}e\u{000C}f\u{0085}g", 32).as_deref(),
        Some("a b c d e f g")
    );
    assert_eq!(
        sanitize_single_line("a\x00\x07\x1b\x7fb", 32).as_deref(),
        Some("ab")
    );
}

#[test]
fn is_safe_sysfs_entry_name_rejects_traversal_and_controls() {
    for bad in [
        "",
        ".",
        "..",
        "a/b",
        "a\\b",
        "a\0b",
        "a..b",
        "eth 0",
        "eth\t0",
        "eth\n0",
        "eth\x070",
        "12345678901234567",
    ] {
        assert!(!is_safe_sysfs_entry_name(bad, 16), "should reject {bad:?}");
    }
    assert!(is_safe_sysfs_entry_name("enp0s3", 16));
    assert!(is_safe_sysfs_entry_name("br-1234abcd", 16));
    assert!(is_safe_sysfs_entry_name("nvme0n1", 16));
    assert!(is_safe_sysfs_entry_name("eth0.100", 16));
    assert!(is_safe_sysfs_entry_name("1234567890123456", 16));
}

#[test]
fn counter_math_threshold_boundaries_and_overflow() {
    let below_dt = MIN_DELTA_SECS - 0.000_001;
    assert_eq!(delta_rate(500, 100, below_dt), 0.0);
    assert!((delta_rate(500, 100, MIN_DELTA_SECS) - (400.0 / MIN_DELTA_SECS)).abs() < 0.01);

    for bad_dt in [
        0.0,
        -0.0,
        f64::MIN_POSITIVE,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        assert_eq!(delta_rate(500, 100, bad_dt), 0.0);
        assert_eq!(delta_sector_bytes_rate(100, 10, bad_dt), 0.0);
    }

    // Equal counters and wrap from u64::MAX down to small value both saturate to 0.0.
    assert_eq!(delta_rate(100, 100, 1.0), 0.0);
    assert_eq!(delta_rate(100, u64::MAX, 1.0), 0.0);
    assert!((delta_rate(u64::MAX, u64::MAX - 100, 1.0) - 100.0).abs() < 0.001);

    assert_eq!(delta_sector_bytes_rate(50, 50, 1.0), 0.0);
    assert_eq!(delta_sector_bytes_rate(51, 50, below_dt), 0.0);
    assert!(
        (delta_sector_bytes_rate(51, 50, MIN_DELTA_SECS) - (SECTOR_BYTES as f64 / MIN_DELTA_SECS))
            .abs()
            < 0.1
    );
    assert!(
        (delta_sector_bytes_rate(u64::MAX, u64::MAX - 5, 0.5) - (5.0 * SECTOR_BYTES as f64 / 0.5))
            .abs()
            < 0.1
    );
    let huge_rate = delta_sector_bytes_rate(u64::MAX, 0, 1.0);
    assert!(huge_rate.is_finite() && huge_rate > 0.0);

    // Negative zero normalizes to positive zero; -inf clamps to 0.0.
    let neg_zero = clamp_finite_non_neg(-0.0);
    assert_eq!(neg_zero, 0.0);
    assert!(neg_zero.is_sign_positive());
    assert_eq!(clamp_finite_non_neg(f64::NEG_INFINITY), 0.0);
}

#[test]
fn parse_proc_net_dev_rejects_malformed_lines_and_handles_boundaries() {
    assert!(parse_proc_net_dev("").is_empty());

    let overflow = (u64::MAX as u128) + 1;
    let long_iface = "a".repeat(MAX_IFACE_NAME_CHARS + 10);
    let raw = format!(
        "Inter-| Receive | Transmit\n\
         no_colon_here 1 2 3 4 5 6 7 8 9 10 11 12\n\
         eth0:1: 1 2 3 4 5 6 7 8 9 10 11 12\n\
         \u{202E}\x07: 1 2 3 4 5 6 7 8 9 10 11 12\n\
         short0: 1 2 3 4 5 6 7 8 9 10 11\n\
         bad0: abc 2 3 4 5 6 7 8 9 10 11 12\n\
         bad11: 1 2 3 4 5 6 7 8 9 10 11 xyz\n\
         bad15: 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 bad\n\
         neg0: -1 2 3 4 5 6 7 8 9 10 11 12\n\
         ovf0: {overflow} 2 3 4 5 6 7 8 9 10 11 12\n\
         exact12: 10 11 12 13 14 15 16 17 20 21 22 23\n\
         extra17: {} 1 2 3 4 5 6 7 30 31 32 33 0 0 0 0 ignored_col16\n\
         {long_iface}: 1 0 0 0 0 0 0 0 2 0 0 0\n",
        u64::MAX
    );

    let parsed = parse_proc_net_dev(&raw);
    assert_eq!(parsed.len(), 3);

    assert_eq!(parsed[0].interface, "exact12");
    assert_eq!(parsed[0].rx_bytes, 10);
    assert_eq!(parsed[0].rx_packets, 11);
    assert_eq!(parsed[0].rx_errs, 12);
    assert_eq!(parsed[0].rx_drop, 13);
    assert_eq!(parsed[0].tx_bytes, 20);
    assert_eq!(parsed[0].tx_packets, 21);
    assert_eq!(parsed[0].tx_errs, 22);
    assert_eq!(parsed[0].tx_drop, 23);

    assert_eq!(parsed[1].interface, "extra17");
    assert_eq!(parsed[1].rx_bytes, u64::MAX);
    assert_eq!(parsed[1].tx_bytes, 30);

    assert_eq!(parsed[2].interface.len(), MAX_IFACE_NAME_CHARS);
}

#[test]
fn parse_proc_diskstats_rejects_malformed_lines_and_handles_extended_cols() {
    assert!(parse_proc_diskstats("").is_empty());

    let major_ovf = (u32::MAX as u64) + 1;
    let long_dev = "d".repeat(MAX_DISK_NAME_CHARS + 8);
    let raw = format!(
        " 8 0 short13 1 2 3 4 5 6 7 8 9 10\n\
         bad 0 sda 1 0 2 3 4 0 5 6 7 8 9\n\
         8 bad sda 1 0 2 3 4 0 5 6 7 8 9\n\
         {major_ovf} 0 sda 1 0 2 3 4 0 5 6 7 8 9\n\
         8 0 \u{202E}\x07 1 0 2 3 4 0 5 6 7 8 9\n\
         8 0 badcol3 x 0 2 3 4 0 5 6 7 8 9\n\
         8 0 badcol5 1 0 x 3 4 0 5 6 7 8 9\n\
         8 0 badcol12 1 0 2 3 4 0 5 6 7 x 9\n\
         259 0 nv\u{202E}me1n1 10 ignored4 200 30 40 ignored8 500 60 7 80 ignored13\n\
         8 16 sdb 11 0 220 33 44 0 550 66 1 77 88 0 0 0 0 0 0\n\
         8 32 {long_dev} 1 0 2 3 4 0 5 6 7 8 9\n"
    );

    let parsed = parse_proc_diskstats(&raw);
    assert_eq!(parsed.len(), 3);

    assert_eq!(parsed[0].device, "nvme1n1");
    assert_eq!(parsed[0].major, 259);
    assert_eq!(parsed[0].minor, 0);
    assert_eq!(parsed[0].reads_completed, 10);
    assert_eq!(parsed[0].sectors_read, 200);
    assert_eq!(parsed[0].read_time_ms, 30);
    assert_eq!(parsed[0].writes_completed, 40);
    assert_eq!(parsed[0].sectors_written, 500);
    assert_eq!(parsed[0].write_time_ms, 60);
    assert_eq!(parsed[0].io_in_progress, 7);
    assert_eq!(parsed[0].io_time_ms, 80);

    assert_eq!(parsed[1].device, "sdb");
    assert_eq!(parsed[1].sectors_read, 220);
    assert_eq!(parsed[1].sectors_written, 550);

    assert_eq!(parsed[2].device.len(), MAX_DISK_NAME_CHARS);
}

#[test]
fn classify_net_interface_and_virtual_bridge_fallback_rules() {
    let tmp = TempFixture::new("classify-fallback");
    let sys_net = tmp.0.join("sys_net");
    let sys_block = tmp.0.join("sys_block");
    let sys_nvme = tmp.0.join("sys_nvme");
    fs::create_dir_all(&sys_net).unwrap();
    fs::create_dir_all(&sys_nvme).unwrap();

    // Missing sys_block root degrades to empty map.
    assert!(discover_physical_whole_disks_in(&sys_block, &sys_nvme).is_empty());

    // VPN operstate/IFF_UP combinations + uppercase 0X prefix + uevent line cap (256).
    let past_cap_uevent = format!("{}DEVTYPE=wireguard\n", "FOO=bar\n".repeat(MAX_UEVENT_LINES));
    for (name, oper, flags, if_type, uevent) in [
        ("tun_up", "unknown", "0X91", "65534", ""),
        ("tun_no_iff", "unknown", "0x0", "65534", ""),
        ("tun_down", "down", "0x91", "65534", ""),
        ("eth_unk", "unknown", "0x1", "1", ""),
        ("custom_past_cap", "up", "0x1", "1", past_cap_uevent.as_str()),
        ("br-test", "up", "0x1003", "1", "DEVTYPE=bridge\n"),
    ] {
        let d = sys_net.join(name);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("operstate"), format!("{oper}\n")).unwrap();
        fs::write(d.join("flags"), format!("{flags}\n")).unwrap();
        fs::write(d.join("type"), format!("{if_type}\n")).unwrap();
        if !uevent.is_empty() {
            fs::write(d.join("uevent"), uevent).unwrap();
        }
    }

    assert_eq!(
        classify_net_interface_in(&sys_net, "tun_up"),
        (NetInterfaceKind::Vpn, "unknown".to_string(), true)
    );
    assert_eq!(
        classify_net_interface_in(&sys_net, "tun_no_iff"),
        (NetInterfaceKind::Vpn, "unknown".to_string(), false)
    );
    assert_eq!(
        classify_net_interface_in(&sys_net, "tun_down"),
        (NetInterfaceKind::Vpn, "down".to_string(), false)
    );
    assert_eq!(
        classify_net_interface_in(&sys_net, "eth_unk"),
        (NetInterfaceKind::Ethernet, "unknown".to_string(), false)
    );
    assert_eq!(
        classify_net_interface_in(&sys_net, "custom_past_cap"),
        (NetInterfaceKind::Other, "up".to_string(), true)
    );

    // Block device filtering: excluded prefixes, partition, hidden, optical type 5, size 0, rotational HDD.
    fs::create_dir_all(&sys_block).unwrap();
    for excl in ["ram0", "dm-0", "md0", "nbd0", "sr0", "fd0", "brd0"] {
        let d = sys_block.join(excl);
        fs::create_dir_all(d.join("device")).unwrap();
        fs::write(d.join("size"), "100\n").unwrap();
    }
    let part = sys_block.join("sda1");
    fs::create_dir_all(part.join("device")).unwrap();
    fs::write(part.join("partition"), "1\n").unwrap();
    fs::write(part.join("size"), "100\n").unwrap();

    let hidden = sys_block.join("sdb");
    fs::create_dir_all(hidden.join("device")).unwrap();
    fs::write(hidden.join("hidden"), "1\n").unwrap();
    fs::write(hidden.join("size"), "100\n").unwrap();

    let rom = sys_block.join("sdc");
    fs::create_dir_all(rom.join("device")).unwrap();
    fs::write(rom.join("device/type"), "5\n").unwrap();
    fs::write(rom.join("size"), "100\n").unwrap();

    let zero_sz = sys_block.join("sdd");
    fs::create_dir_all(zero_sz.join("device")).unwrap();
    fs::write(zero_sz.join("size"), "0\n").unwrap();

    let nodev = sys_block.join("sde");
    fs::create_dir_all(&nodev).unwrap();
    fs::write(nodev.join("size"), "100\n").unwrap();

    let hdd = sys_block.join("sdf");
    fs::create_dir_all(hdd.join("device")).unwrap();
    fs::create_dir_all(hdd.join("queue")).unwrap();
    fs::write(hdd.join("size"), "1000\n").unwrap();
    fs::write(hdd.join("queue/rotational"), "1\n").unwrap();

    let bad_nvme = sys_block.join("nvmeXn1");
    fs::create_dir_all(bad_nvme.join("device")).unwrap();
    fs::write(bad_nvme.join("size"), "100\n").unwrap();
    fs::create_dir_all(sys_nvme.join("nvmeX")).unwrap();
    fs::write(sys_nvme.join("nvmeX/model"), "ShouldNotMatch\n").unwrap();

    let disks = discover_physical_whole_disks_in(&sys_block, &sys_nvme);
    assert_eq!(disks.len(), 2);
    assert_eq!(disks.get("sdf").map(|d| d.rotational), Some(true));
    assert_eq!(disks.get("sdf").map(|d| d.size_bytes), Some(1000 * SECTOR_BYTES));
    assert_eq!(disks.get("nvmeXn1").and_then(|d| d.model.as_deref()), None);

    // Virtual bridge fallback appears when no primary interface exists and delta > 0.
    let make_net = |iface: &str, rx: u64, tx: u64| RawNetDevCounters {
        interface: iface.to_string(),
        rx_bytes: rx,
        rx_packets: rx / 100,
        rx_errs: 0,
        rx_drop: 0,
        tx_bytes: tx,
        tx_packets: tx / 100,
        tx_errs: 0,
        tx_drop: 0,
    };
    let prev_net = HashMap::from([("br-test".to_string(), make_net("br-test", 100, 100))]);
    let cur_net_only_br = vec![make_net("br-test", 1100, 600)];
    let snap_fb = compute_resource_io_snapshot(
        &cur_net_only_br,
        &prev_net,
        &sys_net,
        &[],
        &HashMap::new(),
        &HashMap::new(),
        Some(1.0),
    );
    assert_eq!(snap_fb.net_interfaces.len(), 1);
    assert_eq!(snap_fb.net_interfaces[0].interface, "br-test");
    assert!((snap_fb.total_rx_bytes_per_sec - 1000.0).abs() < 0.1);

    // Adding even a down primary interface suppresses virtual bridge fallback.
    let cur_net_with_primary = vec![
        make_net("br-test", 1100, 600),
        make_net("eth_unk", 0, 0),
    ];
    let snap_no_fb = compute_resource_io_snapshot(
        &cur_net_with_primary,
        &prev_net,
        &sys_net,
        &[],
        &HashMap::new(),
        &HashMap::new(),
        Some(1.0),
    );
    assert_eq!(snap_no_fb.net_interfaces.len(), 1);
    assert_eq!(snap_no_fb.net_interfaces[0].interface, "eth_unk");
    assert_eq!(snap_no_fb.total_rx_bytes_per_sec, 0.0);

    // New disk absent from `prev_disks` yields 0.0 rates and saturating `total_read_bytes`.
    let cur_disk = vec![RawDiskStatCounters {
        major: 8,
        minor: 80,
        device: "sdf".to_string(),
        reads_completed: 5,
        sectors_read: u64::MAX,
        read_time_ms: 0,
        writes_completed: 2,
        sectors_written: 10,
        write_time_ms: 0,
        io_in_progress: 0,
        io_time_ms: 0,
    }];
    let snap_disk = compute_resource_io_snapshot(
        &[],
        &HashMap::new(),
        &sys_net,
        &cur_disk,
        &HashMap::new(),
        &disks,
        Some(1.0),
    );
    assert_eq!(snap_disk.physical_disks.len(), 1);
    assert_eq!(snap_disk.physical_disks[0].read_bytes_per_sec, 0.0);
    assert_eq!(snap_disk.physical_disks[0].total_read_bytes, u64::MAX);
    assert_eq!(
        snap_disk.physical_disks[0].total_write_bytes,
        10 * SECTOR_BYTES
    );

    // Sub-20ms dt yields 0.0; exact 0.02s dt yields real rate.
    let snap_tiny = compute_resource_io_snapshot(
        &cur_net_only_br,
        &prev_net,
        &sys_net,
        &[],
        &HashMap::new(),
        &HashMap::new(),
        Some(MIN_DELTA_SECS - 0.001),
    );
    assert_eq!(snap_tiny.total_rx_bytes_per_sec, 0.0);
    let snap_exact = compute_resource_io_snapshot(
        &cur_net_only_br,
        &prev_net,
        &sys_net,
        &[],
        &HashMap::new(),
        &HashMap::new(),
        Some(MIN_DELTA_SECS),
    );
    assert!((snap_exact.total_rx_bytes_per_sec - (1000.0 / MIN_DELTA_SECS)).abs() < 0.1);
}
