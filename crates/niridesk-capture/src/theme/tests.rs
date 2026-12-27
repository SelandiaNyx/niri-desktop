//! Unit tests for `niridesk_capture::theme` covering GTK 4.12 flattened CSS parsing across all
//! presets/modes/profiles, strict-absolute XDG path resolution, bounded `O_NOFOLLOW | O_NONBLOCK`
//! state reads, non-finite float clamping, and CSS token sanitization.
//!
//! # Responsibilities
//! - Preserves the full preset/mode/profile GTK 4.12 stylesheet parsing test verbatim.
//! - Exercises failure modes using isolated temporary directories and pure env-injected helpers
//!   (no process environment mutation).

use std::cell::RefCell;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, MAX_FONT_SCALE, MIN_FONT_SCALE, UiLocale, all_presets,
    default_preset,
};

use super::css::{clamp_finite, safe_hex_color, safe_rgba_css, sanitize_theme};
use super::loader::{
    AppearanceJson, LanguageJson, MAX_STATE_JSON_BYTES, load_from_state_dir, resolve_locale,
    sanitize_font_scale, sanitize_opacity_override, state_dir_from_env,
};
use super::*;

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format characters.
const BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Canonical 18 non-ASCII non-control Unicode `White_Space` characters (plus ASCII `' '`).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_c0_c1_controls_65() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

/// GTK4 CSS property tables initialize lazily and are not thread-safe across parallel tests.
static CAPTURE_CSS_LOCK: Mutex<()> = Mutex::new(());
static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempStateDir(PathBuf);

impl TempStateDir {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-capture-theme-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp state dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempStateDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn capture_spatial_glass_css_parses_cleanly_in_gtk4_across_all_presets_modes_and_profiles() {
    for preset in all_presets() {
        for mode in ColorMode::ALL {
            for profile in CornerProfile::ALL {
                let theme = preset
                    .resolve(mode, EyeCareMode::Comfort, false)
                    .with_corner_profile(profile);
                let ct = CaptureTheme {
                    theme,
                    locale: UiLocale::ZhCn,
                };
                let css = ct.build_gtk4_css();

                // Must expose Spatial Glass specular rims, flattened concrete danger color, and zero forbidden props.
                assert!(
                    niridesk_design::find_gtk416_css_tokens(&css).is_empty(),
                    "GTK 4.16+ syntax leaked for {}: {:?}",
                    preset.id,
                    niridesk_design::find_gtk416_css_tokens(&css)
                );
                assert!(css.contains(&format!("color: {};", ct.theme.roles.error)));
                assert!(css.contains("button.nd-capture-action.danger:hover"));
                assert!(css.contains(".nd-capture-pin-hud"));
                assert!(css.contains("button.nd-capture-pin-btn"));
                assert!(css.contains("inset 0 1px 0 rgba(255, 255, 255,"));
                assert!(!css.contains("cursor:"), "GTK4 CSS must never emit Web-only `cursor:`");
                assert!(!css.contains("\n  gap:"), "GTK4 CSS must never emit Web-only `gap:`");

                let errors = {
                    let _guard = CAPTURE_CSS_LOCK.lock().unwrap();
                    let provider = gtk4::glib::Object::new::<gtk4::CssProvider>();
                    let collected: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
                    let c_clone = Rc::clone(&collected);
                    provider.connect_parsing_error(move |_prov, section, err| {
                        c_clone.borrow_mut().push(format!(
                            "line {}: {}",
                            section.start_location().lines() + 1,
                            err
                        ));
                    });
                    provider.load_from_string(&css);
                    collected.borrow().clone()
                };
                assert!(
                    errors.is_empty(),
                    "GTK4 CSS parsing errors for preset={} mode={:?} profile={:?}: {:?}",
                    preset.id,
                    mode,
                    profile,
                    errors
                );
            }
        }
    }

