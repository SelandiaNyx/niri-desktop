//! Unit tests for `theme_packs_schedule` copy purity, finite clamping, and name sanitization.

use niridesk_design::{
    DayNightSchedule, UiLocale as DesignLocale, tr, validate_single_language_copy,
};
use niridesk_ipc::UiLocale;

use super::helpers::{
    clamp_finite, compute_fixed_clock_minutes, format_schedule_preview, sanitize_pack_display_name,
};

#[test]
fn theme_packs_and_schedule_ui_copy_passes_strict_single_language_audit() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => DesignLocale::ZhCn,
            UiLocale::EnUs => DesignLocale::EnUs,
        };
        for s in [
            tr(loc, "便携主题包与昼夜自动极性", "Theme Packs & Day/Night Schedule"),
            tr(loc, "快速保存主题包", "Quick Save"),
            tr(loc, "导出主题包", "Export .ndtheme"),
            tr(loc, "导入主题包", "Import .ndtheme"),
            tr(
                loc,
                "导入前自动保存当前外观快照，并严格拒绝符号链接、超大文件与非法色值。",
                "Imports save a rollback snapshot first and strictly reject symlinks, oversized files, and invalid colors.",
            ),
            tr(loc, "本地昼夜自动极性计划", "Local Day/Night Polarity Schedule"),
            tr(loc, "立即按计划应用", "Apply Now"),
            tr(loc, "定时切换", "Fixed Clock"),
            tr(loc, "太阳高度角", "Solar Latitude (NOAA)"),
            tr(loc, "本地纬度（度）", "Latitude (deg)"),
            tr(
                loc,
                "纯本地天文公式估算日出日落，无网络请求。",
                "Pure local sunrise/sunset math with zero network or GPS calls.",
            ),
            tr(loc, "极昼区间：建议保持浅色模式", "Polar day: Light polarity active"),
            tr(loc, "极夜区间：建议保持深色模式", "Polar night: Dark polarity active"),
            tr(loc, "未命名主题包", "Untitled Pack"),
        ] {
            assert_eq!(
                validate_single_language_copy(d_loc, s),
                Ok(()),
                "copy violation for {loc:?}: {s:?}"
            );
        }
        let preview = format_schedule_preview(
            &DayNightSchedule::FixedClock {
                day_start_min: 420,
                night_start_min: 1140,
            },
            loc,
        );
        assert_eq!(
            validate_single_language_copy(d_loc, &preview),
            Ok(()),
            "preview copy violation for {loc:?}: {preview:?}"
        );
    }
}

#[test]
fn finite_clamps_and_fixed_clock_minutes_handle_nan_and_bounds() {
    assert_eq!(clamp_finite(f64::NAN, 0.65, 1.0, 0.85), 0.85);
    assert_eq!(clamp_finite(f64::INFINITY, 0.85, 1.35, 1.0), 1.0);
    assert_eq!(clamp_finite(1.5, 0.65, 1.0, 0.85), 1.0);
    assert_eq!(clamp_finite(0.2, 0.65, 1.0, 0.85), 0.65);
    assert_eq!(clamp_finite(0.8, 1.0, 0.65, 0.85), 0.8);
    assert_eq!(clamp_finite(f64::NAN, 1.0, 0.65, 0.85), 0.85);
    assert_eq!(clamp_finite(f64::NAN, 0.65, 1.0, f64::NAN), 0.65);
    assert_eq!(clamp_finite(0.2, 0.65, f64::NAN, 0.85), 0.65);
    assert_eq!(clamp_finite(0.2, f64::INFINITY, 1.0, 0.85), 1.0);
    assert_eq!(clamp_finite(0.8, f64::NAN, f64::INFINITY, 0.85), 0.85);
    assert_eq!(clamp_finite(f64::NAN, f64::NAN, f64::INFINITY, f64::NAN), 0.0);

    assert_eq!(
        compute_fixed_clock_minutes(f64::NAN, f64::INFINITY, -5.0, 99.0),
        (7 * 60, 59)
    );
    assert_eq!(compute_fixed_clock_minutes(7.0, 30.0, 22.0, 15.0), (450, 1335));
}

#[test]
fn sanitize_pack_display_name_strips_bidi_and_control_chars() {
    let raw = "  \u{202E}Material\x07\t  Blue\u{2066}\nNight\u{200F}  ";
    assert_eq!(sanitize_pack_display_name(raw), "Material Blue Night");
    assert_eq!(sanitize_pack_display_name("\u{202A}\x00\n\t"), "");
}
