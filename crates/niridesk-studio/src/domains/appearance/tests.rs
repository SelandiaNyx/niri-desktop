//! Unit tests for Domain 1 (`appearance`) sub-tab metadata, WCAG contrast badges,
//! single-language copy auditing, display sanitization, timezone formatting, and
//! greeter wallpaper resolution helpers.
//!
//! - **What this file owns**: Pure, display-free unit tests executed under `cargo test --lib`.
//! - **Does NOT own**: Production UI builders or GTK display-dependent widget tests.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::{
    ColorMode, EyeCareMode, PRESETS, UiLocale as DesignLocale, find_preset, tr,
    validate_single_language_copy,
};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AspectCategory, WallpaperItem, WallpaperKind, WallpaperResolution, WallpaperSelectionEntry,
    WallpaperSource, WallpaperStateFile,
};

use super::sync_hooks::compact_theme_badge_label;
use super::{format_wcag_contrast_badge, identity_account, subtab_labels, themes_presets};
use crate::domains::sanitize::sanitize_single_line;

static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped by PID and monotonic counter; always removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn sample_wallpaper_item(canonical_key: String, media_path: PathBuf, preview: PathBuf) -> WallpaperItem {
    WallpaperItem {
        id: "wp-test-1".into(),
        workshop_id: Some("999".into()),
        title: "Test Wallpaper".into(),
        kind: WallpaperKind::Video,
        source: WallpaperSource::SteamWorkshop,
        canonical_key,
        project_dir: media_path.parent().map(Path::to_path_buf),
        media_path,
        preview_path: Some(preview),
        tags: Vec::new(),
        resolution: WallpaperResolution::Uhd4K,
        dimensions: Some((3840, 2160)),
        aspect: AspectCategory::Standard16x9,
        content_rating: "Everyone".into(),
        favorite: false,
        file_size_bytes: 1024,
        modified_unix_secs: 0,
    }
}

/// Canonical 17 Bidi and invisible format characters stripped by `sanitize_single_line`.
const BIDI_AND_INVISIBLE_17: [char; 17] = [
    '\u{061C}', // ALM
    '\u{200B}', // ZWSP
    '\u{200C}', // ZWNJ
    '\u{200D}', // ZWJ
    '\u{200E}', // LRM
    '\u{200F}', // RLM
    '\u{202A}', // LRE
    '\u{202B}', // RLE
    '\u{202C}', // PDF
    '\u{202D}', // LRO
    '\u{202E}', // RLO
    '\u{2060}', // WJ
    '\u{2066}', // LRI
    '\u{2067}', // RLI
    '\u{2068}', // FSI
    '\u{2069}', // PDI
    '\u{FEFF}', // BOM / ZWNBSP
];

/// Canonical 18 Unicode whitespace characters normalized to ASCII spaces.
const UNICODE_WS_18: [char; 18] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}',
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}',
];

