//! Unit tests for the `niridesk-rgb` CLI command dispatcher and human formatters.
//!
//! - **What this file owns**: Pure in-memory verification of `execute_cli` stateless/dry-run
//!   paths and every formatter in `format.rs` (`probe`, ENE plans, theme sync, desktop mode,
//!   mouse status/write previews, and self-test summary).
//! - **Does NOT own**: Live `/dev/hidraw*` hardware I/O or parser tests (`cli/parse/tests.rs`).
//! - **Safety boundaries**: Zero hardware writes and zero live device opens; all mutating
//!   commands exercised here run strictly with `dry_run: true`.

use std::path::PathBuf;

use niridesk_design::{ColorMode, EyeCareMode};

use crate::descriptor::{HidReportKind, HidReportSummary, ParsedReportDescriptor};
use crate::ene_argb::{RgbColor, RgbMode, plan_set_mode_dry_run};
use crate::probe::{AccessStatus, DevicePermissions, HidrawDeviceInfo, KnownDriver};
use crate::razer::{
    BatteryStatus, DpiPair, DpiStages, LowBatteryThreshold, MouseStatus, PollingRate,
    RAZER_VARSTORE, cmd_set_dpi,
};
use crate::theme_sync::{DesktopLightingMode, resolve_theme_colors};

use super::super::types::{
    CliCommand, DesktopModeOutput, HELP_TEXT, MouseWriteOutput, SelfTestCheck, SelfTestReport,
    ThemeSyncOutput,
};
use super::execute_cli;
use super::format::{
    format_desktop_mode_human, format_ene_plan_human, format_mouse_status_human,
    format_mouse_write_human, format_probe_human, format_self_test_human, format_theme_sync_human,
};

fn sample_hidraw_info(
    dev_path: &str,
    status: AccessStatus,
    has_posix_acl: bool,
    with_descriptor: bool,
) -> HidrawDeviceInfo {
    HidrawDeviceInfo {
        hidraw_name: "hidraw5".into(),
        dev_path: PathBuf::from(dev_path),
        sysfs_path: PathBuf::from("/sys/class/hidraw/hidraw5"),
        bus_type: 0x0003,
        vendor_id: 0x0cf2,
        product_id: 0x7750,
        vid_pid: "0cf2:7750".into(),
        kernel_driver: Some("hid-generic".into()),
        hid_name: with_descriptor.then(|| "ENE MS-ARGB".into()),
        hid_phys: None,
        hid_uniq: None,
        modalias: None,
        usb_manufacturer: None,
        usb_product: None,
        interface_number: with_descriptor.then_some(0),
        interface_class: None,
        interface_subclass: None,
        interface_protocol: None,
        permissions: DevicePermissions {
            mode_octal: Some("0660".into()),
            has_posix_acl,
            readable: true,
            writable: matches!(status, AccessStatus::ReadWrite),
            status,
        },
        ioctl_info: None,
        report_descriptor: with_descriptor.then(|| ParsedReportDescriptor {
            raw_len: 32,
            raw_hex: "06 72 ff".into(),
            uses_numbered_reports: true,
            collections: Vec::new(),
            reports: vec![HidReportSummary {
                report_id: 0xec,
                numbered: true,
                kind: HidReportKind::Output,
                bit_length: 512,
                payload_bytes: 64,
                hidraw_buffer_bytes: 65,
                usage_pages: vec![0xff72],
                usages: vec![0x00a1],
            }],
        }),
        driver: KnownDriver::EneMsArgb,
        is_control_interface: with_descriptor,
        notes: with_descriptor.then(|| "verified test descriptor".into()),
    }
}

