//! Display-free unit tests for `shell_layout` helpers, opacity policy, path resolution,
//! canonical Unicode/control edge cases, and strict single-language `zh_CN` / `en_US` copy hygiene.
//!
//! Zero GTK display initialization, zero `env::set_var`, and zero hardcoded host paths.

use std::path::Path;

use niridesk_design::tokens::is_bidi_format_char;
use niridesk_design::{
    CornerProfile, UiLocale as DesignLocale, all_presets, validate_single_language_copy,
};
use niridesk_ipc::{DockEdge, RailStyle, UiLocale};
use niridesk_sys::{AppearanceConfigFile, LanguageConfigFile, UserDesktopState};

use super::helpers::{
    desktop_settings_path, format_layout_summary, frosted_badge_label, is_frosted_opacity,
    niri_anim_error_message, niri_anim_result_message, rail_style_tooltip,
    resolve_frosted_opacity_override,
};
use crate::runtime::ActiveThemeConfig;

type LocalePair = (UiLocale, DesignLocale);
type OpacityExpect = (Option<f32>, f32, bool, &'static str);
type PathCase = (&'static str, &'static str);
type PresetAliasCase = (&'static str, bool, Option<f32>);

const LOCALE_PAIRS: [LocalePair; 2] = [
    (UiLocale::ZhCn, DesignLocale::ZhCn),
    (UiLocale::EnUs, DesignLocale::EnUs),
];

/// Canonical 17 Unicode Bidi / invisible format scalars.
const BIDI_INVISIBLE_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Canonical 65 C0 (`0x00..=0x1F`), DEL (`0x7F`), and C1 (`0x80..=0x9F`) control scalars.
const C0_DEL_C1_65: [char; 65] = [
    '\u{0000}', '\u{0001}', '\u{0002}', '\u{0003}', '\u{0004}', '\u{0005}', '\u{0006}', '\u{0007}',
    '\u{0008}', '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{000E}', '\u{000F}',
    '\u{0010}', '\u{0011}', '\u{0012}', '\u{0013}', '\u{0014}', '\u{0015}', '\u{0016}', '\u{0017}',
    '\u{0018}', '\u{0019}', '\u{001A}', '\u{001B}', '\u{001C}', '\u{001D}', '\u{001E}', '\u{001F}',
    '\u{007F}', '\u{0080}', '\u{0081}', '\u{0082}', '\u{0083}', '\u{0084}', '\u{0085}', '\u{0086}',
    '\u{0087}', '\u{0088}', '\u{0089}', '\u{008A}', '\u{008B}', '\u{008C}', '\u{008D}', '\u{008E}',
    '\u{008F}', '\u{0090}', '\u{0091}', '\u{0092}', '\u{0093}', '\u{0094}', '\u{0095}', '\u{0096}',
    '\u{0097}', '\u{0098}', '\u{0099}', '\u{009A}', '\u{009B}', '\u{009C}', '\u{009D}', '\u{009E}',
    '\u{009F}',
];

/// Complete 25 Unicode `White_Space` characters recognized by `char::is_whitespace`.
const UNICODE_WHITESPACE_25: [char; 25] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}', '\u{00A0}',
    '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
    '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}',
    '\u{3000}',
];

const FROSTED_CUTOFF: f32 = 0.99;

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

fn assert_all_unique(chars: &[char], label: &str) {
    for i in 0..chars.len() {
        for j in (i + 1)..chars.len() {
            assert_ne!(
                chars[i], chars[j],
                "{label}: duplicate scalar U+{:04X} at ({i}, {j})",
                chars[i] as u32
            );
        }
    }
}