    // Verify CornerProfile geometry actually drives toolbar & control radii.
    let soft = CaptureTheme {
        theme: default_preset()
            .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
            .with_corner_profile(CornerProfile::SoftTactile),
        locale: UiLocale::EnUs,
    }
    .build_gtk4_css();
    let chamfer = CaptureTheme {
        theme: default_preset()
            .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
            .with_corner_profile(CornerProfile::TechnicalChamfer),
        locale: UiLocale::EnUs,
    }
    .build_gtk4_css();
    assert!(soft.contains("border-radius: 20px;"));
    assert!(chamfer.contains("border-radius: 6px;"));
}

#[test]
fn state_dir_and_bounded_loader_reject_relative_paths_symlinks_and_oversized_json() {
    let nul_path = OsStr::from_bytes(b"/tmp/bad\0state");
    assert_eq!(
        state_dir_from_env(Some(OsStr::new("relative/state")), Some(OsStr::new("/home/u")), None),
        Some(PathBuf::from("/home/u/.local/state/niridesk"))
    );
    assert_eq!(
        state_dir_from_env(Some(OsStr::new("/tmp/../etc")), Some(OsStr::new("rel")), Some(Path::new("/var/u"))),
        Some(PathBuf::from("/var/u/.local/state/niridesk"))
    );
    assert_eq!(
        state_dir_from_env(Some(OsStr::new("/tmp/./state")), Some(OsStr::new("/tmp/.")), None),
        None
    );
    assert_eq!(state_dir_from_env(Some(nul_path), Some(OsStr::new("")), None), None);
    assert_eq!(
        state_dir_from_env(Some(OsStr::new("/run/user/1000/state")), None, None),
        Some(PathBuf::from("/run/user/1000/state/niridesk"))
    );

    let tmp = TempStateDir::new("bounds");
    let target = tmp.path().join("real-appearance.json");
    fs::write(&target, r#"{"color_mode":"light","ui_language":"zh_CN"}"#).expect("write target");
    symlink(&target, tmp.path().join("appearance.json")).expect("create symlink");
    // Symlinked appearance.json must be rejected by O_NOFOLLOW, falling back to Dark default.
    let from_symlink = load_from_state_dir(tmp.path());
    assert_eq!(from_symlink.theme.mode, ColorMode::Dark);

    // Oversized appearance.json must be rejected cleanly by bounded read.
    fs::remove_file(tmp.path().join("appearance.json")).expect("remove symlink");
    let mut huge = String::from(r#"{"color_mode":"light","pad":""#);
    huge.push_str(&"a".repeat(MAX_STATE_JSON_BYTES + 64));
    huge.push_str(r#""}"#);
    fs::write(tmp.path().join("appearance.json"), huge).expect("write huge json");
    let from_huge = load_from_state_dir(tmp.path());
    assert_eq!(from_huge.theme.mode, ColorMode::Dark);

    // Directory at language.json must be ignored without panicking.
    fs::create_dir(tmp.path().join("language.json")).expect("create dir stub");
    fs::write(
        tmp.path().join("appearance.json"),
        r#"{"color_mode":"light","ui_language":"zh_CN","font_scale":null}"#,
    )
    .expect("write valid appearance");
    let loaded = load_from_state_dir(tmp.path());
    assert_eq!(loaded.theme.mode, ColorMode::Light);
    assert!(loaded.is_zh());
}

#[test]
fn css_builder_clamps_non_finite_metrics_and_sanitizes_tokens() {
    assert_eq!(clamp_finite(f32::NAN, 0.90, 0.76, 0.97), 0.90);
    assert_eq!(clamp_finite(f32::INFINITY, 0.90, 0.76, 0.97), 0.90);
    assert_eq!(clamp_finite(f32::NEG_INFINITY, 0.90, 0.76, 0.97), 0.90);
    assert_eq!(clamp_finite(2.0, 0.90, 0.76, 0.97), 0.97);
    assert_eq!(clamp_finite(-1.0, 0.90, 0.76, 0.97), 0.76);

    assert_eq!(sanitize_font_scale(Some(f32::NAN), Some(14.0)), Some(1.0));
    assert_eq!(sanitize_font_scale(Some(f32::INFINITY), Some(28.0)), Some(MAX_FONT_SCALE));
    assert_eq!(sanitize_font_scale(Some(-1.0), Some(7.0)), Some(MIN_FONT_SCALE));
    assert_eq!(sanitize_font_scale(Some(f32::NAN), Some(f32::INFINITY)), None);

    assert_eq!(sanitize_opacity_override(Some(f32::NAN), Some(true)), None);
    assert_eq!(sanitize_opacity_override(Some(f32::INFINITY), Some(true)), None);

    assert_eq!(safe_hex_color("#38bdf8", "#000000"), "#38bdf8");
    assert_eq!(safe_hex_color("#fff; background: red", "#000000"), "#000000");
    assert_eq!(
        safe_rgba_css("rgba(10, 20, 30, 0.500)", "rgba(0, 0, 0, 0.500)"),
        "rgba(10, 20, 30, 0.500)"
    );
    assert_eq!(
        safe_rgba_css("rgba(10, 20, 30, NaN)", "rgba(0, 0, 0, 0.500)"),
        "rgba(0, 0, 0, 0.500)"
    );
    assert_eq!(
        safe_rgba_css("rgba(0,0,0,0.5)} body{", "rgba(0, 0, 0, 0.500)"),
        "rgba(0, 0, 0, 0.500)"
    );

    let mut poisoned = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    poisoned.base_size_px = f32::NAN;
    poisoned.font_scale = f32::INFINITY;
    poisoned.opacity_override = Some(f32::NAN);
    poisoned.elevation.deck_opacity = f32::NAN;
    poisoned.elevation.osd_opacity = f32::INFINITY;
    poisoned.elevation.shadow_alpha = f32::NEG_INFINITY;
    poisoned.geometry.border_width_px = 0;
    poisoned.geometry.accent_spine_px = 99;

    let css = CaptureTheme {
        theme: poisoned,
        locale: UiLocale::EnUs,
    }
    .build_gtk4_css();

    assert!(!css.contains("NaN"), "emitted CSS must never contain NaN");
    let has_inf_value = css
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
        .any(|tok| {
            matches!(
                tok,
                "inf" | "-inf" | "infpx" | "-infpx" | "Infinity" | "-Infinity"
            )
        });
    assert!(!has_inf_value, "emitted CSS must never contain non-finite inf value");
    assert!(css.contains("border-left: 8px solid "));
    assert!(css.contains("font-size: 11px;"));

    let errors = {
        let _guard = CAPTURE_CSS_LOCK.lock().unwrap();
        let provider = gtk4::glib::Object::new::<gtk4::CssProvider>();
        let collected: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let c_clone = Rc::clone(&collected);
        provider.connect_parsing_error(move |_prov, section, err| {
            c_clone.borrow_mut().push(format!(
                "line {}: {}",
                section.start_location().lines() + 1,
                err
            ));
        });
        provider.load_from_string(&css);
        collected.borrow().clone()
    };
    assert!(errors.is_empty(), "sanitized CSS failed GTK4 parse: {errors:?}");
}

#[test]
fn clamp_finite_guards_inverted_and_non_finite_bounds() {
    assert_eq!(clamp_finite(5.0, 0.5, 1.0, 0.0), 1.0);
    assert_eq!(clamp_finite(-2.0, 0.5, 1.0, 0.0), 0.0);
    assert_eq!(clamp_finite(f32::NAN, 0.5, 1.0, 0.0), 0.5);
    assert_eq!(clamp_finite(f32::NAN, f32::NAN, 1.0, 0.0), 0.0);
    assert_eq!(clamp_finite(0.5, 0.25, f32::NAN, 1.0), 0.25);
    assert_eq!(clamp_finite(0.5, 0.25, 0.0, f32::INFINITY), 0.25);
    assert_eq!(clamp_finite(0.5, f32::NAN, f32::NAN, f32::NAN), 0.0);
}

#[test]
fn safe_color_sanitizers_reject_malformed_injection_bidi_and_controls() {
    let fb_hex = "#112233";
    let fb_rgba = "rgba(0, 0, 0, 0.500)";
    assert_eq!(safe_hex_color("#ABCDEF", fb_hex), "#ABCDEF");
    assert_eq!(safe_hex_color("#000000", fb_hex), "#000000");
    for bad in [
        "",
        "#fff",
        "#12345678",
        "38bdf8",
        "#38bdfg",
        "#38bdf8;",
        "#38bdf8\n",
        "#38bdf8}a{",
    ] {
        assert_eq!(safe_hex_color(bad, fb_hex), fb_hex, "hex accepted {bad:?}");
    }
    for ch in BIDI_17.into_iter().chain(all_c0_c1_controls_65()) {
        assert_eq!(safe_hex_color(&format!("#38bdf{ch}"), fb_hex), fb_hex);
        assert_eq!(
            safe_rgba_css(&format!("rgba(10, 20, 30, 0.5{ch})"), fb_rgba),
            fb_rgba
        );
    }
    for ch in UNICODE_WS_18 {
        assert_eq!(safe_hex_color(&format!("#38bdf{ch}"), fb_hex), fb_hex);
        assert_eq!(
            safe_rgba_css(&format!("rgba(10,{ch}20, 30, 0.5)"), fb_rgba),
            fb_rgba
        );
    }

    assert_eq!(safe_rgba_css("rgba(0, 0, 0, 0)", fb_rgba), "rgba(0, 0, 0, 0)");
    assert_eq!(
        safe_rgba_css("rgba(12.5, 20, 30, 0.5)", fb_rgba),
        "rgba(12.5, 20, 30, 0.5)"
    );
    assert_eq!(
        safe_rgba_css("rgba(255, 255, 255, 1.000)", fb_rgba),
        "rgba(255, 255, 255, 1.000)"
    );
    for bad in [
        "",
        "rgb(10, 20, 30)",
        "rgba(10, 20, 30)",
        "rgba(10, 20, 30, 0.5, 1)",
        "rgba(10, , 30, 0.5)",
        "rgba(10, 20, 30, inf)",
        "rgba(10, 20, 30, -inf)",
        "rgba(-1, 20, 30, 0.5)",
        "rgba(1e2, 20, 30, 0.5)",
        "rgba(10, 20, 30, 0.5)/*x*/",
        "rgba(10, 20, 30, 0.5);color:red",
        "rgba(256, 0, 0, 0.5)",
        "rgba(0, 256, 0, 0.5)",
        "rgba(0, 0, 256, 0.5)",
        "rgba(255.1, 0, 0, 0.5)",
        "rgba(999, 999, 999, 99.0)",
        "rgba(10, 20, 30, 1.01)",
        "rgba(10, 20, 30, 1.00000001)",
        "url(http://evil)",
    ] {
        assert_eq!(safe_rgba_css(bad, fb_rgba), fb_rgba, "rgba accepted {bad:?}");
    }
}

#[test]
fn state_dir_priority_and_non_utf8_and_loader_exact_bounds() {
    // Priority: XDG_STATE_HOME > HOME > passwd_home; all invalid -> None (never /tmp).
    assert_eq!(
        state_dir_from_env(
            Some(OsStr::new("/xdg/state")),
            Some(OsStr::new("/home/u")),
            Some(Path::new("/var/u")),
        ),
        Some(PathBuf::from("/xdg/state/niridesk"))
    );
    assert_eq!(
        state_dir_from_env(None, Some(OsStr::new("/home/u")), Some(Path::new("/var/u"))),
        Some(PathBuf::from("/home/u/.local/state/niridesk"))
    );
    assert_eq!(
        state_dir_from_env(
            Some(OsStr::new("/bad/..")),
            Some(OsStr::new("")),
            Some(Path::new("/var/u")),
        ),
        Some(PathBuf::from("/var/u/.local/state/niridesk"))
    );
    assert_eq!(state_dir_from_env(None, None, None), None);
    assert_eq!(
        state_dir_from_env(
            Some(OsStr::new("rel/path")),
            Some(OsStr::new("rel/home")),
            Some(Path::new("rel/pw")),
        ),
        None
    );
    let non_utf8 = OsStr::from_bytes(b"/var/tmp/\xffstate");
    assert_eq!(
        state_dir_from_env(Some(non_utf8), None, None),
        Some(Path::new(non_utf8).join("niridesk"))
    );

    // Relative / missing dir returns defaults cleanly.
    let rel = load_from_state_dir(Path::new("relative/dir"));
    assert_eq!(rel.theme.mode, ColorMode::Dark);
    let missing = load_from_state_dir(Path::new("/nonexistent/niridesk-missing-state-dir"));
    assert_eq!(missing.theme.mode, ColorMode::Dark);

    let tmp = TempStateDir::new("exact-bounds");
    // Exact MAX_STATE_JSON_BYTES succeeds; MAX_STATE_JSON_BYTES + 1 falls back to Dark.
    let prefix = r#"{"color_mode":"light","pad":""#;
    let suffix = r#""}"#;
    let pad_len = MAX_STATE_JSON_BYTES - prefix.len() - suffix.len();
    let exact = format!("{prefix}{}{suffix}", "a".repeat(pad_len));
    assert_eq!(exact.len(), MAX_STATE_JSON_BYTES);
    fs::write(tmp.path().join("appearance.json"), &exact).expect("write exact json");
    assert_eq!(load_from_state_dir(tmp.path()).theme.mode, ColorMode::Light);

    let plus_one = format!("{prefix}{}{suffix}", "a".repeat(pad_len + 1));
    assert_eq!(plus_one.len(), MAX_STATE_JSON_BYTES + 1);
    fs::write(tmp.path().join("appearance.json"), &plus_one).expect("write +1 json");
    assert_eq!(load_from_state_dir(tmp.path()).theme.mode, ColorMode::Dark);

    // Invalid UTF-8 & malformed JSON degrade gracefully without panicking.
    fs::write(tmp.path().join("appearance.json"), [0xFF, 0xFE, 0xFD]).expect("bad utf8");
    fs::write(tmp.path().join("language.json"), "{broken").expect("bad json");
    assert_eq!(load_from_state_dir(tmp.path()).theme.mode, ColorMode::Dark);

    // Symlinked language.json is rejected while valid appearance.json still loads.
    let real_lang = tmp.path().join("real-lang.json");
    fs::write(&real_lang, r#"{"ui_language":"zh_CN"}"#).expect("write real lang");
    let lang_path = tmp.path().join("language.json");
    fs::remove_file(&lang_path).expect("remove broken lang json");
    symlink(&real_lang, &lang_path).expect("symlink lang");
    fs::write(
        tmp.path().join("appearance.json"),
        r#"{"color_mode":"light","reduced_motion":true,"corner_profile":"soft-tactile","opacity":0.85,"custom_opacity":true,"font_scale":1.2}"#,
    )
    .expect("write valid app");
    let loaded = load_from_state_dir(tmp.path());
    assert_eq!(loaded.theme.mode, ColorMode::Light);
    assert!(loaded.theme.reduced_motion);
    assert_eq!(loaded.theme.font_scale, 1.2);
}

#[test]
fn locale_priority_and_unicode_whitespace_bidi_control_handling() {
    let zh = LanguageJson {
        ui_language: Some("zh_CN".into()),
        session_locale: Some("en_US".into()),
    };
    let app_en = AppearanceJson {
        locale: Some("EN-gb".into()),
        ui_language: Some("zh_CN".into()),
        ..Default::default()
    };
    assert_eq!(resolve_locale(&zh, &app_en), UiLocale::EnUs);

    let app_skip = AppearanceJson {
        locale: Some("  system  ".into()),
        ui_language: Some("fr_FR".into()),
        ..Default::default()
    };
    assert_eq!(resolve_locale(&zh, &app_skip), UiLocale::ZhCn);

    let empty_lang = LanguageJson {
        ui_language: Some("".into()),
        session_locale: Some("zh-Hant".into()),
    };
    assert_eq!(resolve_locale(&empty_lang, &AppearanceJson::default()), UiLocale::ZhCn);

    // All 18 non-ASCII Unicode White_Space chars are trimmed cleanly by `resolve_locale`.
    for ws in UNICODE_WS_18 {
        let app = AppearanceJson {
            locale: Some(format!("{ws}zh_CN{ws}")),
            ..Default::default()
        };
        assert_eq!(resolve_locale(&LanguageJson::default(), &app), UiLocale::ZhCn);
    }

    // All 17 Bidi/invisible format chars are stripped before locale prefix matching.
    for ch in BIDI_17 {
        let app_zh = AppearanceJson {
            locale: Some(format!("{ch}z{ch}h_CN")),
            ..Default::default()
        };
        assert_eq!(
            resolve_locale(&LanguageJson::default(), &app_zh),
            UiLocale::ZhCn,
            "failed to strip Bidi U+{:04X} for zh",
            ch as u32
        );
        let app_en = AppearanceJson {
            locale: Some(format!("{ch}en_US")),
            ..Default::default()
        };
        assert_eq!(
            resolve_locale(&LanguageJson::default(), &app_en),
            UiLocale::EnUs,
            "failed to strip Bidi U+{:04X} for en",
            ch as u32
        );
    }
    let app_bidi_system = AppearanceJson {
        locale: Some("\u{200B}  system  \u{FEFF}".into()),
        ui_language: Some("zh_CN".into()),
        ..Default::default()
    };
    assert_eq!(
        resolve_locale(&LanguageJson::default(), &app_bidi_system),
        UiLocale::ZhCn
    );

    assert!(CaptureTheme {
        theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
        locale: UiLocale::ZhCn,
    }
    .is_zh());
    assert!(!CaptureTheme {
        theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
        locale: UiLocale::EnUs,
    }
    .is_zh());
}

#[test]
fn sanitize_metrics_and_optical_motion_geometry_variants() {
    assert_eq!(sanitize_font_scale(None, None), None);
    assert_eq!(sanitize_font_scale(Some(0.0), Some(0.0)), None);
    assert_eq!(sanitize_font_scale(Some(-2.0), Some(-10.0)), None);
    assert_eq!(sanitize_font_scale(Some(0.0), Some(14.0)), Some(1.0));
    assert_eq!(sanitize_font_scale(Some(f32::MAX), None), Some(MAX_FONT_SCALE));
    assert_eq!(sanitize_font_scale(Some(f32::MIN_POSITIVE), None), Some(MIN_FONT_SCALE));
    assert_eq!(sanitize_font_scale(Some(f32::NEG_INFINITY), Some(f32::MIN)), None);

    assert_eq!(sanitize_opacity_override(None, Some(true)), None);
    assert_eq!(sanitize_opacity_override(Some(f32::NEG_INFINITY), Some(true)), None);
    assert_eq!(sanitize_opacity_override(Some(0.85), Some(false)), None);
    assert!(sanitize_opacity_override(Some(0.85), Some(true)).is_some());

    let mut reduced = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, true);
    reduced.geometry.accent_spine_px = 0;
    reduced.geometry.border_width_px = 99;
    reduced.geometry.island_radius_px = 99;
    reduced.geometry.card_radius_px = 1;
    reduced.geometry.control_radius_px = 99;
    reduced.base_size_px = 24.0;
    let reduced_css = CaptureTheme {
        theme: reduced,
        locale: UiLocale::EnUs,
    }
    .build_gtk4_css();
    assert!(reduced_css.contains("transition: none;"));
    let (base_section, capture_section) = reduced_css
        .split_once("/* === niridesk-capture Spatial Glass v2 overlay & annotation toolbar === */")
        .expect("capture css section marker");
    // Geometry radii must be clamped before `generate_shell_gtk4_css`, not just in capture CSS.
    assert!(!base_section.contains("border-radius: 99px;"));
    assert!(!base_section.contains("border-radius: 1px;"));
    assert!(base_section.contains("border-radius: 20px;"));
    assert!(base_section.contains("border-radius: 4px;"));
    assert!(base_section.contains("border-radius: 10px;"));
    assert!(!capture_section.contains("border-left: "));
    assert!(capture_section.contains("border: 4px solid "));
    assert!(capture_section.contains("border-radius: 20px;"));
    assert!(capture_section.contains("border-radius: 4px;"));
    assert!(capture_section.contains("border-radius: 10px;"));
    assert!(capture_section.contains("font-size: 15px;"));

    let mut extreme = default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);
    extreme.base_size_px = f32::MAX;
    extreme.elevation.deck_opacity = -10.0;
    extreme.elevation.osd_opacity = 10.0;
    extreme.elevation.niri_blur_enabled = false;
    let extreme_css = CaptureTheme {
        theme: extreme,
        locale: UiLocale::EnUs,
    }
    .build_gtk4_css();
    assert!(extreme_css.contains("transition: background-color 140ms ease"));
    assert!(extreme_css.contains("font-size: 15px;"));
    assert!(!extreme_css.contains("NaN"));
    let parse_errors = {
        let _guard = CAPTURE_CSS_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let provider = gtk4::glib::Object::new::<gtk4::CssProvider>();
        let collected: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let c_clone = Rc::clone(&collected);
        provider.connect_parsing_error(move |_prov, section, err| {
            c_clone.borrow_mut().push(format!(
                "line {}: {}",
                section.start_location().lines() + 1,
                err
            ));
        });
        provider.load_from_string(&extreme_css);
        collected.borrow().clone()
    };
    assert!(parse_errors.is_empty(), "extreme light CSS parse errors: {parse_errors:?}");

    // Verify all sibling geometry & shadow fields clamp safely without disturbing presets.
    let mut wide = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    wide.geometry.rail_width_px = u16::MAX;
    wide.geometry.rail_radius_px = u16::MAX;
    wide.geometry.window_radius_px = u16::MAX;
    wide.geometry.deck_radius_px = u16::MAX;
    wide.geometry.pill_radius_px = u16::MAX;
    wide.geometry.badge_radius_px = u16::MAX;
    wide.geometry.layout_gap_px = u16::MAX;
    wide.elevation.shadow_offset_y_px = i16::MAX;
    wide.elevation.shadow_blur_px = u16::MAX;
    wide.elevation.shadow_spread_px = u16::MAX;
    let clamped_hi = sanitize_theme(&wide);
    assert_eq!(clamped_hi.geometry.rail_width_px, 96);
    assert_eq!(clamped_hi.geometry.rail_radius_px, 32);
    assert_eq!(clamped_hi.geometry.window_radius_px, 32);
    assert_eq!(clamped_hi.geometry.deck_radius_px, 32);
    assert_eq!(clamped_hi.geometry.pill_radius_px, 999);
    assert_eq!(clamped_hi.geometry.badge_radius_px, 16);
    assert_eq!(clamped_hi.geometry.layout_gap_px, 32);
    assert_eq!(clamped_hi.elevation.shadow_offset_y_px, 32);
    assert_eq!(clamped_hi.elevation.shadow_blur_px, 64);
    assert_eq!(clamped_hi.elevation.shadow_spread_px, 16);

    wide.geometry.rail_width_px = 0;
    wide.geometry.layout_gap_px = 0;
    wide.elevation.shadow_offset_y_px = i16::MIN;
    let clamped_lo = sanitize_theme(&wide);
    assert_eq!(clamped_lo.geometry.rail_width_px, 24);
    assert_eq!(clamped_lo.geometry.layout_gap_px, 4);
    assert_eq!(clamped_lo.elevation.shadow_offset_y_px, -32);
}
