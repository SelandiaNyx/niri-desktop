//! Display-free unit tests for `shell_layout` helpers, opacity policy, path resolution,
//! and strict single-language `zh_CN` / `en_US` copy hygiene.

use std::path::Path;

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::{DockEdge, RailStyle, UiLocale};
use niridesk_sys::{AppearanceConfigFile, LanguageConfigFile, UserDesktopState};

use super::helpers::{
    desktop_settings_path, format_layout_summary, frosted_badge_label, is_frosted_opacity,
    niri_anim_error_message, niri_anim_result_message, rail_style_tooltip,
    resolve_frosted_opacity_override,
};
use crate::runtime::ActiveThemeConfig;

fn sample_theme_cfg(locale: UiLocale) -> ActiveThemeConfig {
    let mut cfg = ActiveThemeConfig::from_files(
        &UserDesktopState::default(),
        &AppearanceConfigFile::default(),
        &LanguageConfigFile::default(),
        1.0,
    );
    cfg.locale = locale;
    cfg
}

#[test]
fn format_layout_summary_formats_both_locales_and_flags() {
    let mut zh = sample_theme_cfg(UiLocale::ZhCn);
    zh.rail_style = RailStyle::FloatingIslands;
    zh.rail_edge = DockEdge::Left;
    zh.rail_show_telemetry = true;
    zh.reduced_motion = false;
    zh.opacity_override = Some(0.92);
    let zh_txt = format_layout_summary(&zh);
    assert!(zh_txt.contains("遥测岛：显示"));
    assert!(zh_txt.contains("动画：标准"));
    assert!(zh_txt.contains("不透明度：92%"));
    assert!(zh_txt.contains(zh.rail_style.label(UiLocale::ZhCn)));
    assert!(zh_txt.contains(zh.rail_edge.label(UiLocale::ZhCn)));
    assert!(zh_txt.contains(zh.resolved.corner_profile.label(UiLocale::ZhCn)));

    let mut en = sample_theme_cfg(UiLocale::EnUs);
    en.rail_style = RailStyle::UnifiedSpine;
    en.rail_edge = DockEdge::Top;
    en.rail_show_telemetry = false;
    en.reduced_motion = true;
    en.opacity_override = Some(1.0);
    let en_txt = format_layout_summary(&en);
    assert!(en_txt.contains("Telemetry: Hidden"));
    assert!(en_txt.contains("Motion: Reduced"));
    assert!(en_txt.contains("Opacity: 100%"));
    assert!(en_txt.contains(en.rail_style.label(UiLocale::EnUs)));
    assert!(en_txt.contains(en.rail_edge.label(UiLocale::EnUs)));
    assert!(en_txt.contains(en.resolved.corner_profile.label(UiLocale::EnUs)));
}

#[test]
fn is_frosted_opacity_respects_override_and_threshold() {
    let mut cfg = sample_theme_cfg(UiLocale::EnUs);
    cfg.resolved.elevation.studio_opacity = 0.94;
    cfg.opacity_override = None;
    assert!(is_frosted_opacity(&cfg));

    cfg.resolved.elevation.studio_opacity = 0.99;
    assert!(!is_frosted_opacity(&cfg));

    cfg.opacity_override = Some(0.95);
    assert!(is_frosted_opacity(&cfg));

    cfg.resolved.elevation.studio_opacity = 0.85;
    cfg.opacity_override = Some(1.0);
    assert!(!is_frosted_opacity(&cfg));
}

#[test]
fn resolve_frosted_opacity_override_handles_opaque_and_translucent_presets() {
    assert_eq!(
        resolve_frosted_opacity_override("niridesk_architectural", false),
        Some(1.0)
    );
    assert_eq!(
        resolve_frosted_opacity_override("niridesk_architectural", true),
        None
    );
    assert_eq!(
        resolve_frosted_opacity_override("editorial_monograph", true),
        Some(0.92)
    );
    assert_eq!(
        resolve_frosted_opacity_override("editorial_monograph", false),
        Some(1.0)
    );
    assert_eq!(
        resolve_frosted_opacity_override("nonexistent_preset_id", true),
        None
    );
}

#[test]
fn desktop_settings_path_resolves_parent_and_bare_filename() {
    assert_eq!(
        desktop_settings_path(Path::new("/home/user/.config/niri/config.kdl")),
        Path::new("/home/user/.config/niri/conf/desktop-settings.kdl")
    );
    assert_eq!(
        desktop_settings_path(Path::new("config.kdl")),
        Path::new("conf/desktop-settings.kdl")
    );
}

#[test]
fn niri_anim_messages_and_badge_labels_match_locale() {
    assert_eq!(frosted_badge_label(UiLocale::ZhCn, true), "毛玻璃已开启");
    assert_eq!(frosted_badge_label(UiLocale::ZhCn, false), "纯净不透明");
    assert_eq!(frosted_badge_label(UiLocale::EnUs, true), "Frosted Active");
    assert_eq!(frosted_badge_label(UiLocale::EnUs, false), "Solid Opaque");

    assert_eq!(
        niri_anim_error_message(UiLocale::ZhCn, &"io error"),
        "更新 Niri 动画配置失败：io error"
    );
    assert_eq!(
        niri_anim_error_message(UiLocale::EnUs, &"io error"),
        "Failed updating Niri animations: io error"
    );
}

#[test]
fn shell_layout_copy_and_tooltips_pass_single_language_audit() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => DesignLocale::ZhCn,
            UiLocale::EnUs => DesignLocale::EnUs,
        };
        let summary = format_layout_summary(&sample_theme_cfg(loc));
        assert_eq!(validate_single_language_copy(d_loc, &summary), Ok(()));

        for style in RailStyle::ALL {
            let tip = rail_style_tooltip(style, loc);
            assert_eq!(validate_single_language_copy(d_loc, tip), Ok(()));
        }
        for flag in [true, false] {
            assert_eq!(
                validate_single_language_copy(d_loc, frosted_badge_label(loc, flag)),
                Ok(())
            );
            assert_eq!(
                validate_single_language_copy(d_loc, niri_anim_result_message(loc, flag)),
                Ok(())
            );
        }
    }
}
