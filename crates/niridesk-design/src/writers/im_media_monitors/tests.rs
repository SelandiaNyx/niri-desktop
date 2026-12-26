//! Deterministic pure-Rust unit tests for `writers::im_media_monitors` (`btop`, `cava`,
//! `fcitx5`, and `mpv` OSD/OSC renderers and non-destructive config merges).
//!
//! - **Owns**: Edge-case validation of contrast floors, scale snapping, font clamping, INI/comment
//!   injection sanitization, managed-block framing, idempotency, and determinism with zero disk I/O,
//!   zero hardcoded host paths, and zero `env::set_var` calls.
//! - **Does NOT own**: Cross-app filesystem staging (`writers::tests`) or symlink rejection
//!   (`writers::atomic_io::tests`).

use std::collections::BTreeMap;

use super::btop_cava::{render_btop_theme, render_cava_theme, sync_btop_conf};
use super::fcitx5::{render_fcitx5_theme, sync_fcitx5_classicui_conf};
use super::mpv::{mpv_argb_quoted, render_mpv_conf, render_mpv_osc_conf};
use crate::contrast::Rgb;
use crate::presets::{all_presets, default_preset};
use crate::tokens::{ColorMode, EyeCareMode, ResolvedTheme};
use crate::writers::atomic_io::{DesignWriteError, MANAGED_BEGIN, MANAGED_END};

type ThemeRenderer = fn(&ResolvedTheme) -> String;
type ConfigKey = &'static str;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const FCITX5_EXPECTED_FILES: [ConfigKey; 8] = [
    "arrow.svg",
    "check.svg",
    "highlight.svg",
    "menu-highlight.svg",
    "next.svg",
    "panel.svg",
    "prev.svg",
    "theme.conf",
];

const FCITX5_EXPECTED_KEYS: [ConfigKey; 8] = [
    "DarkTheme",
    "EnableFractionalScale",
    "Font",
    "MenuFont",
    "PerScreenDPI",
    "Theme",
    "UseAccentColor",
    "UseDarkTheme",
];

const BTOP_EXPECTED_KEYS: [ConfigKey; 39] = [
    "main_bg",
    "main_fg",
    "title",
    "hi_fg",
    "selected_bg",
    "selected_fg",
    "inactive_fg",
    "graph_text",
    "meter_bg",
    "proc_misc",
    "cpu_box",
    "mem_box",
    "net_box",
    "proc_box",
    "div_line",
    "temp_start",
    "temp_mid",
    "temp_end",
    "cpu_start",
    "cpu_mid",
    "cpu_end",
    "free_start",
    "free_mid",
    "free_end",
    "cached_start",
    "cached_mid",
    "cached_end",
    "available_start",
    "available_mid",
    "available_end",
    "used_start",
    "used_mid",
    "used_end",
    "download_start",
    "download_mid",
    "download_end",
    "upload_start",
    "upload_mid",
    "upload_end",
];

const BTOP_CONTRAST_KEYS: [ConfigKey; 25] = [
    "main_fg",
    "title",
    "hi_fg",
    "proc_misc",
    "temp_start",
    "temp_mid",
    "temp_end",
    "cpu_start",
    "cpu_mid",
    "cpu_end",
    "free_start",
    "free_mid",
    "free_end",
    "cached_start",
    "cached_mid",
    "cached_end",
    "available_start",
    "available_mid",
    "available_end",
    "used_start",
    "used_mid",
    "used_end",
    "download_start",
    "download_mid",
    "download_end",
];

const MPV_OSC_COLOR_KEYS: [ConfigKey; 10] = [
    "background_color",
    "timecode_color",
    "title_color",
    "time_pos_color",
    "time_pos_outline_color",
    "buttons_color",
    "top_buttons_color",
    "small_buttonsL_color",
    "small_buttonsR_color",
    "held_element_color",
];

const _: () = {
    assert!(ALL_17_BIDI_CHARS.len() == 17);
    assert!(FCITX5_EXPECTED_FILES.len() == 8);
    assert!(FCITX5_EXPECTED_KEYS.len() == 8);
    assert!(BTOP_EXPECTED_KEYS.len() == 39);
    assert!(BTOP_CONTRAST_KEYS.len() == 25);
    assert!(MPV_OSC_COLOR_KEYS.len() == 10);
};

fn has_raw_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| (c.is_control() && c != '\n') || ALL_17_BIDI_CHARS.contains(&c))
}

fn hostile_token(prefix: &str, suffix: &str) -> String {
    let mut s = String::from(prefix);
    s.push_str("\r\n[Injected]\nEvil=1,2\x00\x07\x1b\x7f\u{0085}");
    for ch in ALL_17_BIDI_CHARS {
        s.push(ch);
    }
    s.push_str(suffix);
    s
}

