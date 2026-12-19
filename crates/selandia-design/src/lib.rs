//! Shared architectural design system, strict single-language i18n copy validator,
//! 18 WCAG AAA (`>= 7.0:1`) contrast-verified presets, GTK 4.24 CSS generator,
//! and atomic 11-application cross-ecosystem theme writers (`theme.kdl`, `alacritty.toml`,
//! `gtk-3.0/4.0`, `fcitx5`, `kdeglobals`/`qt6ct`, `btop`, `cava`, `mpv`, `fish`,
//! `nvim/lua/selandia_palette.lua`, `yazi/theme.toml`).

pub mod contrast;
pub mod gtk_css;
pub mod i18n;
pub mod presets;
pub mod tokens;
pub mod writers;

pub use contrast::{
    AnsiPalette, ColorParseError, Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL, WCAG_UI_COMPONENT,
};
pub use gtk_css::{
    GtkVersion, generate_adaptive_gtk4_user_css, generate_app_gtk_css,
    generate_clean_gtk3_user_css, generate_named_gtk3_theme_css, generate_named_gtk4_theme_css,
    generate_shell_gtk4_css,
};
pub use i18n::{
    CopyViolation, IntoUiLocale, UiLocale, contains_cjk, is_cjk_char, tr, tr_const, tr_str,
    validate_single_language_copy,
};
pub use presets::{PRESETS, all_presets, default_preset, find_preset};
pub use tokens::{
    ColorMode, CornerGeometry, CornerProfile, DesignPreset, ElevationTokens, EyeCareMode,
    MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE, MIN_OPACITY_OVERRIDE, RawPalette,
    ResolvedTheme, SemanticRoles, TypographyPairing, resolve_opacity_override, spacing,
};
pub use writers::{
    DesignWriteError, Fcitx5ThemeBundle, GnomePortalSettings, ThemeTargetPaths,
    map_accent_to_gnome_portal_name, render_alacritty_toml, render_btop_theme, render_cava_theme,
    render_fcitx5_theme, render_fish_theme, render_kdeglobals, render_mpv_conf,
    render_mpv_osc_conf, render_niri_kdl, render_nvim_palette_lua, render_qt6ct_color_scheme,
    render_qt6ct_conf, render_yazi_theme_toml, resolve_gnome_portal_settings,
    signal_nvim_theme_reload, sync_gnome_desktop_portal_settings, sync_gtk_settings_ini,
    write_cross_app_themes,
};

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::process::Command;
    use std::rc::Rc;
    use std::sync::Mutex;

    use super::*;

    /// GTK4 CSS property tables initialize lazily and are not thread-safe across parallel test threads.
    static GTK_CSS_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn wcag_luminance_and_contrast_reference_identities() {
        assert!((Rgb::BLACK.relative_luminance() - 0.0).abs() < 1e-9);
        assert!((Rgb::WHITE.relative_luminance() - 1.0).abs() < 1e-9);
        assert!((Rgb::WHITE.contrast_ratio(Rgb::BLACK) - 21.0).abs() < 1e-6);
        assert!((Rgb::BLACK.contrast_ratio(Rgb::WHITE) - 21.0).abs() < 1e-6);

        let mid = Rgb::from_hex("#777777").unwrap();
        let fixed_dark = mid.enforce_contrast(Rgb::WHITE, Rgb::hex("#12161c"), WCAG_AAA_NORMAL);
        assert!(fixed_dark.contrast_ratio(Rgb::hex("#12161c")) >= WCAG_AAA_NORMAL);

        let fixed_light = mid.enforce_contrast(Rgb::BLACK, Rgb::hex("#f6f8fa"), WCAG_AAA_NORMAL);
        assert!(fixed_light.contrast_ratio(Rgb::hex("#f6f8fa")) >= WCAG_AAA_NORMAL);
    }

    #[test]
    fn all_18_presets_have_pure_single_language_copy_and_pass_wcag_aaa() {
        let presets = all_presets();
        assert_eq!(presets.len(), 18);

        let expected_ids = [
            "miku_blueprint",
            "miku_cyber",
            "miku_snow",
            "miku_sakura",
            "nyx_architectural",
            "editorial_monograph",
            "glacier_tactile",
            "obsidian_hud",
            "sakura",
            "sora",
            "lavender",
            "mint",
            "nordic_frost",
            "catppuccin_mocha",
            "tokyo_night",
            "gruvbox_paper",
            "emerald_forest",
            "amber_forge",
        ];
        for id in expected_ids {
            assert!(
                find_preset(id).is_some_and(|p| p.id == id),
                "missing required preset id '{id}'"
            );
        }

        // Verify legacy aliases still resolve cleanly.
        assert_eq!(find_preset("obsidian_chamfer").unwrap().id, "obsidian_hud");
        assert_eq!(find_preset("sakura_atelier").unwrap().id, "sakura");
        assert_eq!(find_preset("cyber_neon").unwrap().id, "miku_cyber");

        let mut profiles = BTreeSet::new();
        let mut rail_widths = BTreeSet::new();
        let mut window_radii = BTreeSet::new();
        let mut display_fonts = BTreeSet::new();

        for preset in presets {
            // Validate 100% pure single-language labels and taglines in both ZhCn and EnUs!
            assert_eq!(
                validate_single_language_copy(UiLocale::ZhCn, preset.label(UiLocale::ZhCn)),
                Ok(()),
                "preset={} label_zh failed single-language check",
                preset.id
            );
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, preset.label(UiLocale::EnUs)),
                Ok(()),
                "preset={} label_en failed single-language check",
                preset.id
            );
            assert_eq!(
                validate_single_language_copy(UiLocale::ZhCn, preset.tagline(UiLocale::ZhCn)),
                Ok(()),
                "preset={} tagline_zh failed single-language check",
                preset.id
            );
            assert_eq!(
                validate_single_language_copy(UiLocale::EnUs, preset.tagline(UiLocale::EnUs)),
                Ok(()),
                "preset={} tagline_en failed single-language check",
                preset.id
            );

            profiles.insert(format!("{:?}", preset.corner_profile));
            rail_widths.insert(preset.corner_profile.geometry().rail_width_px);
            window_radii.insert(preset.corner_profile.geometry().window_radius_px);
            display_fonts.insert(preset.typography.display_family);

            for mode in [ColorMode::Dark, ColorMode::Light] {
                for eye_care in EyeCareMode::ALL {
                    let theme = preset.resolve(mode, eye_care, false);
                    assert_eq!(
                        validate_single_language_copy(UiLocale::ZhCn, theme.label(UiLocale::ZhCn)),
                        Ok(()),
                        "resolved theme={} mode={:?} eye={:?} ZhCn label failed",
                        preset.id,
                        mode,
                        eye_care
                    );
                    assert_eq!(
                        validate_single_language_copy(UiLocale::EnUs, theme.label(UiLocale::EnUs)),
                        Ok(()),
                        "resolved theme={} mode={:?} eye={:?} EnUs label failed",
                        preset.id,
                        mode,
                        eye_care
                    );
                    let r = &theme.roles;

                    // Primary ink MUST meet >= 7.0:1 WCAG AAA on every surface elevation.
                    for (name, surf) in [
                        ("sunken", r.surface_sunken),
                        ("background", r.background),
                        ("low", r.surface_low),
                        ("card", r.surface_card),
                        ("high", r.surface_high),
                        ("highest", r.surface_highest),
                    ] {
                        let ratio = r.ink.contrast_ratio(surf);
                        assert!(
                            ratio >= WCAG_AAA_NORMAL,
                            "preset={} mode={:?} eye={:?} ink on {name} contrast {ratio:.2} < 7.0",
                            preset.id,
                            mode,
                            eye_care
                        );
                    }

                    // Muted ink MUST meet >= 4.5:1 across surfaces.
                    assert!(
                        r.ink_muted.contrast_ratio(r.surface_card) >= WCAG_AA_NORMAL,
                        "preset={} muted contrast < 4.5",
                        preset.id
                    );

                    // Accent & container foregrounds MUST be highly legible.
                    assert!(r.on_accent.contrast_ratio(r.accent) >= WCAG_AA_NORMAL);
                    assert!(
                        r.on_accent_container.contrast_ratio(r.accent_container)
                            >= WCAG_AAA_NORMAL
                    );

                    // All 6 chromatic ANSI slots MUST meet >= 7.0:1 WCAG AAA on terminal background.
                    for (slot, color) in [
                        ("red", r.ansi.normal_red),
                        ("green", r.ansi.normal_green),
                        ("yellow", r.ansi.normal_yellow),
                        ("blue", r.ansi.normal_blue),
                        ("magenta", r.ansi.normal_magenta),
                        ("cyan", r.ansi.normal_cyan),
                    ] {
                        let ratio = color.contrast_ratio(r.background);
                        assert!(
                            ratio >= WCAG_AAA_NORMAL,
                            "preset={} mode={:?} ANSI {slot} contrast {ratio:.2} < 7.0",
                            preset.id,
                            mode
                        );
                    }
                }
            }
        }

        // Verify resolve_with_overrides clamps opacity_override (0.65..=1.0) and font_scale (0.85..=1.35).
        let overridden = default_preset().resolve_with_overrides(
            ColorMode::Dark,
            EyeCareMode::Comfort,
            false,
            Some(0.40),
            Some(1.80),
        );
        assert!((overridden.elevation.rail_opacity - 0.65).abs() < 1e-5);
        assert!((overridden.font_scale - 1.35).abs() < 1e-5);
        assert!(overridden.base_size_px > default_preset().typography.base_size_px);

        assert_eq!(profiles.len(), 3);
        assert!(rail_widths.len() >= 3);
        assert!(window_radii.len() >= 3);
        assert!(display_fonts.len() >= 3);
    }

    #[test]
    fn gtk4_24_css_provider_parses_all_18_presets_and_edge_tray_ai_classes_with_zero_errors() {
        for preset in all_presets() {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let theme = preset.resolve(mode, EyeCareMode::Comfort, false);

                for (kind, css) in [
                    ("shell", generate_shell_gtk4_css(&theme)),
                    ("app-gtk4", generate_app_gtk_css(&theme, GtkVersion::Gtk4)),
                ] {
                    assert!(css.contains(":root"));
                    if kind == "shell" {
                        assert!(
                            css.contains("--nyx-on-error:"),
                            "missing '--nyx-on-error:' in shell CSS for {}",
                            preset.id
                        );
                        if preset.corner_profile == CornerProfile::SoftTactile {
                            let active_block = css
                                .split(".nyx-rail-workspace.active")
                                .nth(1)
                                .and_then(|s| s.split('}').next())
                                .expect("missing .nyx-rail-workspace.active block");
                            assert!(
                                !active_block.contains("hairline-strong"),
                                "SoftTactile preset {} must not override active border-left with hairline-strong",
                                preset.id
                            );
                        }
                        for required_selector in [
                            "font-feature-settings: \"tnum\" 1;",
                            ".nyx-rail.edge-left",
                            ".nyx-rail.edge-right",
                            ".nyx-rail.edge-top",
                            ".nyx-rail.edge-bottom",
                            "min-height: 44px;",
                            "min-width: 0px;",
                            "padding: 4px 10px;",
                            ".nyx-tray-pod",
                            ".nyx-tray-btn",
                            ".nyx-app-dock-btn",
                            ".nyx-app-dock-btn.focused",
                            ".nyx-ai-drawer",
                            ".nyx-record-pill",
                            ".nyx-osd-pill.overamp",
                            ".nyx-osd-pill.muted",
                            "button.nyx-power-card.confirming.nyx-action-danger",
                            ".nyx-rail-workspace.disconnected",
                            ".dim",
                            ".nyx-badge-warn",
                        ] {
                            assert!(
                                css.contains(required_selector),
                                "missing '{required_selector}' in shell CSS for {}",
                                preset.id
                            );
                        }
                    }

                    let collected = {
                        let _guard = GTK_CSS_TEST_LOCK.lock().unwrap();
                        let provider = gtk4::glib::Object::new::<gtk4::CssProvider>();
                        let errors: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
                        let errors_clone = Rc::clone(&errors);
                        provider.connect_parsing_error(move |_prov, section, err| {
                            errors_clone.borrow_mut().push(format!(
                                "lines {}..{}: {}",
                                section.start_location().lines() + 1,
                                section.end_location().lines() + 1,
                                err
                            ));
                        });
                        provider.load_from_string(&css);
                        errors.borrow().clone()
                    };
                    assert!(
                        collected.is_empty(),
                        "GTK 4.24 CssProvider reported errors/warnings in preset={} mode={:?} ({kind}): {:?}",
                        preset.id,
                        mode,
                        collected
                    );
                }
            }
        }
    }

    #[test]
    fn all_108_preset_mode_eyecare_combinations_pass_wcag_and_parse_gtk4_css() {
        let mut count = 0usize;
        for preset in all_presets() {
            for mode in ColorMode::ALL {
                for eye_care in EyeCareMode::ALL {
                    count += 1;
                    let theme = preset.resolve(mode, eye_care, false);
                    assert_eq!(
                        validate_single_language_copy(UiLocale::ZhCn, theme.label(UiLocale::ZhCn)),
                        Ok(()),
                        "resolved theme={} mode={:?} eye={:?} ZhCn label failed",
                        preset.id,
                        mode,
                        eye_care
                    );
                    assert_eq!(
                        validate_single_language_copy(UiLocale::EnUs, theme.label(UiLocale::EnUs)),
                        Ok(()),
                        "resolved theme={} mode={:?} eye={:?} EnUs label failed",
                        preset.id,
                        mode,
                        eye_care
                    );
                    let r = &theme.roles;
                    for surf in [r.background, r.surface_card, r.surface_high] {
                        assert!(
                            r.ink.contrast_ratio(surf) >= WCAG_AAA_NORMAL,
                            "ink AAA failed for {} {:?} {:?}",
                            preset.id,
                            mode,
                            eye_care
                        );
                    }
                    assert!(r.ink_muted.contrast_ratio(r.surface_card) >= 4.5);
                    assert!(r.accent.contrast_ratio(r.surface_card) >= 4.5);
                    assert!(r.error.contrast_ratio(r.surface_card) >= 4.5);

                    if !mode.is_dark() {
                        assert!(
                            r.surface_sunken.relative_luminance() < r.background.relative_luminance()
                                && r.background.relative_luminance() < r.surface_low.relative_luminance()
                                && r.surface_low.relative_luminance() < r.surface_card.relative_luminance()
                                && r.surface_card.relative_luminance() < r.surface_high.relative_luminance()
                                && r.surface_high.relative_luminance() < r.surface_highest.relative_luminance(),
                            "Light elevation ladder not strictly ascending for {} {:?}: sunken={:.4} bg={:.4} low={:.4} card={:.4} high={:.4} highest={:.4}",
                            preset.id,
                            eye_care,
                            r.surface_sunken.relative_luminance(),
                            r.background.relative_luminance(),
                            r.surface_low.relative_luminance(),
                            r.surface_card.relative_luminance(),
                            r.surface_high.relative_luminance(),
                            r.surface_highest.relative_luminance()
                        );
                    }

                    let danger_t = if mode.is_dark() { 0.18 } else { 0.10 };
                    let badge_t = if mode.is_dark() { 0.16 } else { 0.10 };
                    let danger_bg = r.surface_high.mix(r.error, danger_t);
                    assert!(
                        r.error.contrast_ratio(danger_bg) >= 4.5,
                        "danger button contrast ({:.2}) < 4.5 for {} {:?} {:?}",
                        r.error.contrast_ratio(danger_bg),
                        preset.id,
                        mode,
                        eye_care
                    );
                    for (slot, col) in [
                        ("ok", r.success),
                        ("warn", r.warning),
                        ("err", r.error),
                    ] {
                        let badge_bg = r.surface_sunken.mix(col, badge_t);
                        assert!(
                            col.contrast_ratio(badge_bg) >= 4.5,
                            "badge-{slot} contrast ({:.2}) < 4.5 for {} {:?} {:?}",
                            col.contrast_ratio(badge_bg),
                            preset.id,
                            mode,
                            eye_care
                        );
                    }

                    let css = generate_shell_gtk4_css(&theme);
                    assert!(css.contains("140ms ease"));
                    let reduced = preset.resolve(mode, eye_care, true);
                    assert!(generate_shell_gtk4_css(&reduced).contains("transition: none;"));

                    let errors = {
                        let _guard = GTK_CSS_TEST_LOCK.lock().unwrap();
                        let provider = gtk4::glib::Object::new::<gtk4::CssProvider>();
                        let errors: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
                        let errors_clone = Rc::clone(&errors);
                        provider.connect_parsing_error(move |_prov, section, err| {
                            errors_clone.borrow_mut().push(format!(
                                "line {}: {}",
                                section.start_location().lines() + 1,
                                err
                            ));
                        });
                        provider.load_from_string(&css);
                        errors.borrow().clone()
                    };
                    assert!(
                        errors.is_empty(),
                        "GTK4 CSS error in {} {:?} {:?}: {:?}",
                        preset.id,
                        mode,
                        eye_care,
                        errors
                    );
                }
            }
        }
        assert_eq!(count, 108);
    }

    #[test]
    fn cross_app_9_ecosystem_writers_atomic_roundtrip_and_non_destructive_preservation() {
        let sandbox = std::env::temp_dir().join(format!(
            "selandia-design-test-{}-{}",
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
        std::fs::write(&targets.btop_conf, "update_ms = 500\ncolor_theme = \"Default\"\n").unwrap();

        let std_cfg = targets.fcitx5_classicui_conf.clone();
        std::fs::create_dir_all(std_cfg.parent().unwrap()).unwrap();
        std::fs::write(&std_cfg, "CustomUserOption=42\nTheme=OldTheme\n").unwrap();

        let theme = find_preset("miku_blueprint")
            .unwrap()
            .resolve(ColorMode::Dark, EyeCareMode::Comfort, false);

        let written = write_cross_app_themes(&theme, &targets, 1.25).expect("atomic write ok");
        assert_eq!(written.len(), 31);
        for path in &written {
            assert!(path.is_file(), "expected written file {}", path.display());
        }

        let gtk3_ini = std::fs::read_to_string(&targets.gtk3_settings_ini).unwrap();
        assert!(!gtk3_ini.contains("gtk-application-prefer-dark-theme"));
        assert!(gtk3_ini.contains("gtk-theme-name=Selandia-Dark"));
        assert!(gtk3_ini.contains("gtk-icon-theme-name=Papirus-Dark"));

        let gtk4_ini = std::fs::read_to_string(&targets.gtk4_settings_ini).unwrap();
        assert!(!gtk4_ini.contains("gtk-application-prefer-dark-theme"));
        assert!(gtk4_ini.contains("gtk-icon-theme-name=Papirus-Dark"));

        let classicui = std::fs::read_to_string(&targets.fcitx5_classicui_conf).unwrap();
        assert!(classicui.contains("CustomUserOption=42"));
        assert!(classicui.contains("Theme=selandia-nyx"));
        assert!(!classicui.contains("Theme=OldTheme"));

        let kdl = std::fs::read_to_string(&targets.niri_theme_kdl).unwrap();
        assert!(kdl.contains("focus-ring {"));
        assert!(kdl.contains("selandia-(deck|omniray|ai|notifications"));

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
        assert!(gtk4_user.contains("@media (prefers-color-scheme: dark)"));
        assert!(gtk4_user.contains("@media (prefers-color-scheme: light)"));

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
        assert_eq!(active_line.split(", ").count(), 22, "Qt6 QPalette expects 22 roles");

        let btop_theme = std::fs::read_to_string(&targets.btop_theme).unwrap();
        assert!(btop_theme.contains("theme[cpu_mid]="));
        let btop_conf = std::fs::read_to_string(&targets.btop_conf).unwrap();
        assert!(btop_conf.contains("update_ms = 500"));
        assert!(btop_conf.contains("color_theme = \"selandia-nyx\""));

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
}
