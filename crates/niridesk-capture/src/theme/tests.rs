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

use super::css::{clamp_finite, safe_hex_color, safe_rgba_css};
use super::loader::{
    MAX_STATE_JSON_BYTES, load_from_state_dir, sanitize_font_scale, sanitize_opacity_override,
    state_dir_from_env,
};
use super::*;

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
