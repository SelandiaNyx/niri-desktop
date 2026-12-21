//! Shared architectural design system, strict single-language i18n copy validator,
//! 19 WCAG AAA (`>= 7.0:1`) contrast-verified presets, GTK 4.12 static flattened CSS generator,
//! and atomic 11-application cross-ecosystem theme writers (`theme.kdl`, `alacritty.toml`,
//! `gtk-3.0/4.0`, `fcitx5`, `kdeglobals`/`qt6ct`, `btop`, `cava`, `mpv`, `fish`,
//! `nvim/lua/niridesk_palette.lua`, `yazi/theme.toml`).

pub mod apca;
pub mod color_field;
pub mod contrast;
pub mod css_flatten;
pub mod day_night_schedule;
pub mod gtk_css;
pub mod i18n;
pub mod presets;
pub mod stage_uniforms;
pub mod telemetry_policy;
pub mod theme_pack;
pub mod tokens;
pub mod writers;

pub use apca::{APCA_BODY_MIN_LC, APCA_STRONG_BODY_LC, APCA_SUBTLE_MIN_LC, apca_abs_lc, apca_lc};
pub use color_field::{
    COLOR_CACHE_SCHEMA_VERSION, ColorFieldDamper, ColorFieldDampingConfig, ColorFieldFrame,
    ContrastShieldReport, ContrastTierMetric, DampedColorOutput, DynamicThemeRequest,
    DynamicVariant, MAX_CANDIDATE_SEEDS, MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE,
    MIN_HUE_NUDGE_DEG, MIN_SEED_HUE_SEPARATION_DEG, SAMPLE_HEIGHT, SAMPLE_WIDTH,
    bhattacharyya_distance, compute_contrast_shield, default_color_cache_dir,
    extract_color_field_from_rgba, extract_or_load_cached_color_field, format_dynamic_preset_id,
    hue_distance_deg, lerp_hue_shortest_deg, nudge_and_scale_seed, parse_dynamic_preset_id,
    resolve_dynamic_theme, resolve_dynamic_theme_pair, sha256_bytes, sha256_file,
    solve_dynamic_theme_tuned,
};
pub use day_night_schedule::{
    DayNightSchedule, DayNightScheduleError, PolarState, ScheduleEvaluation, SolarWindow,
    compute_solar_window, current_local_minute_and_doy, default_schedule_path, evaluate_schedule,
    format_hhmm, load_day_night_schedule, save_day_night_schedule, utc_minute_and_doy_from_unix,
    validate_schedule,
};
pub use theme_pack::{
    MAX_THEME_PACK_BYTES, THEME_PACK_SCHEMA_VERSION, ThemePack, ThemePackError,
    decode_theme_pack_json, default_theme_packs_dir, encode_theme_pack_json, export_theme_pack,
    import_theme_pack, resolve_theme_pack, snapshot_before_apply, theme_pack_slug,
    validate_theme_pack,
};

