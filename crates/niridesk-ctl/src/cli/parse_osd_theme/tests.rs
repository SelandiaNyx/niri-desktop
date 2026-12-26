//! Unit tests for `parse_osd_theme` submodule parsers (`osd`, `scalars`, and `theme`).
//!
//! - **Owns**: Offline verification of numeric boundary values, empty/whitespace flags,
//!   duplicate flags (last-wins), trailing unexpected args, shorthand fallbacks, control/Bidi
//!   rejection, error sanitization, and scalar validators for OSD and theme-reload CLI inputs.
//! - **Does NOT own**: Integration tests requiring a live daemon socket or compositor.
//! - **Safety & boundaries**: Pure in-memory unit tests; zero filesystem or subprocess I/O.

use niridesk_ipc::{DaemonRequest, DockEdge, OsdPayload, PerfMode, UiLocale};

use super::scalars::{
    normalize_preset_id, parse_corner_profile_arg, parse_eye_care_arg, parse_ratio_in_range,
};
use super::{parse_dock_edge_arg, parse_locale_strict, parse_osd_command, parse_theme_reload};

const ALL_BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn osd_volume_and_brightness_enforce_bounds_and_flags() {
    let vol = parse_osd_command("osd", &args(&["vol", "125%", "--muted", "--device", "DAC"]))
        .expect("valid volume OSD");
    assert_eq!(
        vol,
        OsdPayload::Volume {
            percent: 125,
            muted: true,
            device_label: Some("DAC".to_string()),
        }
    );

    assert_eq!(
        parse_osd_command("osd", &args(&["volume"])).expect("default volume"),
        OsdPayload::Volume {
            percent: 65,
            muted: false,
            device_label: None,
        }
    );
    for (raw, expected) in [("0", 0), ("0%", 0), ("100", 100), ("100%", 100), ("150", 150), ("150%", 150), (" 42% ", 42)] {
        assert_eq!(
            parse_osd_command("osd", &args(&["vol", raw])).expect("valid volume boundary"),
            OsdPayload::Volume {
                percent: expected,
                muted: false,
                device_label: None,
            },
            "raw={raw:?}"
        );
    }
    for bad in ["151", "151%", "-1", "-1%", "65536", "", "   ", "%", "  %", "50%%"] {
        assert!(
            parse_osd_command("osd", &args(&["volume", bad])).is_err(),
            "volume {bad:?} must fail"
        );
    }
    assert!(parse_osd_command("osd", &args(&["volume", "--device"])).is_err());

    let br = parse_osd_command("osd", &args(&["backlight", "80%", "--output", "DP-1"]))
        .expect("valid brightness OSD");
    assert_eq!(
        br,
        OsdPayload::Brightness {
            percent: 80,
            output_name: Some("DP-1".to_string()),
        }
    );
    assert_eq!(
        parse_osd_command("osd", &args(&["brightness"])).expect("default brightness"),
        OsdPayload::Brightness {
            percent: 100,
            output_name: None,
        }
    );
    for (raw, expected) in [("0", 0), ("0%", 0), ("100", 100), ("100%", 100), (" 50% ", 50)] {
        assert_eq!(
            parse_osd_command("osd", &args(&["brightness", raw])).expect("valid brightness"),
            OsdPayload::Brightness {
                percent: expected,
                output_name: None,
            },
            "raw={raw:?}"
        );
    }
    for bad in ["101", "101%", "-1", "256", "", "   ", "%", "50%%"] {
        assert!(
            parse_osd_command("osd", &args(&["brightness", bad])).is_err(),
            "brightness {bad:?} must fail"
        );
    }
    assert!(parse_osd_command("osd", &args(&["brightness", "--output"])).is_err());
    assert!(parse_osd_command("osd", &args(&[])).is_err());
}

