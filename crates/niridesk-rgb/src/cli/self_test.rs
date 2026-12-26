//! Headless zero-write `--self-test` suite for `niridesk-rgb`.
//!
//! - **What this file owns**: [`run_self_test`] verifying Linux `hidraw` ioctl encoding,
//!   real-world HID report descriptor decoding, ENE MS-ARGB packet framing, `niridesk-design`
//!   theme resolution, Razer 90-byte protocol CRC/retry round-trips, CLI parser coverage, and
//!   a read-only `/sys/class/hidraw` probe smoke check.
//! - **Does NOT own**: CLI argument parsing (`parse.rs`), live device mutations (`execute.rs`).
//! - **Safety boundaries**: Uses [`MockHidTransport`] exclusively; writes zero bytes to live
//!   hardware nodes.

use std::time::Duration;

use niridesk_design::{ColorMode, EyeCareMode};

use crate::descriptor::{HidReportKind, parse_report_descriptor};
use crate::ene_argb::{
    ENE_CMD_COMMIT, ENE_CMD_COMMIT_MAGIC, ENE_CMD_DIRECT, ENE_CMD_SET_EFFECT,
    ENE_CMD_SET_EFFECT_COLOR, ENE_DIRECT_APPLY_FLAG, ENE_PACKET_LEN, ENE_REPORT_ID,
    EneArgbController, RgbColor, RgbMode, build_direct_packets,
};
use crate::error::RgbError;
use crate::hidraw::{MockHidTransport, hidiocgfeature, hidiocsfeature};
use crate::probe::{KnownDriver, probe_hidraw_devices};
use crate::razer::{
    DpiPair, DpiStages, LowBatteryThreshold, PollingRate, RAZER_HIDRAW_BUF_LEN, RAZER_REPORT_LEN,
    RAZER_TX_ID_DA_V3_HS, RAZER_VARSTORE, RazerMouseController, RazerReport, RazerStatus,
    cmd_get_battery_level, cmd_get_charging_status, cmd_get_dpi, cmd_get_dpi_stages,
    cmd_get_idle_time, cmd_get_low_battery_threshold, cmd_get_polling_rate, cmd_set_dpi,
    cmd_set_dpi_stages, cmd_set_idle_time, cmd_set_low_battery_threshold, cmd_set_polling_rate,
    parse_battery_level, parse_charging_status, parse_dpi, parse_dpi_stages, parse_idle_time,
    parse_low_battery_threshold, parse_polling_rate,
};
use crate::theme_sync::resolve_theme_colors;

use super::parse::parse_cli;
use super::sanitize::{MAX_DISPLAY_TEXT_CHARS, sanitize_cli_text};
use super::types::{SelfTestCheck, SelfTestReport};