#[test]
fn stateless_commands_and_self_test_dispatch() {
    assert_eq!(execute_cli(CliCommand::Help).unwrap(), HELP_TEXT);
    assert_eq!(
        execute_cli(CliCommand::Version).unwrap(),
        format!("niridesk-rgb {}", env!("CARGO_PKG_VERSION"))
    );

    let human = execute_cli(CliCommand::SelfTest { json: false }).unwrap();
    assert!(human.contains("Self-test summary:"));
    assert!(human.contains("0 bytes written to live hardware"));

    let json = execute_cli(CliCommand::SelfTest { json: true }).unwrap();
    let report: SelfTestReport = serde_json::from_str(&json).unwrap();
    assert!(report.passed);
    assert_eq!(report.total, report.checks.len());
}

#[test]
fn format_probe_human_covers_empty_and_all_access_states() {
    assert_eq!(
        format_probe_human(&[]),
        "No /sys/class/hidraw devices found."
    );

    let devices = vec![
        sample_hidraw_info("/dev/hidraw5", AccessStatus::ReadWrite, true, true),
        sample_hidraw_info("/dev/hidraw6", AccessStatus::ReadOnly, false, false),
        sample_hidraw_info(
            "/dev/hidraw7",
            AccessStatus::RootOnlyNeedsUdev,
            false,
            false,
        ),
        sample_hidraw_info("/dev/hidraw8", AccessStatus::MissingNode, false, false),
    ];
    let text = format_probe_human(&devices);
    assert!(text.contains("/dev/hidraw5  0cf2:7750  if0  driver=ene_ms_argb [CONTROL]  access=rw+uaccess  name=\"ENE MS-ARGB\""));
    assert!(text.contains("desc=32B numbered=true reports=[id=0xec OUT:64B]"));
    assert!(text.contains("note: verified test descriptor"));
    assert!(text.contains("/dev/hidraw6  0cf2:7750  if?  driver=ene_ms_argb  access=ro  name=\"Unknown HID\""));
    assert!(text.contains("access=root-only (needs udev uaccess)"));
    assert!(text.contains("access=missing"));
}

#[test]
fn format_ene_theme_and_desktop_mode_human_outputs() {
    let theme = resolve_theme_colors(
        Some("miku_blueprint"),
        ColorMode::Dark,
        EyeCareMode::Standard,
        None,
    );
    let mut plan0 =
        plan_set_mode_dry_run(0, RgbMode::Static, theme.accent, 80, 1, None).unwrap();
    let dry_text = format_ene_plan_human(&plan0);
    assert!(dry_text.contains("[DRY-RUN] ENE MS-ARGB channel=0 mode=static"));
    assert!(dry_text.contains("Device: <not detected>"));
    assert!(dry_text.contains("Packet #1:"));

    plan0.dry_run = false;
    plan0.device_path = Some(PathBuf::from("/dev/hidraw5"));
    let live_text = format_ene_plan_human(&plan0);
    assert!(!live_text.contains("[DRY-RUN]"));
    assert!(live_text.contains("Device: /dev/hidraw5"));

    let plan1 =
        plan_set_mode_dry_run(1, RgbMode::Static, theme.secondary, 80, 1, None).unwrap();
    let sync = ThemeSyncOutput {
        theme: theme.clone(),
        plans: vec![plan0.clone(), plan1],
    };
    let sync_text = format_theme_sync_human(&sync);
    assert!(sync_text.contains("Theme Sync: preset=miku_blueprint"));
    assert!(sync_text.contains("channel=0"));
    assert!(sync_text.contains("channel=1"));

    let lighting = DesktopLightingMode::Focus.lighting_preset(&theme);
    let applied_out = DesktopModeOutput {
        desktop_mode: DesktopLightingMode::Focus,
        lighting: lighting.clone(),
        theme: theme.clone(),
        applied: true,
        skipped_reason: None,
        plan: plan0.clone(),
    };
    assert!(format_desktop_mode_human(&applied_out).contains("[applied]"));

    let skipped_out = DesktopModeOutput {
        desktop_mode: DesktopLightingMode::Focus,
        lighting,
        theme,
        applied: false,
        skipped_reason: None,
        plan: plan0,
    };
    assert!(format_desktop_mode_human(&skipped_out).contains("[skipped]"));
}

