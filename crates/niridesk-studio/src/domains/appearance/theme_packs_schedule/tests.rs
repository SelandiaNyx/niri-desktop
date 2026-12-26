//! Unit tests for `theme_packs_schedule` copy purity, finite clamping, name sanitization,
//! `ThemePack` conversion/application, and deterministic schedule preview edge cases.
//!
//! All tests are pure Rust (zero GTK display, zero `env::set_var`, zero hardcoded host paths).

use niridesk_design::{
    ColorMode, CornerProfile, DayNightSchedule, DynamicVariant, MAX_CHROMA_SCALE, MAX_FONT_SCALE,
    MAX_HUE_NUDGE_DEG, MAX_OPACITY_OVERRIDE, MIN_CHROMA_SCALE, MIN_FONT_SCALE, MIN_HUE_NUDGE_DEG,
    MIN_OPACITY_OVERRIDE, THEME_PACK_SCHEMA_VERSION, ThemePack, UiLocale as DesignLocale, tr,
    validate_single_language_copy, validate_theme_pack,
};
use niridesk_ipc::UiLocale;
use niridesk_sys::{AppearanceConfigFile, LanguageConfigFile, UserDesktopState};

use super::helpers::{
    apply_imported_pack_to_theme_state, clamp_finite, compute_fixed_clock_minutes,
    format_schedule_preview, pack_from_active_cfg, resolve_fixed_clock_update,
    sanitize_pack_display_name,
};
use crate::runtime::ActiveThemeConfig;

type ClampCase = (f64, f64, f64, f64, f64);
type FixedClockCase = (f64, f64, f64, f64, (u16, u16));

/// Canonical 17 Unicode Bidi/invisible format code points stripped by studio sanitizers.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn to_design_locale(loc: UiLocale) -> DesignLocale {
    match loc {
        UiLocale::ZhCn => DesignLocale::ZhCn,
        UiLocale::EnUs => DesignLocale::EnUs,
    }
}

fn base_theme_cfg() -> ActiveThemeConfig {
    let app = AppearanceConfigFile::default();
    let lang = LanguageConfigFile {
        ui_language: "zh_CN".to_string(),
        ..LanguageConfigFile::default()
    };
    ActiveThemeConfig::from_files(&UserDesktopState::default(), &app, &lang, 1.0)
}

