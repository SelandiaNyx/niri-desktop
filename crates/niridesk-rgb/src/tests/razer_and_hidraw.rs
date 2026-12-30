//! Unit tests for `niridesk-rgb` HID report descriptor parsing, synthetic sysfs probing, hidraw
//! safety guards, Razer HyperSpeed protocol handling, and CLI dry-run self-test paths.

use niridesk_fs::transaction::PrivateStage;
use std::fs;
use std::time::Duration;

use super::super::*;

/// Exact 36-byte report descriptor captured read-only from host `/sys/class/hidraw/hidraw5/device/report_descriptor` (`0cf2:7750`).
const HOST_ENE_MS_ARGB_DESC: [u8; 36] = [
    0x06, 0x72, 0xff, 0x09, 0xa1, 0xa1, 0x01, 0x85, 0xec, 0x09, 0x10, 0x15, 0x00, 0x26, 0xff, 0x00,
    0x75, 0x08, 0x95, 0x40, 0x81, 0x02, 0x09, 0x11, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95,
    0x40, 0x91, 0x02, 0xc0,
];

/// Exact 27-byte report descriptor captured read-only from host `/sys/class/hidraw/hidraw3/device/report_descriptor` (`0416:5021` input0).
const HOST_MAXSUN_IF0_DESC: [u8; 27] = [
    0x05, 0x01, 0x09, 0x00, 0xa1, 0x01, 0x15, 0x00, 0x25, 0xff, 0x19, 0x01, 0x29, 0x08, 0x95, 0x40,
    0x75, 0x08, 0x81, 0x02, 0x19, 0x01, 0x29, 0x08, 0x91, 0x02, 0xc0,
];

/// Exact 27-byte report descriptor captured read-only from host `/sys/class/hidraw/hidraw4/device/report_descriptor` (`0416:5021` input1).
const HOST_MAXSUN_IF1_DESC: [u8; 27] = [
    0x05, 0x01, 0x09, 0x00, 0xa1, 0x01, 0x15, 0x00, 0x25, 0xff, 0x19, 0x01, 0x29, 0x08, 0x95, 0x80,
    0x75, 0x40, 0x81, 0x02, 0x19, 0x01, 0x29, 0x08, 0x91, 0x02, 0xc0,
];

/// Exact 94-byte report descriptor captured read-only from host `/sys/class/hidraw/hidraw7/device/report_descriptor` (`1532:00c5` input0).
const HOST_RAZER_IF0_DESC: [u8; 94] = [
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x05,
    0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02, 0x75, 0x01, 0x95, 0x0b, 0x81, 0x03,
    0x05, 0x0c, 0x0a, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0x05,
    0x01, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0x09, 0x30, 0x09,
    0x31, 0x16, 0x01, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06, 0xc0, 0x06, 0x00,
    0xff, 0x09, 0x02, 0x15, 0x00, 0x25, 0x01, 0x75, 0x08, 0x95, 0x5a, 0xb1, 0x01, 0xc0,
];

#[test]
fn parses_real_host_report_descriptors_accurately() {
    let ene = parse_report_descriptor(&HOST_ENE_MS_ARGB_DESC).unwrap();
    assert!(ene.uses_numbered_reports);
    assert_eq!(ene.collections.len(), 1);
    assert_eq!(ene.collections[0].usage_page, ENE_USAGE_PAGE);
    assert_eq!(ene.collections[0].usage, ENE_USAGE);
    let ene_in = ene
        .find_report(ENE_REPORT_ID, HidReportKind::Input)
        .unwrap();
    assert_eq!(ene_in.payload_bytes, 64);
    assert_eq!(ene_in.hidraw_buffer_bytes, 65);
    assert_eq!(ene_in.usages, vec![0x10]);
    let ene_out = ene
        .find_report(ENE_REPORT_ID, HidReportKind::Output)
        .unwrap();
    assert_eq!(ene_out.payload_bytes, 64);
    assert_eq!(ene_out.hidraw_buffer_bytes, 65);
    assert_eq!(ene_out.usages, vec![0x11]);

    let maxsun0 = parse_report_descriptor(&HOST_MAXSUN_IF0_DESC).unwrap();
    assert!(!maxsun0.uses_numbered_reports);
    assert_eq!(
        maxsun0
            .find_report(0x00, HidReportKind::Output)
            .unwrap()
            .payload_bytes,
        64
    );

    let maxsun1 = parse_report_descriptor(&HOST_MAXSUN_IF1_DESC).unwrap();
    assert_eq!(
        maxsun1
            .find_report(0x00, HidReportKind::Output)
            .unwrap()
            .payload_bytes,
        1024
    );

    let razer = parse_report_descriptor(&HOST_RAZER_IF0_DESC).unwrap();
    assert!(!razer.uses_numbered_reports);
    let feat = razer.find_report(0x00, HidReportKind::Feature).unwrap();
    assert_eq!(feat.payload_bytes, RAZER_REPORT_LEN);
    assert_eq!(feat.hidraw_buffer_bytes, RAZER_HIDRAW_BUF_LEN);
    assert!(feat.usage_pages.contains(&0xFF00));
}

