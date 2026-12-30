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

    let mut devs = probe_block_devices_sysfs_in(&sys_block, &sys_nvme);
    assert_eq!(devs.len(), 1);
    assert_eq!(devs[0].model, "WD Black SN850X");
    assert!(devs[0].temp_c.is_none() && devs[0].firmware_rev.is_none());
    sysfs_probe::details(&mut devs[0], &sys_block, &sys_nvme);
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
    let bad = rt.block_on(probe_single_smartctl_readonly("/etc/passwd", None));
    assert_eq!(bad.status, SmartHealthStatus::Unsupported);
    assert_eq!(bad.detail, None);
}

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn unique_neutral_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    // Omit `usb`, `virtio`, `ata`, and `nvme` from the base path so `sd*` transport detection
    // tests only match the targeted symlink segment.
    let p = env::temp_dir().join(format!(
        "niridesk-blk-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn block_name_controller_vendor_model_and_sanitize_boundaries() {
    use sanitize::{
        compose_vendor_model, nvme_controller_from_block_name, read_sysfs_i64, read_sysfs_trimmed,
        read_sysfs_u64,
    };

    let len_64 = format!("sd{}", "a".repeat(62));
    assert_eq!(len_64.len(), 64);
    let len_65 = format!("sd{}", "a".repeat(63));
    for good in ["nvme0n1", "nvme12n34", "sda", "sdzz", "vda", "vdz", "mmcblk0", "xvda", &len_64] {
        assert!(is_physical_block_device_name(good), "expected valid: {good}");
    }
    for bad in [
        "",
        &len_65,
        "nvme0",
        "nvme0n",
        "nvmen1",
        "nvme0c0n1",
        "nvme0n1p1",
        "nvme0n1n2",
        "sd",
        "sd1",
        "sda1",
        "sdA",
        "vd",
        "vd1",
        "vda1",
        "vdA",
        "hd0",
        "dm-0",
        "sr0",
        "mmcblk0boot0",
        "mmcblk0p1",
        "xvda1",
        "sd/a",
        "sd..a",
    ] {
        assert!(
            !is_physical_block_device_name(bad),
            "expected invalid: {bad}"
        );
    }

    assert_eq!(nvme_controller_from_block_name("nvme0n1").as_deref(), Some("nvme0"));
    assert_eq!(
        nvme_controller_from_block_name("nvme12n3").as_deref(),
        Some("nvme12")
    );
    for bad in ["nvme0c0n1", "nvme0n1p1", "nvmen1", "nvme0n", "sda", ""] {
        assert_eq!(nvme_controller_from_block_name(bad), None);
    }

    // Sanitizer boundaries: zero cap, scalar count, trailing-space pop, all 17 Bidi chars, C0/C1.
    assert_eq!(sanitize_single_line("abc", 0), None);
    assert_eq!(sanitize_single_line("你好世界", 2).as_deref(), Some("你好"));
    assert_eq!(sanitize_single_line("abc d", 4).as_deref(), Some("abc"));
    let mut dirty = String::from("Alpha");
    dirty.extend(ALL_17_BIDI_CHARS);
    dirty.push_str("\x00\x07\x1B\x7F\u{009F}\t\n\r\u{000B}\u{000C}\u{0085}Beta");
    assert_eq!(sanitize_single_line(&dirty, 64).as_deref(), Some("Alpha Beta"));

    // Vendor/model composition rules.
    assert_eq!(
        compose_vendor_model(Some("ata".into()), Some("ST1000".into()), "sda"),
        "ST1000"
    );
    assert_eq!(
        compose_vendor_model(
            Some("samsung".into()),
            Some("Samsung SSD 990".into()),
            "nvme0n1"
        ),
        "Samsung SSD 990"
    );
    assert_eq!(
        compose_vendor_model(Some("WDC".into()), Some("WD40EFZX".into()), "sda"),
        "WDC WD40EFZX"
    );
    assert_eq!(compose_vendor_model(None, Some("Model X".into()), "sda"), "Model X");
    assert_eq!(compose_vendor_model(Some("Vendor".into()), None, "sda"), "Vendor");
    assert_eq!(
        compose_vendor_model(Some("\u{202E}\x07 ".into()), Some(" \n\t".into()), "vda"),
        "vda"
    );
    assert_eq!(compose_vendor_model(None, None, "vdb"), "vdb");

    // Sysfs scalar readers.
    let tmp = unique_neutral_tmp_dir("attrs");
    fs::write(tmp.join("empty"), "   \n").unwrap();
    fs::write(tmp.join("neg"), "-40000\n").unwrap();
    fs::write(tmp.join("bad"), "abc\n").unwrap();
    assert_eq!(read_sysfs_trimmed(&tmp.join("empty")), None);
    assert_eq!(read_sysfs_trimmed(&tmp.join("missing")), None);
    assert_eq!(read_sysfs_u64(&tmp.join("neg")), None);
    assert_eq!(read_sysfs_u64(&tmp.join("bad")), None);
    assert_eq!(read_sysfs_i64(&tmp.join("neg")), Some(-40_000));
    assert_eq!(read_sysfs_i64(&tmp.join("bad")), None);
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn sysfs_probe_handles_transports_temp_bounds_fallbacks_and_filters() {
    let tmp = unique_neutral_tmp_dir("transports");
    let sys_block = tmp.join("sys_block");
    let sys_nvme = tmp.join("sys_nvme");
    fs::create_dir_all(&sys_block).unwrap();
    fs::create_dir_all(&sys_nvme).unwrap();

    assert!(probe_block_devices_sysfs_in(&tmp.join("absent"), &sys_nvme).is_empty());

    // Helper closure to create a simple block dir with a symlinked `device` target.
    let targets = tmp.join("targets");
    for (dev, sub, rota) in [
        ("sda", "bus/usb/dev0", "1"),
        ("sdb", "bus/virtio0", "0"),
        ("sdc", "bus/ata0", "0"),
        ("sdd", "bus/nvme_bridge", "0"),
        ("sde", "bus/plain0", "0"),
    ] {
        let target = targets.join(sub);
        fs::create_dir_all(&target).unwrap();
        let blk = sys_block.join(dev);
        fs::create_dir_all(blk.join("queue")).unwrap();
        symlink(&target, blk.join("device")).unwrap();
        fs::write(blk.join("queue/rotational"), format!("{rota}\n")).unwrap();
        fs::write(blk.join("size"), "2048\n").unwrap();
    }
    // `sda` hwmon0 has out-of-range -40001; hwmon1 has exact lower bound -40000 and crit 0.
    fs::create_dir_all(sys_block.join("sda/device/hwmon0")).unwrap();
    fs::create_dir_all(sys_block.join("sda/device/hwmon1")).unwrap();
    fs::write(sys_block.join("sda/device/hwmon0/temp1_input"), "-40001\n").unwrap();
    fs::write(sys_block.join("sda/device/hwmon1/temp1_input"), "-40000\n").unwrap();
    fs::write(sys_block.join("sda/device/hwmon1/temp1_crit"), "0\n").unwrap();
    // `sdb` serial/firmware fallbacks (`wwid`, `rev`) and upper-bound temp 150000 / crit 200000.
    fs::create_dir_all(sys_block.join("sdb/device/hwmon0")).unwrap();
    fs::write(sys_block.join("sdb/device/wwid"), "WWID-123\n").unwrap();
    fs::write(sys_block.join("sdb/device/rev"), "REV1\n").unwrap();
    fs::write(sys_block.join("sdb/device/hwmon0/temp1_input"), "150000\n").unwrap();
    fs::write(sys_block.join("sdb/device/hwmon0/temp1_crit"), "200000\n").unwrap();
    // `sdc` out-of-range high temp (150001) and negative crit (-1) on `sdd`.
    fs::create_dir_all(sys_block.join("sdc/device/hwmon0")).unwrap();
    fs::write(sys_block.join("sdc/device/hwmon0/temp1_input"), "150001\n").unwrap();
    fs::create_dir_all(sys_block.join("sdd/device/hwmon0")).unwrap();
    fs::write(sys_block.join("sdd/device/hwmon0/temp1_input"), "40000\n").unwrap();
    fs::write(sys_block.join("sdd/device/hwmon0/temp1_crit"), "-1\n").unwrap();
    // `sde` crit just above max (200001).
    fs::create_dir_all(sys_block.join("sde/device/hwmon0")).unwrap();
    fs::write(sys_block.join("sde/device/hwmon0/temp1_input"), "40000\n").unwrap();
    fs::write(sys_block.join("sde/device/hwmon0/temp1_crit"), "200001\n").unwrap();

    // `nvme1n1`: explicit transport, `rotational=1` still NvmeSsd, size overflow saturated,
    // PCIe link speed without width, and `device/state` fallback.
    let nvme_blk = sys_block.join("nvme1n1");
    fs::create_dir_all(nvme_blk.join("queue")).unwrap();
    fs::create_dir_all(nvme_blk.join("device")).unwrap();
    fs::write(nvme_blk.join("size"), format!("{}\n", u64::MAX)).unwrap();
    fs::write(nvme_blk.join("queue/rotational"), "1\n").unwrap();
    fs::write(nvme_blk.join("device/transport"), "tcp\n").unwrap();
    fs::write(nvme_blk.join("device/state"), "connecting\n").unwrap();
    fs::create_dir_all(sys_nvme.join("nvme1/device")).unwrap();
    fs::create_dir_all(sys_nvme.join("nvme1/device").join("power")).unwrap();
    fs::write(sys_nvme.join("nvme1/device").join("power/runtime_status"), "active\n").unwrap();
    fs::write(
        sys_nvme.join("nvme1/device/current_link_speed"),
        "8.0 GT/s PCIe\n",
    )
    .unwrap();

    // `vda`: virtio transport and SataOrVirtualSsd.
    let vda_blk = sys_block.join("vda");
    fs::create_dir_all(vda_blk.join("queue")).unwrap();
    fs::write(vda_blk.join("size"), "512\n").unwrap();
    fs::write(vda_blk.join("queue/rotational"), "0\n").unwrap();

    // Filtered out: partition file and hidden=1.
    let part_blk = sys_block.join("sdf");
    fs::create_dir_all(&part_blk).unwrap();
    fs::write(part_blk.join("partition"), "1\n").unwrap();
    let hidden_blk = sys_block.join("sdg");
    fs::create_dir_all(&hidden_blk).unwrap();
    fs::write(hidden_blk.join("hidden"), "1\n").unwrap();

    let mut devs = probe_block_devices_sysfs_in(&sys_block, &sys_nvme);
    assert_eq!(devs.len(), 7);
    for row in &mut devs {
        assert!(row.temp_c.is_none() && row.pcie_link_speed.is_none());
        sysfs_probe::details(row, &sys_block, &sys_nvme);
    }
    let by_name = |n: &str| devs.iter().find(|d| d.name == n).unwrap();

    let sda = by_name("sda");
    assert_eq!(sda.transport, "usb");
    assert_eq!(sda.media_kind, DriveMediaKind::Hdd);
    assert!((sda.temp_c.unwrap() - (-40.0)).abs() < 0.01);
    assert!((sda.temp_crit_c.unwrap() - 0.0).abs() < 0.01);

    let sdb = by_name("sdb");
    assert_eq!(sdb.transport, "virtio");
    assert!(sdb.serial.is_none());
    assert_eq!(sdb.firmware_rev.as_deref(), Some("REV1"));
    assert!((sdb.temp_c.unwrap() - 150.0).abs() < 0.01);
    assert!((sdb.temp_crit_c.unwrap() - 200.0).abs() < 0.01);

    let sdc = by_name("sdc");
    assert_eq!(sdc.transport, "sata");
    assert_eq!(sdc.temp_c, None);

    let sdd = by_name("sdd");
    assert_eq!(sdd.transport, "nvme");
    assert_eq!(sdd.temp_crit_c, None);

    let sde = by_name("sde");
    assert!(sde.transport.is_empty());
    assert_eq!(sde.temp_crit_c, None);

    let nvme = by_name("nvme1n1");
    assert_eq!(nvme.transport, "tcp");
    assert_eq!(nvme.media_kind, DriveMediaKind::NvmeSsd);
    assert_eq!(nvme.size_bytes, u64::MAX);
    assert_eq!(nvme.pcie_link_speed.as_deref(), Some("8.0 GT/s PCIe"));
    assert_eq!(nvme.nvme_state.as_deref(), Some("connecting"));
    assert_eq!(nvme.smart_status, SmartHealthStatus::NotChecked);

    let vda = by_name("vda");
    assert_eq!(vda.transport, "virtio");
    assert_eq!(vda.media_kind, DriveMediaKind::SataOrVirtualSsd);
    assert_eq!(vda.dev_path, "/dev/vda");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn smartctl_json_handles_bounds_warnings_failed_and_error_variants() {
    let over = parse_smartctl_json(&" ".repeat(256 * 1024 + 1));
    assert_eq!(over.status, SmartHealthStatus::Unsupported);
    assert_eq!(parse_smartctl_json("not json").status, SmartHealthStatus::Unsupported);

    for msg in ["Operation not permitted", "open failed: EACCES"] {
        let raw = serde_json::json!({"smartctl": {"messages": [{"string": msg}]}}).to_string();
        let p = parse_smartctl_json(&raw);
        assert_eq!(p.status, SmartHealthStatus::PermissionRequired);
        assert_eq!(p.detail.as_deref(), Some(msg));
    }

    // Temperature exact bounds (-40.0..=200.0) and non-number rejection.
    for (temp_val, expected) in [
        (serde_json::json!(-40.0), Some(-40.0_f32)),
        (serde_json::json!(-40.1), None),
        (serde_json::json!(200.0), Some(200.0_f32)),
        (serde_json::json!(200.1), None),
        (serde_json::json!("42"), None),
    ] {
        let raw = serde_json::json!({"smart_status": {"passed": true}, "temperature": {"current": temp_val}}).to_string();
        assert_eq!(parse_smartctl_json(&raw).temp_c, expected);
    }

    // Wear thresholds (89 Healthy vs 90 Warning), critical_warning, media_errors, spare 0.
    let wear_89 = r#"{"smart_status":{"passed":true},"nvme_smart_health_information_log":{"percentage_used":89,"available_spare":0}}"#;
    let p89 = parse_smartctl_json(wear_89);
    assert_eq!(p89.status, SmartHealthStatus::Healthy);
    assert_eq!(p89.nvme_available_spare_percent, Some(0));
    let wear_90 = r#"{"smart_status":{"passed":true},"nvme_smart_health_information_log":{"percentage_used":90}}"#;
    assert_eq!(parse_smartctl_json(wear_90).status, SmartHealthStatus::Warning);
    let crit = r#"{"smart_status":{"passed":true},"nvme_smart_health_information_log":{"critical_warning":1}}"#;
    assert_eq!(parse_smartctl_json(crit).status, SmartHealthStatus::Warning);
    let merr = r#"{"smart_status":{"passed":true},"nvme_smart_health_information_log":{"media_errors":1}}"#;
    assert_eq!(parse_smartctl_json(merr).status, SmartHealthStatus::Warning);

    // Failed overrides clean wear/errors; ATA attr 198 warns; missing passed keeps telemetry.
    let failed = r#"{"smart_status":{"passed":false},"nvme_smart_health_information_log":{"percentage_used":0}}"#;
    assert_eq!(parse_smartctl_json(failed).status, SmartHealthStatus::Failed);
    let ata_198 = r#"{"smart_status":{"passed":true},"ata_smart_attributes":{"table":[{"id":198,"raw":{"value":1}}]}}"#;
    assert_eq!(parse_smartctl_json(ata_198).status, SmartHealthStatus::Warning);

    // `power_on_hours` priority: NVMe > ATA attr 9 > /power_on_time/hours.
    let prio_all = r#"{"temperature":{"current":33},"nvme_smart_health_information_log":{"power_on_hours":10},"ata_smart_attributes":{"table":[{"id":9,"raw":{"value":20}}]},"power_on_time":{"hours":30}}"#;
    let pp = parse_smartctl_json(prio_all);
    assert_eq!(pp.status, SmartHealthStatus::Unsupported);
    assert_eq!(pp.power_on_hours, Some(10));
    assert_eq!(pp.temp_c, Some(33.0));
    let prio_fallback = r#"{"smart_status":{"passed":true},"power_on_time":{"hours":30}}"#;
    assert_eq!(parse_smartctl_json(prio_fallback).power_on_hours, Some(30));

    // Message count cap (32) and detail char cap (512).
    let msgs: Vec<serde_json::Value> = (0..40)
        .map(|_| serde_json::json!({"string": "mmmmmmmmmmmmmmmmmmmm"}))
        .collect();
    let capped = parse_smartctl_json(&serde_json::json!({"smartctl": {"messages": msgs}}).to_string());
    assert_eq!(capped.detail.unwrap().chars().count(), 512);
}

#[test]
fn lsblk_json_handles_oversized_invalid_types_string_size_and_bidi() {
    assert!(parse_lsblk_disks_json(&" ".repeat(2 * 1024 * 1024 + 1)).is_empty());
    assert!(parse_lsblk_disks_json("{bad").is_empty());
    assert!(parse_lsblk_disks_json(r#"{"other":[]}"#).is_empty());

    let raw = r#"{
        "blockdevices": [
            {"name": "sda1", "type": "part", "size": 100},
            {"name": "sdb", "type": "rom", "size": 100},
            {"name": "zram0", "type": "disk", "size": 100},
            {"name": "sdc", "size": " 4096 ", "rota": true, "model": "\u202e\u0007", "serial": "  ", "tran": "\u0000"}
        ]
    }"#;
    let map = parse_lsblk_disks_json(raw);
    assert_eq!(map.len(), 1);
    let sdc = &map["sdc"];
    assert_eq!(sdc.size_bytes, Some(4096));
    assert_eq!(sdc.rotational, Some(true));
    assert_eq!(sdc.model, None);
    assert_eq!(sdc.serial, None);
    assert_eq!(sdc.transport, None);

    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    for bad_path in ["", "-j", "/dev/loop0", "/dev/nvme0n1p1", "/dev/../sda"] {
        let res = rt.block_on(probe_single_smartctl_readonly(bad_path, None));
        assert_eq!(res.status, SmartHealthStatus::Unsupported);
        assert_eq!(res.detail, None);
    }
}

#[test]
fn smartctl_messages_and_lsblk_do_not_drop_valid_entries_after_invalid_prefix() {
    // 40 skipped/blank/non-string smartctl messages (> cap 32) followed by Permission denied.
    let mut msgs: Vec<serde_json::Value> = (0..40)
        .map(|i| {
            if i % 2 == 0 {
                serde_json::json!({"string": "\u{202E}\x07  \t"})
            } else {
                serde_json::json!({"other": 123})
            }
        })
        .collect();
    msgs.push(serde_json::json!({"string": "Permission denied: /dev/nvme0n1"}));
    let smart_raw = serde_json::json!({"smartctl": {"messages": msgs}}).to_string();
    let parsed = parse_smartctl_json(&smart_raw);
    assert_eq!(parsed.status, SmartHealthStatus::PermissionRequired);
    assert_eq!(
        parsed.detail.as_deref(),
        Some("Permission denied: /dev/nvme0n1")
    );

    // 270 skipped lsblk rows (> cap 256) followed by a valid physical disk.
    let mut devs: Vec<serde_json::Value> = (0..270)
        .map(|i| serde_json::json!({"name": format!("loop{i}"), "type": "loop", "size": 100}))
        .collect();
    devs.push(serde_json::json!({"name": "sda", "type": "disk", "size": 4096}));
    let lsblk_raw = serde_json::json!({"blockdevices": devs}).to_string();
    let map = parse_lsblk_disks_json(&lsblk_raw);
    assert_eq!(map.len(), 1);
    assert_eq!(map["sda"].size_bytes, Some(4096));
}