#[test]
fn theme_packs_and_schedule_ui_copy_passes_strict_single_language_audit() {
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(!THEME_PACK_SCHEMA_VERSION.is_empty()) };
    // Lock `helpers.rs` literal clamp bounds to `niridesk_design` canonical constants.
    const { assert!(MIN_OPACITY_OVERRIDE == 0.65_f32) };
    const { assert!(MAX_OPACITY_OVERRIDE == 1.00_f32) };
    const { assert!(MIN_FONT_SCALE == 0.85_f32) };
    const { assert!(MAX_FONT_SCALE == 1.35_f32) };
    const { assert!(MIN_HUE_NUDGE_DEG == -30.0_f64) };
    const { assert!(MAX_HUE_NUDGE_DEG == 30.0_f64) };
    const { assert!(MIN_CHROMA_SCALE == 0.50_f64) };
    const { assert!(MAX_CHROMA_SCALE == 1.35_f64) };

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        for s in [
            tr(loc, "便携主题包与昼夜自动极性", "Theme Packs & Day/Night Schedule"),
            tr(
                loc,
                "支持安全校验的主题包导出导入，以及零联网纯本地时钟或太阳高度角深浅切换估算。",
                "Safely export/import portable .ndtheme packs and schedule Dark/Light polarity locally with zero network calls.",
            ),
            tr(loc, "快速保存主题包", "Quick Save"),
            tr(loc, "导出主题包", "Export .ndtheme"),
            tr(loc, "导入主题包", "Import .ndtheme"),
            tr(loc, "导出便携主题包", "Export .ndtheme Pack"),
            tr(loc, "导入便携主题包", "Import .ndtheme Pack"),
            tr(loc, "便携主题包", "Theme Packs (.ndtheme)"),
            tr(loc, "只读预览模式", "Read-only preview"),
            tr(loc, "无法解析用户数据目录", "Could not resolve XDG data directory"),
            tr(loc, "保存主题包失败", "Export failed"),
            tr(loc, "导出失败", "Export failed"),
            tr(loc, "主题包校验失败", "Import rejected"),
            tr(
                loc,
                "导入前自动保存当前外观快照，并严格拒绝符号链接、超大文件与非法色值。",
                "Imports save a rollback snapshot first and strictly reject symlinks, oversized files, and invalid colors.",
            ),
            tr(loc, "本地昼夜自动极性计划", "Local Day/Night Polarity Schedule"),
            tr(loc, "立即按计划应用", "Apply Now"),
            tr(loc, "关闭", "Off"),
            tr(loc, "关闭自动极性切换", "Disable automatic polarity switching"),
            tr(loc, "定时切换", "Fixed Clock"),
            tr(loc, "按固定时间切换深浅模式", "Switch dark/light polarity at fixed hours"),
            tr(loc, "太阳高度角", "Solar"),
            tr(
                loc,
                "按本地纬度与天文太阳高度角估算日出日落",
                "Estimate local sunrise and sunset from latitude (NOAA)",
            ),
            tr(loc, "浅色开始", "Day Start"),
            tr(loc, "深色开始", "Night Start"),
            tr(loc, "本地纬度（度）", "Latitude (deg)"),
            tr(
                loc,
                "纯本地天文公式估算日出日落，无网络请求。",
                "Pure local sunrise/sunset math with zero network or GPS calls.",
            ),
            tr(loc, "保存昼夜计划失败", "Failed to save schedule"),
            tr(
                loc,
                "浅色与深色开始时间不能相同，已恢复原设置",
                "Day and night start times must differ; reverted to previous time",
            ),
            tr(
                loc,
                "请先选择定时或太阳高度角模式",
                "Select Fixed Clock or Solar mode first",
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
fn finite_clamps_cover_nan_infinities_swapped_and_unbounded_ranges() {
    let cases: [ClampCase; 15] = [
        (f64::NAN, 0.65, 1.0, 0.85, 0.85),
        (f64::INFINITY, 0.85, 1.35, 1.0, 1.0),
        (f64::NEG_INFINITY, 0.85, 1.35, 1.0, 1.0),
        (1.5, 0.65, 1.0, 0.85, 1.0),
        (0.2, 0.65, 1.0, 0.85, 0.65),
        // Swapped bounds still clamp into [min(lo, hi), max(lo, hi)].
        (0.8, 1.0, 0.65, 0.85, 0.8),
        (0.1, 1.0, 0.65, 0.85, 0.65),
        (2.0, 1.0, 0.65, 0.85, 1.0),
        (f64::NAN, 1.0, 0.65, 0.85, 0.85),
        // Non-finite fallback falls back to `min`.
        (f64::NAN, 0.65, 1.0, f64::NAN, 0.65),
        // One-sided non-finite bound collapses to the finite bound.
        (0.2, 0.65, f64::NAN, 0.85, 0.65),
        (0.2, f64::INFINITY, 1.0, 0.85, 1.0),
        // Both bounds non-finite: prefers finite `fallback`, then finite `val`, else `0.0`.
        (0.8, f64::NAN, f64::INFINITY, 0.85, 0.85),
        (0.8, f64::NEG_INFINITY, f64::INFINITY, f64::NAN, 0.8),
        (f64::NAN, f64::NAN, f64::INFINITY, f64::NAN, 0.0),
    ];

    for (val, lo, hi, fallback, expected) in cases {
        let got = clamp_finite(val, lo, hi, fallback);
        assert!(got.is_finite(), "non-finite output for ({val}, {lo}, {hi}, {fallback})");
        assert_eq!(got, expected, "mismatch for ({val}, {lo}, {hi}, {fallback})");
    }
    assert_eq!(clamp_finite(-0.0, 0.0, 1.0, 0.5), 0.0);
}

#[test]
fn compute_fixed_clock_minutes_covers_rounding_bounds_and_non_finite() {
    let cases: [FixedClockCase; 7] = [
        (f64::NAN, f64::INFINITY, -5.0, 99.0, (7 * 60, 59)),
        (f64::NEG_INFINITY, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, (7 * 60, 19 * 60)),
        (0.0, 0.0, 0.0, 0.0, (0, 0)),
        (23.0, 59.0, 23.0, 59.0, (1439, 1439)),
        (7.0, 30.0, 22.0, 15.0, (450, 1335)),
        // Fractional rounding at spin-button boundaries.
        (6.5, 58.6, 18.4, 0.4, (7 * 60 + 59, 18 * 60)),
        // Out-of-range values clamp before multiplying hours by 60.
        (-10.0, -1.0, 99.0, 120.0, (0, 23 * 60 + 59)),
    ];

    for (dh, dm, nh, nm, expected) in cases {
        let (ds, ns) = compute_fixed_clock_minutes(dh, dm, nh, nm);
        assert!(ds < 1440 && ns < 1440);
        assert_eq!((ds, ns), expected, "mismatch for ({dh}, {dm}, {nh}, {nm})");
    }

    assert_eq!(resolve_fixed_clock_update(420, 1140, 8.0, 30.0, 20.0, 0.0), Ok((510, 1200)));
    assert_eq!(resolve_fixed_clock_update(420, 1140, 19.0, 0.0, 19.0, 0.0), Err((420, 1140)));
    assert_eq!(resolve_fixed_clock_update(420, 1140, 0.0, 0.0, 0.0, 0.0), Err((420, 1140)));
}

#[test]
fn sanitize_pack_display_name_strips_all_17_bidi_controls_and_collapses_unicode_ws() {
    let raw = "  \u{202E}Material\x07\t  Blue\u{2066}\nNight\u{200F}  ";
    assert_eq!(sanitize_pack_display_name(raw), "Material Blue Night");
    assert_eq!(sanitize_pack_display_name("\u{202A}\x00\n\t"), "");
    assert_eq!(sanitize_pack_display_name(""), "");

    let mut hostile = String::from("  alpha\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}beta");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    hostile.push_str("\x00\x07\x1B\x7Fgamma  ");
    assert_eq!(sanitize_pack_display_name(&hostile), "alpha betagamma");

    // Invisible-only strings collapse to empty; CJK tokens stay intact with single spacing.
    let only_bidi: String = ALL_17_BIDI_CHARS.into_iter().collect();
    assert_eq!(sanitize_pack_display_name(&only_bidi), "");
    assert_eq!(sanitize_pack_display_name("  深空\u{200B}\n蓝调\t主题  "), "深空 蓝调 主题");
}

#[test]
fn pack_from_active_cfg_exports_schema_clamps_opacity_font_and_filters_non_finite_tuning() {
    let mut cfg = base_theme_cfg();
    let expected_rail_opacity = cfg.resolved.elevation.rail_opacity.clamp(
        MIN_OPACITY_OVERRIDE,
        MAX_OPACITY_OVERRIDE,
    );
    cfg.opacity_override = None;
    cfg.font_scale = 2.5;
    cfg.dynamic_palette_active = false;
    cfg.optical_frost_ring = None;
    cfg.wallpaper_seed = None;
    cfg.dynamic_seeds = vec!["#abcdef".to_string()];
    cfg.hue_nudge_deg = Some(f32::NAN);
    cfg.chroma_scale = Some(f32::INFINITY);

    let pack = pack_from_active_cfg(&cfg);
    assert_eq!(pack.schema_version, THEME_PACK_SCHEMA_VERSION);
    assert_eq!(pack.author, "Local");
    assert_eq!(pack.name, cfg.resolved.label(UiLocale::EnUs));
    assert_eq!(pack.glass_opacity, expected_rail_opacity);
    assert_eq!(pack.font_scale, MAX_FONT_SCALE);
    assert!(!pack.optical_frost_ring);
    assert_eq!(pack.seed_hex, "#abcdef");
    assert_eq!(pack.hue_nudge_deg, None);
    assert_eq!(pack.chroma_scale, None);
    assert!(validate_theme_pack(&pack).is_ok());

    // Explicit `opacity_override`, `wallpaper_seed`, dynamic frost default, and valid tuning.
    cfg.mode = ColorMode::Light;
    cfg.dynamic_variant = DynamicVariant::Vibrant;
    cfg.dynamic_palette_active = true;
    cfg.optical_frost_ring = None;
    cfg.wallpaper_seed = Some("#112233".to_string());
    cfg.opacity_override = Some(0.1);
    cfg.font_scale = 0.2;
    cfg.hue_nudge_deg = Some(-12.5);
    cfg.chroma_scale = Some(1.1);

    let pack2 = pack_from_active_cfg(&cfg);
    assert_eq!(pack2.mode, ColorMode::Light);
    assert_eq!(pack2.dynamic_variant, DynamicVariant::Vibrant);
    assert!(pack2.optical_frost_ring);
    assert_eq!(pack2.seed_hex, "#112233");
    assert_eq!(pack2.glass_opacity, MIN_OPACITY_OVERRIDE);
    assert_eq!(pack2.font_scale, MIN_FONT_SCALE);
    assert_eq!(pack2.hue_nudge_deg, Some(-12.5));
    assert_eq!(pack2.chroma_scale, Some(f64::from(1.1_f32)));
    assert!(validate_theme_pack(&pack2).is_ok());
}

#[test]
fn pack_from_active_cfg_clamps_out_of_range_hue_nudge_and_chroma_scale() {
    let mut cfg = base_theme_cfg();
    // High out-of-range finite values clamp to `MAX_*` and validate cleanly.
    cfg.hue_nudge_deg = Some(45.0);
    cfg.chroma_scale = Some(2.0);
    let pack_hi = pack_from_active_cfg(&cfg);
    assert_eq!(pack_hi.hue_nudge_deg, Some(MAX_HUE_NUDGE_DEG));
    assert_eq!(pack_hi.chroma_scale, Some(MAX_CHROMA_SCALE));
    assert_eq!(validate_theme_pack(&pack_hi).ok().as_ref(), Some(&pack_hi));

    // Low out-of-range finite values clamp to `MIN_*` and validate cleanly.
    cfg.hue_nudge_deg = Some(-99.0);
    cfg.chroma_scale = Some(0.1);
    let pack_lo = pack_from_active_cfg(&cfg);
    assert_eq!(pack_lo.hue_nudge_deg, Some(MIN_HUE_NUDGE_DEG));
    assert_eq!(pack_lo.chroma_scale, Some(MIN_CHROMA_SCALE));
    assert_eq!(validate_theme_pack(&pack_lo).ok().as_ref(), Some(&pack_lo));

    // `f32` widening boundary: `1.35_f32 as f64` exceeds `1.35_f64` by ~2.38e-8, so clamping
    // after widening prevents `validate_theme_pack` from rejecting round-tripped studio state.
    cfg.hue_nudge_deg = Some(MAX_HUE_NUDGE_DEG as f32);
    cfg.chroma_scale = Some(MAX_CHROMA_SCALE as f32);
    let pack_edge = pack_from_active_cfg(&cfg);
    assert_eq!(pack_edge.hue_nudge_deg, Some(MAX_HUE_NUDGE_DEG));
    assert_eq!(pack_edge.chroma_scale, Some(MAX_CHROMA_SCALE));
    assert!(validate_theme_pack(&pack_edge).is_ok());
}

#[test]
fn apply_imported_pack_to_theme_state_clamps_and_enables_dynamic_palette() {
    let mut st = base_theme_cfg();
    let orig_locale = st.locale;
    let orig_edge = st.rail_edge;
    st.dynamic_palette_active = false;
    st.optical_frost_ring = None;
    st.corner_override = None;

    let pack = ThemePack {
        schema_version: THEME_PACK_SCHEMA_VERSION.to_string(),
        name: "Ocean".to_string(),
        author: "Test".to_string(),
        mode: ColorMode::Light,
        dynamic_variant: DynamicVariant::Expressive,
        seed_hex: "#224466".to_string(),
        optical_frost_ring: true,
        corner_profile: CornerProfile::ArchitecturalCrisp,
        glass_opacity: 5.0,
        font_scale: 0.1,
        hue_nudge_deg: Some(-99.0),
        chroma_scale: Some(9.0),
    };
    apply_imported_pack_to_theme_state(&mut st, &pack);

    assert_eq!(st.mode, ColorMode::Light);
    assert_eq!(st.dynamic_variant, DynamicVariant::Expressive);
    assert_eq!(st.wallpaper_seed.as_deref(), Some("#224466"));
    assert!(st.dynamic_palette_active);
    assert_eq!(st.optical_frost_ring, Some(true));
    assert_eq!(st.corner_override, Some(CornerProfile::ArchitecturalCrisp));
    assert_eq!(st.opacity_override, Some(MAX_OPACITY_OVERRIDE));
    assert_eq!(st.font_scale, MIN_FONT_SCALE);
    assert_eq!(st.hue_nudge_deg, Some(MIN_HUE_NUDGE_DEG as f32));
    assert_eq!(st.chroma_scale, Some(MAX_CHROMA_SCALE as f32));
    assert_eq!(st.locale, orig_locale);
    assert_eq!(st.rail_edge, orig_edge);

    // Non-finite fields in an unvalidated pack are safely stripped/clamped.
    let non_finite_pack = ThemePack {
        glass_opacity: f32::NAN,
        font_scale: f32::NEG_INFINITY,
        hue_nudge_deg: Some(f64::NAN),
        chroma_scale: Some(f64::INFINITY),
        ..pack
    };
    apply_imported_pack_to_theme_state(&mut st, &non_finite_pack);
    assert_eq!(st.opacity_override, Some(0.85));
    assert_eq!(st.font_scale, 1.0);
    assert_eq!(st.hue_nudge_deg, None);
    assert_eq!(st.chroma_scale, None);
}

#[test]
fn format_schedule_preview_off_and_degenerate_fixed_clock_are_exact_and_pure() {
    assert_eq!(
        format_schedule_preview(&DayNightSchedule::Off, UiLocale::ZhCn),
        "当前未启用自动切换"
    );
    assert_eq!(
        format_schedule_preview(&DayNightSchedule::Off, UiLocale::EnUs),
        "Automatic switching is off"
    );

    for (ds, ns) in [(420, 420), (0, 1440)] {
        let sched = DayNightSchedule::FixedClock {
            day_start_min: ds,
            night_start_min: ns,
        };
        assert_eq!(format_schedule_preview(&sched, UiLocale::ZhCn), "未定");
        assert_eq!(format_schedule_preview(&sched, UiLocale::EnUs), "Unset");
    }

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        assert_eq!(
            validate_single_language_copy(d_loc, &format_schedule_preview(&DayNightSchedule::Off, loc)),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(
                d_loc,
                &format_schedule_preview(
                    &DayNightSchedule::FixedClock {
                        day_start_min: 420,
                        night_start_min: 420,
                    },
                    loc,
                )
            ),
            Ok(())
        );
    }
}

#[test]
fn format_schedule_preview_fixed_clock_and_wraparound_are_pure_and_well_formed() {
    let schedules = [
        (
            DayNightSchedule::FixedClock {
                day_start_min: 420,
                night_start_min: 1140,
            },
            ["07:00", "19:00"],
        ),
        (
            DayNightSchedule::FixedClock {
                day_start_min: 1320,
                night_start_min: 360,
            },
            ["22:00", "06:00"],
        ),
    ];

    for (sched, endpoints) in schedules {
        let zh = format_schedule_preview(&sched, UiLocale::ZhCn);
        let en = format_schedule_preview(&sched, UiLocale::EnUs);
        assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &zh), Ok(()));
        assert_eq!(validate_single_language_copy(DesignLocale::EnUs, &en), Ok(()));
        assert!(zh.starts_with("当前建议：") && zh.contains(" · 下次 ") && zh.contains("切换为"));
        assert!(en.starts_with("Now: ") && en.contains(" · Next ") && en.contains(" at "));
        assert!(endpoints.iter().any(|hhmm| zh.contains(hhmm)));
        assert!(endpoints.iter().any(|hhmm| en.contains(hhmm)));
        assert!(!zh.contains("NaN") && !en.contains("NaN"));
    }
}

