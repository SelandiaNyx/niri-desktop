//! Unit tests for the `niridesk-rgb` CLI argument parser submodules.
//!
//! - **What this file owns**: Deep verification of top-level dispatch, `rgb` flag/bounds
//!   parsing, `mouse` subcommand parsing, exact error contracts, integer token limits, and
//!   end-to-end Bidi(17)/control(65)/Unicode-ws(18)/ANSI sanitization across `parse/{mod,rgb,mouse}.rs`.
//! - **Does NOT own**: Live device probing, `execute.rs` integration tests, or HID I/O.
//! - **Safety boundaries**: Pure in-memory parsing only; never opens `/dev/hidraw*`.

use crate::ene_argb::{RgbColor, RgbMode};
use crate::error::RgbError;
use crate::razer::{DpiPair, PollingRate};
use crate::sanitize::BIDI_ALL_17;
use crate::theme_sync::DesktopLightingMode;

use super::super::sanitize::MAX_CLI_ERR_ECHO_CHARS;
use super::super::types::CliCommand;
use super::parse_cli;

/// All 18 non-ASCII, non-C1 Unicode `White_Space` scalars (U+0085 belongs to C1 controls).
const NON_ASCII_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

fn all_65_controls() -> Vec<char> {
    (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
        .filter_map(char::from_u32)
        .collect()
}

fn assert_no_bidi_or_controls(msg: &str) {
    for ch in msg.chars() {
        assert!(!ch.is_control(), "control char {ch:?} leaked into {msg:?}");
        assert!(
            !BIDI_ALL_17.contains(ch),
            "Bidi/format char {ch:?} leaked into {msg:?}"
        );
        assert!(
            !NON_ASCII_WS_18.contains(&ch),
            "non-ASCII whitespace {ch:?} leaked into {msg:?}"
        );
    }
}

fn extract_first_quoted(msg: &str) -> &str {
    let (_, rest) = msg.split_once('\'').expect("expected opening quote");
    let (inner, _) = rest.split_once('\'').expect("expected closing quote");
    inner
}

#[test]
fn top_level_dispatch_aliases_and_unknown_flags() {
    for help in [vec![], args(&["-h"]), args(&["--help"]), args(&["help"])] {
        assert!(matches!(parse_cli(&help), Ok(CliCommand::Help)));
    }
    for ver in [args(&["-V"]), args(&["--version"]), args(&["version"])] {
        assert!(matches!(parse_cli(&ver), Ok(CliCommand::Version)));
    }
    // NOTE: `help` and `version` aliases silently ignore trailing flags, unlike `probe`/`--self-test`.
    assert!(matches!(parse_cli(&args(&["help", "--bogus"])), Ok(CliCommand::Help)));
    assert!(matches!(
        parse_cli(&args(&["version", "--bogus"])),
        Ok(CliCommand::Version)
    ));

    assert!(matches!(
        parse_cli(&args(&["--self-test"])),
        Ok(CliCommand::SelfTest { json: false })
    ));
    assert!(matches!(
        parse_cli(&args(&["self-test", "--json", "--json"])),
        Ok(CliCommand::SelfTest { json: true })
    ));
    assert!(matches!(
        parse_cli(&args(&["probe"])),
        Ok(CliCommand::Probe { json: false })
    ));
    assert!(matches!(
        parse_cli(&args(&["probe", "--json", "--json"])),
        Ok(CliCommand::Probe { json: true })
    ));

    assert_eq!(
        parse_cli(&args(&["--self-test", "--bogus"])).unwrap_err().to_string(),
        "CLI usage error: unknown flag '--bogus' for --self-test"
    );
    assert_eq!(
        parse_cli(&args(&["self-test", "--bogus"])).unwrap_err().to_string(),
        "CLI usage error: unknown flag '--bogus' for --self-test"
    );
    assert_eq!(
        parse_cli(&args(&["probe", "--bogus"])).unwrap_err().to_string(),
        "CLI usage error: unknown flag '--bogus' for probe"
    );
    assert_eq!(
        parse_cli(&args(&[""])).unwrap_err().to_string(),
        "CLI usage error: unknown subcommand '' (expected probe, rgb, mouse, or --self-test)"
    );
    assert_eq!(
        parse_cli(&args(&["nope"])).unwrap_err().to_string(),
        "CLI usage error: unknown subcommand 'nope' (expected probe, rgb, mouse, or --self-test)"
    );
}

#[test]
fn rgb_dispatch_and_set_defaults_aliases_and_bounds() {
    assert!(
        parse_cli(&args(&["rgb"]))
            .unwrap_err()
            .to_string()
            .contains("missing 'rgb' subcommand")
    );
    assert!(
        parse_cli(&args(&["rgb", "unknown"]))
            .unwrap_err()
            .to_string()
            .contains("unknown rgb subcommand 'unknown'")
    );

    // Defaults + bare hex (no `#`) + uppercase hex.
    assert!(matches!(
        parse_cli(&args(&["rgb", "set", "39C5BB"])),
        Ok(CliCommand::RgbSet {
            color: RgbColor { r: 0x39, g: 0xC5, b: 0xBB },
            mode: RgbMode::Static,
            brightness: 100,
            channel: 0,
            led_count: 1,
            dry_run: false,
            json: false,
        })
    ));

    // Mode aliases, case-insensitivity, whitespace trim, and exact min/max boundaries.
    for (slug, expected) in [
        ("static", RgbMode::Static),
        ("SOLID", RgbMode::Static),
        ("breath", RgbMode::Breath),
        ("  Breathing ", RgbMode::Breath),
        ("pulse", RgbMode::Breath),
        ("off", RgbMode::Off),
        ("disabled", RgbMode::Off),
    ] {
        let parsed = parse_cli(&args(&[
            "rgb", "set", "--mode", slug, "--brightness", "0", "--channel", "7",
            "--leds", "16", "--dry-run", "--json", "#010203",
        ]))
        .unwrap();
        assert!(matches!(
            parsed,
            CliCommand::RgbSet {
                color: RgbColor { r: 1, g: 2, b: 3 },
                mode,
                brightness: 0,
                channel: 7,
                led_count: 16,
                dry_run: true,
                json: true,
            } if mode == expected
        ));
    }

    // `--mode off` omits `<HEX>` cleanly -> RgbColor::OFF.
    assert!(matches!(
        parse_cli(&args(&["rgb", "set", "--mode", "off"])),
        Ok(CliCommand::RgbSet {
            color: RgbColor::OFF,
            mode: RgbMode::Off,
            brightness: 100,
            channel: 0,
            led_count: 1,
            dry_run: false,
            json: false,
        })
    ));

    // NOTE: `--mode off` with an explicit `<HEX>` still validates and retains that color
    // instead of coercing to `RgbColor::OFF` (and errors on invalid hex).
    assert!(matches!(
        parse_cli(&args(&["rgb", "set", "--mode", "off", "#ff00aa"])),
        Ok(CliCommand::RgbSet {
            color: RgbColor { r: 0xFF, g: 0x00, b: 0xAA },
            mode: RgbMode::Off,
            ..
        })
    ));
    assert!(matches!(
        parse_cli(&args(&["rgb", "set", "--mode", "off", "#bad"])),
        Err(RgbError::InvalidColor(_))
    ));

    // Leading zeros up to MAX_UINT_TOKEN_BYTES (10) pass; 11 bytes are rejected.
    assert!(matches!(
        parse_cli(&args(&["rgb", "set", "--leds", "0000000001", "#ffffff"])),
        Ok(CliCommand::RgbSet { led_count: 1, .. })
    ));
    assert!(matches!(
        parse_cli(&args(&["rgb", "set", "--leds", "00000000001", "#ffffff"])),
        Err(RgbError::Cli(_))
    ));

    // Exact bounds errors.
    for (flag, name, bad, min, max) in [
        ("--brightness", "brightness", "101", 0, 100),
        ("--brightness", "brightness", "255", 0, 100),
        ("--channel", "channel", "8", 0, 7),
        ("--leds", "leds", "0", 1, 16),
        ("--leds", "leds", "17", 1, 16),
    ] {
        assert!(matches!(
            parse_cli(&args(&["rgb", "set", flag, bad, "#ffffff"])),
            Err(RgbError::OutOfRange { name: n, min: lo, max: hi, .. })
                if n == name && lo == min && hi == max
        ));
    }

    // Missing/unknown flags, missing hex, extra positional, `--mode direct`, and bad tokens.
    assert_eq!(
        parse_cli(&args(&["rgb", "set", "--mode", "direct", "#39c5bb"]))
            .unwrap_err()
            .to_string(),
        "CLI usage error: --mode direct requires a per-LED payload and is not supported by 'rgb set' (expected static, breath, or off)"
    );
    assert!(parse_cli(&args(&["rgb", "set"])).is_err());
    assert!(parse_cli(&args(&["rgb", "set", "--mode", "breath"])).is_err());
    assert!(parse_cli(&args(&["rgb", "set", "#112233", "#445566"])).is_err());
    assert!(parse_cli(&args(&["rgb", "set", "-5"])).is_err());
    assert!(parse_cli(&args(&["rgb", "set", "--brightness", "-1", "#ffffff"])).is_err());
    assert!(parse_cli(&args(&["rgb", "set", "--brightness", "256", "#ffffff"])).is_err());
    assert!(parse_cli(&args(&["rgb", "set", "--brightness", " 50 ", "#ffffff"])).is_err());
    assert!(parse_cli(&args(&["rgb", "set", "--brightness", "--json", "#ffffff"])).is_err());
    assert!(parse_cli(&args(&["rgb", "set", "--mode", "rainbow", "#ffffff"])).is_err());
    for flag in ["--mode", "--brightness", "--channel", "--leds"] {
        assert_eq!(
            parse_cli(&args(&["rgb", "set", flag])).unwrap_err().to_string(),
            format!("CLI usage error: flag '{flag}' requires a value")
        );
    }

    // NOTE: `parse_hex_color` calls `raw.trim()`, so Unicode whitespace around a valid hex is
    // accepted while Bidi chars around it are rejected (unlike integer flags which reject ws).
    let ws_hex = "\u{00A0}#39c5bb\u{3000}";
    assert!(matches!(
        parse_cli(&args(&["rgb", "set", ws_hex])),
        Ok(CliCommand::RgbSet { color: RgbColor { r: 0x39, g: 0xC5, b: 0xBB }, .. })
    ));
    // A leading `-` hits flag dispatch before `parse_hex_color`; leading whitespace bypasses it.
    assert_eq!(
        parse_cli(&args(&["rgb", "set", "-12345"])).unwrap_err().to_string(),
        "CLI usage error: unknown flag '-12345' for rgb set"
    );
    for bad_hex in [
        "#", "#fff", "#12345", "#1234567", "#12345678", "#gggggg", "+1+2+3", " -12345",
        "\u{200B}#39c5bb",
    ] {
        assert!(
            matches!(parse_cli(&args(&["rgb", "set", bad_hex])), Err(RgbError::InvalidColor(_))),
            "expected InvalidColor for {bad_hex:?}"
        );
    }
}

#[test]
fn rgb_sync_theme_and_mode_parse_all_aliases_and_errors() {
    assert!(matches!(
        parse_cli(&args(&["rgb", "sync-theme"])),
        Ok(CliCommand::RgbSyncTheme {
            mode: RgbMode::Static,
            brightness: 100,
            preset: None,
            include_secondary: false,
            dry_run: false,
            json: false,
        })
    ));
    let parsed = parse_cli(&args(&[
        "rgb", "sync-theme", "--mode", "pulse", "--brightness", "0",
        "--preset", "miku", "--secondary", "--dry-run", "--json",
    ]))
    .unwrap();
    assert!(matches!(
        parsed,
        CliCommand::RgbSyncTheme {
            mode: RgbMode::Breath,
            brightness: 0,
            preset: Some(ref p),
            include_secondary: true,
            dry_run: true,
            json: true,
        } if p == "miku"
    ));
    assert_eq!(
        parse_cli(&args(&["rgb", "sync-theme", "--mode", "direct"])).unwrap_err().to_string(),
        "CLI usage error: --mode direct requires a per-LED payload and is not supported by 'rgb sync-theme' (expected static, breath, or off)"
    );
    assert_eq!(
        parse_cli(&args(&["rgb", "sync-theme", "--preset"])).unwrap_err().to_string(),
        "CLI usage error: flag '--preset' requires a value"
    );
    assert!(matches!(
        parse_cli(&args(&["rgb", "sync-theme", "--brightness", "101"])),
        Err(RgbError::OutOfRange { name: "brightness", value: 101, min: 0, max: 100 })
    ));
    assert!(parse_cli(&args(&["rgb", "sync-theme", "extra"])).is_err());

    // All 5 desktop modes + aliases, including trim & ASCII case folding.
    for (slug, expected) in [
        ("focus", DesktopLightingMode::Focus),
        ("work", DesktopLightingMode::Focus),
        ("study", DesktopLightingMode::Focus),
        ("gaming", DesktopLightingMode::Gaming),
        ("GAME", DesktopLightingMode::Gaming),
        ("presentation", DesktopLightingMode::Presentation),
        ("present", DesktopLightingMode::Presentation),
        ("meeting", DesktopLightingMode::Presentation),
        ("eco", DesktopLightingMode::Eco),
        ("power-saver", DesktopLightingMode::Eco),
        ("powersaver", DesktopLightingMode::Eco),
        ("  battery ", DesktopLightingMode::Eco),
        ("off", DesktopLightingMode::Off),
        ("dark", DesktopLightingMode::Off),
        ("disabled", DesktopLightingMode::Off),
    ] {
        let cmd = parse_cli(&args(&[
            "rgb", "mode", "--channel", "7", "--leds", "16", "--preset", "nord",
            "--dry-run", "--json", slug,
        ]))
        .unwrap();
        assert!(matches!(
            cmd,
            CliCommand::RgbModePreset {
                desktop_mode,
                channel: 7,
                led_count: 16,
                preset: Some(ref p),
                dry_run: true,
                json: true,
            } if desktop_mode == expected && p == "nord"
        ));
    }

    assert!(parse_cli(&args(&["rgb", "mode"])).is_err());
    assert!(parse_cli(&args(&["rgb", "mode", "invalid"])).is_err());
    assert!(parse_cli(&args(&["rgb", "mode", "focus", "gaming"])).is_err());
    assert!(parse_cli(&args(&["rgb", "mode", "--bogus", "focus"])).is_err());
    assert!(parse_cli(&args(&["rgb", "mode", "--preset"])).is_err());
    assert!(matches!(
        parse_cli(&args(&["rgb", "mode", "--channel", "8", "focus"])),
        Err(RgbError::OutOfRange { name: "channel", value: 8, min: 0, max: 7 })
    ));
    assert!(matches!(
        parse_cli(&args(&["rgb", "mode", "--leds", "0", "focus"])),
        Err(RgbError::OutOfRange { name: "leds", value: 0, min: 1, max: 16 })
    ));
}

#[test]
fn mouse_status_dpi_and_stages_boundaries_and_separators() {
    assert!(parse_cli(&args(&["mouse"])).unwrap_err().to_string().contains("missing 'mouse' subcommand"));
    assert!(parse_cli(&args(&["mouse", "bogus"])).unwrap_err().to_string().contains("unknown mouse subcommand"));

    assert!(matches!(parse_cli(&args(&["mouse", "status"])), Ok(CliCommand::MouseStatus { json: false })));
    assert!(matches!(parse_cli(&args(&["mouse", "status", "--json"])), Ok(CliCommand::MouseStatus { json: true })));
    assert!(parse_cli(&args(&["mouse", "status", "--bogus"])).is_err());

    // DPI exact boundaries, uniform, X/Y pair, interleaved flags.
    assert!(matches!(
        parse_cli(&args(&["mouse", "dpi", "100"])),
        Ok(CliCommand::MouseDpi { dpi: DpiPair { x: 100, y: 100 }, dry_run: false, json: false })
    ));
    assert!(matches!(
        parse_cli(&args(&["mouse", "dpi", "26000", "--dry-run", "100", "--json"])),
        Ok(CliCommand::MouseDpi { dpi: DpiPair { x: 26000, y: 100 }, dry_run: true, json: true })
    ));
    for bad in ["99", "26001", "0"] {
        assert!(matches!(parse_cli(&args(&["mouse", "dpi", bad])), Err(RgbError::OutOfRange { .. })));
    }
    assert!(matches!(
        parse_cli(&args(&["mouse", "dpi", "800", "26001"])),
        Err(RgbError::OutOfRange { name: "dpi_y", value: 26001, .. })
    ));
    for bad_args in [
        vec!["mouse", "dpi"],
        vec!["mouse", "dpi", "+800"],
        vec!["mouse", "dpi", "-800"],
        vec!["mouse", "dpi", "65536"],
        vec!["mouse", "dpi", "00000000800"],
        vec!["mouse", "dpi", "800x1600"],
        vec!["mouse", "dpi", "800", "1600", "3200"],
        vec!["mouse", "dpi", "--bogus", "800"],
    ] {
        assert!(parse_cli(&args(&bad_args)).is_err(), "expected error for {bad_args:?}");
    }

    // Stages: 1-stage min and 5-stage max with uniform, `:`, and `x` separators.
    let single = parse_cli(&args(&["mouse", "stages", "1", "800"])).unwrap();
    assert!(matches!(single, CliCommand::MouseStages { ref stages, .. }
        if stages.active_stage == 1 && stages.stages == vec![DpiPair { x: 800, y: 800 }]));

    let five = parse_cli(&args(&[
        "mouse", "stages", "5", "100", "800", "1600:1200", "3200x2400", "26000", "--dry-run", "--json",
    ]))
    .unwrap();
    if let CliCommand::MouseStages { stages, dry_run, json } = five {
        assert!(dry_run && json);
        assert_eq!(stages.active_stage, 5);
        assert_eq!(stages.stages.len(), 5);
        assert_eq!(stages.stages[2], DpiPair { x: 1600, y: 1200 });
        assert_eq!(stages.stages[3], DpiPair { x: 3200, y: 2400 });
    } else {
        panic!("expected CliCommand::MouseStages");
    }

    // NOTE: `parse_mouse_stages` only recognizes lowercase `'x'` (not `'X'`) as separator.
    for bad_stage_args in [
        vec!["mouse", "stages"],
        vec!["mouse", "stages", "1"],
        vec!["mouse", "stages", "1", "400", "800", "1200", "1600", "3200", "6400"],
        vec!["mouse", "stages", "0", "800"],
        vec!["mouse", "stages", "2", "800"],
        vec!["mouse", "stages", "+1", "800"],
        vec!["mouse", "stages", "256", "800"],
        vec!["mouse", "stages", "1", "1600X1200"],
        vec!["mouse", "stages", "1", "1600:1200:800"],
        vec!["mouse", "stages", "1", "1600:1200x800"],
        vec!["mouse", "stages", "1", "1600:"],
        vec!["mouse", "stages", "1", ":1200"],
        vec!["mouse", "stages", "1", "1600x"],
        vec!["mouse", "stages", "1", "x1200"],
        vec!["mouse", "stages", "1", "99:800"],
        vec!["mouse", "stages", "1", "800:26001"],
        vec!["mouse", "stages", "--bogus", "1", "800"],
    ] {
        assert!(parse_cli(&args(&bad_stage_args)).is_err(), "expected error for {bad_stage_args:?}");
    }
}

#[test]
fn mouse_polling_sleep_and_low_power_boundaries() {
    for (hz, expected) in [
        ("125", PollingRate::Hz125),
        ("500", PollingRate::Hz500),
        ("1000", PollingRate::Hz1000),
    ] {
        assert!(matches!(
            parse_cli(&args(&["mouse", "polling", hz, "--dry-run", "--json"])),
            Ok(CliCommand::MousePolling { rate, dry_run: true, json: true }) if rate == expected
        ));
    }
    for bad_hz in [0_u16, 124, 126, 250, 499, 501, 999, 1001, 2000, 8000, 65535] {
        let s = bad_hz.to_string();
        assert!(matches!(
            parse_cli(&args(&["mouse", "polling", &s])),
            Err(RgbError::UnsupportedPollingRate(got)) if got == bad_hz
        ));
    }
    for bad in [
        vec!["mouse", "polling"],
        vec!["mouse", "polling", "1000", "500"],
        vec!["mouse", "polling", "+1000"],
        vec!["mouse", "polling", "-1000"],
        vec!["mouse", "polling", "65536"],
        vec!["mouse", "polling", "00000001000"],
        vec!["mouse", "polling", "--bogus", "1000"],
    ] {
        assert!(parse_cli(&args(&bad)).is_err(), "expected error for {bad:?}");
    }

    for secs in ["60", "900"] {
        assert!(matches!(
            parse_cli(&args(&["mouse", "sleep", secs, "--dry-run", "--json"])),
            Ok(CliCommand::MouseSleep { dry_run: true, json: true, .. })
        ));
    }
    for bad in ["0", "59", "901", "65535"] {
        assert!(matches!(
            parse_cli(&args(&["mouse", "sleep", bad])),
            Err(RgbError::OutOfRange { name: "sleep_seconds", min: 60, max: 900, .. })
        ));
    }
    for bad in [
        vec!["mouse", "sleep"],
        vec!["mouse", "sleep", "60", "120"],
        vec!["mouse", "sleep", "+60"],
        vec!["mouse", "sleep", "-60"],
        vec!["mouse", "sleep", "65536"],
        vec!["mouse", "sleep", "--bogus", "60"],
    ] {
        assert!(parse_cli(&args(&bad)).is_err(), "expected error for {bad:?}");
    }

    for pct in ["5", "25"] {
        assert!(matches!(
            parse_cli(&args(&["mouse", "low-power", pct, "--dry-run", "--json"])),
            Ok(CliCommand::MouseLowPower { dry_run: true, json: true, .. })
        ));
    }
    for bad in ["0", "4", "26", "255"] {
        assert!(matches!(
            parse_cli(&args(&["mouse", "low-power", bad])),
            Err(RgbError::OutOfRange { name: "low_power_percent", min: 5, max: 25, .. })
        ));
    }
    assert_eq!(
        parse_cli(&args(&["mouse", "low-power"])).unwrap_err().to_string(),
        "CLI usage error: missing low-power percentage (expected 5..25)"
    );
    for bad in [
        vec!["mouse", "low-power", "5", "10"],
        vec!["mouse", "low-power", "+5"],
        vec!["mouse", "low-power", "-5"],
        vec!["mouse", "low-power", "256"],
        vec!["mouse", "low-power", "--bogus", "10"],
    ] {
        assert!(parse_cli(&args(&bad)).is_err(), "expected error for {bad:?}");
    }
}

#[test]
fn sanitizes_all_bidi_17_controls_65_unicode_ws_18_ansi_csi_and_length_caps() {
    let controls: String = all_65_controls().into_iter().collect();
    let ws18: String = NON_ASCII_WS_18.into_iter().collect();
    assert_eq!(controls.chars().count(), 65);
    assert_eq!(ws18.chars().count(), 18);

    let hostile = format!(
        "{ws18}A{BIDI_ALL_17}{controls}\x1b[1;31m{ws18}B\x1b[2J{ws18}"
    );
    let sites = [
        vec![hostile.as_str()],
        vec!["--self-test", &hostile],
        vec!["probe", &hostile],
        vec!["rgb", &hostile],
        vec!["rgb", "set", &hostile],
        vec!["rgb", "set", "--brightness", &hostile, "#ffffff"],
        vec!["rgb", "sync-theme", &hostile],
        vec!["rgb", "mode", &hostile],
        vec!["mouse", &hostile],
        vec!["mouse", "status", &hostile],
        vec!["mouse", "dpi", &hostile],
        vec!["mouse", "stages", &hostile, "800"],
        vec!["mouse", "stages", "1", &hostile],
        vec!["mouse", "polling", &hostile],
        vec!["mouse", "sleep", &hostile],
        vec!["mouse", "low-power", &hostile],
    ];
    for argv in sites {
        let msg = parse_cli(&args(&argv)).unwrap_err().to_string();
        assert_no_bidi_or_controls(&msg);
        assert!(msg.contains("A B"), "expected collapsed token 'A B' in {msg:?} for {argv:?}");
        assert!(!msg.contains("[1;31m"), "ANSI CSI leaked in {msg:?}");
        assert!(!msg.contains("[2J"), "ANSI CSI leaked in {msg:?}");
    }

    // Length cap holds for ASCII, CJK, and multi-byte emoji tokens.
    for ch in ['x', '中', '🚀'] {
        let huge: String = std::iter::repeat_n(ch, 200).collect();
        let msg = parse_cli(&args(&[&huge])).unwrap_err().to_string();
        assert_eq!(extract_first_quoted(&msg).chars().count(), MAX_CLI_ERR_ECHO_CHARS);
    }

    // Unterminated ANSI CSI is dropped cleanly; OSC sequence payload is not stripped.
    let unterminated = "pre\x1b[1234";
    let msg = parse_cli(&args(&[unterminated])).unwrap_err().to_string();
    assert_eq!(extract_first_quoted(&msg), "pre");

    // NOTE: `sanitize_cli_text` strips ANSI CSI (`ESC [`), not OSC (`ESC ] ... BEL`), so
    // OSC control bytes vanish while its printable payload (`]0;title`) remains visible.
    let osc = "ok\x1b]0;title\x07end";
    let osc_msg = parse_cli(&args(&[osc])).unwrap_err().to_string();
    assert_no_bidi_or_controls(&osc_msg);
    assert_eq!(extract_first_quoted(&osc_msg), "ok]0;titleend");
}
