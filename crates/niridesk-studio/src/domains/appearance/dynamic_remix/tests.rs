//! Pure-Rust unit tests for `dynamic_remix/`: compile-time seed/Bidi contracts, bounded
//! 1/2/3/4-channel `Pixbuf` RGBA decoding (including rowstride padding and overflow rejection),
//! non-finite / negative-zero metric clamping, WCAG/APCA contrast shield badge formatting,
//! EN/ZH single-language purity checks, and fallback seed normalization.
//!
//! - **What this file owns**: Offline deterministic unit tests for `decode_and_metrics.rs`.
//! - **What this file does NOT own**: GTK widget construction (`card_build.rs`), signal wiring
//!   (`wiring.rs`), or `Pixbuf::from_file_at_scale` filesystem decoding.
//! - **Runtime guarantees**: Zero GTK/Wayland/GPU display requirement, zero `env::set_var`, and
//!   zero hardcoded host paths.

use std::collections::BTreeSet;

use niridesk_design::{
    ColorMode, ContrastShieldReport, ContrastTierMetric, CornerProfile, DynamicVariant,
    EyeCareMode, MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE, MIN_HUE_NUDGE_DEG, Rgb,
    compute_contrast_shield, solve_dynamic_theme_tuned, tr, validate_single_language_copy,
};
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::decode_and_metrics::{
    DEFAULT_FALLBACK_SEEDS, clamp_metric_non_neg, format_contrast_shield_badge_from_report,
    format_tier_metric_text, normalized_five_seeds, pixbuf_channels_to_rgba,
};

type ClampCase = (f64, f64, f64);
type OverflowCase = (&'static str, usize, usize, usize, usize);
type SeedInput = &'static str;

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const C0_C1_CONTROLS: [char; 8] = [
    '\x00', '\x07', '\x08', '\x1B', '\x1F', '\x7F', '\u{0080}', '\u{009B}',
];

const UNICODE_WHITESPACE: [char; 8] = [
    '\u{00A0}', '\u{1680}', '\u{2003}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

const fn is_strictly_ascending_chars(chars: [char; 17]) -> bool {
    let mut i = 1;
    while i < chars.len() {
        if chars[i] <= chars[i - 1] {
            return false;
        }
        i += 1;
    }
    true
}

fn make_metric(
    surface_name: &'static str,
    wcag_ratio: f64,
    apca_abs_lc: f64,
    passes_aaa: bool,
) -> ContrastTierMetric {
    ContrastTierMetric {
        surface_name,
        wcag_ratio,
        apca_abs_lc,
        passes_aa: wcag_ratio >= 4.5,
        passes_aaa,
    }
}

fn make_report(
    background: ContrastTierMetric,
    surface_card: ContrastTierMetric,
    surface_high: ContrastTierMetric,
) -> ContrastShieldReport {
    let min_wcag_ratio = background
        .wcag_ratio
        .min(surface_card.wcag_ratio)
        .min(surface_high.wcag_ratio);
    let min_apca_abs_lc = background
        .apca_abs_lc
        .min(surface_card.apca_abs_lc)
        .min(surface_high.apca_abs_lc);
    let all_pass_aa = background.passes_aa && surface_card.passes_aa && surface_high.passes_aa;
    let all_pass_aaa =
        background.passes_aaa && surface_card.passes_aaa && surface_high.passes_aaa;
    ContrastShieldReport {
        background,
        surface_card,
        surface_high,
        min_wcag_ratio,
        min_apca_abs_lc,
        all_pass_aa,
        all_pass_aaa,
    }
}

#[test]
fn fallback_seeds_and_bidi_table_satisfy_compile_time_contracts() {
    const {
        assert!(DEFAULT_FALLBACK_SEEDS.len() == 5);
        assert!(CANONICAL_17_BIDI.len() == 17);
        assert!(is_strictly_ascending_chars(CANONICAL_17_BIDI));
        assert!(UiLocale::ALL.len() == 2);
        assert!(MIN_HUE_NUDGE_DEG < 0.0 && MAX_HUE_NUDGE_DEG > 0.0);
        assert!(MIN_CHROMA_SCALE > 0.0 && MIN_CHROMA_SCALE < 1.0 && MAX_CHROMA_SCALE > 1.0);
    }

    for ch in CANONICAL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch), "missing bidi char {ch:?}");
    }

    let mut seen = BTreeSet::new();
    for hex in DEFAULT_FALLBACK_SEEDS {
        assert_eq!(hex.len(), 7, "unexpected seed len: {hex}");
        assert!(hex.starts_with('#'), "missing leading #: {hex}");
        assert!(seen.insert(hex), "duplicate fallback seed: {hex}");
        assert_eq!(Rgb::from_hex(hex).ok(), Some(Rgb::hex(hex)));
    }
}

