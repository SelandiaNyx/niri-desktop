//! Unit tests for `resource_io` NIC/disk sampling, FD bounds, socket decoding, and `EACCES`.
//!
//! - **What this file owns**: Temp-dir fixture tests and unprivileged live self-process probes.
//! - **Explicitly does NOT own**: Privileged mutations or external CLI invocations.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::*;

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
    // SAFETY: `libc::geteuid()` is always safe and side-effect-free.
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

    // SAFETY: `libc::geteuid()` is always safe and side-effect-free.
    if unsafe { libc::geteuid() } != 0 {
        assert_eq!(res.io, ProcessIoAccess::PermissionDenied);
        assert_eq!(res.fds, ProcessFdAccess::PermissionDenied);
    }
}

#[test]
fn hardens_fd_bidi_sanitization_socket_hex_and_row_caps() {
    // Reject signed/malformed hex tokens and signed socket inode strings.
    assert_eq!(decode_proc_net_endpoint("+100007F:1F90", false), None);
    assert_eq!(decode_proc_net_endpoint("0100007F:+1F9", false), None);
    assert_eq!(
        decode_proc_net_endpoint("00000000000000000000000001000000:+14E", true),
        None
    );
    assert_eq!(categorize_fd_target("socket:[+42]"), (FdCategory::Socket, None));
    assert_eq!(categorize_fd_target("socket:[42]"), (FdCategory::Socket, Some(42)));

    // Bidi-spoofed interface name must not alias onto a real sysfs interface directory.
    let tmp = TempRoot::new("bidi-iface");
    let sys_net = tmp.0.join("sys_net");
    let lo_dir = sys_net.join("lo");
    fs::create_dir_all(&lo_dir).unwrap();
    fs::write(lo_dir.join("type"), "772\n").unwrap();
    assert_eq!(
        classify_net_interface_in(&sys_net, "lo\u{202E}"),
        (NetInterfaceKind::Other, "unknown".to_string(), false)
    );

    // FD targets, `notable_files`, and `device_paths` strip canonical 17-char Bidi + controls.
    let pid_dir = tmp.0.join("777");
    let fd_dir = pid_dir.join("fd");
    fs::create_dir_all(&fd_dir).unwrap();
    symlink(
        "/tmp/doc\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\x1b.txt",
        fd_dir.join("0"),
    )
    .unwrap();
    symlink("/dev/hidraw0\u{202E}\x07", fd_dir.join("1")).unwrap();

    let res = inspect_process_resources_in(777, &tmp.0);
    match res.fds {
        ProcessFdAccess::Available(b) => {
            assert_eq!(b.notable_files, vec!["/tmp/doc.txt"]);
            assert_eq!(b.device_paths, vec!["/dev/hidraw0"]);
            assert_eq!(b.entries[0].target, "/tmp/doc.txt");
            assert_eq!(b.entries[1].target, "/dev/hidraw0");
        }
        other => panic!("expected available fd breakdown, got {other:?}"),
    }

    // Direct `parse_proc_net_sockets_into` enforces the row cap (16_384).
    let mut big_table = String::new();
    for i in 1..=16_400_u64 {
        big_table.push_str(&format!(
            "0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 {i}\n"
        ));
    }
    let mut parsed = std::collections::HashMap::new();
    parse_proc_net_sockets_into(&big_table, SocketProtocol::Tcp, &mut parsed);
    assert_eq!(parsed.len(), 16_384);
}

#[test]
fn parses_proc_pid_io_all_fields_and_ignores_malformed_lines() {
    assert_eq!(parse_proc_pid_io(""), ProcessIoCounters::default());

    let overflow = (u64::MAX as u128) + 1;
    let raw = format!(
        "no_colon_line\n\
         unknown_key: 999\n\
         rchar: 100\n\
           rchar  :  250  \n\
         wchar: -1\n\
         syscr: 1.5\n\
         syscw: abc\n\
         read_bytes: {overflow}\n\
         write_bytes: {}\n\
         cancelled_write_bytes: 77\n\
         syscr: 42\n\
         syscw: 19\n\
         wchar: 88\n\
         read_bytes: 512\n",
        u64::MAX
    );

    let io = parse_proc_pid_io(&raw);
    assert_eq!(io.rchar, 250);
    assert_eq!(io.wchar, 88);
    assert_eq!(io.syscr, 42);
    assert_eq!(io.syscw, 19);
    assert_eq!(io.read_bytes, 512);
    assert_eq!(io.write_bytes, u64::MAX);
    assert_eq!(io.cancelled_write_bytes, 77);
}