#[test]
fn osd_perf_custom_and_shorthand_fallback() {
    let perf = parse_osd_command("osd", &args(&["perf", "gaming", "--auto"])).expect("perf OSD");
    assert_eq!(
        perf,
        OsdPayload::PerformanceMode {
            mode: PerfMode::Gaming,
            auto_enabled: true,
        }
    );
    assert_eq!(
        parse_osd_command("osd", &args(&["performance"])).expect("default perf"),
        OsdPayload::PerformanceMode {
            mode: PerfMode::Balanced,
            auto_enabled: false,
        }
    );
    assert_eq!(
        parse_osd_command("osd", &args(&["perf", "eco", "auto"])).expect("perf auto token"),
        OsdPayload::PerformanceMode {
            mode: PerfMode::Eco,
            auto_enabled: true,
        }
    );
    for bad in ["", "   ", "turbo"] {
        assert!(parse_osd_command("osd", &args(&["perf", bad])).is_err());
    }

    let custom = parse_osd_command(
        "osd",
        &args(&["custom", "--icon", "camera-photo", "--progress", "1.4", "Saved"]),
    )
    .expect("custom OSD");
    assert_eq!(
        custom,
        OsdPayload::Custom {
            icon: "camera-photo".to_string(),
            label: "Saved".to_string(),
            progress: Some(1.0),
        }
    );
    assert_eq!(
        parse_osd_command("osd", &args(&["custom"])).expect("default custom"),
        OsdPayload::Custom {
            icon: "dialog-information-symbolic".to_string(),
            label: "NiriDesk".to_string(),
            progress: None,
        }
    );
    for (raw, expected) in [("0.0", 0.0), ("1.0", 1.0), ("1.01", 1.0), ("-0.01", 0.0), ("-1", 0.0)] {
        assert_eq!(
            parse_osd_command("osd", &args(&["custom", "--progress", raw, "L"]))
                .expect("clamped progress"),
            OsdPayload::Custom {
                icon: "dialog-information-symbolic".to_string(),
                label: "L".to_string(),
                progress: Some(expected),
            },
            "raw={raw:?}"
        );
    }
    assert!(parse_osd_command("osd", &args(&["custom", "--icon"])).is_err());
    assert!(parse_osd_command("osd", &args(&["custom", "--progress"])).is_err());
    for bad in ["", "   ", "NaN", "nan", "inf", "-inf", "infinity", "-infinity"] {
        assert!(
            parse_osd_command("osd", &args(&["custom", "--progress", bad, "L"])).is_err(),
            "custom --progress {bad:?} must fail"
        );
    }

    let shorthand = parse_osd_command("osd", &args(&["battery", "88%", "-0.2"]))
        .expect("shorthand custom OSD");
    assert_eq!(
        shorthand,
        OsdPayload::Custom {
            icon: "battery".to_string(),
            label: "88%".to_string(),
            progress: Some(0.0),
        }
    );
    assert_eq!(
        parse_osd_command("osd", &args(&["battery", "100%", "1.01", "ignored-extra"]))
            .expect("shorthand clamp"),
        OsdPayload::Custom {
            icon: "battery".to_string(),
            label: "100%".to_string(),
            progress: Some(1.0),
        }
    );
    assert_eq!(
        parse_osd_command("osd", &args(&["battery", "0%", "0.0"])).expect("shorthand zero"),
        OsdPayload::Custom {
            icon: "battery".to_string(),
            label: "0%".to_string(),
            progress: Some(0.0),
        }
    );
    assert!(parse_osd_command("osd", &args(&["unknown-only"])).is_err());
}

#[test]
fn osd_boolean_media_and_duplicate_flag_behavior() {
    assert_eq!(
        parse_osd_command("osd", &args(&["mic"])).expect("mic default"),
        OsdPayload::MicMute { muted: true }
    );
    assert_eq!(
        parse_osd_command("osd", &args(&["mic-mute", "unmuted"])).expect("mic off"),
        OsdPayload::MicMute { muted: false }
    );
    assert_eq!(
        parse_osd_command("osd", &args(&["idle"])).expect("idle default"),
        OsdPayload::IdleInhibit { active: true }
    );
    assert_eq!(
        parse_osd_command("osd", &args(&["awake", "0"])).expect("awake off"),
        OsdPayload::IdleInhibit { active: false }
    );
    assert_eq!(
        parse_osd_command("osd", &args(&["dnd"])).expect("dnd default"),
        OsdPayload::DoNotDisturb { enabled: true }
    );
    assert_eq!(
        parse_osd_command("osd", &args(&["dnd", "no"])).expect("dnd off"),
        OsdPayload::DoNotDisturb { enabled: false }
    );
    for kind in ["mic", "idle", "dnd"] {
        for bad in ["", "   ", "maybe"] {
            assert!(
                parse_osd_command("osd", &args(&[kind, bad])).is_err(),
                "{kind} {bad:?} must fail"
            );
        }
    }

    assert_eq!(
        parse_osd_command("osd", &args(&["media"])).expect("media default"),
        OsdPayload::MediaPlayback {
            title: "Media Playback".to_string(),
            artist: String::new(),
            playing: true,
        }
    );
    assert_eq!(
        parse_osd_command("osd", &args(&["media", "Track", "--paused"]))
            .expect("media flag filtered from artist"),
        OsdPayload::MediaPlayback {
            title: "Track".to_string(),
            artist: String::new(),
            playing: false,
        }
    );
    assert_eq!(
        parse_osd_command("osd", &args(&["media", "Track", "Artist", "paused"]))
            .expect("media paused word"),
        OsdPayload::MediaPlayback {
            title: "Track".to_string(),
            artist: "Artist".to_string(),
            playing: false,
        }
    );

    assert_eq!(
        parse_osd_command(
            "osd",
            &args(&["vol", "20", "80%", "--muted", "--unmuted", "--device", "A", "--device", "B"]),
        )
        .expect("duplicate volume flags last wins"),
        OsdPayload::Volume {
            percent: 80,
            muted: false,
            device_label: Some("B".to_string()),
        }
    );
    assert_eq!(
        parse_osd_command(
            "osd",
            &args(&["brightness", "10", "90%", "--output", "eDP-1", "--output", "DP-1"]),
        )
        .expect("duplicate brightness flags last wins"),
        OsdPayload::Brightness {
            percent: 90,
            output_name: Some("DP-1".to_string()),
        }
    );
    assert_eq!(
        parse_osd_command(
            "osd",
            &args(&[
                "custom", "--icon", "a", "--icon", "b", "--progress", "0.2", "--progress", "0.8",
                "first", "second",
            ]),
        )
        .expect("duplicate custom flags last wins"),
        OsdPayload::Custom {
            icon: "b".to_string(),
            label: "second".to_string(),
            progress: Some(0.8),
        }
    );
}