#[test]
fn pixbuf_channels_to_rgba_converts_all_four_layouts_with_stride_padding() {
    // 1-channel grayscale (2x2 image, stride 5 with canary padding bytes 0xAA / 0x55)
    let gray = [10u8, 200, 0xAA, 0xAA, 0xAA, 50, 255, 0x55, 0x55, 0x55];
    assert_eq!(
        pixbuf_channels_to_rgba(&gray, 2, 2, 1, 5),
        Some(vec![
            10, 10, 10, 255, 200, 200, 200, 255, 50, 50, 50, 255, 255, 255, 255, 255,
        ])
    );

    // 2-channel gray+alpha (2x2 image, stride 6 with canary padding)
    let gray_alpha = [
        42u8, 128, 250, 0, 0xAA, 0xBB, 0, 255, 199, 17, 0xCC, 0xDD,
    ];
    assert_eq!(
        pixbuf_channels_to_rgba(&gray_alpha, 2, 2, 2, 6),
        Some(vec![
            42, 42, 42, 128, 250, 250, 250, 0, 0, 0, 0, 255, 199, 199, 199, 17,
        ])
    );

    // 3-channel RGB (2x2 image, stride 8 with canary padding)
    let rgb = [
        1u8, 2, 3, 4, 5, 6, 0xEE, 0xFF, 7, 8, 9, 10, 11, 12, 0xDE, 0xAD,
    ];
    assert_eq!(
        pixbuf_channels_to_rgba(&rgb, 2, 2, 3, 8),
        Some(vec![
            1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255,
        ])
    );

    // 4-channel RGBA (2x2 image, stride 10 with canary padding)
    let rgba = [
        1u8, 2, 3, 4, 5, 6, 7, 8, 0xFE, 0xED, 9, 10, 11, 12, 13, 14, 15, 16, 0xBA, 0xAD,
    ];
    assert_eq!(
        pixbuf_channels_to_rgba(&rgba, 2, 2, 4, 10),
        Some(vec![
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
        ])
    );

    // Single-row (`h == 1`) needs only `row_bytes`, even when `rowstride > row_bytes`.
    assert_eq!(
        pixbuf_channels_to_rgba(&[9, 8, 7], 1, 1, 3, 64),
        Some(vec![9, 8, 7, 255])
    );
    // Exact fit vs trailing extra bytes beyond `required`.
    assert_eq!(
        pixbuf_channels_to_rgba(&[4, 5, 6, 7, 99, 98, 97], 1, 1, 4, 4),
        Some(vec![4, 5, 6, 7])
    );
}

