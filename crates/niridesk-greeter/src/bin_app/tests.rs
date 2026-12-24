//! CLI parser and safety validation tests for `niridesk-greeter`.

use std::path::PathBuf;

use niridesk_design::ColorMode;
use niridesk_ipc::UiLocale;

use super::cli::parse_args_from;

#[test]
fn cli_parser_supports_all_greeter_flags_and_rejects_bad_values() {
    for bad in [
        vec!["--user"],
        vec!["--user", "--self-test"],
        vec!["--session"],
        vec!["--config-dir"],
        vec!["--preview-png"],
        vec!["--width", "0"],
        vec!["--height", "99999"],
        vec!["--scale", "NaN"],
        vec!["--locale", "fr_FR"],
        vec!["--state", "bogus"],
        vec!["--battery"],
        vec!["--battery", "101"],
        vec!["--battery", "-1"],
        vec!["--battery", "abc"],
        vec!["--unknown-flag"],
    ] {
        assert!(
            parse_args_from(bad.clone()).is_err(),
            "expected CLI error for {bad:?}"
        );
    }

    let valid = parse_args_from([
        "--user",
        "alice",
        "--session",
        "niri-session",
        "--config-dir",
        "/etc/niridesk-greeter",
        "--preview-png",
        "/tmp/greeter.png",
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
    ])
    .expect("valid CLI flags");

    assert_eq!(valid.user.as_deref(), Some("alice"));
    assert_eq!(valid.session.as_deref(), Some("niri-session"));
    assert_eq!(valid.config_dir, Some(PathBuf::from("/etc/niridesk-greeter")));
    assert_eq!(valid.preview_png, Some(PathBuf::from("/tmp/greeter.png")));
    assert_eq!(valid.width, Some(3840));
    assert_eq!(valid.height, Some(2160));
    assert_eq!(valid.scale, Some(1.25));
    assert_eq!(valid.preset.as_deref(), Some("miku_blueprint"));
    assert_eq!(valid.locale, Some(UiLocale::ZhCn));
    assert_eq!(valid.demo_state.as_deref(), Some("challenge"));
    assert_eq!(valid.demo_prompt.as_deref(), Some("Verification code:"));
    assert!(valid.caps_lock);
    assert_eq!(valid.demo_battery, Some(64));
    assert!(valid.demo_battery_charging);
    assert_eq!(valid.mode, Some(ColorMode::Dark));

    let alias = parse_args_from(["--render-preview", "/tmp/greeter-alias.png"])
        .expect("--render-preview alias must work");
    assert_eq!(
        alias.preview_png,
        Some(PathBuf::from("/tmp/greeter-alias.png"))
    );
}

#[test]
fn cli_parser_rejects_preview_pixel_bomb_above_64mp() {
    assert!(parse_args_from(["--width", "16384", "--height", "16384"]).is_err());
    let ok_8k = parse_args_from(["--width", "7680", "--height", "4320"])
        .expect("8K preview stays within 64 MP cap");
    assert_eq!(ok_8k.width, Some(7680));
    assert_eq!(ok_8k.height, Some(4320));
}

#[test]
fn cli_parser_rejects_nul_bytes_and_unsafe_username_chars() {
    for bad in [
        ["--user", "root/evil"],
        ["--user", "a b"],
        ["--user", "a\nb"],
        ["--preset", "foo\0bar"],
        ["--prompt", "hi\x07"],
    ] {
        assert!(parse_args_from(bad).is_err(), "expected error for {bad:?}");
    }
}
