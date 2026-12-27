//! Unit tests for Niri `theme.kdl` validation, KDE/Qt/GTK INI merging, and GNOME portal sync.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::contrast::Rgb;
use crate::gtk_css::GtkVersion;
use crate::presets::all_presets;
use crate::tokens::{ColorMode, EyeCareMode};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped by PID and monotonic `AtomicU64` sequence number.
struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("niridesk-niri-gtk-qt-{label}-{}-{seq}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp test dir");
        Self(path)
    }
    fn path(&self) -> &Path { &self.0 }
}
impl Drop for TempDir {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

/// 17 Bidi / zero-width format characters (ALM, LRM, RLM, LRE..RLO, LRI..PDI, ZW*, WJ, BOM).
const BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}',
    '\u{FEFF}',
];
/// 18 non-ASCII non-control Unicode `White_Space` code points (excluding C1 NEL `\u{0085}`).
const UNICODE_WS_CHARS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];
fn all_control_chars() -> Vec<char> {
    (0x00_u32..=0x1F).chain([0x7F]).chain(0x80..=0x9F).filter_map(char::from_u32).collect()
}
fn has_niri_cli() -> bool {
    Command::new("niri").arg("--version").output().is_ok_and(|o| o.status.success())
}

    #[test]
    fn render_niri_kdl_includes_ai_and_toast_rules_and_validates_with_niri() {
        let sandbox = TempDir::new("kdl-validate");
        let has_niri = has_niri_cli();

        for preset in all_presets() {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
                let kdl = render_niri_kdl(&theme);

                assert!(kdl.contains(&format!("tab-indicator {{\n        corner-radius {}", theme.geometry.badge_radius_px)), "missing corner-radius in tab-indicator:\n{kdl}");
                assert!(kdl.contains(&format!("window-rule {{\n    geometry-corner-radius {}\n}}", theme.geometry.window_radius_px)), "missing global window-rule geometry-corner-radius:\n{kdl}");
                assert!(kdl.contains(r##"match app-id=r#"^(org\.niridesk\.Studio|niridesk-studio)$"#"##), "missing Studio app-id window-rule:\n{kdl}");
                assert!(kdl.contains(r#"match namespace="^niridesk-(deck|omniray|ai|notifications|island|tray-menu)$""#), "missing Tier 1 floating drawer layer-rule:\n{kdl}");
                assert!(kdl.contains(r#"match namespace="^niridesk-osd$""#), "missing Tier 2 OSD layer-rule:\n{kdl}");
                assert!(kdl.contains(r#"match namespace="^niridesk-(power|polkit|passkey)$""#), "missing Tier 3 fullscreen scrim layer-rule:\n{kdl}");
                assert!(kdl.contains(r#"match namespace="^niridesk-toast$""#), "missing Tier 4 toast layer-rule:\n{kdl}");
                assert!(!kdl.contains("block-out-from"), "theme.kdl must not duplicate block-out-from (owned by conf/layer-rules.kdl)");

                if has_niri {
                    let kdl_path = sandbox.path().join(format!("{}-{}.kdl", preset.id, mode.as_str()));
                    fs::write(&kdl_path, &kdl).unwrap();
                    let out = Command::new("niri").args(["validate", "-c"]).arg(&kdl_path).output().expect("failed to execute niri validate");
                    assert!(out.status.success(), "niri validate failed for {} ({:?}): stdout={} stderr={}", preset.id, mode, String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
                }
            }
        }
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
                let expected_icon = if mode.is_dark() { "Papirus-Dark" } else { "Papirus-Light" };
                let kde = render_kdeglobals(&theme);
                assert!(kde.contains("widgetStyle=Fusion\n"), "kdeglobals missing widgetStyle=Fusion for {} {:?}", preset.id, mode);
                assert!(kde.contains(&format!("Theme={expected_icon}\n")), "kdeglobals missing Theme={expected_icon} for {} {:?}", preset.id, mode);
                assert!(!kde.contains("widgetStyle=Breeze") && !kde.contains("Theme=breeze"), "kdeglobals must not reference uninstalled Breeze for {} {:?}", preset.id, mode);
                let qt6ct = render_qt6ct_conf(&theme, Path::new("/nonexistent/niridesk.conf"));
                assert!(qt6ct.contains("style=Fusion\n"), "qt6ct.conf missing style=Fusion for {} {:?}", preset.id, mode);
                assert!(qt6ct.contains(&format!("icon_theme={expected_icon}\n")), "qt6ct.conf missing icon_theme={expected_icon} for {} {:?}", preset.id, mode);
                assert!(!qt6ct.contains("style=Breeze") && !qt6ct.contains("icon_theme=breeze"), "qt6ct.conf must not reference uninstalled Breeze for {} {:?}", preset.id, mode);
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
                assert_eq!(s.color_scheme, if mode.is_dark() { "prefer-dark" } else { "prefer-light" });
                assert_eq!(s.gtk_theme, if mode.is_dark() { "NiriDesk-Dark" } else { "NiriDesk-Light" });
                assert_eq!(s.icon_theme, if mode.is_dark() { "Papirus-Dark" } else { "Papirus-Light" });
                assert!(valid_accents.contains(&s.accent_color), "invalid portal accent {} for {}", s.accent_color, preset.id);
                assert!(s.enable_animations);
            }
        }
        assert_eq!(
            map_accent_to_gnome_portal_name(Rgb::new(128, 128, 130)),
            "slate"
        );
    }

#[test]
fn gtk_portal_gsettings_backend_allowlist_accepts_only_known_backends() {
    for ok in ["memory", "keyfile", "dconf"] {
        assert!(
            gtk_portal::is_safe_gsettings_backend(OsStr::new(ok)),
            "expected allowlisted backend to pass: {ok:?}"
        );
    }

    for bad in [
        "",
        "../../evil",
        "memory\0",
        "\0memory",
        "dconf ",
        " memory",
        "keyfile\n",
        "dconf\t",
        "memory\r",
        "memory\x1b",
        "memory\x7f",
        "memory\u{202e}",
        "\u{2066}dconf",
        "MEMORY",
        "Dconf",
        "custom-plugin",
        "null",
        "/usr/lib/evil.so",
    ] {
        assert!(
            !gtk_portal::is_safe_gsettings_backend(OsStr::new(bad)),
            "expected unsafe backend to be rejected: {bad:?}"
        );
    }

    assert!(!gtk_portal::is_safe_gsettings_backend(OsStr::from_bytes(
        b"\xff\xfe"
    )));
}

#[test]
fn gtk_portal_apply_gsettings_env_filters_backend_and_clears_untrusted_vars() {
    let collect_env = |cmd: &Command| -> BTreeMap<OsString, Option<OsString>> {
        cmd.get_envs()
            .map(|(k, v)| (k.to_os_string(), v.map(OsStr::to_os_string)))
            .collect()
    };

    for ok in ["memory", "keyfile", "dconf"] {
        let mut cmd = Command::new("gsettings");
        cmd.env("UNTRUSTED_VAR", "evil").env("LD_PRELOAD", "/bad.so");
        gtk_portal::apply_gsettings_env_with(
            &mut cmd,
            Some(OsStr::new("/home/tester")),
            Some(OsStr::new("/run/user/1000")),
            Some(OsStr::new("unix:path=/run/user/1000/bus")),
            Some(OsStr::new(ok)),
        );
        let envs = collect_env(&cmd);
        assert_eq!(envs.get(OsStr::new("GSETTINGS_BACKEND")), Some(&Some(OsString::from(ok))));
        assert_eq!(envs.get(OsStr::new("PATH")), Some(&Some(OsString::from("/usr/local/sbin:/usr/local/bin:/usr/bin:/usr/sbin:/bin"))));
        assert_eq!(envs.get(OsStr::new("LC_ALL")), Some(&Some(OsString::from("C"))));
        assert_eq!(envs.get(OsStr::new("NO_COLOR")), Some(&Some(OsString::from("1"))));
        assert_eq!(envs.get(OsStr::new("HOME")), Some(&Some(OsString::from("/home/tester"))));
        assert_eq!(envs.get(OsStr::new("XDG_RUNTIME_DIR")), Some(&Some(OsString::from("/run/user/1000"))));
        assert_eq!(envs.get(OsStr::new("DBUS_SESSION_BUS_ADDRESS")), Some(&Some(OsString::from("unix:path=/run/user/1000/bus"))));
        assert!(!envs.contains_key(OsStr::new("UNTRUSTED_VAR")));
        assert!(!envs.contains_key(OsStr::new("LD_PRELOAD")));
    }

    for bad in [
        None,
        Some(""),
        Some("../../evil"),
        Some("memory\0"),
        Some("dconf "),
        Some("memory\u{202e}"),
    ] {
        let mut cmd = Command::new("gsettings");
        gtk_portal::apply_gsettings_env_with(
            &mut cmd,
            Some(OsStr::new("/home/../escape")),
            Some(OsStr::new("relative/runtime")),
            Some(OsStr::new("unix:path=/bad\n")),
            bad.map(OsStr::new),
        );
        let envs = collect_env(&cmd);
        assert!(
            !envs.contains_key(OsStr::new("GSETTINGS_BACKEND")),
            "unexpected GSETTINGS_BACKEND for {bad:?}"
        );
        assert!(!envs.contains_key(OsStr::new("HOME")));
        assert!(!envs.contains_key(OsStr::new("XDG_RUNTIME_DIR")));
        assert!(!envs.contains_key(OsStr::new("DBUS_SESSION_BUS_ADDRESS")));
        assert_eq!(envs.len(), 3, "expected only PATH, LC_ALL, NO_COLOR");
    }
}

#[test]
fn niri_kdl_rail_style_frost_ring_blur_sat_and_non_finite_guards() {
    assert_eq!(all_presets().len(), 19);
    let base = crate::presets::default_preset();
    let dark = base.resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let dark_warm = base.resolve(ColorMode::Dark, EyeCareMode::NightWarm, false);
    let light_warm = base.resolve(ColorMode::Light, EyeCareMode::NightWarm, false);

    let spine = render_niri_kdl_with_rail_style(&dark, true);
    assert!(spine.contains(r#"match namespace="^niridesk-rail$""#));
    assert!(spine.contains(&format!("geometry-corner-radius {}", dark.geometry.rail_radius_px)));
    assert!(spine.contains(r#"match namespace="^niridesk-rail-[a-z]+$""#));
    assert!(spine.contains(&format!("geometry-corner-radius {}", dark.geometry.island_radius_px)));
    assert!(!spine.contains(r#"^niridesk-rail(-[a-z]+)?$"#));
    let floating = render_niri_kdl_with_rail_style(&dark, false);
    assert!(floating.contains(r#"match namespace="^niridesk-rail(-[a-z]+)?$""#));
    assert!(floating.contains("saturation 1.18"));
    assert!(render_niri_kdl(&dark_warm).contains("saturation 1.08"));
    assert!(render_niri_kdl(&light_warm).contains("saturation 1.06"));

    if has_niri_cli() {
        let dir = TempDir::new("kdl-spine");
        for (name, content) in [("spine.kdl", &spine), ("floating.kdl", &floating)] {
            let p = dir.path().join(name);
            fs::write(&p, content).unwrap();
            let out = Command::new("niri").args(["validate", "-c"]).arg(&p).output().unwrap();
            assert!(out.status.success(), "{name} failed: {}", String::from_utf8_lossy(&out.stderr));
        }
    }

    let mut frost_dark = dark.clone();
    frost_dark.optical_frost_ring = true;
    frost_dark.elevation.niri_blur_enabled = false;
    frost_dark.elevation.niri_xray = true;
    let frost_dark_kdl = render_niri_kdl(&frost_dark);
    let focus_block = frost_dark_kdl
        .split_once("focus-ring {")
        .and_then(|(_, rest)| rest.split_once("tab-indicator {"))
        .map(|(b, _)| b)
        .expect("focus-ring block");
    assert!(focus_block.contains(r##"active-color "#ffffff94""##));
    assert!(!focus_block.contains("active-gradient from="));
    assert!(frost_dark_kdl.contains("blur false") && frost_dark_kdl.contains("xray true"));

    let mut frost_light = light_warm.clone();
    frost_light.optical_frost_ring = true;
    assert!(render_niri_kdl(&frost_light).contains(r##"active-color "#101e247a""##));

    // shadow_alpha sanitizes non-finite inputs (Dark -> 0x00, Light -> clamped floor 0x1a).
    let mut nf_dark = dark.clone();
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        nf_dark.elevation.shadow_alpha = bad;
        assert!(render_niri_kdl(&nf_dark).contains(r##"color "#00000000""##));
    }
    nf_dark.elevation.shadow_alpha = 2.0;
    assert!(render_niri_kdl(&nf_dark).contains(r##"color "#000000ff""##));
    let mut nf_light = light_warm.clone();
    nf_light.elevation.shadow_alpha = f32::NAN;
    assert!(render_niri_kdl(&nf_light).contains(r##"color "#0000001a""##));

    // `elevation.niri_noise` sanitizes non-finite inputs to 0.0 and clamps to 0.0..=1.0.
    let mut bad_noise = dark.clone();
    for (val, needle) in [
        (f32::NAN, "noise 0.000"),
        (f32::INFINITY, "noise 0.000"),
        (f32::NEG_INFINITY, "noise 0.000"),
        (-0.5, "noise 0.000"),
        (1.5, "noise 1.000"),
    ] {
        bad_noise.elevation.niri_noise = val;
        let rendered = render_niri_kdl(&bad_noise);
        assert!(rendered.contains(needle), "expected {needle} for {val}");
        assert!(!rendered.contains("NaN") && !rendered.contains("inf"));
    }

    // Hostile preset_id: header comment strips all 17 Bidi, 65 controls, and U+2028/U+2029.
    let mut hostile = dark.clone();
    let controls = all_control_chars();
    assert_eq!(controls.len(), 65);
    hostile.preset_id = BIDI_CHARS.into_iter().chain(controls.iter().copied()).chain(UNICODE_WS_CHARS).collect();
    let hostile_kdl = render_niri_kdl(&hostile);
    let header = hostile_kdl.lines().next().unwrap();
    assert!(header.starts_with("// Generated by niridesk-design · "));
    assert!(BIDI_CHARS.iter().all(|c| !header.contains(*c)));
    assert!(controls.iter().all(|c| !header.contains(*c)));
    assert!(!header.contains('\u{2028}') && !header.contains('\u{2029}'));
    assert!(UNICODE_WS_CHARS.iter().filter(|&&c| c != '\u{2028}' && c != '\u{2029}').all(|c| header.contains(*c)));
    assert!(hostile_kdl.lines().nth(1).is_some_and(|l| l.trim() == "layout {"));
}

#[test]
fn qt6ct_color_scheme_and_ini_mergers_preserve_user_data_and_handle_edges() {
    let base = crate::presets::default_preset();
    let dark = base.resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let light = base.resolve(ColorMode::Light, EyeCareMode::Standard, false);

    let grab = |cs: &str, key: &str| -> Vec<String> {
        cs.lines().find_map(|l| l.strip_prefix(key)).expect(key).split(", ").map(str::to_string).collect()
    };
    for (theme, expected_bright) in [(&dark, Rgb::WHITE), (&light, light.roles.ink)] {
        let cs = render_qt6ct_color_scheme(theme);
        let (active, inactive, disabled) = (grab(&cs, "active_colors="), grab(&cs, "inactive_colors="), grab(&cs, "disabled_colors="));
        assert!(active.len() == 22 && inactive == active && disabled.len() == 22);
        assert!(active.iter().all(|c| c.len() == 9 && c.starts_with("#ff")));
        assert_eq!(active[7], format!("#ff{:02x}{:02x}{:02x}", expected_bright.r, expected_bright.g, expected_bright.b));
        assert!(disabled[13] == disabled[0] && disabled[21] == disabled[12]);
    }

    // Font size clamps: negative / NaN -> 9pt, +Inf saturates to u16::MAX (65535).
    let mut bad_fonts = dark.clone();
    for (px, pt, want_ui, want_mono) in [
        (-10.0, -5.0, "9", "9"),
        (f32::NAN, f32::NAN, "9", "9"),
        (f32::INFINITY, f32::INFINITY, "65535", "65535"),
    ] {
        bad_fonts.base_size_px = px;
        bad_fonts.mono_size_pt = pt;
        let kde = render_kdeglobals(&bad_fonts);
        assert!(kde.contains(&format!(",{want_ui},-1,5,400")));
        assert!(kde.contains(&format!(",{want_mono},-1,5,400")));
    }

    // Hostile font/icon/preset tokens: 17 Bidi + 65 controls stripped in kdeglobals;
    // NOTE: `render_qt6ct_conf` uses `escape_quoted_string` (keeps `,`, escapes `\n`/`\r`/`\t`),
    // while `render_kdeglobals` uses `sanitize_ini_unquoted` (strips `,` and `=`).
    let mut hostile = dark.clone();
    let controls = all_control_chars();
    let junk: String = BIDI_CHARS.into_iter().chain(controls.iter().copied()).chain(['=', ',']).collect();
    hostile.preset_id = format!("p{junk}");
    hostile.mono_family = format!("Jet{junk}Mono");
    hostile.cjk_fallback_family = format!("Noto{junk}CJK");
    hostile.icon_theme_override = Some(format!("Papirus{junk}Dark"));
    let kde_h = render_kdeglobals(&hostile);
    assert!(kde_h.contains("Theme=Papirus-Dark\n"));
    assert!(kde_h.contains("font=NotoCJK,"));
    assert!(kde_h.contains("fixed=JetMono,"));
    assert!(BIDI_CHARS.iter().all(|c| !kde_h.contains(*c)));
    assert!(controls.iter().filter(|&&c| c != '\n').all(|c| !kde_h.contains(*c)));
    assert!(controls.iter().all(|c| !kde_h.lines().next().unwrap().contains(*c)));
    let qt_h = render_qt6ct_conf(&hostile, Path::new("/opt/a\"b\\c\n\u{202E}d.conf"));
    assert!(qt_h.contains(r#"color_scheme_path="/opt/a\"b\\c\nd.conf""#));
    assert!(qt_h.contains("icon_theme=Papirus-Dark\n"));
    assert!(qt_h.contains(r#"fixed="Jet\t\n\r=,Mono,"#));
    assert!(BIDI_CHARS.iter().all(|c| !qt_h.contains(*c)));

    // sync_kdeglobals / sync_qt6ct_conf preserve unrelated sections, comments, and handle None/empty.
    assert_eq!(sync_kdeglobals(None, &dark), render_kdeglobals(&dark));
    let kde_empty = sync_kdeglobals(Some(""), &dark);
    assert!(kde_empty.contains("[General]") && kde_empty.ends_with('\n'));
    let seed_kde = "[Shortcuts]\nClose=Ctrl+W\n\n[KDE]\n# keep me\nwidgetStyle=Breeze\nLookAndFeelPackage=org.custom\n";
    let merged_kde = sync_kdeglobals(Some(seed_kde), &dark);
    assert!(merged_kde.contains("Close=Ctrl+W\n") && merged_kde.contains("# keep me\n"));
    assert!(merged_kde.contains("widgetStyle=Fusion\n") && merged_kde.contains("LookAndFeelPackage=org.custom\n"));
    assert!(merged_kde.contains("[Colors:Window]\n") && merged_kde.ends_with('\n'));

    let scheme_path = Path::new("/nonexistent/colors/niridesk.conf");
    let seed_qt = "[Appearance]\n; comment\nstyle = Breeze\nicon_theme=old1\nicon_theme=old2\n\n[Troubleshooting]\nforce_raster_widgets=1\n\n[appearance]\nstyle=KeepLower";
    let merged_qt = sync_qt6ct_conf(Some(seed_qt), &light, scheme_path);
    assert!(merged_qt.contains("; comment\n") && merged_qt.contains("force_raster_widgets=1\n"));
    assert_eq!(merged_qt.matches("icon_theme=").count(), 1);
    assert!(merged_qt.contains("style=Fusion\n") && merged_qt.contains("[Fonts]\n"));
    // `merge_ini_sections` matches sections ASCII case-insensitively and preserves emitted keys
    // across duplicate `[Appearance]` headers so managed keys are never emitted twice.
    assert!(!merged_qt.contains("style=KeepLower"));
    assert_eq!(merged_qt.matches("style=Fusion").count(), 1);
    let dup_qt = sync_qt6ct_conf(Some("[Appearance]\nstyle=A\n[Appearance]\nstyle=B\n"), &dark, scheme_path);
    assert_eq!(dup_qt.matches("style=Fusion").count(), 1);
}

#[test]
fn gtk_settings_and_portal_cover_missing_sections_duplicates_reduced_motion_and_chroma() {
    let base = crate::presets::default_preset();
    let dark = base.resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let mut light_rm = base.resolve(ColorMode::Light, EyeCareMode::Standard, true);
    light_rm.icon_theme_override = Some("Papirus\u{202E}\x00\n=,Light".to_string());

    let none_gtk4 = sync_gtk_settings_ini(None, &dark, GtkVersion::Gtk4);
    assert!(none_gtk4.starts_with("[Settings]\ngtk-icon-theme-name=Papirus-Dark\n"));
    assert!(!none_gtk4.contains("gtk-theme-name"));
    let none_gtk3 = sync_gtk_settings_ini(None, &dark, GtkVersion::Gtk3);
    assert!(none_gtk3.contains("gtk-theme-name=NiriDesk-Dark\n"));

    let no_sec = sync_gtk_settings_ini(Some("[Other]\nfoo=bar"), &dark, GtkVersion::Gtk3);
    assert!(no_sec.contains("[Other]\nfoo=bar\n\n[Settings]\n") && no_sec.ends_with('\n'));
    let empty_gtk = sync_gtk_settings_ini(Some(""), &dark, GtkVersion::Gtk4);
    assert!(empty_gtk.contains("[Settings]\ngtk-icon-theme-name=Papirus-Dark\n"));

    let mixed = "[settings]\n# gtk-icon-theme-name=commented\n; gtk-theme-name=semi\ngtk-icon-theme-name=old1\ngtk-icon-theme-name=old2\ngtk-theme-name=Adwaita-dark\ngtk-theme-name=NiriDesk-Dark\ngtk-theme-name=Catppuccin-Mocha\n";
    let out4 = sync_gtk_settings_ini(Some(mixed), &light_rm, GtkVersion::Gtk4);
    assert!(out4.contains("# gtk-icon-theme-name=commented\n") && out4.contains("; gtk-theme-name=semi\n"));
    assert_eq!(out4.matches("\ngtk-icon-theme-name=").count(), 1);
    assert!(out4.contains("gtk-icon-theme-name=Papirus-Light\n"));
    assert!(!out4.contains("Adwaita-dark") && !out4.contains("NiriDesk-Dark"));
    assert!(out4.contains("gtk-theme-name=Catppuccin-Mocha\n"));

    let portal = resolve_gnome_portal_settings(&light_rm);
    assert!(!portal.enable_animations);
    assert_eq!(portal.icon_theme, "Papirus-Light");
    let mut custom_icon = light_rm.clone();
    custom_icon.icon_theme_override = Some("Tela-circle".to_string());
    assert_eq!(resolve_gnome_portal_settings(&custom_icon).icon_theme, "Tela-circle");

    // Chroma <= 28 forces "slate"; canonical GNOME 47 Adwaita references map to themselves.
    for gray in [Rgb::new(0, 0, 0), Rgb::new(255, 255, 255), Rgb::new(200, 200, 228)] {
        assert_eq!(map_accent_to_gnome_portal_name(gray), "slate");
    }
    for (name, rgb) in [
        ("blue", Rgb::new(0x35, 0x84, 0xe4)), ("teal", Rgb::new(0x21, 0x90, 0xa4)), ("green", Rgb::new(0x3a, 0x94, 0x4a)),
        ("yellow", Rgb::new(0xc8, 0x88, 0x00)), ("orange", Rgb::new(0xed, 0x5b, 0x00)), ("red", Rgb::new(0xe6, 0x2d, 0x42)),
        ("pink", Rgb::new(0xd5, 0x61, 0x99)), ("purple", Rgb::new(0x91, 0x41, 0xac)), ("slate", Rgb::new(0x6f, 0x83, 0x96)),
    ] { assert_eq!(map_accent_to_gnome_portal_name(rgb), name); }
    assert_eq!(map_accent_to_gnome_portal_name(Rgb::new(229, 200, 200)), "pink");
}

#[test]
fn gtk_portal_canonical_unicode_guards_and_strict_path_bin_lookup() {
    let controls = all_control_chars();
    for ch in BIDI_CHARS.into_iter().chain(controls.iter().copied()).chain(UNICODE_WS_CHARS) {
        for sample in [format!("{ch}dconf"), format!("dconf{ch}"), format!("dc{ch}onf")] {
            assert!(!gtk_portal::is_safe_gsettings_backend(OsStr::new(&sample)), "accepted {sample:?}");
        }
    }

    let collect_env = |cmd: &Command| -> BTreeMap<OsString, Option<OsString>> {
        cmd.get_envs().map(|(k, v)| (k.to_os_string(), v.map(OsStr::to_os_string))).collect()
    };
    for bad_addr in ["", "   \t\r\n", "unix:path=/a\x00", "unix:path=/a\x1b", "unix:path=/a\x7f"] {
        let mut cmd = Command::new("gsettings");
        gtk_portal::apply_gsettings_env_with(&mut cmd, Some(OsStr::new("/h\x7f")), Some(OsStr::new("/r\x00")), Some(OsStr::new(bad_addr)), None);
        assert_eq!(collect_env(&cmd).len(), 3, "unexpected env leak for {bad_addr:?}");
    }
    // `is_safe_dbus_addr` rejects non-ASCII Unicode WS, C1 controls (0x80..=0x9F),
    // and all 17 Bidi/invisible chars.
    for ws in UNICODE_WS_CHARS {
        for s in [ws.to_string(), format!("unix:path=/run/{ws}bus")] {
            let mut cmd = Command::new("gsettings");
            gtk_portal::apply_gsettings_env_with(&mut cmd, None, None, Some(OsStr::new(&s)), None);
            assert!(!collect_env(&cmd).contains_key(OsStr::new("DBUS_SESSION_BUS_ADDRESS")), "accepted {s:?}");
        }
    }
    for ch in BIDI_CHARS.into_iter().chain((0x80_u32..=0x9F).filter_map(char::from_u32)) {
        let s = format!("unix:path=/run/{ch}");
        let mut cmd = Command::new("gsettings");
        gtk_portal::apply_gsettings_env_with(&mut cmd, None, None, Some(OsStr::new(&s)), None);
        assert!(!collect_env(&cmd).contains_key(OsStr::new("DBUS_SESSION_BUS_ADDRESS")), "accepted {s:?}");
    }

    // `is_live_gtk4_settings_target` must always return `false` under `cfg!(test)`.
    assert!(!is_live_gtk4_settings_target(Path::new("/nonexistent/gtk-4.0/settings.ini")));
}