#[test]
fn canonical_matrices_and_enum_cardinalities_hold() {
    const {
        assert!(LOCALE_PAIRS.len() == 2);
        assert!(RailStyle::ALL.len() == 2);
        assert!(DockEdge::ALL.len() == 4);
        assert!(CornerProfile::ALL.len() == 3);
        assert!(BIDI_INVISIBLE_17.len() == 17);
        assert!(C0_DEL_C1_65.len() == 65);
        assert!(UNICODE_WHITESPACE_25.len() == 25);
        assert!(FROSTED_CUTOFF > 0.0 && FROSTED_CUTOFF < 1.0);
    }

    assert_all_unique(&BIDI_INVISIBLE_17, "BIDI_INVISIBLE_17");
    assert_all_unique(&C0_DEL_C1_65, "C0_DEL_C1_65");
    assert_all_unique(&UNICODE_WHITESPACE_25, "UNICODE_WHITESPACE_25");

    for ch in BIDI_INVISIBLE_17 {
        assert!(
            is_bidi_format_char(ch),
            "expected U+{:04X} to be classified as Bidi/invisible format char",
            ch as u32
        );
    }
    for ch in C0_DEL_C1_65 {
        assert!(
            ch.is_control(),
            "expected U+{:04X} to be classified as control char",
            ch as u32
        );
    }
    for ch in UNICODE_WHITESPACE_25 {
        assert!(
            ch.is_whitespace(),
            "expected U+{:04X} to be classified as whitespace",
            ch as u32
        );
    }
}

#[test]
fn format_layout_summary_covers_full_locale_style_edge_corner_flag_matrix() {
    let mut visited = 0usize;
    for (loc, d_loc) in LOCALE_PAIRS {
        for style in RailStyle::ALL {
            for edge in DockEdge::ALL {
                for corner in CornerProfile::ALL {
                    for show_tele in [true, false] {
                        for reduced in [false, true] {
                            let mut cfg = sample_theme_cfg(loc);
                            cfg.rail_style = style;
                            cfg.rail_edge = edge;
                            cfg.resolved.corner_profile = corner;
                            cfg.rail_show_telemetry = show_tele;
                            cfg.reduced_motion = reduced;
                            cfg.opacity_override = Some(if show_tele { 0.92 } else { 1.0 });

                            let summary = format_layout_summary(&cfg);
                            assert_eq!(
                                validate_single_language_copy(d_loc, &summary),
                                Ok(()),
                                "single-language failure for loc={loc:?} style={style:?} edge={edge:?} corner={corner:?} summary={summary:?}"
                            );
                            assert!(summary.contains(style.label(loc)));
                            assert!(summary.contains(edge.label(loc)));
                            assert!(summary.contains(corner.label(loc)));
                            assert_eq!(summary.matches(" · ").count(), 5);

                            match loc {
                                UiLocale::ZhCn => {
                                    assert!(summary.contains(if show_tele {
                                        "遥测岛：显示"
                                    } else {
                                        "遥测岛：隐藏"
                                    }));
                                    assert!(summary.contains(if reduced {
                                        "动画：减弱"
                                    } else {
                                        "动画：标准"
                                    }));
                                    assert!(summary.contains(if show_tele {
                                        "不透明度：92%"
                                    } else {
                                        "不透明度：100%"
                                    }));
                                }
                                UiLocale::EnUs => {
                                    assert!(summary.contains(if show_tele {
                                        "Telemetry: Shown"
                                    } else {
                                        "Telemetry: Hidden"
                                    }));
                                    assert!(summary.contains(if reduced {
                                        "Motion: Reduced"
                                    } else {
                                        "Motion: Standard"
                                    }));
                                    assert!(summary.contains(if show_tele {
                                        "Opacity: 92%"
                                    } else {
                                        "Opacity: 100%"
                                    }));
                                }
                            }
                            visited += 1;
                        }
                    }
                }
            }
        }
    }
    assert_eq!(visited, 2 * 2 * 4 * 3 * 2 * 2);
}

