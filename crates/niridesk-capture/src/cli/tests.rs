//! Unit tests for `niridesk-capture` CLI parsing and adversarial input boundaries.
//!
//! - **What this file owns**: Pure offline parser, default-policy, range, serde, and
//!   control/Bidi/Unicode-whitespace boundary tests without touching Wayland, GTK, or disk.

use std::path::PathBuf;

use crate::error::CaptureError;
use crate::recorder::{RecordArgs, RecordCodecArg, RecordTargetArg};

use super::*;

type ParseResult = Result<CliCommand, CaptureError>;
type SpecPair<'a> = (&'a str, u16);

/// Canonical 17 invisible Unicode Bidi/format code points (`niridesk_design::tokens`).
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// Non-ASCII Unicode whitespace code points (`char::is_whitespace`).
const UNICODE_WHITESPACE: [char; 17] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{3000}',
];

const C0_DEL_C1_COUNT: usize = 32 + 1 + 32;

const _: () = {
    assert!(CANONICAL_17_BIDI.len() == 17);
    assert!(C0_DEL_C1_COUNT == 65);
    assert!(UNICODE_WHITESPACE.len() == 17);
    assert!(!CLI_HELP_TEXT.is_empty());
};

fn c0_del_c1_chars() -> Vec<char> {
    let mut out = Vec::with_capacity(C0_DEL_C1_COUNT);
    out.extend((0x00u8..=0x1Fu8).map(char::from));
    out.push('\u{007F}');
    out.extend((0x80u8..=0x9Fu8).map(char::from));
    out
}

fn parse(args: &[&str]) -> ParseResult {
    parse_cli_args(args.iter().copied())
}