#[test]
fn format_schedule_preview_solar_handles_equator_poles_and_non_finite_latitudes() {
    let latitudes = [0.0, 35.0, -35.0, 89.0, -89.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
    for lat in latitudes {
        let sched = DayNightSchedule::SolarLatitude { latitude_deg: lat };
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let preview = format_schedule_preview(&sched, loc);
            assert!(!preview.is_empty(), "empty preview for lat={lat} loc={loc:?}");
            assert!(
                !preview.contains("NaN") && !preview.contains("inf"),
                "non-finite marker in preview for lat={lat}: {preview}"
            );
            assert_eq!(
                validate_single_language_copy(to_design_locale(loc), &preview),
                Ok(()),
                "copy violation for lat={lat} loc={loc:?}: {preview:?}"
            );
        }
    }

    // Non-finite latitudes clamp to the equator (0.0 deg) in `compute_solar_window`.
    let eq_zh = format_schedule_preview(&DayNightSchedule::SolarLatitude { latitude_deg: 0.0 }, UiLocale::ZhCn);
    let nan_zh = format_schedule_preview(
        &DayNightSchedule::SolarLatitude {
            latitude_deg: f64::NAN,
        },
        UiLocale::ZhCn,
    );
    assert_eq!(eq_zh.starts_with("当前建议："), nan_zh.starts_with("当前建议："));
}
