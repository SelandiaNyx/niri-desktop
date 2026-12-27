//! Focused unit tests for `rgb_card::ene_section::copy_and_math`.
//!
//! What this file owns:
//! - Pure unit tests verifying compile-time invariants, finite guards, writability/mode/color
//!   logic, canonical 17 Bidi + 65 C0/DEL/C1 + Unicode whitespace sanitization, truncation bounds,
//!   and single-language copy compliance without initializing GTK.

use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{AccessStatus, RgbColor, RgbError, RgbMode};

use crate::domains::display_input::apps_peripherals::rgb_helpers::ArgbColorSource;
use crate::domains::sanitize::is_bidi_or_invisible_format;

use super::copy_and_math::{
    DEFAULT_ENE_BRIGHTNESS, ENE_BADGE_MAX_CHARS, ENE_ERROR_MAX_CHARS, ENE_HEX_MAX_CHARS,
    ENE_TOOLTIP_MAX_CHARS, WARM_WHITE_COLOR, brightness_scale_opacity, clamp_brightness_pct,
    color_for_source, effective_sync_mode, ene_action_tooltips, format_apply_success_copy,
    format_sanitized_rgb_error, format_sync_success_copy, is_ene_writable, rgb_channel_unit,
    sanitize_ene_display_text, swatch_border_extent, swatch_inner_extent, theme_color_for_source,
};

type ExtentFn = fn(i32) -> f64;
type BrightnessClampFn = fn(f64, u8) -> u8;

const BIDI_ALL_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// All 6 control Unicode `White_Space` code points (collapsed to `' '` before control filtering).
const CONTROL_WS_6: [char; 6] = ['\t', '\n', '\u{000B}', '\u{000C}', '\r', '\u{0085}'];

/// All 18 non-ASCII, non-control Unicode `White_Space` code points.
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

const ALL_ACCESS_STATES: [Option<AccessStatus>; 5] = [
    None,
    Some(AccessStatus::MissingNode),
    Some(AccessStatus::ReadOnly),
    Some(AccessStatus::RootOnlyNeedsUdev),
    Some(AccessStatus::ReadWrite),
];

const ALL_RGB_MODES: [RgbMode; 4] = [
    RgbMode::Off,
    RgbMode::Static,
    RgbMode::Breath,
    RgbMode::Direct,
];

fn all_65_c0_del_c1() -> Vec<char> {
    (0x00u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80u32..=0x9F)
        .filter_map(char::from_u32)
        .collect()
}

fn design_locale(loc: UiLocale) -> niridesk_design::UiLocale {
    match loc {
        UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
        UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
    }
}

#[test]
fn compile_time_constants_and_const_fn_contracts_hold() {
    const {
        assert!(DEFAULT_ENE_BRIGHTNESS == 80);
        assert!(DEFAULT_ENE_BRIGHTNESS <= 100);
        assert!(WARM_WHITE_COLOR.r == 0xF4);
        assert!(WARM_WHITE_COLOR.g == 0xF4);
        assert!(WARM_WHITE_COLOR.b == 0xF0);
        assert!(ENE_BADGE_MAX_CHARS == 96);
        assert!(ENE_TOOLTIP_MAX_CHARS == 200);
        assert!(ENE_HEX_MAX_CHARS == 16);
        assert!(ENE_ERROR_MAX_CHARS == 200);

        assert!(is_ene_writable(false, Some(AccessStatus::ReadWrite)));
        assert!(!is_ene_writable(true, Some(AccessStatus::ReadWrite)));
        assert!(!is_ene_writable(false, Some(AccessStatus::ReadOnly)));
        assert!(!is_ene_writable(false, Some(AccessStatus::RootOnlyNeedsUdev)));
        assert!(!is_ene_writable(false, Some(AccessStatus::MissingNode)));
        assert!(!is_ene_writable(false, None));

        assert!(brightness_scale_opacity(RgbMode::Off) == 0.5);
        assert!(brightness_scale_opacity(RgbMode::Static) == 1.0);
        assert!(brightness_scale_opacity(RgbMode::Breath) == 1.0);
        assert!(brightness_scale_opacity(RgbMode::Direct) == 1.0);

        assert!(matches!(effective_sync_mode(RgbMode::Off), RgbMode::Static));
        assert!(matches!(effective_sync_mode(RgbMode::Static), RgbMode::Static));
        assert!(matches!(effective_sync_mode(RgbMode::Breath), RgbMode::Breath));
        assert!(matches!(effective_sync_mode(RgbMode::Direct), RgbMode::Direct));

        let accent = RgbColor::new(0x11, 0x22, 0x33);
        let secondary = RgbColor::new(0x44, 0x55, 0x66);
        assert!(color_for_source(ArgbColorSource::ThemeAccent, accent, secondary).r == 0x11);
        assert!(color_for_source(ArgbColorSource::ThemeSecondary, accent, secondary).g == 0x55);
        assert!(color_for_source(ArgbColorSource::WarmWhite, accent, secondary).b == 0xF0);
        assert!(theme_color_for_source(ArgbColorSource::ThemeAccent, accent, secondary).is_some());
        assert!(
            theme_color_for_source(ArgbColorSource::ThemeSecondary, accent, secondary).is_some()
        );
        assert!(theme_color_for_source(ArgbColorSource::WarmWhite, accent, secondary).is_none());
    }
}

