//! `selandia-rgb` — Zero-daemon pure-Rust Linux `hidraw` ARGB & Razer HyperSpeed controller.
//!
//! Designed both as a standalone CLI binary and as a clean embeddable Rust library for
//! `selandia-studio` and `selandia-design`:
//! - Direct Linux `hidraw` FFI (`libc::ioctl` + `std::fs`) — zero C++, Qt, `libusb`, or daemons.
//! - 100% read-only `/sys/class/hidraw` device discovery, USB HID 1.11 report descriptor decoding,
//!   and POSIX ACL (`uaccess`) permission inspection.
//! - **Driver 1**: ENE Technology, Inc. MS-ARGB (`0cf2:7750`, Report ID `0xEC`, 65-byte packets,
//!   static/breath/off/direct + `selandia-design` active preset theme sync).
//! - **Driver 2**: Razer DeathAdder V3 HyperSpeed (`1532:00c5` wireless / `1532:00c4` wired,
//!   90-byte Feature Report protocol with XOR CRC-8 and busy `0x01` retry handling: battery,
//!   charging, DPI X/Y, DPI stages, polling rate, idle sleep timeout, and low-power threshold).

pub mod cli;
pub mod descriptor;
pub mod ene_argb;
pub mod error;
pub mod hidraw;
pub mod probe;
pub mod razer;
pub mod theme_sync;