#[test]
fn probe_synthetic_sysfs_matches_all_three_host_devices() {
    let root_guard = PrivateStage::in_runtime("probe").unwrap();
    let root = root_guard.path().to_owned();
    let sysfs = root.join("sys_hidraw");
    let dev = root.join("dev");
    fs::create_dir_all(&sysfs).unwrap();
    fs::create_dir_all(&dev).unwrap();

    let create_mock = |idx: u32, uevent: &str, desc: &[u8]| {
        let hdir = sysfs.join(format!("hidraw{idx}/device"));
        fs::create_dir_all(&hdir).unwrap();
        fs::write(hdir.join("uevent"), uevent).unwrap();
        fs::write(hdir.join("report_descriptor"), desc).unwrap();
        fs::write(dev.join(format!("hidraw{idx}")), b"").unwrap();
    };

    create_mock(
        3,
        "DRIVER=hid-generic\nHID_ID=0003:00000416:00005021\nHID_NAME=Maxsun USB_HID\nHID_PHYS=usb-0000:80:14.0-8/input0\n",
        &HOST_MAXSUN_IF0_DESC,
    );
    create_mock(
        5,
        "DRIVER=hid-generic\nHID_ID=0003:00000CF2:00007750\nHID_NAME=ENE MS-ARGB\nHID_PHYS=usb-0000:80:14.0-13/input1\nHID_UNIQ=9876543210\n",
        &HOST_ENE_MS_ARGB_DESC,
    );
    create_mock(
        7,
        "DRIVER=hid-generic\nHID_ID=0003:00001532:000000C5\nHID_NAME=Razer Razer DeathAdder V3 HyperSpeed\nHID_PHYS=usb-0000:80:14.0-10.4/input0\n",
        &HOST_RAZER_IF0_DESC,
    );

    let devices = probe_hidraw_devices_from(&sysfs, &dev, false).unwrap();
    assert_eq!(devices.len(), 3);
    assert_eq!(devices[0].driver, KnownDriver::MaxsunCompanionHid);
    assert!(!devices[0].is_control_interface);
    assert_eq!(devices[1].driver, KnownDriver::EneMsArgb);
    assert!(!devices[1].is_control_interface);
    assert_eq!(devices[1].interface_number, Some(1));
    assert_eq!(devices[2].driver, KnownDriver::RazerDeathAdderV3HyperSpeed);
    assert!(devices[2].is_control_interface);
    assert_eq!(devices[2].interface_number, Some(0));
}

#[test]
fn hidraw_device_refuses_regular_files_and_symlinks() {
    let dir_guard = PrivateStage::in_runtime("hidraw-safety").unwrap();
    let dir = dir_guard.path().to_owned();
    let regular = dir.join("fake-hidraw0");
    fs::write(&regular, b"not-a-chardev").unwrap();
    let link = dir.join("link-hidraw0");
    std::os::unix::fs::symlink(&regular, &link).unwrap();

    assert!(matches!(
        HidrawDevice::open_read_only(&regular),
        Err(RgbError::HidIo { .. })
    ));
    assert!(matches!(
        HidrawDevice::open_read_write(&regular),
        Err(RgbError::HidIo { .. })
    ));
    assert!(matches!(
        HidrawDevice::open_read_only(&link),
        Err(RgbError::HidIo { .. })
    ));
    assert!(matches!(
        HidrawDevice::open_read_write(&link),
        Err(RgbError::HidIo { .. })
    ));
}

