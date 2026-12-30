//! Unit tests for `niridesk-rgb` ENE MS-ARGB packet builders, theme sync resolution, dynamic
//! palette fallbacks, and desktop lighting mode CLI behavior.

use niridesk_fs::transaction::PrivateStage;
use std::fs;

use niridesk_design::{ColorMode, EyeCareMode};

use super::super::*;

#[test]
fn ene_ms_argb_static_breath_off_brightness_and_direct_packets() {
    let color = RgbColor::from_hex("#ff8040").unwrap();
    assert_eq!(
        color.scale_brightness(100).unwrap(),
        RgbColor::new(255, 128, 64)
    );
    assert_eq!(
        color.scale_brightness(50).unwrap(),
        RgbColor::new(128, 64, 32)
    );
    assert_eq!(color.scale_brightness(0).unwrap(), RgbColor::OFF);
    assert!(color.scale_brightness(101).is_err());

    let (eff, pkts) = build_set_mode_packets(0, RgbMode::Static, color, 50, 3, true).unwrap();
    assert_eq!(eff, RgbColor::new(128, 64, 32));
    assert_eq!(pkts.len(), 3);
    assert_eq!(pkts[0].bytes[..6], [0xEC, 0x35, 0x00, 0x00, 0x00, 0x01]);
    assert_eq!(
        pkts[1].bytes[..14],
        [
            0xEC, 0x36, 0x00, 0x07, 0x00, 128, 64, 32, 128, 64, 32, 128, 64, 32
        ]
    );
    assert_eq!(pkts[2].bytes[..3], [0xEC, 0x3F, 0x55]);

    let (off_eff, off_pkts) =
        build_set_mode_packets(1, RgbMode::Off, color, 100, 1, true).unwrap();
    assert_eq!(off_eff, RgbColor::OFF);
    assert_eq!(off_pkts[0].bytes[2], 1);
    assert_eq!(off_pkts[0].bytes[5], 0x00);
    assert_eq!(off_pkts[1].bytes[5..8], [0, 0, 0]);

    let strip = vec![RgbColor::new(0x10, 0x20, 0x30); 42];
    let direct = build_direct_packets(0x02, &strip).unwrap();
    assert_eq!(direct.len(), 3);
    assert_eq!(direct[0].bytes[2..5], [0x02, 0, 20]);
    assert_eq!(direct[1].bytes[2..5], [0x02, 20, 20]);
    assert_eq!(direct[2].bytes[2..5], [0x82, 40, 2]);
    assert_eq!(
        direct[2].bytes[5..11],
        [0x10, 0x20, 0x30, 0x10, 0x20, 0x30]
    );

    let plan = plan_set_mode_dry_run(0, RgbMode::Breath, color, 75, 2, None).unwrap();
    assert!(plan.dry_run);
    assert_eq!(plan.packets.len(), 3);
    assert_eq!(plan.packets[0].len, ENE_PACKET_LEN);
}

#[test]
fn theme_sync_reads_appearance_json_and_resolves_accent_and_secondary() {
    let dir_guard = PrivateStage::in_runtime("theme").unwrap();
    let dir = dir_guard.path().to_owned();
    let path = dir.join("appearance.json");
    fs::write(
        &path,
        r#"{"preset":"niridesk_architectural","color_mode":"dark","eye_care":"standard"}"#,
    )
    .unwrap();

    let loaded = load_theme_colors_from_path(&path);
    let expected = resolve_theme_colors(
        Some("niridesk_architectural"),
        ColorMode::Dark,
        EyeCareMode::Standard,
        Some(path.clone()),
    );
    assert_eq!(loaded, expected);
    assert_eq!(loaded.preset_id, "niridesk_architectural");
    assert_ne!(loaded.accent, RgbColor::OFF);
    assert_ne!(loaded.secondary, RgbColor::OFF);
}

#[test]
fn theme_sync_resolves_track_1b_dynamic_palette_with_hue_and_chroma_tuning() {
    let dir_guard = PrivateStage::in_runtime("dyn-theme").unwrap();
    let dir = dir_guard.path().to_owned();
    let path = dir.join("appearance.json");
    fs::write(
        &path,
        r##"{
            "preset": "niridesk_architectural",
            "color_mode": "dark",
            "eye_care": "comfort",
            "dynamic_palette_active": true,
            "wallpaper_seed": "#39c5bb",
            "dynamic_variant": "vibrant",
            "hue_nudge_deg": 18.0,
            "chroma_scale": 1.25
        }"##,
    )
    .unwrap();

    let loaded = load_theme_colors_from_path(&path);
    let expected = resolve_dynamic_theme_colors(
        niridesk_design::Rgb::from_hex("#39c5bb").unwrap(),
        niridesk_design::color_field::DynamicVariant::Vibrant,
        ColorMode::Dark,
        18.0,
        1.25,
        true,
        Some(path.clone()),
    );
    assert_eq!(loaded, expected);
    assert!(loaded.dynamic_active);
    assert_eq!(loaded.wallpaper_seed.as_deref(), Some("#39c5bb"));
    assert_eq!(loaded.dynamic_variant.as_deref(), Some("vibrant"));

    let untuned = resolve_dynamic_theme_colors(
        niridesk_design::Rgb::from_hex("#39c5bb").unwrap(),
        niridesk_design::color_field::DynamicVariant::Vibrant,
        ColorMode::Dark,
        0.0,
        1.0,
        true,
        Some(path.clone()),
    );
    assert_ne!(loaded.accent, untuned.accent);
}