#[test]
fn theme_reload_parses_flags_percent_ratios_and_clears_opacity() {
    let req = parse_theme_reload(
        "theme-reload",
        &args(&[
            "--preset=  nord  ",
            "--light",
            "--edge=left",
            "--eye-care=comfort",
            "--corner=soft_tactile",
            "--locale=zh_CN",
            "--opacity=85%",
            "--font-scale",
            "110%",
            "--reduced-motion",
            "--clear-opacity",
        ]),
    )
    .expect("valid theme reload");

    match req {
        DaemonRequest::ReloadTheme {
            preset,
            dark,
            eye_care,
            corner_profile,
            rail_edge,
            locale,
            opacity_override,
            font_scale,
            reduced_motion,
            clear_opacity_override,
            ..
        } => {
            assert_eq!(preset.as_deref(), Some("nordic_frost"));
            assert_eq!(dark, Some(false));
            assert_eq!(eye_care.as_deref(), Some("comfort"));
            assert_eq!(corner_profile.as_deref(), Some("soft_tactile"));
            assert_eq!(rail_edge, Some(DockEdge::Left));
            assert_eq!(locale, Some(UiLocale::ZhCn));
            assert_eq!(opacity_override, None);
            assert_eq!(font_scale, Some(1.1));
            assert_eq!(reduced_motion, Some(true));
            assert!(clear_opacity_override);
        }
        other => panic!("unexpected request: {other:?}"),
    }
}

#[test]
fn theme_reload_duplicate_flags_and_clear_opacity_ordering() {
    let req = parse_theme_reload(
        "theme-reload",
        &args(&[
            "--preset",
            "nord",
            "-p",
            "tokyo_night",
            "--preset=sora",
            "--dark",
            "--light",
            "--dark",
            "--edge",
            "left",
            "--rail-edge=top",
            "--eye-care",
            "comfort",
            "--eye-care=night_warm",
            "--corner",
            "soft_tactile",
            "--corner-profile=technical_chamfer",
            "--locale",
            "en_US",
            "--locale=zh_CN",
            "--reduced-motion",
            "--no-reduced-motion",
            "--clear-opacity",
            "--opacity=0.80",
            "--opacity=0.90",
            "--font-scale=0.90",
            "--font-scale=1.20",
        ]),
    )
    .expect("duplicate theme-reload flags");

    match req {
        DaemonRequest::ReloadTheme {
            preset,
            dark,
            eye_care,
            corner_profile,
            rail_edge,
            locale,
            opacity_override,
            font_scale,
            reduced_motion,
            clear_opacity_override,
            ..
        } => {
            assert_eq!(preset.as_deref(), Some("sora"));
            assert_eq!(dark, Some(true));
            assert_eq!(eye_care.as_deref(), Some("night_warm"));
            assert_eq!(corner_profile.as_deref(), Some("technical_chamfer"));
            assert_eq!(rail_edge, Some(DockEdge::Top));
            assert_eq!(locale, Some(UiLocale::ZhCn));
            assert_eq!(opacity_override, Some(0.9));
            assert_eq!(font_scale, Some(1.2));
            assert_eq!(reduced_motion, Some(false));
            assert!(clear_opacity_override);
        }
        other => panic!("unexpected request: {other:?}"),
    }
}