#[test]
fn format_mouse_status_write_and_self_test_helpers() {
    let status = MouseStatus {
        device_path: PathBuf::from("/dev/hidraw2"),
        model: "Razer DeathAdder V3 HyperSpeed".into(),
        battery: BatteryStatus {
            raw_level: 209,
            percent: 82,
            charging: true,
        },
        dpi: DpiPair::uniform(1600).unwrap(),
        dpi_stages: DpiStages::new(
            2,
            vec![
                DpiPair::uniform(800).unwrap(),
                DpiPair::new(1600, 1200).unwrap(),
            ],
        )
        .unwrap(),
        polling_rate_hz: 1000,
        idle_sleep_seconds: 300,
        low_battery_threshold: LowBatteryThreshold::from_raw(0x19),
    };
    let status_text = format_mouse_status_human(&status);
    assert!(status_text.contains("Battery:    82% (raw 209/255, charging)"));
    assert!(status_text.contains("DPI:        1600 x 1600"));
    assert!(status_text.contains("DPI Stages: active #2 of 2 (800x800, 1600x1200)"));
    assert!(status_text.contains("Polling:    1000 Hz"));
    assert!(status_text.contains("Sleep:      300 s"));
    assert!(status_text.contains("Low-Power:  10% (raw 0x19)"));

    let req = cmd_set_dpi(RAZER_VARSTORE, DpiPair::uniform(1600).unwrap()).unwrap();
    let dry_write = MouseWriteOutput {
        action: "dpi".into(),
        dry_run: true,
        device_path: None,
        summary: "Set Razer DPI to 1600x1600 (VARSTORE)".into(),
        report: req.preview("Set Razer DPI to 1600x1600 (VARSTORE)"),
    };
    let dry_write_text = format_mouse_write_human(&dry_write);
    assert!(dry_write_text.contains("[DRY-RUN] Set Razer DPI to 1600x1600 (VARSTORE)"));
    assert!(dry_write_text.contains("Device: <not detected>"));

    let live_write = MouseWriteOutput {
        dry_run: false,
        device_path: Some(PathBuf::from("/dev/hidraw2")),
        ..dry_write
    };
    let live_write_text = format_mouse_write_human(&live_write);
    assert!(!live_write_text.contains("[DRY-RUN]"));
    assert!(live_write_text.contains("Device: /dev/hidraw2"));

    let report = SelfTestReport {
        passed: false,
        total: 2,
        checks: vec![
            SelfTestCheck {
                name: "ok_check".into(),
                passed: true,
                detail: "fine".into(),
            },
            SelfTestCheck {
                name: "bad_check".into(),
                passed: false,
                detail: "mismatch".into(),
            },
        ],
    };
    let self_test_text = format_self_test_human(&report);
    assert!(self_test_text.contains("[PASS] ok_check: fine"));
    assert!(self_test_text.contains("[FAIL] bad_check: mismatch"));
    assert!(self_test_text.contains("Self-test summary: 1/2 checks passed"));
}

#[test]
fn mouse_dry_run_commands_emit_expected_actions() {
    let stages = DpiStages::new(1, vec![DpiPair::uniform(800).unwrap()]).unwrap();
    let cases = vec![
        (
            "stages",
            CliCommand::MouseStages {
                stages,
                dry_run: true,
                json: true,
            },
        ),
        (
            "polling",
            CliCommand::MousePolling {
                rate: PollingRate::Hz1000,
                dry_run: true,
                json: true,
            },
        ),
        (
            "sleep",
            CliCommand::MouseSleep {
                seconds: 300,
                dry_run: true,
                json: true,
            },
        ),
        (
            "low-power",
            CliCommand::MouseLowPower {
                threshold: LowBatteryThreshold::from_percent(15).unwrap(),
                dry_run: true,
                json: true,
            },
        ),
    ];

    for (expected_action, cmd) in cases {
        let out = execute_cli(cmd).unwrap();
        let parsed: MouseWriteOutput = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed.action, expected_action);
        assert!(parsed.dry_run);
    }

    let rgb_human = execute_cli(CliCommand::RgbSet {
        color: RgbColor::new(0x39, 0xc5, 0xbb),
        mode: RgbMode::Static,
        brightness: 50,
        channel: 0,
        led_count: 1,
        dry_run: true,
        json: false,
    })
    .unwrap();
    assert!(rgb_human.contains("[DRY-RUN] ENE MS-ARGB"));
}