#[test]
fn pixbuf_channels_to_rgba_rejects_invalid_and_overflow_bounds() {
    // Zero dimensions & invalid channel counts
    assert_eq!(pixbuf_channels_to_rgba(&[], 0, 1, 3, 0), None);
    assert_eq!(pixbuf_channels_to_rgba(&[], 1, 0, 3, 3), None);
    assert_eq!(pixbuf_channels_to_rgba(&[], 0, 0, 4, 0), None);
    for bad_ch in [0, 5, 8, usize::MAX] {
        let buf = [1u8; 32];
        assert_eq!(
            pixbuf_channels_to_rgba(&buf, 1, 1, bad_ch, bad_ch),
            None,
            "bad_ch={bad_ch}"
        );
    }

    // Off-by-one rowstride smaller than `w * channels` across all 4 valid channel counts.
    for ch in 1..=4 {
        let row_bytes = 2 * ch;
        let buf = [0u8; 32];
        assert_eq!(
            pixbuf_channels_to_rgba(&buf, 2, 1, ch, row_bytes - 1),
            None,
            "stride-1 ch={ch}"
        );
        assert!(pixbuf_channels_to_rgba(&buf, 2, 1, ch, row_bytes).is_some());
    }

    // Off-by-one truncated buffer on single-row and multi-row images.
    assert_eq!(pixbuf_channels_to_rgba(&[1, 2], 1, 1, 3, 3), None);
    assert_eq!(pixbuf_channels_to_rgba(&[1, 2, 3, 4, 5], 2, 2, 1, 4), None);
    assert!(pixbuf_channels_to_rgba(&[1, 2, 3, 4, 5, 6], 2, 2, 1, 4).is_some());

    // Integer overflow boundaries for `w * channels`, `rowstride * (h - 1)`, `required`, `rgba_cap`.
    let overflows: &[OverflowCase] = &[
        ("w*ch overflow", usize::MAX, 1, 2, usize::MAX),
        ("rowstride*(h-1) overflow", 1, 2, 1, usize::MAX),
        ("rowstride*(h-1) mid overflow", 1, 3, 1, usize::MAX / 2 + 1),
        ("rgba_cap overflow", usize::MAX / 4 + 1, 1, 1, usize::MAX / 4 + 1),
        ("all max overflow", usize::MAX, usize::MAX, 4, usize::MAX),
    ];
    for &(label, w, h, ch, stride) in overflows {
        assert_eq!(pixbuf_channels_to_rgba(&[0u8; 8], w, h, ch, stride), None, "{label}");
    }
}

#[test]
fn clamp_metric_non_neg_handles_non_finite_negative_zero_and_bounds() {
    let cases: &[ClampCase] = &[
        (7.5, 21.0, 7.5),
        (0.0, 21.0, 0.0),
        (21.0, 21.0, 21.0),
        (-3.0, 21.0, 0.0),
        (99.0, 21.0, 21.0),
        (f64::MIN, 21.0, 0.0),
        (f64::MAX, 21.0, 21.0),
        (f64::MIN_POSITIVE, 21.0, f64::MIN_POSITIVE),
        (f64::EPSILON, 21.0, f64::EPSILON),
        (f64::from_bits(1), 21.0, f64::from_bits(1)),
        (f64::NAN, 21.0, 0.0),
        (f64::INFINITY, 21.0, 0.0),
        (f64::NEG_INFINITY, 21.0, 0.0),
        (5.0, -1.0, 0.0),
        (5.0, -0.0, 0.0),
        (5.0, 0.0, 0.0),
        (5.0, f64::NAN, 0.0),
        (5.0, f64::INFINITY, 0.0),
        (5.0, f64::NEG_INFINITY, 0.0),
    ];

    for &(val, max, expected) in cases {
        let got = clamp_metric_non_neg(val, max);
        assert!(got.is_finite(), "non-finite for val={val:?}, max={max:?}");
        assert_eq!(got, expected, "val={val:?}, max={max:?}");
    }

    // `-0.0` is normalized to `+0.0` so `format!("{wcag:.1}")` never emits `"-0.0"`.
    let neg_zero = clamp_metric_non_neg(-0.0, 21.0);
    assert_eq!(neg_zero, 0.0);
    assert!(neg_zero.is_sign_positive());
    assert_eq!(format!("{neg_zero:.1}"), "0.0");

    // Negative values clamped to zero also remain `+0.0`.
    let clamped_neg = clamp_metric_non_neg(-3.0, 21.0);
    assert!(clamped_neg.is_sign_positive());
    assert_eq!(format!("{clamped_neg:.1}"), "0.0");
}

