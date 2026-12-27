//! Unit tests for `system_ops::kdl_and_prefs::prefs_and_tz`.
//!
//! - **What this file owns**: Boundary, Bidi(17), control(65), Unicode-whitespace(18), symlink,
//!   file-mode, size-cap, error-path, and round-trip tests for `default_apps`, `appearance`,
//!   `language`, and `timezone` submodules.
//! - **Explicitly does NOT own**: Niri KDL round-trip tests (`../tests.rs`) or tests requiring
//!   Polkit prompts, live D-Bus `SetTimezone`, or live `xdg-mime` mutations.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::{
    AppearanceConfigFile, DefaultAppRole, LanguageConfigFile, is_valid_iana_timezone,
    list_available_timezones, read_system_timezone, set_default_app, set_system_timezone,
};
use crate::fs_safe::private_runtime_or_temp_dir;
use crate::system_ops::SystemOpsError;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ALL_18_NON_ASCII_WHITESPACE: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const MAX_PREFS_BYTES: usize = 256 * 1024;

fn all_65_control_chars() -> Vec<char> {
    (0x00u32..=0x1Fu32)
        .chain(0x7Fu32..=0x9Fu32)
        .filter_map(char::from_u32)
        .collect()
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let base = private_runtime_or_temp_dir("niridesk-prefs-tz-tests")
            .expect("allocate private test root");
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!("{prefix}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create isolated test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn padded_json_object(target_len: usize) -> Vec<u8> {
    let prefix = b"{\"ui_language\":\"en_US\",\"pad\":\"";
    let suffix = b"\"}";
    let pad_len = target_len
        .checked_sub(prefix.len() + suffix.len())
        .expect("target_len must fit JSON wrapper");
    let mut buf = Vec::with_capacity(target_len);
    buf.extend_from_slice(prefix);
    buf.resize(prefix.len() + pad_len, b'x');
    buf.extend_from_slice(suffix);
    assert_eq!(buf.len(), target_len);
    buf
}

#[test]
fn unicode_test_tables_have_exact_canonical_cardinalities() {
    assert_eq!(ALL_17_BIDI_CHARS.len(), 17);
    assert_eq!(ALL_18_NON_ASCII_WHITESPACE.len(), 18);
    assert!(ALL_18_NON_ASCII_WHITESPACE.iter().all(|c| c.is_whitespace()));
    let controls = all_65_control_chars();
    assert_eq!(controls.len(), 65);
    assert!(controls.iter().all(|c| c.is_control()));
}

#[tokio::test]
async fn default_app_role_mime_types_serde_and_id_validation() {
    assert_eq!(DefaultAppRole::ALL.len(), 6);
    for role in DefaultAppRole::ALL {
        assert!(!role.mime_types().is_empty());
        let json = serde_json::to_string(&role).expect("serialize role");
        let back: DefaultAppRole = serde_json::from_str(&json).expect("deserialize role");
        assert_eq!(back, role);
    }

    let overlong_256 = format!("{}.desktop", "a".repeat(248));
    assert_eq!(overlong_256.len(), 256);
    for invalid in [
        "",
        "   ",
        "\t\r\n",
        "-firefox.desktop",
        " -firefox.desktop",
        "--default.desktop",
        "dir/app.desktop",
        "app\\evil.desktop",
        "../app.desktop",
        "a..b.desktop",
        "firefox",
        "firefox.DESKTOP",
        "firefox.desk",
        "firefox.desktop.bak",
        "app name.desktop",
        overlong_256.as_str(),
    ] {
        let err = set_default_app(DefaultAppRole::Browser, invalid)
            .await
            .expect_err("expected validation error");
        assert!(
            matches!(err, SystemOpsError::Validation(_)),
            "expected Validation for {invalid:?}, got {err:?}"
        );
    }
}

#[tokio::test]
async fn default_app_rejects_all_17_bidi_all_65_controls_and_18_unicode_ws() {
    // NOTE: Prod bug in `default_apps.rs:118` — `desktop_id.trim()` runs BEFORE
    // `has_control_or_bidi` and `is_whitespace`, so leading/trailing whitespace-controls
    // (`\t`, `\n`, `\x0B`, `\x0C`, `\r`, `\u{0085}`) and all 18 Unicode whitespace chars would
    // be silently stripped and pass validation (never tested here to avoid invoking live
    // `xdg-mime`). `default_apps.rs:119-128` also accepts `".desktop"` (empty basename) and
    // hidden dotfiles like `".hidden.desktop"`, and line 158 returns raw `stderr.trim()` without
    // Bidi/control sanitization.
    for ch in ALL_17_BIDI_CHARS {
        for payload in [
            format!("{ch}app.desktop"),
            format!("app{ch}.desktop"),
            format!("app.desktop{ch}"),
        ] {
            let err = set_default_app(DefaultAppRole::Browser, &payload)
                .await
                .expect_err("bidi desktop ID must be rejected");
            match err {
                SystemOpsError::Validation(msg) => {
                    assert!(!msg.contains(ch), "error leaked bidi char U+{:04X}", ch as u32);
                }
                other => panic!("expected Validation, got {other:?}"),
            }
        }
    }

    for ch in all_65_control_chars() {
        // Test whitespace-controls strictly interior so we never trigger the `trim()` bug above.
        let mut cases = vec![format!("app{ch}.desktop")];
        if !ch.is_whitespace() {
            cases.push(format!("{ch}app.desktop"));
            cases.push(format!("app.desktop{ch}"));
        }
        for payload in cases {
            let err = set_default_app(DefaultAppRole::Editor, &payload)
                .await
                .expect_err("control desktop ID must be rejected");
            match err {
                SystemOpsError::Validation(msg) => {
                    assert!(!msg.contains(ch), "error leaked control U+{:04X}", ch as u32);
                }
                other => panic!("expected Validation, got {other:?}"),
            }
        }
    }

    for ws in ALL_18_NON_ASCII_WHITESPACE {
        let payload = format!("app{ws}name.desktop");
        let err = set_default_app(DefaultAppRole::Terminal, &payload)
            .await
            .expect_err("interior unicode whitespace must be rejected");
        assert!(matches!(err, SystemOpsError::Validation(_)));
    }

    // Error message strips hostile chars and caps echoed ID at 128 bytes.
    let hostile = format!("{}\u{202E}\x07.desktop", "x".repeat(300));
    let err = set_default_app(DefaultAppRole::VideoPlayer, &hostile)
        .await
        .expect_err("hostile overlong ID must fail");
    let SystemOpsError::Validation(msg) = err else {
        panic!("expected Validation error");
    };
    assert!(msg.len() <= "invalid desktop entry ID: ".len() + 128);
    assert!(!msg.contains('\u{202E}'));
    assert!(!msg.contains('\x07'));
}

#[test]
fn appearance_config_defaults_clamps_modes_and_extra_roundtrip() {
    let dir = TempDir::new("appearance-clamp");
    let path = dir.path().join("appearance.json");

    // Default invariants: legacy `wallpaper_colors: true` must NOT opt into dynamic palette.
    let def = AppearanceConfigFile::default();
    assert!(def.wallpaper_colors);
    assert!(!def.dynamic_palette_active);
    assert_eq!(AppearanceConfigFile::load_from(&path), def);

    // Partial/legacy JSON deserialization preserves defaults.
    fs::write(&path, br#"{"wallpaper_colors":true}"#).unwrap();
    let legacy = AppearanceConfigFile::load_from(&path);
    assert!(legacy.wallpaper_colors);
    assert!(!legacy.dynamic_palette_active);
    assert_eq!(legacy.preset, def.preset);

    // Low boundary clamping + extra key retention + 0o644 permissions.
    let (low_expect, high_expect) = (
        (6.0, 6.0, 0.65, 0.85, Some(-30.0), Some(0.50)),
        (48.0, 48.0, 1.0, 1.35, Some(30.0), Some(1.35)),
    );
    let mut low = AppearanceConfigFile {
        font_size: 5.99, mono_size: -0.0, opacity: 0.64, font_scale: 0.84,
        hue_nudge_deg: Some(-30.1), chroma_scale: Some(0.49),
        stage_ui_residence: "  ECO-on-demand ".to_string(),
        ui_gtk_renderer: "OpenGL".to_string(),
        ..AppearanceConfigFile::default()
    };
    low.extra.insert("custom_key".to_string(), serde_json::Value::String("keep".to_string()));
    low.save_to(&path).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o644);
    let l = AppearanceConfigFile::load_from(&path);
    assert_eq!((l.font_size, l.mono_size, l.opacity, l.font_scale, l.hue_nudge_deg, l.chroma_scale), low_expect);
    assert_eq!((l.stage_ui_residence.as_str(), l.ui_gtk_renderer.as_str()), ("eco_on_demand", "gl_forced"));
    assert_eq!(l.extra.get("custom_key"), Some(&serde_json::Value::String("keep".to_string())));

    // High boundary clamping + exact boundary values.
    AppearanceConfigFile {
        font_size: 48.01, mono_size: 48.0, opacity: 1.01, font_scale: 1.36,
        hue_nudge_deg: Some(30.1), chroma_scale: Some(1.36),
        ..AppearanceConfigFile::default()
    }
    .save_to(&path)
    .unwrap();
    let h = AppearanceConfigFile::load_from(&path);
    assert_eq!((h.font_size, h.mono_size, h.opacity, h.font_scale, h.hue_nudge_deg, h.chroma_scale), high_expect);

    // Non-finite floats fall back to defaults (or None for optional OKLCH nudges).
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        AppearanceConfigFile {
            font_size: bad, mono_size: bad, opacity: bad, font_scale: bad as f32,
            hue_nudge_deg: Some(bad as f32), chroma_scale: Some(bad as f32),
            stage_ui_residence: "unknown_mode".to_string(),
            ui_gtk_renderer: "unknown_renderer".to_string(),
            ..AppearanceConfigFile::default()
        }
        .save_to(&path)
        .unwrap();
        let nf = AppearanceConfigFile::load_from(&path);
        assert_eq!((nf.font_size, nf.mono_size, nf.opacity, nf.font_scale), (def.font_size, def.mono_size, def.opacity, def.font_scale));
        assert_eq!((nf.hue_nudge_deg, nf.chroma_scale), (None, None));
        assert_eq!((nf.stage_ui_residence.as_str(), nf.ui_gtk_renderer.as_str()), ("balanced_resident", "vulkan_first"));
    }

    // All residence & renderer aliases normalize deterministically.
    for (raw, expected) in [
        ("balanced_resident", "balanced_resident"), ("balanced-resident", "balanced_resident"),
        ("BALANCED", "balanced_resident"), ("  resident\t", "balanced_resident"),
        ("eco_on_demand", "eco_on_demand"), ("eco", "eco_on_demand"),
        ("ON_DEMAND", "eco_on_demand"), ("on-demand", "eco_on_demand"),
        ("ultra_low_latency", "ultra_low_latency"), ("ultra-low-latency", "ultra_low_latency"),
        ("ULTRA", "ultra_low_latency"), ("prewarm", "ultra_low_latency"),
        ("eco\u{202E}", "balanced_resident"),
    ] {
        AppearanceConfigFile { stage_ui_residence: raw.to_string(), ..AppearanceConfigFile::default() }
            .save_to(&path)
            .unwrap();
        assert_eq!(AppearanceConfigFile::load_from(&path).stage_ui_residence, expected, "residence={raw:?}");
    }
    for (raw, expected) in [
        ("vulkan_first", "vulkan_first"), ("vulkan-first", "vulkan_first"),
        ("VULKAN", "vulkan_first"), ("gl_forced", "gl_forced"),
        ("gl-forced", "gl_forced"), ("gl", "gl_forced"), ("OPENGL", "gl_forced"),
        ("auto", "auto"), (" Automatic ", "auto"), ("gl\x07", "vulkan_first"),
    ] {
        AppearanceConfigFile { ui_gtk_renderer: raw.to_string(), ..AppearanceConfigFile::default() }
            .save_to(&path)
            .unwrap();
        assert_eq!(AppearanceConfigFile::load_from(&path).ui_gtk_renderer, expected, "renderer={raw:?}");
    }
}