#[test]
fn decodes_proc_net_endpoints_ipv4_ipv6_and_rejects_malformed() {
    assert_eq!(
        decode_proc_net_endpoint("00000000:0000", false).as_deref(),
        Some("0.0.0.0:0")
    );
    assert_eq!(
        decode_proc_net_endpoint("  00000000:ffff  ", false).as_deref(),
        Some("0.0.0.0:65535")
    );
    assert_eq!(
        decode_proc_net_endpoint("00000000:1", false).as_deref(),
        Some("0.0.0.0:1")
    );
    assert_eq!(
        decode_proc_net_endpoint("00000000000000000000000000000000:0000", true).as_deref(),
        Some("[::]:0")
    );
    assert_eq!(
        decode_proc_net_endpoint("00000000000000000000000000000000:1bb", true).as_deref(),
        Some("[::]:443")
    );

    #[cfg(target_endian = "little")]
    {
        assert_eq!(
            decode_proc_net_endpoint("0100007f:1f90", false).as_deref(),
            Some("127.0.0.1:8080")
        );
        assert_eq!(
            decode_proc_net_endpoint("0000000000000000FFFF00000100007F:0050", true).as_deref(),
            Some("[::ffff:127.0.0.1]:80")
        );
        assert_eq!(
            decode_proc_net_endpoint("B80D0120000000000000000001000000:01BB", true).as_deref(),
            Some("[2001:db8::1]:443")
        );
    }

    for (bad, is_v6) in [
        ("", false),
        ("0100007F", false),
        ("0100007F:1F90:00", false),
        (":1F90", false),
        ("0100007F:", false),
        ("0100007F:1F900", false),
        ("0100007:1F90", false),
        ("0100007F0:1F90", false),
        ("0100007G:1F90", false),
        ("-100007F:1F90", false),
        ("0x00007F:1F90", false),
        ("00000000000000000000000000000000:0000", false),
        ("0100007F:1F90", true),
        ("0000000000000000000000000000000:0000", true),
        ("000000000000000000000000000000000:0000", true),
    ] {
        assert_eq!(decode_proc_net_endpoint(bad, is_v6), None, "input={bad:?} v6={is_v6}");
    }
}