#[test]
fn clamp_brightness_pct_guards_non_finite_subnormals_and_bounds() {
    let clamp: BrightnessClampFn = clamp_brightness_pct;
    let cases: &[(f64, u8, u8)] = &[
        (0.0, 50, 0),
        (-0.0, 50, 0),
        (0.4, 50, 0),
        (0.5, 50, 1),
        (42.6, 10, 43),
        (99.5, 10, 100),
        (100.0, 50, 100),
        (-15.0, 50, 0),
        (250.0, 50, 100),
        (1e-320, 50, 0),
        (f64::MIN_POSITIVE, 50, 0),
        (f64::EPSILON, 50, 0),
        (f64::MIN, 50, 0),
        (f64::MAX, 50, 100),
        (f64::NAN, 67, 67),
        (-f64::NAN, 67, 67),
        (f64::INFINITY, 67, 67),
        (f64::NEG_INFINITY, 180, 100),
        (f64::NAN, u8::MAX, 100),
        (f64::NAN, DEFAULT_ENE_BRIGHTNESS, 80),
    ];
    for &(raw, fallback, expected) in cases {
        assert_eq!(
            clamp(raw, fallback),
            expected,
            "clamp_brightness_pct({raw:?}, {fallback})"
        );
    }
}

#[test]
fn swatch_and_color_math_stay_finite_monotonic_and_clamped() {
    let mut prev = -1.0;
    for ch in 0u8..=255 {
        let u = rgb_channel_unit(ch);
        assert!(u.is_finite());
        assert!((0.0..=1.0).contains(&u));
        assert!(u > prev, "channel {ch} must be strictly monotonic");
        prev = u;
    }
    assert_eq!(rgb_channel_unit(0), 0.0);
    assert_eq!(rgb_channel_unit(255), 1.0);
    assert!((rgb_channel_unit(128) - (128.0 / 255.0)).abs() < 1e-9);

    let inner: ExtentFn = swatch_inner_extent;
    let border: ExtentFn = swatch_border_extent;
    let sizes = [i32::MIN, -100, -1, 0, 1, 2, 3, 4, 5, 20, 128, i32::MAX];
    let mut prev_in = 0.0;
    let mut prev_bd = 0.0;
    for s in sizes {
        let i_val = inner(s);
        let b_val = border(s);
        assert!(i_val.is_finite() && i_val >= 2.0);
        assert!(b_val.is_finite() && b_val >= 2.0);
        assert!(b_val >= i_val, "border extent must be >= inner for size {s}");
        assert!(i_val >= prev_in && b_val >= prev_bd);
        prev_in = i_val;
        prev_bd = b_val;
    }
    assert_eq!(inner(20), 18.0);
    assert_eq!(border(20), 19.0);
}

