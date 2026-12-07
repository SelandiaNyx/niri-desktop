//! Shared architectural design system, WCAG AAA contrast verification math, GTK 4.24 CSS generator,
//! and atomic cross-application theme writers (`theme.kdl`, `alacritty.toml`, `gtk-3.0/4.0`, `fcitx5`).

pub mod contrast;
pub mod gtk_css;
pub mod presets;
pub mod tokens;
pub mod writers;

pub use contrast::{
    AnsiPalette, ColorParseError, Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL, WCAG_UI_COMPONENT,
};
pub use gtk_css::{GtkVersion, generate_app_gtk_css, generate_shell_gtk4_css};
pub use presets::{PRESETS, all_presets, default_preset, find_preset};
pub use tokens::{
    ColorMode, CornerGeometry, CornerProfile, DesignPreset, ElevationTokens, EyeCareMode,
    RawPalette, ResolvedTheme, SemanticRoles, TypographyPairing,
};
pub use writers::{
    DesignWriteError, Fcitx5ThemeBundle, ThemeTargetPaths, render_alacritty_toml,
    render_fcitx5_theme, render_niri_kdl, write_cross_app_themes,
};

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::rc::Rc;

    use super::*;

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
    fn presets_provide_distinct_structural_profiles_and_pass_wcag_aaa() {
        let mut profiles = BTreeSet::new();
        let mut rail_widths = BTreeSet::new();
        let mut window_radii = BTreeSet::new();
        let mut display_fonts = BTreeSet::new();

        for preset in all_presets() {
            profiles.insert(format!("{:?}", preset.corner_profile));
            rail_widths.insert(preset.corner_profile.geometry().rail_width_px);
            window_radii.insert(preset.corner_profile.geometry().window_radius_px);
            display_fonts.insert(preset.typography.display_family);

            for mode in [ColorMode::Dark, ColorMode::Light] {
                for eye_care in EyeCareMode::ALL {
                    let theme = preset.resolve(mode, eye_care, false);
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

        // Verify all 3 architectural corner profiles & distinct geometry/typography are represented.
        assert_eq!(profiles.len(), 3);
        assert!(rail_widths.len() >= 3);
        assert!(window_radii.len() >= 3);
        assert!(display_fonts.len() >= 3);
    }

    #[test]
    fn gtk4_24_css_provider_parses_all_generated_stylesheets_with_zero_errors() {
        for preset in all_presets() {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let theme = preset.resolve(mode, EyeCareMode::Comfort, false);

                for (kind, css) in [
                    ("shell", generate_shell_gtk4_css(&theme)),
                    ("app-gtk4", generate_app_gtk_css(&theme, GtkVersion::Gtk4)),
                ] {
                    assert!(css.contains(":root"));
                    if kind == "shell" {
                        assert!(css.contains("font-feature-settings: \"tnum\" 1;"));
                        assert!(css.contains(".nyx-rail"));
                        assert!(css.contains(".nyx-quick-deck"));
                        assert!(css.contains(".nyx-omniray"));
                    }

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

                    let collected = errors.borrow();
                    assert!(
                        collected.is_empty(),
                        "GTK 4.24 CssProvider reported errors in preset={} mode={:?} ({kind}): {:?}",
                        preset.id,
                        mode,
                        *collected
                    );
                }
            }
        }
    }

    #[test]
    fn cross_app_writers_atomic_roundtrip_and_format_integrity() {
        let sandbox = std::env::temp_dir().join(format!(
            "selandia-design-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let targets = ThemeTargetPaths::under_roots(sandbox.join("config"), sandbox.join("data"));
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);

        let written = write_cross_app_themes(&theme, &targets, 1.25).expect("atomic write ok");
        assert_eq!(written.len(), 13);
        for path in &written {
            assert!(path.is_file(), "expected written file {}", path.display());
        }

        let kdl = std::fs::read_to_string(&targets.niri_theme_kdl).unwrap();
        assert!(kdl.contains("focus-ring {"));
        assert!(kdl.contains("match namespace=\"^selandia-rail$\""));

        let alacritty = std::fs::read_to_string(&targets.alacritty_toml).unwrap();
        assert!(alacritty.contains("[colors.normal]"));
        assert!(alacritty.contains("[colors.bright]"));

        let gtk3 = std::fs::read_to_string(&targets.gtk3_css).unwrap();
        assert!(gtk3.contains("@define-color theme_bg_color"));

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
