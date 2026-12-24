//! Unit tests for `niridesk-capture` CLI parsing and empty/NUL/range rejection.
//!
//! - **What this file owns**: Pure offline parser tests without touching Wayland or disk.

use std::path::PathBuf;

use super::*;

#[test]
fn parses_all_subcommands_and_optional_save_paths() {
    let cmd = parse_cli_args(["region", "--annotate", "--copy", "--save", "--json"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Region(RegionArgs {
            annotate: true,
            ocr: false,
            qr: false,
            pin: false,
            copy: true,
            save: SaveTarget::DefaultDir,
            json: true,
            output_name: None,
            show_cursor: false,
            ocr_lang: None,
        })
    );

    let cmd = parse_cli_args(["region", "--ocr", "--json"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Region(RegionArgs {
            annotate: false,
            ocr: true,
            qr: false,
            pin: false,
            copy: false,
            save: SaveTarget::None,
            json: true,
            output_name: None,
            show_cursor: false,
            ocr_lang: None,
        })
    );

    let cmd = parse_cli_args(["region", "--pin", "--qr"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Region(RegionArgs {
            annotate: false,
            ocr: false,
            qr: true,
            pin: true,
            copy: false,
            save: SaveTarget::None,
            json: false,
            output_name: None,
            show_cursor: false,
            ocr_lang: None,
        })
    );

    let cmd = parse_cli_args(["screen", "--save", "/tmp/shot.png", "--copy"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Screen(ScreenArgs {
            qr: false,
            pin: false,
            copy: true,
            save: SaveTarget::Path(PathBuf::from("/tmp/shot.png")),
            json: false,
            output_name: None,
            show_cursor: false,
        })
    );

    let cmd = parse_cli_args(["screen", "--pin"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Screen(ScreenArgs {
            qr: false,
            pin: true,
            copy: false,
            save: SaveTarget::None,
            json: false,
            output_name: None,
            show_cursor: false,
        })
    );

    let cmd = parse_cli_args(["window", "--qr", "--json"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Window(WindowArgs {
            qr: true,
            pin: false,
            copy: false,
            save: SaveTarget::None,
            json: true,
            show_cursor: false,
        })
    );

    let cmd = parse_cli_args(["window"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Window(WindowArgs {
            qr: false,
            pin: false,
            copy: true,
            save: SaveTarget::DefaultDir,
            json: false,
            show_cursor: false,
        })
    );

    let cmd = parse_cli_args([
        "edit",
        "/tmp/in.png",
        "--output",
        "/tmp/out.png",
        "--pin",
        "--qr",
    ])
    .unwrap();
    assert_eq!(
        cmd,
        CliCommand::Edit(EditArgs {
            file: PathBuf::from("/tmp/in.png"),
            output: Some(PathBuf::from("/tmp/out.png")),
            copy: false,
            qr: true,
            pin: true,
            json: false,
        })
    );

    let cmd = parse_cli_args(["pin", "/tmp/ref.png", "--opacity", "0.75", "--scale=1.5", "--json"])
        .unwrap();
    assert_eq!(
        cmd,
        CliCommand::Pin(PinArgs {
            file: PathBuf::from("/tmp/ref.png"),
            opacity_milli: Some(750),
            scale_milli: Some(1500),
            json: true,
        })
    );

    assert_eq!(
        parse_cli_args(["--self-test"]).unwrap(),
        CliCommand::SelfTest { json: false }
    );
    assert!(parse_cli_args(["edit"]).is_err());
    assert!(parse_cli_args(["pin"]).is_err());
    assert!(parse_cli_args(["bogus"]).is_err());
}

#[test]
fn rejects_empty_required_values_nul_paths_and_out_of_range_fps() {
    assert!(parse_cli_args(["region", "--output="]).is_err());
    assert!(parse_cli_args(["region", "--lang="]).is_err());
    assert!(parse_cli_args(["region", "--save=x\0y"]).is_err());
    assert!(parse_cli_args(["edit", "a\0b.png"]).is_err());
    assert!(parse_cli_args(["pin", "a\0b.png"]).is_err());
    assert!(parse_cli_args(["record", "--target="]).is_err());
    assert!(parse_cli_args(["record", "--fps", "0"]).is_err());
    assert!(parse_cli_args(["record", "--fps", "241"]).is_err());
    assert!(parse_cli_args(["record", "--audio", "bogus"]).is_err());

    let empty_save = parse_cli_args(["region", "--save="]).unwrap();
    match empty_save {
        CliCommand::Region(args) => assert_eq!(args.save, SaveTarget::DefaultDir),
        other => panic!("expected Region command, got {other:?}"),
    }
}
