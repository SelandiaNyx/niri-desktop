//! Unit tests for Domain 1 (`appearance`) sub-tab metadata, WCAG contrast badges,
//! single-language copy auditing, and greeter wallpaper resolution helpers.
//!
//! - **What this file owns**: Pure, display-free unit tests executed under `cargo test --lib`.
//! - **Does NOT own**: Production UI builders or GTK display-dependent widget tests.

use std::collections::HashSet;

use niridesk_design::{
    ColorMode, EyeCareMode, UiLocale as DesignLocale, find_preset, tr,
    validate_single_language_copy,
};
use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperStateFile;

use super::sync_hooks::compact_theme_badge_label;
use super::{format_wcag_contrast_badge, identity_account, subtab_labels, themes_presets};

#[test]
fn subtab_labels_and_geometry_badge_and_clock_preview_pass_single_language() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => DesignLocale::ZhCn,
            UiLocale::EnUs => DesignLocale::EnUs,
        };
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

    let clk_zh = identity_account::format_live_clock_preview("Asia/Shanghai", UiLocale::ZhCn);
    let clk_en = identity_account::format_live_clock_preview("UTC", UiLocale::EnUs);
    assert!(!clk_zh.trim().is_empty());
    assert!(!clk_en.trim().is_empty());
}

#[test]
fn appearance_all_subtabs_ui_copy_passes_strict_single_language_audit() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => DesignLocale::ZhCn,
            UiLocale::EnUs => DesignLocale::EnUs,
        };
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
    use std::time::{SystemTime, UNIX_EPOCH};

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = std::env::temp_dir().join(format!(
        "niridesk-greeter-wp-test-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(tmp.join("workshop/123")).unwrap();

    let direct_png = tmp.join("backdrop.png");
    std::fs::write(&direct_png, b"png").unwrap();
    let preview_jpg = tmp.join("workshop/123/preview.jpg");
    std::fs::write(&preview_jpg, b"jpg").unwrap();
    let video_mp4 = tmp.join("workshop/123/scene.mp4");
    std::fs::write(&video_mp4, b"mp4").unwrap();
    std::fs::write(
        tmp.join("workshop/123/project.json"),
        r#"{"title":"Test","type":"video","file":"scene.mp4","preview":"preview.jpg"}"#,
    )
    .unwrap();

    let st_direct = WallpaperStateFile {
        selection: Some(niridesk_sys::WallpaperSelectionEntry {
            path: direct_png.display().to_string(),
            mode: "static".into(),
            fallback: None,
        }),
        ..Default::default()
    };
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_direct, &[]),
        Some(direct_png)
    );

    let st_workshop = WallpaperStateFile {
        selection: Some(niridesk_sys::WallpaperSelectionEntry {
            path: tmp.join("workshop/123").display().to_string(),
            mode: "video".into(),
            fallback: None,
        }),
        ..Default::default()
    };
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_workshop, &[]),
        Some(preview_jpg.clone())
    );

    let st_video_with_fb = WallpaperStateFile {
        selection: Some(niridesk_sys::WallpaperSelectionEntry {
            path: video_mp4.display().to_string(),
            mode: "video".into(),
            fallback: Some(preview_jpg.display().to_string()),
        }),
        ..Default::default()
    };
    assert_eq!(
        identity_account::resolve_active_greeter_wallpaper_image(&st_video_with_fb, &[]),
        Some(preview_jpg)
    );

    let _ = std::fs::remove_dir_all(&tmp);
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
fn format_wcag_contrast_badge_thresholds_and_nan_fallback() {
    assert_eq!(
        format_wcag_contrast_badge(7.0, UiLocale::EnUs),
        "WCAG AAA 7.0:1"
    );
    assert_eq!(
        format_wcag_contrast_badge(6.99, UiLocale::EnUs),
        "WCAG AA 7.0:1"
    );
    assert_eq!(
        format_wcag_contrast_badge(4.5, UiLocale::ZhCn),
        "WCAG AA 4.5:1"
    );
    assert_eq!(
        format_wcag_contrast_badge(4.49, UiLocale::ZhCn),
        "对比度偏低 4.5:1"
    );
    assert!(
        format_wcag_contrast_badge(f64::NAN, UiLocale::EnUs).starts_with("Low Contrast ")
    );
    assert!(format_wcag_contrast_badge(f64::NAN, UiLocale::ZhCn).starts_with("对比度偏低 "));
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