fn upper_hex_rgb(c: Rgb) -> String {
    format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)
}

#[test]
fn sync_fcitx5_classicui_conf_writes_managed_keys_and_preserves_other_sections() {
    let theme = default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);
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
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    for bad_scale in [
        0.0,
        -0.0,
        -1.0,
        0.49,
        0.499_999,
        4.000_001,
        4.01,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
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

    let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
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

#[test]
fn render_btop_theme_emits_all_39_keys_with_contrast_and_sanitized_header() {
    let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    theme.preset_id = hostile_token("pre", "set");
    let rendered = render_btop_theme(&theme);
    assert!(!has_raw_control_or_bidi(&rendered));
    assert_eq!(rendered.lines().count(), 1 + BTOP_EXPECTED_KEYS.len());

    let emitted_keys: Vec<&str> = rendered
        .lines()
        .skip(1)
        .map(|line| {
            let rest = line.strip_prefix("theme[").expect("theme[ prefix");
            rest.split_once("]=").expect("]= separator").0
        })
        .collect();
    assert_eq!(emitted_keys, BTOP_EXPECTED_KEYS);
    assert!(rendered.contains("theme[main_bg]=\"\"\n"));

    for mode in [ColorMode::Dark, ColorMode::Light] {
        for eye in EyeCareMode::ALL {
            let resolved = default_preset().resolve(mode, eye, false);
            let out = render_btop_theme(&resolved);
            let bg = resolved.roles.background;
            for key in BTOP_CONTRAST_KEYS
                .into_iter()
                .chain(["upload_start", "upload_mid", "upload_end"])
            {
                let prefix = format!("theme[{key}]=\"");
                let line = out
                    .lines()
                    .find(|l| l.starts_with(&prefix))
                    .unwrap_or_else(|| panic!("missing btop key {key}"));
                let val = line
                    .strip_prefix(&prefix)
                    .and_then(|s| s.strip_suffix('"'))
                    .expect("quoted hex");
                let col = Rgb::from_hex(val).expect("valid hex");
                assert!(
                    col.contrast_ratio(bg) >= 4.5,
                    "btop {key} contrast < 4.5 for {mode:?} {eye:?}: {}",
                    col.contrast_ratio(bg)
                );
            }
        }
    }
}

#[test]
fn sync_btop_conf_handles_edge_cases_and_is_idempotent() {
    let from_empty = sync_btop_conf(Some(""));
    assert_eq!(
        from_empty,
        "color_theme = \"niridesk\"\ntheme_background = False\n"
    );

    let tricky = "\
# color_theme = \"commented\"
# theme_background = True
color_theme_extra = \"keep\"
  theme_background=True
color_theme=\"old1\"
color_theme = \"old2\"
theme_background = True
custom_opt = 7";
    let once = sync_btop_conf(Some(tricky));
    assert!(once.ends_with('\n'));
    assert!(once.contains("# color_theme = \"commented\"\n"));
    assert!(once.contains("color_theme_extra = \"keep\"\n"));
    assert!(once.contains("custom_opt = 7\n"));
    assert_eq!(once.matches("color_theme = \"niridesk\"").count(), 1);
    assert_eq!(once.matches("theme_background = False").count(), 1);
    assert!(!once.contains("old1"));
    assert!(!once.contains("old2"));
    assert_eq!(once.matches("theme_background=").count(), 0);

    // Reversed key order stays in place without duplicating managed keys.
    let reversed = "theme_background = False\ncolor_theme = \"niridesk\"\n";
    assert_eq!(sync_btop_conf(Some(reversed)), reversed);

    // Idempotency check.
    assert_eq!(sync_btop_conf(Some(&once)), once);
    let fresh = sync_btop_conf(None);
    assert_eq!(sync_btop_conf(Some(&fresh)), fresh);
}

#[test]
fn render_cava_theme_formats_gradient_stops_and_sanitizes_header() {
    for mode in [ColorMode::Dark, ColorMode::Light] {
        let mut theme = default_preset().resolve(mode, EyeCareMode::Comfort, false);
        theme.preset_id = hostile_token("cava", "preset");
        let r = &theme.roles;
        let out = render_cava_theme(&theme);

        assert!(!has_raw_control_or_bidi(&out));
        assert_eq!(out.lines().count(), 9);
        assert!(out.contains("\n[color]\n"));
        assert!(out.contains("background = default\n"));
        assert!(out.contains("gradient = 1\n"));
        assert!(out.contains(&format!("foreground = '{}'\n", r.accent)));
        assert!(out.contains(&format!(
            "gradient_color_1 = '{}'\n",
            r.background.mix(r.accent, 0.45)
        )));
        assert!(out.contains(&format!("gradient_color_2 = '{}'\n", r.accent)));
        assert!(out.contains(&format!("gradient_color_3 = '{}'\n", r.accent_hover)));
        assert!(out.contains(&format!("gradient_color_4 = '{}'\n", r.secondary)));
    }
}

#[test]
fn render_fcitx5_theme_scale_boundaries_and_device_px_snapping() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let cases = [
        (0.5, "2.000", "9.000", "30.000"),
        (1.0, "1.000", "8.500", "31.000"),
        (1.25, "0.800", "8.400", "31.200"),
        (1.5, "1.333", "8.667", "30.667"),
        (2.0, "1.000", "8.500", "31.000"),
        (4.0, "1.000", "8.500", "31.000"),
    ];
    for (scale, stroke_w, inset, span) in cases {
        let bundle = render_fcitx5_theme(&theme, scale).expect("valid boundary scale");
        let panel = &bundle.files["panel.svg"];
        assert!(
            panel.contains(&format!("stroke-width=\"{stroke_w}\"")),
            "scale {scale}: {panel}"
        );
        assert!(
            panel.contains(&format!("x=\"{inset}\" y=\"{inset}\"")),
            "scale {scale}: {panel}"
        );
        assert!(
            panel.contains(&format!("width=\"{span}\" height=\"{span}\"")),
            "scale {scale}: {panel}"
        );
    }
}