#[test]
fn format_contrast_shield_badge_covers_all_tiers_non_finite_and_min_metrics() {
    let aaa = make_report(
        make_metric("background", 12.0, 96.0, true),
        make_metric("surface_card", 8.4, 82.0, true),
        make_metric("surface_high", 7.5, 76.0, true),
    );
    assert_eq!(
        format_contrast_shield_badge_from_report(&aaa, UiLocale::EnUs),
        "WCAG AAA 7.5:1 · APCA Lc 76"
    );
    assert_eq!(
        format_contrast_shield_badge_from_report(&aaa, UiLocale::ZhCn),
        "WCAG AAA 7.5:1 · APCA Lc 76"
    );

    let aa = make_report(
        make_metric("background", 7.5, 75.0, true),
        make_metric("surface_card", 5.2, 62.5, false),
        make_metric("surface_high", 4.6, 58.0, false),
    );
    assert_eq!(
        format_contrast_shield_badge_from_report(&aa, UiLocale::EnUs),
        "WCAG AA 4.6:1 · APCA Lc 58"
    );
    assert_eq!(
        format_contrast_shield_badge_from_report(&aa, UiLocale::ZhCn),
        "WCAG AA 4.6:1 · APCA Lc 58"
    );

    let low = make_report(
        make_metric("background", 3.1, 34.0, false),
        make_metric("surface_card", 3.2, 35.0, false),
        make_metric("surface_high", 3.0, 32.0, false),
    );
    assert_eq!(
        format_contrast_shield_badge_from_report(&low, UiLocale::ZhCn),
        "对比度偏低 3.0:1 · APCA Lc 32"
    );
    assert_eq!(
        format_contrast_shield_badge_from_report(&low, UiLocale::EnUs),
        "Low Contrast 3.0:1 · APCA Lc 32"
    );

    // Weakest checked surface (`surface_high` at `3.1:1`, `Lc 34`) governs both tier and metrics.
    let mismatch = make_report(
        make_metric("background", 12.0, 96.0, true),
        make_metric("surface_card", 8.4, 82.0, true),
        make_metric("surface_high", 3.1, 34.0, false),
    );
    assert!(!mismatch.all_pass_aa);
    assert_eq!(mismatch.min_wcag_ratio, 3.1);
    assert_eq!(
        format_contrast_shield_badge_from_report(&mismatch, UiLocale::EnUs),
        "Low Contrast 3.1:1 · APCA Lc 34"
    );
    assert_eq!(
        format_contrast_shield_badge_from_report(&mismatch, UiLocale::ZhCn),
        "对比度偏低 3.1:1 · APCA Lc 34"
    );

    // Inconsistent `all_pass_aaa` / `all_pass_aa` flags cannot override a sub-threshold min ratio or NaN tier.
    let mut forged_pass = mismatch;
    forged_pass.all_pass_aaa = true;
    forged_pass.all_pass_aa = true;
    assert_eq!(
        format_contrast_shield_badge_from_report(&forged_pass, UiLocale::EnUs),
        "Low Contrast 3.1:1 · APCA Lc 34"
    );

    let mut nan_tier = aaa;
    nan_tier.background.wcag_ratio = f64::NAN;
    assert_eq!(
        format_contrast_shield_badge_from_report(&nan_tier, UiLocale::EnUs),
        "Low Contrast 7.5:1 · APCA Lc 76"
    );

    // Non-finite, negative-zero, and overflowed metrics clamp safely to `+0.0`.
    let neg_zero_report = make_report(
        make_metric("background", 12.0, 96.0, true),
        make_metric("surface_card", 8.4, 82.0, true),
        make_metric("surface_high", -0.0, -0.0, false),
    );
    assert_eq!(
        format_contrast_shield_badge_from_report(&neg_zero_report, UiLocale::EnUs),
        "Low Contrast 0.0:1 · APCA Lc 0"
    );

    let broken = make_report(
        make_metric("background", f64::NAN, f64::INFINITY, false),
        make_metric("surface_card", f64::NEG_INFINITY, 999.0, false),
        make_metric("surface_high", 25.0, -5.0, false),
    );
    assert_eq!(
        format_contrast_shield_badge_from_report(&broken, UiLocale::EnUs),
        "Low Contrast 0.0:1 · APCA Lc 0"
    );

    for loc in UiLocale::ALL {
        for report in [aaa, aa, low, mismatch, forged_pass, nan_tier, neg_zero_report, broken] {
            let badge = format_contrast_shield_badge_from_report(&report, loc);
            assert!(
                badge.chars().all(|c| !c.is_control() && !is_bidi_or_invisible_format(c)),
                "control/bidi in badge: {badge:?}"
            );
            assert!(
                !badge.contains("-0.0"),
                "negative zero leaked in badge: {badge:?}"
            );
            assert_eq!(
                validate_single_language_copy(loc, &badge),
                Ok(()),
                "badge copy violation ({loc:?}): {badge:?}"
            );
        }
    }
}