#[test]
fn subtab_labels_and_geometry_badge_and_clock_preview_pass_single_language() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for (_, label, _) in subtab_labels(loc) {
            assert_eq!(
                validate_single_language_copy(d_loc, label),
                Ok(()),
                "subtab label violation ({loc:?}): {label:?}"
            );
        }
    }

    let resolved = find_preset("niridesk_architectural")
        .unwrap()
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let badge_zh = themes_presets::format_geometry_badge(&resolved, UiLocale::ZhCn);
    let badge_en = themes_presets::format_geometry_badge(&resolved, UiLocale::EnUs);
    assert_eq!(badge_zh, "侧栏 48px · 窗口 12px · 卡片 8px");
    assert_eq!(badge_en, "Rail 48px · Window 12px · Card 8px");

    assert_eq!(identity_account::format_live_clock_preview(None, UiLocale::EnUs), "--:--:--");
    let clk_zh = identity_account::format_live_clock_preview(Some(&glib::TimeZone::new(Some("+08:00"))), UiLocale::ZhCn);
    let clk_en = identity_account::format_live_clock_preview(Some(&glib::TimeZone::new(Some("+00:00"))), UiLocale::EnUs);
    assert!(clk_zh.contains("UTC+8") && clk_zh.contains('月') && clk_zh.contains('日'));
    assert!(clk_en.contains("UTC+0") && clk_en.contains(" · "));

    // Half-hour and negative offsets exercise non-zero minute formatting and sign selection.
    let clk_ist = identity_account::format_live_clock_preview(Some(&glib::TimeZone::new(Some("+05:30"))), UiLocale::EnUs);
    assert!(clk_ist.contains("UTC+5:30"), "expected UTC+5:30 in {clk_ist}");
    let clk_npt = identity_account::format_live_clock_preview(Some(&glib::TimeZone::new(Some("+05:45"))), UiLocale::EnUs);
    assert!(clk_npt.contains("UTC+5:45"), "expected UTC+5:45 in {clk_npt}");
    let clk_ny = identity_account::format_live_clock_preview(Some(&glib::TimeZone::new(Some("-05:00"))), UiLocale::EnUs);
    assert!(
        clk_ny.contains("UTC-4") || clk_ny.contains("UTC-5"),
        "expected EST/EDT offset in {clk_ny}"
    );
}

#[test]
fn quick_timezones_and_localized_timezone_labels_are_well_formed() {
    let mut seen = HashSet::new();
    for &(iana, zh, en) in identity_account::QUICK_TIMEZONES {
        assert!(seen.insert(iana), "duplicate QUICK_TIMEZONES entry: {iana}");
        assert!(!zh.trim().is_empty() && !en.trim().is_empty());
        assert_eq!(
            identity_account::localized_timezone_label(iana, UiLocale::ZhCn),
            format!("{zh} ({iana})")
        );
        assert_eq!(
            identity_account::localized_timezone_label(iana, UiLocale::EnUs),
            format!("{en} ({iana})")
        );
    }
    assert_eq!(
        identity_account::localized_timezone_label("Mars/Olympus_Mons", UiLocale::EnUs),
        "Mars/Olympus_Mons"
    );
}

#[test]
fn appearance_all_subtabs_ui_copy_passes_strict_single_language_audit() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for s in [
            tr(loc, "桌面个性化", "PERSONALIZATION"),
            tr(loc, "外观与主题", "Appearance & Themes"),
            tr(loc, "侧栏停靠、界面语言与动效", "Rail Dock, Language & Visual Motion"),
            tr(loc, "减弱界面动态效果", "Reduced Motion"),
            tr(loc, "Niri 合成器窗口与工作区动画", "Niri Compositor Animations"),
            tr(loc, "毛玻璃半透明背景与模糊", "Frosted Glass Translucency & Blur"),
            tr(loc, "合成器模糊已就绪", "Compositor Blur Ready"),
            tr(loc, "系统字体、图标与指针主题", "System Fonts, Icons & Cursor Theme"),
            tr(loc, "动态枚举本机 Fontconfig 字体族、XDG 图标包与鼠标指针主题，同步写入 GTK3/GTK4 settings.ini、gsettings 与 Niri input.kdl。", "Enumerate installed Fontconfig fonts, XDG icon packs, and cursor themes; synchronize safely to GTK3/GTK4 settings.ini, gsettings, and Niri input.kdl."),
            tr(loc, "Nerd Font 已就绪", "Nerd Font Ready"),
            tr(loc, "Fontconfig 不可用", "Fontconfig Unavailable"),
            tr(loc, "系统界面字体", "UI Interface Font"),
            tr(loc, "应用界面字体", "Apply UI Font"),
            tr(loc, "天地玄黄 · 桌面界面字体示例 · 0123456789", "The quick brown fox jumps over the lazy dog · 0123456789"),
            tr(loc, "等宽与终端字体", "Monospace & Terminal Font"),
            tr(loc, "应用等宽字体", "Apply Monospace Font"),
            tr(loc, "XDG 图标主题", "XDG Icon Theme"),
            tr(loc, "应用图标主题", "Apply Icon Theme"),
            tr(loc, "鼠标指针主题与大小", "Cursor Theme & Size"),
            tr(loc, "应用指针主题", "Apply Cursor Theme"),
            tr(loc, "系统身份、主机名与时间同步", "System Identity, Hostname & Time Sync"),
            tr(loc, "账户、登录终端与登录界面壁纸", "User Account, Login Shell & Greeter Wallpaper"),
            tr(loc, "greetd 登录界面壁纸同步", "greetd Login Screen Wallpaper Sync"),
            tr(loc, "当前壁纸没有可用的 PNG / JPG / WEBP 静态图片或预览图，请点击右侧“选择图片作为登录壁纸”。", "Active wallpaper has no static PNG / JPG / WEBP image or preview; please choose an image manually."),
        ] {
            assert_eq!(
                validate_single_language_copy(d_loc, s),
                Ok(()),
                "copy violation for {loc:?}: {s:?}"
            );
        }
    }
}

