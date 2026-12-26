//! Unit and `niri validate -c` round-trip tests for `system_ops::kdl_and_prefs`.
//!
//! - **What this file owns**: Verbatim parser/renderer round-trips, fuzzing, appearance clamping,
//!   and gestures/overview KDL validation tests.

use std::env;
use std::fs;
use std::path::PathBuf;

use super::*;
use crate::system_ops::{command_in_path, current_unix_ms};

#[tokio::test]
async fn input_and_desktop_kdl_configurators_roundtrip_and_pass_real_niri_validate() {
    let tmp = env::temp_dir().join(format!(
        "niridesk-sysops-kdl-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    fs::create_dir_all(tmp.join("conf")).unwrap();
    let root_cfg = tmp.join("config.kdl");
    let input_path = tmp.join("conf/input.kdl");
    let desktop_path = tmp.join("conf/desktop-settings.kdl");
    fs::write(
        &root_cfg,
        "include \"conf/input.kdl\"\ninclude \"conf/desktop-settings.kdl\"\n",
    )
    .unwrap();

    let input_cfg = InputSettingsKdl {
        xkb_layout: "us,cn".to_string(),
        repeat_delay_ms: 220,
        repeat_rate: 45,
        mouse_accel_speed: 0.15,
        mouse_accel_profile: "flat".to_string(),
        touchpad_tap: true,
        touchpad_natural_scroll: true,
        ..InputSettingsKdl::default()
    };
    let desktop_cfg = DesktopSettingsKdl {
        gaps: 12,
        struts_left: 4,
        focus_ring_width: 3,
        default_column_width: 0.5,
        animations_enabled: true,
        animation_slowdown: 0.9,
        startup_commands: vec![vec!["fcitx5".to_string(), "-d".to_string()]],
        ..DesktopSettingsKdl::default()
    };

    // Write initial valid placeholders so `config.kdl` resolves both includes
    fs::write(&input_path, input_cfg.render_kdl().unwrap()).unwrap();
    fs::write(&desktop_path, desktop_cfg.render_kdl().unwrap()).unwrap();

    if command_in_path("niri") {
        input_cfg
            .save_validated(&root_cfg, &input_path)
            .await
            .expect("input.kdl passes niri validate");
        desktop_cfg
            .save_validated(&root_cfg, &desktop_path)
            .await
            .expect("desktop-settings.kdl passes niri validate");
    }

    let reparsed_in = InputSettingsKdl::load_from(&input_path).unwrap();
    assert_eq!(reparsed_in.xkb_layout, "us,cn");
    assert_eq!(reparsed_in.repeat_delay_ms, 220);
    assert_eq!(reparsed_in.repeat_rate, 45);

    let reparsed_desk = DesktopSettingsKdl::load_from(&desktop_path).unwrap();
    assert_eq!(reparsed_desk.gaps, 12);
    assert_eq!(reparsed_desk.struts_left, 4);
    assert_eq!(
        reparsed_desk.startup_commands,
        vec![vec!["fcitx5".to_string(), "-d".to_string()]]
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn kdl_roundtrip_false_booleans_urls_and_theme_focus_ring_work() {
    // 1. InputSettingsKdl: disabling numlock / touchpad_* / workspace-auto-back-and-forth must survive roundtrip!
    let custom_in = InputSettingsKdl {
        numlock: false,
        touchpad_tap: false,
        touchpad_dwt: false,
        touchpad_natural_scroll: false,
        workspace_auto_back_and_forth: false,
        cursor_hide_when_typing: false,
        ..InputSettingsKdl::default()
    };
    let rendered_in = custom_in.render_kdl().unwrap();
    let reparsed_in = InputSettingsKdl::parse_kdl(&rendered_in);
    assert!(!reparsed_in.numlock);
    assert!(!reparsed_in.touchpad_tap);
    assert!(!reparsed_in.touchpad_dwt);
    assert!(!reparsed_in.touchpad_natural_scroll);
    assert!(!reparsed_in.workspace_auto_back_and_forth);
    assert!(!reparsed_in.cursor_hide_when_typing);

    // 2. DesktopSettingsKdl: quote-aware `//` comment stripping preserves URLs, `always_center_single_column=false`
    // survives roundtrip, and default focus-ring does NOT emit `width 3` over theme.kdl.
    let custom_desk = DesktopSettingsKdl {
        always_center_single_column: false,
        focus_ring_enabled: true,
        focus_ring_width: 3,
        focus_ring_explicit: false,
        startup_commands: vec![vec![
            "xdg-open".to_string(),
            "https://example.com/a//b".to_string(),
        ]],
        ..DesktopSettingsKdl::default()
    };
    let rendered_desk = custom_desk.render_kdl().unwrap();
    assert!(
        !rendered_desk.contains("focus-ring"),
        "must not override theme-owned focus-ring width unless explicitly configured"
    );
    let reparsed_desk = DesktopSettingsKdl::parse_kdl(&rendered_desk);
    assert!(!reparsed_desk.always_center_single_column);
    assert_eq!(
        reparsed_desk.startup_commands,
        vec![vec![
            "xdg-open".to_string(),
            "https://example.com/a//b".to_string(),
        ]]
    );
}

#[tokio::test]
async fn input_kdl_preserves_tap_button_map_hide_after_inactive_and_warp_mouse() {
    // 1. Live `niri/conf/input.kdl` lossless parse -> render -> re-parse round-trip
    let live_input =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../niri/conf/input.kdl");
    let parsed_live = InputSettingsKdl::load_from(&live_input).unwrap();
    assert_eq!(
        parsed_live.touchpad_tap_button_map.as_deref(),
        Some("left-right-middle")
    );
    assert_eq!(parsed_live.cursor_hide_after_inactive_ms, Some(3000));
    assert_eq!(parsed_live.warp_mouse_to_focus, None);

    let rerendered = parsed_live.render_kdl().unwrap();
    assert!(rerendered.contains("tap-button-map \"left-right-middle\""));
    assert!(rerendered.contains("hide-after-inactive-ms 3000"));
    assert_eq!(InputSettingsKdl::parse_kdl(&rerendered), parsed_live);

    // 2. Custom `warp-mouse-to-focus` + `left-middle-right` + disabled `hide-after-inactive-ms`
    let custom = InputSettingsKdl {
        touchpad_tap_button_map: Some("left-middle-right".into()),
        cursor_hide_after_inactive_ms: None,
        warp_mouse_to_focus: Some("center-xy".into()),
        ..InputSettingsKdl::default()
    };
    let rendered_custom = custom.render_kdl().unwrap();
    assert!(rendered_custom.contains("tap-button-map \"left-middle-right\""));
    assert!(rendered_custom.contains("warp-mouse-to-focus mode=\"center-xy\""));
    assert!(!rendered_custom.contains("hide-after-inactive-ms"));
    assert_eq!(InputSettingsKdl::parse_kdl(&rendered_custom), custom);

    // 3. Bare `warp-mouse-to-focus` without `mode` attribute + real `niri validate -c` check
    let bare = InputSettingsKdl {
        warp_mouse_to_focus: Some(String::new()),
        ..InputSettingsKdl::default()
    };
    let rendered_bare = bare.render_kdl().unwrap();
    assert!(rendered_bare.contains("    warp-mouse-to-focus\n"));
    assert_eq!(InputSettingsKdl::parse_kdl(&rendered_bare), bare);

    if command_in_path("niri") {
        let tmp_dir = env::temp_dir().join(format!(
            "niridesk-input-kdl-val-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        fs::create_dir_all(&tmp_dir).unwrap();
        let tmp_kdl = tmp_dir.join("input.kdl");
        bare.save_validated(&tmp_kdl, &tmp_kdl)
            .await
            .expect("bare warp-mouse-to-focus + tap-button-map must pass niri validate");
        custom
            .save_validated(&tmp_kdl, &tmp_kdl)
            .await
            .expect("mode=\"center-xy\" must pass niri validate");
        let _ = fs::remove_dir_all(&tmp_dir);
    }
}

#[test]
fn fuzz_kdl_parsers_never_panics() {
    let mut seed: u64 = 0xD1B5_4A32_D192_ED03;
    let kdl_tokens = [
        "input {", "binds {", "touchpad {", "mouse {", "cursor {", "focus-ring {", "layout {",
        "spawn-at-startup", "tap-button-map", "hide-after-inactive-ms", "warp-mouse-to-focus",
        "mode=\"center-xy\"", "numlock", "off", "true", "false", "//", "/*", "*/", "{", "}",
        "\"", "#\"", "\"#", "\n", " ", "\\", "999999999999", "-999", "\u{65e5}", "\0",
    ];

    for i in 0..650 {
        let mut kdl = String::new();
        for _ in 0..((i % 24) + 1) {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            kdl.push_str(kdl_tokens[(seed >> 32) as usize % kdl_tokens.len()]);
        }

        let _ = InputSettingsKdl::parse_kdl(&kdl);
        let _ = DesktopSettingsKdl::parse_kdl(&kdl);
    }
}

#[test]
fn appearance_config_roundtrips_and_clamps_hue_nudge_and_chroma_scale() {
    let tmp_dir = env::temp_dir().join(format!(
        "niridesk-app-tuning-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    fs::create_dir_all(&tmp_dir).unwrap();
    let path = tmp_dir.join("appearance.json");

    // Legacy JSON missing both fields deserializes cleanly as `None`.
    fs::write(&path, r#"{"preset":"niridesk_architectural"}"#).unwrap();
    let legacy = AppearanceConfigFile::load_from(&path);
    assert_eq!(legacy.hue_nudge_deg, None);
    assert_eq!(legacy.chroma_scale, None);

    // In-range values round-trip faithfully.
    let cfg = AppearanceConfigFile {
        hue_nudge_deg: Some(15.5),
        chroma_scale: Some(1.2),
        ..AppearanceConfigFile::default()
    };
    cfg.save_to(&path).unwrap();
    let loaded = AppearanceConfigFile::load_from(&path);
    assert_eq!(loaded.hue_nudge_deg, Some(15.5));
    assert_eq!(loaded.chroma_scale, Some(1.2));

    // Out-of-range values clamp safely, and non-finite becomes `None`.
    let clamped_cfg = AppearanceConfigFile {
        hue_nudge_deg: Some(99.0),
        chroma_scale: Some(0.1),
        ..AppearanceConfigFile::default()
    };
    clamped_cfg.save_to(&path).unwrap();
    let loaded_clamped = AppearanceConfigFile::load_from(&path);
    assert_eq!(loaded_clamped.hue_nudge_deg, Some(30.0));
    assert_eq!(loaded_clamped.chroma_scale, Some(0.50));

    let nan_cfg = AppearanceConfigFile {
        hue_nudge_deg: Some(f32::NAN),
        chroma_scale: Some(f32::INFINITY),
        ..AppearanceConfigFile::default()
    };
    nan_cfg.save_to(&path).unwrap();
    let loaded_nan = AppearanceConfigFile::load_from(&path);
    assert_eq!(loaded_nan.hue_nudge_deg, None);
    assert_eq!(loaded_nan.chroma_scale, None);

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn gestures_and_overview_kdl_roundtrip_and_pass_niri_validate() {
    assert_eq!(InputSettingsKdl::default().xcursor_theme, "Adwaita");

    let custom_in = InputSettingsKdl {
        gestures: GesturesSettingsKdl {
            hot_corners_top_left: true,
            hot_corners_bottom_right: true,
            dnd_edge_view_scroll_enabled: true,
            dnd_edge_view_scroll_trigger_width: 40,
            dnd_edge_view_scroll_delay_ms: 120,
            dnd_edge_view_scroll_max_speed: 1800,
            dnd_edge_workspace_switch_enabled: true,
            dnd_edge_workspace_switch_trigger_height: 60,
            dnd_edge_workspace_switch_delay_ms: 150,
            dnd_edge_workspace_switch_max_speed: 1200,
            ..GesturesSettingsKdl::default()
        },
        ..InputSettingsKdl::default()
    };
    let rendered_in = custom_in.render_kdl().unwrap();
    assert!(rendered_in.contains("top-left"));
    assert!(rendered_in.contains("bottom-right"));
    assert!(rendered_in.contains("dnd-edge-view-scroll"));
    assert!(rendered_in.contains("dnd-edge-workspace-switch"));
    let reparsed_in = InputSettingsKdl::parse_kdl(&rendered_in);
    assert_eq!(reparsed_in.gestures, custom_in.gestures);

    let custom_desk = DesktopSettingsKdl {
        overview: OverviewSettingsKdl {
            zoom: Some(0.55),
            backdrop_color: Some("#1e1e2e".into()),
            workspace_shadow_enabled: Some(true),
        },
        ..DesktopSettingsKdl::default()
    };
    let rendered_desk = custom_desk.render_kdl().unwrap();
    assert!(rendered_desk.contains("overview {"));
    assert!(rendered_desk.contains("zoom 0.55"));
    assert!(rendered_desk.contains("backdrop-color \"#1e1e2e\""));
    assert!(rendered_desk.contains("workspace-shadow { on; }"));
    let reparsed_desk = DesktopSettingsKdl::parse_kdl(&rendered_desk);
    assert_eq!(reparsed_desk.overview, custom_desk.overview);

    // Invalid overview hex / zoom rejected before writing
    let bad_desk = DesktopSettingsKdl {
        overview: OverviewSettingsKdl {
            zoom: Some(2.0),
            ..OverviewSettingsKdl::default()
        },
        ..DesktopSettingsKdl::default()
    };
    assert!(bad_desk.render_kdl().is_err());

    if command_in_path("niri") {
        let tmp_dir = env::temp_dir().join(format!(
            "niridesk-gestures-ov-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        fs::create_dir_all(&tmp_dir).unwrap();
        let in_path = tmp_dir.join("input.kdl");
        let desk_path = tmp_dir.join("desktop-settings.kdl");
        custom_in
            .save_validated(&in_path, &in_path)
            .await
            .expect("gestures input.kdl must pass niri validate");
        custom_desk
            .save_validated(&desk_path, &desk_path)
            .await
            .expect("overview desktop-settings.kdl must pass niri validate");
        let _ = fs::remove_dir_all(&tmp_dir);
    }
}

#[test]
fn kdl_helpers_escape_controls_and_desktop_kdl_rejects_injection_and_non_finite() {
    let escaped = kdl_helpers::escape_kdl_str("a\nb\rc\td\"\\e\u{202E}");
    assert_eq!(escaped, "a\\nb\\rc\\td\\\"\\\\e\\u{202e}");
    let line = format!("layout \"{escaped}\"");
    assert_eq!(
        kdl_helpers::extract_kdl_quoted_after(&line, "layout").as_deref(),
        Some("a\nb\rc\td\"\\e\u{202E}")
    );
    // Must not grab a quoted value belonging to a different attribute/argument later on the line.
    assert_eq!(
        kdl_helpers::extract_kdl_quoted_after("layout other=\"wrong\"", "layout"),
        None
    );

    let base = DesktopSettingsKdl::default();
    assert!(DesktopSettingsKdl {
        default_column_width: f64::NAN,
        ..base.clone()
    }
    .validate_ranges()
    .is_err());
    assert!(DesktopSettingsKdl {
        animation_slowdown: f64::INFINITY,
        ..base.clone()
    }
    .validate_ranges()
    .is_err());
    assert!(DesktopSettingsKdl {
        preset_column_widths: vec![0.5, f64::NAN],
        ..base.clone()
    }
    .validate_ranges()
    .is_err());
    assert!(DesktopSettingsKdl {
        startup_commands: vec![vec!["app".into(), "arg\u{202E}".into()]],
        ..base.clone()
    }
    .validate_ranges()
    .is_err());
    assert!(DesktopSettingsKdl {
        startup_commands: vec![vec!["app".into(), "line1\nline2".into()]],
        ..base
    }
    .validate_ranges()
    .is_err());

    let parsed = DesktopSettingsKdl::parse_kdl(
        "spawn-at-startup-extra \"ignored\"\nanimations {\n slowdown NaN\n}\n",
    );
    assert!(parsed.startup_commands.is_empty());
    assert!(parsed.animation_slowdown.is_finite());
}