#[test]
fn format_tier_metric_text_bounds_rounding_and_accurate_tier_marks() {
    assert_eq!(
        format_tier_metric_text("Bg", 12.0, 96.2, true),
        "Bg AAA 12.0:1 · Lc 96"
    );
    assert_eq!(
        format_tier_metric_text("Bg", 7.0, 75.0, true),
        "Bg AAA 7.0:1 · Lc 75"
    );
    // `passes_aaa = true` cannot promote a sub-AAA ratio (`< 7.0`) or `NaN` to `AAA`.
    assert_eq!(
        format_tier_metric_text("Card", 6.9, 72.0, true),
        "Card AA 6.9:1 · Lc 72"
    );
    assert_eq!(
        format_tier_metric_text("Bg", 8.4, 82.0, false),
        "Bg AA 8.4:1 · Lc 82"
    );
    assert_eq!(
        format_tier_metric_text("Card", 5.25, 62.5, false),
        "Card AA 5.2:1 · Lc 63"
    );
    assert_eq!(
        format_tier_metric_text("Card", 4.5, 55.0, false),
        "Card AA 4.5:1 · Lc 55"
    );
    assert_eq!(
        format_tier_metric_text("High", 25.0, 120.4, true),
        "High AAA 21.0:1 · Lc 120"
    );
    // Finite sub-AA ratios classify as `< AA` instead of falsely stamping `AA`.
    assert_eq!(
        format_tier_metric_text("Bg", -5.0, -10.0, false),
        "Bg < AA 0.0:1 · Lc 0"
    );
    assert_eq!(
        format_tier_metric_text("High", 3.1, 34.0, false),
        "High < AA 3.1:1 · Lc 34"
    );
    assert_eq!(
        format_tier_metric_text("High", 3.1, 34.0, true),
        "High < AA 3.1:1 · Lc 34"
    );
    // Non-finite WCAG ratios classify as `--` (invalid / unavailable).
    assert_eq!(
        format_tier_metric_text("Bg", f64::NAN, f64::INFINITY, false),
        "Bg -- 0.0:1 · Lc 0"
    );
    assert_eq!(
        format_tier_metric_text("Bg", f64::INFINITY, 50.0, true),
        "Bg -- 0.0:1 · Lc 50"
    );
    assert_eq!(
        format_tier_metric_text("Bg", f64::NEG_INFINITY, 50.0, false),
        "Bg -- 0.0:1 · Lc 50"
    );
    // Negative zero normalizes to `+0.0` (`0.0:1`, never `-0.0:1`).
    assert_eq!(
        format_tier_metric_text("Bg", -0.0, -0.0, false),
        "Bg < AA 0.0:1 · Lc 0"
    );

    for loc in UiLocale::ALL {
        for (zh, en) in [("背景", "Bg"), ("卡片", "Card"), ("浮层", "High")] {
            let lbl = tr(loc, zh, en);
            for (wcag, lc, passes_aaa) in [
                (8.4, 82.0, true),
                (5.2, 62.5, false),
                (3.1, 34.0, false),
                (f64::NAN, 0.0, false),
                (-0.0, -0.0, false),
            ] {
                let txt = format_tier_metric_text(lbl, wcag, lc, passes_aaa);
                assert!(!txt.contains("-0.0"), "negative zero leaked: {txt:?}");
                assert_eq!(
                    validate_single_language_copy(loc, &txt),
                    Ok(()),
                    "tier copy violation ({loc:?}): {txt:?}"
                );
            }
        }
    }
}