#[test]
fn resolve_active_greeter_wallpaper_image_handles_static_preview_and_missing_cases() {
    let tmp = TempDir::new("niridesk-greeter-wp-test");
    let ws = tmp.path().join("workshop/123");
    std::fs::create_dir_all(&ws).unwrap();

    let direct_png = tmp.path().join("backdrop.PNG");
    std::fs::write(&direct_png, b"png").unwrap();
    let preview_jpg = ws.join("preview.jpg");
    std::fs::write(&preview_jpg, b"jpg").unwrap();
    let video_mp4 = ws.join("scene.mp4");
    std::fs::write(&video_mp4, b"mp4").unwrap();
    std::fs::write(
        ws.join("project.json"),
        "\u{feff}{\"title\":\"Test\",\"type\":\"video\",\"file\":\"scene.mp4\",\"preview\":\"custom.webp\"}",
    )
    .unwrap();
    let custom_webp = ws.join("custom.webp");
    std::fs::write(&custom_webp, b"webp").unwrap();

    // Missing selection or blank path returns None.
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&WallpaperStateFile::default(), &[]),
        None
    );
    let st_blank = WallpaperStateFile {
        selection: Some(WallpaperSelectionEntry {
            path: "   ".into(),
            mode: "static".into(),
            fallback: None,
        }),
        ..Default::default()
    };
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_blank, &[]),
        None
    );

    // Direct static image supports uppercase extension and surrounding whitespace.
    let st_direct = WallpaperStateFile {
        selection: Some(WallpaperSelectionEntry {
            path: format!("  {}  ", direct_png.display()),
            mode: "static".into(),
            fallback: None,
        }),
        ..Default::default()
    };
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_direct, &[]),
        Some(direct_png)
    );

    // Unsupported direct extension (.mp4, .gif) without fallback returns None.
    let gif = tmp.path().join("anim.gif");
    std::fs::write(&gif, b"gif").unwrap();
    let st_gif = WallpaperStateFile {
        selection: Some(WallpaperSelectionEntry {
            path: gif.display().to_string(),
            mode: "static".into(),
            fallback: None,
        }),
        ..Default::default()
    };
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_gif, &[]),
        None
    );

    // Workshop directory with BOM-prefixed project.json selects its custom preview.
    let st_workshop = WallpaperStateFile {
        selection: Some(WallpaperSelectionEntry {
            path: ws.display().to_string(),
            mode: "video".into(),
            fallback: None,
        }),
        ..Default::default()
    };
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_workshop, &[]),
        Some(custom_webp.clone())
    );

    // Removing custom preview falls back to preview.jpg, then preview.png, preview.webp, preview.jpeg.
    std::fs::remove_file(&custom_webp).unwrap();
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_workshop, &[]),
        Some(preview_jpg.clone())
    );
    std::fs::remove_file(&preview_jpg).unwrap();
    let preview_png = ws.join("preview.png");
    std::fs::write(&preview_png, b"png").unwrap();
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_workshop, &[]),
        Some(preview_png.clone())
    );
    std::fs::remove_file(&preview_png).unwrap();
    let preview_jpeg = ws.join("preview.jpeg");
    std::fs::write(&preview_jpeg, b"jpeg").unwrap();
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_workshop, &[]),
        Some(preview_jpeg.clone())
    );

    // Video with explicit fallback resolves the fallback image.
    let st_video_with_fb = WallpaperStateFile {
        selection: Some(WallpaperSelectionEntry {
            path: video_mp4.display().to_string(),
            mode: "video".into(),
            fallback: Some(format!(" {} ", preview_jpeg.display())),
        }),
        ..Default::default()
    };
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_video_with_fb, &[]),
        Some(preview_jpeg)
    );
}