#[test]
fn format_layout_summary_and_frosted_opacity_boundary_and_non_finite_matrix() {
    let below_cutoff = f32::from_bits(FROSTED_CUTOFF.to_bits() - 1);
    let above_cutoff = f32::from_bits(FROSTED_CUTOFF.to_bits() + 1);
    assert!(below_cutoff < FROSTED_CUTOFF && above_cutoff > FROSTED_CUTOFF);

    let matrix: [OpacityExpect; 20] = [
        // (opacity_override, base studio_opacity, expected frosted, expected pct substring)
        (None, 0.94, true, "94%"),
        (None, below_cutoff, true, "99%"),
        (None, FROSTED_CUTOFF, false, "99%"),
        (None, above_cutoff, false, "99%"),
        (None, 1.0, false, "100%"),
        (None, 0.0, true, "0%"),
        (None, -0.0, true, "0%"),
        (None, -5.0, true, "0%"),
        (None, 5.0, false, "100%"),
        (None, f32::NAN, false, "100%"),
        (None, f32::INFINITY, false, "100%"),
        (None, f32::NEG_INFINITY, false, "100%"),
        (Some(0.95), 0.99, true, "95%"),
        (Some(1.0), 0.85, false, "100%"),
        (Some(0.004), 0.99, true, "0%"),
        (Some(0.005), 0.99, true, "1%"),
        (Some(-0.0), 1.0, true, "0%"),
        (Some(f32::NAN), 0.93, true, "93%"),
        (Some(f32::INFINITY), 0.99, false, "99%"),
        (Some(f32::NEG_INFINITY), f32::NAN, false, "100%"),
    ];

    for (idx, (ov, base, expect_frosted, expect_pct)) in matrix.into_iter().enumerate() {
        for (loc, d_loc) in LOCALE_PAIRS {
            let mut cfg = sample_theme_cfg(loc);
            cfg.opacity_override = ov;
            cfg.resolved.elevation.studio_opacity = base;

            assert_eq!(
                is_frosted_opacity(&cfg),
                expect_frosted,
                "row={idx} loc={loc:?} ov={ov:?} base={base:?}"
            );
            let summary = format_layout_summary(&cfg);
            assert!(
                summary.contains(expect_pct),
                "row={idx} loc={loc:?} expected '{expect_pct}' in {summary:?}"
            );
            assert!(
                !summary.contains("-0%"),
                "row={idx} emitted signed negative zero in {summary:?}"
            );
            let lower = summary.to_ascii_lowercase();
            assert!(
                !lower.contains("nan%") && !lower.contains("inf%"),
                "row={idx} emitted non-finite opacity percentage in {summary:?}"
            );
            assert_eq!(validate_single_language_copy(d_loc, &summary), Ok(()));
        }
    }

    // Extreme finite positive floats clamp to [0.0, 1.0] cleanly.
    let mut cfg = sample_theme_cfg(UiLocale::EnUs);
    cfg.opacity_override = Some(f32::MAX);
    cfg.resolved.elevation.studio_opacity = 0.5;
    assert!(!is_frosted_opacity(&cfg));
    assert!(format_layout_summary(&cfg).contains("Opacity: 100%"));

    cfg.opacity_override = Some(f32::MIN_POSITIVE);
    assert!(is_frosted_opacity(&cfg));
    assert!(format_layout_summary(&cfg).contains("Opacity: 0%"));
}