#[test]
fn human_formatters_strip_canonical_bidi_ansi_and_control_chars() {
    let bidi_all = crate::sanitize::BIDI_ALL_17;
    let dirty = format!("ENE\x1b[31m{bidi_all}\nARGB\x00");

    let mut dev = sample_hidraw_info("/dev/hidraw5", AccessStatus::ReadWrite, true, true);
    dev.hid_name = Some(dirty.clone());
    dev.notes = Some(dirty.clone());
    let probe_text = format_probe_human(&[dev]);
    assert!(probe_text.contains("name=\"ENE ARGB\""));
    assert!(probe_text.contains("note: ENE ARGB"));
    assert!(!probe_text.contains('\u{202E}') && !probe_text.contains('\x1b'));

    let report = SelfTestReport {
        passed: false,
        total: 1,
        checks: vec![SelfTestCheck {
            name: dirty.clone(),
            passed: false,
            detail: dirty,
        }],
    };
    let st_text = format_self_test_human(&report);
    assert!(st_text.contains("[FAIL] ENE ARGB: ENE ARGB"));
    assert!(!st_text.contains('\u{202E}') && !st_text.contains('\x1b'));
}

const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_control_chars() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for code in 0x00_u32..=0x1F {
        out.push(char::from_u32(code).expect("valid C0 scalar"));
    }
    out.push('\u{007F}');
    for code in 0x80_u32..=0x9F {
        out.push(char::from_u32(code).expect("valid C1 scalar"));
    }
    out
}

#[test]
fn sanitize_cli_text_strips_17_bidi_65_controls_18_ws_ansi_and_caps_len() {
    use super::super::sanitize::{MAX_DISPLAY_TEXT_CHARS, sanitize_cli_text};
    use crate::sanitize::{BIDI_ALL_17, is_bidi_or_invisible_format};

    assert_eq!(BIDI_ALL_17.chars().count(), 17);
    for ch in BIDI_ALL_17.chars() {
        assert!(is_bidi_or_invisible_format(ch));
        assert_eq!(sanitize_cli_text(&ch.to_string(), 64), "");
        assert_eq!(sanitize_cli_text(&format!("a{ch}b"), 64), "ab");
    }

    let controls = all_65_control_chars();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        assert!(ch.is_control(), "U+{:04X}", ch as u32);
        assert_eq!(sanitize_cli_text(&ch.to_string(), 64), "");
        let between = sanitize_cli_text(&format!("a{ch}b"), 64);
        if ch.is_whitespace() {
            assert_eq!(between, "a b", "U+{:04X}", ch as u32);
        } else {
            assert_eq!(between, "ab", "U+{:04X}", ch as u32);
        }
    }

    assert_eq!(ALL_18_NON_CONTROL_UNICODE_WS.len(), 18);
    for ch in ALL_18_NON_CONTROL_UNICODE_WS {
        assert!(ch.is_whitespace() && !ch.is_control(), "U+{:04X}", ch as u32);
        assert_eq!(sanitize_cli_text(&ch.to_string(), 64), "");
        assert_eq!(
            sanitize_cli_text(&format!("{ch}a{ch} {ch}b{ch}"), 64),
            "a b",
            "U+{:04X}",
            ch as u32
        );
    }

    // ANSI CSI stripping (SGR, multi-param, private mode, unterminated, bare ESC).
    assert_eq!(sanitize_cli_text("\x1b[38;5;196mhot\x1b[0m", 64), "hot");
    assert_eq!(sanitize_cli_text("\x1b[?25lhide\x1b[2J!", 64), "hide!");
    assert_eq!(sanitize_cli_text("pre\x1b[31", 64), "pre");
    assert_eq!(sanitize_cli_text("a\x1bb", 64), "ab");
    // NOTE: sanitize_cli_text only parses CSI (`ESC [`), so OSC (`ESC ]`) strips ESC
    // and leaves printable payload bytes (`]0;title`) in output.
    assert_eq!(sanitize_cli_text("\x1b]0;title\x07ok", 64), "]0;titleok");

    // Exact max_chars boundaries: zero, pending space at cap, and 512-char cap.
    assert_eq!(sanitize_cli_text("hello", 0), "");
    assert_eq!(sanitize_cli_text("a b", 1), "a");
    assert_eq!(sanitize_cli_text("ab c", 3), "ab");
    assert_eq!(sanitize_cli_text("ab c", 4), "ab c");
    let over_ascii = "x".repeat(MAX_DISPLAY_TEXT_CHARS + 50);
    assert_eq!(
        sanitize_cli_text(&over_ascii, MAX_DISPLAY_TEXT_CHARS)
            .chars()
            .count(),
        MAX_DISPLAY_TEXT_CHARS
    );
    let over_utf8 = "中".repeat(MAX_DISPLAY_TEXT_CHARS + 10);
    let capped_utf8 = sanitize_cli_text(&over_utf8, MAX_DISPLAY_TEXT_CHARS);
    assert_eq!(capped_utf8.chars().count(), MAX_DISPLAY_TEXT_CHARS);
    assert!(capped_utf8.chars().all(|c| c == '中'));
}