#[test]
fn render_fcitx5_theme_bundle_inventory_radii_spine_and_shadow_modes() {
    let mut dark = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    dark.geometry.card_radius_px = 24;
    dark.geometry.control_radius_px = 18;
    dark.geometry.accent_spine_px = 0;

    let b_dark = render_fcitx5_theme(&dark, 1.0).expect("dark bundle");
    let file_keys: Vec<&str> = b_dark.files.keys().map(String::as_str).collect();
    let cfg_keys: Vec<&str> = b_dark.classicui_keys.keys().map(String::as_str).collect();
    assert_eq!(file_keys, FCITX5_EXPECTED_FILES);
    assert_eq!(cfg_keys, FCITX5_EXPECTED_KEYS);

    let panel_no_spine = &b_dark.files["panel.svg"];
    let hl_no_spine = &b_dark.files["highlight.svg"];
    assert!(panel_no_spine.contains("rx=\"8\""));
    assert!(panel_no_spine.contains("fill-opacity=\"0.28\""));
    assert_eq!(panel_no_spine.matches("<rect ").count(), 2);
    assert!(hl_no_spine.contains("rx=\"5\""));
    assert_eq!(hl_no_spine.matches("<rect ").count(), 1);

    let mut light = default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);
    light.geometry.accent_spine_px = 2;
    let b_light = render_fcitx5_theme(&light, 1.0).expect("light bundle");
    let panel_spine = &b_light.files["panel.svg"];
    let hl_spine = &b_light.files["highlight.svg"];
    assert!(panel_spine.contains("fill-opacity=\"0.14\""));
    assert_eq!(panel_spine.matches("<rect ").count(), 3);
    assert!(panel_spine.contains(&format!("width=\"2.000\" height=\"24\" rx=\"1\" fill=\"{}\"", light.roles.accent)));
    assert_eq!(hl_spine.matches("<rect ").count(), 2);
    assert!(hl_spine.contains(&format!("width=\"2.000\" height=\"12\" rx=\"1\" fill=\"{}\"", light.roles.secondary)));

    let theme_conf = &b_light.files["theme.conf"];
    for (name, content) in &b_light.files {
        if let Some(svg) = name.strip_suffix(".svg") {
            let svg_name = format!("{svg}.svg");
            assert!(theme_conf.contains(&svg_name), "theme.conf missing {svg_name}");
            assert!(content.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" "));
            assert!(content.ends_with("</svg>"));
            assert!(!content.contains('\n') && !content.contains('\r'));
        }
    }
}