#[test]
fn writability_mode_and_color_sources_match_full_runtime_matrix() {
    for ro in [false, true] {
        for acc in ALL_ACCESS_STATES {
            let expected = !ro && matches!(acc, Some(AccessStatus::ReadWrite));
            assert_eq!(is_ene_writable(ro, acc), expected);
        }
    }

    for mode in ALL_RGB_MODES {
        let opacity = brightness_scale_opacity(mode);
        assert!(opacity.is_finite());
        assert_eq!(opacity, if matches!(mode, RgbMode::Off) { 0.5 } else { 1.0 });
        let synced = effective_sync_mode(mode);
        assert!(!matches!(synced, RgbMode::Off));
    }

    let accent = RgbColor::new(0x11, 0x22, 0x33);
    let secondary = RgbColor::new(0x44, 0x55, 0x66);
    assert_eq!(
        color_for_source(ArgbColorSource::ThemeAccent, accent, secondary),
        accent
    );
    assert_eq!(
        color_for_source(ArgbColorSource::ThemeSecondary, accent, secondary),
        secondary
    );
    assert_eq!(
        color_for_source(ArgbColorSource::WarmWhite, accent, secondary),
        WARM_WHITE_COLOR
    );
    assert_eq!(
        theme_color_for_source(ArgbColorSource::ThemeAccent, accent, secondary),
        Some(accent)
    );
    assert_eq!(
        theme_color_for_source(ArgbColorSource::ThemeSecondary, accent, secondary),
        Some(secondary)
    );
    assert_eq!(
        theme_color_for_source(ArgbColorSource::WarmWhite, accent, secondary),
        None
    );
}

#[test]
fn sanitize_ene_display_text_handles_17_bidi_65_controls_unicode_ws_and_truncation() {
    let controls = all_65_c0_del_c1();
    assert_eq!(controls.len(), 65);
    assert_eq!(BIDI_ALL_17.len(), 17);

    // Canonical 17 Bidi scalars are completely stripped individually and together.
    for ch in BIDI_ALL_17 {
        assert_eq!(sanitize_ene_display_text(&format!("x{ch}y"), 64), "xy", "bidi {ch:?}");
        assert_eq!(sanitize_ene_display_text(&ch.to_string(), 64), "", "bidi-only {ch:?}");
    }
    let bidi_str: String = BIDI_ALL_17.iter().collect();
    assert_eq!(sanitize_ene_display_text(&bidi_str, 64), "");

    // All 65 C0/DEL/C1 scalars individually: 6 whitespace controls become ' '; others vanish.
    for ch in &controls {
        let wrapped = format!("a{ch}b");
        let expected = if CONTROL_WS_6.contains(ch) { "a b" } else { "ab" };
        assert_eq!(sanitize_ene_display_text(&wrapped, 64), expected, "ctrl {ch:?}");
    }
    let mut ctrl_payload = String::from("hidraw5");
    for ch in &controls {
        ctrl_payload.push(*ch);
    }
    ctrl_payload.push_str("ENE");
    assert_eq!(sanitize_ene_display_text(&ctrl_payload, 64), "hidraw5 ENE");

    // All 18 non-control non-ASCII Unicode whitespace scalars individually and combined.
    let mut ws_payload = String::from("ENE");
    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert!(ws.is_whitespace() && !ws.is_control(), "expected non-control ws {ws:?}");
        assert_eq!(sanitize_ene_display_text(&format!("a{ws}b"), 64), "a b", "ws {ws:?}");
        assert_eq!(sanitize_ene_display_text(&ws.to_string(), 64), "", "ws-only {ws:?}");
        ws_payload.push(ws);
    }
    ws_payload.push_str("ARGB");
    assert_eq!(sanitize_ene_display_text(&ws_payload, 64), "ENE ARGB");

    // Mixed real-world hostile string.
    let raw = "  \u{202E}hidraw5\r\n\t\u{2066}ENE\u{0007}\u{200F}\u{061C}  ARGB\u{0085}\u{2069}  ";
    assert_eq!(sanitize_ene_display_text(raw, 64), "hidraw5 ENE ARGB");

    // Truncation boundaries, large caps, & scalar safety.
    assert_eq!(sanitize_ene_display_text("anything", 0), "");
    assert_eq!(sanitize_ene_display_text("abc", 1), "…");
    assert_eq!(sanitize_ene_display_text("a", 1), "a");
    assert_eq!(sanitize_ene_display_text("Alpha Beta", 6), "Alpha…");
    assert_eq!(sanitize_ene_display_text("Alpha   Beta", 7), "Alpha…");
    assert_eq!(sanitize_ene_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_ene_display_text("🎨🚀✨💡", 3), "🎨🚀…");
    assert_eq!(sanitize_ene_display_text("ok", usize::MAX), "ok");
    assert_eq!(sanitize_ene_display_text("ok", usize::MAX / 4 + 1), "ok");

    for cap in [
        ENE_HEX_MAX_CHARS,
        ENE_BADGE_MAX_CHARS,
        ENE_TOOLTIP_MAX_CHARS,
        ENE_ERROR_MAX_CHARS,
    ] {
        let exact = "x".repeat(cap);
        assert_eq!(sanitize_ene_display_text(&exact, cap), exact);
        let over = "x".repeat(cap + 1);
        let cut = sanitize_ene_display_text(&over, cap);
        assert_eq!(cut.chars().count(), cap);
        assert!(cut.ends_with('…'));
        let space_edge = format!("{} tail", "x".repeat(cap - 1));
        let space_cut = sanitize_ene_display_text(&space_edge, cap);
        assert!(space_cut.ends_with('…') && !space_cut.ends_with(" …"));
    }
}