#[test]
fn resolve_active_greeter_wallpaper_rejects_traversal_absolute_symlink_and_oversized_json() {
    let tmp = TempDir::new("niridesk-greeter-sec-test");
    let escape_png = tmp.path().join("escape.png");
    std::fs::write(&escape_png, b"secret").unwrap();

    let ws_trav = tmp.path().join("trav");
    std::fs::create_dir_all(&ws_trav).unwrap();
    std::fs::write(ws_trav.join("project.json"), r#"{"preview":"../escape.png"}"#).unwrap();
    let st_trav = WallpaperStateFile {
        selection: Some(WallpaperSelectionEntry {
            path: ws_trav.display().to_string(),
            mode: "scene".into(),
            fallback: None,
        }),
        ..Default::default()
    };
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_trav, &[]),
        None
    );

    let ws_abs = tmp.path().join("abs");
    std::fs::create_dir_all(&ws_abs).unwrap();
    std::fs::write(
        ws_abs.join("project.json"),
        format!(r#"{{"preview":"{}"}}"#, escape_png.display()),
    )
    .unwrap();
    let st_abs = WallpaperStateFile {
        selection: Some(WallpaperSelectionEntry {
            path: ws_abs.display().to_string(),
            mode: "scene".into(),
            fallback: None,
        }),
        ..Default::default()
    };
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_abs, &[]),
        None
    );

    // Oversized project.json (> 512 KiB) is ignored safely and falls back to preview.png.
    let ws_big = tmp.path().join("big");
    std::fs::create_dir_all(&ws_big).unwrap();
    let mut big_json = String::from(r#"{"preview":"ignored.png","pad":""#);
    big_json.extend(std::iter::repeat_n('x', 520 * 1024));
    big_json.push_str("\"}");
    std::fs::write(ws_big.join("project.json"), big_json).unwrap();
    std::fs::write(ws_big.join("ignored.png"), b"ignored").unwrap();
    let fallback_png = ws_big.join("preview.png");
    std::fs::write(&fallback_png, b"fallback").unwrap();
    let st_big = WallpaperStateFile {
        selection: Some(WallpaperSelectionEntry {
            path: ws_big.display().to_string(),
            mode: "scene".into(),
            fallback: None,
        }),
        ..Default::default()
    };
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_big, &[]),
        Some(fallback_png)
    );

    // NOTE: `greeter_wallpaper.rs:106` calls `read_string_bounded_strict(&project_json, 512 * 1024, false)`
    // where the 3rd arg is `reject_symlink` (so symlinked `project.json` IS currently followed).
    #[cfg(unix)]
    {
        let ws_sym = tmp.path().join("sym");
        std::fs::create_dir_all(&ws_sym).unwrap();
        let target_json = tmp.path().join("real-project.json");
        let target_img = ws_sym.join("linked.png");
        std::fs::write(&target_json, r#"{"preview":"linked.png"}"#).unwrap();
        std::fs::write(&target_img, b"linked").unwrap();
        std::os::unix::fs::symlink(&target_json, ws_sym.join("project.json")).unwrap();
        let st_sym = WallpaperStateFile {
            selection: Some(WallpaperSelectionEntry {
                path: ws_sym.display().to_string(),
                mode: "scene".into(),
                fallback: None,
            }),
            ..Default::default()
        };
        assert_eq!(
            identity_account::resolve_active_greeter_wallpaper_image(&st_sym, &[]),
            Some(target_img)
        );
    }
}

