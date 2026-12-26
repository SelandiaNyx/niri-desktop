//! CLI parser, safety validation, and headless preview runner tests for `niridesk-greeter`.
//!
//! - **Owns**: Deterministic pure-Rust edge-case tests for `cli::parse_args_from` and
//!   `preview::run_preview_png`.
//! - **Invariants**: Zero hardcoded host paths, zero `env::set_var`, zero Wayland/greetd display
//!   required, and RAII cleanup for all temporary files and symlinks.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::{ColorMode, CornerProfile};
use niridesk_greeter::{
    DesktopSession, GreeterConfigOptions, LoginUser, SessionKind, load_greeter_config,
};
use niridesk_ipc::UiLocale;

use super::cli::{CliOptions, MAX_PREVIEW_PIXELS, parse_args_from};
use super::preview::run_preview_png;

type DimensionCase = (i32, i32, bool);
type ArgSlice<'a> = &'a [&'a str];

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory rooted under `std::env::temp_dir()`, cleaned up on drop even on panic.
struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-greeter-{prefix}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cli_constants_and_defaults_satisfy_invariants() {
    const { assert!(MAX_PREVIEW_PIXELS == 64 * 1024 * 1024) };
    const { assert!(7680_u64 * 4320 <= MAX_PREVIEW_PIXELS) };
    const { assert!(8192_u64 * 8192 == MAX_PREVIEW_PIXELS) };
    const { assert!(16384_u64 * 16384 > MAX_PREVIEW_PIXELS) };

    let empty = parse_args_from::<[&str; 0], &str>([]).expect("empty argv must succeed");
    assert!(empty.user.is_none());
    assert!(empty.session.is_none());
    assert!(empty.config_dir.is_none());
    assert!(empty.preview_png.is_none());
    assert!(!empty.self_test);
    assert!(!empty.help);
    assert!(!empty.version);
    assert!(empty.width.is_none());
    assert!(empty.height.is_none());
    assert!(empty.scale.is_none());
    assert!(empty.preset.is_none());
    assert!(empty.corner_profile.is_none());
    assert!(empty.mode.is_none());
    assert!(empty.locale.is_none());
    assert!(empty.wallpaper.is_none());
    assert!(empty.demo_state.is_none());
    assert!(empty.demo_prompt.is_none());
    assert!(!empty.caps_lock);
    assert!(empty.demo_battery.is_none());
    assert!(!empty.demo_battery_charging);
}

#[test]
fn cli_parser_supports_all_greeter_flags_aliases_and_last_wins() {
    let tmp = TempDir::new("cli-flags");
    let cfg_dir = tmp.path().join("cfg");
    let png_path = tmp.path().join("greeter.png");
    let alias_png = tmp.path().join("greeter-alias.png");
    let wp_path = tmp.path().join("wall.png");

    let cfg_s = cfg_dir.to_string_lossy().into_owned();
    let png_s = png_path.to_string_lossy().into_owned();
    let alias_s = alias_png.to_string_lossy().into_owned();
    let wp_s = wp_path.to_string_lossy().into_owned();

    let valid = parse_args_from([
        "--user",
        "alice",
        "--session",
        "niri-session",
        "--config-dir",
        &cfg_s,
        "--preview-png",
        &png_s,
        "--wallpaper",
        &wp_s,
        "--width",
        "3840",
        "--height",
        "2160",
        "--scale",
        "1.25",
        "--preset",
        "miku_blueprint",
        "--corner-profile",
        "crisp",
        "--locale",
        "zh_CN",
        "--state",
        "challenge",
        "--prompt",
        "Verification code:",
        "--caps-lock",
        "--battery",
        "64",
        "--battery-charging",
        "--dark",
        "-h",
        "-V",
        "--self-test",
    ])
    .expect("valid CLI flags");

    assert_eq!(valid.user.as_deref(), Some("alice"));
    assert_eq!(valid.session.as_deref(), Some("niri-session"));
    assert_eq!(valid.config_dir.as_deref(), Some(cfg_dir.as_path()));
    assert_eq!(valid.preview_png.as_deref(), Some(png_path.as_path()));
    assert_eq!(valid.wallpaper.as_deref(), Some(wp_path.as_path()));
    assert_eq!(valid.width, Some(3840));
    assert_eq!(valid.height, Some(2160));
    assert_eq!(valid.scale, Some(1.25));
    assert_eq!(valid.preset.as_deref(), Some("miku_blueprint"));
    assert_eq!(valid.corner_profile, Some(CornerProfile::ArchitecturalCrisp));
    assert_eq!(valid.locale, Some(UiLocale::ZhCn));
    assert_eq!(valid.demo_state.as_deref(), Some("challenge"));
    assert_eq!(valid.demo_prompt.as_deref(), Some("Verification code:"));
    assert!(valid.caps_lock);
    assert_eq!(valid.demo_battery, Some(64));
    assert!(valid.demo_battery_charging);
    assert_eq!(valid.mode, Some(ColorMode::Dark));
    assert!(valid.help);
    assert!(valid.version);
    assert!(valid.self_test);

    // Last-flag-wins semantics + `--render-preview` alias + long `--help`/`--version`.
    let overridden = parse_args_from([
        "--preview-png",
        &png_s,
        "--render-preview",
        &alias_s,
        "--dark",
        "--light",
        "--width",
        "800",
        "--width",
        "1920",
        "--help",
        "--version",
    ])
    .expect("override CLI flags");
    assert_eq!(overridden.preview_png.as_deref(), Some(alias_png.as_path()));
    assert_eq!(overridden.mode, Some(ColorMode::Light));
    assert_eq!(overridden.width, Some(1920));
    assert!(overridden.help);
    assert!(overridden.version);

    // All 3 corner profiles (including case/alias tolerance) and all 8 preview states.
    for (slug, expected) in [
        ("soft", CornerProfile::SoftTactile),
        ("SOFT_TACTILE", CornerProfile::SoftTactile),
        ("crisp", CornerProfile::ArchitecturalCrisp),
        ("chamfer", CornerProfile::TechnicalChamfer),
        ("technical-chamfer", CornerProfile::TechnicalChamfer),
    ] {
        let opts = parse_args_from(["--corner-profile", slug]).unwrap();
        assert_eq!(opts.corner_profile, Some(expected));
    }

    for (raw, expected) in [
        ("zh_CN", UiLocale::ZhCn),
        ("zh-CN", UiLocale::ZhCn),
        ("en_US", UiLocale::EnUs),
        ("en_US.UTF-8", UiLocale::EnUs),
    ] {
        let opts = parse_args_from(["--locale", raw]).unwrap();
        assert_eq!(opts.locale, Some(expected));
    }

    for (raw, norm) in [
        ("idle", "idle"),
        ("  \u{00A0}IDLE\u{3000} ", "idle"),
        ("Typing", "typing"),
        ("VERIFYING", "verifying"),
        ("starting", "starting"),
        ("error", "error"),
        ("challenge", "challenge"),
        ("Confirm-Reboot", "confirm-reboot"),
        ("confirm-poweroff", "confirm-poweroff"),
    ] {
        let opts = parse_args_from(["--state", raw]).unwrap();
        assert_eq!(opts.demo_state.as_deref(), Some(norm));
    }
}

#[test]
fn cli_parser_rejects_missing_empty_dash_prefixed_and_unknown_values() {
    let value_flags = [
        "--user",
        "--session",
        "--config-dir",
        "--preview-png",
        "--render-preview",
        "--width",
        "--height",
        "--scale",
        "--preset",
        "--corner-profile",
        "--locale",
        "--wallpaper",
        "--prompt",
        "--state",
        "--battery",
    ];
    for flag in value_flags {
        for bad in [
            vec![flag],
            vec![flag, ""],
            vec![flag, "--self-test"],
            vec![flag, "-V"],
        ] {
            assert!(
                parse_args_from(bad.clone()).is_err(),
                "expected missing/invalid value error for {bad:?}"
            );
        }
    }
    for unknown in ["--unknown-flag", "-z", "positional", "--"] {
        assert!(parse_args_from([unknown]).is_err());
    }
}

#[test]
fn cli_parser_enforces_numeric_bounds_and_enum_rejections() {
    for (flag, ok_vals) in [
        ("--width", &["1", "16384"][..]),
        ("--height", &["1", "16384"][..]),
        ("--scale", &["0.25", "1", "1.25", "8.0"][..]),
        ("--battery", &["0", "50", "100"][..]),
    ] {
        for v in ok_vals {
            assert!(
                parse_args_from([flag, v]).is_ok(),
                "expected valid {flag} {v}"
            );
        }
    }

    let bad_cases: [ArgSlice<'_>; 43] = [
        &["--width", "0"],
        &["--width", "-1"],
        &["--width", "+1920"],
        &["--width", "16385"],
        &["--width", "2147483647"],
        &["--width", "-2147483648"],
        &["--width", "1.5"],
        &["--width", "1920px"],
        &["--height", "0"],
        &["--height", "+1080"],
        &["--height", "16385"],
        &["--height", "99999"],
        &["--height", "abc"],
        &["--scale", "NaN"],
        &["--scale", "inf"],
        &["--scale", "-inf"],
        &["--scale", "0.0"],
        &["--scale", "-0.0"],
        &["--scale", "-1.0"],
        &["--scale", "+1.25"],
        &["--scale", "+1"],
        &["--scale", "1e0"],
        &["--scale", "1."],
        &["--scale", ".5"],
        &["--scale", "1.2.3"],
        &["--scale", " 1.0"],
        &["--scale", "0.2499"],
        &["--scale", "8.0001"],
        &["--scale", "1.5x"],
        &["--battery", "-1"],
        &["--battery", "+50"],
        &["--battery", "101"],
        &["--battery", "255"],
        &["--battery", "256"],
        &["--battery", "50.0"],
        &["--battery", "50%"],
        &["--battery", "abc"],
        &["--corner-profile", "round"],
        &["--corner-profile", "square"],
        &["--locale", "fr_FR"],
        &["--locale", "system"],
        &["--state", "bogus"],
        &["--state", "confirm"],
    ];
    for bad in bad_cases {
        assert!(
            parse_args_from(bad.iter().copied()).is_err(),
            "expected error for {bad:?}"
        );
    }
}

#[test]
fn cli_parser_enforces_exact_64mp_pixel_bomb_boundary() {
    let cases: [DimensionCase; 7] = [
        (8192, 8192, true),
        (8192, 8193, false),
        (8193, 8192, false),
        (16384, 4096, true),
        (16384, 4097, false),
        (7680, 4320, true),
        (16384, 16384, false),
    ];
    for (w, h, should_pass) in cases {
        let ws = w.to_string();
        let hs = h.to_string();
        let res = parse_args_from(["--width", &ws, "--height", &hs]);
        assert_eq!(
            res.is_ok(),
            should_pass,
            "unexpected result for {w}x{h}: {res:?}"
        );
    }

    // Single-dimension overrides combined with default 3840x2160 stay <= 64 MP.
    assert!(parse_args_from(["--width", "16384"]).is_ok());
    assert!(parse_args_from(["--height", "16384"]).is_ok());
}

#[test]
fn cli_parser_rejects_nul_bytes_across_every_value_flag() {
    let flags = [
        "--user",
        "--session",
        "--config-dir",
        "--preview-png",
        "--render-preview",
        "--width",
        "--height",
        "--scale",
        "--preset",
        "--corner-profile",
        "--locale",
        "--wallpaper",
        "--prompt",
        "--state",
        "--battery",
    ];
    for flag in flags {
        let err = parse_args_from([flag, "safe\0evil"]).expect_err("NUL must be rejected");
        assert!(err.contains("NUL"), "unexpected error for {flag}: {err}");
    }
}

#[test]
fn cli_parser_rejects_unsafe_username_and_prompt_control_or_bidi_chars() {
    const ALL_17_INVISIBLE_CHARS: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];

    for bad_user in [
        "root/evil",
        "root\\evil",
        ".",
        "..",
        "alice:root",
        "a b",
        "a\tb",
        "a\nb",
        "a\rb",
        "a\u{000B}b",
        "a\u{000C}b",
        "a\u{0085}b",
        "a\u{00A0}b",
        "a\u{2003}b",
        "a\u{3000}b",
        "a\x01b",
        "a\x07b",
        "a\x1bb",
        "a\x7fb",
        "a\u{009F}b",
    ] {
        assert!(
            parse_args_from(["--user", bad_user]).is_err(),
            "expected --user error for {bad_user:?}"
        );
    }

    // Legitimate dotted/hyphenated Unix usernames remain accepted.
    for ok_user in ["alice.smith", "systemd-user", "svc_01"] {
        let parsed = parse_args_from(["--user", ok_user]).expect("valid username");
        assert_eq!(parsed.user.as_deref(), Some(ok_user));
    }

    for bad_prompt in [
        "hi\x07",
        "hi\x08",
        "hi\x1b[31m",
        "hi\x7f",
        "line1\nline2",
        "line1\rline2",
        "col1\tcol2",
        "hi\u{0085}there",
        "hi\u{009F}there",
    ] {
        assert!(
            parse_args_from(["--prompt", bad_prompt]).is_err(),
            "expected --prompt error for {bad_prompt:?}"
        );
    }

    for ch in ALL_17_INVISIBLE_CHARS {
        let bad_user = format!("alice{ch}bob");
        let bad_prompt = format!("OTP{ch}:");
        assert!(
            parse_args_from(["--user", &bad_user]).is_err(),
            "expected --user error for invisible/bidi U+{:04X}",
            ch as u32
        );
        assert!(
            parse_args_from(["--prompt", &bad_prompt]).is_err(),
            "expected --prompt error for invisible/bidi U+{:04X}",
            ch as u32
        );
    }

    let ok_prompt = parse_args_from(["--prompt", "请输入动态验证码 / OTP:"]).unwrap();
    assert_eq!(ok_prompt.demo_prompt.as_deref(), Some("请输入动态验证码 / OTP:"));
}