#[test]
fn is_bounded_ascii_uint_rejects_signs_non_ascii_and_overflow_lengths() {
    use super::super::sanitize::is_bounded_ascii_uint;

    assert!(is_bounded_ascii_uint("0"));
    assert!(is_bounded_ascii_uint("9999999999"));
    for bad in [
        "",
        "10000000000",
        "+1",
        "-1",
        " 1",
        "1 ",
        "1a",
        "١",
        "１",
        "1\u{200B}2",
    ] {
        assert!(!is_bounded_ascii_uint(bad), "unexpected accept for {bad:?}");
    }
}

#[test]
fn format_probe_human_covers_rw_no_acl_usb_product_fallback_and_report_kinds() {
    let mk_report = |report_id, kind, bit_length, payload_bytes, usage| HidReportSummary {
        report_id,
        numbered: false,
        kind,
        bit_length,
        payload_bytes,
        hidraw_buffer_bytes: payload_bytes,
        usage_pages: vec![0xff00],
        usages: vec![usage],
    };
    let mut rw_no_acl = sample_hidraw_info("/dev/hidraw9", AccessStatus::ReadWrite, false, false);
    rw_no_acl.hid_name = None;
    rw_no_acl.usb_product = Some("USB Fallback\u{202E}Product".into());
    rw_no_acl.report_descriptor = Some(ParsedReportDescriptor {
        raw_len: 12,
        raw_hex: "06 00 ff".into(),
        uses_numbered_reports: false,
        collections: Vec::new(),
        reports: vec![
            mk_report(0x01, HidReportKind::Input, 64, 8, 0x01),
            mk_report(0x02, HidReportKind::Output, 128, 16, 0x02),
            mk_report(0x03, HidReportKind::Feature, 256, 32, 0x03),
        ],
    });
    let text = format_probe_human(&[rw_no_acl]);
    assert!(text.contains("access=rw  name=\"USB FallbackProduct\""));
    assert!(!text.contains("[CONTROL]"));
    assert!(text.contains("reports=[id=0x01 IN:8B, id=0x02 OUT:16B, id=0x03 FEAT:32B]"));

    // NOTE: format_probe_human uses `hid_name.or(usb_product)` without skipping empty `hid_name`.
    let mut empty_name = sample_hidraw_info("/dev/hidraw10", AccessStatus::ReadOnly, false, false);
    empty_name.hid_name = Some(String::new());
    empty_name.usb_product = Some("ShouldNotFallback".into());
    empty_name.report_descriptor = Some(ParsedReportDescriptor {
        raw_len: 0,
        raw_hex: String::new(),
        uses_numbered_reports: false,
        collections: Vec::new(),
        reports: Vec::new(),
    });
    let empty_text = format_probe_human(&[empty_name]);
    assert!(empty_text.contains("name=\"\""));
    assert!(empty_text.contains("reports=[]"));
}

