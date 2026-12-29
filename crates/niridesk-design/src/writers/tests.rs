//! Integration and regression tests for `niridesk-design` cross-ecosystem theme writers.

mod input_isolation;

use std::process::Command;

use super::atomic_io::{MANAGED_BEGIN, escape_quoted_string, sanitize_ini_unquoted};
use super::*;
use crate::contrast::Rgb;
use crate::presets::all_presets;
use crate::tokens::{ColorMode, EyeCareMode};

#[test]
fn write_cross_app_themes_preflight_prevents_partial_writes_and_concurrent_collisions() {
    let sandbox = std::env::temp_dir().join(format!(
        "niridesk-preflight-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let targets = ThemeTargetPaths::under_roots(sandbox.join("config"), sandbox.join("data"));
    let theme =
        crate::presets::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);

    // Invalid scale must fail BEFORE creating or modifying any target file.
    assert!(matches!(
        write_cross_app_themes(&theme, &targets, f64::NAN),
        Err(DesignWriteError::InvalidScale(_))
    ));
    assert!(!targets.niri_theme_kdl.exists());
    assert!(!targets.shell_gtk4_css.exists());

    // Symlinked fcitx5 file must fail BEFORE modifying earlier files.
    fs::create_dir_all(&targets.fcitx5_theme_dir).unwrap();
    let decoy = sandbox.join("decoy.conf");
    fs::write(&decoy, "decoy").unwrap();
    std::os::unix::fs::symlink(&decoy, targets.fcitx5_theme_dir.join("theme.conf")).unwrap();
    assert!(matches!(
        write_cross_app_themes(&theme, &targets, 1.25),
        Err(DesignWriteError::SymlinkRejected(_))
    ));
    assert!(!targets.niri_theme_kdl.exists());

    // Concurrent threads writing to the same sandbox must all succeed cleanly.
    let targets2 = ThemeTargetPaths::under_roots(sandbox.join("c2"), sandbox.join("d2"));
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                write_cross_app_themes(&theme, &targets2, 1.25).expect("concurrent write ok");
            });
        }
    });

    let _ = fs::remove_dir_all(&sandbox);
}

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
fn write_cross_app_themes_is_byte_identical_idempotent_in_dark_and_light() {
    let sandbox = std::env::temp_dir().join(format!(
        "niridesk-writers-idempotent-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));

    for mode in [ColorMode::Dark, ColorMode::Light] {
        let mode_root = sandbox.join(mode.as_str());
        let targets =
            ThemeTargetPaths::under_roots(mode_root.join("config"), mode_root.join("data"));
        let theme = crate::presets::default_preset().resolve(mode, EyeCareMode::Comfort, false);

        // Seed user files with custom options to test idempotency of non-destructive merges too.
        let mpv_dir = targets.mpv_conf.parent().unwrap();
        fs::create_dir_all(mpv_dir).unwrap();
        fs::write(&targets.mpv_conf, "hwdec=vaapi\nvolume=80\n").unwrap();

        let osc_dir = targets.mpv_osc_conf.parent().unwrap();
        fs::create_dir_all(osc_dir).unwrap();
        fs::write(&targets.mpv_osc_conf, "layout=bottombar\n").unwrap();

        let btop_dir = targets.btop_conf.parent().unwrap();
        fs::create_dir_all(btop_dir).unwrap();
        fs::write(
            &targets.btop_conf,
            "vim_keys = True\ncolor_theme = \"old\"\n",
        )
        .unwrap();

        let fcitx_dir = targets.fcitx5_classicui_conf.parent().unwrap();
        fs::create_dir_all(fcitx_dir).unwrap();
        fs::write(
            &targets.fcitx5_classicui_conf,
            "Vertical Candidate List=False\nTheme=default\n",
        )
        .unwrap();

        let first_paths = write_cross_app_themes(&theme, &targets, 1.25).expect("first write");
        assert_eq!(first_paths.len(), 30, "expected 30 managed files");
        let first_bytes: Vec<(PathBuf, Vec<u8>)> = first_paths
            .iter()
            .map(|p| (p.clone(), fs::read(p).expect("read first run")))
            .collect();

        let second_paths =
            write_cross_app_themes(&theme, &targets, 1.25).expect("second write");
        assert_eq!(first_paths, second_paths);
        for (path, before) in &first_bytes {
            let after = fs::read(path).expect("read second run");
            assert_eq!(
                before,
                &after,
                "non-idempotent write detected on {} in {:?} mode",
                path.display(),
                mode
            );
        }
    }

    let _ = fs::remove_dir_all(&sandbox);
}

#[test]
fn all_18_presets_cross_app_writers_emit_valid_syntax_without_nan_or_injection() {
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
            let adv_qt6ct =
                render_qt6ct_conf(&theme, Path::new("/tmp/niridesk \"bad\"\n.conf"));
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
                adv_nvim.contains(
                    r#"preset_id = "bad\"\\\n[Injected]\nos.execute('evil')\r\t\000","#
                )
            );
            let adv_yazi = render_yazi_theme_toml(&theme);
            assert!(!adv_yazi.contains("\n[Injected]"));
            assert!(!adv_yazi.contains("\n[icon]"));
        }
    }
}

