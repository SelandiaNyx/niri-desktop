//! Unit tests for `writers::im_media_monitors`.

use std::collections::BTreeMap;

use super::btop_cava::sync_btop_conf;
use super::fcitx5::{render_fcitx5_theme, sync_fcitx5_classicui_conf};
use super::mpv::mpv_argb_quoted;
use crate::contrast::Rgb;
use crate::tokens::{ColorMode, EyeCareMode};
use crate::writers::atomic_io::DesignWriteError;

#[test]
fn sync_fcitx5_classicui_conf_writes_managed_keys_and_preserves_other_sections() {
    let theme =
        crate::presets::default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);
    let bundle = render_fcitx5_theme(&theme, 1.25).expect("valid scale");
    assert_eq!(
        bundle.classicui_keys.get("Theme").map(String::as_str),
        Some("niridesk")
    );

    let fresh = sync_fcitx5_classicui_conf(None, &bundle.classicui_keys);
    assert!(fresh.contains("Theme=niridesk"));
    assert!(fresh.contains("PerScreenDPI=True"));

    let existing = "\
# User classicui header
Vertical Candidate List=False
Theme=default
[CustomSection]
UserFlag=42
";
    let updated = sync_fcitx5_classicui_conf(Some(existing), &bundle.classicui_keys);
    assert!(updated.contains("# User classicui header"));
    assert!(updated.contains("Vertical Candidate List=False"));
    assert!(updated.contains("Theme=niridesk"));
    assert!(!updated.contains("Theme=default"));
    assert!(updated.contains("[CustomSection]\nUserFlag=42"));
}

#[test]
fn sync_btop_conf_and_fcitx5_scale_validation_behave_safely() {
    let theme =
        crate::presets::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    for bad_scale in [0.0, 0.49, 4.01, f64::NAN, f64::INFINITY] {
        assert!(matches!(
            render_fcitx5_theme(&theme, bad_scale),
            Err(DesignWriteError::InvalidScale(_))
        ));
    }

    let fresh = sync_btop_conf(None);
    assert!(fresh.contains("color_theme = \"niridesk\"\n"));
    assert!(fresh.contains("theme_background = False\n"));

    let existing = "# custom\nupdate_ms = 500\ncolor_theme = \"old\"\ncolor_theme = \"dup\"\n";
    let merged = sync_btop_conf(Some(existing));
    assert!(merged.contains("update_ms = 500\n"));
    assert_eq!(merged.matches("color_theme = ").count(), 1);
    assert!(merged.contains("color_theme = \"niridesk\"\n"));
    assert!(merged.contains("theme_background = False\n"));
}

#[test]
fn mpv_argb_and_fcitx5_font_size_guard_non_finite_inputs() {
    assert_eq!(mpv_argb_quoted(Rgb::WHITE, f32::NAN), "\"#FFFFFFFF\"");
    assert_eq!(mpv_argb_quoted(Rgb::WHITE, f32::INFINITY), "\"#FFFFFFFF\"");

    let mut theme =
        crate::presets::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    theme.base_size_px = f32::NAN;
    let b_nan = render_fcitx5_theme(&theme, 1.0).expect("nan base_size_px safe");
    assert!(b_nan.classicui_keys["Font"].ends_with(" 11\""));

    theme.base_size_px = 999.0;
    let b_big = render_fcitx5_theme(&theme, 1.0).expect("huge base_size_px clamped");
    assert!(b_big.classicui_keys["Font"].ends_with(" 48\""));
}

#[test]
fn sync_fcitx5_classicui_conf_sanitizes_injected_newlines_in_keys_and_values() {
    let mut keys = BTreeMap::new();
    keys.insert("Theme".to_string(), "niridesk\n[Injected]\nEvil=1".to_string());
    let rendered = sync_fcitx5_classicui_conf(None, &keys);
    assert!(
        !rendered.lines().any(|line| line.trim() == "[Injected]"),
        "unexpected injected section in:\n{rendered}"
    );
}
