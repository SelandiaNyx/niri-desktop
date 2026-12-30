//! Unit tests for sysfs/lsblk/smartctl block health probes and `/etc/fstab` mount parsing.
//!
//! - **Owns**: Offline fixture tests for `smart_nvme`, `fstab`, and infinity/bidi/traversal guards.
//! - **Does NOT own**: Live block device access or host-mutating actions.

use std::fs;
use std::os::unix::fs::symlink;

use super::{ALL_17_BIDI_CHARS, unique_tmp_dir};
use crate::timers_smart::*;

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
    fs::create_dir_all(nvme0_ctrl.join("device").join("power")).unwrap();
    fs::write(nvme0_ctrl.join("device").join("power/runtime_status"), "active\n").unwrap();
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

    let mut probed = probe_block_devices_sysfs_in(&sys_block, &sys_nvme);
    for row in &mut probed {
        assert_eq!(row.smart_status, SmartHealthStatus::NotChecked);
        assert!(row.temp_c.is_none() && row.pcie_link_speed.is_none() && row.serial.is_none());
        smart_nvme::fixture_details(row, &sys_block, &sys_nvme);
    }
    assert_eq!(probed.len(), 2);

    let nvme = &probed[0];
    assert_eq!(nvme.name, "nvme0n1");
    assert_eq!(nvme.model, "Samsung SSD 990 EVO Plus 1TB");
    assert!(nvme.serial.is_none());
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
    // Unresolved UUID aliases must not borrow identity from a matching
    // target path. Device-name and alias matches have dedicated fixtures.
    assert!(!entries[0].live_mounted);
    assert_eq!(entries[0].status, FstabStatus::Unverified);
    assert_eq!(entries[0].live_source.as_deref(), Some("/dev/nvme0n1p3"));

    assert_eq!(entries[1].mountpoint, "/home");
    assert_eq!(entries[1].status, FstabStatus::Unverified);

    assert_eq!(entries[2].mountpoint, "/boot");
    assert_eq!(entries[2].dump, 0);
    assert_eq!(entries[2].pass, 2);
    assert_eq!(entries[2].status, FstabStatus::Different);
    assert_eq!(entries[2].differences, [FstabDifference::Option("fmask".into())]);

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
    assert_eq!(file_entries[0].status, FstabStatus::Unverified);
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

#[test]
fn fstab_handles_partuuid_label_stacked_mounts_case_swaps_and_limits() {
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
    for entry in &entries[..2] {
        assert_eq!(entry.live_source, None);
        assert_eq!(entry.status, FstabStatus::Ambiguous);
        assert!(!entry.live_mounted);
    }
    assert!(entries[2].live_mounted);
    assert_eq!(entries[2].live_source.as_deref(), Some("/dev/sda3"));
    assert!(entries[3].live_mounted);
    assert_eq!(entries[3].live_fs_type.as_deref(), Some("swap"));
    assert!(entries[4].live_mounted);
    assert_eq!(entries[4].live_fs_type.as_deref(), Some("swap"));
    assert_eq!(entries[5].source, "UUID=b1");
    assert_eq!(entries[5].mountpoint, "/mnt/ab c");
    assert!(entries[5].options.is_empty() && entries[5].options_hidden);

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
    assert_eq!(offline[0].status, FstabStatus::Unavailable);

    let _ = fs::remove_dir_all(&tmp);
}