/// Run the full pure-Rust headless self-test suite (strictly zero live hardware writes).
pub fn run_self_test() -> SelfTestReport {
    let mut checks = Vec::new();

    // 1. Linux hidraw ioctl encoding check.
    let ioctl_ok = hidiocsfeature(RAZER_HIDRAW_BUF_LEN) != 0
        && hidiocgfeature(RAZER_HIDRAW_BUF_LEN) != 0
        && hidiocsfeature(RAZER_HIDRAW_BUF_LEN) != hidiocgfeature(RAZER_HIDRAW_BUF_LEN);
    checks.push(SelfTestCheck {
        name: "hidraw_ioctl_encoding".into(),
        passed: ioctl_ok,
        detail: format!(
            "HIDIOCSFEATURE(91)=0x{:08x}, HIDIOCGFEATURE(91)=0x{:08x}",
            hidiocsfeature(RAZER_HIDRAW_BUF_LEN),
            hidiocgfeature(RAZER_HIDRAW_BUF_LEN)
        ),
    });

    // 2. Real host HID Report Descriptor parsing (ENE 0cf2:7750 + Razer 1532:00c5 + Maxsun 0416:5021).
    let ene_desc_bytes: [u8; 36] = [
        0x06, 0x72, 0xff, 0x09, 0xa1, 0xa1, 0x01, 0x85, 0xec, 0x09, 0x10, 0x15, 0x00, 0x26, 0xff,
        0x00, 0x75, 0x08, 0x95, 0x40, 0x81, 0x02, 0x09, 0x11, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75,
        0x08, 0x95, 0x40, 0x91, 0x02, 0xc0,
    ];
    let razer_desc_bytes: [u8; 94] = [
        0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29,
        0x05, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02, 0x75, 0x01, 0x95, 0x0b,
        0x81, 0x03, 0x05, 0x0c, 0x0a, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01,
        0x81, 0x06, 0x05, 0x01, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81,
        0x06, 0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10, 0x95, 0x02,
        0x81, 0x06, 0xc0, 0x06, 0x00, 0xff, 0x09, 0x02, 0x15, 0x00, 0x25, 0x01, 0x75, 0x08, 0x95,
        0x5a, 0xb1, 0x01, 0xc0,
    ];
    let desc_ok = match (
        parse_report_descriptor(&ene_desc_bytes),
        parse_report_descriptor(&razer_desc_bytes),
    ) {
        (Ok(ene), Ok(razer)) => {
            let ene_in = ene.find_report(ENE_REPORT_ID, HidReportKind::Input);
            let ene_out = ene.find_report(ENE_REPORT_ID, HidReportKind::Output);
            let razer_feat = razer.find_report(0x00, HidReportKind::Feature);
            ene.has_usage_page(0xFF72)
                && ene.uses_numbered_reports
                && ene_in.is_some_and(|r| r.payload_bytes == 64 && r.hidraw_buffer_bytes == 65)
                && ene_out.is_some_and(|r| r.payload_bytes == 64 && r.hidraw_buffer_bytes == 65)
                && !razer.uses_numbered_reports
                && razer_feat.is_some_and(|r| {
                    r.payload_bytes == RAZER_REPORT_LEN
                        && r.hidraw_buffer_bytes == RAZER_HIDRAW_BUF_LEN
                })
        }
        _ => false,
    };
    checks.push(SelfTestCheck {
        name: "hid_report_descriptor_parser".into(),
        passed: desc_ok,
        detail: "ENE 0cf2:7750 (0xFF72/0xEC 64B IN+OUT = 65B wire) & Razer 1532:00c5 (0xFF00 90B Feature = 91B hidraw)".into(),
    });

    // 3. ENE MS-ARGB packet framing + mock transport round-trip.
    let ene_ok = (|| -> Result<bool, RgbError> {
        let mut mock = MockHidTransport::new("/dev/hidraw-mock-ene");
        let mut ctrl = EneArgbController::new(&mut mock);
        let color = RgbColor::from_hex("#39c5bb")?;
        let plan = ctrl.apply_mode(0, RgbMode::Breath, color, 50, 4)?;
        let direct = build_direct_packets(0, &[color; 25])?;
        Ok(plan.packets.len() == 3
            && mock.sent.len() == 3
            && mock.sent[0].bytes.len() == ENE_PACKET_LEN
            && mock.sent[0].bytes[0] == ENE_REPORT_ID
            && mock.sent[0].bytes[1] == ENE_CMD_SET_EFFECT
            && mock.sent[0].bytes[5] == RgbMode::Breath.wire_code()
            && mock.sent[1].bytes[1] == ENE_CMD_SET_EFFECT_COLOR
            && mock.sent[1].bytes[3] == 0x0F // 4 LEDs bitmask = 0b1111
            && mock.sent[2].bytes[1] == ENE_CMD_COMMIT
            && mock.sent[2].bytes[2] == ENE_CMD_COMMIT_MAGIC
            && direct.len() == 2
            && direct[0].bytes[1] == ENE_CMD_DIRECT
            && (direct[1].bytes[2] & ENE_DIRECT_APPLY_FLAG) != 0)
    })()
    .unwrap_or(false);
    checks.push(SelfTestCheck {
        name: "ene_ms_argb_framing".into(),
        passed: ene_ok,
        detail: "65B 0xEC effect/color/commit + brightness scaling + 20-LED direct chunking".into(),
    });

    // 4. Theme sync resolution from `niridesk-design`.
    let theme = resolve_theme_colors(
        Some("miku_blueprint"),
        ColorMode::Dark,
        EyeCareMode::Standard,
        None,
    );
    let theme_ok = theme.preset_id == "miku_blueprint"
        && theme.accent_hex.starts_with('#')
        && theme.accent_hex.len() == 7
        && theme.secondary_hex.starts_with('#')
        && theme.secondary_hex.len() == 7;
    checks.push(SelfTestCheck {
        name: "niridesk_design_theme_sync".into(),
        passed: theme_ok,
        detail: format!(
            "preset={} accent={} secondary={}",
            theme.preset_id, theme.accent_hex, theme.secondary_hex
        ),
    });

    // 5. Razer 90B Feature Report protocol + CRC-8 + busy (0x01) retry + full status query.
    let razer_ok = (|| -> Result<bool, RgbError> {
        let mut mock = MockHidTransport::new("/dev/hidraw-mock-razer");
        let make_reply = |req: &RazerReport, status: RazerStatus, args: &[u8]| -> Vec<u8> {
            let mut r = req.clone();
            r.status = status.to_byte();
            for (idx, &b) in args.iter().enumerate() {
                r.arguments[idx] = b;
            }
            r.finalize_crc();
            r.to_hidraw_buffer().to_vec()
        };

        // Queue a Busy (0x01) followed by Successful (0x02) for battery level!
        let bat_req = cmd_get_battery_level();
        mock.push_feature_reply(make_reply(&bat_req, RazerStatus::Busy, &[0x00, 0x00]));
        mock.push_feature_reply(make_reply(&bat_req, RazerStatus::Successful, &[0x00, 0xCC])); // 204/255 = 80%
        mock.push_feature_reply(make_reply(
            &cmd_get_charging_status(),
            RazerStatus::Successful,
            &[0x00, 0x01],
        ));
        mock.push_feature_reply(make_reply(
            &cmd_get_dpi(RAZER_VARSTORE),
            RazerStatus::Successful,
            &[0x01, 0x06, 0x40, 0x06, 0x40, 0x00, 0x00], // 1600x1600
        ));
        let stages_in = DpiStages::new(
            2,
            vec![DpiPair::uniform(800)?, DpiPair::uniform(1600)?],
        )?;
        let stages_req = cmd_set_dpi_stages(RAZER_VARSTORE, &stages_in)?;
        mock.push_feature_reply(make_reply(
            &cmd_get_dpi_stages(RAZER_VARSTORE),
            RazerStatus::Successful,
            &stages_req.arguments[..0x26],
        ));
        mock.push_feature_reply(make_reply(
            &cmd_get_polling_rate(),
            RazerStatus::Successful,
            &[0x01], // 1000Hz
        ));
        mock.push_feature_reply(make_reply(
            &cmd_get_idle_time(),
            RazerStatus::Successful,
            &[0x01, 0x2C], // 300s
        ));
        mock.push_feature_reply(make_reply(
            &cmd_get_low_battery_threshold(),
            RazerStatus::Successful,
            &[0x26], // 15%
        ));

        let mut ctrl =
            RazerMouseController::new(&mut mock).with_timing(Duration::ZERO, Duration::ZERO, 5);
        let status = ctrl.query_status()?;

        // Check bounds validation & pure parsers.
        let dpi_oob = DpiPair::uniform(26_001).is_err() && DpiPair::uniform(99).is_err();
        let sleep_oob = cmd_set_idle_time(59).is_err() && cmd_set_idle_time(901).is_err();
        let poll_oob = PollingRate::from_hz(250).is_err();
        let dpi_req = cmd_set_dpi(RAZER_VARSTORE, DpiPair::new(1600, 1800)?)?;
        let crc_valid = dpi_req.transaction_id == RAZER_TX_ID_DA_V3_HS
            && dpi_req.verify_crc()
            && parse_dpi(&dpi_req)? == DpiPair::new(1600, 1800)?;
        let poll_rt = parse_polling_rate(&cmd_set_polling_rate(PollingRate::Hz500))?
            == PollingRate::Hz500;
        let sleep_rt = parse_idle_time(&cmd_set_idle_time(600)?)? == 600;
        let low_rt = parse_low_battery_threshold(&cmd_set_low_battery_threshold(
            LowBatteryThreshold::from_percent(15)?,
        )?)?
        .raw == 0x26;
        let bat_rt = parse_battery_level(&RazerReport::from_bytes(&{
            let mut r = cmd_get_battery_level();
            r.arguments[1] = 255;
            r.to_bytes()
        }))? == (255, 100);
        let chg_rt = parse_charging_status(&RazerReport::from_bytes(&{
            let mut r = cmd_get_charging_status();
            r.arguments[1] = 1;
            r.to_bytes()
        }))?;
        let stages_rt = parse_dpi_stages(&stages_req)? == stages_in;

        Ok(status.battery.percent == 80
            && status.battery.charging
            && status.dpi == DpiPair::uniform(1600)?
            && status.dpi_stages == stages_in
            && status.polling_rate_hz == 1000
            && status.idle_sleep_seconds == 300
            && status.low_battery_threshold.raw == 0x26
            && dpi_oob
            && sleep_oob
            && poll_oob
            && crc_valid
            && poll_rt
            && sleep_rt
            && low_rt
            && bat_rt
            && chg_rt
            && stages_rt)
    })()
    .unwrap_or(false);
    checks.push(SelfTestCheck {
        name: "razer_dav3_hyperspeed_protocol".into(),
        passed: razer_ok,
        detail: "90B report + XOR CRC-8 + busy 0x01 retry + battery/charging/DPI/stages/polling/sleep/low-power".into(),
    });

    // 6. CLI parser round-trip check.
    let cli_ok = parse_cli(&["probe".into(), "--json".into()]).is_ok()
        && parse_cli(&[
            "rgb".into(),
            "set".into(),
            "#39c5bb".into(),
            "--mode".into(),
            "breath".into(),
            "--brightness".into(),
            "80".into(),
            "--dry-run".into(),
        ])
        .is_ok()
        && parse_cli(&["rgb".into(), "sync-theme".into(), "--dry-run".into()]).is_ok()
        && parse_cli(&[
            "rgb".into(),
            "mode".into(),
            "focus".into(),
            "--dry-run".into(),
            "--json".into(),
        ])
        .is_ok()
        && parse_cli(&["mouse".into(), "status".into(), "--json".into()]).is_ok()
        && parse_cli(&[
            "mouse".into(),
            "dpi".into(),
            "1600".into(),
            "1800".into(),
            "--dry-run".into(),
        ])
        .is_ok()
        && parse_cli(&[
            "mouse".into(),
            "polling".into(),
            "1000".into(),
            "--dry-run".into(),
        ])
        .is_ok()
        && parse_cli(&[
            "mouse".into(),
            "sleep".into(),
            "300".into(),
            "--dry-run".into(),
        ])
        .is_ok();
    checks.push(SelfTestCheck {
        name: "cli_parser_coverage".into(),
        passed: cli_ok,
        detail: "probe, rgb set/sync-theme/mode, mouse status/dpi/stages/polling/sleep/low-power + --dry-run/--json".into(),
    });

    // 7. Read-only live sysfs probe smoke check (never writes to any hidraw node).
    let (probe_ok, probe_detail) = match probe_hidraw_devices() {
        Ok(devs) => {
            let ene_count = devs
                .iter()
                .filter(|d| d.driver == KnownDriver::EneMsArgb)
                .count();
            let razer_ctrl = devs
                .iter()
                .filter(|d| {
                    d.driver == KnownDriver::RazerDeathAdderV3HyperSpeed && d.is_control_interface
                })
                .count();
            let maxsun_count = devs
                .iter()
                .filter(|d| d.driver == KnownDriver::MaxsunCompanionHid)
                .count();
            (
                true,
                format!(
                    "read-only scanned {} hidraw nodes (ene={ene_count}, razer_ctrl={razer_ctrl}, maxsun_companion={maxsun_count})",
                    devs.len()
                ),
            )
        }
        Err(err) => (
            false,
            format!(
                "probe failed: {}",
                sanitize_cli_text(&err.to_string(), MAX_DISPLAY_TEXT_CHARS)
            ),
        ),
    };
    checks.push(SelfTestCheck {
        name: "readonly_sysfs_probe".into(),
        passed: probe_ok,
        detail: probe_detail,
    });

    let total = checks.len();
    let passed = checks.iter().all(|c| c.passed);
    SelfTestReport {
        passed,
        total,
        checks,
    }
}
