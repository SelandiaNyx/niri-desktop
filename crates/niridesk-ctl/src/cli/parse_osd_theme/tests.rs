//! Unit tests for `parse_osd_theme` submodule parsers (`osd`, `scalars`, and `theme`).
//!
//! - **Owns**: Offline verification of bounds checks, shorthand fallbacks, flag parsing,
//!   positional rules, and error reporting for OSD and theme-reload CLI inputs.
//! - **Does NOT own**: Integration tests requiring a live daemon socket or compositor.
//! - **Safety & boundaries**: Pure in-memory unit tests; zero filesystem or subprocess I/O.

use niridesk_ipc::{DaemonRequest, DockEdge, OsdPayload, PerfMode, UiLocale};

use super::{parse_dock_edge_arg, parse_locale_strict, parse_osd_command, parse_theme_reload};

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

    assert!(parse_osd_command("osd", &args(&["volume", "151"])).is_err());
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

    assert!(parse_osd_command("osd", &args(&["brightness", "101%"])).is_err());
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
    assert!(parse_osd_command("osd", &args(&["unknown-only"])).is_err());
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
fn theme_reload_and_scalars_reject_invalid_inputs() {
    assert!(parse_theme_reload("theme-reload", &args(&["--preset="])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["--opacity=0.50"])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["--opacity=nan"])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["--font-scale=1.5"])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["--unknown"])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["nord", "invalid"])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["nord", "dark", "extra"])).is_err());

    assert_eq!(
        parse_dock_edge_arg("dock", "--edge", "bottom").expect("bottom edge"),
        DockEdge::Bottom
    );
    assert!(parse_dock_edge_arg("dock", "--edge", "diagonal").is_err());
    assert_eq!(
        parse_locale_strict("locale", "--locale", "en_US").expect("en_US locale"),
        UiLocale::EnUs
    );
    assert!(parse_locale_strict("locale", "--locale", "fr_FR").is_err());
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
    assert!(parse_osd_command("osd", &args(&["wallpaper", ""])).is_err());
    assert!(parse_osd_command("osd", &args(&["wallpaper", "/tmp/a\nb.png"])).is_err());
    assert!(parse_osd_command("osd", &args(&["wallpaper", "/tmp/a\u{202E}b.png"])).is_err());

    assert!(parse_theme_reload("theme-reload", &args(&["--preset", "   "])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["--preset=a\u{202E}b"])).is_err());
    assert!(parse_theme_reload("theme-reload", &args(&["a\x07b"])).is_err());
}