#[test]
fn normalized_five_seeds_handles_lengths_malformed_hex_bidi_controls_and_whitespace() {
    let defaults = DEFAULT_FALLBACK_SEEDS.map(Rgb::hex);

    // Empty and short slices preserve fallback slots.
    assert_eq!(normalized_five_seeds(&[]), defaults);
    let partial = normalized_five_seeds(&["#112233".to_string(), "not-a-color".to_string()]);
    assert_eq!(partial[0], Rgb::hex("#112233"));
    assert_eq!(partial[1..], defaults[1..]);

    // Case-insensitivity, optional `#`, ASCII whitespace trimming, and truncation past 5.
    let over: Vec<String> = [
        "#aAbBcC",
        "112233",
        "  #445566\t\r\n",
        "#778899",
        "#abcdef",
        "#000000",
        "#ffffff",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    assert_eq!(
        normalized_five_seeds(&over),
        [
            Rgb::hex("#aabbcc"),
            Rgb::hex("#112233"),
            Rgb::hex("#445566"),
            Rgb::hex("#778899"),
            Rgb::hex("#abcdef"),
        ]
    );

    // Malformed hex shapes always fall back cleanly.
    let malformed: &[SeedInput] = &[
        "",
        "   ",
        "#123",
        "#12345",
        "#1234567",
        "#12345678",
        "##112233",
        "###112233",
        "+1+2+3",
        "+11223",
        "00 000",
        "#   fff",
        "ZZ00FF",
        "#11223g",
        "rgb(1,2,3)",
    ];
    for &bad in malformed {
        let seeds = normalized_five_seeds(&[bad.to_string()]);
        assert_eq!(seeds, defaults, "expected fallback for malformed {bad:?}");
    }

    // All 17 canonical Bidi/invisible format chars rejected at prefix, middle, and suffix.
    for ch in CANONICAL_17_BIDI {
        for variant in [
            format!("{ch}#112233"),
            format!("#11{ch}2233"),
            format!("#112233{ch}"),
        ] {
            let seeds = normalized_five_seeds(std::slice::from_ref(&variant));
            assert_eq!(seeds, defaults, "bidi accepted: {variant:?}");
        }
    }

    // C0/C1 controls rejected at prefix, middle, and suffix.
    for ctrl in C0_C1_CONTROLS {
        for variant in [
            format!("{ctrl}#112233"),
            format!("#11{ctrl}2233"),
            format!("#112233{ctrl}"),
        ] {
            let seeds = normalized_five_seeds(std::slice::from_ref(&variant));
            assert_eq!(seeds, defaults, "control accepted: {variant:?}");
        }
    }

    // Leading/trailing Unicode `White_Space` is trimmed by `Rgb::from_hex`, while internal
    // Unicode whitespace is rejected.
    for ws in UNICODE_WHITESPACE {
        let padded = format!("{ws}#112233{ws}");
        assert_eq!(normalized_five_seeds(&[padded])[0], Rgb::hex("#112233"), "ws pad {ws:?}");
        let internal = format!("#11{ws}2233");
        assert_eq!(normalized_five_seeds(&[internal]), defaults, "ws internal {ws:?}");
    }
}

#[test]
fn contrast_shield_from_solved_themes_stays_finite_and_locale_pure() {
    let seed = Rgb::hex(DEFAULT_FALLBACK_SEEDS[0]);
    let tune_extremes = [
        (MIN_HUE_NUDGE_DEG, MIN_CHROMA_SCALE),
        (0.0, 1.0),
        (MAX_HUE_NUDGE_DEG, MAX_CHROMA_SCALE),
    ];

    for variant in [
        DynamicVariant::TonalSpot,
        DynamicVariant::Vibrant,
        DynamicVariant::Expressive,
        DynamicVariant::Neutral,
    ] {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for (hue_nudge, chroma_scale) in tune_extremes {
                let theme = solve_dynamic_theme_tuned(
                    seed,
                    variant,
                    mode,
                    EyeCareMode::Standard,
                    CornerProfile::SoftTactile,
                    hue_nudge,
                    chroma_scale,
                    true,
                );
                let report = compute_contrast_shield(&theme);
                assert!(report.min_wcag_ratio.is_finite() && report.min_wcag_ratio >= 1.0);
                assert!(report.min_apca_abs_lc.is_finite() && report.min_apca_abs_lc >= 0.0);
                for loc in UiLocale::ALL {
                    let badge = format_contrast_shield_badge_from_report(&report, loc);
                    assert!(!badge.contains("NaN") && !badge.contains("inf"));
                    assert_eq!(
                        validate_single_language_copy(loc, &badge),
                        Ok(()),
                        "solved theme badge ({variant:?}/{mode:?}/{loc:?}): {badge:?}"
                    );
                }
            }
        }
    }
}