#[test]
fn format_ene_theme_and_desktop_mode_edge_cases() {
    let mut theme = resolve_theme_colors(
        Some("miku_blueprint"),
        ColorMode::Light,
        EyeCareMode::Standard,
        None,
    );
    theme.preset_id = "bad\x1b[31m\u{202E}preset".into();
    theme.label_en = "Blue\u{3000}Print".into();
    theme.label_zh = "初音\u{200B}蓝图".into();

    let mut plan = plan_set_mode_dry_run(0, RgbMode::Static, theme.accent, 0, 1, None).unwrap();
    plan.packets.clear();
    plan.device_path = Some(PathBuf::from("/dev/hidraw\x1b[31m5\u{202E}"));
    let plan_text = format_ene_plan_human(&plan);
    assert!(plan_text.contains("Device: /dev/hidraw5") && !plan_text.contains("Packet #"));

    let sync = ThemeSyncOutput { theme: theme.clone(), plans: Vec::new() };
    assert!(format_theme_sync_human(&sync)
        .contains("Theme Sync: preset=badpreset (Blue Print / 初音蓝图) mode=light"));

    let lighting = DesktopLightingMode::Focus.lighting_preset(&theme);
    let skipped = DesktopModeOutput {
        desktop_mode: DesktopLightingMode::Focus,
        lighting: lighting.clone(),
        theme: theme.clone(),
        applied: false,
        skipped_reason: Some("no\x1b[33m\u{2066}\ndev".into()),
        plan: plan.clone(),
    };
    assert!(format_desktop_mode_human(&skipped).contains("[skipped (no dev)]"));

    // `applied = true` takes precedence even when `skipped_reason` is populated.
    let applied_wins = DesktopModeOutput {
        desktop_mode: DesktopLightingMode::Focus,
        lighting,
        theme,
        applied: true,
        skipped_reason: Some("ignored".into()),
        plan,
    };
    let applied_text = format_desktop_mode_human(&applied_wins);
    assert!(applied_text.contains("[applied]") && !applied_text.contains("ignored"));
}

#[test]
fn format_mouse_and_self_test_edge_cases() {
    let status = MouseStatus {
        device_path: PathBuf::from("/dev/hidraw\x1b[31m2\u{202E}"),
        model: "Razer DeathAdder V3 HyperSpeed".into(),
        battery: BatteryStatus { raw_level: 0, percent: 0, charging: false },
        dpi: DpiPair::uniform(400).unwrap(),
        dpi_stages: DpiStages::new(1, vec![DpiPair::uniform(400).unwrap()]).unwrap(),
        polling_rate_hz: 125,
        idle_sleep_seconds: 60,
        low_battery_threshold: LowBatteryThreshold::from_raw(0x0D),
    };
    let status_text = format_mouse_status_human(&status);
    assert!(status_text.contains("(/dev/hidraw2)"));
    assert!(status_text.contains("Battery:    0% (raw 0/255, discharging)"));

    let req = cmd_set_dpi(RAZER_VARSTORE, DpiPair::uniform(800).unwrap()).unwrap();
    let mut preview = req.preview("summary");
    preview.args_hex = "01\x1b[31m\u{202E}02".into();
    preview.report_hex = "aa\x00bb".into();
    let write_out = MouseWriteOutput {
        action: "dpi".into(),
        dry_run: true,
        device_path: None,
        summary: "Set\u{200B}\nDPI\x1b[32m!".into(),
        report: preview,
    };
    let write_text = format_mouse_write_human(&write_out);
    assert!(write_text.contains("[DRY-RUN] Set DPI!"));
    assert!(write_text.contains("Args:   0102") && write_text.contains("Wire90: aabb"));

    let empty = SelfTestReport { passed: true, total: 0, checks: Vec::new() };
    assert_eq!(
        format_self_test_human(&empty),
        "Self-test summary: 0/0 checks passed (0 bytes written to live hardware)"
    );
}