#[test]
fn scalar_ratios_and_theme_reload_enforce_exact_boundaries() {
    assert_eq!(
        parse_ratio_in_range("t", "--r", "0.0", 0.0, 1.0).expect("0.0"),
        0.0
    );
    assert_eq!(
        parse_ratio_in_range("t", "--r", "1.0", 0.0, 1.0).expect("1.0"),
        1.0
    );
    assert_eq!(
        parse_ratio_in_range("t", "--r", "0.649995", 0.65, 1.0).expect("within tolerance low"),
        0.65
    );
    assert_eq!(
        parse_ratio_in_range("t", "--r", "1.000005", 0.65, 1.0).expect("within tolerance high"),
        1.0
    );
    for bad in ["1.01", "101%", "-1", "0.64998", "1.00002", "NaN", "nan", "inf", "-inf", "", "   ", "%", "  %", "0.8%%"] {
        assert!(
            parse_ratio_in_range("t", "--r", bad, 0.65, 1.0).is_err(),
            "ratio {bad:?} must fail"
        );
    }

    for ok in ["0.65", "65%", "1.0", "100%"] {
        assert!(
            parse_theme_reload("theme-reload", &args(&["--opacity", ok])).is_ok(),
            "--opacity {ok:?} must succeed"
        );
    }
    for bad in ["0.0", "0.64", "1.01", "101%", "-1", "100", "NaN", "inf", "-inf", "", "   "] {
        assert!(
            parse_theme_reload("theme-reload", &args(&["--opacity", bad])).is_err(),
            "--opacity {bad:?} must fail"
        );
    }

    for ok in ["0.85", "85%", "1.35", "135%"] {
        assert!(
            parse_theme_reload("theme-reload", &args(&["--font-scale", ok])).is_ok(),
            "--font-scale {ok:?} must succeed"
        );
    }
    for bad in ["0.0", "0.84", "1.36", "1.50", "-1", "NaN", "inf", "-inf", "", "   "] {
        assert!(
            parse_theme_reload("theme-reload", &args(&["--font-scale", bad])).is_err(),
            "--font-scale {bad:?} must fail"
        );
    }

    assert_eq!(parse_eye_care_arg("t", "night-warm").expect("night-warm"), "night_warm");
    assert!(parse_eye_care_arg("t", "  ").is_err());
    assert_eq!(
        parse_corner_profile_arg("t", "chamfer").expect("chamfer"),
        "technical_chamfer"
    );
    assert!(parse_corner_profile_arg("t", "sharp").is_err());
    assert_eq!(normalize_preset_id("  nord  "), "nordic_frost");
    assert_eq!(normalize_preset_id("  custom-x  "), "custom-x");
}

#[test]
fn theme_reload_and_scalars_reject_invalid_missing_and_trailing_inputs() {
    for missing in [
        &["--preset"][..],
        &["-p"],
        &["--preset="],
        &["--preset=   "],
        &["--edge"],
        &["--rail-edge"],
        &["--edge="],
        &["--rail-edge="],
        &["--eye-care"],
        &["--eye-care="],
        &["--corner"],
        &["--corner-profile"],
        &["--corner="],
        &["--corner-profile="],
        &["--locale"],
        &["--locale="],
        &["--opacity"],
        &["--opacity="],
        &["--opacity=   "],
        &["--font-scale"],
        &["--font-scale="],
        &["--font-scale=   "],
        &["--"],
        &["-"],
        &[""],
        &["   "],
    ] {
        assert!(
            parse_theme_reload("theme-reload", &args(missing)).is_err(),
            "missing/empty args {missing:?} must fail"
        );
    }

    assert!(parse_theme_reload("theme-reload", &args(&["--opacity=0.50"])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["--opacity=nan"])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["--font-scale=1.5"])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["--unknown"])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["nord", "invalid"])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["nord", "dark", "extra"])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["dark", "light", "extra"])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["nord", "light", "dark"])).is_err());

    assert_eq!(
        parse_dock_edge_arg("dock", "--edge", "bottom").expect("bottom edge"),
        DockEdge::Bottom
    );
    assert!(parse_dock_edge_arg("dock", "--edge", "diagonal").is_err());
    assert_eq!(
        parse_locale_strict("locale", "--locale", "en_US").expect("en_US locale"),
        UiLocale::EnUs
    );
    assert_eq!(
        parse_locale_strict("locale", "--locale", "zh_CN.UTF-8").expect("zh_CN.UTF-8 locale"),
        UiLocale::ZhCn
    );
    for bad in ["fr_FR", "", "   ", "system", "ja_JP"] {
        assert!(
            parse_locale_strict("locale", "--locale", bad).is_err(),
            "locale {bad:?} must fail"
        );
    }
}