#[test]
fn render_fcitx5_theme_font_pt_clamping_and_metadata_sanitization() {
    let cases = [
        (0.0, "10"),
        (-10.0, "10"),
        (13.33, "10"),
        (16.0, "12"),
        (64.0, "48"),
        (999.0, "48"),
        (f32::NAN, "11"),
        (f32::INFINITY, "11"),
        (f32::NEG_INFINITY, "11"),
    ];
    for (base_px, expected_pt) in cases {
        let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        theme.base_size_px = base_px;
        let bundle = render_fcitx5_theme(&theme, 1.0).expect("clamped font");
        let suffix = format!(" {expected_pt}\"");
        assert!(
            bundle.classicui_keys["Font"].ends_with(&suffix),
            "base_size_px={base_px}: {}",
            bundle.classicui_keys["Font"]
        );
        assert_eq!(bundle.classicui_keys["Font"], bundle.classicui_keys["MenuFont"]);
    }

    let mut dirty = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    dirty.preset_id = hostile_token("id", "end");
    dirty.label_en = hostile_token("Label", "EN");
    dirty.label_zh = hostile_token("标签", "中");
    dirty.cjk_fallback_family = "Noto \"CJK\"\\SC\n\t\x07\u{202E}=,".to_string();
    let bundle = render_fcitx5_theme(&dirty, 1.0).expect("dirty metadata sanitized");
    let theme_conf = &bundle.files["theme.conf"];
    assert!(!has_raw_control_or_bidi(theme_conf));
    assert!(!theme_conf.lines().any(|l| l.trim() == "[Injected]"));

    let font = &bundle.classicui_keys["Font"];
    assert!(font.contains(r#"Noto \"CJK\"\\SC\n\t"#));
    assert!(!has_raw_control_or_bidi(font));

    // When merged into classicui.conf, structural INI delimiters `,` and `=` inside quotes are stripped.
    let synced = sync_fcitx5_classicui_conf(None, &bundle.classicui_keys);
    let font_line = synced
        .lines()
        .find(|l| l.starts_with("Font="))
        .expect("Font line");
    assert!(!font_line.contains(','));
    assert_eq!(font_line.matches('=').count(), 1);
}

#[test]
fn sync_fcitx5_classicui_conf_sections_duplicates_filtering_and_idempotency() {
    let mut keys = BTreeMap::new();
    keys.insert("Theme".to_string(), "niridesk".to_string());
    keys.insert("Font".to_string(), "\"Sans 11\"".to_string());
    // Keys that sanitize to empty must be skipped completely.
    keys.insert(String::new(), "ignored".to_string());
    keys.insert("\r\n=,\x07\u{202E}".to_string(), "ignored".to_string());
    // Key with injected newline/equals/Bidi must stay on one root line.
    keys.insert("Bad\n[Evil]=Key\u{202E}".to_string(), "v1=v2,v3".to_string());

    let existing = "\
# header
Theme=old1
Theme=old2
Custom=a=b
# Theme=commented
[SectionOne]
Theme=section_override
Flag=1
[SectionTwo]
Flag=2";
    let once = sync_fcitx5_classicui_conf(Some(existing), &keys);
    assert!(once.ends_with('\n'));
    assert!(!has_raw_control_or_bidi(&once));
    assert!(!once.lines().any(|l| l.trim() == "[Evil]"));
    assert!(once.contains("Custom=a=b\n"));
    assert!(once.contains("# Theme=commented\n"));

    let root_part = once.split("[SectionOne]").next().expect("root section");
    assert_eq!(root_part.matches("Theme=niridesk\n").count(), 1);
    assert_eq!(root_part.matches("Font=\"Sans 11\"\n").count(), 1);
    assert!(root_part.contains("Bad[Evil]Key=v1v2v3\n"));
    assert!(!root_part.contains("old1") && !root_part.contains("old2"));
    assert!(!root_part.contains("ignored"));

    // Managed key inside [SectionOne] must never be overwritten, and unseen keys only flush once.
    let sec_one = once
        .split("[SectionOne]")
        .nth(1)
        .and_then(|s| s.split("[SectionTwo]").next())
        .expect("section one body");
    assert!(sec_one.contains("Theme=section_override\n"));
    assert!(!sec_one.contains("Font="));
    let sec_two = once.split("[SectionTwo]").nth(1).expect("section two body");
    assert!(!sec_two.contains("Font="));

    // Empty input and idempotency.
    let empty_keys: BTreeMap<String, String> = BTreeMap::new();
    assert_eq!(sync_fcitx5_classicui_conf(None, &empty_keys), "# Managed by niridesk-design\n");
    assert_eq!(sync_fcitx5_classicui_conf(Some(""), &empty_keys), "");
    assert_eq!(sync_fcitx5_classicui_conf(Some("\n"), &empty_keys), "\n");
    assert_eq!(sync_fcitx5_classicui_conf(Some(&once), &keys), once);
}

#[test]
fn mpv_argb_quoted_bounds_rounding_and_channel_ordering() {
    let sample = Rgb::new(0x12, 0xAB, 0xEF);
    assert_eq!(mpv_argb_quoted(sample, 0.0), "\"#0012ABEF\"");
    assert_eq!(mpv_argb_quoted(sample, 1.0), "\"#FF12ABEF\"");
    assert_eq!(mpv_argb_quoted(sample, 0.80), "\"#CC12ABEF\"");
    assert_eq!(mpv_argb_quoted(sample, 0.5), "\"#8012ABEF\"");
    assert_eq!(mpv_argb_quoted(sample, -0.5), "\"#0012ABEF\"");
    assert_eq!(mpv_argb_quoted(sample, 1.5), "\"#FF12ABEF\"");
    assert_eq!(mpv_argb_quoted(sample, f32::NAN), "\"#FF12ABEF\"");
    assert_eq!(mpv_argb_quoted(sample, f32::INFINITY), "\"#FF12ABEF\"");
    assert_eq!(mpv_argb_quoted(sample, f32::NEG_INFINITY), "\"#FF12ABEF\"");
}

#[test]
fn render_mpv_conf_and_osc_conf_blocks_contrast_and_sanitization() {
    let renderers: [(&str, ThemeRenderer); 4] = [
        ("btop", render_btop_theme),
        ("cava", render_cava_theme),
        ("mpv_conf", render_mpv_conf),
        ("mpv_osc", render_mpv_osc_conf),
    ];

    let mut hostile_theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    hostile_theme.preset_id = hostile_token("mpv", "id");
    hostile_theme.cjk_fallback_family = "Noto \"SC\"\\Mono\n\r\t\x07\u{202E}".to_string();

    for (name, render_fn) in renderers {
        let out = render_fn(&hostile_theme);
        assert!(
            !has_raw_control_or_bidi(&out),
            "{name} leaked raw control or Bidi char:\n{out}"
        );
        assert!(
            !out.lines().any(|l| l.trim() == "[Injected]"),
            "{name} leaked injected section"
        );
    }

    let mpv_out = render_mpv_conf(&hostile_theme);
    assert!(mpv_out.starts_with(MANAGED_BEGIN));
    assert!(mpv_out.trim_end().ends_with(MANAGED_END));
    assert!(mpv_out.contains(r#"osd-font="Noto \"SC\"\\Mono\n\r\t""#));
    assert!(mpv_out.contains("osd-outline-color=\"#CC"));

    for preset in all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
            let r = &theme.roles;

            let mpv = render_mpv_conf(&theme);
            let sel_line = mpv
                .lines()
                .find(|l| l.starts_with("osd-selected-color=\"#FF"))
                .expect("osd-selected-color");
            let sel_hex = &sel_line["osd-selected-color=\"#FF".len().."osd-selected-color=\"#FF".len() + 6];
            let sel_rgb = Rgb::from_hex(&format!("#{sel_hex}")).expect("valid mpv hex");
            assert!(
                sel_rgb.contrast_ratio(r.background) >= 4.5,
                "mpv selected contrast < 4.5 for {} {mode:?}",
                preset.id
            );
            assert!(mpv.contains(&format!(
                "osd-selected-outline-color=\"#FF{}\"",
                &upper_hex_rgb(r.background)[1..]
            )));

            let osc = render_mpv_osc_conf(&theme);
            assert!(osc.starts_with(MANAGED_BEGIN));
            assert!(osc.trim_end().ends_with(MANAGED_END));
            assert!(osc.contains("layout=bottombar\n"));
            assert!(osc.contains("seekbarstyle=bar\n"));
            for key in MPV_OSC_COLOR_KEYS {
                let prefix = format!("{key}=#");
                let line = osc
                    .lines()
                    .find(|l| l.starts_with(&prefix))
                    .unwrap_or_else(|| panic!("missing osc key {key}"));
                let hex = line.split_once('=').expect("key=val").1;
                assert_eq!(hex.len(), 7, "osc {key} must be #RRGGBB: {hex}");
                assert!(hex[1..].bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)));
            }
        }
    }
}

#[test]
fn all_renderers_are_deterministic_across_presets_and_modes() {
    for preset in all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
            assert_eq!(render_btop_theme(&theme), render_btop_theme(&theme));
            assert_eq!(render_cava_theme(&theme), render_cava_theme(&theme));
            assert_eq!(render_mpv_conf(&theme), render_mpv_conf(&theme));
            assert_eq!(render_mpv_osc_conf(&theme), render_mpv_osc_conf(&theme));
            assert_eq!(
                render_fcitx5_theme(&theme, 1.25).expect("valid fcitx5 bundle"),
                render_fcitx5_theme(&theme, 1.25).expect("valid fcitx5 bundle")
            );
        }
    }
}
