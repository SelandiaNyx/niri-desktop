//! Preset single-language copy, WCAG AAA contrast, and GTK4 CSS validation tests (part 1).

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use crate::*;

use super::GTK_CSS_TEST_LOCK;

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

