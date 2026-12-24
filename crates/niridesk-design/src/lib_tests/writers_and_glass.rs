//! Cross-application theme writer round-trip and worst-case glass contrast tests (part 2).

use std::cell::RefCell;
use std::process::Command;
use std::rc::Rc;

use crate::*;

use super::GTK_CSS_TEST_LOCK;

#[test]
fn cross_app_9_ecosystem_writers_atomic_roundtrip_and_non_destructive_preservation() {
    let sandbox = std::env::temp_dir().join(format!(
        "niridesk-design-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let targets = ThemeTargetPaths::under_roots(sandbox.join("config"), sandbox.join("data"));

    // Pre-seed user settings in `mpv.conf` and `btop.conf` to verify non-destructive preservation!
    std::fs::create_dir_all(targets.mpv_conf.parent().unwrap()).unwrap();
    std::fs::write(&targets.mpv_conf, "hwdec=vaapi\nvo=gpu-next\n").unwrap();
    std::fs::create_dir_all(targets.btop_conf.parent().unwrap()).unwrap();
    std::fs::write(
        &targets.btop_conf,
        "update_ms = 500\ncolor_theme = \"Default\"\n",
    )
    .unwrap();

    let std_cfg = targets.fcitx5_classicui_conf.clone();
    std::fs::create_dir_all(std_cfg.parent().unwrap()).unwrap();
    std::fs::write(&std_cfg, "CustomUserOption=42\nTheme=OldTheme\n").unwrap();

    let theme = find_preset("miku_blueprint").unwrap().resolve(
        ColorMode::Dark,
        EyeCareMode::Comfort,
        false,
    );

    let written = write_cross_app_themes(&theme, &targets, 1.25).expect("atomic write ok");
    assert_eq!(written.len(), 31);
    for path in &written {
        assert!(path.is_file(), "expected written file {}", path.display());
    }

    let gtk3_ini = std::fs::read_to_string(&targets.gtk3_settings_ini).unwrap();
    assert!(!gtk3_ini.contains("gtk-application-prefer-dark-theme"));
    assert!(gtk3_ini.contains("gtk-theme-name=NiriDesk-Dark"));
    assert!(gtk3_ini.contains("gtk-icon-theme-name=Papirus-Dark"));

    let gtk4_ini = std::fs::read_to_string(&targets.gtk4_settings_ini).unwrap();
    assert!(!gtk4_ini.contains("gtk-application-prefer-dark-theme"));
    assert!(gtk4_ini.contains("gtk-icon-theme-name=Papirus-Dark"));

    let classicui = std::fs::read_to_string(&targets.fcitx5_classicui_conf).unwrap();
    assert!(classicui.contains("CustomUserOption=42"));
    assert!(classicui.contains("Theme=niridesk"));
    assert!(!classicui.contains("Theme=OldTheme"));

    let kdl = std::fs::read_to_string(&targets.niri_theme_kdl).unwrap();
    assert!(kdl.contains("focus-ring {"));
    assert!(kdl.contains("niridesk-(deck|omniray|ai|notifications"));

    let alacritty = std::fs::read_to_string(&targets.alacritty_toml).unwrap();
    assert!(alacritty.contains("[colors.normal]"));
    assert!(alacritty.contains("[colors.bright]"));

    let gtk3_dark = std::fs::read_to_string(&targets.gtk3_dark_theme_css).unwrap();
    assert!(gtk3_dark.contains("@define-color theme_bg_color"));
    assert!(gtk3_dark.contains("gtk-contained-dark.css"));
    let gtk3_light = std::fs::read_to_string(&targets.gtk3_light_theme_css).unwrap();
    assert!(gtk3_light.contains("@define-color theme_bg_color"));
    assert!(gtk3_light.contains("gtk-contained.css"));
    let gtk3_user = std::fs::read_to_string(&targets.gtk3_css).unwrap();
    assert!(!gtk3_user.contains("@define-color theme_bg_color"));
    let gtk4_user = std::fs::read_to_string(&targets.gtk4_css).unwrap();
    assert!(gtk4_user.contains("@define-color accent_bg_color"));
    assert!(gtk4_user.contains("@define-color window_bg_color"));
    assert!(find_gtk416_css_tokens(&gtk4_user).is_empty());

    let kde = std::fs::read_to_string(&targets.kdeglobals).unwrap();
    assert!(kde.contains("[Colors:Selection]"));
    assert!(kde.contains("AccentColor="));
    assert!(kde.contains("widgetStyle=Fusion"));
    assert!(kde.contains("Theme=Papirus-Dark"));

    let qt_conf = std::fs::read_to_string(&targets.qt6ct_conf).unwrap();
    assert!(qt_conf.contains("style=Fusion"));
    assert!(qt_conf.contains("icon_theme=Papirus-Dark"));

    let nvim_lua = std::fs::read_to_string(&targets.nvim_palette_lua).unwrap();
    assert!(nvim_lua.contains("return {"));
    assert!(nvim_lua.contains("preset_id = \"miku_blueprint\""));
    assert!(nvim_lua.contains("transparent = true"));

    let yazi_toml = std::fs::read_to_string(&targets.yazi_theme_toml).unwrap();
    assert!(yazi_toml.contains("[flavor]"));
    assert!(yazi_toml.contains("[indicator]"));
    assert!(yazi_toml.contains("[filetype]"));
    assert!(!yazi_toml.contains("[icon]"));

    let qt_scheme = std::fs::read_to_string(&targets.qt6ct_colors_conf).unwrap();
    assert!(qt_scheme.contains("[ColorScheme]"));
    let active_line = qt_scheme
        .lines()
        .find(|l| l.starts_with("active_colors="))
        .unwrap();
    assert_eq!(
        active_line.split(", ").count(),
        22,
        "Qt6 QPalette expects 22 roles"
    );

    let btop_theme = std::fs::read_to_string(&targets.btop_theme).unwrap();
    assert!(btop_theme.contains("theme[cpu_mid]="));
    let btop_conf = std::fs::read_to_string(&targets.btop_conf).unwrap();
    assert!(btop_conf.contains("update_ms = 500"));
    assert!(btop_conf.contains("color_theme = \"niridesk\""));

    let cava = std::fs::read_to_string(&targets.cava_theme).unwrap();
    assert!(cava.contains("gradient_color_4 ="));

    let mpv = std::fs::read_to_string(&targets.mpv_conf).unwrap();
    assert!(mpv.contains("osd-selected-color="));
    assert!(
        mpv.contains("hwdec=vaapi") && mpv.contains("vo=gpu-next"),
        "mpv writer must preserve user hardware decoding lines!"
    );

    let fish = std::fs::read_to_string(&targets.fish_theme).unwrap();
    assert!(fish.contains("set --global fish_color_command"));
    if Command::new("fish")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let syntax_check = Command::new("fish")
            .arg("--no-execute")
            .arg(&targets.fish_theme)
            .output()
            .unwrap();
        assert!(
            syntax_check.status.success(),
            "fish --no-execute failed: {}",
            String::from_utf8_lossy(&syntax_check.stderr)
        );
    }

    let fcitx_conf =
        std::fs::read_to_string(targets.fcitx5_theme_dir.join("theme.conf")).unwrap();
    assert!(fcitx_conf.contains("[InputPanel]"));
    assert!(fcitx_conf.contains("ScaleWithDPI=True"));

    // Verify symlink protection refuses writing through a symlink target.
    let symlink_path = sandbox.join("symlink-theme.kdl");
    std::os::unix::fs::symlink(&targets.niri_theme_kdl, &symlink_path).unwrap();
    let mut bad_targets = targets.clone();
    bad_targets.niri_theme_kdl = symlink_path;
    assert!(matches!(
        write_cross_app_themes(&theme, &bad_targets, 1.25),
        Err(DesignWriteError::SymlinkRejected(_))
    ));

    let _ = std::fs::remove_dir_all(&sandbox);
}

#[test]
fn all_18_presets_worst_case_glass_contrast_and_elevation_hierarchy() {
    for preset in all_presets() {
        for mode in ColorMode::ALL {
            let worst_wallpaper = if mode.is_dark() {
                Rgb::WHITE
            } else {
                Rgb::BLACK
            };

            // 1. Default calibrated glass: ink >= 7.0 AAA and muted >= 4.5 AA over worst wallpaper!
            let default_t = preset.resolve(mode, EyeCareMode::Standard, false);
            let comp_def = default_t.roles.surface_card.composite_over_srgb(
                f64::from(default_t.elevation.rail_opacity),
                worst_wallpaper,
            );
            assert!(
                default_t.roles.ink.contrast_ratio(comp_def) >= WCAG_AAA_NORMAL,
                "{} {:?} default rail_opacity={:.2}: ink CR {:.2} < 7.0 over worst wallpaper",
                preset.id,
                mode,
                default_t.elevation.rail_opacity,
                default_t.roles.ink.contrast_ratio(comp_def)
            );
            assert!(
                default_t.roles.ink_muted.contrast_ratio(comp_def) >= WCAG_AA_NORMAL,
                "{} {:?} default rail_opacity={:.2}: muted CR {:.2} < 4.5 over worst wallpaper",
                preset.id,
                mode,
                default_t.elevation.rail_opacity,
                default_t.roles.ink_muted.contrast_ratio(comp_def)
            );
            assert!(
                default_t.elevation.rail_opacity <= default_t.elevation.deck_opacity
                    && default_t.elevation.deck_opacity <= default_t.elevation.studio_opacity,
                "{} {:?} elevation hierarchy inverted",
                preset.id,
                mode
            );

            // 2. Full 65%..=100% opacity override sweep: no inversion & ink/muted >= 4.5 AA.
            for pct in (65..=100).step_by(5) {
                let op = pct as f32 / 100.0;
                let t = preset.resolve_with_overrides(
                    mode,
                    EyeCareMode::Standard,
                    false,
                    Some(op),
                    None,
                );
                assert!(
                    t.elevation.rail_opacity <= t.elevation.deck_opacity
                        && t.elevation.deck_opacity <= t.elevation.studio_opacity,
                    "{} {:?} op={op:.2}: hierarchy inverted ({:.2} / {:.2} / {:.2})",
                    preset.id,
                    mode,
                    t.elevation.rail_opacity,
                    t.elevation.deck_opacity,
                    t.elevation.studio_opacity
                );
                let comp = t
                    .roles
                    .surface_card
                    .composite_over_srgb(f64::from(t.elevation.rail_opacity), worst_wallpaper);
                assert!(
                    t.roles.ink.contrast_ratio(comp) >= WCAG_AA_NORMAL,
                    "{} {:?} op={op:.2}: ink CR {:.2} < 4.5 over worst wallpaper",
                    preset.id,
                    mode,
                    t.roles.ink.contrast_ratio(comp)
                );
                assert!(
                    t.roles.ink_muted.contrast_ratio(comp) >= WCAG_AA_NORMAL,
                    "{} {:?} op={op:.2}: muted CR {:.2} < 4.5 over worst wallpaper",
                    preset.id,
                    mode,
                    t.roles.ink_muted.contrast_ratio(comp)
                );
                if pct >= 82 {
                    assert!(
                        t.roles.ink.contrast_ratio(comp) >= WCAG_AAA_NORMAL,
                        "{} {:?} op={op:.2}: ink CR {:.2} < 7.0 AAA",
                        preset.id,
                        mode,
                        t.roles.ink.contrast_ratio(comp)
                    );
                }
            }
        }
    }
}

#[test]
fn all_108_preset_mode_archetype_css_zero_warnings_and_polarity_tokens() {
    let mut count = 0usize;
    for preset in all_presets() {
        for mode in ColorMode::ALL {
            for profile in CornerProfile::ALL {
                count += 1;
                let theme = preset
                    .resolve(mode, EyeCareMode::Comfort, false)
                    .with_corner_profile(profile);
                let css = generate_shell_gtk4_css(&theme);

                // Polarity-aware hover/active fills must be flattened to concrete Hex and meet AA vs foregrounds.
                assert!(
                    find_gtk416_css_tokens(&css).is_empty(),
                    "{} {:?} {:?}: residual GTK 4.16+ syntax: {:?}",
                    preset.id,
                    mode,
                    profile,
                    find_gtk416_css_tokens(&css)
                );
                let extract_rule_bg = |selector: &str| -> Rgb {
                    let start = css
                        .find(selector)
                        .unwrap_or_else(|| panic!("missing selector {selector}"));
                    let block = &css[start..];
                    let needle = "background-color: #";
                    let pos = block.find(needle).unwrap_or_else(|| {
                        panic!("missing background-color hex in {selector}")
                    });
                    Rgb::from_hex(&block[pos + needle.len() - 1..pos + needle.len() + 6])
                        .unwrap()
                };
                let err_hover = extract_rule_bg("button.nd-action-btn.destructive:hover {");
                let acc_active = extract_rule_bg("button.nd-action-btn.primary:active,");
                assert!(
                    err_hover.contrast_ratio(theme.roles.on_error)
                        >= WCAG_AA_NORMAL
                            .min(theme.roles.error.contrast_ratio(theme.roles.on_error)),
                    "{} {:?} {:?}: destructive:hover regressed contrast",
                    preset.id,
                    mode,
                    profile
                );
                assert!(
                    acc_active.contrast_ratio(theme.roles.on_accent)
                        >= WCAG_AA_NORMAL
                            .min(theme.roles.accent.contrast_ratio(theme.roles.on_accent)),
                    "{} {:?} {:?}: primary:active regressed contrast",
                    preset.id,
                    mode,
                    profile
                );

                // SoftTactile must never force a 2px accent spine on top/bottom rails or Fcitx5 SVG.
                if profile == CornerProfile::SoftTactile {
                    assert_eq!(theme.geometry.accent_spine_px, 0);
                    assert!(
                        !css.contains(&format!(
                            "border-bottom: 2px solid {};",
                            theme.roles.accent
                        )),
                        "{} {:?}: SoftTactile leaked 2px bottom accent spine",
                        preset.id,
                        mode
                    );
                    let fcitx = render_fcitx5_theme(&theme, 1.0).unwrap();
                    assert!(
                        !fcitx.files["highlight.svg"].contains("width=\"2"),
                        "SoftTactile Fcitx5 highlight.svg leaked accent spine"
                    );
                }

                // Telemetry sub-label floor must be >= 10px and `--nd-warning-soft` must flatten cleanly.
                assert!(
                    !css.contains("font-size: 9px;"),
                    "{} {:?} {:?}: found tiny 9px font-size",
                    preset.id,
                    mode,
                    profile
                );
                assert!(
                    !css.contains("var(") && !css.contains("color-mix"),
                    "{} {:?} {:?}: found unflattened var()/color-mix",
                    preset.id,
                    mode,
                    profile
                );
                let warn_needle =
                    "button.nd-telemetry-monitor.sev-warn {\n  background-color: rgba(";
                assert!(
                    css.contains(warn_needle),
                    "{} {:?} {:?}: missing flattened --nd-warning-soft rgba()",
                    preset.id,
                    mode,
                    profile
                );

                // GTK4 CssProvider must parse with 0 errors / 0 warnings.
                let errs = {
                    let _guard = GTK_CSS_TEST_LOCK.lock().unwrap();
                    let provider = gtk4::glib::Object::new::<gtk4::CssProvider>();
                    let errors: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
                    let errors_clone = Rc::clone(&errors);
                    provider.connect_parsing_error(move |_p, sec, err| {
                        errors_clone.borrow_mut().push(format!(
                            "line {}: {}",
                            sec.start_location().lines() + 1,
                            err
                        ));
                    });
                    provider.load_from_string(&css);
                    errors.borrow().clone()
                };
                assert!(
                    errs.is_empty(),
                    "GTK4 CSS error in {} {:?} {:?}: {:?}",
                    preset.id,
                    mode,
                    profile,
                    errs
                );
            }
        }
    }
    assert_eq!(count, 114);
}

#[test]
fn writers_preserve_user_ini_sections_and_respect_unified_spine_radius() {
    let light = default_preset().resolve(ColorMode::Light, EyeCareMode::Standard, false);
    let dark = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);

    let existing_kde =
        "[Shortcuts]\nCopy=Ctrl+Shift+C\n[General]\nUserPref=keep\nColorScheme=Old\n";
    let merged_kde = sync_kdeglobals(Some(existing_kde), &dark);
    assert!(merged_kde.contains("[Shortcuts]\nCopy=Ctrl+Shift+C"));
    assert!(merged_kde.contains("UserPref=keep"));
    assert!(merged_kde.contains("ColorScheme=NiriDeskDark"));
    assert!(!merged_kde.contains("ColorScheme=Old"));
    assert!(merged_kde.contains(",-1,5,400,0,0,0,0,0"));

    let existing_qt =
        "[Troubleshooting]\nforce_raster_widgets=0\n[Appearance]\nstyle=Windows\n";
    let merged_qt = sync_qt6ct_conf(
        Some(existing_qt),
        &light,
        std::path::Path::new("/tmp/s.conf"),
    );
    assert!(merged_qt.contains("[Troubleshooting]\nforce_raster_widgets=0"));
    assert!(merged_qt.contains("style=Fusion"));
    assert!(!merged_qt.contains("style=Windows"));
    assert!(merged_qt.contains(",-1,5,400,0,0,0,0,0"));

    let flush_kdl = render_niri_kdl_with_rail_style(&dark, true);
    assert!(
        flush_kdl.contains("match namespace=\"^niridesk-rail$\"\n    geometry-corner-radius 0")
    );
    assert!(
        flush_kdl.contains(
            "match namespace=\"^niridesk-rail-[a-z]+$\"\n    geometry-corner-radius 12"
        )
    );
    assert!(flush_kdl.contains("architectural_crisp"));
}
