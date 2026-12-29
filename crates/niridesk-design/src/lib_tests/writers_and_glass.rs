//! Cross-application theme writer round-trip and worst-case glass contrast tests (part 2).

use std::cell::RefCell;
use std::rc::Rc;

use crate::*;

use super::GTK_CSS_TEST_LOCK;

#[test]
fn cross_app_publications_target_only_the_selected_resource() {
    use crate::writers::publication::Publication;
    let preset = find_preset("miku_blueprint").unwrap();
    let p = Publication {
        dark: preset.resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
        light: preset.resolve(ColorMode::Light, EyeCareMode::Comfort, false),
        flush_rail: false,
        is_dark: true,
        font_points: 14.0,
    };
    let cfg = std::path::Path::new("/example/niri-config");
    let render = |name| p.render(name, cfg, 1.25).unwrap();
    for path in [
        "fcitx5/conf/classicui.conf",
        "niridesk/shell.css",
        "../gtk-3.0/settings.ini",
    ] {
        assert!(p.render(path, cfg, 1.25).is_none());
    }
    for name in ["gtk-3.0/settings.ini", "gtk-4.0/settings.ini"] {
        let ini = render(name);
        assert!(!ini.contains("gtk-application-prefer-dark-theme"));
        assert!(!ini.contains("gtk-theme-name="));
        assert!(ini.contains("gtk-icon-theme-name=Papirus-Dark"));
    }
    let kdl = render("niri/theme/theme.kdl");
    assert!(kdl.contains("focus-ring {"));
    assert!(kdl.contains("niridesk-(deck|omniray|ai|notifications"));

    let alacritty = render("niri/theme/alacritty.toml");
    assert!(alacritty.contains("[colors.normal]"));
    assert!(alacritty.contains("[colors.bright]"));

    let gtk3_dark = render("themes/NiriDesk-Dark/gtk-3.0/gtk.css");
    assert!(gtk3_dark.contains("@define-color theme_bg_color"));
    assert!(gtk3_dark.contains("gtk-contained-dark.css"));
    let gtk3_light = render("themes/NiriDesk-Light/gtk-3.0/gtk.css");
    assert!(gtk3_light.contains("@define-color theme_bg_color"));
    assert!(gtk3_light.contains("gtk-contained.css"));
    let gtk3_user = render("gtk-3.0/gtk.css");
    // A user style is now an explicit, individually reviewed override.
    // Old empty markers still need to be recognized with byte precision.
    assert_eq!(gtk3_user, generate_app_gtk_css(&p.dark, GtkVersion::Gtk3));
    let prior = generate_clean_gtk3_user_css(&p.dark);
    assert!(!prior.contains("@define-color theme_bg_color"));
    assert!(Publication::known_generated(
        "gtk-3.0/gtk.css",
        cfg,
        1.25,
        &prior
    ));
    assert!(!Publication::known_generated(
        "gtk-3.0/gtk.css",
        cfg,
        1.25,
        &(prior + "\n")
    ));
    let gtk4_user = render("gtk-4.0/gtk.css");
    assert!(gtk4_user.contains("@define-color accent_bg_color"));
    assert!(gtk4_user.contains("@define-color window_bg_color"));
    assert!(find_gtk416_css_tokens(&gtk4_user).is_empty());

    let kde = render("kdeglobals");
    assert!(kde.contains("[Colors:Selection]"));
    assert!(kde.contains("AccentColor="));
    assert!(kde.contains("widgetStyle=Fusion"));
    assert!(kde.contains("Theme=Papirus-Dark"));

    let qt_conf = render("qt6ct/qt6ct.conf");
    assert!(qt_conf.contains("style=Fusion"));
    assert!(qt_conf.contains("icon_theme=Papirus-Dark"));

    let nvim_lua = render("nvim/lua/niridesk_palette.lua");
    assert!(nvim_lua.contains("return {"));
    assert!(nvim_lua.contains("preset_id = \"miku_blueprint\""));
    assert!(nvim_lua.contains("transparent = true"));

    let yazi_toml = render("yazi/theme.toml");
    assert!(yazi_toml.contains("[flavor]"));
    assert!(yazi_toml.contains("[indicator]"));
    assert!(yazi_toml.contains("[filetype]"));
    assert!(!yazi_toml.contains("[icon]"));

    let qt_scheme = render("qt6ct/colors/niridesk.conf");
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

    let btop_theme = render("btop/themes/niridesk.theme");
    assert!(btop_theme.contains("theme[cpu_mid]="));
    let btop_conf = render("btop/btop.conf");
    assert!(btop_conf.contains("color_theme = \"niridesk\""));

    let cava = render("cava/themes/niridesk");
    assert!(cava.contains("gradient_color_4 ="));

    let mpv = render("mpv/mpv.conf");
    assert!(mpv.contains("osd-selected-color="));
    let fish = render("fish/conf.d/niridesk_theme.fish");
    assert!(fish.contains("set --global fish_color_command"));
}

#[test]
fn all_presets_worst_case_glass_contrast_and_elevation_hierarchy() {
    for preset in all_presets() {
        for mode in ColorMode::ALL {
            let worst_wallpaper = if mode.is_dark() {
                Rgb::WHITE
            } else {
                Rgb::BLACK
            };

            // 1. Default calibrated glass: ink >= 7.0 AAA and muted >= 4.5 AA over worst wallpaper!
            let default_t = preset.resolve(mode, EyeCareMode::Standard, false);
            let comp_def = default_t
                .roles
                .surface_card
                .composite_over_srgb(f64::from(default_t.elevation.rail_opacity), worst_wallpaper);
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
fn all_preset_mode_archetype_css_zero_warnings_and_polarity_tokens() {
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
                    let pos = block
                        .find(needle)
                        .unwrap_or_else(|| panic!("missing background-color hex in {selector}"));
                    Rgb::from_hex(&block[pos + needle.len() - 1..pos + needle.len() + 6]).unwrap()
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
                        !css.contains(&format!("border-bottom: 2px solid {};", theme.roles.accent)),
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

    let existing_qt = "[Troubleshooting]\nforce_raster_widgets=0\n[Appearance]\nstyle=Windows\n";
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
        flush_kdl
            .contains("match namespace=\"^niridesk-rail-[a-z]+$\"\n    geometry-corner-radius 12")
    );
    assert!(flush_kdl.contains("architectural_crisp"));
}