#[test]
fn appearance_config_sanitizes_bidi_controls_truncates_utf8_and_rejects_symlinks() {
    let dir = TempDir::new("appearance-sec");
    let path = dir.path().join("appearance.json");

    let mut dirty = String::from("Noto");
    dirty.extend(ALL_17_BIDI_CHARS);
    dirty.extend(all_65_control_chars());
    dirty.push_str(" Sans");

    // 43 * 3 bytes ('你') = 129 bytes -> truncates cleanly to 42 chars (126 bytes).
    let overlong_cjk = "你".repeat(43);
    // 33 * 4 bytes ('🦀') = 132 bytes -> truncates cleanly to 32 chars (128 bytes).
    let overlong_emoji = "🦀".repeat(33);
    let mut only_junk = String::new();
    only_junk.extend(ALL_17_BIDI_CHARS);
    only_junk.extend(all_65_control_chars());

    let cfg = AppearanceConfigFile {
        font: dirty,
        mono_font: overlong_cjk,
        icon_theme: Some(only_junk),
        ..AppearanceConfigFile::default()
    };
    cfg.save_to(&path).unwrap();
    let loaded = AppearanceConfigFile::load_from(&path);
    // NOTE: `appearance.rs:182-187` strips `\n`/`\r`/`\t` instead of collapsing whitespace to
    // spaces (fusing `"JetBrains\nMono"` into `"JetBrainsMono"`), leaves whitespace-only
    // `icon_theme` intact, and does not sanitize `preset`/`color_mode`/`eye_care`/
    // `corner_profile`/`wallpaper_seed`/`dynamic_variant`/`dynamic_seeds`/`extra`.
    assert_eq!(loaded.font, "Noto Sans");
    assert_eq!(loaded.mono_font, "你".repeat(42));
    assert_eq!(loaded.mono_font.len(), 126);
    assert_eq!(loaded.icon_theme, None);

    let emoji_cfg = AppearanceConfigFile {
        font: overlong_emoji,
        icon_theme: Some("   ".to_string()),
        ..AppearanceConfigFile::default()
    };
    emoji_cfg.save_to(&path).unwrap();
    let loaded_emoji = AppearanceConfigFile::load_from(&path);
    assert_eq!(loaded_emoji.font, "🦀".repeat(32));
    assert_eq!(loaded_emoji.font.len(), 128);
    assert_eq!(loaded_emoji.icon_theme.as_deref(), Some("   "));

    // NOTE: `appearance.rs:163-168` `load_from` does not clamp floats or strip Bidi/controls on
    // read — only `save_to` sanitizes. Tampered files pass through raw until next save.
    let raw_tampered = r#"{"opacity":0.1,"font":"Evil\u202ESans"}"#;
    fs::write(&path, raw_tampered).unwrap();
    let raw_loaded = AppearanceConfigFile::load_from(&path);
    assert_eq!(raw_loaded.opacity, 0.1);
    assert!(raw_loaded.font.contains('\u{202E}'));

    // Corrupt JSON, directory, symlink, and >256 KiB files fall back to defaults; save refuses symlink.
    fs::write(&path, b"{not valid json").unwrap();
    assert_eq!(
        AppearanceConfigFile::load_from(&path),
        AppearanceConfigFile::default()
    );
    let subdir = dir.path().join("as_dir");
    fs::create_dir(&subdir).unwrap();
    assert_eq!(
        AppearanceConfigFile::load_from(&subdir),
        AppearanceConfigFile::default()
    );

    let real_target = dir.path().join("real-appearance.json");
    let link = dir.path().join("link-appearance.json");
    AppearanceConfigFile {
        preset: "custom_link_target".to_string(),
        ..AppearanceConfigFile::default()
    }
    .save_to(&real_target)
    .unwrap();
    symlink(&real_target, &link).unwrap();
    assert_eq!(
        AppearanceConfigFile::load_from(&link),
        AppearanceConfigFile::default()
    );
    assert!(AppearanceConfigFile::default().save_to(&link).is_err());

    // Exact 256 KiB file loads; 256 KiB + 1 byte falls back to default.
    let at_cap = dir.path().join("at-cap.json");
    let over_cap = dir.path().join("over-cap.json");
    fs::write(&at_cap, padded_json_object(MAX_PREFS_BYTES)).unwrap();
    fs::write(&over_cap, padded_json_object(MAX_PREFS_BYTES + 1)).unwrap();
    assert!(AppearanceConfigFile::load_from(&at_cap).extra.contains_key("pad"));
    assert_eq!(AppearanceConfigFile::load_from(&over_cap), AppearanceConfigFile::default());
}