#[test]
fn execute_cli_dry_run_matrix_and_error_boundaries() {
    let rgb_json = execute_cli(CliCommand::RgbSet {
        color: RgbColor::new(0x00, 0xff, 0x7f), mode: RgbMode::Breath,
        brightness: 0, channel: 7, led_count: 16, dry_run: true, json: true,
    }).unwrap();
    let rgb_val: serde_json::Value = serde_json::from_str(&rgb_json).unwrap();
    assert_eq!((&rgb_val["dry_run"], &rgb_val["channel"], &rgb_val["led_count"]),
        (&serde_json::json!(true), &serde_json::json!(7), &serde_json::json!(16)));

    for (brightness, channel, led_count) in [(101, 0, 1), (50, 0, 0), (50, 0, 17)] {
        assert!(execute_cli(CliCommand::RgbSet {
            color: RgbColor::new(1, 2, 3), mode: RgbMode::Static,
            brightness, channel, led_count, dry_run: true, json: false,
        }).is_err());
    }
    // NOTE: HELP_TEXT advertises `--channel 0..7`, but `execute_rgb_set` / `plan_set_mode_dry_run`
    // (`ene_argb/effects.rs`) do not validate `channel <= 7` — only CLI `parse` enforces it.
    assert!(execute_cli(CliCommand::RgbSet {
        color: RgbColor::new(1, 2, 3), mode: RgbMode::Static,
        brightness: 50, channel: 8, led_count: 1, dry_run: true, json: false,
    }).is_ok());

    let single_json = execute_cli(CliCommand::RgbSyncTheme {
        mode: RgbMode::Static, brightness: 100, preset: Some("miku_blueprint".into()),
        include_secondary: false, dry_run: true, json: true,
    }).unwrap();
    assert_eq!(serde_json::from_str::<ThemeSyncOutput>(&single_json).unwrap().plans.len(), 1);

    let dual_human = execute_cli(CliCommand::RgbSyncTheme {
        mode: RgbMode::Breath, brightness: 50, preset: Some("miku_blueprint".into()),
        include_secondary: true, dry_run: true, json: false,
    }).unwrap();
    assert!(dual_human.contains("channel=0") && dual_human.contains("channel=1"));

    let mode_json = execute_cli(CliCommand::RgbModePreset {
        desktop_mode: DesktopLightingMode::Eco, channel: 0, led_count: 1,
        preset: Some("miku_blueprint".into()), dry_run: true, json: true,
    }).unwrap();
    let mode_out: DesktopModeOutput = serde_json::from_str(&mode_json).unwrap();
    assert!(!mode_out.applied && mode_out.skipped_reason.as_deref() == Some("dry-run"));

    let mode_human = execute_cli(CliCommand::RgbModePreset {
        desktop_mode: DesktopLightingMode::Off, channel: 0, led_count: 1,
        preset: Some("miku_blueprint".into()), dry_run: true, json: false,
    }).unwrap();
    assert!(mode_human.contains("[skipped (dry-run)]"));

    let dpi_out: MouseWriteOutput = serde_json::from_str(&execute_cli(CliCommand::MouseDpi {
        dpi: DpiPair::uniform(1600).unwrap(), dry_run: true, json: true,
    }).unwrap()).unwrap();
    assert!(dpi_out.action == "dpi" && dpi_out.dry_run);

    let polling_human = execute_cli(CliCommand::MousePolling {
        rate: PollingRate::Hz125, dry_run: true, json: false,
    }).unwrap();
    assert!(polling_human.contains("[DRY-RUN] Set Razer polling rate to 125 Hz"));
    assert!(execute_cli(CliCommand::MouseSleep { seconds: 0, dry_run: true, json: false }).is_err());
}