#[test]
fn decodes_all_socket_states_protocols_dedup_and_table_loading() {
    assert_eq!(SocketProtocol::Tcp.as_badge(), "TCP");
    assert_eq!(SocketProtocol::Tcp6.as_badge(), "TCP6");
    assert_eq!(SocketProtocol::Udp.as_badge(), "UDP");
    assert_eq!(SocketProtocol::Udp6.as_badge(), "UDP6");

    assert_eq!(SocketState::Listen.rank(), 0);
    assert_eq!(SocketState::Bound.rank(), 1);
    assert_eq!(SocketState::Established.rank(), 2);
    assert_eq!(SocketState::SynSent.rank(), 3);
    assert_eq!(SocketState::SynRecv.rank(), 3);
    for state in [
        SocketState::FinWait1,
        SocketState::FinWait2,
        SocketState::TimeWait,
        SocketState::Close,
        SocketState::CloseWait,
        SocketState::LastAck,
        SocketState::Closing,
        SocketState::Unknown(0),
    ] {
        assert_eq!(state.rank(), 4);
    }

    let mut tcp_rows = String::from(
        "  sl local_address rem_address st tx_queue rx_queue tr tm->when retrnsmt uid timeout inode\n\
         \n\
         no_colon_line\n\
         0: 00000000:0001 00000000:0000 01 0 0 0 0 1000\n\
         0: 00000000:0001 00000000:0000 01 0 0 0 0 1000 0 notnum\n\
         0: 00000000:0001 00000000:0000 01 0 0 0 0 1000 0 0\n\
         0: BADADDR:0001 00000000:0000 01 0 0 0 0 1000 0 90\n\
         0: 00000000:0001 BADADDR:0000 01 0 0 0 0 1000 0 91\n",
    );
    let expected_states = [
        ("01", 101_u64, SocketState::Established),
        ("02", 102, SocketState::SynSent),
        ("03", 103, SocketState::SynRecv),
        ("04", 104, SocketState::FinWait1),
        ("05", 105, SocketState::FinWait2),
        ("06", 106, SocketState::TimeWait),
        ("07", 107, SocketState::Close),
        ("08", 108, SocketState::CloseWait),
        ("09", 109, SocketState::LastAck),
        ("0a", 110, SocketState::Listen),
        ("0b", 111, SocketState::Closing),
        ("0C", 112, SocketState::Unknown(0x0C)),
        ("00", 113, SocketState::Unknown(0)),
        ("ZZ", 114, SocketState::Unknown(0)),
        ("100", 115, SocketState::Unknown(0)),
        ("+1", 116, SocketState::Unknown(0)),
    ];
    for (hex, ino, _) in expected_states {
        tcp_rows.push_str(&format!(
            "0: 00000000:0050 00000000:0000 {hex} 0:0 0:0 0 baduid 0 {ino}\n"
        ));
    }
    // Duplicate inode 101 must keep the first inserted row (Established, port 80).
    tcp_rows.push_str("1: 00000000:0051 00000000:0000 0A 0:0 0:0 0 1000 0 101\n");

    let mut tcp_map = std::collections::HashMap::new();
    parse_proc_net_sockets_into(&tcp_rows, SocketProtocol::Tcp, &mut tcp_map);
    assert_eq!(tcp_map.len(), expected_states.len());
    for (_, ino, exp_state) in expected_states {
        let entry = tcp_map.get(&ino);
        assert_eq!(entry.map(|e| e.state), Some(exp_state));
        assert_eq!(entry.map(|e| e.uid), Some(0));
    }
    assert_eq!(
        tcp_map.get(&101).map(|e| e.local_endpoint.as_str()),
        Some("0.0.0.0:80")
    );

    // Load combined `/proc/net/{tcp,tcp6,udp,udp6}` table with `tcp6` and `udp6` absent.
    let tmp = TempRoot::new("net-table");
    let net_dir = tmp.0.join("net");
    fs::create_dir_all(&net_dir).unwrap();
    fs::write(
        net_dir.join("tcp"),
        "0: 00000000:0050 00000000:0000 0A 0:0 0:0 0 1000 0 201\n",
    )
    .unwrap();
    fs::write(
        net_dir.join("udp"),
        "0: 00000000:0035 00000000:0000 07 0:0 0:0 0 1000 0 202\n",
    )
    .unwrap();
    let table = load_proc_net_socket_table_in(&tmp.0);
    assert_eq!(table.len(), 2);
    assert_eq!(table.get(&201).map(|e| e.state), Some(SocketState::Listen));
    assert_eq!(table.get(&202).map(|e| e.state), Some(SocketState::Bound));
}

#[test]
fn categorizes_fd_targets_edge_cases_and_bidi_order() {
    for (target, expected) in [
        ("socket:[42]", (FdCategory::Socket, Some(42))),
        ("  socket:[42]  ", (FdCategory::Socket, Some(42))),
        ("socket:[0]", (FdCategory::Socket, Some(0))),
        ("socket:[+42]", (FdCategory::Socket, None)),
        ("socket:[-42]", (FdCategory::Socket, None)),
        ("socket:[]", (FdCategory::Socket, None)),
        ("socket:[abc]", (FdCategory::Socket, None)),
        ("socket:[99999999999999999999999999999]", (FdCategory::Socket, None)),
        ("socket:[42", (FdCategory::Socket, None)),
        ("socket:[555001]\u{202E}", (FdCategory::Socket, None)),
        ("pipe:[123]", (FdCategory::Pipe, None)),
        ("anon_inode:[eventpoll]", (FdCategory::AnonInode, None)),
        ("anon_inode:[eventpoll]\u{202E}", (FdCategory::AnonInode, None)),
        ("anon_inode:inotify", (FdCategory::AnonInode, None)),
        ("/dev/null", (FdCategory::Device, None)),
        ("/dev/shm/pulse-shm-1", (FdCategory::RegularFile, None)),
        ("/etc/hosts", (FdCategory::RegularFile, None)),
        ("\u{202E}/tmp/secret.txt", (FdCategory::Other, None)),
        ("relative/path", (FdCategory::Other, None)),
        ("memfd:wayland (deleted)", (FdCategory::Other, None)),
        ("", (FdCategory::Other, None)),
    ] {
        assert_eq!(categorize_fd_target(target), expected, "target={target:?}");
    }
}

