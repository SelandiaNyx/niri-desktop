//! Unit tests for `timers_smart` using synthetic JSON/text fixtures and isolated temp directories.
//!
//! - **Owns**: Offline validation tests for systemd timer validators/parsers/safety guards,
//!   sysfs/lsblk/smartctl parsers, and `/etc/fstab` mount cross-referencing.
//! - **Does NOT own**: Production runtime probes or host-mutating actions.
//! - **Safety boundary**: Zero host mutations; all temporary directories are cleaned up at exit.

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::system_ops::SystemOpsError;

use super::*;

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!(
        "niridesk-timers-smart-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn validates_timer_and_service_unit_names_strictly() {
    for good in [
        "paccache.timer",
        "snapper-cleanup.timer",
        "archlinux-keyring-wkd-sync.timer",
        "my_task@1.service",
        "backup:daily.timer",
        "user@1000.service",
    ] {
        assert!(
            is_valid_timer_or_service_unit(good),
            "expected valid unit: {good}"
        );
    }

    for bad in [
        "",
        "-bad.timer",
        "foo/bar.timer",
        "foo..bar.timer",
        "foo bar.timer",
        "foo.socket",
        "foo.target",
        "paccache",
        &format!("{}.timer", "a".repeat(125)),
    ] {
        assert!(
            !is_valid_timer_or_service_unit(bad),
            "expected invalid unit: {bad}"
        );
    }

    assert!(is_valid_timer_unit("fstrim.timer"));
    assert!(!is_valid_timer_unit("fstrim.service"));
}

#[test]
fn protects_critical_timers_and_builds_safe_invocations() {
    for crit in PROTECTED_CRITICAL_SYSTEM_TIMERS {
        assert!(is_protected_critical_system_timer(crit));
        assert!(matches!(
            build_toggle_timer_invocation(TimerScope::System, crit, false),
            Err(SystemOpsError::PermissionDenied(_))
        ));
        assert!(build_toggle_timer_invocation(TimerScope::System, crit, true).is_ok());
        assert!(build_toggle_timer_invocation(TimerScope::User, crit, false).is_ok());
    }

    let (prog, args) =
        build_toggle_timer_invocation(TimerScope::System, "paccache.timer", false).unwrap();
    assert_eq!(prog, "pkexec");
    assert_eq!(args, vec!["systemctl", "disable", "--now", "paccache.timer"]);

    let (prog, args) =
        build_toggle_timer_invocation(TimerScope::User, "protonplus.timer", true).unwrap();
    assert_eq!(prog, "systemctl");
    assert_eq!(
        args,
        vec!["--user", "enable", "--now", "protonplus.timer"]
    );

    let (prog, args) =
        build_trigger_timer_now_invocation(TimerScope::System, "paccache.service").unwrap();
    assert_eq!(prog, "pkexec");
    assert_eq!(args, vec!["systemctl", "start", "paccache.service"]);

    let (prog, args) =
        build_trigger_timer_now_invocation(TimerScope::User, "protonplus.service").unwrap();
    assert_eq!(prog, "systemctl");
    assert_eq!(args, vec!["--user", "start", "protonplus.service"]);

    assert!(build_toggle_timer_invocation(TimerScope::User, "paccache.service", true).is_err());
    assert!(
        build_trigger_timer_now_invocation(TimerScope::System, "bad;rm -rf.service").is_err()
    );
}

#[test]
fn parses_systemd_list_timers_json_and_text_fallback() {
    let now_usec = 1_797_590_056_747_877_u64;
    let json = r#"[
        {
            "next": 1797591063948641,
            "left": 1797591063948641,
            "last": 1797587463431819,
            "passed": 65976567274,
            "unit": "snapper-cleanup.timer",
            "activates": "snapper-cleanup.service"
        },
        {
            "next": null,
            "left": null,
            "last": 1796432755215530,
            "passed": 0,
            "unit": "shadow.timer",
            "activates": "shadow.service"
        }
    ]"#;

    let parsed = parse_timers_json(json, TimerScope::System, now_usec).unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].unit, "snapper-cleanup.timer");
    assert_eq!(parsed[0].activates, "snapper-cleanup.service");
    assert!(!parsed[0].is_protected);
    assert_eq!(parsed[0].left_usec, Some(1797591063948641 - now_usec));
    assert_eq!(parsed[0].passed_usec, Some(now_usec - 1797587463431819));
    assert_eq!(parsed[0].left_text.as_deref(), Some("16m 47s"));
    assert_eq!(parsed[0].passed_text.as_deref(), Some("43m 13s"));
    assert!(parsed[0].next_text.as_deref().unwrap().starts_with("2026-12-18 "));

    assert_eq!(parsed[1].unit, "shadow.timer");
    assert!(parsed[1].is_protected);
    assert_eq!(parsed[1].next_unix_usec, None);
    assert_eq!(parsed[1].left_usec, None);
    assert!(parsed[1].passed_usec.is_some());

    let text = "\
NEXT                                  LEFT LAST                              PASSED UNIT                             ACTIVATES
Fri 2026-12-18 05:51:03 EST          16min Fri 2026-12-18 04:51:03 EST    43min ago snapper-cleanup.timer            snapper-cleanup.service
Mon 2026-12-21 00:00:00 EST         2 days Mon 2026-12-14 00:00:12 EST            - paccache.timer                   paccache.service
-                                        - Fri 2026-12-04 19:45:55 EST            - protonplus.timer                 protonplus.service

