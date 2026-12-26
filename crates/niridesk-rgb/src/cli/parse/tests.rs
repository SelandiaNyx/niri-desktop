//! Unit tests for the `niridesk-rgb` CLI argument parser submodules.
//!
//! - **What this file owns**: Focused verification of top-level dispatch, `rgb` flag/bounds
//!   parsing, `mouse` subcommand parsing, and exact error messages across `parse/{mod,rgb,mouse}.rs`.
//! - **Does NOT own**: Live device probing or `execute.rs` integration tests.
//! - **Safety boundaries**: Pure in-memory parsing only; never opens `/dev/hidraw*`.

use crate::ene_argb::{RgbColor, RgbMode};
use crate::error::RgbError;
use crate::razer::{DpiPair, PollingRate};

use super::super::types::CliCommand;
use super::parse_cli;

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn top_level_dispatch_and_unknown_flags() {
    assert!(matches!(parse_cli(&[]), Ok(CliCommand::Help)));
    assert!(matches!(
        parse_cli(&args(&["--help"])),
        Ok(CliCommand::Help)
    ));
    assert!(matches!(
        parse_cli(&args(&["-V"])),
        Ok(CliCommand::Version)
    ));
    assert!(matches!(
        parse_cli(&args(&["--self-test", "--json"])),
        Ok(CliCommand::SelfTest { json: true })
    ));
    assert!(matches!(
        parse_cli(&args(&["probe", "--json"])),
        Ok(CliCommand::Probe { json: true })
    ));

    let err = parse_cli(&args(&["--self-test", "--bogus"])).unwrap_err();
    assert_eq!(
        err.to_string(),
        "CLI usage error: unknown flag '--bogus' for --self-test"
    );

    let err = parse_cli(&args(&["probe", "--bogus"])).unwrap_err();
    assert_eq!(
        err.to_string(),
        "CLI usage error: unknown flag '--bogus' for probe"
    );

    let err = parse_cli(&args(&["nope"])).unwrap_err();
    assert_eq!(
        err.to_string(),
        "CLI usage error: unknown subcommand 'nope' (expected probe, rgb, mouse, or --self-test)"
    );
}

#[test]
fn rgb_set_off_defaults_and_bounds_errors() {
    let parsed = parse_cli(&args(&["rgb", "set", "--mode", "off"])).unwrap();
    assert!(matches!(
        parsed,
        CliCommand::RgbSet {
            color: RgbColor::OFF,
            mode: RgbMode::Off,
            brightness: 100,
            channel: 0,
            led_count: 1,
            dry_run: false,
            json: false,
        }
    ));

    let err = parse_cli(&args(&["rgb", "set", "--mode", "direct", "#39c5bb"])).unwrap_err();
    assert_eq!(
        err.to_string(),
        "CLI usage error: --mode direct requires a per-LED payload and is not supported by 'rgb set' (expected static, breath, or off)"
    );

    let err = parse_cli(&args(&["rgb", "sync-theme", "--mode", "direct"])).unwrap_err();
    assert_eq!(
        err.to_string(),
        "CLI usage error: --mode direct requires a per-LED payload and is not supported by 'rgb sync-theme' (expected static, breath, or off)"
    );

    assert!(matches!(
        parse_cli(&args(&["rgb", "set", "--brightness", "101", "#ffffff"])),
        Err(RgbError::OutOfRange {
            name: "brightness",
            value: 101,
            min: 0,
            max: 100,
        })
    ));
    assert!(matches!(
        parse_cli(&args(&["rgb", "set", "--channel", "8", "#ffffff"])),
        Err(RgbError::OutOfRange {
            name: "channel",
            value: 8,
            min: 0,
            max: 7,
        })
    ));
    assert!(matches!(
        parse_cli(&args(&["rgb", "mode", "--leds", "0", "focus"])),
        Err(RgbError::OutOfRange {
            name: "leds",
            value: 0,
            min: 1,
            max: 16,
        })
    ));

    let err = parse_cli(&args(&["rgb", "sync-theme", "--preset"])).unwrap_err();
    assert_eq!(err.to_string(), "CLI usage error: flag '--preset' requires a value");
}

#[test]
fn mouse_subcommands_parse_and_validate_bounds() {
    assert!(matches!(
        parse_cli(&args(&["mouse", "dpi", "800", "1600", "--dry-run"])),
        Ok(CliCommand::MouseDpi {
            dpi: DpiPair { x: 800, y: 1600 },
            dry_run: true,
            json: false,
        })
    ));

    let parsed = parse_cli(&args(&["mouse", "stages", "2", "800", "1600:1200", "3200x2400"]))
        .unwrap();
    if let CliCommand::MouseStages { stages, .. } = parsed {
        assert_eq!(stages.active_stage, 2);
        assert_eq!(stages.stages.len(), 3);
        assert_eq!(stages.stages[1], DpiPair { x: 1600, y: 1200 });
        assert_eq!(stages.stages[2], DpiPair { x: 3200, y: 2400 });
    } else {
        panic!("expected CliCommand::MouseStages");
    }

    assert!(matches!(
        parse_cli(&args(&["mouse", "polling", "1000", "--json"])),
        Ok(CliCommand::MousePolling {
            rate: PollingRate::Hz1000,
            dry_run: false,
            json: true,
        })
    ));

    let err = parse_cli(&args(&["mouse", "sleep", "10"])).unwrap_err();
    assert!(matches!(err, RgbError::OutOfRange { .. }));

    let err = parse_cli(&args(&["mouse", "low-power"])).unwrap_err();
    assert_eq!(
        err.to_string(),
        "CLI usage error: missing low-power percentage (expected 5..25)"
    );
}

#[test]
fn rejects_signed_oversized_hex_numeric_and_bidi_spoofing() {
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";

    assert!(parse_cli(&args(&["rgb", "set", "+1+2+3"])).is_err());
    assert!(parse_cli(&args(&["rgb", "set", &format!("#{}", "f".repeat(128))])).is_err());
    assert!(parse_cli(&args(&["rgb", "set", "--brightness", "+50", "#39c5bb"])).is_err());
    assert!(parse_cli(&args(&["mouse", "dpi", "+800"])).is_err());
    assert!(parse_cli(&args(&["mouse", "dpi", "800", "1600", "3200"])).is_err());
    assert!(parse_cli(&args(&[
        "mouse", "stages", "1", "400", "800", "1200", "1600", "3200", "6400",
    ]))
    .is_err());

    let bad_hex = parse_cli(&args(&["rgb", "set", &format!("#bad{bidi_all}\x1b[31m")])).unwrap_err();
    let bad_hex_msg = bad_hex.to_string();
    assert!(!bad_hex_msg.contains('\u{202E}') && !bad_hex_msg.contains('\x1b'));

    let bad_sub = parse_cli(&args(&[&format!("bad{bidi_all}\n{}" , "x".repeat(120))])).unwrap_err();
    let bad_sub_msg = bad_sub.to_string();
    assert!(!bad_sub_msg.contains('\u{202E}') && !bad_sub_msg.contains('\n'));
    assert!(bad_sub_msg.len() < 160);
}