#[test]
fn inspect_process_fd_cap_exact_256_257_sorting_dedup_and_sanitization() {
    let tmp = TempRoot::new("fd-bounds");
    let proc_root = &tmp.0;

    // Negative PIDs degrade cleanly to NotFound.
    for bad_pid in [-1, i32::MIN] {
        let missing = inspect_process_resources_in(bad_pid, proc_root);
        assert_eq!(missing.io, ProcessIoAccess::NotFound);
        assert_eq!(missing.fds, ProcessFdAccess::NotFound);
    }

    // Exact 256 FDs => truncated == false, numeric order preserved (fd 2 before fd 10).
    let fd_dir_256 = proc_root.join("256").join("fd");
    fs::create_dir_all(&fd_dir_256).unwrap();
    for fd in 0..MAX_PROCESS_FD_INSPECT {
        symlink(format!("/tmp/f-{fd}.log"), fd_dir_256.join(fd.to_string())).unwrap();
    }
    // Non-numeric / negative directory entries are ignored before the 256 cap.
    symlink("/tmp/ignored", fd_dir_256.join("not_an_fd")).unwrap();
    symlink("/tmp/ignored-neg", fd_dir_256.join("-1")).unwrap();

    let res_256 = inspect_process_resources_in(256, proc_root);
    assert!(matches!(&res_256.fds, ProcessFdAccess::Available(_)));
    if let ProcessFdAccess::Available(b) = res_256.fds {
        assert_eq!(b.scanned_total, MAX_PROCESS_FD_INSPECT);
        assert!(!b.truncated);
        assert_eq!(b.entries[2].fd, 2);
        assert_eq!(b.entries[10].fd, 10);
        assert_eq!(b.notable_files.len(), types::MAX_NOTABLE_FILES_LISTED);
    }

    // Exact 257 FDs => scanned_total == 256 and truncated == true.
    symlink("/tmp/f-256.log", fd_dir_256.join("256")).unwrap();
    let res_257 = inspect_process_resources_in(256, proc_root);
    assert!(matches!(&res_257.fds, ProcessFdAccess::Available(_)));
    if let ProcessFdAccess::Available(b) = res_257.fds {
        assert_eq!(b.scanned_total, MAX_PROCESS_FD_INSPECT);
        assert!(b.truncated);
    }

    // Dedup sockets/files/devices, device_paths cap (16), deleted strip, case-insensitive anon_inodes, target char cap (512).
    let net_dir = proc_root.join("net");
    let fd_dir_meta = proc_root.join("300").join("fd");
    fs::create_dir_all(&net_dir).unwrap();
    fs::create_dir_all(&fd_dir_meta).unwrap();
    fs::write(
        net_dir.join("tcp"),
        "0: 00000000:0050 00000000:0000 0A 0:0 0:0 0 1000 0 7001\n",
    )
    .unwrap();
    symlink("socket:[7001]", fd_dir_meta.join("0")).unwrap();
    symlink("socket:[7001]", fd_dir_meta.join("1")).unwrap();
    symlink("anon_inode:[EventPoll]", fd_dir_meta.join("2")).unwrap();
    symlink("anon_inode:[EventFD]", fd_dir_meta.join("3")).unwrap();
    symlink("anon_inode:[timerfd]", fd_dir_meta.join("4")).unwrap();
    symlink("/tmp/dup.txt (deleted)", fd_dir_meta.join("5")).unwrap();
    symlink("/tmp/dup.txt", fd_dir_meta.join("6")).unwrap();
    let overlong = format!("/tmp/{}", "x".repeat(600));
    symlink(&overlong, fd_dir_meta.join("7")).unwrap();
    for i in 0..20 {
        symlink(format!("/dev/dev{i}"), fd_dir_meta.join((10 + i).to_string())).unwrap();
    }
    symlink("/dev/dev0", fd_dir_meta.join("40")).unwrap();
    // Non-symlink regular file simulates concurrent close between `read_dir` and `read_link`.
    fs::write(fd_dir_meta.join("999"), "not a symlink").unwrap();

    let res_meta = inspect_process_resources_in(300, proc_root);
    assert!(matches!(&res_meta.fds, ProcessFdAccess::Available(_)));
    if let ProcessFdAccess::Available(b) = res_meta.fds {
        assert_eq!(b.scanned_total, 29);
        assert!(b.entries.iter().all(|e| e.fd != 999));
        assert_eq!(b.sockets, 2);
        assert_eq!(b.resolved_sockets.len(), 1);
        assert_eq!(b.anon_inodes, 3);
        assert_eq!(b.epoll_count, 1);
        assert_eq!(b.eventfd_count, 1);
        assert_eq!(b.notable_files.len(), 2);
        assert_eq!(b.notable_files[0], "/tmp/dup.txt");
        assert_eq!(b.entries[7].target.chars().count(), 512);
        assert_eq!(b.devices, 21);
        assert_eq!(b.device_paths.len(), types::MAX_DEVICE_PATHS_LISTED);
    }
}

