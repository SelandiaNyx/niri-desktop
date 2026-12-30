//! Unit tests for `resource_io` parsing, Bidi sanitization, socket decoding, FD bounds,
//! backward clocks, and counter-reset rate recovery.
//!
//! - **What this file owns**: Edge-case, hardening, and parser tests for `resource_io`.
//! - **Explicitly does NOT own**: End-to-end NIC/disk fixture sampling or live probes (`net_and_disk.rs`).

use std::fs;
use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};

use super::TempRoot;
use super::super::*;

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
    let sys_net = tmp.path().join("sys_net");
    let lo_dir = sys_net.join("lo");
    fs::create_dir_all(&lo_dir).unwrap();
    fs::write(lo_dir.join("type"), "772\n").unwrap();
    assert_eq!(
        classify_net_interface_in(&sys_net, "lo\u{202E}"),
        (NetInterfaceKind::Other, "unknown".to_string(), false)
    );

    // FD targets, `notable_files`, and `device_paths` strip canonical 17-char Bidi + controls.
    let pid_dir = tmp.path().join("777");
    let fd_dir = pid_dir.join("fd");
    fs::create_dir_all(&fd_dir).unwrap();
    symlink(
        "/tmp/doc\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\x1b.txt",
        fd_dir.join("0"),
    )
    .unwrap();
    symlink("/dev/hidraw0\u{202E}\x07", fd_dir.join("1")).unwrap();

    let res = inspect_process_resources_in(777, tmp.path());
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
    let net_dir = tmp.path().join("net");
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
    let table = load_proc_net_socket_table_in(tmp.path());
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
    let proc_root = tmp.path();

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
    let net_dir = proc_root.join("300/net");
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
        assert!(b.truncated);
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
    let proc_net_dev = tmp.path().join("proc_net_dev");
    let proc_diskstats = tmp.path().join("proc_diskstats");
    let sys_net = tmp.path().join("sys_net");
    let sys_block = tmp.path().join("sys_block");
    let sys_nvme = tmp.path().join("sys_nvme");
    fs::create_dir_all(&sys_net).unwrap();
    fs::create_dir_all(&sys_block).unwrap();
    fs::create_dir_all(&sys_nvme).unwrap();

    let eth_dir = sys_net.join("enp0s3");
    fs::create_dir_all(eth_dir.join("device")).unwrap();
    fs::write(eth_dir.join("operstate"), "up\n").unwrap();
    fs::write(eth_dir.join("type"), "1\n").unwrap();

    // Missing /proc files produce an empty snapshot without panicking.
    let mut missing = ResourceIoSampler::with_paths(
        tmp.path().join("missing_net"),
        tmp.path().join("missing_disk"),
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