#[test]
fn ene_action_tooltips_and_success_copy_pass_single_language_and_sanitize_inputs() {
    for loc in UiLocale::ALL {
        let d_loc = design_locale(loc);

        for ro in [false, true] {
            for acc in ALL_ACCESS_STATES {
                let (sync_tip, apply_tip) = ene_action_tooltips(ro, acc, loc);
                assert!(!sync_tip.is_empty() && !apply_tip.is_empty());
                assert_eq!(validate_single_language_copy(d_loc, sync_tip), Ok(()));
                assert_eq!(validate_single_language_copy(d_loc, apply_tip), Ok(()));
                if ro || !matches!(acc, Some(AccessStatus::ReadWrite)) {
                    assert_eq!(sync_tip, apply_tip);
                } else {
                    assert_ne!(sync_tip, apply_tip);
                }
            }
        }

        for mode in ALL_RGB_MODES {
            for (raw_br, expected_pct) in [(0u8, "0%"), (50, "50%"), (100, "100%"), (120, "100%"), (u8::MAX, "100%")] {
                let sync_msg = format_sync_success_copy("#11AAFF", mode, raw_br, loc);
                assert_eq!(validate_single_language_copy(d_loc, &sync_msg), Ok(()));
                assert!(sync_msg.contains(expected_pct));

                let apply_msg = format_apply_success_copy(mode, "#11AAFF", raw_br, loc);
                assert_eq!(validate_single_language_copy(d_loc, &apply_msg), Ok(()));
                if !matches!(mode, RgbMode::Off) {
                    assert!(apply_msg.contains(expected_pct));
                }
            }
        }

        // Hostile hex strings are stripped and capped at ENE_HEX_MAX_CHARS.
        let hostile_hex = format!("\u{202E}#11AA\nFF\x07{}", "Z".repeat(40));
        let sync_hostile = format_sync_success_copy(&hostile_hex, RgbMode::Static, 80, loc);
        let apply_hostile = format_apply_success_copy(RgbMode::Breath, &hostile_hex, 80, loc);
        for msg in [sync_hostile, apply_hostile] {
            assert!(!msg.contains('\n'));
            assert!(!msg.contains('\x07'));
            assert!(!msg.chars().any(is_bidi_or_invisible_format));
            assert!(msg.contains('…'));
        }
    }
}

