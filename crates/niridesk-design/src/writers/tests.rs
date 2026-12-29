//! Cross-format invariants for individual resources. End-to-end checks
//! of on-disk edits and undo belong to the shared publication worker.

use super::publication::Publication;
use super::text::{escape_quoted_string, sanitize_ini_unquoted};
use super::*;
use crate::contrast::Rgb;
use crate::gtk_css::GtkVersion;
use crate::presets::{all_presets, default_preset};
use crate::tokens::{ColorMode, EyeCareMode};
use std::path::Path;

#[test]
fn writers_escape_quoted_strings_and_sanitize_ini_tokens() {
    assert_eq!(
        escape_quoted_string("JetBrains \"NiriDesk\"\\Mono\n\t\r"),
        "JetBrains \\\"NiriDesk\\\"\\\\Mono\\n\\t\\r"
    );
    assert_eq!(
        sanitize_ini_unquoted("Noto, Sans=Mono\n\r"),
        "Noto SansMono"
    );

    let mut theme =
        crate::presets::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    theme.mono_family = "JetBrains \"NiriDesk\"\\Mono".to_string();
    theme.cjk_fallback_family = "Noto Sans \"CJK\"\\SC".to_string();

    let toml = render_alacritty_toml(&theme);
    assert!(toml.contains(r#"family = "JetBrains \"NiriDesk\"\\Mono""#));

    let mpv_block = render_mpv_conf(&theme);
    assert!(mpv_block.contains(r#"osd-font="Noto Sans \"CJK\"\\SC""#));
}

#[test]
fn cross_app_light_and_dark_themes_meet_contrast_floors_across_all_presets() {
    for preset in all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
            let bg = theme.roles.background;

            // 1. Alacritty ANSI normal/bright palette contrast vs terminal background
            let alacritty = render_alacritty_toml(&theme);
            let extract_toml_hex = |section: &str, key: &str| -> Rgb {
                let body = alacritty.split(section).nth(1).expect(section);
                let line = body
                    .lines()
                    .find(|l| l.starts_with(&format!("{key} = \"")))
                    .unwrap_or_else(|| panic!("missing {section}.{key}"));
                let hex_pos = line.find('#').expect("hex");
                Rgb::from_hex(&line[hex_pos..hex_pos + 7]).unwrap()
            };
            for color_key in ["red", "green", "yellow", "blue", "magenta", "cyan"] {
                let norm = extract_toml_hex("[colors.normal]", color_key);
                let bright = extract_toml_hex("[colors.bright]", color_key);
                assert!(
                    norm.contrast_ratio(bg) >= 4.5,
                    "Alacritty normal.{color_key} contrast failed for {} {:?}",
                    preset.id,
                    mode
                );
                assert!(
                    bright.contrast_ratio(bg) >= 4.5,
                    "Alacritty bright.{color_key} contrast failed for {} {:?}",
                    preset.id,
                    mode
                );
            }

            // 2. btop text & graph colors vs terminal background
            let btop = render_btop_theme(&theme);
            for key in [
                "main_fg",
                "title",
                "hi_fg",
                "inactive_fg",
                "temp_start",
                "temp_mid",
                "temp_end",
                "cpu_start",
                "cpu_mid",
                "cpu_end",
                "free_start",
                "free_mid",
                "used_start",
                "used_mid",
                "download_start",
                "upload_start",
            ] {
                let line = btop
                    .lines()
                    .find(|l| l.starts_with(&format!("theme[{key}]=\"#")))
                    .unwrap_or_else(|| panic!("missing btop {key}"));
                let hex_pos = line.find('#').unwrap();
                let col = Rgb::from_hex(&line[hex_pos..hex_pos + 7]).unwrap();
                assert!(
                    col.contrast_ratio(bg) >= 4.5,
                    "btop theme[{key}] contrast ({:.2}) < 4.5 for {} {:?}",
                    col.contrast_ratio(bg),
                    preset.id,
                    mode
                );
            }

            // 3. Fish syntax colors vs terminal background & selection contrast
            let fish = render_fish_theme(&theme);
            for var in [
                "fish_color_normal",
                "fish_color_command",
                "fish_color_keyword",
                "fish_color_quote",
                "fish_color_escape",
                "fish_color_error",
                "fish_color_host_remote",
                "fish_color_autosuggestion",
            ] {
                let line = fish
                    .lines()
                    .find(|l| l.starts_with(&format!("set --global {var} ")))
                    .unwrap_or_else(|| panic!("missing {var}"));
                let hex = line.split_whitespace().nth(3).unwrap();
                let col = Rgb::from_hex(&format!("#{hex}")).unwrap();
                assert!(
                    col.contrast_ratio(bg) >= 4.5,
                    "Fish {var} contrast ({:.2}) < 4.5 for {} {:?}",
                    col.contrast_ratio(bg),
                    preset.id,
                    mode
                );
            }
            let sel_line = fish
                .lines()
                .find(|l| l.starts_with("set --global fish_color_selection "))
                .unwrap();
            let sel_fg =
                Rgb::from_hex(&format!("#{}", sel_line.split_whitespace().nth(3).unwrap()))
                    .unwrap();
            let sel_bg_token = sel_line.split("--background=").nth(1).unwrap();
            let sel_bg = Rgb::from_hex(&format!("#{}", sel_bg_token.trim())).unwrap();
            assert!(
                sel_fg.contrast_ratio(sel_bg) >= 7.0,
                "Fish selection contrast < 7.0 for {} {:?}",
                preset.id,
                mode
            );
        }
    }
}

#[test]
fn all_presets_emit_valid_syntax_without_nan_or_injection() {
    for preset in all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let mut theme = preset.resolve(mode, EyeCareMode::Comfort, false);

            // Verify all presets x Dark/Light render cleanly with zero NaN/Inf.
            let outputs = [
                ("niri", render_niri_kdl(&theme)),
                ("alacritty", render_alacritty_toml(&theme)),
                ("kdeglobals", render_kdeglobals(&theme)),
                ("qt6ct_scheme", render_qt6ct_color_scheme(&theme)),
                (
                    "qt6ct_conf",
                    render_qt6ct_conf(&theme, Path::new("/tmp/niridesk.conf")),
                ),
                ("btop", render_btop_theme(&theme)),
                ("cava", render_cava_theme(&theme)),
                ("mpv_conf", render_mpv_conf(&theme)),
                ("mpv_osc", render_mpv_osc_conf(&theme)),
                ("fish", render_fish_theme(&theme)),
                ("nvim", render_nvim_palette_lua(&theme)),
                ("yazi", render_yazi_theme_toml(&theme)),
            ];
            for (name, text) in &outputs {
                let has_float_artifact = text
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|tok| matches!(tok, "NaN" | "inf" | "Inf" | "Infinity"));
                assert!(
                    !has_float_artifact,
                    "floating point artifact found in {name} for {} {:?}",
                    preset.id, mode
                );
            }
            assert!(
                outputs[0].1.contains("insert-hint {") && outputs[0].1.contains("angle=135"),
                "missing theme-synced insert-hint in Niri KDL for {} {:?}",
                preset.id,
                mode
            );
            assert_eq!(
                render_niri_kdl(&theme),
                outputs[0].1,
                "render_niri_kdl must be byte-identical idempotent for {} {:?}",
                preset.id,
                mode
            );

            // Alacritty TOML: balanced quotes on non-comment lines & required sections.
            let alacritty = &outputs[1].1;
            for sec in [
                "[general]",
                "[window]",
                "[font]",
                "[colors.primary]",
                "[colors.normal]",
                "[colors.bright]",
            ] {
                assert!(alacritty.contains(sec), "missing {sec} in Alacritty TOML");
            }
            for line in alacritty.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                let unescaped = trimmed.replace("\\\"", "");
                assert_eq!(
                    unescaped.matches('"').count() % 2,
                    0,
                    "unbalanced quotes in Alacritty TOML line `{line}`"
                );
            }

            // Fish syntax: valid `set --global` & 6-hex token sanity.
            let fish = &outputs[9].1;
            assert!(fish.contains("status is-interactive; or exit 0"));
            assert!(
                fish.lines()
                    .any(|l| l.starts_with("set --global fish_color_selection "))
            );

            // Fcitx5 bundle: theme.conf + 7 well-formed SVGs.
            let fcitx = render_fcitx5_theme(&theme, 1.25).expect("fcitx5 bundle");
            assert_eq!(fcitx.files.len(), 8);
            for (fname, content) in &fcitx.files {
                if fname.ends_with(".svg") {
                    assert!(content.starts_with("<svg ") && content.ends_with("</svg>"));
                }
            }

            // Adversarial injection check on font families, preset_id & metadata labels.
            theme.preset_id = "bad\"\\\n[Injected]\nos.execute('evil')\r\t\0".into();
            theme.mono_family = "Hack \"NiriDesk\"\\Mono\n=evil".into();
            theme.cjk_fallback_family = "Noto \"CJK\"\r\n,Font=1".into();
            theme.label_en = "Bad\n[Injected]=True".into();
            theme.label_zh = "恶意\r\n[段]=1".into();

            let adv_toml = render_alacritty_toml(&theme);
            assert!(adv_toml.contains(r#"family = "Hack \"NiriDesk\"\\Mono\n=evil""#));
            let adv_kde = render_kdeglobals(&theme);
            assert!(!adv_kde.contains("\n[Injected]"));
            let adv_qt6ct = render_qt6ct_conf(&theme, Path::new("/tmp/niridesk \"bad\"\n.conf"));
            assert!(adv_qt6ct.contains(r#"fixed="Hack \"NiriDesk\"\\Mono\n=evil,"#));
            assert!(adv_qt6ct.contains(r#"color_scheme_path="/tmp/niridesk \"bad\"\n.conf""#));
            let adv_mpv = render_mpv_conf(&theme);
            assert!(adv_mpv.contains(r#"osd-font="Noto \"CJK\"\r\n,Font=1""#));
            let adv_fcitx = render_fcitx5_theme(&theme, 1.25).expect("adv fcitx");
            assert!(!adv_fcitx.files["theme.conf"].contains("\n[Injected]"));
            assert!(!adv_fcitx.files["theme.conf"].contains("\n[段]"));
            let adv_nvim = render_nvim_palette_lua(&theme);
            assert!(!adv_nvim.contains("\nos.execute("));
            assert!(
                adv_nvim
                    .contains(r#"preset_id = "bad\"\\\n[Injected]\nos.execute('evil')\r\t\000","#)
            );
            let adv_yazi = render_yazi_theme_toml(&theme);
            assert!(!adv_yazi.contains("\n[Injected]"));
            assert!(!adv_yazi.contains("\n[icon]"));
        }
    }
}

#[test]
fn custom_icon_theme_and_corner_profile_survive_rendering() {
    let theme = default_preset()
        .resolve_with_overrides(
            ColorMode::Dark,
            EyeCareMode::Comfort,
            false,
            Some(0.91),
            Some(1.1),
        )
        .with_corner_profile(crate::CornerProfile::SoftTactile)
        .with_icon_theme(Some("Tela-dark".to_string()));

    let portal = resolve_gnome_portal_settings(&theme);
    assert_eq!(portal.icon_theme, "Tela-dark");
    assert!(render_kdeglobals(&theme).contains("Theme=Tela-dark"));
    assert!(
        render_qt6ct_conf(&theme, Path::new("/tmp/niridesk.conf")).contains("icon_theme=Tela-dark")
    );
    assert!(
        sync_gtk_settings_ini(None, &theme, GtkVersion::Gtk4)
            .contains("gtk-icon-theme-name=Tela-dark")
    );
}

#[test]
fn optical_frost_ring_and_dynamic_pair_avoid_static_fallback() {
    let req = crate::color_field::DynamicThemeRequest {
        seed: Rgb::hex("#ff2a85"),
        variant: crate::color_field::DynamicVariant::AnimePop,
        mode: ColorMode::Dark,
        eye_care: EyeCareMode::Standard,
        corner_profile: crate::CornerProfile::SoftTactile,
        reduced_motion: false,
        opacity_override: None,
        font_scale: Some(1.0),
        optical_frost_ring: true,
    };
    let (dark_theme, light_theme) = crate::color_field::resolve_dynamic_theme_pair(&req);
    let dark_kdl = render_niri_kdl(&dark_theme);
    let light_kdl = render_niri_kdl(&light_theme);
    assert!(dark_kdl.contains(r##"active-color "#ffffff94""##));
    assert!(light_kdl.contains(r##"active-color "#101e247a""##));
    let focus_block = dark_kdl
        .split("focus-ring {")
        .nth(1)
        .and_then(|s| s.split('}').next())
        .unwrap();
    assert!(!focus_block.contains("active-gradient"));
    let dark_accent = dark_theme.roles.accent.to_hex();
    let light_accent = light_theme.roles.accent.to_hex();
    let p = Publication {
        dark: dark_theme,
        light: light_theme,
        is_dark: true,
        flush_rail: false,
        font_points: 14.,
    };
    let part = |path| p.render(path, Path::new("/example/config"), 1.25).unwrap();
    assert_eq!(part("niri/theme/theme.kdl"), dark_kdl);
    let dark_gtk4 = part("themes/NiriDesk-Dark/gtk-4.0/gtk.css");
    let light_gtk4 = part("themes/NiriDesk-Light/gtk-4.0/gtk.css");
    assert!(dark_gtk4.contains(&dark_accent));
    assert!(light_gtk4.contains(&light_accent));
    assert!(!light_gtk4.contains("niridesk_architectural"));
}