#[test]
fn language_config_permissions_boundaries_and_locale_sanitization() {
    let dir = TempDir::new("language");
    let path = dir.path().join("language.json");

    // Missing, corrupt, directory, symlink, and size-cap boundaries.
    assert_eq!(
        LanguageConfigFile::load_from(&path),
        LanguageConfigFile::default()
    );
    fs::write(&path, b"corrupt{").unwrap();
    assert_eq!(
        LanguageConfigFile::load_from(&path),
        LanguageConfigFile::default()
    );
    let at_cap = dir.path().join("lang-at-cap.json");
    let over_cap = dir.path().join("lang-over-cap.json");
    fs::write(&at_cap, padded_json_object(MAX_PREFS_BYTES)).unwrap();
    fs::write(&over_cap, padded_json_object(MAX_PREFS_BYTES + 1)).unwrap();
    assert_eq!(LanguageConfigFile::load_from(&at_cap).ui_language, "en_US");
    assert_eq!(LanguageConfigFile::load_from(&over_cap).ui_language, "zh_CN");

    let real = dir.path().join("real-lang.json");
    let link = dir.path().join("link-lang.json");
    LanguageConfigFile {
        ui_language: "en_US".to_string(),
        ..LanguageConfigFile::default()
    }
    .save_to(&real)
    .unwrap();
    assert_eq!(
        fs::metadata(&real).unwrap().permissions().mode() & 0o777,
        0o600
    );
    symlink(&real, &link).unwrap();
    assert_eq!(
        LanguageConfigFile::load_from(&link),
        LanguageConfigFile::default()
    );
    assert!(LanguageConfigFile::default().save_to(&link).is_err());

    // ui_language normalization.
    // NOTE: `language.rs:75` uses `self.ui_language.starts_with("en")` without trimming or exact
    // prefix checks, so `"en\u{202E}"` normalizes to `"en_US"` while `" EN_US"` / `"EN_US"`
    // fall back to `"zh_CN"`.
    for (raw, expected) in [
        ("en", "en_US"),
        ("en_GB", "en_US"),
        ("en-AU", "en_US"),
        ("en\u{202E}", "en_US"),
        ("zh_CN", "zh_CN"),
        ("fr_FR", "zh_CN"),
        ("EN_US", "zh_CN"),
        (" en_US", "zh_CN"),
        ("", "zh_CN"),
    ] {
        LanguageConfigFile {
            ui_language: raw.to_string(),
            ..LanguageConfigFile::default()
        }
        .save_to(&path)
        .unwrap();
        assert_eq!(
            LanguageConfigFile::load_from(&path).ui_language,
            expected,
            "ui_language={raw:?}"
        );
    }

    // session_locale length boundary (64 ok, 65 rejected), allowlist, Bidi(17), controls(65).
    let len_64 = "a".repeat(64);
    let len_65 = "a".repeat(65);
    for (raw, expected) in [
        ("sr_RS.UTF-8@latin", "sr_RS.UTF-8@latin"),
        (len_64.as_str(), len_64.as_str()),
        (len_65.as_str(), ""),
        ("-en_US.UTF-8", ""),
        ("en_US.UTF-8\nINJECT=1", ""),
        ("en_US.UTF-8;id", ""),
        ("en_US.UTF-8$(id)", ""),
        ("中文.UTF-8", ""),
        ("en_US\u{202E}.UTF-8", ""),
        ("en_US\x07.UTF-8", ""),
        ("en_US\u{00A0}.UTF-8", ""),
    ] {
        LanguageConfigFile {
            session_locale: raw.to_string(),
            ..LanguageConfigFile::default()
        }
        .save_to(&path)
        .unwrap();
        assert_eq!(
            LanguageConfigFile::load_from(&path).session_locale,
            expected,
            "session_locale={raw:?}"
        );
    }

    // NOTE: `language.rs:86` trims `session_locale` before checking the allowlist, so trailing
    // `\n` / Unicode whitespace is accepted instead of rejected.
    LanguageConfigFile {
        session_locale: "en_US.UTF-8\n".to_string(),
        ..LanguageConfigFile::default()
    }
    .save_to(&path)
    .unwrap();
    assert_eq!(
        LanguageConfigFile::load_from(&path).session_locale,
        "en_US.UTF-8"
    );

    // Exhaustive Bidi(17) and control(65) rejection in session_locale.
    for ch in ALL_17_BIDI_CHARS {
        LanguageConfigFile { session_locale: format!("en_US{ch}"), ..LanguageConfigFile::default() }.save_to(&path).unwrap();
        assert!(LanguageConfigFile::load_from(&path).session_locale.is_empty());
    }
    for ch in all_65_control_chars() {
        LanguageConfigFile { session_locale: format!("en{ch}US"), ..LanguageConfigFile::default() }.save_to(&path).unwrap();
        assert!(LanguageConfigFile::load_from(&path).session_locale.is_empty());
    }

    // Clock timezone fallback and UTC persistence.
    let invalid_tz = LanguageConfigFile {
        clock_sync_system_tz: false,
        clock_timezone: "../etc/passwd".to_string(),
        ..LanguageConfigFile::default()
    };
    assert_eq!(invalid_tz.effective_clock_timezone(), None);
    invalid_tz.save_to(&path).unwrap();
    let loaded_inv = LanguageConfigFile::load_from(&path);
    assert!(loaded_inv.clock_sync_system_tz);
    assert!(loaded_inv.clock_timezone.is_empty());

    if is_valid_iana_timezone("UTC") {
        let utc = LanguageConfigFile {
            clock_sync_system_tz: false,
            clock_timezone: " UTC ".to_string(),
            ..LanguageConfigFile::default()
        };
        assert_eq!(utc.effective_clock_timezone(), Some("UTC"));
        utc.save_to(&path).unwrap();
        let loaded_utc = LanguageConfigFile::load_from(&path);
        assert!(!loaded_utc.clock_sync_system_tz);
        assert_eq!(loaded_utc.clock_timezone, "UTC");

        let synced = LanguageConfigFile {
            clock_sync_system_tz: true,
            clock_timezone: "UTC".to_string(),
            ..LanguageConfigFile::default()
        };
        assert_eq!(synced.effective_clock_timezone(), None);
        synced.save_to(&path).unwrap();
        let loaded_sync = LanguageConfigFile::load_from(&path);
        assert!(loaded_sync.clock_sync_system_tz);
        assert_eq!(loaded_sync.clock_timezone, "UTC");
    }
}

