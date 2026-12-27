//! Unit tests for the dynamic color-field OKLCH solver, Contrast Shield, ANSI corridors,
//! variant/preset ID parsing, seed tuning, dual-polarity synthesis, and cache integration.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::contrast::{Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL};
use crate::i18n::{UiLocale, validate_single_language_copy};
use crate::presets::all_presets;
use crate::tokens::{
    ColorMode, CornerProfile, EyeCareMode, MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE,
    MIN_OPACITY_OVERRIDE,
};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}', '\u{00A0}',
    '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
    '\u{2028}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for b in 0x00u8..=0x1F {
        out.push(char::from(b));
    }
    out.push(char::from(0x7F));
    for b in 0x80u8..=0x9F {
        out.push(char::from(b));
    }
    out
}

/// RAII temporary directory isolated by PID + monotonic atomic counter.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("{prefix}-{pid}-{id}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn base_request(seed: Rgb, variant: DynamicVariant, mode: ColorMode) -> DynamicThemeRequest {
    DynamicThemeRequest {
        seed,
        variant,
        mode,
        eye_care: EyeCareMode::Comfort,
        corner_profile: CornerProfile::SoftTactile,
        reduced_motion: false,
        opacity_override: None,
        font_scale: None,
        optical_frost_ring: true,
    }
}