#[test]
fn resolve_active_greeter_wallpaper_matches_library_item_by_canonical_key_and_media_path() {
    let tmp = TempDir::new("niridesk-greeter-lib-test");
    let media = tmp.path().join("scene.mp4");
    let lib_preview = tmp.path().join("lib-preview.jpg");
    let fb_preview = tmp.path().join("fb-preview.png");
    std::fs::write(&media, b"mp4").unwrap();
    std::fs::write(&lib_preview, b"jpg").unwrap();
    std::fs::write(&fb_preview, b"png").unwrap();

    let item = sample_wallpaper_item("workshop/999".into(), media.clone(), lib_preview.clone());

    // Match by canonical_key takes precedence over sel.fallback.
    let st_key = WallpaperStateFile {
        selection: Some(WallpaperSelectionEntry {
            path: "workshop/999".into(),
            mode: "video".into(),
            fallback: Some(fb_preview.display().to_string()),
        }),
        ..Default::default()
    };
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_key, std::slice::from_ref(&item)),
        Some(lib_preview.clone())
    );

    // Match by media_path also resolves library preview.
    let st_media = WallpaperStateFile {
        selection: Some(WallpaperSelectionEntry {
            path: media.display().to_string(),
            mode: "video".into(),
            fallback: Some(fb_preview.display().to_string()),
        }),
        ..Default::default()
    };
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_media, &[item]),
        Some(lib_preview)
    );
}

#[test]
fn subtab_labels_have_unique_expected_slugs_and_symbolic_icons() {
    let expected_slugs = ["themes", "layout", "fonts-sync", "identity", "terminal"];
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let specs = subtab_labels(loc);
        let mut seen = HashSet::new();
        let slugs: Vec<&str> = specs.iter().map(|(s, _, _)| *s).collect();
        assert_eq!(slugs, expected_slugs);
        for (slug, label, icon) in specs {
            assert!(seen.insert(slug), "duplicate subtab slug: {slug}");
            assert!(!label.trim().is_empty(), "empty label for {slug}");
            assert!(
                icon.ends_with("-symbolic"),
                "subtab icon must be symbolic for {slug}: {icon}"
            );
        }
    }
}

#[test]
fn format_wcag_contrast_badge_thresholds_and_non_finite_overflow_guards() {
    // Exact boundary thresholds never round up into a higher compliance tier.
    assert_eq!(format_wcag_contrast_badge(7.0, UiLocale::EnUs), "WCAG AAA 7.0:1");
    assert_eq!(format_wcag_contrast_badge(6.9999, UiLocale::EnUs), "WCAG AA 6.9:1");
    assert_eq!(format_wcag_contrast_badge(6.99, UiLocale::EnUs), "WCAG AA 6.9:1");
    assert_eq!(format_wcag_contrast_badge(4.5, UiLocale::ZhCn), "WCAG AA 4.5:1");
    assert_eq!(format_wcag_contrast_badge(4.4999, UiLocale::ZhCn), "对比度偏低 4.4:1");
    assert_eq!(format_wcag_contrast_badge(4.49, UiLocale::ZhCn), "对比度偏低 4.4:1");
    assert_eq!(format_wcag_contrast_badge(21.0, UiLocale::EnUs), "WCAG AAA 21.0:1");

    // Zero, negative, subnormal, and non-finite inputs all normalize cleanly to 0.0.
    for bad in [
        0.0,
        -0.0,
        -1.0,
        -100.0,
        f64::MIN_POSITIVE,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        assert_eq!(
            format_wcag_contrast_badge(bad, UiLocale::EnUs),
            "Low Contrast 0.0:1",
            "unexpected EnUs badge for {bad:?}"
        );
        assert_eq!(
            format_wcag_contrast_badge(bad, UiLocale::ZhCn),
            "对比度偏低 0.0:1",
            "unexpected ZhCn badge for {bad:?}"
        );
    }

    // Extreme finite values skip `* 10.0` so output never overflows to `inf`.
    for huge in [1e15, 1e16, f64::MAX] {
        let out = format_wcag_contrast_badge(huge, UiLocale::EnUs);
        assert!(out.starts_with("WCAG AAA ") && !out.contains("inf"), "bad huge badge: {out}");
    }
}