#[test]
fn probe_bounds_oversized_report_descriptor_safely() {
    assert_eq!(HIDRAW_MAX_FEATURE_REPORT_LEN, 16_383);
    let root_guard = PrivateStage::in_runtime("probe-cap").unwrap();
    let root = root_guard.path().to_owned();
    let sysfs = root.join("sys_hidraw");
    let dev = root.join("dev");
    let hdir = sysfs.join("hidraw9/device");
    fs::create_dir_all(&hdir).unwrap();
    fs::create_dir_all(&dev).unwrap();
    fs::write(
        hdir.join("uevent"),
        "DRIVER=hid-generic\nHID_ID=0003:00000CF2:00007750\nHID_NAME=Oversized\n",
    )
    .unwrap();
    fs::write(hdir.join("report_descriptor"), vec![0u8; 5000]).unwrap();
    fs::write(dev.join("hidraw9"), b"").unwrap();

    let devices = probe_hidraw_devices_from(&sysfs, &dev, false).unwrap();
    assert_eq!(devices.len(), 1);
    assert!(devices[0].report_descriptor.is_none());
}

#[test]
fn razer_report_crc_roundtrip_and_corruption_detection() {
    let req = cmd_set_dpi(RAZER_VARSTORE, DpiPair::new(1600, 2400).unwrap()).unwrap();
    let bytes = req.to_bytes();
    assert_eq!(bytes[0], 0x00);
    assert_eq!(bytes[1], 0x1F);
    assert_eq!(bytes[2], 0x00);
    assert_eq!(bytes[3], 0x00);
    assert_eq!(bytes[4], 0x00);
    assert_eq!(bytes[5], 0x07);
    assert_eq!(bytes[6], 0x04);
    assert_eq!(bytes[7], 0x05);
    assert_eq!(bytes[8..15], [0x01, 0x06, 0x40, 0x09, 0x60, 0x00, 0x00]);
    assert_eq!(bytes[89], 0x00);

    let expected_crc = bytes[2..88].iter().fold(0u8, |acc, &b| acc ^ b);
    assert_eq!(bytes[88], expected_crc);

    let parsed = RazerReport::from_bytes(&bytes);
    assert!(parsed.verify_crc());
    assert_eq!(
        parse_dpi(&parsed).unwrap(),
        DpiPair::new(1600, 2400).unwrap()
    );

    let mut corrupted = bytes;
    corrupted[88] ^= 0xFF;
    assert!(!RazerReport::from_bytes(&corrupted).verify_crc());
}

#[test]
fn razer_busy_retry_and_exhaustion_handling() {
    let req = cmd_get_polling_rate();

    let make_buf = |status: RazerStatus, arg0: u8| -> Vec<u8> {
        let mut r = req.clone();
        r.status = status.to_byte();
        r.arguments[0] = arg0;
        r.finalize_crc();
        r.to_hidraw_buffer().to_vec()
    };

    let mut mock = MockHidTransport::new("/dev/hidraw-mock-razer");
    mock.push_feature_reply(make_buf(RazerStatus::Busy, 0x00));
    mock.push_feature_reply(make_buf(RazerStatus::Busy, 0x00));
    mock.push_feature_reply(make_buf(RazerStatus::Successful, 0x08));
    let mut ctrl =
        RazerMouseController::new(&mut mock).with_timing(Duration::ZERO, Duration::ZERO, 5);
    assert_eq!(ctrl.get_polling_rate().unwrap(), PollingRate::Hz125);

    let mut mock_busy = MockHidTransport::new("/dev/hidraw-mock-razer");
    for _ in 0..3 {
        mock_busy.push_feature_reply(make_buf(RazerStatus::Busy, 0x00));
    }
    let mut ctrl_busy =
        RazerMouseController::new(&mut mock_busy).with_timing(Duration::ZERO, Duration::ZERO, 3);
    assert!(matches!(
        ctrl_busy.get_polling_rate(),
        Err(RgbError::RazerBusy { attempts: 3 })
    ));
}