#[test]
fn dynamic_solver_passes_wcag_aaa_light_ladder_and_ansi_corridors_across_all_variants() {
    let test_seeds = [
        Rgb::hex("#39c5bb"), // Miku cyan
        Rgb::hex("#ff2a85"), // neon magenta
        Rgb::hex("#ffd000"), // harsh yellow
        Rgb::hex("#1e3aff"), // deep blue
        Rgb::hex("#050505"), // near black
        Rgb::hex("#fafafa"), // near white
    ];

    for variant in DynamicVariant::ALL {
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, variant.label(UiLocale::ZhCn)).is_ok()
        );
        assert!(
            validate_single_language_copy(UiLocale::EnUs, variant.label(UiLocale::EnUs)).is_ok()
        );

        for seed in test_seeds {
            for mode in ColorMode::ALL {
                let req = base_request(seed, variant, mode);
                let theme = resolve_dynamic_theme(&req);
                let r = &theme.roles;

                // Single-language label check.
                assert!(validate_single_language_copy(UiLocale::ZhCn, &theme.label_zh).is_ok());
                assert!(validate_single_language_copy(UiLocale::EnUs, &theme.label_en).is_ok());

                // Round-trip dynamic preset ID.
                assert_eq!(parse_dynamic_preset_id(&theme.preset_id), Some((variant, seed)));

                // Hard WCAG AAA >= 7.0:1 across all 6 opaque tiers.
                for surf in [
                    r.surface_sunken,
                    r.background,
                    r.surface_low,
                    r.surface_card,
                    r.surface_high,
                    r.surface_highest,
                ] {
                    assert!(
                        r.ink.contrast_ratio(surf) >= WCAG_AAA_NORMAL,
                        "ink AAA failed for {variant:?} {seed:?} {mode:?}"
                    );
                }
                assert!(r.accent.contrast_ratio(r.surface_card) >= WCAG_AA_NORMAL);
                assert!(r.ink_muted.contrast_ratio(r.surface_card) >= WCAG_AA_NORMAL);
                assert!(r.error.contrast_ratio(r.surface_card) >= WCAG_AA_NORMAL);

                // Strictly ascending 6-tier luminance ladder in both Dark and Light.
                let lums = [
                    r.surface_sunken.relative_luminance(),
                    r.background.relative_luminance(),
                    r.surface_low.relative_luminance(),
                    r.surface_card.relative_luminance(),
                    r.surface_high.relative_luminance(),
                    r.surface_highest.relative_luminance(),
                ];
                for pair in lums.windows(2) {
                    assert!(
                        pair[0] < pair[1],
                        "elevation ladder not ascending for {variant:?} {mode:?}: {lums:?}"
                    );
                }

                // ANSI 6 chromatic slots maintain >= 7.0:1 AND ±12° hue corridors (when chromatic).
                let ansi_checks = [
                    (r.ansi.normal_red, 27.0),
                    (r.ansi.normal_green, 145.0),
                    (r.ansi.normal_yellow, 92.0),
                    (r.ansi.normal_blue, 258.0),
                    (r.ansi.normal_magenta, 328.0),
                    (r.ansi.normal_cyan, 200.0),
                ];
                for (slot, canon_h) in ansi_checks {
                    assert!(
                        slot.contrast_ratio(r.background) >= WCAG_AAA_NORMAL,
                        "ANSI AAA failed for {variant:?} {seed:?} {mode:?}"
                    );
                    if variant != DynamicVariant::Monochrome {
                        let (_, c, h) = slot.to_oklch();
                        if c > 0.03 {
                            assert!(
                                hue_distance_deg(h, canon_h) <= 13.5,
                                "ANSI hue corridor breached ({h} vs {canon_h}) for {variant:?} {seed:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    // Static 19 presets remain untouched.
    assert_eq!(all_presets().len(), 19);
}

#[test]
fn tuned_solver_and_contrast_shield_preserve_aaa_across_extremes() {
    let seed = Rgb::hex("#39c5bb");
    let base = resolve_dynamic_theme(&base_request(seed, DynamicVariant::TonalSpot, ColorMode::Dark));
    let neutral_tuned = solve_dynamic_theme_tuned(
        seed,
        DynamicVariant::TonalSpot,
        ColorMode::Dark,
        EyeCareMode::Comfort,
        CornerProfile::SoftTactile,
        0.0,
        1.0,
        true,
    );
    assert_eq!(base.roles.accent, neutral_tuned.roles.accent);
    assert_eq!(base.roles.background, neutral_tuned.roles.background);

    let tuned_std = solve_dynamic_theme_tuned(
        seed,
        DynamicVariant::TonalSpot,
        ColorMode::Dark,
        EyeCareMode::Standard,
        CornerProfile::SoftTactile,
        15.0,
        1.1,
        true,
    );
    let tuned_warm = solve_dynamic_theme_tuned(
        seed,
        DynamicVariant::TonalSpot,
        ColorMode::Dark,
        EyeCareMode::NightWarm,
        CornerProfile::SoftTactile,
        15.0,
        1.1,
        true,
    );
    assert_eq!(tuned_std.eye_care, EyeCareMode::Standard);
    assert_eq!(tuned_warm.eye_care, EyeCareMode::NightWarm);
    assert_ne!(
        tuned_std.roles.background, tuned_warm.roles.background,
        "EyeCareMode must affect solved dynamic colors even with hue/chroma tuning"
    );

    // NaN/Inf inputs gracefully sanitize to neutral defaults.
    assert_eq!(nudge_and_scale_seed(seed, f64::NAN, f64::INFINITY), seed);

    for variant in DynamicVariant::ALL {
        for mode in ColorMode::ALL {
            for (nudge, scale) in [(-30.0, 0.50), (0.0, 1.0), (30.0, 1.35)] {
                let theme = solve_dynamic_theme_tuned(
                    seed,
                    variant,
                    mode,
                    EyeCareMode::Comfort,
                    CornerProfile::ArchitecturalCrisp,
                    nudge,
                    scale,
                    true,
                );
                let shield = compute_contrast_shield(&theme);
                assert!(
                    shield.all_pass_aaa,
                    "Contrast Shield AAA breached for {variant:?} {mode:?} nudge={nudge} scale={scale}: min={:.2}",
                    shield.min_wcag_ratio
                );
                assert!(shield.min_apca_abs_lc >= 60.0);
                assert!(shield.background.wcag_ratio >= WCAG_AAA_NORMAL);
                assert!(shield.surface_card.wcag_ratio >= WCAG_AAA_NORMAL);
                assert!(shield.surface_high.wcag_ratio >= WCAG_AAA_NORMAL);
            }
        }
    }
}

#[test]
fn dynamic_variant_slugs_serde_and_adversarial_inputs() {
    for variant in DynamicVariant::ALL {
        let slug = variant.as_str();
        assert_eq!(DynamicVariant::from_slug(slug), Some(variant));
        assert_eq!(
            DynamicVariant::from_slug(&slug.to_ascii_uppercase().replace('_', "-")),
            Some(variant)
        );
    }

    // Supported aliases and Unicode whitespace trimming.
    assert_eq!(
        DynamicVariant::from_slug("tonalspot"),
        Some(DynamicVariant::TonalSpot)
    );
    assert_eq!(DynamicVariant::from_slug("tonal"), Some(DynamicVariant::TonalSpot));
    assert_eq!(DynamicVariant::from_slug("default"), Some(DynamicVariant::TonalSpot));
    assert_eq!(DynamicVariant::from_slug("mono"), Some(DynamicVariant::Monochrome));
    assert_eq!(DynamicVariant::from_slug("animepop"), Some(DynamicVariant::AnimePop));
    assert_eq!(DynamicVariant::from_slug("anime"), Some(DynamicVariant::AnimePop));
    for ws in ALL_18_UNICODE_WS {
        let padded = format!("{ws}vibrant{ws}");
        assert_eq!(
            DynamicVariant::from_slug(&padded),
            Some(DynamicVariant::Vibrant),
            "Unicode whitespace {ws:?} should trim cleanly"
        );
    }

    // Empty, unknown, and Bidi/control-injected slugs must be rejected.
    assert_eq!(DynamicVariant::from_slug(""), None);
    assert_eq!(DynamicVariant::from_slug("   "), None);
    assert_eq!(DynamicVariant::from_slug("sunset"), None);
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(DynamicVariant::from_slug(&format!("{ch}vibrant")), None, "bidi {ch:?}");
        assert_eq!(DynamicVariant::from_slug(&format!("vib{ch}rant")), None, "bidi {ch:?}");
    }
    for ch in all_65_controls() {
        if !ch.is_whitespace() {
            assert_eq!(
                DynamicVariant::from_slug(&format!("{ch}vibrant")),
                None,
                "control {ch:?}"
            );
            assert_eq!(
                DynamicVariant::from_slug(&format!("vib{ch}rant")),
                None,
                "control {ch:?}"
            );
        }
    }
}

#[test]
fn dynamic_preset_id_round_trip_and_malformed_rejection() {
    let boundary_seeds = [
        Rgb::hex("#000000"),
        Rgb::hex("#010203"),
        Rgb::hex("#39c5bb"),
        Rgb::hex("#abcdef"),
        Rgb::hex("#ffffff"),
    ];
    for variant in DynamicVariant::ALL {
        for seed in boundary_seeds {
            let id = format_dynamic_preset_id(variant, seed);
            assert!(id.starts_with("dynamic:"));
            assert_eq!(parse_dynamic_preset_id(&id), Some((variant, seed)));
            let padded = format!("  {id}  ");
            assert_eq!(parse_dynamic_preset_id(&padded), Some((variant, seed)));
        }
    }

    // Uppercase hex, hyphenated slug, and optional leading `#` in hex part.
    assert_eq!(
        parse_dynamic_preset_id("dynamic:ANIME-POP:#ABCDEF"),
        Some((DynamicVariant::AnimePop, Rgb::hex("#abcdef")))
    );
    assert_eq!(
        parse_dynamic_preset_id("dynamic:tonal-spot:39C5BB"),
        Some((DynamicVariant::TonalSpot, Rgb::hex("#39c5bb")))
    );

    let malformed = [
        "",
        "   ",
        "static:tonal_spot:39c5bb",
        "dynamic:",
        "dynamic:tonal_spot",
        "dynamic:tonal_spot:",
        "dynamic:unknown:39c5bb",
        "dynamic:vibrant:39c5bb:extra",
        "dynamic:vibrant:#fff",
        "dynamic:vibrant:39c5bbff",
        "dynamic:vibrant:+1+2+3",
        "dynamic:vibrant:zzzzzz",
        "DYNAMIC:vibrant:39c5bb",
        "dynamic:\u{202E}vibrant:39c5bb",
        "dynamic:vibrant:39\u{200B}c5bb",
        "dynamic:vibrant:39c5bb\x00",
    ];
    for bad in malformed {
        assert_eq!(parse_dynamic_preset_id(bad), None, "expected None for {bad:?}");
    }
}

#[test]
fn nudge_and_scale_seed_clamps_bounds_and_preserves_neutrals() {
    let chromatic = Rgb::hex("#39c5bb");

    // Extreme nudges and scales clamp identically to documented constants.
    assert_eq!(
        nudge_and_scale_seed(chromatic, -9999.0, 1.0),
        nudge_and_scale_seed(chromatic, MIN_HUE_NUDGE_DEG, 1.0)
    );
    assert_eq!(
        nudge_and_scale_seed(chromatic, 9999.0, 1.0),
        nudge_and_scale_seed(chromatic, MAX_HUE_NUDGE_DEG, 1.0)
    );
    assert_eq!(
        nudge_and_scale_seed(chromatic, 0.0, -5.0),
        nudge_and_scale_seed(chromatic, 0.0, MIN_CHROMA_SCALE)
    );
    assert_eq!(
        nudge_and_scale_seed(chromatic, 0.0, 50.0),
        nudge_and_scale_seed(chromatic, 0.0, MAX_CHROMA_SCALE)
    );

    // Non-finite inputs fall back to neutral defaults without panicking.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(nudge_and_scale_seed(chromatic, bad, 1.0), chromatic);
        assert_eq!(nudge_and_scale_seed(chromatic, 0.0, bad), chromatic);
        assert_eq!(nudge_and_scale_seed(chromatic, bad, bad), chromatic);
    }

    // Hue wraparound across 0/360° produces finite distinct chromatic colors.
    let red_wrap = Rgb::hex("#ff1a2a");
    let shifted_pos = nudge_and_scale_seed(red_wrap, 30.0, 1.0);
    let shifted_neg = nudge_and_scale_seed(red_wrap, -30.0, 1.0);
    assert_ne!(shifted_pos, shifted_neg);

    // Achromatic / near-neutral seeds (c < 0.005) stay strictly identical.
    for neutral in [
        Rgb::hex("#000000"),
        Rgb::hex("#404040"),
        Rgb::hex("#808080"),
        Rgb::hex("#c0c0c0"),
        Rgb::hex("#ffffff"),
    ] {
        assert_eq!(
            nudge_and_scale_seed(neutral, MAX_HUE_NUDGE_DEG, MAX_CHROMA_SCALE),
            neutral
        );
        assert_eq!(
            nudge_and_scale_seed(neutral, MIN_HUE_NUDGE_DEG, MIN_CHROMA_SCALE),
            neutral
        );
    }
}

#[test]
fn resolve_pair_and_request_sanitization_guard_opacity_and_font_scale() {
    let seed = Rgb::hex("#ff6b4a");
    let mut req = base_request(seed, DynamicVariant::Expressive, ColorMode::Dark);
    req.reduced_motion = true;
    req.optical_frost_ring = false;
    req.opacity_override = Some(0.88);
    req.font_scale = Some(1.15);

    let (dark, light) = resolve_dynamic_theme_pair(&req);
    assert!(dark.mode.is_dark());
    assert!(!light.mode.is_dark());
    assert_eq!(dark.preset_id, light.preset_id);
    assert_eq!(dark.label_zh, light.label_zh);
    assert_eq!(dark.label_en, light.label_en);
    assert_eq!(dark.reduced_motion, light.reduced_motion);
    assert_eq!(dark.optical_frost_ring, light.optical_frost_ring);
    assert_eq!(dark.font_scale, light.font_scale);
    assert_eq!(dark.opacity_override, light.opacity_override);
    assert_ne!(dark.roles.background, light.roles.background);

    // Non-finite opacity_override and font_scale sanitize safely.
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut r = base_request(seed, DynamicVariant::Fidelity, ColorMode::Dark);
        r.opacity_override = Some(bad);
        r.font_scale = Some(bad);
        let t = resolve_dynamic_theme(&r);
        assert_eq!(t.opacity_override, None);
        assert_eq!(t.font_scale, 1.0);
        assert!(t.base_size_px.is_finite() && t.mono_size_pt.is_finite());
    }

    // Extreme finite opacity_override clamps and preserves elevation ordering.
    let mut low = base_request(seed, DynamicVariant::Content, ColorMode::Dark);
    low.opacity_override = Some(-50.0);
    low.font_scale = Some(0.01);
    let low_t = resolve_dynamic_theme(&low);
    assert_eq!(low_t.opacity_override, Some(MIN_OPACITY_OVERRIDE));
    assert_eq!(low_t.elevation.rail_opacity, MIN_OPACITY_OVERRIDE);
    assert_eq!(low_t.elevation.terminal_opacity, MIN_OPACITY_OVERRIDE);
    assert!(low_t.elevation.deck_opacity >= low_t.elevation.rail_opacity);
    assert!(low_t.elevation.studio_opacity >= low_t.elevation.rail_opacity);
    assert!(low_t.elevation.osd_opacity >= low_t.elevation.rail_opacity);
    assert_eq!(low_t.font_scale, MIN_FONT_SCALE);

    let mut high = base_request(seed, DynamicVariant::Content, ColorMode::Light);
    high.opacity_override = Some(50.0);
    high.font_scale = Some(100.0);
    let high_t = resolve_dynamic_theme(&high);
    assert_eq!(high_t.opacity_override, Some(MAX_OPACITY_OVERRIDE));
    assert_eq!(high_t.elevation.rail_opacity, MAX_OPACITY_OVERRIDE);
    assert_eq!(high_t.elevation.deck_opacity, MAX_OPACITY_OVERRIDE);
    assert_eq!(high_t.elevation.studio_opacity, MAX_OPACITY_OVERRIDE);
    assert_eq!(high_t.elevation.osd_opacity, MAX_OPACITY_OVERRIDE);
    assert_eq!(high_t.font_scale, MAX_FONT_SCALE);
}

#[test]
fn contrast_shield_report_and_monochrome_invariants_are_accurate() {
    let seed = Rgb::hex("#39c5bb");
    let mono = resolve_dynamic_theme(&base_request(
        seed,
        DynamicVariant::Monochrome,
        ColorMode::Dark,
    ));
    for c in [
        mono.roles.surface_sunken,
        mono.roles.background,
        mono.roles.surface_card,
        mono.roles.surface_high,
        mono.roles.ink,
        mono.roles.accent,
        mono.roles.secondary,
        mono.roles.success,
        mono.roles.warning,
        mono.roles.error,
    ] {
        let (_, chroma, _) = c.to_oklch();
        assert!(
            chroma <= 0.005,
            "Monochrome slot {c:?} leaked chroma {chroma:.4}"
        );
    }

    let shield = compute_contrast_shield(&mono);
    let tiers = shield.tiers();
    assert_eq!(tiers[0].surface_name, "background");
    assert_eq!(tiers[1].surface_name, "surface_card");
    assert_eq!(tiers[2].surface_name, "surface_high");
    let expected_min_wcag = tiers
        .iter()
        .map(|t| t.wcag_ratio)
        .fold(f64::INFINITY, f64::min);
    let expected_min_apca = tiers
        .iter()
        .map(|t| t.apca_abs_lc)
        .fold(f64::INFINITY, f64::min);
    assert!((shield.min_wcag_ratio - expected_min_wcag).abs() < 1e-12);
    assert!((shield.min_apca_abs_lc - expected_min_apca).abs() < 1e-12);
    assert!(shield.all_pass_aaa && shield.all_pass_aa);

    // Deliberately collapsed contrast must fail both AAA and AA flags.
    let mut degraded = mono.clone();
    degraded.roles.ink = degraded.roles.surface_card;
    let bad = compute_contrast_shield(&degraded);
    assert!(!bad.surface_card.passes_aa);
    assert!(!bad.surface_card.passes_aaa);
    assert!(!bad.all_pass_aa);
    assert!(!bad.all_pass_aaa);
    assert!((bad.surface_card.wcag_ratio - 1.0).abs() < 1e-9);
}

#[test]
fn extreme_eye_care_and_tuning_matrix_stays_monotonic_and_finite() {
    let extreme_seeds = [
        Rgb::hex("#000000"),
        Rgb::hex("#ffffff"),
        Rgb::hex("#ff0000"),
        Rgb::hex("#00ff00"),
        Rgb::hex("#0000ff"),
    ];
    for seed in extreme_seeds {
        for eye_care in [EyeCareMode::Standard, EyeCareMode::Comfort, EyeCareMode::NightWarm] {
            for mode in ColorMode::ALL {
                let theme = solve_dynamic_theme_tuned(
                    seed,
                    DynamicVariant::Vibrant,
                    mode,
                    eye_care,
                    CornerProfile::ArchitecturalCrisp,
                    f64::NAN,
                    f64::NEG_INFINITY,
                    true,
                );
                let lums = [
                    theme.roles.surface_sunken.relative_luminance(),
                    theme.roles.background.relative_luminance(),
                    theme.roles.surface_low.relative_luminance(),
                    theme.roles.surface_card.relative_luminance(),
                    theme.roles.surface_high.relative_luminance(),
                    theme.roles.surface_highest.relative_luminance(),
                ];
                for pair in lums.windows(2) {
                    assert!(
                        pair[0] < pair[1],
                        "ladder not ascending for {seed:?} {eye_care:?} {mode:?}: {lums:?}"
                    );
                }
                assert!(compute_contrast_shield(&theme).all_pass_aaa);
            }
        }
    }
}

#[test]
fn cached_color_field_handles_miss_hit_corrupt_cache_and_missing_image() {
    let tmp = TempDir::new("niridesk-cf-test");
    let cache_dir = tmp.path().join("cache");
    let img_path = tmp.path().join("sample.bin");
    fs::write(&img_path, b"synthetic-wallpaper-bytes-v1").expect("write synthetic image");

    let solid_rgba = |r: u8, g: u8, b: u8| -> (Vec<u8>, u32, u32) {
        let mut buf = Vec::with_capacity(4 * 4 * 4);
        for _ in 0..16 {
            buf.extend_from_slice(&[r, g, b, 255]);
        }
        (buf, 4, 4)
    };

    // Missing input image yields None without panicking or populating cache.
    let missing_img = tmp.path().join("does-not-exist.bin");
    let res = extract_or_load_cached_color_field(Some(&cache_dir), &missing_img, |_| None);
    assert!(res.is_none());

    // First call is a cache miss and invokes decoder exactly once.
    let mut calls = 0usize;
    let first = extract_or_load_cached_color_field(Some(&cache_dir), &img_path, |_| {
        calls += 1;
        Some(solid_rgba(0x39, 0xc5, 0xbb))
    })
    .expect("first extraction succeeds");
    assert_eq!(calls, 1);

    // Second call must hit cache without invoking decoder.
    let second = extract_or_load_cached_color_field(Some(&cache_dir), &img_path, |_| {
        panic!("decoder must not be called on cache hit")
    })
    .expect("cached extraction succeeds");
    assert_eq!(first.primary_seed(), second.primary_seed());

    // Corrupt the cached JSON file; extraction must recover cleanly by re-decoding.
    let digest = sha256_file(&img_path).expect("sha256 digest");
    let cache_file = cache_dir.join(format!("{digest}_{COLOR_CACHE_SCHEMA_VERSION}.json"));
    fs::write(&cache_file, b"{corrupt json").expect("corrupt cache file");

    let mut recovered_calls = 0usize;
    let recovered = extract_or_load_cached_color_field(Some(&cache_dir), &img_path, |_| {
        recovered_calls += 1;
        Some(solid_rgba(0x39, 0xc5, 0xbb))
    })
    .expect("recover from corrupt cache");
    assert_eq!(recovered_calls, 1);
    assert_eq!(recovered.primary_seed(), first.primary_seed());
}