#[test]
fn preview_runner_handles_missing_path_valid_render_and_symlink_rejection() {
    let tmp = TempDir::new("preview-runner");
    let visual = load_greeter_config(&GreeterConfigOptions {
        config_dir: Some(tmp.path().join("missing-cfg")),
        locale_override: Some(UiLocale::EnUs),
        ..Default::default()
    });
    let users = vec![LoginUser {
        username: "alice".to_string(),
        display_name: Some("Alice".to_string()),
        uid: Some(1000),
    }];
    let sessions = vec![DesktopSession {
        id: "niri".to_string(),
        name: "Niri".to_string(),
        exec_raw: "niri-session".to_string(),
        command: vec!["niri-session".to_string()],
        desktop_names: vec!["niri".to_string()],
        kind: SessionKind::Wayland,
        source_path: None,
    }];

    // Missing `--preview-png` returns exit code 2 without touching disk.
    let no_out = CliOptions::default();
    assert_eq!(
        run_preview_png(&no_out, &visual, &users, 0, &sessions, 0),
        ExitCode::from(2)
    );

    // Valid offscreen PNG render works headless, writes 0600, and emits a real PNG signature.
    let out_png = tmp.path().join("preview.png");
    let ok_opts = CliOptions {
        preview_png: Some(out_png.clone()),
        width: Some(160),
        height: Some(90),
        scale: Some(1.0),
        demo_state: Some("challenge".to_string()),
        demo_prompt: Some("OTP:".to_string()),
        caps_lock: true,
        demo_battery: Some(72),
        demo_battery_charging: true,
        ..Default::default()
    };
    assert_eq!(
        run_preview_png(&ok_opts, &visual, &users, 0, &sessions, 0),
        ExitCode::SUCCESS
    );
    let meta = fs::symlink_metadata(&out_png).expect("preview png metadata");
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    let bytes = fs::read(&out_png).expect("read preview png");
    assert!(bytes.len() > 128);
    assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n");

    // Symlink target must be rejected with exit code 1 without modifying the canary file.
    let canary = tmp.path().join("canary.png");
    fs::write(&canary, b"CANARY").unwrap();
    let sym_out = tmp.path().join("sym-preview.png");
    symlink(&canary, &sym_out).unwrap();
    let sym_opts = CliOptions {
        preview_png: Some(sym_out),
        width: Some(160),
        height: Some(90),
        scale: Some(1.0),
        ..Default::default()
    };
    assert_eq!(
        run_preview_png(&sym_opts, &visual, &users, 0, &sessions, 0),
        ExitCode::from(1)
    );
    assert_eq!(fs::read(&canary).unwrap(), b"CANARY");

    // Missing parent directory is auto-created by `atomic_write_bytes_strict`.
    let nested_out = tmp.path().join("auto-created/out.png");
    let nested_opts = CliOptions {
        preview_png: Some(nested_out.clone()),
        width: Some(160),
        height: Some(90),
        scale: Some(1.0),
        ..Default::default()
    };
    assert_eq!(
        run_preview_png(&nested_opts, &visual, &users, 0, &sessions, 0),
        ExitCode::SUCCESS
    );
    assert!(nested_out.is_file());

    // Non-directory parent (an existing regular file) fails cleanly with exit code 1.
    let file_as_parent = CliOptions {
        preview_png: Some(canary.join("out.png")),
        width: Some(160),
        height: Some(90),
        scale: Some(1.0),
        ..Default::default()
    };
    assert_eq!(
        run_preview_png(&file_as_parent, &visual, &users, 0, &sessions, 0),
        ExitCode::from(1)
    );
}