#[test]
fn razer_all_commands_and_bounds_validation() {
    let stages = DpiStages::new(
        3,
        vec![
            DpiPair::uniform(400).unwrap(),
            DpiPair::uniform(800).unwrap(),
            DpiPair::new(1600, 1800).unwrap(),
            DpiPair::uniform(3200).unwrap(),
        ],
    )
    .unwrap();
    let req = cmd_set_dpi_stages(RAZER_VARSTORE, &stages).unwrap();
    assert_eq!(req.command_class, 0x04);
    assert_eq!(req.command_id, 0x06);
    assert_eq!(req.data_size, 0x26);
    assert_eq!(parse_dpi_stages(&req).unwrap(), stages);

    assert!(DpiStages::new(0, vec![DpiPair::uniform(800).unwrap()]).is_err());
    assert!(DpiStages::new(2, vec![DpiPair::uniform(800).unwrap()]).is_err());
    assert!(DpiStages::new(1, vec![]).is_err());

    assert_eq!(cmd_set_polling_rate(PollingRate::Hz125).arguments[0], 0x08);
    assert_eq!(cmd_set_polling_rate(PollingRate::Hz500).arguments[0], 0x02);
    assert_eq!(cmd_set_polling_rate(PollingRate::Hz1000).arguments[0], 0x01);

    let sleep_req = cmd_set_idle_time(300).unwrap();
    assert_eq!(sleep_req.command_class, 0x07);
    assert_eq!(sleep_req.command_id, 0x03);
    assert_eq!(sleep_req.arguments[0..2], [0x01, 0x2C]);
    assert_eq!(parse_idle_time(&sleep_req).unwrap(), 300);
    assert!(cmd_set_idle_time(59).is_err());
    assert!(cmd_set_idle_time(901).is_err());

    let low_5 = LowBatteryThreshold::from_percent(5).unwrap();
    assert_eq!(low_5.raw, 0x0D);
    let low_25 = LowBatteryThreshold::from_percent(25).unwrap();
    assert_eq!(low_25.raw, 0x3F);
    let low_req = cmd_set_low_battery_threshold(low_25).unwrap();
    assert_eq!(low_req.command_class, 0x07);
    assert_eq!(low_req.command_id, 0x01);
    assert_eq!(low_req.arguments[0], 0x3F);
    assert!(LowBatteryThreshold::from_percent(4).is_err());
    assert!(LowBatteryThreshold::from_percent(26).is_err());
}

#[test]
fn self_test_and_cli_dry_run_execute_without_hardware_writes() {
    let report = run_self_test();
    assert!(report.passed, "self-test checks failed: {report:#?}");

    let rgb_out = execute_cli(
        parse_cli(&[
            "rgb".into(),
            "set".into(),
            "#39c5bb".into(),
            "--mode".into(),
            "static".into(),
            "--brightness".into(),
            "80".into(),
            "--dry-run".into(),
            "--json".into(),
        ])
        .unwrap(),
    )
    .unwrap();
    let plan: EneArgbPlan = serde_json::from_str(&rgb_out).unwrap();
    assert!(plan.dry_run);
    assert_eq!(plan.packets.len(), 3);

    let sync_out = execute_cli(
        parse_cli(&[
            "rgb".into(),
            "sync-theme".into(),
            "--secondary".into(),
            "--dry-run".into(),
            "--json".into(),
        ])
        .unwrap(),
    )
    .unwrap();
    let sync: ThemeSyncOutput = serde_json::from_str(&sync_out).unwrap();
    assert_eq!(sync.plans.len(), 2);

    let dpi_out = execute_cli(
        parse_cli(&[
            "mouse".into(),
            "dpi".into(),
            "1600".into(),
            "--dry-run".into(),
            "--json".into(),
        ])
        .unwrap(),
    )
    .unwrap();
    let mwrite: MouseWriteOutput = serde_json::from_str(&dpi_out).unwrap();
    assert!(mwrite.dry_run);
    assert_eq!(mwrite.report.command_class, 0x04);
    assert_eq!(mwrite.report.command_id, 0x05);
}