#[test]
fn resolve_frosted_opacity_override_exhaustive_all_19_presets_and_malformed_ids() {
    let presets = all_presets();
    assert_eq!(presets.len(), 19);

    for preset in presets {
        assert_eq!(
            resolve_frosted_opacity_override(preset.id, false),
            Some(1.0),
            "disabling frosted mode must force 1.0 for {}",
            preset.id
        );
        let expected_frosted = if preset.elevation.studio_opacity >= FROSTED_CUTOFF {
            Some(0.92)
        } else {
            None
        };
        assert_eq!(
            resolve_frosted_opacity_override(preset.id, true),
            expected_frosted,
            "unexpected frosted override for {} (studio_opacity={})",
            preset.id,
            preset.elevation.studio_opacity
        );
    }

    // Case-folding, ASCII whitespace trimming, hyphen-to-underscore normalization, and aliases.
    let alias_cases: [PresetAliasCase; 8] = [
        ("  EDITORIAL-MONOGRAPH  ", true, Some(0.92)),
        ("\tNIRIDESK-ARCHITECTURAL\n", true, None),
        ("dusk", true, None),
        ("MOCHA", true, resolve_frosted_opacity_override("catppuccin_mocha", true)),
        ("monograph", true, Some(0.92)),
        ("monograph", false, Some(1.0)),
        ("  TOKYO-NIGHT\r\n", false, Some(1.0)),
        ("", false, Some(1.0)),
    ];
    for (id, frosted, expected) in alias_cases {
        assert_eq!(
            resolve_frosted_opacity_override(id, frosted),
            expected,
            "alias={id:?} frosted={frosted}"
        );
    }

    // `find_preset` uses `str::trim()`, so trailing/leading Unicode `White_Space` (including
    // VT `\u{000B}`, FF `\u{000C}`, NEL `\u{0085}`, NBSP `\u{00A0}`, and `\u{3000}`) trims away.
    for ws in UNICODE_WHITESPACE_25 {
        let padded = format!("{ws}editorial_monograph{ws}");
        assert_eq!(
            resolve_frosted_opacity_override(&padded, true),
            Some(0.92),
            "Unicode whitespace U+{:04X} should be trimmed by find_preset",
            ws as u32
        );
        assert_eq!(
            resolve_frosted_opacity_override(&ws.to_string(), true),
            None
        );
        assert_eq!(
            resolve_frosted_opacity_override(&ws.to_string(), false),
            Some(1.0)
        );
    }

    // Unknown, Bidi/invisible, and non-whitespace C0/DEL/C1 preset IDs degrade safely.
    let mut bad_ids = vec![
        String::new(),
        "nonexistent_preset_id".to_string(),
        "niridesk_architectural\u{0000}".to_string(),
        "editorial\u{200B}monograph".to_string(),
        "../editorial_monograph".to_string(),
        "editorial_monograph; color: red".to_string(),
    ];
    for ch in BIDI_INVISIBLE_17 {
        bad_ids.push(format!("{ch}editorial_monograph"));
    }
    for ch in C0_DEL_C1_65 {
        if !ch.is_whitespace() {
            bad_ids.push(format!("editorial_monograph{ch}"));
        }
    }
    for id in &bad_ids {
        assert_eq!(
            resolve_frosted_opacity_override(id, true),
            None,
            "malformed preset id {id:?} should return None when enabling frosted"
        );
        assert_eq!(
            resolve_frosted_opacity_override(id, false),
            Some(1.0),
            "malformed preset id {id:?} should return Some(1.0) when disabling frosted"
        );
    }
}

#[test]
fn desktop_settings_path_resolves_nested_bare_edge_and_special_paths() {
    let cases: [PathCase; 8] = [
        ("/cfg/niri/config.kdl", "/cfg/niri/conf/desktop-settings.kdl"),
        ("/cfg/niri/", "/cfg/conf/desktop-settings.kdl"),
        ("config.kdl", "conf/desktop-settings.kdl"),
        ("./config.kdl", "./conf/desktop-settings.kdl"),
        ("nested/dir/config.kdl", "nested/dir/conf/desktop-settings.kdl"),
        ("", "./conf/desktop-settings.kdl"),
        // NOTE: Real prod quirk in `helpers::desktop_settings_path`:
        // `Path::new("/").parent()` is `None`, so `.unwrap_or_else(|| Path::new("."))`
        // returns relative `./conf/desktop-settings.kdl` instead of `/conf/desktop-settings.kdl`.
        ("/", "./conf/desktop-settings.kdl"),
        (
            "dir with 'quotes' $var & \\slash/config.kdl",
            "dir with 'quotes' $var & \\slash/conf/desktop-settings.kdl",
        ),
    ];
    for (input, expected) in cases {
        assert_eq!(
            desktop_settings_path(Path::new(input)),
            Path::new(expected),
            "input={input:?}"
        );
    }

    // Unicode, Bidi/invisible, and non-NUL control characters remain intact without panicking.
    let bidi_all: String = BIDI_INVISIBLE_17.into_iter().collect();
    let unicode_root = format!("/配置/测试 {bidi_all} \u{3000}/config.kdl");
    let expected_unicode = format!("/配置/测试 {bidi_all} \u{3000}/conf/desktop-settings.kdl");
    assert_eq!(
        desktop_settings_path(Path::new(&unicode_root)),
        Path::new(&expected_unicode)
    );
    for ch in C0_DEL_C1_65 {
        if ch == '\0' {
            continue;
        }
        let raw = format!("dir{ch}x/config.kdl");
        let exp = format!("dir{ch}x/conf/desktop-settings.kdl");
        assert_eq!(desktop_settings_path(Path::new(&raw)), Path::new(&exp));
    }
}

