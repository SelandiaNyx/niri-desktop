//! Capture mode defaults and clipboard requests. These tests never launch a helper.

use super::*;

#[test]
fn parses_all_subcommands_and_optional_save_paths() {
    let cmd = parse(&["region", "--annotate", "--copy", "--save", "--json"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Region(RegionArgs {
            copy_text: true,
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

    let cmd = parse(&["region", "--ocr", "--json"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Region(RegionArgs {
            copy_text: true,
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

    let cmd = parse(&["region", "--pin", "--qr"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Region(RegionArgs {
            copy_text: true,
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

    let cmd = parse(&["screen", "--save", "shot.png", "--copy"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Screen(ScreenArgs {
            copy_text: true,
            qr: false,
            pin: false,
            copy: true,
            save: SaveTarget::Path(PathBuf::from("shot.png")),
            json: false,
            output_name: None,
            show_cursor: false,
        })
    );

    let cmd = parse(&["screen", "--pin"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Screen(ScreenArgs {
            copy_text: true,
            qr: false,
            pin: true,
            copy: false,
            save: SaveTarget::None,
            json: false,
            output_name: None,
            show_cursor: false,
        })
    );

    let cmd = parse(&["window", "--qr", "--json"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Window(WindowArgs {
            pick: false,
            exclude_pid: None,
            copy_text: true,
            qr: true,
            pin: false,
            copy: false,
            save: SaveTarget::None,
            json: true,
            show_cursor: false,
        })
    );

    let cmd = parse(&["window"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Window(WindowArgs {
            pick: false,
            exclude_pid: None,
            copy_text: true,
            qr: false,
            pin: false,
            copy: true,
            save: SaveTarget::DefaultDir,
            json: false,
            show_cursor: false,
        })
    );

    let cmd = parse(&["edit", "in.png", "--output", "out.png", "--pin", "--qr"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Edit(EditArgs {
            copy_text: true,
            file: PathBuf::from("in.png"),
            output: Some(PathBuf::from("out.png")),
            copy: false,
            qr: true,
            pin: true,
            json: false,
        })
    );

    let cmd = parse(&[
        "pin",
        "ref.png",
        "--opacity",
        "0.75",
        "--scale=1.5",
        "--json",
    ])
    .unwrap();
    assert_eq!(
        cmd,
        CliCommand::Pin(PinArgs {
            copy_text: true,
            file: PathBuf::from("ref.png"),
            opacity_milli: Some(750),
            scale_milli: Some(1500),
            json: true,
        })
    );

    assert_eq!(
        parse(&["--self-test"]).unwrap(),
        CliCommand::SelfTest { json: false }
    );
    assert!(parse(&["edit"]).is_err());
    assert!(parse(&["pin"]).is_err());
    assert!(parse(&["bogus"]).is_err());
}

#[test]
fn opting_out_of_text_does_not_cancel_image_json_annotation_or_pin() {
    let args = ["region", "--ocr", "--qr", "--no-copy-text", "--json"];
    let CliCommand::Region(only) = parse(&args).unwrap() else {
        panic!()
    };
    assert!(only.ocr && only.qr && only.json && !only.copy_text && !only.copy);
    assert_eq!(only.save, SaveTarget::None);
    let mut all = args.to_vec();
    all.extend(["--annotate", "--copy", "--pin"]);
    let CliCommand::Region(both) = parse(&all).unwrap() else {
        panic!()
    };
    assert!(both.annotate && both.ocr && both.qr && both.json && both.pin);
    assert!(both.copy && !both.copy_text);
    for command in ["region", "screen", "window", "edit", "pin"] {
        let mut args = vec![command];
        if matches!(command, "edit" | "pin") {
            args.push("image.png");
        }
        args.push("--no-copy-text=true");
        assert!(parse(&args).is_err());
        args.pop();
        args.push("--no-copy-text");
        let copy_text = match parse(&args).unwrap() {
            CliCommand::Region(a) => a.copy_text,
            CliCommand::Window(a) => a.copy_text,
            CliCommand::Screen(a) => a.copy_text,
            CliCommand::Edit(a) => a.copy_text,
            CliCommand::Pin(a) => a.copy_text,
            _ => panic!(),
        };
        assert!(!copy_text);
    }
    assert!(CLI_HELP_TEXT.contains("--no-copy-text"));
}

#[test]
fn window_selection_is_explicit_and_cannot_widen_or_force_copy() {
    let CliCommand::Window(picked) = parse(&["window", "--pick"]).unwrap() else {
        panic!()
    };
    assert!(picked.pick && picked.copy && picked.save.is_enabled());
    let CliCommand::Window(saved) = parse(&[
        "window",
        "--save",
        "shot.png",
        "--pick",
        "--exclude-pid",
        "42",
        "--json",
    ])
    .unwrap() else {
        panic!()
    };
    assert!(saved.pick && !saved.copy && saved.json);
    assert_eq!(saved.exclude_pid, Some(42));
    assert_eq!(saved.save, SaveTarget::Path("shot.png".into()));
    for args in [
        &["screen", "--pick"][..],
        &["region", "--pick"],
        &["window", "--exclude-pid", "4"],
        &["window", "--pick", "--exclude-pid", "0"],
        &["window", "--pick", "--exclude-pid", "4294967295"],
        &[
            "window",
            "--pick",
            "--exclude-pid",
            "3",
            "--exclude-pid",
            "4",
        ],
        &["window", "--pick=all"],
    ] {
        assert!(parse(args).is_err());
    }
}
