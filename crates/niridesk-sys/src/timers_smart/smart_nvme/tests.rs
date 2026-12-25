//! Unit tests for `timers_smart::smart_nvme` hardening: Bidi/control whitespace-first
//! sanitization, symlink-safe bounded sysfs reads, device-path validation, and saturating
//! `smartctl`/`lsblk` JSON parsing.
//!
//! - **Owns**: Focused offline hardening tests added during modular split of `smart_nvme`.
//!   Original integration tests in `timers_smart/tests.rs` are preserved verbatim.
//! - **Does NOT own**: Live hardware queries or privileged actions.
//! - **Safety boundary**: Uses isolated temp dirs cleaned up before exit; zero host mutation.

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use super::sanitize::{is_valid_block_dev_path, sanitize_single_line};
use super::smartctl_lsblk::probe_single_smartctl_readonly;
use super::*;

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!(
        "niridesk-smart-nvme-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn sanitizes_bidi_control_whitespace_order_and_follows_sysfs_symlinks() {
    // Whitespace (`\t`, `\n`, `\r`) MUST collapse to single spaces BEFORE `is_control()` runs.
    assert_eq!(
        sanitize_single_line("  Samsung\n\tSSD\r\n\x07\x1B\u{202E} 990\u{200B}  ", 64).as_deref(),
        Some("Samsung SSD 990")
    );
    assert_eq!(
        sanitize_single_line("NVMe\nDrive", 64).as_deref(),
        Some("NVMe Drive")
    );
    assert_eq!(sanitize_single_line("\u{202E}\x07\t\n ", 64), None);

    // Block device path validation strictly permits `/dev/<physical-block-name>`.
    assert!(is_valid_block_dev_path("/dev/nvme0n1"));
    assert!(is_valid_block_dev_path("/dev/sda"));
    assert!(is_valid_block_dev_path("/dev/vda"));
    for bad in [
        "",
        "-h",
        "--scan",
        "/dev/-h",
        "/dev/../sda",
        "/dev/nvme0n1p1",
        "/dev/loop0",
        "/etc/passwd",
    ] {
        assert!(!is_valid_block_dev_path(bad), "expected rejected path: {bad}");
    }
    assert!(!is_physical_block_device_name(&format!("sd{}", "a".repeat(80))));

    // Sysfs reads MUST follow `/sys/class/nvme/*` directory symlinks while sanitizing dirty attrs
    // and rejecting oversized sysfs attribute files cleanly.
    let tmp = unique_tmp_dir("symlink-sanitize");
    let sys_block = tmp.join("sys_block");
    let sys_nvme = tmp.join("sys_nvme");
    let real_ctrl = tmp.join("pci_real_nvme0");

    fs::create_dir_all(sys_block.join("nvme0n1/queue")).unwrap();
    fs::create_dir_all(sys_block.join("nvme0n1/device")).unwrap();
    fs::create_dir_all(&sys_nvme).unwrap();
    fs::create_dir_all(real_ctrl.join("hwmon0")).unwrap();
    fs::create_dir_all(real_ctrl.join("device")).unwrap();

    symlink(&real_ctrl, sys_nvme.join("nvme0")).unwrap();
    fs::write(sys_block.join("nvme0n1/size"), "1024\n").unwrap();
    fs::write(sys_block.join("nvme0n1/queue/rotational"), "0\n").unwrap();
    fs::write(real_ctrl.join("model"), "WD\n\tBlack\u{202E} SN850X\x07\n").unwrap();
    fs::write(real_ctrl.join("firmware_rev"), "620\t311\u{200F}\x1B\n").unwrap();
    fs::write(real_ctrl.join("serial"), "A".repeat(70 * 1024)).unwrap();
    fs::write(real_ctrl.join("hwmon0/temp1_input"), "42500\n").unwrap();
    fs::write(real_ctrl.join("hwmon0/temp1_crit"), "999999\n").unwrap();

    let devs = probe_block_devices_sysfs_in(&sys_block, &sys_nvme);
    assert_eq!(devs.len(), 1);
    assert_eq!(devs[0].model, "WD Black SN850X");
    assert_eq!(devs[0].firmware_rev.as_deref(), Some("620 311"));
    assert_eq!(devs[0].serial, None);
    assert!((devs[0].temp_c.unwrap() - 42.5).abs() < 0.01);
    assert_eq!(devs[0].temp_crit_c, None);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn smartctl_lsblk_saturate_counters_guard_temps_and_reject_bad_dev_paths() {
    let raw = format!(
        r#"{{
            "smart_status": {{"passed": true}},
            "temperature": {{"current": 9999.0}},
            "smartctl": {{
                "messages": [{{"string": "Warn\n\tline\u202e\u0007 ok"}}]
            }},
            "nvme_smart_health_information_log": {{
                "percentage_used": 99999,
                "available_spare": 250,
                "power_on_hours": 500,
                "media_errors": 0
            }},
            "ata_smart_attributes": {{
                "table": [
                    {{"id": 5, "raw": {{"value": {u64_max}}}}},
                    {{"id": 197, "raw": {{"value": {u64_max}}}}}
                ]
            }}
        }}"#,
        u64_max = u64::MAX
    );

    let parsed = parse_smartctl_json(&raw);
    assert_eq!(parsed.status, SmartHealthStatus::Warning);
    assert_eq!(parsed.temp_c, None);
    assert_eq!(parsed.nvme_wear_percent_used, Some(u8::MAX));
    assert_eq!(parsed.nvme_available_spare_percent, Some(100));
    assert_eq!(parsed.detail.as_deref(), Some("Warn line ok"));

    let perm_raw = r#"{
        "smartctl": {
            "messages": [{"string": "Permission\n\t\u202edenied: /dev/nvme0n1"}]
        }
    }"#;
    let perm = parse_smartctl_json(perm_raw);
    assert_eq!(perm.status, SmartHealthStatus::PermissionRequired);
    assert_eq!(perm.detail.as_deref(), Some("Permission denied: /dev/nvme0n1"));

    let lsblk_raw = r#"{
        "blockdevices": [
            {"name": "vda", "type": "disk", "model": "QEMU\n\tHARDDISK\u202e\u0007", "serial": "S1\r\n2", "tran": "virtio\u0000"}
        ]
    }"#;
    let lsblk = parse_lsblk_disks_json(lsblk_raw);
    assert_eq!(lsblk["vda"].model.as_deref(), Some("QEMU HARDDISK"));
    assert_eq!(lsblk["vda"].serial.as_deref(), Some("S1 2"));
    assert_eq!(lsblk["vda"].transport.as_deref(), Some("virtio"));

    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let bad = rt.block_on(probe_single_smartctl_readonly("/etc/passwd"));
    assert_eq!(bad.status, SmartHealthStatus::Unsupported);
    assert_eq!(bad.detail, None);
}