#[test]
fn theme_sync_dynamic_tuning_clamps_out_of_range_and_non_finite_values() {
    let seed = niridesk_design::Rgb::from_hex("#e06c75").unwrap();
    let clamped_hi = resolve_dynamic_theme_colors(
        seed,
        niridesk_design::color_field::DynamicVariant::TonalSpot,
        ColorMode::Dark,
        180.0,
        9.0,
        true,
        None,
    );
    let exact_hi = resolve_dynamic_theme_colors(
        seed,
        niridesk_design::color_field::DynamicVariant::TonalSpot,
        ColorMode::Dark,
        niridesk_design::color_field::MAX_HUE_NUDGE_DEG,
        niridesk_design::color_field::MAX_CHROMA_SCALE,
        true,
        None,
    );
    assert_eq!(clamped_hi, exact_hi);

    let nan_safe = resolve_dynamic_theme_colors(
        seed,
        niridesk_design::color_field::DynamicVariant::TonalSpot,
        ColorMode::Dark,
        f64::NAN,
        f64::INFINITY,
        true,
        None,
    );
    let neutral = resolve_dynamic_theme_colors(
        seed,
        niridesk_design::color_field::DynamicVariant::TonalSpot,
        ColorMode::Dark,
        0.0,
        1.0,
        true,
        None,
    );
    assert_eq!(nan_safe, neutral);
}

#[test]
fn theme_sync_falls_back_to_static_when_dynamic_inactive() {
    let dir_guard = PrivateStage::in_runtime("dyn-inactive").unwrap();
    let dir = dir_guard.path().to_owned();
    let path = dir.join("appearance.json");
    fs::write(
        &path,
        r##"{
            "preset": "miku_blueprint",
            "color_mode": "light",
            "eye_care": "comfort",
            "dynamic_palette_active": false,
            "wallpaper_seed": "#ff5500",
            "dynamic_variant": "expressive",
            "hue_nudge_deg": 25.0,
            "chroma_scale": 1.3
        }"##,
    )
    .unwrap();

    let loaded = load_theme_colors_from_path(&path);
    assert!(!loaded.dynamic_active);
    assert_eq!(loaded.preset_id, "miku_blueprint");
    assert_eq!(loaded.color_mode, ColorMode::Light);
    assert_eq!(loaded.wallpaper_seed, None);
    assert_eq!(loaded.dynamic_variant, None);
}

#[test]
fn theme_sync_falls_back_to_static_when_dynamic_seed_invalid_or_missing() {
    let dir_guard = PrivateStage::in_runtime("dyn-bad-seed").unwrap();
    let dir = dir_guard.path().to_owned();
    let bad_hex = dir.join("bad_hex.json");
    fs::write(
        &bad_hex,
        r#"{"preset":"sakura","color_mode":"dark","dynamic_palette_active":true,"wallpaper_seed":"not-a-hex"}"#,
    )
    .unwrap();
    let loaded_bad = load_theme_colors_from_path(&bad_hex);
    assert!(!loaded_bad.dynamic_active);
    assert_eq!(loaded_bad.preset_id, "sakura");

    let missing_seed = dir.join("missing_seed.json");
    fs::write(
        &missing_seed,
        r#"{"preset":"sora","color_mode":"dark","dynamic_palette_active":true}"#,
    )
    .unwrap();
    let loaded_missing = load_theme_colors_from_path(&missing_seed);
    assert!(!loaded_missing.dynamic_active);
    assert_eq!(loaded_missing.preset_id, "sora");
}

#[test]
fn theme_sync_handles_corrupt_and_missing_json_without_panic() {
    let dir_guard = PrivateStage::in_runtime("corrupt-json").unwrap();
    let dir = dir_guard.path().to_owned();
    let corrupt = dir.join("appearance.json");
    fs::write(&corrupt, b"{not valid json!!!").unwrap();

    let loaded_corrupt = load_theme_colors_from_path(&corrupt);
    let default_expected = resolve_theme_colors(
        None,
        ColorMode::Dark,
        EyeCareMode::Standard,
        Some(corrupt.clone()),
    );
    assert_eq!(loaded_corrupt, default_expected);
    assert!(!loaded_corrupt.dynamic_active);

    let missing = dir.join("does-not-exist.json");
    let loaded_missing = load_theme_colors_from_path(&missing);
    assert_eq!(loaded_missing.preset_id, default_preset_id());
    assert_eq!(loaded_missing.source_path, None);

    let wrong_type = dir.join("wrong_type.json");
    fs::write(
        &wrong_type,
        r#"{"dynamic_palette_active":"definitely-not-a-bool","hue_nudge_deg":"oops"}"#,
    )
    .unwrap();
    let loaded_wrong = load_theme_colors_from_path(&wrong_type);
    assert!(!loaded_wrong.dynamic_active);
    assert_eq!(loaded_wrong.preset_id, default_preset_id());
}