pub use cli::{
    CliCommand, MouseWriteOutput, SelfTestCheck, SelfTestReport, ThemeSyncOutput, execute_cli,
    parse_cli, run_self_test,
};
pub use descriptor::{
    HidCollection, HidReportKind, HidReportSummary, ParsedReportDescriptor,
    parse_report_descriptor, usage_page_name,
};
pub use ene_argb::{
    ENE_MS_ARGB_PID, ENE_PACKET_LEN, ENE_PAYLOAD_LEN, ENE_REPORT_ID, ENE_USAGE, ENE_USAGE_PAGE,
    ENE_VID, EneArgbController, EneArgbPlan, EnePacket, EnePacketSummary, RgbColor, RgbMode,
    build_commit_packet, build_config_table_query_packet, build_direct_packets,
    build_effect_color_packet, build_effect_packet, build_firmware_query_packet,
    build_set_mode_packets, effect_led_mask, plan_set_mode_dry_run,
};
pub use error::RgbError;
pub use hidraw::{
    HIDIOCGRAWINFO, HIDIOCGRDESC, HIDIOCGRDESCSIZE, HidTransferKind, HidTransport, HidrawDevice,
    HidrawIoctlInfo, MockHidTransport, RecordedPacket, format_hex_bytes, hidiocgfeature,
    hidiocsfeature,
};
pub use probe::{
    AccessStatus, DevicePermissions, HidrawDeviceInfo, KnownDriver, MAXSUN_COMPANION_PID,
    MAXSUN_COMPANION_VID, classify_device, find_ene_ms_argb_device, find_razer_control_device,
    parse_hid_id, probe_hidraw_devices, probe_hidraw_devices_from,
};
pub use razer::{
    BatteryStatus, DpiPair, DpiStages, LowBatteryThreshold, MouseStatus, PollingRate,
    RAZER_DA_V3_HYPERSPEED_WIRED_PID, RAZER_DA_V3_HYPERSPEED_WIRELESS_PID, RAZER_HIDRAW_BUF_LEN,
    RAZER_MAX_DPI, RAZER_MAX_IDLE_SECS, RAZER_MIN_DPI, RAZER_MIN_IDLE_SECS, RAZER_REPORT_LEN,
    RAZER_TX_ID_DA_V3_HS, RAZER_VARSTORE, RAZER_VID, RazerMouseController, RazerReport,
    RazerReportPreview, RazerStatus, cmd_get_battery_level, cmd_get_charging_status, cmd_get_dpi,
    cmd_get_dpi_stages, cmd_get_idle_time, cmd_get_low_battery_threshold, cmd_get_polling_rate,
    cmd_set_dpi, cmd_set_dpi_stages, cmd_set_idle_time, cmd_set_low_battery_threshold,
    cmd_set_polling_rate, parse_battery_level, parse_charging_status, parse_dpi, parse_dpi_stages,
    parse_idle_time, parse_low_battery_threshold, parse_polling_rate,
};
pub use theme_sync::{
    ThemeRgbColors, default_appearance_state_path, load_active_theme_colors,
    load_theme_colors_from_path, resolve_theme_colors,
};

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use selandia_design::{ColorMode, EyeCareMode};

    use super::*;

    /// Exact 36-byte report descriptor captured read-only from host `/sys/class/hidraw/hidraw5/device/report_descriptor` (`0cf2:7750`).
    const HOST_ENE_MS_ARGB_DESC: [u8; 36] = [
        0x06, 0x72, 0xff, 0x09, 0xa1, 0xa1, 0x01, 0x85, 0xec, 0x09, 0x10, 0x15, 0x00, 0x26, 0xff,
        0x00, 0x75, 0x08, 0x95, 0x40, 0x81, 0x02, 0x09, 0x11, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75,
        0x08, 0x95, 0x40, 0x91, 0x02, 0xc0,
    ];

    /// Exact 27-byte report descriptor captured read-only from host `/sys/class/hidraw/hidraw3/device/report_descriptor` (`0416:5021` input0).
    const HOST_MAXSUN_IF0_DESC: [u8; 27] = [
        0x05, 0x01, 0x09, 0x00, 0xa1, 0x01, 0x15, 0x00, 0x25, 0xff, 0x19, 0x01, 0x29, 0x08, 0x95,
        0x40, 0x75, 0x08, 0x81, 0x02, 0x19, 0x01, 0x29, 0x08, 0x91, 0x02, 0xc0,
    ];

    /// Exact 27-byte report descriptor captured read-only from host `/sys/class/hidraw/hidraw4/device/report_descriptor` (`0416:5021` input1).
    const HOST_MAXSUN_IF1_DESC: [u8; 27] = [
        0x05, 0x01, 0x09, 0x00, 0xa1, 0x01, 0x15, 0x00, 0x25, 0xff, 0x19, 0x01, 0x29, 0x08, 0x95,
        0x80, 0x75, 0x40, 0x81, 0x02, 0x19, 0x01, 0x29, 0x08, 0x91, 0x02, 0xc0,
    ];

    /// Exact 94-byte report descriptor captured read-only from host `/sys/class/hidraw/hidraw7/device/report_descriptor` (`1532:00c5` input0).
    const HOST_RAZER_IF0_DESC: [u8; 94] = [
        0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29,
        0x05, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02, 0x75, 0x01, 0x95, 0x0b,
        0x81, 0x03, 0x05, 0x0c, 0x0a, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01,
        0x81, 0x06, 0x05, 0x01, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81,
        0x06, 0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10, 0x95, 0x02,
        0x81, 0x06, 0xc0, 0x06, 0x00, 0xff, 0x09, 0x02, 0x15, 0x00, 0x25, 0x01, 0x75, 0x08, 0x95,
        0x5a, 0xb1, 0x01, 0xc0,
    ];

    fn make_temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "selandia-rgb-test-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_real_host_report_descriptors_accurately() {
        let ene = parse_report_descriptor(&HOST_ENE_MS_ARGB_DESC).unwrap();
        assert!(ene.uses_numbered_reports);
        assert_eq!(ene.collections.len(), 1);
        assert_eq!(ene.collections[0].usage_page, ENE_USAGE_PAGE);
        assert_eq!(ene.collections[0].usage, ENE_USAGE);
        let ene_in = ene.find_report(ENE_REPORT_ID, HidReportKind::Input).unwrap();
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
        let root = make_temp_dir("probe");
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
        assert!(devices[1].is_control_interface);
        assert_eq!(devices[1].interface_number, Some(1));
        assert_eq!(devices[2].driver, KnownDriver::RazerDeathAdderV3HyperSpeed);
        assert!(devices[2].is_control_interface);
        assert_eq!(devices[2].interface_number, Some(0));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ene_ms_argb_static_breath_off_brightness_and_direct_packets() {
        let color = RgbColor::from_hex("#ff8040").unwrap();
        assert_eq!(color.scale_brightness(100).unwrap(), RgbColor::new(255, 128, 64));
        assert_eq!(color.scale_brightness(50).unwrap(), RgbColor::new(128, 64, 32));
        assert_eq!(color.scale_brightness(0).unwrap(), RgbColor::OFF);
        assert!(color.scale_brightness(101).is_err());

        // Static mode at 50% brightness with 3 LEDs -> effect + color + commit.
        let (eff, pkts) = build_set_mode_packets(0, RgbMode::Static, color, 50, 3, true).unwrap();
        assert_eq!(eff, RgbColor::new(128, 64, 32));
        assert_eq!(pkts.len(), 3);
        assert_eq!(pkts[0].bytes[..6], [0xEC, 0x35, 0x00, 0x00, 0x00, 0x01]);
        assert_eq!(
            pkts[1].bytes[..14],
            [0xEC, 0x36, 0x00, 0x07, 0x00, 128, 64, 32, 128, 64, 32, 128, 64, 32]
        );
        assert_eq!(pkts[2].bytes[..3], [0xEC, 0x3F, 0x55]);

        // Off mode always zeroes color regardless of requested color/brightness.
        let (off_eff, off_pkts) =
            build_set_mode_packets(1, RgbMode::Off, color, 100, 1, true).unwrap();
        assert_eq!(off_eff, RgbColor::OFF);
        assert_eq!(off_pkts[0].bytes[2], 1);
        assert_eq!(off_pkts[0].bytes[5], 0x00);
        assert_eq!(off_pkts[1].bytes[5..8], [0, 0, 0]);

        // Direct streaming chunks cleanly across 20-LED boundary and applies on final packet.
        let strip = vec![RgbColor::new(0x10, 0x20, 0x30); 42];
        let direct = build_direct_packets(0x02, &strip).unwrap();
        assert_eq!(direct.len(), 3);
        assert_eq!(direct[0].bytes[2..5], [0x02, 0, 20]);
        assert_eq!(direct[1].bytes[2..5], [0x02, 20, 20]);
        assert_eq!(direct[2].bytes[2..5], [0x82, 40, 2]);
        assert_eq!(direct[2].bytes[5..11], [0x10, 0x20, 0x30, 0x10, 0x20, 0x30]);

        // Dry-run plan helper never touches hardware.
        let plan = plan_set_mode_dry_run(0, RgbMode::Breath, color, 75, 2, None).unwrap();
        assert!(plan.dry_run);
        assert_eq!(plan.packets.len(), 3);
        assert_eq!(plan.packets[0].len, ENE_PACKET_LEN);
    }

    #[test]
    fn theme_sync_reads_appearance_json_and_resolves_accent_and_secondary() {
        let dir = make_temp_dir("theme");
        let path = dir.join("appearance.json");
        fs::write(
            &path,
            r#"{"preset":"nyx_architectural","color_mode":"dark","eye_care":"standard"}"#,
        )
        .unwrap();

        let loaded = load_theme_colors_from_path(&path);
        let expected = resolve_theme_colors(
            Some("nyx_architectural"),
            ColorMode::Dark,
            EyeCareMode::Standard,
            Some(path.clone()),
        );
        assert_eq!(loaded, expected);
        assert_eq!(loaded.preset_id, "nyx_architectural");
        assert_ne!(loaded.accent, RgbColor::OFF);
        assert_ne!(loaded.secondary, RgbColor::OFF);

        let _ = fs::remove_dir_all(&dir);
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
        assert_eq!(parse_dpi(&parsed).unwrap(), DpiPair::new(1600, 2400).unwrap());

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

        // 2x Busy then Successful -> succeeds on 3rd get_feature_report!
        let mut mock = MockHidTransport::new("/dev/hidraw-mock-razer");
        mock.push_feature_reply(make_buf(RazerStatus::Busy, 0x00));
        mock.push_feature_reply(make_buf(RazerStatus::Busy, 0x00));
        mock.push_feature_reply(make_buf(RazerStatus::Successful, 0x08)); // 125 Hz
        let mut ctrl =
            RazerMouseController::new(&mut mock).with_timing(Duration::ZERO, Duration::ZERO, 5);
        assert_eq!(ctrl.get_polling_rate().unwrap(), PollingRate::Hz125);

        // Always Busy -> returns RgbError::RazerBusy { attempts: 3 }.
        let mut mock_busy = MockHidTransport::new("/dev/hidraw-mock-razer");
        for _ in 0..3 {
            mock_busy.push_feature_reply(make_buf(RazerStatus::Busy, 0x00));
        }
        let mut ctrl_busy = RazerMouseController::new(&mut mock_busy)
            .with_timing(Duration::ZERO, Duration::ZERO, 3);
        assert!(matches!(
            ctrl_busy.get_polling_rate(),
            Err(RgbError::RazerBusy { attempts: 3 })
        ));
    }

    #[test]
    fn razer_all_commands_and_bounds_validation() {
        // DPI stages encode/decode.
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

        // Invalid stages rejected.
        assert!(DpiStages::new(0, vec![DpiPair::uniform(800).unwrap()]).is_err());
        assert!(DpiStages::new(2, vec![DpiPair::uniform(800).unwrap()]).is_err());
        assert!(DpiStages::new(1, vec![]).is_err());

        // Polling rate wire codes.
        assert_eq!(cmd_set_polling_rate(PollingRate::Hz125).arguments[0], 0x08);
        assert_eq!(cmd_set_polling_rate(PollingRate::Hz500).arguments[0], 0x02);
        assert_eq!(cmd_set_polling_rate(PollingRate::Hz1000).arguments[0], 0x01);

        // Sleep timeout bounds.
        let sleep_req = cmd_set_idle_time(300).unwrap();
        assert_eq!(sleep_req.command_class, 0x07);
        assert_eq!(sleep_req.command_id, 0x03);
        assert_eq!(sleep_req.arguments[0..2], [0x01, 0x2C]);
        assert_eq!(parse_idle_time(&sleep_req).unwrap(), 300);
        assert!(cmd_set_idle_time(59).is_err());
        assert!(cmd_set_idle_time(901).is_err());

        // Low-battery threshold bounds.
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
}