pub use contrast::{
    AnsiPalette, ColorParseError, Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL, WCAG_UI_COMPONENT,
};
pub use css_flatten::{
    CssFlattenError, FORBIDDEN_GTK416_CSS_TOKENS, find_gtk416_css_tokens, flatten_gtk4_css,
    flatten_niridesk_css, format_css_color, mix_oklab_premul, parse_css_color,
};
pub use gtk_css::{
    GtkVersion, generate_adaptive_gtk4_user_css, generate_app_gtk_css,
    generate_clean_gtk3_user_css, generate_named_gtk3_theme_css, generate_named_gtk4_theme_css,
    generate_shell_gtk4_css, niridesk_css_tokens,
};
pub use i18n::{
    CopyViolation, IntoUiLocale, UiLocale, contains_cjk, is_cjk_char, tr, tr_const, tr_str,
    validate_single_language_copy,
};
pub use presets::{PRESETS, all_presets, default_preset, find_preset};
pub use stage_uniforms::{StageUiResidencePolicy, ThemeUniformBlock, UiGtkRendererPreference};
pub use tokens::{
    ColorMode, CornerGeometry, CornerProfile, DesignPreset, ElevationTokens, EyeCareMode,
    MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE, MIN_OPACITY_OVERRIDE, RawPalette,
    ResolvedTheme, SemanticRoles, TypographyPairing, resolve_opacity_override, spacing,
};
pub use writers::{
    DesignWriteError, Fcitx5ThemeBundle, GnomePortalSettings, ThemeTargetPaths,
    map_accent_to_gnome_portal_name, render_alacritty_toml, render_btop_theme, render_cava_theme,
    render_fcitx5_theme, render_fish_theme, render_kdeglobals, render_mpv_conf,
    render_mpv_osc_conf, render_niri_kdl, render_niri_kdl_with_rail_style, render_nvim_palette_lua,
    render_qt6ct_color_scheme, render_qt6ct_conf, render_yazi_theme_toml,
    resolve_gnome_portal_settings, signal_nvim_theme_reload, sync_gnome_desktop_portal_settings,
    sync_gtk_settings_ini, sync_kdeglobals, sync_qt6ct_conf, write_cross_app_themes,
    write_cross_app_themes_pair,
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
    fn all_19_presets_have_pure_single_language_copy_and_pass_wcag_aaa() {
        let presets = all_presets();
        assert_eq!(presets.len(), 19);

        let expected_ids = [
            "miku_blueprint",
            "miku_cyber",
            "miku_snow",
            "miku_sakura",
            "niridesk_architectural",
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
            "dusk_material",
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
                        r.on_accent_container.contrast_ratio(r.accent_container) >= WCAG_AAA_NORMAL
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
                    assert!(
                        find_gtk416_css_tokens(&css).is_empty(),
                        "{kind} CSS for {} ({:?}) leaked GTK 4.16+ tokens: {:?}",
                        preset.id,
                        mode,
                        find_gtk416_css_tokens(&css)
                    );
                    if kind == "app-gtk4" {
                        assert!(
                            css.contains("@define-color accent_bg_color"),
                            "missing GTK 4.12 @define-color rules in app-gtk4 CSS for {}",
                            preset.id
                        );
                    }
                    if kind == "shell" {
                        assert!(
                            css.contains(&format!("color: {};", theme.roles.on_error)),
                            "missing concrete on_error color in shell CSS for {}",
                            preset.id
                        );
                        if preset.corner_profile == CornerProfile::SoftTactile {
                            let active_block = css
                                .split(".nd-rail-workspace.active")
                                .nth(1)
                                .and_then(|s| s.split('}').next())
                                .expect("missing .nd-rail-workspace.active block");
                            assert!(
                                !active_block.contains("hairline-strong"),
                                "SoftTactile preset {} must not override active border-left with hairline-strong",
                                preset.id
                            );
                        }
                        for required_selector in [
                            "font-feature-settings: \"tnum\" 1;",
                            ".nd-rail.edge-left",
                            ".nd-rail.edge-right",
                            ".nd-rail.edge-top",
                            ".nd-rail.edge-bottom",
                            "min-height: 44px;",
                            "min-width: 0px;",
                            "padding: 4px 10px;",
                            ".nd-tray-pod",
                            ".nd-tray-btn",
                            ".nd-app-dock-btn",
                            ".nd-app-dock-btn.focused",
                            ".nd-ai-drawer",
                            ".nd-record-pill",
                            ".nd-osd-pill.overamp",
                            ".nd-osd-pill.muted",
                            "button.nd-power-card.confirming.nd-action-danger",
                            ".nd-rail-workspace.disconnected",
                            ".dim",
                            ".nd-badge-warn",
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
                            r.surface_sunken.relative_luminance()
                                < r.background.relative_luminance()
                                && r.background.relative_luminance()
                                    < r.surface_low.relative_luminance()
                                && r.surface_low.relative_luminance()
                                    < r.surface_card.relative_luminance()
                                && r.surface_card.relative_luminance()
                                    < r.surface_high.relative_luminance()
                                && r.surface_high.relative_luminance()
                                    < r.surface_highest.relative_luminance(),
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
                    for (slot, col) in [("ok", r.success), ("warn", r.warning), ("err", r.error)] {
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
        assert_eq!(count, 114);
    }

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
}