#[test]
fn sampler_handles_backward_clock_missing_files_and_post_reset_recovery() {
    let tmp = TempRoot::new("sampler-edge");
    let proc_net_dev = tmp.0.join("proc_net_dev");
    let proc_diskstats = tmp.0.join("proc_diskstats");
    let sys_net = tmp.0.join("sys_net");
    let sys_block = tmp.0.join("sys_block");
    let sys_nvme = tmp.0.join("sys_nvme");
    fs::create_dir_all(&sys_net).unwrap();
    fs::create_dir_all(&sys_block).unwrap();
    fs::create_dir_all(&sys_nvme).unwrap();

    let eth_dir = sys_net.join("enp0s3");
    fs::create_dir_all(eth_dir.join("device")).unwrap();
    fs::write(eth_dir.join("operstate"), "up\n").unwrap();
    fs::write(eth_dir.join("type"), "1\n").unwrap();

    // Missing /proc files produce an empty snapshot without panicking.
    let mut missing = ResourceIoSampler::with_paths(
        tmp.0.join("missing_net"),
        tmp.0.join("missing_disk"),
        sys_net.clone(),
        sys_block.clone(),
        sys_nvme.clone(),
    );
    let t0 = Instant::now();
    let empty_snap = missing.sample_at(t0 + Duration::from_secs(1));
    assert!(empty_snap.net_interfaces.is_empty());
    assert!(empty_snap.physical_disks.is_empty());

    let line = |rx: u64| {
        format!("enp0s3: {rx} 10 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n")
    };
    fs::write(&proc_net_dev, line(10_000)).unwrap();
    fs::write(&proc_diskstats, "").unwrap();

    let mut sampler = ResourceIoSampler::with_paths(
        proc_net_dev.clone(),
        proc_diskstats,
        sys_net,
        sys_block,
        sys_nvme,
    );
    let base = t0 + Duration::from_secs(5);
    sampler.prime_at(base);

    // Backward timestamp saturates duration to 0s -> 0.0 rate.
    fs::write(&proc_net_dev, line(20_000)).unwrap();
    let backward = sampler.sample_at(t0);
    assert_eq!(backward.total_rx_bytes_per_sec, 0.0);

    // Counter reset below previous baseline saturates to 0.0 and updates baseline.
    fs::write(&proc_net_dev, line(1_000)).unwrap();
    let reset = sampler.sample_at(t0 + Duration::from_secs(1));
    assert_eq!(reset.total_rx_bytes_per_sec, 0.0);

    // Subsequent sample computes delta from the new lower baseline (1_000 -> 3_000 over 2s).
    fs::write(&proc_net_dev, line(3_000)).unwrap();
    let recovered = sampler.sample_at(t0 + Duration::from_secs(3));
    assert!((recovered.total_rx_bytes_per_sec - 1_000.0).abs() < 0.5);
}