#[test]
fn sanitized_rgb_errors_strip_hostile_payloads_cap_length_and_validate_locale() {
    let bidi_all: String = BIDI_ALL_17.iter().collect();
    let hostile_cli = format!("{bidi_all}\r\n\tbad\x07err\u{0085}{}", "X".repeat(260));
    let errors = [
        RgbError::PermissionDenied {
            path: PathBuf::from(format!("/dev/{bidi_all}hidraw5\nspoof")),
        },
        RgbError::DeviceNotFound("missing".into()),
        RgbError::RazerBusy { attempts: 3 },
        RgbError::Timeout { timeout_ms: 500 },
        RgbError::UnsupportedPollingRate(250),
        RgbError::Cli(hostile_cli),
        RgbError::Cli(format!("{bidi_all}\r\n\t\x00\x07\u{0085}")),
    ];

    for loc in UiLocale::ALL {
        let d_loc = design_locale(loc);

        for err in &errors {
            let msg = format_sanitized_rgb_error(err, loc);
            assert!(!msg.is_empty());
            assert!(msg.chars().count() <= ENE_ERROR_MAX_CHARS);
            assert!(!msg.contains('\n'));
            assert!(!msg.contains('\r'));
            assert!(!msg.contains('\x07'));
            assert!(!msg.chars().any(is_bidi_or_invisible_format));

            if !matches!(err, RgbError::PermissionDenied { .. } | RgbError::Cli(_)) {
                assert_eq!(validate_single_language_copy(d_loc, &msg), Ok(()));
            }
        }

        let clean_perm = format_sanitized_rgb_error(
            &RgbError::PermissionDenied {
                path: PathBuf::from("/dev/hidraw5"),
            },
            loc,
        );
        assert_eq!(validate_single_language_copy(d_loc, &clean_perm), Ok(()));

        // NOTE: format_rgb_error_copy prefixes RgbError::Cli(_) with localized context, so an
        // invisible-only CLI payload still produces a clean single-language message without panic.
        let invisible_cli = format_sanitized_rgb_error(&RgbError::Cli(bidi_all.clone()), loc);
        assert!(!invisible_cli.is_empty());
        assert!(!invisible_cli.chars().any(is_bidi_or_invisible_format));
    }
}

#[test]
fn clamp_brightness_and_swatch_extents_cover_rounding_and_extreme_boundaries() {
    let cases: &[(f64, u8, u8)] = &[
        (-0.49, 50, 0),
        (-0.5, 50, 0),
        (-0.51, 50, 0),
        (-1.0, 50, 0),
        (-1e-320, 50, 0),
        (0.5, 50, 1),
        (1.5, 50, 2),
        (2.5, 50, 3),
        (99.4, 50, 99),
        (99.5, 50, 100),
        (100.4, 50, 100),
        (100.5, 50, 100),
        (f64::INFINITY, 200, 100),
        (f64::INFINITY, u8::MAX, 100),
        (f64::NEG_INFINITY, 0, 0),
        (f64::NEG_INFINITY, 50, 50),
        (f64::from_bits(0x7ff8_0000_0000_0001), 37, 37),
    ];
    for &(raw, fallback, expected) in cases {
        assert_eq!(clamp_brightness_pct(raw, fallback), expected, "raw={raw:?} fb={fallback}");
    }

    assert_eq!(swatch_inner_extent(0), 2.0);
    assert_eq!(swatch_inner_extent(4), 2.0);
    assert_eq!(swatch_inner_extent(5), 3.0);
    assert_eq!(swatch_border_extent(0), 2.0);
    assert_eq!(swatch_border_extent(3), 2.0);
    assert_eq!(swatch_border_extent(4), 3.0);
    assert_eq!(swatch_inner_extent(i32::MIN), 2.0);
    assert_eq!(swatch_border_extent(i32::MIN), 2.0);
    assert_eq!(
        swatch_border_extent(i32::MAX) - swatch_inner_extent(i32::MAX),
        1.0
    );
}

