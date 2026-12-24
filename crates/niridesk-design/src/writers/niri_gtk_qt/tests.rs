//! Unit tests for Niri `theme.kdl` validation, KDE/Qt/GTK INI merging, and GNOME portal sync.

use std::fs;
use std::path::Path;
use std::process::Command;

use super::*;
use crate::contrast::Rgb;
use crate::gtk_css::GtkVersion;
use crate::presets::all_presets;
use crate::tokens::{ColorMode, EyeCareMode};

    #[test]
    fn render_niri_kdl_includes_ai_and_toast_rules_and_validates_with_niri() {
        let sandbox = std::env::temp_dir().join(format!(
            "niridesk-kdl-validate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&sandbox).unwrap();

        let has_niri = Command::new("niri")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());

        for preset in all_presets() {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
                let kdl = render_niri_kdl(&theme);

                assert!(
                    kdl.contains(&format!(
                        "tab-indicator {{\n        corner-radius {}",
                        theme.geometry.badge_radius_px
                    )),
                    "missing corner-radius in tab-indicator:\n{kdl}"
                );
                assert!(
                    kdl.contains(&format!(
                        "window-rule {{\n    geometry-corner-radius {}\n}}",
                        theme.geometry.window_radius_px
                    )),
                    "missing global window-rule geometry-corner-radius:\n{kdl}"
                );
                assert!(
                    kdl.contains(
                        r##"match app-id=r#"^(org\.niridesk\.Studio|niridesk-studio)$"#"##
                    ),
                    "missing Studio app-id window-rule:\n{kdl}"
                );
                assert!(
                    kdl.contains(r#"match namespace="^niridesk-(deck|omniray|ai|notifications|island|tray-menu)$""#),
                    "missing Tier 1 floating drawer layer-rule:\n{kdl}"
                );
                assert!(
                    kdl.contains(r#"match namespace="^niridesk-osd$""#),
                    "missing Tier 2 OSD layer-rule:\n{kdl}"
                );
                assert!(
                    kdl.contains(r#"match namespace="^niridesk-(power|polkit|passkey)$""#),
                    "missing Tier 3 fullscreen scrim layer-rule:\n{kdl}"
                );
                assert!(
                    kdl.contains(r#"match namespace="^niridesk-toast$""#),
                    "missing Tier 4 toast layer-rule:\n{kdl}"
                );
                assert!(
                    !kdl.contains("block-out-from"),
                    "theme.kdl must not duplicate block-out-from (owned by conf/layer-rules.kdl)"
                );

                if has_niri {
                    let kdl_path = sandbox.join(format!("{}-{}.kdl", preset.id, mode.as_str()));
                    fs::write(&kdl_path, &kdl).unwrap();
                    let out = Command::new("niri")
                        .args(["validate", "-c"])
                        .arg(&kdl_path)
                        .output()
                        .expect("failed to execute niri validate");
                    assert!(
                        out.status.success(),
                        "niri validate failed for {} ({:?}): stdout={} stderr={}",
                        preset.id,
                        mode,
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr),
                    );
                }
            }
        }

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn dark_and_light_niri_kdl_calibrate_window_shadow_alpha() {
        for preset in all_presets() {
            let dark_kdl =
                render_niri_kdl(&preset.resolve(ColorMode::Dark, EyeCareMode::Comfort, false));
            let light_kdl =
                render_niri_kdl(&preset.resolve(ColorMode::Light, EyeCareMode::Comfort, false));

            assert!(
                dark_kdl.contains("layout {\n    background-color \"transparent\"\n    shadow {"),
                "missing calibrated global shadow block in Dark layout"
            );
            assert!(
                light_kdl.contains("layout {\n    background-color \"transparent\"\n    shadow {"),
                "missing calibrated global shadow block in Light layout"
            );
            assert!(
                !light_kdl.contains("#00000072"),
                "Light mode theme.kdl must not emit harsh dark shadow #00000072 for {}",
                preset.id
            );

            let extract_shadow_alpha = |kdl: &str| -> u8 {
                let needle = "shadow { on; softness ";
                let line = kdl
                    .lines()
                    .find(|l| l.contains(needle))
                    .expect("shadow line");
                let color_pos = line.find("color \"#000000").expect("shadow color hex");
                let hex = &line[color_pos + 14..color_pos + 16];
                u8::from_str_radix(hex, 16).expect("valid alpha hex")
            };
            let dark_a = extract_shadow_alpha(&dark_kdl);
            let light_a = extract_shadow_alpha(&light_kdl);
            assert!(
                light_a < dark_a && light_a <= 0x3e,
                "expected lighter calibrated shadow in Light mode ({light_a:#x}) vs Dark ({dark_a:#x}) for {}",
                preset.id
            );
        }
    }

    #[test]
    fn qt6ct_and_kdeglobals_use_fusion_and_papirus_across_all_18_presets() {
        for preset in all_presets() {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
                let expected_icon = if mode.is_dark() {
                    "Papirus-Dark"
                } else {
                    "Papirus-Light"
                };

                let kde = render_kdeglobals(&theme);
                assert!(
                    kde.contains("widgetStyle=Fusion\n"),
                    "kdeglobals missing widgetStyle=Fusion for {} {:?}",
                    preset.id,
                    mode
                );
                assert!(
                    kde.contains(&format!("Theme={expected_icon}\n")),
                    "kdeglobals missing Theme={expected_icon} for {} {:?}",
                    preset.id,
                    mode
                );
                assert!(
                    !kde.contains("widgetStyle=Breeze") && !kde.contains("Theme=breeze"),
                    "kdeglobals must not reference uninstalled Breeze for {} {:?}",
                    preset.id,
                    mode
                );

                let qt6ct = render_qt6ct_conf(&theme, Path::new("/tmp/niridesk.conf"));
                assert!(
                    qt6ct.contains("style=Fusion\n"),
                    "qt6ct.conf missing style=Fusion for {} {:?}",
                    preset.id,
                    mode
                );
                assert!(
                    qt6ct.contains(&format!("icon_theme={expected_icon}\n")),
                    "qt6ct.conf missing icon_theme={expected_icon} for {} {:?}",
                    preset.id,
                    mode
                );
                assert!(
                    !qt6ct.contains("style=Breeze") && !qt6ct.contains("icon_theme=breeze"),
                    "qt6ct.conf must not reference uninstalled Breeze for {} {:?}",
                    preset.id,
                    mode
                );
            }
        }
    }

    #[test]
    fn gtk_settings_ini_sync_updates_polarity_preserves_user_keys_and_cleans_breeze() {
        let seed = "[Settings]\ngtk-application-prefer-dark-theme=true\ngtk-cursor-theme-name=Bibata-Modern-Classic\ngtk-cursor-theme-size=24\ngtk-font-name=Adwaita Sans 10\ngtk-icon-theme-name=breeze-dark\ngtk-theme-name=Breeze-Dark\n";
        let light = crate::presets::default_preset().resolve(
            ColorMode::Light,
            EyeCareMode::Standard,
            false,
        );
        let dark =
            crate::presets::default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);

        let gtk3_light = sync_gtk_settings_ini(Some(seed), &light, GtkVersion::Gtk3);
        assert!(!gtk3_light.contains("gtk-application-prefer-dark-theme"));
        assert!(gtk3_light.contains("gtk-icon-theme-name=Papirus-Light\n"));
        assert!(gtk3_light.contains("gtk-theme-name=NiriDesk-Light\n"));
        assert!(gtk3_light.contains("gtk-cursor-theme-name=Bibata-Modern-Classic\n"));
        assert!(!gtk3_light.contains("Breeze"));

        let gtk3_dark = sync_gtk_settings_ini(Some(&gtk3_light), &dark, GtkVersion::Gtk3);
        assert!(!gtk3_dark.contains("gtk-application-prefer-dark-theme"));
        assert!(gtk3_dark.contains("gtk-icon-theme-name=Papirus-Dark\n"));
        assert!(gtk3_dark.contains("gtk-theme-name=NiriDesk-Dark\n"));
        assert!(gtk3_dark.contains("gtk-font-name=Adwaita Sans 10\n"));

        let gtk4_light = sync_gtk_settings_ini(Some(seed), &light, GtkVersion::Gtk4);
        assert!(!gtk4_light.contains("gtk-application-prefer-dark-theme"));
        assert!(gtk4_light.contains("gtk-icon-theme-name=Papirus-Light\n"));
        assert!(!gtk4_light.contains("Breeze-Dark"));
        assert!(gtk4_light.contains("gtk-cursor-theme-size=24\n"));
    }

    #[test]
    fn gnome_portal_settings_maps_dark_light_and_all_18_presets_to_valid_enums() {
        let valid_accents = [
            "blue", "teal", "green", "yellow", "orange", "red", "pink", "purple", "slate",
        ];
        for preset in all_presets() {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let theme = preset.resolve(mode, EyeCareMode::Standard, false);
                let s = resolve_gnome_portal_settings(&theme);
                assert_eq!(
                    s.color_scheme,
                    if mode.is_dark() {
                        "prefer-dark"
                    } else {
                        "prefer-light"
                    }
                );
                assert_eq!(
                    s.gtk_theme,
                    if mode.is_dark() {
                        "NiriDesk-Dark"
                    } else {
                        "NiriDesk-Light"
                    }
                );
                assert_eq!(
                    s.icon_theme,
                    if mode.is_dark() {
                        "Papirus-Dark"
                    } else {
                        "Papirus-Light"
                    }
                );
                assert!(
                    valid_accents.contains(&s.accent_color),
                    "invalid portal accent {} for {}",
                    s.accent_color,
                    preset.id
                );
                assert!(s.enable_animations);
            }
        }
        assert_eq!(
            map_accent_to_gnome_portal_name(Rgb::new(128, 128, 130)),
            "slate"
        );
    }