#[test]
fn parses_all_subcommands_and_optional_save_paths() {
    let cmd = parse(&["region", "--annotate", "--copy", "--save", "--json"]).unwrap();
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

    let cmd = parse(&["region", "--ocr", "--json"]).unwrap();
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

    let cmd = parse(&["region", "--pin", "--qr"]).unwrap();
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

    let cmd = parse(&["screen", "--save", "shot.png", "--copy"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Screen(ScreenArgs {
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
            file: PathBuf::from("in.png"),
            output: Some(PathBuf::from("out.png")),
            copy: false,
            qr: true,
            pin: true,
            json: false,
        })
    );

    let cmd = parse(&["pin", "ref.png", "--opacity", "0.75", "--scale=1.5", "--json"]).unwrap();
    assert_eq!(
        cmd,
        CliCommand::Pin(PinArgs {
            file: PathBuf::from("ref.png"),
            opacity_milli: Some(750),
            scale_milli: Some(1500),
            json: true,
        })
    );

    assert_eq!(parse(&["--self-test"]).unwrap(), CliCommand::SelfTest { json: false });
    assert!(parse(&["edit"]).is_err());
    assert!(parse(&["pin"]).is_err());
    assert!(parse(&["bogus"]).is_err());
}

#[test]
fn help_version_and_self_test_aliases_and_trailing_args() {
    assert_eq!(parse(&[]).unwrap(), CliCommand::Help);
    for tok in ["-h", "--help", "help"] {
        assert_eq!(parse(&[tok]).unwrap(), CliCommand::Help);
    }
    for tok in ["-V", "--version", "version"] {
        assert_eq!(parse(&[tok]).unwrap(), CliCommand::Version);
    }
    for sub in ["region", "screen", "window", "record"] {
        assert_eq!(parse(&[sub, "-h"]).unwrap(), CliCommand::Help);
        assert_eq!(parse(&[sub, "--help"]).unwrap(), CliCommand::Help);
    }
    assert_eq!(parse(&["edit", "a.png", "--help"]).unwrap(), CliCommand::Help);
    assert_eq!(parse(&["pin", "a.png", "-h"]).unwrap(), CliCommand::Help);

    assert_eq!(parse(&["self-test"]).unwrap(), CliCommand::SelfTest { json: false });
    assert_eq!(
        parse(&["--self-test", "--json"]).unwrap(),
        CliCommand::SelfTest { json: true }
    );
    assert_eq!(parse(&["--self-test", "--help"]).unwrap(), CliCommand::Help);
    assert!(parse(&["--self-test", "--unknown"]).is_err());
    assert!(parse(&["self-test", "extra"]).is_err());

    for expected in ["region", "screen", "window", "edit", "pin", "record", "--self-test"] {
        assert!(CLI_HELP_TEXT.contains(expected), "help text missing '{expected}'");
    }
}

#[test]
fn default_copy_save_policy_and_short_flag_matrix() {
    // `--annotate`, `--json`, `--cursor`, `--output`, `--lang` alone keep default copy+save.
    let reg = match parse(&["region", "-a", "--cursor", "-o", "DP-1", "-l", "eng", "--json"])
        .unwrap()
    {
        CliCommand::Region(r) => r,
        other => panic!("expected Region, got {other:?}"),
    };
    assert!(reg.annotate);
    assert!(reg.show_cursor);
    assert!(reg.copy);
    assert_eq!(reg.save, SaveTarget::DefaultDir);
    assert_eq!(reg.output_name.as_deref(), Some("DP-1"));
    assert_eq!(reg.ocr_lang.as_deref(), Some("eng"));
    assert!(reg.json);

    // Explicit `-c` disables implicit `--save`.
    let reg = match parse(&["region", "-c"]).unwrap() {
        CliCommand::Region(r) => r,
        other => panic!("expected Region, got {other:?}"),
    };
    assert!(reg.copy);
    assert_eq!(reg.save, SaveTarget::None);

    // Explicit `-s` disables implicit `--copy`.
    let scr = match parse(&["screen", "-s", "out/cap.png", "-o", "eDP-1", "--cursor"]).unwrap() {
        CliCommand::Screen(s) => s,
        other => panic!("expected Screen, got {other:?}"),
    };
    assert!(!scr.copy);
    assert_eq!(scr.save, SaveTarget::Path(PathBuf::from("out/cap.png")));
    assert_eq!(scr.output_name.as_deref(), Some("eDP-1"));
    assert!(scr.show_cursor);

    // `--save` followed by another flag falls back to DefaultDir and parses the next flag.
    let win = match parse(&["window", "-s", "--json", "-p", "--cursor"]).unwrap() {
        CliCommand::Window(w) => w,
        other => panic!("expected Window, got {other:?}"),
    };
    assert_eq!(win.save, SaveTarget::DefaultDir);
    assert!(win.json);
    assert!(win.pin);
    assert!(win.show_cursor);
    assert!(!win.copy);

    // Equals syntax for `--output=`, `--lang=`, and `--save=`.
    let reg = match parse(&["region", "--output=HDMI-A-1", "--lang=chi_sim+eng", "--save=x.png"])
        .unwrap()
    {
        CliCommand::Region(r) => r,
        other => panic!("expected Region, got {other:?}"),
    };
    assert_eq!(reg.output_name.as_deref(), Some("HDMI-A-1"));
    assert_eq!(reg.ocr_lang.as_deref(), Some("chi_sim+eng"));
    assert_eq!(reg.save, SaveTarget::Path(PathBuf::from("x.png")));
}

#[test]
fn rejects_empty_required_values_nul_paths_and_out_of_range_fps() {
    assert!(parse(&["region", "--output="]).is_err());
    assert!(parse(&["region", "--lang="]).is_err());
    assert!(parse(&["region", "--output"]).is_err());
    assert!(parse(&["region", "--lang"]).is_err());
    assert!(parse(&["screen", "--output="]).is_err());
    assert!(parse(&["screen", "-o"]).is_err());
    assert!(parse(&["edit", "a.png", "--output="]).is_err());
    assert!(parse(&["edit", "a.png", "-o"]).is_err());
    assert!(parse(&["pin", "a.png", "--opacity"]).is_err());
    assert!(parse(&["pin", "a.png", "--scale"]).is_err());
    assert!(parse(&["region", "--save=x\0y"]).is_err());
    assert!(parse(&["edit", "a\0b.png"]).is_err());
    assert!(parse(&["pin", "a\0b.png"]).is_err());
    assert!(parse(&["record", "--target="]).is_err());
    assert!(parse(&["record", "--output="]).is_err());
    assert!(parse(&["record", "--fps", "0"]).is_err());
    assert!(parse(&["record", "--fps", "241"]).is_err());
    assert!(parse(&["record", "--fps", "-1"]).is_err());
    assert!(parse(&["record", "--fps", "60.0"]).is_err());
    assert!(parse(&["record", "--fps", "abc"]).is_err());
    assert!(parse(&["record", "--fps", "4294967296"]).is_err());
    assert!(parse(&["record", "--audio", "bogus"]).is_err());
    assert!(parse(&["record", "--codec", "vp9"]).is_err());

    // Symmetric `--save` empty-value behavior: both `--save=` and `--save ""` resolve to
    // DefaultDir, and both preserve trailing flags without swallowing them.
    for args in [
        &["region", "--save="][..],
        &["region", "--save", ""][..],
        &["screen", "--save="][..],
        &["screen", "--save", ""][..],
        &["window", "--save="][..],
        &["window", "--save", ""][..],
    ] {
        match parse(args).unwrap() {
            CliCommand::Region(r) => assert_eq!(r.save, SaveTarget::DefaultDir, "{args:?}"),
            CliCommand::Screen(s) => assert_eq!(s.save, SaveTarget::DefaultDir, "{args:?}"),
            CliCommand::Window(w) => assert_eq!(w.save, SaveTarget::DefaultDir, "{args:?}"),
            other => panic!("unexpected command {other:?} for {args:?}"),
        }
    }
    match parse(&["region", "--save", "", "--json"]).unwrap() {
        CliCommand::Region(r) => {
            assert_eq!(r.save, SaveTarget::DefaultDir);
            assert!(r.json);
        }
        other => panic!("expected Region, got {other:?}"),
    }
    assert!(parse(&["region", "--save", "   "]).is_err());
    assert!(parse(&["region", "--save=   "]).is_err());

    // Symmetric dash-prefixed filename handling: both `--save -dash.png` and
    // `--save=-dash.png` accept `-dash.png`, while real/unknown flags stay unconsumed.
    for args in [
        &["region", "--save", "-dash.png"][..],
        &["region", "--save=-dash.png"][..],
    ] {
        match parse(args).unwrap() {
            CliCommand::Region(r) => {
                assert_eq!(r.save, SaveTarget::Path(PathBuf::from("-dash.png")), "{args:?}");
            }
            other => panic!("expected Region, got {other:?}"),
        }
    }
    match parse(&["region", "--save", "-c"]).unwrap() {
        CliCommand::Region(r) => {
            assert_eq!(r.save, SaveTarget::DefaultDir);
            assert!(r.copy);
        }
        other => panic!("expected Region, got {other:?}"),
    }
    assert!(parse(&["region", "--save", "--bogus"]).is_err());
    assert!(parse(&["region", "--save", "-x"]).is_err());

    // Required-value flags must reject flag-like tokens instead of consuming the next flag.
    for args in [
        &["region", "--output", "--json"][..],
        &["region", "--output", "-c"][..],
        &["region", "--lang", "--json"][..],
        &["screen", "--output", "--cursor"][..],
        &["edit", "a.png", "--output", "--json"][..],
        &["edit", "a.png", "-o", "-c"][..],
        &["pin", "a.png", "--opacity", "--json"][..],
        &["pin", "a.png", "--scale", "--json"][..],
        &["record", "--output", "--json"][..],
        &["record", "--target", "--json"][..],
        &["record", "--fps", "--json"][..],
        &["record", "--codec", "--json"][..],
        &["record", "--audio", "--json"][..],
    ] {
        assert!(parse(args).is_err(), "expected missing-value error for {args:?}");
    }
    // Dash-prefixed output path in `edit` remains accepted when not flag-like.
    match parse(&["edit", "a.png", "--output", "-dash.png"]).unwrap() {
        CliCommand::Edit(e) => assert_eq!(e.output, Some(PathBuf::from("-dash.png"))),
        other => panic!("expected Edit, got {other:?}"),
    }
}

#[test]
fn record_subcommand_parses_aliases_bounds_and_toggle_order() {
    let def = match parse(&["record"]).unwrap() {
        CliCommand::Record(cfg) => cfg,
        other => panic!("expected Record, got {other:?}"),
    };
    assert_eq!(def, RecordArgs::default());

    let cfg = match parse(&[
        "record",
        "-t",
        "portal",
        "-f",
        " 120 ",
        "-k",
        "hevc",
        "-a",
        "  BOTH  ",
        "-o",
        "clip.mp4",
        "--no-cursor",
        "--cursor",
        "--check",
        "--json",
    ])
    .unwrap()
    {
        CliCommand::Record(c) => c,
        other => panic!("expected Record, got {other:?}"),
    };
    assert_eq!(cfg.target, RecordTargetArg::Portal);
    assert_eq!(cfg.fps, 120);
    assert_eq!(cfg.codec, RecordCodecArg::Hevc);
    assert!(cfg.include_desktop_audio);
    assert!(cfg.include_microphone);
    assert_eq!(cfg.output, Some(PathBuf::from("clip.mp4")));
    assert!(cfg.show_cursor);
    assert!(cfg.check);
    assert!(cfg.json);

    // FPS inclusive boundaries (note: `parse_record_fps` trims and allows leading `+`).
    for (raw, expected) in [("1", 1), ("240", 240), ("+60", 60)] {
        match parse(&["record", &format!("--fps={raw}")]).unwrap() {
            CliCommand::Record(c) => assert_eq!(c.fps, expected),
            other => panic!("expected Record, got {other:?}"),
        }
    }

    // Audio alias matrix.
    for (spec, desktop, mic) in [
        ("none", false, false),
        ("off", false, false),
        ("desktop", true, false),
        ("output", true, false),
        ("mic", false, true),
        ("input", false, true),
        ("microphone", false, true),
        ("both", true, true),
        ("all", true, true),
    ] {
        match parse(&["record", &format!("--audio={spec}")]).unwrap() {
            CliCommand::Record(c) => {
                assert_eq!(c.include_desktop_audio, desktop, "spec={spec}");
                assert_eq!(c.include_microphone, mic, "spec={spec}");
            }
            other => panic!("expected Record, got {other:?}"),
        }
    }

    assert!(parse(&["record", "unexpected"]).is_err());
    assert!(parse(&["record", "--no-such-flag"]).is_err());
}

#[test]
fn edit_and_pin_positional_ordering_and_numeric_clamping_matrix() {
    // Positional after flags works for both `edit` and `pin`.
    match parse(&["edit", "--copy", "-o", "dst.png", "src.png"]).unwrap() {
        CliCommand::Edit(e) => {
            assert_eq!(e.file, PathBuf::from("src.png"));
            assert_eq!(e.output, Some(PathBuf::from("dst.png")));
            assert!(e.copy);
        }
        other => panic!("expected Edit, got {other:?}"),
    }
    assert!(parse(&["edit", "a.png", "b.png"]).is_err());
    assert!(parse(&["edit", "a.png", "--bogus"]).is_err());
    assert!(parse(&["pin", "a.png", "b.png"]).is_err());
    assert!(parse(&["pin", "a.png", "--bogus"]).is_err());

    // NOTE: Finite out-of-range `--opacity` and `--scale` values clamp silently instead of
    // returning an error, whereas NaN/Inf/empty/oversized tokens return Err.
    let opacity_cases: &[SpecPair<'_>] = &[
        ("0.25", 250),
        ("0.01", 250),
        ("-5", 250),
        ("75%", 750),
        ("1.0", 1000),
        ("999%", 1000),
    ];
    for &(raw, expected) in opacity_cases {
        match parse(&["pin", "--opacity", raw, "s.png"]).unwrap() {
            CliCommand::Pin(p) => assert_eq!(p.opacity_milli, Some(expected), "opacity={raw}"),
            other => panic!("expected Pin, got {other:?}"),
        }
    }

    let scale_cases: &[SpecPair<'_>] = &[
        ("0.25", 250),
        ("0.05", 250),
        ("150%", 1500),
        ("4.0", 4000),
        ("99.0", 4000),
    ];
    for &(raw, expected) in scale_cases {
        match parse(&["pin", &format!("--scale={raw}"), "s.png"]).unwrap() {
            CliCommand::Pin(p) => assert_eq!(p.scale_milli, Some(expected), "scale={raw}"),
            other => panic!("expected Pin, got {other:?}"),
        }
    }

    let oversized = "1".repeat(128);
    for bad in ["", "%", "NaN", "inf", "-inf", "abc", oversized.as_str()] {
        assert!(parse(&["pin", "s.png", "--opacity", bad]).is_err(), "opacity={bad}");
        assert!(parse(&["pin", "s.png", "--scale", bad]).is_err(), "scale={bad}");
    }
}

#[test]
fn canonical_bidi_c0_del_c1_unicode_ws_and_shell_metachar_matrix() {
    let controls = c0_del_c1_chars();
    assert_eq!(controls.len(), C0_DEL_C1_COUNT);

    // Every NUL position is rejected across all required-value and positional parsers.
    for payload in ["\0", "\0abc", "a\0b", "abc\0"] {
        assert!(parse(&["region", &format!("--output={payload}")]).is_err());
        assert!(parse(&["region", &format!("--lang={payload}")]).is_err());
        assert!(parse(&["region", &format!("--save={payload}")]).is_err());
        assert!(parse(&["edit", payload]).is_err());
        assert!(parse(&["pin", payload]).is_err());
        assert!(parse(&["record", &format!("--target={payload}")]).is_err());
        assert!(parse(&["record", &format!("--output={payload}")]).is_err());
    }

    // `validate_non_empty_no_nul` rejects all 64 non-NUL C0/DEL/C1 controls, the canonical
    // 17 Bidi/invisible format scalars, and ASCII/Unicode whitespace-only strings across parsers.
    for ch in controls.into_iter().filter(|&c| c != '\0') {
        let val = format!("a{ch}b");
        assert!(parse(&["region", &format!("--output={val}")]).is_err(), "U+{:04X}", ch as u32);
        assert!(parse(&["region", &format!("--save={val}")]).is_err(), "U+{:04X}", ch as u32);
        assert!(parse(&["region", "--save", &val]).is_err(), "U+{:04X}", ch as u32);
        assert!(parse(&["edit", &val]).is_err(), "U+{:04X}", ch as u32);
        assert!(parse(&["pin", &val]).is_err(), "U+{:04X}", ch as u32);
        assert!(parse(&["record", &format!("--target={val}")]).is_err(), "U+{:04X}", ch as u32);
    }
    for ch in CANONICAL_17_BIDI {
        let val = format!("pre{ch}post");
        assert!(parse(&["region", &format!("--output={val}")]).is_err(), "U+{:04X}", ch as u32);
        assert!(parse(&["region", &format!("--lang={val}")]).is_err(), "U+{:04X}", ch as u32);
        assert!(parse(&["region", &format!("--save={val}")]).is_err(), "U+{:04X}", ch as u32);
        assert!(parse(&["edit", &val]).is_err(), "U+{:04X}", ch as u32);
        assert!(parse(&["pin", &val]).is_err(), "U+{:04X}", ch as u32);
        assert!(parse(&["record", &format!("--output={val}")]).is_err(), "U+{:04X}", ch as u32);
    }
    for ws in [" ", "   ", "\t", "\n", "\r"].into_iter().map(str::to_string).chain(
        UNICODE_WHITESPACE.into_iter().map(|c| c.to_string()),
    ) {
        assert!(parse(&["region", &format!("--lang={ws}")]).is_err(), "ws={ws:?}");
        assert!(parse(&["region", &format!("--output={ws}")]).is_err(), "ws={ws:?}");
        assert!(parse(&["region", &format!("--save={ws}")]).is_err(), "ws={ws:?}");
        assert!(parse(&["region", "--save", &ws]).is_err(), "ws={ws:?}");
        assert!(parse(&["edit", &ws]).is_err(), "ws={ws:?}");
        assert!(parse(&["pin", &ws]).is_err(), "ws={ws:?}");
    }

    // Shell metacharacters and traversal tokens are preserved verbatim without shell expansion.
    for tricky in [
        "$(id).png",
        "`whoami`.png",
        "a'b\"c$d;e|f&g.png",
        "../shots/中文 截图.png",
        "dir\\name%20.png",
    ] {
        match parse(&["screen", "--save", tricky]).unwrap() {
            CliCommand::Screen(s) => assert_eq!(s.save, SaveTarget::Path(PathBuf::from(tricky))),
            other => panic!("expected Screen, got {other:?}"),
        }
    }
}

#[test]
fn save_target_and_capture_result_serde_contract() {
    assert!(!SaveTarget::None.is_enabled());
    assert!(SaveTarget::DefaultDir.is_enabled());
    assert!(SaveTarget::Path(PathBuf::from("x.png")).is_enabled());

    let cancelled = CaptureResult::cancelled("region");
    assert!(cancelled.cancelled);
    assert_eq!(cancelled.mode, "region");
    assert!(!cancelled.copied_image);
    assert!(!cancelled.pinned);
    let json = serde_json::to_string(&cancelled).unwrap();
    assert!(!json.contains("\"qr_text\""));
    assert!(!json.contains("\"qr_kind\""));
    assert!(!json.contains("\"qr_summary\""));
    let roundtrip: CaptureResult = serde_json::from_str(&json).unwrap();
    assert_eq!(roundtrip, cancelled);

    // Older JSON omitting `copied_qr_text` and `pinned` deserializes with `false` defaults.
    let minimal = r#"{
        "mode": "screen",
        "geometry": null,
        "physical_size": null,
        "saved_path": null,
        "copied_image": false,
        "ocr_text": null,
        "ocr_language": null,
        "copied_ocr_text": false,
        "annotations_count": 0,
        "cancelled": true
    }"#;
    let parsed: CaptureResult = serde_json::from_str(minimal).unwrap();
    assert!(!parsed.copied_qr_text);
    assert!(!parsed.pinned);
    assert_eq!(parsed.qr_text, None);
}