#[test]
fn multi_archetype_25_file_roundtrip_scales_validates_and_preserves_custom_blocks() {
    let sandbox = std::env::temp_dir().join(format!(
        "niridesk-writers-archetypes-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));

    let has_niri = Command::new("niri")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    let has_fish = Command::new("fish")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());

    let archetypes = [
        ("niridesk_architectural", 0.90_f32, 0.88_f32),
        ("glacier_tactile", 1.20_f32, 1.00_f32),
        ("obsidian_hud", 1.15_f32, 0.92_f32),
    ];

    for (preset_id, font_scale, opacity) in archetypes {
        let preset = crate::presets::find_preset(preset_id).expect("preset");
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let case_root = sandbox.join(format!("{preset_id}-{}", mode.as_str()));
            let targets =
                ThemeTargetPaths::under_roots(case_root.join("config"), case_root.join("data"));

            // Pre-seed user blocks in mpv.conf & alacritty.toml.
            fs::create_dir_all(targets.mpv_conf.parent().unwrap()).unwrap();
            fs::write(&targets.mpv_conf, "hwdec=vaapi\nvolume=75\n").unwrap();
            fs::create_dir_all(targets.alacritty_toml.parent().unwrap()).unwrap();
            fs::write(&targets.alacritty_toml, "[user_seed]\nkeep = false\n").unwrap();

            let theme = preset.resolve_with_overrides(
                mode,
                EyeCareMode::Comfort,
                false,
                Some(opacity),
                Some(font_scale),
            );
            let first = write_cross_app_themes(&theme, &targets, 1.25).expect("first write");
            assert_eq!(first.len(), 30);
            let first_bytes: Vec<Vec<u8>> = first
                .iter()
                .map(|p| fs::read(p).expect("read first"))
                .collect();

            let second = write_cross_app_themes(&theme, &targets, 1.25).expect("second write");
            assert_eq!(first, second);
            for (path, before) in second.iter().zip(first_bytes.iter()) {
                assert!(path.is_file(), "missing {}", path.display());
                let after = fs::read(path).expect("read second");
                assert_eq!(before, &after, "non-idempotent write at {}", path.display());
                let parent = path.parent().unwrap();
                let leftovers = fs::read_dir(parent)
                    .unwrap()
                    .filter_map(Result::ok)
                    .any(|e| e.file_name().to_string_lossy().contains(".tmp-"));
                assert!(!leftovers, "leftover .tmp file in {}", parent.display());
            }

            let mpv_after = fs::read_to_string(&targets.mpv_conf).unwrap();
            assert!(mpv_after.contains("hwdec=vaapi\nvolume=75"));
            assert!(mpv_after.contains(MANAGED_BEGIN));

            let alac_after = fs::read_to_string(&targets.alacritty_toml).unwrap();
            assert!(alac_after.contains(&format!("opacity = {opacity:.2}")));
            assert!(!alac_after.contains("[user_seed]"));

            if has_niri {
                let niri_chk = Command::new("niri")
                    .args(["validate", "-c"])
                    .arg(&targets.niri_theme_kdl)
                    .output()
                    .expect("run niri validate");
                assert!(
                    niri_chk.status.success(),
                    "niri validate failed for {preset_id} {:?}: {}",
                    mode,
                    String::from_utf8_lossy(&niri_chk.stderr)
                );
            }

            if has_fish {
                let fish_chk = Command::new("fish")
                    .args(["--no-execute"])
                    .arg(&targets.fish_theme)
                    .output()
                    .expect("run fish --no-execute");
                assert!(
                    fish_chk.status.success(),
                    "fish --no-execute failed for {preset_id} {:?}: {}",
                    mode,
                    String::from_utf8_lossy(&fish_chk.stderr)
                );
            }
        }
    }

    let _ = fs::remove_dir_all(&sandbox);
}

#[test]
fn custom_icon_theme_and_corner_profile_survive_cross_app_writes() {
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
fn optical_frost_ring_and_dynamic_pair_write_all_30_files_without_static_fallback() {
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

    let sandbox =
        std::env::temp_dir().join(format!("niridesk-dynamic-pair-{}", std::process::id()));
    let _ = fs::remove_dir_all(&sandbox);
    let targets = ThemeTargetPaths::under_roots(sandbox.join("cfg"), sandbox.join("data"));
    let written = write_cross_app_themes_pair(&dark_theme, &light_theme, true, &targets, 1.25)
        .expect("dynamic pair write succeeds");
    assert_eq!(written.len(), 30);

    let dark_gtk4 = fs::read_to_string(&targets.gtk4_dark_theme_css).unwrap();
    let light_gtk4 = fs::read_to_string(&targets.gtk4_light_theme_css).unwrap();
    assert!(dark_gtk4.contains(&dark_theme.roles.accent.to_hex()));
    assert!(light_gtk4.contains(&light_theme.roles.accent.to_hex()));
    assert!(!light_gtk4.contains("niridesk_architectural"));

    if Command::new("niri").arg("--version").output().is_ok() {
        let chk = Command::new("niri")
            .args(["validate", "-c"])
            .arg(&targets.niri_theme_kdl)
            .output()
            .expect("run niri validate");
        assert!(
            chk.status.success(),
            "niri validate failed for optical frost ring KDL: {}",
            String::from_utf8_lossy(&chk.stderr)
        );
    }

    let _ = fs::remove_dir_all(&sandbox);
}