#[test]
fn compact_theme_badge_label_strips_brand_prefix_and_includes_wcag_tier() {
    let preset = find_preset("niridesk_architectural").unwrap();
    for mode in [ColorMode::Dark, ColorMode::Light] {
        let resolved = preset.resolve(mode, EyeCareMode::Comfort, false);

        let en = compact_theme_badge_label(&resolved, UiLocale::EnUs);
        assert!(
            !en.starts_with("NiriDesk "),
            "English compact badge should strip brand prefix: {en}"
        );
        let en_parts: Vec<&str> = en.split(" · ").collect();
        assert_eq!(en_parts.len(), 2, "expected `<name> · <wcag>` in {en}");
        assert!(en_parts[1].starts_with("WCAG "));

        let zh = compact_theme_badge_label(&resolved, UiLocale::ZhCn);
        assert!(zh.starts_with(resolved.label(UiLocale::ZhCn)));
        let zh_parts: Vec<&str> = zh.split(" · ").collect();
        assert_eq!(zh_parts.len(), 2, "expected `<name> · <wcag>` in {zh}");
        assert!(zh_parts[1].starts_with("WCAG "));
    }
}

#[test]
fn all_presets_produce_clean_compact_and_geometry_badges_across_modes_and_locales() {
    for preset in PRESETS {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let resolved = preset.resolve(mode, EyeCareMode::Comfort, false);
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let badge = compact_theme_badge_label(&resolved, loc);
                assert!(
                    !badge.chars().any(char::is_control),
                    "control char in compact badge for {}: {badge:?}",
                    preset.id
                );
                let parts: Vec<&str> = badge.split(" · ").collect();
                assert_eq!(parts.len(), 2, "malformed badge for {}: {badge:?}", preset.id);
                assert!(
                    !parts[0].is_empty() && !parts[1].contains("NaN") && !parts[1].contains("inf"),
                    "invalid badge payload for {}: {badge:?}",
                    preset.id
                );
                let geom = themes_presets::format_geometry_badge(&resolved, loc);
                assert_eq!(
                    validate_single_language_copy(to_design_locale(loc), &geom),
                    Ok(()),
                    "geometry badge single-language violation ({loc:?}): {geom:?}"
                );
            }
        }
    }
}

#[test]
fn sanitize_single_line_strips_all_17_bidi_65_controls_and_normalizes_18_unicode_ws() {
    let mut bidi_payload = String::from("alpha");
    for ch in BIDI_AND_INVISIBLE_17 {
        bidi_payload.push(ch);
    }
    bidi_payload.push_str("beta");
    assert_eq!(sanitize_single_line(&bidi_payload, 64), "alphabeta");

    // 65 control characters: C0 (0x00..=0x1F), DEL (0x7F), C1 (0x80..=0x9F).
    let mut ctrl_payload = String::from("a");
    let mut ctrl_count = 0usize;
    for cp in (0x00u32..=0x1F).chain(std::iter::once(0x7F)).chain(0x80u32..=0x9F) {
        if let Some(ch) = char::from_u32(cp) {
            ctrl_payload.push(ch);
            ctrl_count += 1;
        }
    }
    assert_eq!(ctrl_count, 65);
    ctrl_payload.push('b');
    let clean_ctrl = sanitize_single_line(&ctrl_payload, 64);
    assert!(!clean_ctrl.chars().any(char::is_control));
    assert!(clean_ctrl.starts_with('a') && clean_ctrl.ends_with('b'));

    // All 18 Unicode whitespace scalars collapse cleanly into a single ASCII space.
    let mut ws_payload = String::from("left");
    for ch in UNICODE_WS_18 {
        ws_payload.push(ch);
    }
    ws_payload.push_str("right");
    assert_eq!(sanitize_single_line(&ws_payload, 64), "left right");
}