#[test]
fn niri_anim_messages_and_badge_labels_match_locale_and_pass_through_errors() {
    assert_eq!(frosted_badge_label(UiLocale::ZhCn, true), "毛玻璃已开启");
    assert_eq!(frosted_badge_label(UiLocale::ZhCn, false), "纯净不透明");
    assert_eq!(frosted_badge_label(UiLocale::EnUs, true), "Frosted Active");
    assert_eq!(frosted_badge_label(UiLocale::EnUs, false), "Solid Opaque");

    assert_eq!(
        niri_anim_result_message(UiLocale::ZhCn, true),
        "已开启 Niri 合成器窗口与工作区动画。"
    );
    assert_eq!(
        niri_anim_result_message(UiLocale::ZhCn, false),
        "已关闭 Niri 合成器窗口与工作区动画。"
    );
    assert_eq!(
        niri_anim_result_message(UiLocale::EnUs, true),
        "Enabled Niri compositor window and workspace animations."
    );
    assert_eq!(
        niri_anim_result_message(UiLocale::EnUs, false),
        "Disabled Niri compositor window and workspace animations."
    );

    // NOTE: `niri_anim_error_message` itself formats `err` verbatim without stripping
    // control/Bidi chars; sanitization happens upstream in `wiring.rs::sanitize_error_display`.
    let bidi_str: String = BIDI_INVISIBLE_17.into_iter().collect();
    let ctrl_str: String = C0_DEL_C1_65.into_iter().collect();
    let ws_str: String = UNICODE_WHITESPACE_25.into_iter().collect();
    let error_samples = ["", "io error", "line1\nline2", &bidi_str, &ctrl_str, &ws_str];
    for sample in error_samples {
        assert_eq!(
            niri_anim_error_message(UiLocale::ZhCn, &sample),
            format!("更新 Niri 动画配置失败：{sample}")
        );
        assert_eq!(
            niri_anim_error_message(UiLocale::EnUs, &sample),
            format!("Failed updating Niri animations: {sample}")
        );
    }
}

#[test]
fn shell_layout_copy_and_tooltips_pass_strict_single_language_audit() {
    for (loc, d_loc) in LOCALE_PAIRS {
        let summary = format_layout_summary(&sample_theme_cfg(loc));
        assert_eq!(validate_single_language_copy(d_loc, &summary), Ok(()));

        for style in RailStyle::ALL {
            let tip = rail_style_tooltip(style, loc);
            assert!(!tip.trim().is_empty());
            assert_eq!(validate_single_language_copy(d_loc, tip), Ok(()));
        }
        // Distinct tooltips across the two rail styles in each locale.
        assert_ne!(
            rail_style_tooltip(RailStyle::FloatingIslands, loc),
            rail_style_tooltip(RailStyle::UnifiedSpine, loc)
        );

        for flag in [true, false] {
            let badge = frosted_badge_label(loc, flag);
            let res_msg = niri_anim_result_message(loc, flag);
            assert_eq!(validate_single_language_copy(d_loc, badge), Ok(()));
            assert_eq!(validate_single_language_copy(d_loc, res_msg), Ok(()));
        }

        let localized_err = match loc {
            UiLocale::ZhCn => "配置文件写入失败",
            UiLocale::EnUs => "configuration write failed",
        };
        assert_eq!(
            validate_single_language_copy(d_loc, &niri_anim_error_message(loc, &localized_err)),
            Ok(())
        );
    }

    // Ensure determinism across repeated invocations on identical config.
    let cfg = sample_theme_cfg(UiLocale::ZhCn);
    let first = format_layout_summary(&cfg);
    let second = format_layout_summary(&cfg);
    assert_eq!(first, second);
}