#[test]
fn osd_and_theme_reject_non_finite_floats_double_percent_and_bidi_inputs() {
    for bad in ["NaN", "nan", "inf", "-inf"] {
        assert!(
            parse_osd_command("osd", &args(&["custom", "--progress", bad, "Label"])).is_err(),
            "osd custom --progress {bad} must fail"
        );
        let shorthand =
            parse_osd_command("osd", &args(&["battery", "80%", bad])).expect("shorthand parses");
        assert_eq!(
            shorthand,
            OsdPayload::Custom {
                icon: "battery".to_string(),
                label: "80%".to_string(),
                progress: None,
            }
        );
    }
    assert!(parse_osd_command("osd", &args(&["volume", "50%%"])).is_err());
    assert!(parse_osd_command("osd", &args(&["brightness", "50%%"])).is_err());
    assert!(parse_osd_command("osd", &args(&["wallpaper"])).is_err());
    assert!(parse_osd_command("osd", &args(&["wallpaper", ""])).is_err());

    for ch in ALL_BIDI_17 {
        assert!(
            parse_osd_command("osd", &args(&["wallpaper", &format!("/tmp/a{ch}b.png")])).is_err(),
            "wallpaper accepted Bidi char U+{:04X}",
            ch as u32
        );
        assert!(
            parse_theme_reload("theme-reload", &args(&[&format!("--preset=a{ch}b")])).is_err(),
            "--preset= accepted Bidi char U+{:04X}",
            ch as u32
        );
        assert!(
            parse_theme_reload("theme-reload", &args(&[&format!("a{ch}b")])).is_err(),
            "positional preset accepted Bidi char U+{:04X}",
            ch as u32
        );
    }
    for ctrl in ['\0', '\x07', '\n', '\r', '\t', '\x1b', '\x7f', '\u{0085}', '\u{009B}'] {
        assert!(
            parse_osd_command("osd", &args(&["wallpaper", &format!("/tmp/a{ctrl}b.png")])).is_err(),
            "wallpaper accepted control char U+{:04X}",
            ctrl as u32
        );
        assert!(
            parse_theme_reload("theme-reload", &args(&["-p", &format!("a{ctrl}b")])).is_err(),
            "-p accepted control char U+{:04X}",
            ctrl as u32
        );
    }

    assert!(parse_theme_reload("theme-reload", &args(&["--preset", "   "])).is_err());

    let err = parse_osd_command("osd\u{202E}", &args(&["\x1b[31mbad\u{202E}\x07"]))
        .expect_err("must fail");
    let rendered = err.to_string();
    assert!(rendered.chars().all(|c| !c.is_control() && !ALL_BIDI_17.contains(&c)));
}

#[test]
fn parse_ratio_in_range_guards_inverted_and_non_finite_bounds() {
    // Narrow inversion within 1e-5 tolerance used to slip past value checks and panic in clamp().
    assert!(parse_ratio_in_range("theme-reload", "--opacity", "0.500005", 0.50001, 0.5).is_err());
    assert!(parse_ratio_in_range("theme-reload", "--opacity", "0.7", 0.9, 0.5).is_err());
    assert!(parse_ratio_in_range("theme-reload", "--opacity", "0.5", f32::NAN, 1.0).is_err());
    assert!(parse_ratio_in_range("theme-reload", "--opacity", "0.5", 0.0, f32::NAN).is_err());
    assert!(parse_ratio_in_range("theme-reload", "--opacity", "0.5", f32::NAN, f32::NAN).is_err());
    assert!(
        parse_ratio_in_range("theme-reload", "--opacity", "0.5", f32::NEG_INFINITY, 1.0).is_err()
    );
    assert!(parse_ratio_in_range("theme-reload", "--opacity", "0.5", 0.0, f32::INFINITY).is_err());

    // Valid equal and boundary ranges continue to clamp cleanly without behavior change.
    assert_eq!(
        parse_ratio_in_range("theme-reload", "--opacity", "0.5", 0.5, 0.5).expect("equal bounds"),
        0.5
    );
    assert_eq!(
        parse_ratio_in_range("theme-reload", "--opacity", "0.649995", 0.65, 1.0)
            .expect("lower tolerance"),
        0.65
    );
    assert_eq!(
        parse_ratio_in_range("theme-reload", "--opacity", "100.0005%", 0.65, 1.0)
            .expect("upper tolerance"),
        1.0
    );
}