#[tokio::test]
async fn iana_timezone_validation_system_queries_and_set_errors() {
    let len_64 = "a".repeat(64);
    let len_65 = "a".repeat(65);
    for invalid in [
        "", "   ", "/UTC", "UTC/", "../etc/passwd", "Asia//Shanghai", "Asia/Sha nghai",
        "Asia", "NoSuchRegion/NoSuchCity", "UTC;id", "UTC$x", "UTC\\x", "UTC:0", "UTC.zone",
        len_64.as_str(), len_65.as_str(),
    ] {
        assert!(!is_valid_iana_timezone(invalid), "expected invalid timezone: {invalid:?}");
    }

    for ch in ALL_17_BIDI_CHARS {
        assert!(!is_valid_iana_timezone(&format!("{ch}UTC")));
        assert!(!is_valid_iana_timezone(&format!("UT{ch}C")));
        assert!(!is_valid_iana_timezone(&format!("UTC{ch}")));
    }
    for ch in all_65_control_chars() {
        assert!(!is_valid_iana_timezone(&format!("{ch}UTC")));
        assert!(!is_valid_iana_timezone(&format!("UT{ch}C")));
        assert!(!is_valid_iana_timezone(&format!("UTC{ch}")));
    }
    for ws in ALL_18_NON_ASCII_WHITESPACE {
        assert!(!is_valid_iana_timezone(&ws.to_string()));
        assert!(!is_valid_iana_timezone(&format!("Asia{ws}Shanghai")));
    }

    if is_valid_iana_timezone("UTC") {
        assert!(is_valid_iana_timezone(" UTC "));
        // NOTE: `timezone.rs:24-27` rejects `is_control()` before `trim()`, but does NOT reject
        // leading/trailing non-ASCII Unicode whitespace before `trim()`.
        assert!(is_valid_iana_timezone("\u{00A0}UTC"));
        assert!(list_available_timezones().iter().any(|z| z == "UTC"));
    }

    let sys_tz = read_system_timezone();
    assert!(!sys_tz.is_empty());
    let zones = list_available_timezones();
    assert!(zones.len() <= 1024 + 11);
    let mut sorted_dedup = zones.clone();
    sorted_dedup.sort();
    sorted_dedup.dedup();
    assert_eq!(zones, sorted_dedup);
    assert!(zones.iter().all(|z| is_valid_iana_timezone(z)));

    // NOTE: Two prod bugs in `timezone.rs:117-121`:
    // 1. `set_system_timezone` calls `tz.trim()` BEFORE `is_valid_iana_timezone`, bypassing the
    //    pre-trim `is_control()` guard for inputs like `"UTC\n"` (not invoked here to avoid
    //    touching live `systemd-timedated` D-Bus).
    // 2. The Validation error echoes raw `clean` without stripping Bidi/control chars or capping
    //    length (unlike `default_apps.rs:129`).
    for bad in ["../UTC", "", len_65.as_str(), "/UTC", "UTC/", "Asia//Shanghai"] {
        let err = set_system_timezone(bad).await.expect_err("must reject");
        assert!(matches!(err, SystemOpsError::Validation(_)));
    }
    let bidi_err = set_system_timezone("\u{202E}evil")
        .await
        .expect_err("must reject bidi tz");
    assert!(matches!(bidi_err, SystemOpsError::Validation(msg) if msg.contains('\u{202E}')));
}