3 timers listed.
";
    let text_parsed = parse_timers_text(text, TimerScope::User);
    assert_eq!(text_parsed.len(), 3);
    assert_eq!(text_parsed[0].unit, "snapper-cleanup.timer");
    assert_eq!(text_parsed[0].activates, "snapper-cleanup.service");
    assert_eq!(
        text_parsed[0].next_text.as_deref(),
        Some("Fri 2026-12-18 05:51:03 EST")
    );
    assert_eq!(text_parsed[0].left_text.as_deref(), Some("16min"));
    assert_eq!(
        text_parsed[0].last_text.as_deref(),
        Some("Fri 2026-12-18 04:51:03 EST")
    );
    assert_eq!(text_parsed[0].passed_text.as_deref(), Some("43min ago"));

    assert_eq!(text_parsed[1].unit, "paccache.timer");
    assert_eq!(text_parsed[1].left_text.as_deref(), Some("2 days"));
    assert_eq!(text_parsed[1].passed_text, None);

    assert_eq!(text_parsed[2].unit, "protonplus.timer");
    assert_eq!(text_parsed[2].next_text, None);
    assert_eq!(text_parsed[2].left_text, None);
    assert_eq!(
        text_parsed[2].last_text.as_deref(),
        Some("Fri 2026-12-04 19:45:55 EST")
    );
}