fn default_preset_id() -> String {
    niridesk_design::default_preset().id.to_string()
}

#[test]
fn rgb_mode_cli_parses_all_five_modes_and_rejects_invalid() {
    for mode in ["focus", "gaming", "presentation", "eco", "off"] {
        let cmd = parse_cli(&["rgb".into(), "mode".into(), mode.into()]).unwrap();
        assert!(matches!(cmd, CliCommand::RgbModePreset { .. }));
    }
    assert!(parse_cli(&["rgb".into(), "mode".into()]).is_err());
    assert!(parse_cli(&["rgb".into(), "mode".into(), "turbo-disco".into()]).is_err());
    assert!(
        parse_cli(&[
            "rgb".into(),
            "mode".into(),
            "focus".into(),
            "gaming".into(),
        ])
        .is_err()
    );
    assert!(
        parse_cli(&[
            "rgb".into(),
            "mode".into(),
            "focus".into(),
            "--leds".into(),
            "0".into(),
        ])
        .is_err()
    );
}

#[test]
fn rgb_mode_dry_run_json_maps_wave4_presets_accurately() {
    let mut seen = Vec::new();
    for slug in ["focus", "gaming", "presentation", "eco", "off"] {
        let out = execute_cli(
            parse_cli(&[
                "rgb".into(),
                "mode".into(),
                slug.into(),
                "--preset".into(),
                "miku_blueprint".into(),
                "--dry-run".into(),
                "--json".into(),
            ])
            .unwrap(),
        )
        .unwrap();
        let payload: DesktopModeOutput = serde_json::from_str(&out).unwrap();
        assert_eq!(payload.desktop_mode.as_str(), slug);
        assert!(!payload.applied);
        assert_eq!(payload.skipped_reason.as_deref(), Some("dry-run"));
        assert!(payload.plan.dry_run);
        assert_eq!(payload.plan.packets.len(), 3);
        seen.push((
            payload.lighting.rgb_mode,
            payload.lighting.brightness,
            payload.plan.effective_color,
        ));
    }

    assert_eq!(seen[0].0, RgbMode::Static);
    assert_eq!(seen[1].0, RgbMode::Static);
    assert_eq!(seen[2].0, RgbMode::Static);
    assert_eq!(seen[3].0, RgbMode::Static);
    assert_eq!(seen[4].0, RgbMode::Off);
    assert!(seen[1].1 > seen[0].1);
    assert!(seen[0].1 > seen[2].1);
    assert!(seen[2].1 > seen[3].1);
    assert_eq!(seen[4].1, 0);
    assert_eq!(seen[4].2, RgbColor::OFF);
}

#[test]
fn rgb_mode_human_output_includes_status_and_packet_preview() {
    let text = execute_cli(
        parse_cli(&[
            "rgb".into(),
            "mode".into(),
            "presentation".into(),
            "--preset".into(),
            "niridesk_architectural".into(),
            "--dry-run".into(),
        ])
        .unwrap(),
    )
    .unwrap();
    assert!(text.contains("Desktop Mode Lighting: presentation"));
    assert!(text.contains("[skipped (dry-run)]"));
    assert!(text.contains("[DRY-RUN] ENE MS-ARGB"));
}

#[test]
fn rgb_mode_missing_hardware_variant_falls_back_to_zero_byte_dry_run_plan() {
    let dir_guard = PrivateStage::in_runtime("dyn-unknown-var").unwrap();
    let dir = dir_guard.path().to_owned();
    let path = dir.join("appearance.json");
    fs::write(
        &path,
        r##"{
            "color_mode": "dark",
            "dynamic_palette_active": true,
            "wallpaper_seed": "#39c5bb",
            "dynamic_variant": "unknown_future_variant"
        }"##,
    )
    .unwrap();
    let loaded = load_theme_colors_from_path(&path);
    assert!(loaded.dynamic_active);
    assert_eq!(loaded.dynamic_variant.as_deref(), Some("tonal_spot"));

    for mode in DesktopLightingMode::ALL {
        let preset = mode.lighting_preset(&loaded);
        assert!(preset.brightness <= 100);
        assert_eq!(preset.desktop_mode, mode);
        if mode == DesktopLightingMode::Off {
            assert_eq!(preset.rgb_mode, RgbMode::Off);
            assert_eq!(preset.color, RgbColor::OFF);
        }
    }
}
