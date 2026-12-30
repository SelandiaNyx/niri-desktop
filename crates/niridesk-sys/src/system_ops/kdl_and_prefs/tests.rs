//! Unit and `niri validate -c` round-trip tests for `system_ops::kdl_and_prefs`.
//!
//! - **What this file owns**: Verbatim parser/renderer round-trips, fuzzing, appearance clamping,
//!   and gestures/overview KDL validation tests.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::system_ops::command_in_path;
use crate::niri::validate_niri_config;

/// Canonical 17 Unicode Bidi / zero-width / BOM invisible format characters.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// All 18 non-control non-ASCII Unicode whitespace characters (`char::is_whitespace()` minus ASCII and U+0085).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    let ctrls: Vec<char> = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect();
    assert_eq!(ctrls.len(), 65);
    ctrls
}

/// RAII temporary directory keyed by PID + atomic counter, cleaned up on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "niridesk-kdl-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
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

#[tokio::test]
async fn input_and_desktop_kdl_configurators_roundtrip_and_pass_real_niri_validate() {
    let tmp = TempDir::new("sysops");
    fs::create_dir_all(tmp.path().join("conf")).unwrap();
    let root_cfg = tmp.path().join("config.kdl");
    let input_path = tmp.path().join("conf/input.kdl");
    let desktop_path = tmp.path().join("conf/desktop-settings.kdl");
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
        validate_niri_config(&root_cfg).await.expect("both rendered includes pass niri validate");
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
        let tmp_dir = TempDir::new("input-val");
        let tmp_kdl = tmp_dir.path().join("input.kdl");
        fs::write(&tmp_kdl, bare.render_kdl().unwrap()).unwrap();
        validate_niri_config(&tmp_kdl)
            .await
            .expect("bare warp-mouse-to-focus + tap-button-map must pass niri validate");
        fs::write(&tmp_kdl, custom.render_kdl().unwrap()).unwrap();
        validate_niri_config(&tmp_kdl)
            .await
            .expect("mode=\"center-xy\" must pass niri validate");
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
    let tmp_dir = TempDir::new("app-tuning");
    let path = tmp_dir.path().join("appearance.json");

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
        let tmp_dir = TempDir::new("gestures-ov");
        let in_path = tmp_dir.path().join("input.kdl");
        let desk_path = tmp_dir.path().join("desktop-settings.kdl");
        fs::write(&in_path, custom_in.render_kdl().unwrap()).unwrap();
        validate_niri_config(&in_path)
            .await
            .expect("gestures input.kdl must pass niri validate");
        fs::write(&desk_path, custom_desk.render_kdl().unwrap()).unwrap();
        validate_niri_config(&desk_path)
            .await
            .expect("overview desktop-settings.kdl must pass niri validate");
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

#[test]
fn kdl_helpers_exhaustive_bidi_controls_and_unicode_ws() {
    assert_eq!(UNICODE_WS_18.len(), 18);
    let controls = all_65_controls();

    for ch in ALL_17_BIDI.into_iter().chain(controls.iter().copied()) {
        let wrapped = format!("a{ch}b");
        assert!(kdl_helpers::has_control_or_bidi(&wrapped), "missed {ch:?}");
        assert_eq!(kdl_helpers::strip_control_and_bidi(&wrapped, 16), "ab");
        let esc = kdl_helpers::escape_kdl_str(&wrapped);
        let line = format!("k \"{esc}\"");
        assert_eq!(
            kdl_helpers::extract_kdl_quoted_after(&line, "k").as_deref(),
            Some(wrapped.as_str()),
            "escape/decode round-trip failed for {ch:?}"
        );
    }
    for ws in UNICODE_WS_18 {
        let wrapped = format!("a{ws}b");
        assert!(!kdl_helpers::has_control_or_bidi(&wrapped));
        assert_eq!(kdl_helpers::strip_control_and_bidi(&wrapped, 16), wrapped);
    }

    // `strip_control_and_bidi` respects UTF-8 byte cap without splitting scalars.
    assert_eq!(kdl_helpers::strip_control_and_bidi("你好", 0), "");
    assert_eq!(kdl_helpers::strip_control_and_bidi("你好", 4), "你");
    assert_eq!(kdl_helpers::strip_control_and_bidi("你好", 6), "你好");

    // `is_valid_kdl_hex_color` boundaries.
    for ok in ["#000000", "#abcdef", "#ABCDEF", "#12345678", "#00ff00FF"] {
        assert!(kdl_helpers::is_valid_kdl_hex_color(ok), "expected valid {ok}");
    }
    for bad in ["", "123456", "#123", "#1234", "#12345", "#1234567", "#123456789", "#12345g"] {
        assert!(!kdl_helpers::is_valid_kdl_hex_color(bad), "expected invalid {bad}");
    }

    // Quote-aware comment stripping, brace counting, token/number helpers.
    assert_eq!(
        kdl_helpers::strip_kdl_line_comment(r#"spawn "a//b" // trailing"#),
        r#"spawn "a//b""#
    );
    assert_eq!(kdl_helpers::count_kdl_braces_outside_quotes(r#"x "{}" { y "}" }"#), (1, 1));
    assert_eq!(kdl_helpers::find_kdl_token("layout {}", ""), None);
    assert_eq!(kdl_helpers::find_kdl_token("layout-extra {}", "layout"), None);
    // `find_kdl_token` recognizes Unicode whitespace as token delimiters.
    assert_eq!(kdl_helpers::find_kdl_token("layout\u{00A0}{}", "layout"), Some(0));
    assert_eq!(kdl_helpers::find_kdl_token("\u{00A0}layout\u{3000}{}", "layout"), Some("\u{00A0}".len()));
    // `kdl_line_opens_block` ignores `{` inside quoted strings.
    assert!(!kdl_helpers::kdl_line_opens_block("layout \"{\"", "layout"));
    assert!(kdl_helpers::kdl_line_opens_block("layout \"{\" {", "layout"));
    assert_eq!(kdl_helpers::extract_kdl_number_after::<i32>("left -12;", "left"), Some(-12));
    assert_eq!(kdl_helpers::extract_kdl_number_after::<i32>("left=12", "left"), None);
    // `extract_all_kdl_quoted` ignores trailing unclosed quote content.
    assert_eq!(kdl_helpers::extract_all_kdl_quoted(r#""a" "unclosed"#), vec!["a"]);
    // `decode_kdl_escape` preserves invalid or unclosed `\u{...}` sequences without swallowing chars.
    assert_eq!(
        kdl_helpers::extract_kdl_quoted_after(r#"k "a\u{xyz}z""#, "k").as_deref(),
        Some(r"a\u{xyz}z")
    );
    assert_eq!(
        kdl_helpers::extract_kdl_quoted_after(r#"k "a\u{}z""#, "k").as_deref(),
        Some(r"a\u{}z")
    );
    assert_eq!(
        kdl_helpers::extract_kdl_quoted_after(r#"k "a\u{110000}z""#, "k").as_deref(),
        Some(r"a\u{110000}z")
    );
    assert_eq!(
        kdl_helpers::extract_kdl_quoted_after(r#"k "a\u{D800}z""#, "k").as_deref(),
        Some(r"a\u{D800}z")
    );
    assert_eq!(
        kdl_helpers::extract_kdl_quoted_after(r#"k "a\u{123""#, "k").as_deref(),
        Some(r"a\u{123")
    );
}

#[test]
fn desktop_kdl_validation_boundaries_and_load_parse_edges() {
    let base = DesktopSettingsKdl::default();
    assert!(DesktopSettingsKdl { gaps: 0, ..base.clone() }.validate_ranges().is_ok());
    assert!(DesktopSettingsKdl { gaps: 64, ..base.clone() }.validate_ranges().is_ok());
    assert!(DesktopSettingsKdl { gaps: 65, ..base.clone() }.validate_ranges().is_err());

    assert!(DesktopSettingsKdl { struts_left: -256, struts_right: 512, ..base.clone() }.validate_ranges().is_ok());
    assert!(DesktopSettingsKdl { struts_left: -257, ..base.clone() }.validate_ranges().is_err());
    assert!(DesktopSettingsKdl { struts_top: 513, ..base.clone() }.validate_ranges().is_err());

    assert!(DesktopSettingsKdl { focus_ring_width: 0, ..base.clone() }.validate_ranges().is_err());
    assert!(DesktopSettingsKdl { focus_ring_width: 17, ..base.clone() }.validate_ranges().is_err());
    assert!(DesktopSettingsKdl { border_width: 0, ..base.clone() }.validate_ranges().is_err());
    assert!(DesktopSettingsKdl { border_width: 17, ..base.clone() }.validate_ranges().is_err());

    assert!(DesktopSettingsKdl { default_column_width: 0.14, ..base.clone() }.validate_ranges().is_err());
    assert!(DesktopSettingsKdl { default_column_width: 1.01, ..base.clone() }.validate_ranges().is_err());
    assert!(DesktopSettingsKdl { animation_slowdown: 0.09, ..base.clone() }.validate_ranges().is_err());
    assert!(DesktopSettingsKdl { animation_slowdown: 5.01, ..base.clone() }.validate_ranges().is_err());
    assert!(DesktopSettingsKdl { center_focused_column: "bogus".into(), ..base.clone() }.validate_ranges().is_err());

    assert!(DesktopSettingsKdl { preset_column_widths: vec![0.5; 33], ..base.clone() }.validate_ranges().is_err());
    // Finite preset_column_widths outside 0.1..=1.0 are rejected by validate_ranges().
    assert!(DesktopSettingsKdl { preset_column_widths: vec![0.05, 0.5], ..base.clone() }.validate_ranges().is_err());
    assert!(DesktopSettingsKdl { preset_column_widths: vec![0.5, 1.5], ..base.clone() }.validate_ranges().is_err());
    let edge_presets = DesktopSettingsKdl { preset_column_widths: vec![0.1, 0.5, 1.0], ..base.clone() };
    assert!(edge_presets.validate_ranges().is_ok());
    let edge_rendered = edge_presets.render_kdl().unwrap();
    assert!(edge_rendered.contains("0.10000") && edge_rendered.contains("0.50000") && edge_rendered.contains("1.00000"));

    // Startup command limits & exhaustive Bidi/control rejection.
    assert!(DesktopSettingsKdl { startup_commands: vec![vec!["a".into()]; 65], ..base.clone() }.validate_ranges().is_err());
    assert!(DesktopSettingsKdl { startup_commands: vec![vec!["a".into(); 65]], ..base.clone() }.validate_ranges().is_err());
    assert!(DesktopSettingsKdl { startup_commands: vec![vec!["x".repeat(4097)]], ..base.clone() }.validate_ranges().is_err());
    for ch in ALL_17_BIDI.into_iter().chain(all_65_controls()) {
        assert!(
            DesktopSettingsKdl { startup_commands: vec![vec!["app".into(), format!("a{ch}b")]], ..base.clone() }
                .validate_ranges()
                .is_err(),
            "startup arg failed to reject {ch:?}"
        );
    }
    let empty_cmd = DesktopSettingsKdl { startup_commands: vec![vec![]], ..base.clone() };
    assert!(!empty_cmd.render_kdl().unwrap().contains("spawn-at-startup"));

    // Missing file returns default; parse handles blocks & caps.
    let tmp = TempDir::new("load-edges");
    assert_eq!(DesktopSettingsKdl::load_from(&tmp.path().join("missing.kdl")).unwrap(), base);
    let parsed = DesktopSettingsKdl::parse_kdl(
        "layout {\n  focus-ring { off; }\n  border { on; width 5; }\n  preset-column-widths {\n",
    );
    assert!(parsed.focus_ring_explicit && !parsed.focus_ring_enabled);
    assert!(parsed.border_enabled && parsed.border_width == 5);
}

#[test]
fn gestures_and_overview_validation_boundaries() {
    let g_base = GesturesSettingsKdl::default();
    assert!(!g_base.any_hot_corner_enabled());
    assert!(GesturesSettingsKdl { hot_corners_top_right: true, ..g_base.clone() }.any_hot_corner_enabled());
    assert!(GesturesSettingsKdl { hot_corners_bottom_left: true, ..g_base.clone() }.any_hot_corner_enabled());
    assert!(GesturesSettingsKdl { dnd_edge_view_scroll_trigger_width: 0, ..g_base.clone() }.validate_ranges().is_err());
    assert!(GesturesSettingsKdl { dnd_edge_view_scroll_trigger_width: 501, ..g_base.clone() }.validate_ranges().is_err());
    assert!(GesturesSettingsKdl { dnd_edge_workspace_switch_trigger_height: 0, ..g_base.clone() }.validate_ranges().is_err());
    assert!(GesturesSettingsKdl { dnd_edge_workspace_switch_delay_ms: 5001, ..g_base.clone() }.validate_ranges().is_err());
    assert!(GesturesSettingsKdl { dnd_edge_view_scroll_max_speed: 0, ..g_base.clone() }.validate_ranges().is_err());
    assert!(GesturesSettingsKdl { dnd_edge_workspace_switch_max_speed: 10_001, ..g_base }.validate_ranges().is_err());

    let ov_ws = OverviewSettingsKdl { backdrop_color: Some("   ".into()), ..OverviewSettingsKdl::default() };
    assert!(ov_ws.is_empty());
    assert!(ov_ws.validate_ranges().is_ok());

    for bad_z in [0.24, 1.01, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(OverviewSettingsKdl { zoom: Some(bad_z), ..OverviewSettingsKdl::default() }.validate_ranges().is_err());
    }
    for ok_z in [0.25, 1.0] {
        assert!(OverviewSettingsKdl { zoom: Some(ok_z), ..OverviewSettingsKdl::default() }.validate_ranges().is_ok());
    }
    // All 18 non-control non-ASCII WS, 65 C0/DEL/C1 controls, and 17 Bidi rejected in backdrop_color.
    for ch in UNICODE_WS_18.into_iter().chain(all_65_controls()).chain(ALL_17_BIDI) {
        let ov = OverviewSettingsKdl {
            backdrop_color: Some(format!("{ch}#1e1e2e")),
            ..OverviewSettingsKdl::default()
        };
        assert!(ov.validate_ranges().is_err(), "backdrop_color accepted {ch:?}");
    }
    // NOTE: OverviewSettingsKdl::validate_ranges checks is_control() and non-ASCII is_whitespace(),
    // not is_bidi_or_invisible_format(); Bidi chars are still rejected indirectly by is_valid_kdl_hex_color().
    assert!(
        OverviewSettingsKdl {
            backdrop_color: Some("\u{202E}".into()),
            ..OverviewSettingsKdl::default()
        }
        .validate_ranges()
        .is_err()
    );
}