#[test]
fn probes_physical_block_devices_sysfs_lsblk_and_smartctl_gracefully() {
    assert!(is_physical_block_device_name("nvme0n1"));
    assert!(is_physical_block_device_name("sda"));
    assert!(is_physical_block_device_name("vdb"));
    assert!(!is_physical_block_device_name("loop0"));
    assert!(!is_physical_block_device_name("zram0"));
    assert!(!is_physical_block_device_name("nvme0c0n1"));
    assert!(!is_physical_block_device_name("nvme0n1p1"));
    assert!(!is_physical_block_device_name("sda1"));

    let tmp = unique_tmp_dir("sysfs-block");
    let sys_block = tmp.join("sys_block");
    let sys_nvme = tmp.join("sys_nvme");

    // nvme0n1 (NVMe SSD with hwmon thermal + PCIe link)
    let nvme_block = sys_block.join("nvme0n1");
    fs::create_dir_all(nvme_block.join("queue")).unwrap();
    fs::create_dir_all(nvme_block.join("device")).unwrap();
    fs::write(nvme_block.join("size"), "1953525168\n").unwrap();
    fs::write(nvme_block.join("queue/rotational"), "0\n").unwrap();

    let nvme0_ctrl = sys_nvme.join("nvme0");
    fs::create_dir_all(nvme0_ctrl.join("hwmon1")).unwrap();
    fs::create_dir_all(nvme0_ctrl.join("device")).unwrap();
    fs::write(nvme0_ctrl.join("model"), "Samsung SSD 990 EVO Plus 1TB\n").unwrap();
    fs::write(nvme0_ctrl.join("serial"), "S7U4NU0Y876203X\n").unwrap();
    fs::write(nvme0_ctrl.join("firmware_rev"), "1B2QKXG7\n").unwrap();
    fs::write(nvme0_ctrl.join("state"), "live\n").unwrap();
    fs::write(nvme0_ctrl.join("hwmon1/temp1_input"), "38500\n").unwrap();
    fs::write(nvme0_ctrl.join("hwmon1/temp1_crit"), "85000\n").unwrap();
    fs::write(
        nvme0_ctrl.join("device/current_link_speed"),
        "16.0 GT/s PCIe\n",
    )
    .unwrap();
    fs::write(nvme0_ctrl.join("device/current_link_width"), "4\n").unwrap();

    // sda (SATA HDD with ATA vendor stripped and drivetemp hwmon)
    let sda_block = sys_block.join("sda");
    fs::create_dir_all(sda_block.join("queue")).unwrap();
    fs::create_dir_all(sda_block.join("device/hwmon0")).unwrap();
    fs::write(sda_block.join("size"), "7814037168\n").unwrap();
    fs::write(sda_block.join("queue/rotational"), "1\n").unwrap();
    fs::write(sda_block.join("device/vendor"), "ATA     \n").unwrap();
    fs::write(sda_block.join("device/model"), "ST4000VX007-2DT1\n").unwrap();
    fs::write(sda_block.join("device/serial"), "T5G291LT\n").unwrap();
    fs::write(sda_block.join("device/hwmon0/temp1_input"), "31000\n").unwrap();

    // Virtual / ignored entries (loop0, zram0, hidden nvme0c0n1)
    fs::create_dir_all(sys_block.join("loop0")).unwrap();
    fs::create_dir_all(sys_block.join("zram0")).unwrap();
    fs::create_dir_all(sys_block.join("nvme0c0n1")).unwrap();

    let probed = probe_block_devices_sysfs_in(&sys_block, &sys_nvme);
    assert_eq!(probed.len(), 2);

    let nvme = &probed[0];
    assert_eq!(nvme.name, "nvme0n1");
    assert_eq!(nvme.model, "Samsung SSD 990 EVO Plus 1TB");
    assert_eq!(nvme.serial.as_deref(), Some("S7U4NU0Y876203X"));
    assert_eq!(nvme.firmware_rev.as_deref(), Some("1B2QKXG7"));
    assert_eq!(nvme.media_kind, DriveMediaKind::NvmeSsd);
    assert!(!nvme.rotational);
    assert_eq!(nvme.size_bytes, 1953525168 * 512);
    assert!((nvme.temp_c.unwrap() - 38.5).abs() < 0.01);
    assert!((nvme.temp_crit_c.unwrap() - 85.0).abs() < 0.01);
    assert_eq!(nvme.pcie_link_speed.as_deref(), Some("16.0 GT/s PCIe x4"));
    assert_eq!(nvme.nvme_state.as_deref(), Some("live"));

    let hdd = &probed[1];
    assert_eq!(hdd.name, "sda");
    assert_eq!(hdd.model, "ST4000VX007-2DT1");
    assert_eq!(hdd.media_kind, DriveMediaKind::Hdd);
    assert!(hdd.rotational);
    assert!((hdd.temp_c.unwrap() - 31.0).abs() < 0.01);

    // lsblk JSON fallback parser
    let lsblk_json = r#"{
        "blockdevices": [
            {"name": "loop0", "type": "loop", "size": 1024, "rota": false},
            {"name": "vda", "path": "/dev/vda", "model": "VirtIO Block", "serial": "VM-01", "size": 68719476736, "rota": false, "tran": "virtio", "type": "disk"}
        ]
    }"#;
    let lsblk_map = parse_lsblk_disks_json(lsblk_json);
    assert_eq!(lsblk_map.len(), 1);
    assert_eq!(lsblk_map["vda"].model.as_deref(), Some("VirtIO Block"));

    // smartctl JSON parser: healthy NVMe, warning ATA, failed, and unprivileged permission denied
    let smart_nvme_ok = r#"{
        "smart_status": {"passed": true},
        "temperature": {"current": 41},
        "nvme_smart_health_information_log": {
            "critical_warning": 0,
            "available_spare": 100,
            "percentage_used": 3,
            "media_errors": 0,
            "power_on_hours": 1420
        }
    }"#;
    let parsed_ok = parse_smartctl_json(smart_nvme_ok);
    assert_eq!(parsed_ok.status, SmartHealthStatus::Healthy);
    assert_eq!(parsed_ok.nvme_wear_percent_used, Some(3));
    assert_eq!(parsed_ok.power_on_hours, Some(1420));

    let smart_ata_warn = r#"{
        "smart_status": {"passed": true},
        "ata_smart_attributes": {
            "table": [
                {"id": 5, "raw": {"value": 2}},
                {"id": 9, "raw": {"value": 8500}}
            ]
        }
    }"#;
    let parsed_warn = parse_smartctl_json(smart_ata_warn);
    assert_eq!(parsed_warn.status, SmartHealthStatus::Warning);
    assert_eq!(parsed_warn.power_on_hours, Some(8500));

    let smart_perm_denied = r#"{
        "smartctl": {
            "messages": [{"string": "Smartctl open device: /dev/nvme0n1 failed: Permission denied", "severity": "error"}],
            "exit_status": 2
        }
    }"#;
    let parsed_perm = parse_smartctl_json(smart_perm_denied);
    assert_eq!(parsed_perm.status, SmartHealthStatus::PermissionRequired);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn parses_etc_fstab_with_comments_subvols_escapes_and_live_mounts() {
    let tmp = unique_tmp_dir("fstab");
    let dev_dir = tmp.join("dev");
    let disk_by_uuid = dev_dir.join("disk/by-uuid");
    fs::create_dir_all(&disk_by_uuid).unwrap();
    let swap_dev = dev_dir.join("nvme0n1p2");
    fs::write(&swap_dev, "").unwrap();
    symlink(&swap_dev, disk_by_uuid.join("swap-uuid-1234")).unwrap();
    let swap_dev_canon = fs::canonicalize(&swap_dev).unwrap();

    let fstab = "\
# Static information about filesystems

UUID=root-uuid / btrfs rw,noatime,compress=zstd:3,subvol=/@ 0 0
UUID=root-uuid /home btrfs rw,noatime,compress=zstd:3,subvol=/@home 0 0
UUID=efi-uuid /boot vfat rw,relatime,fmask=0077 0 2
UUID=swap-uuid-1234 none swap defaults,pri=10 0 0
UUID=cold-uuid /mnt/My\\040Media ext4 defaults,noauto,nofail 0 2
";
    let proc_mounts = "\
/dev/nvme0n1p3 / btrfs rw,noatime,compress=zstd:3,subvol=/@ 0 0
/dev/nvme0n1p3 /home btrfs rw,noatime,compress=zstd:3,subvol=/@home 0 0
/dev/nvme0n1p1 /boot vfat rw,relatime 0 0
";
    let proc_swaps = format!(
        "Filename\tType\tSize\tUsed\tPriority\n{} partition 33554428 0 10\n",
        swap_dev_canon.display()
    );

    let entries = parse_fstab_with_live_mounts_and_disk_dir(
        fstab,
        proc_mounts,
        Some(&proc_swaps),
        Some(&dev_dir.join("disk")),
    );
    assert_eq!(entries.len(), 5);

    assert_eq!(entries[0].mountpoint, "/");
    assert_eq!(entries[0].fs_type, "btrfs");
    assert!(entries[0].live_mounted);
    assert_eq!(entries[0].live_source.as_deref(), Some("/dev/nvme0n1p3"));

    assert_eq!(entries[1].mountpoint, "/home");
    assert!(entries[1].live_mounted);

    assert_eq!(entries[2].mountpoint, "/boot");
    assert_eq!(entries[2].dump, 0);
    assert_eq!(entries[2].pass, 2);
    assert!(entries[2].live_mounted);

    assert_eq!(entries[3].fs_type, "swap");
    assert!(entries[3].live_mounted);

    assert_eq!(entries[4].mountpoint, "/mnt/My Media");
    assert!(!entries[4].live_mounted);
    assert_eq!(entries[4].live_source, None);

    // Also test reading directly from files via `probe_fstab_mounts_from`
    let fstab_p = tmp.join("fstab");
    let mounts_p = tmp.join("mounts");
    fs::write(&fstab_p, fstab).unwrap();
    fs::write(&mounts_p, proc_mounts).unwrap();
    let file_entries = probe_fstab_mounts_from(&fstab_p, &mounts_p, None);
    assert_eq!(file_entries.len(), 5);
    assert!(file_entries[0].live_mounted);
    assert!(!file_entries[4].live_mounted);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn probe_fstab_mounts_from_returns_empty_on_oversized_fstab() {
    let tmp = std::env::temp_dir().join(format!(
        "niridesk-fstab-oversize-test-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let fstab_p = tmp.join("fstab");
    let mounts_p = tmp.join("mounts");
    fs::write(&fstab_p, vec![b'#'; 520 * 1024]).unwrap();
    fs::write(&mounts_p, "").unwrap();

    assert!(probe_fstab_mounts_from(&fstab_p, &mounts_p, None).is_empty());
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn timers_and_fstab_guard_infinity_timestamps_bidi_and_traversal() {
    assert_eq!(format_unix_usec_utc(u64::MAX), "-");
    let inf_json = r#"[{"next": 18446744073709551615, "left": 0, "last": 18446744073709551615, "passed": 0, "unit": "paccache.timer", "activates": "paccache.service"}]"#;
    let parsed = parse_timers_json(inf_json, TimerScope::System, 1_797_590_056_747_877).unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].next_unix_usec, None);
    assert_eq!(parsed[0].last_unix_usec, None);

    let unit_json = r#"[{"unit":"paccache.timer","active":"active\u202E","sub":"waiting\u0007","description":"Clean\tpkg\u061Ccache"}]"#;
    let states = timers_parse::parse_timer_units_state_json(unit_json);
    assert_eq!(
        states["paccache.timer"],
        ("active".into(), "waiting".into(), "Clean pkgcache".into())
    );

    let fstab = "UUID=../../etc/passwd none swap defaults 0 0\n/dev/../etc/shadow none swap defaults 0 0\n";
    let entries = parse_fstab_with_live_mounts(
        fstab,
        "",
        Some("Filename\tType\tSize\tUsed\tPriority\n/etc/passwd partition 1 0 1\n/etc/shadow partition 1 0 1\n"),
    );
    assert_eq!(entries.len(), 2);
    assert!(!entries[0].live_mounted);
    assert!(!entries[1].live_mounted);
}

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

#[test]
fn validates_unit_boundaries_protected_trim_and_command_in_path() {
    assert!(TimerScope::User.is_user());
    assert!(!TimerScope::System.is_user());

    let max_valid = format!("{}.timer", "a".repeat(122));
    assert_eq!(max_valid.len(), 128);
    assert!(is_valid_timer_unit(&max_valid));
    let over_max = format!("{}.timer", "a".repeat(123));
    assert_eq!(over_max.len(), 129);
    assert!(!is_valid_timer_or_service_unit(&over_max));

    // Exact prod rule: leading `.` is accepted when not `..`, while case/whitespace/non-ASCII fail.
    assert!(is_valid_timer_unit(".timer"));
    assert!(is_valid_timer_unit("backup@daily.timer"));
    for bad in [
        "foo.TIMER",
        "foo.timer ",
        " foo.timer",
        "a.timer.service",
        "a\u{202E}.timer",
        "a\nb.timer",
        "a\0b.timer",
        "café.timer",
        "a\\b.timer",
        "a;b.timer",
    ] {
        assert!(!is_valid_timer_unit(bad), "expected rejected timer: {bad:?}");
    }

    assert!(is_protected_critical_system_timer("  shadow.timer  "));
    assert!(!is_protected_critical_system_timer("fstrim.timer"));
    assert!(!is_protected_critical_system_timer("SHADOW.timer"));
    assert!(!is_protected_critical_system_timer("shadow.service"));

    // Whitespace-padded protected name fails validation before the permission guard runs.
    assert!(matches!(
        build_toggle_timer_invocation(TimerScope::System, " shadow.timer ", false),
        Err(SystemOpsError::Validation(_))
    ));
    let (prog, args) =
        build_toggle_timer_invocation(TimerScope::System, "fstrim.timer", false).unwrap();
    assert_eq!(prog, "pkexec");
    assert_eq!(args, vec!["systemctl", "disable", "--now", "fstrim.timer"]);
    assert!(build_toggle_timer_invocation(TimerScope::User, "backup@daily.timer", false).is_ok());

    let (prog, args) =
        build_trigger_timer_now_invocation(TimerScope::User, "backup.timer").unwrap();
    assert_eq!(prog, "systemctl");
    assert_eq!(args, vec!["--user", "start", "backup.timer"]);
    for bad in [
        "",
        "-start.service",
        "a..b.service",
        "a.socket",
        "a.service ",
    ] {
        assert!(matches!(
            build_trigger_timer_now_invocation(TimerScope::System, bad),
            Err(SystemOpsError::Validation(_))
        ));
    }

    for bad_bin in ["", ".", "..", "dir/bin", "bad\0bin"] {
        assert!(!command_in_path(bad_bin));
    }
}

#[test]
fn formats_durations_and_utc_timestamps_at_exact_boundaries() {
    for (usec, expected) in [
        (0, "<1s"),
        (999_999, "<1s"),
        (1_000_000, "1s"),
        (59_999_999, "59s"),
        (60_000_000, "1m"),
        (61_000_000, "1m 1s"),
        (3_599_000_000, "59m 59s"),
        (3_600_000_000, "1h"),
        (3_659_000_000, "1h"),
        (3_660_000_000, "1h 1m"),
        (86_340_000_000, "23h 59m"),
        (86_400_000_000, "1d"),
        (89_999_000_000, "1d"),
        (90_000_000_000, "1d 1h"),
        (172_800_000_000, "2d"),
    ] {
        assert_eq!(format_duration_usec(usec), expected, "usec={usec}");
    }

    assert_eq!(format_unix_usec_utc(0), "1970-01-01 00:00:00Z");
    assert_eq!(
        format_unix_usec_utc(EPOCH_2000_USEC),
        "2000-01-01 00:00:00Z"
    );
    assert_eq!(
        format_unix_usec_utc(1_709_210_096_000_000),
        "2024-02-29 12:34:56Z"
    );
    assert_eq!(
        format_unix_usec_utc(253_402_300_799_000_000),
        "9999-12-31 23:59:59Z"
    );
    assert_eq!(format_unix_usec_utc(253_402_300_799_000_001), "-");
}

#[test]
fn parse_timers_json_handles_skew_strings_caps_and_errors() {
    assert!(matches!(
        parse_timers_json(&" ".repeat(2 * 1024 * 1024 + 1), TimerScope::System, 0),
        Err(SystemOpsError::Validation(_))
    ));
    assert!(parse_timers_json("not json", TimerScope::System, 0).is_err());
    assert!(parse_timers_json("{}", TimerScope::System, 0).is_err());
    assert!(parse_timers_json("[]", TimerScope::System, 0).unwrap().is_empty());

    let now = EPOCH_2000_USEC + 100_000_000;
    let json = serde_json::json!([
        {"unit": "bad.service", "activates": "x.service"},
        {"unit": "-opt.timer", "activates": "x.service"},
        {
            "unit": "  rel.timer  ",
            "activates": "invalid..unit",
            "next": now + 50_000_000,
            "left": 42_000_000,
            "last": now + 10_000_000,
            "passed": 5_000_000
        },
        {
            "unit": "past.timer",
            "activates": "",
            "next": now - 5_000_000,
            "left": now - 5_000_000,
            "last": null,
            "passed": ONE_YEAR_USEC
        },
        {
            "unit": "str.timer",
            "next": "1709210096000000",
            "left": " 5000000 ",
            "last": -1,
            "passed": "7000000"
        },
        {
            "unit": "nolast.timer",
            "next": 0,
            "left": ONE_YEAR_USEC,
            "last": null,
            "passed": 0
        },
        {
            "unit": "shadow.timer",
            "next": null,
            "left": 12_000_000
        }
    ])
    .to_string();

    let parsed = parse_timers_json(&json, TimerScope::User, now).unwrap();
    assert_eq!(parsed.len(), 5);

    assert_eq!(parsed[0].unit, "rel.timer");
    assert_eq!(parsed[0].activates, "rel.service");
    assert_eq!(parsed[0].left_usec, Some(42_000_000));
    assert_eq!(parsed[0].left_text.as_deref(), Some("42s"));
    // Future `last` (clock skew) yields `None` instead of wrapping.
    assert_eq!(parsed[0].passed_usec, None);

    assert_eq!(parsed[1].unit, "past.timer");
    assert_eq!(parsed[1].activates, "past.service");
    assert_eq!(parsed[1].left_usec, Some(0));
    assert_eq!(parsed[1].left_text.as_deref(), Some("<1s"));
    assert_eq!(parsed[1].passed_usec, None);

    assert_eq!(parsed[2].unit, "str.timer");
    assert_eq!(parsed[2].next_unix_usec, Some(1_709_210_096_000_000));
    assert_eq!(parsed[2].left_usec, Some(5_000_000));
    assert_eq!(parsed[2].last_unix_usec, None);
    assert_eq!(parsed[2].passed_usec, Some(7_000_000));

    assert_eq!(parsed[3].unit, "nolast.timer");
    assert_eq!(parsed[3].next_unix_usec, None);
    assert_eq!(parsed[3].left_usec, None);
    assert_eq!(parsed[3].passed_usec, None);

    assert_eq!(parsed[4].unit, "shadow.timer");
    assert!(!parsed[4].is_protected);
    assert_eq!(parsed[4].left_usec, Some(12_000_000));

    let many: Vec<serde_json::Value> = (0..1030)
        .map(|i| serde_json::json!({"unit": format!("t{i}.timer")}))
        .collect();
    let capped = parse_timers_json(&serde_json::Value::Array(many).to_string(), TimerScope::User, 0)
        .unwrap();
    assert_eq!(capped.len(), 1024);
}

#[test]
fn parse_timers_text_handles_3tok_na_missing_header_bidi_and_cap() {
    assert!(parse_timers_text(&"x".repeat(2 * 1024 * 1024 + 1), TimerScope::System).is_empty());

    let text = "\
NEXT                            LEFT LAST                         PASSED UNIT                   ACTIVATES
2026-12-18 05:51:03 UTC          10s n/a                               - alpha.timer            alpha.service
n/a                                - 2026-12-18 04:00:00 UTC     1h ago  beta.timer             bad;unit
onlyone
not-a-timer not-a-service
- - - - solo.timer
shadow.timer shadow.service
1 timer listed.
";
    let parsed = parse_timers_text(text, TimerScope::System);
    assert_eq!(parsed.len(), 4);

    assert_eq!(parsed[0].unit, "alpha.timer");
    assert_eq!(
        parsed[0].next_text.as_deref(),
        Some("2026-12-18 05:51:03 UTC")
    );
    assert_eq!(parsed[0].left_text.as_deref(), Some("10s"));
    assert_eq!(parsed[0].last_text, None);
    assert_eq!(parsed[0].passed_text, None);

    assert_eq!(parsed[1].unit, "beta.timer");
    assert_eq!(parsed[1].activates, "beta.service");
    assert_eq!(parsed[1].next_text, None);
    assert_eq!(parsed[1].passed_text.as_deref(), Some("1h ago"));

    assert_eq!(parsed[2].unit, "solo.timer");
    assert_eq!(parsed[2].activates, "solo.service");

    assert_eq!(parsed[3].unit, "shadow.timer");
    assert!(parsed[3].is_protected);

    // Header `LAST` byte offset (10) lands inside a 2-byte UTF-8 `'é'`; parser must not panic.
    let mid_utf8 = "NEXT      LAST  UNIT           ACTIVATES\n\
                    aééééééééé      utf.timer      utf.service\n";
    let mid_parsed = parse_timers_text(mid_utf8, TimerScope::User);
    assert_eq!(mid_parsed.len(), 1);
    assert_eq!(mid_parsed[0].unit, "utf.timer");

    let no_header = "2026-12-18 01:00:00 UTC 5m 2026-12-18 00:00:00 UTC 55m plain.timer plain.service\n";
    let no_hdr_parsed = parse_timers_text(no_header, TimerScope::User);
    assert_eq!(no_hdr_parsed.len(), 1);
    assert_eq!(no_hdr_parsed[0].activates, "plain.service");

    let mut big = String::new();
    for i in 0..1030 {
        big.push_str(&format!("- - - - u{i}.timer u{i}.service\n"));
    }
    assert_eq!(parse_timers_text(&big, TimerScope::User).len(), 1024);
}

#[test]
fn parse_timer_units_state_json_handles_bidi_truncation_and_fallbacks() {
    assert!(timers_parse::parse_timer_units_state_json(&"x".repeat(2 * 1024 * 1024 + 1)).is_empty());
    assert!(timers_parse::parse_timer_units_state_json("{bad").is_empty());

    let mut bidi_desc = String::from("Clean");
    bidi_desc.extend(ALL_17_BIDI_CHARS);
    bidi_desc.push_str("\x00\x07\x1B\x7F\u{009F}\t\u{000B}\u{000C}\u{0085}ok");
    let padded_desc = format!("{} b", "a".repeat(255));
    let long_active = "x".repeat(70);

    let raw = serde_json::json!([
        {"unit": "skip.service", "active": "active"},
        {"unit": "clean.timer", "active": "\u{202E}\x07  ", "description": bidi_desc},
        {"unit": "trunc.timer", "active": long_active, "sub": "waiting", "description": padded_desc}
    ])
    .to_string();

    let map = timers_parse::parse_timer_units_state_json(&raw);
    assert_eq!(map.len(), 2);
    assert_eq!(
        map["clean.timer"],
        ("unknown".into(), String::new(), "Clean ok".into())
    );
    assert_eq!(map["trunc.timer"].0.len(), 64);
    assert_eq!(map["trunc.timer"].1, "waiting");
    assert_eq!(map["trunc.timer"].2, "a".repeat(255));
}

#[test]
fn fstab_handles_partuuid_label_subvol_fallback_case_swaps_and_limits() {
    let tmp = unique_tmp_dir("fstab-edge");
    let disk_dir = tmp.join("disk");
    fs::create_dir_all(disk_dir.join("by-partuuid")).unwrap();
    fs::create_dir_all(disk_dir.join("by-label")).unwrap();
    let swap1 = tmp.join("swap1");
    let swap2 = tmp.join("swap2");
    fs::write(&swap1, "").unwrap();
    fs::write(&swap2, "").unwrap();
    symlink(&swap1, disk_dir.join("by-partuuid/part-1")).unwrap();
    symlink(&swap2, disk_dir.join("by-label/myswap")).unwrap();
    let swap1_c = fs::canonicalize(&swap1).unwrap();
    let swap2_c = fs::canonicalize(&swap2).unwrap();

    let mut bidi_opt = String::from("rw");
    bidi_opt.extend(ALL_17_BIDI_CHARS);
    bidi_opt.push('\x07');

    let fstab = format!(
        "# comment\n\
         only three cols\n\
         UUID=root /data btrfs rw,subvol=/@missing 999 abc\n\
         UUID=root /data2 btrfs rw,subvol=/@second 0 0\n\
         /dev/sda3 /home/ ext4 defaults\n\
         PARTUUID=part-1 none SWAP defaults 0 0\n\
         LABEL=myswap none Swap defaults 0 0\n\
         UUID=b\u{202E}1\x07 /mnt/a\\011b\\040c\u{200B} ext4 {bidi_opt} 0 0\n"
    );
    let mounts = "\
# proc comment
bad line
/dev/sda1 /data btrfs rw,subvol=/@first 0 0
/dev/sda2 /data btrfs rw,subvol=/@second 0 0
/dev/sda1 /data2 btrfs rw,subvol=/@first 0 0
/dev/sda2 /data2 btrfs rw,subvol=/@second 0 0
/dev/sda3 /home ext4 rw 0 0
";
    let swaps = format!(
        "Filename\tType\tSize\tUsed\tPriority\n{} partition 1 0 1\n{} partition 1 0 1\n",
        swap1_c.display(),
        swap2_c.display()
    );

    let entries = parse_fstab_with_live_mounts_and_disk_dir(
        &fstab,
        mounts,
        Some(&swaps),
        Some(&disk_dir),
    );
    assert_eq!(entries.len(), 6);
    assert_eq!(entries[0].dump, 0);
    assert_eq!(entries[0].pass, 0);
    assert_eq!(entries[0].live_source.as_deref(), Some("/dev/sda1"));
    assert_eq!(entries[1].live_source.as_deref(), Some("/dev/sda2"));
    assert!(entries[2].live_mounted);
    assert_eq!(entries[2].live_source.as_deref(), Some("/dev/sda3"));
    assert!(entries[3].live_mounted);
    assert_eq!(entries[3].live_fs_type.as_deref(), Some("swap"));
    assert!(entries[4].live_mounted);
    assert_eq!(entries[4].live_fs_type.as_deref(), Some("swap"));
    assert_eq!(entries[5].source, "UUID=b1");
    assert_eq!(entries[5].mountpoint, "/mnt/ab c");
    assert_eq!(entries[5].options, "rw");

    let mut many = String::new();
    for i in 0..520 {
        many.push_str(&format!("/dev/sda1 /mnt/{i} ext4 defaults 0 0\n"));
    }
    assert_eq!(parse_fstab_with_live_mounts(&many, "", None).len(), 512);

    // Missing fstab yields empty; missing proc files still return unmounted entries.
    assert!(probe_fstab_mounts_from(&tmp.join("missing"), &tmp.join("no_m"), None).is_empty());
    let fstab_p = tmp.join("fstab");
    fs::write(&fstab_p, "/dev/sda1 /mnt/x ext4 defaults 0 0\n").unwrap();
    let offline = probe_fstab_mounts_from(&fstab_p, &tmp.join("no_m"), Some(&tmp.join("no_s")));
    assert_eq!(offline.len(), 1);
    assert!(!offline[0].live_mounted);

    let _ = fs::remove_dir_all(&tmp);
}