#[test]
fn format_success_copy_handles_empty_hex_exact_limits_and_off_mode() {
    // Empty/invisible-only hex strings omit the empty slot and avoid double/dangling spaces.
    assert_eq!(
        format_sync_success_copy("", RgbMode::Static, 80, UiLocale::EnUs),
        "Synced NiriDesk theme accent (Static, 80% brightness)."
    );
    assert_eq!(
        format_sync_success_copy("\u{202E}\x07", RgbMode::Static, 80, UiLocale::ZhCn),
        "已同步主题强调色（静态常亮，亮度 80%）。"
    );
    assert_eq!(
        format_apply_success_copy(RgbMode::Static, "", 80, UiLocale::EnUs),
        "Applied ARGB: Static · 80% brightness."
    );
    assert_eq!(
        format_apply_success_copy(RgbMode::Static, "\u{202E}\x07", 80, UiLocale::ZhCn),
        "已应用主板 ARGB：静态常亮 · 亮度 80%。"
    );
    assert_eq!(
        format_apply_success_copy(RgbMode::Breath, "  \t\n", 50, UiLocale::EnUs),
        "Applied ARGB: Breath · 50% brightness."
    );

    let exact_hex = format!("#{}", "A".repeat(ENE_HEX_MAX_CHARS - 1));
    let sync_exact = format_sync_success_copy(&exact_hex, RgbMode::Static, 50, UiLocale::EnUs);
    assert!(sync_exact.contains(&exact_hex));
    assert!(!sync_exact.contains('…'));

    let over_hex = format!("#{}", "A".repeat(ENE_HEX_MAX_CHARS));
    let apply_over = format_apply_success_copy(RgbMode::Breath, &over_hex, 50, UiLocale::EnUs);
    assert!(apply_over.contains('…'));

    // RgbMode::Off ignores hostile hex and out-of-range brightness completely.
    for loc in UiLocale::ALL {
        let off_hostile = format_apply_success_copy(
            RgbMode::Off,
            "\u{202E}#BAD\nHEX\x07",
            u8::MAX,
            loc,
        );
        let off_clean = format_apply_success_copy(RgbMode::Off, "#000000", 0, loc);
        assert_eq!(off_hostile, off_clean);
        assert_eq!(validate_single_language_copy(design_locale(loc), &off_hostile), Ok(()));
    }
}

#[test]
fn sanitized_rgb_errors_cover_all_remaining_variants_and_truncation() {
    let hostile = "bad\u{202E}\r\n\t\x07\u{0085}\u{2066}err";
    let io_err = || std::io::Error::other(hostile);
    let json_err = serde_json::from_str::<u32>("{bad").unwrap_err();
    let variants = [
        RgbError::InvalidColor(hostile.into()),
        RgbError::OutOfRange {
            name: "brightness",
            value: u64::MAX,
            min: 0,
            max: 100,
        },
        RgbError::InvalidDpiStages(hostile.into()),
        RgbError::HidIo {
            path: PathBuf::from(format!("/dev/{hostile}")),
            source: io_err(),
        },
        RgbError::Ioctl {
            op: "HIDIOCGFEATURE",
            path: PathBuf::from(format!("/dev/{hostile}")),
            source: io_err(),
        },
        RgbError::ShortTransfer {
            expected: 64,
            actual: 0,
        },
        RgbError::RazerCrcMismatch {
            expected: 0xAA,
            actual: 0x55,
        },
        RgbError::RazerCommandError {
            class: 0x0F,
            id: 0x02,
            status: "failed",
        },
        RgbError::RazerMalformedResponse(hostile.into()),
        RgbError::InvalidDescriptor(hostile.into()),
        RgbError::Io(io_err()),
        RgbError::Json(json_err),
    ];

    for loc in UiLocale::ALL {
        for err in &variants {
            let msg = format_sanitized_rgb_error(err, loc);
            assert!(!msg.is_empty());
            assert!(msg.chars().count() <= ENE_ERROR_MAX_CHARS);
            assert!(!msg.contains('\r'));
            assert!(!msg.contains('\n'));
            assert!(!msg.contains('\x07'));
            assert!(!msg.chars().any(is_bidi_or_invisible_format));
        }

        let long_msg = format_sanitized_rgb_error(
            &RgbError::Cli("Z".repeat(ENE_ERROR_MAX_CHARS + 50)),
            loc,
        );
        match loc {
            UiLocale::ZhCn => {
                // ZhCn uses a fixed generic message without echoing raw CLI text.
                assert_eq!(
                    validate_single_language_copy(design_locale(loc), &long_msg),
                    Ok(())
                );
                assert!(long_msg.chars().count() < ENE_ERROR_MAX_CHARS);
                assert!(!long_msg.contains('Z'));
            }
            UiLocale::EnUs => {
                assert_eq!(long_msg.chars().count(), ENE_ERROR_MAX_CHARS);
                assert!(long_msg.ends_with('…'));
            }
        }
    }
}
