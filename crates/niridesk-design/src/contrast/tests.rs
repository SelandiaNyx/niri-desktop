//! Unit tests for `contrast/` hex parsing, IEC 61966-2-1 luminance/transfer curves, WCAG contrast
//! enforcement, OKLab/OKLCH perceptual math, alpha compositing, and 16-color ANSI derivation.
//!
//! ## What This Module Owns
//! - Regression tests verifying endpoint/clamping preservation, perceptual chroma retention,
//!   non-finite weight/alpha/coordinate sanitization, sRGB gamut clamping, WCAG contrast solver
//!   bounds, and ANSI palette derivation invariants inside `contrast/`.
//!
//! ## What This Module Does NOT Own
//! - Preset-wide contrast audits (`lib_tests/`), APCA unit tests (`crate::apca`), or theme writers.

use super::rgb::{channel_to_linear, linear_to_channel};
use super::*;

type RgbTriplet = (Rgb, Rgb, Rgb);

#[test]
fn contrast_constants_and_rgb_presets_are_ordered() {
    const {
        assert!(WCAG_UI_COMPONENT == 3.0);
        assert!(WCAG_AA_NORMAL == 4.5);
        assert!(WCAG_AAA_NORMAL == 7.0);
        assert!(WCAG_UI_COMPONENT < WCAG_AA_NORMAL);
        assert!(WCAG_AA_NORMAL < WCAG_AAA_NORMAL);
        assert!(Rgb::BLACK.r == 0 && Rgb::BLACK.g == 0 && Rgb::BLACK.b == 0);
        assert!(Rgb::WHITE.r == 255 && Rgb::WHITE.g == 255 && Rgb::WHITE.b == 255);
        assert!(Rgb::new(12, 34, 56).r == 12);
        assert!(Rgb::new(12, 34, 56).g == 34);
        assert!(Rgb::new(12, 34, 56).b == 56);
    }
}

#[test]
fn from_hex_const_hex_and_formatting_roundtrip() {
    let cases = [
        ("#000000", Rgb::BLACK),
        ("ffffff", Rgb::WHITE),
        ("#39c5bb", Rgb::new(0x39, 0xc5, 0xbb)),
        ("  #AbCdEf \t\n", Rgb::new(0xab, 0xcd, 0xef)),
        ("123456", Rgb::new(0x12, 0x34, 0x56)),
    ];
    for (input, expected) in cases {
        assert_eq!(Rgb::from_hex(input), Ok(expected), "failed for {input:?}");
    }

    // Const parser accepts both with and without leading '#' across cases.
    const PARSED_HASH: Rgb = Rgb::hex("#39C5bb");
    const PARSED_BARE: Rgb = Rgb::hex("39c5BB");
    assert_eq!(PARSED_HASH, PARSED_BARE);
    assert_eq!(PARSED_HASH, Rgb::new(0x39, 0xc5, 0xbb));
    assert_eq!(PARSED_HASH.to_hex(), "#39c5bb");
    assert_eq!(PARSED_HASH.to_string(), "#39c5bb");
    assert_eq!(PARSED_HASH.to_rgb_csv(), "57,197,187");

    // Malformed, signed, shorthand, alpha-bearing, duplicate-hash, and non-ASCII 6-byte inputs fail cleanly.
    for bad in [
        "",
        "   ",
        "#",
        "#123",
        "#1234",
        "#12345",
        "#1234567",
        "#12345678",
        "##112233",
        "#11223g",
        "zz0000",
        "+1+2+3",
        "#+f+f+f",
        "+11223",
        "-1-2-3",
        "ééé", // 6 UTF-8 bytes, 3 non-ASCII chars
    ] {
        let err = Rgb::from_hex(bad).expect_err("expected InvalidHex");
        assert_eq!(err, ColorParseError::InvalidHex(bad.to_string()));
        assert!(err.to_string().contains(bad));
    }

    // Serde TOML deserialization preserves exact 8-bit channels and field schema.
    let restored: Rgb = toml::from_str("r = 240\ng = 90\nb = 126\n").expect("deserialize Rgb");
    assert_eq!(restored, Rgb::hex("#f05a7e"));
}

#[test]
fn srgb_transfer_curve_and_relative_luminance_invariants() {
    assert_eq!(channel_to_linear(0), 0.0);
    assert!((channel_to_linear(255) - 1.0).abs() < 1e-12);

    // Every 8-bit sRGB value must roundtrip cleanly and progress strictly monotonically.
    let mut prev = -1.0_f64;
    for v in 0..=255_u8 {
        let lin = channel_to_linear(v);
        assert!(lin > prev, "non-monotonic at {v}: {lin} <= {prev}");
        assert_eq!(linear_to_channel(lin), v, "roundtrip mismatch at {v}");
        prev = lin;
    }

    // Continuity across the piecewise linear/gamma knee at sRGB 0.04045 (between 10 and 11).
    let below = channel_to_linear(10);
    let above = channel_to_linear(11);
    assert!(below < above);
    assert!(above - below < 0.0005);

    // Non-finite and out-of-range linear inputs clamp safely to [0, 255].
    assert_eq!(linear_to_channel(f64::NAN), 0);
    assert_eq!(linear_to_channel(f64::NEG_INFINITY), 0);
    assert_eq!(linear_to_channel(-0.25), 0);
    assert_eq!(linear_to_channel(f64::INFINITY), 255);
    assert_eq!(linear_to_channel(1.75), 255);

    // Exact linear-to-sRGB knee checks.
    assert_eq!(linear_to_channel(0.0), 0);
    assert_eq!(linear_to_channel(0.0031308), 10);
    assert_eq!(linear_to_channel(1.0), 255);

    // Rec. 709 primary luminance weights sum to 1.0.
    let lum_r = Rgb::hex("#ff0000").relative_luminance();
    let lum_g = Rgb::hex("#00ff00").relative_luminance();
    let lum_b = Rgb::hex("#0000ff").relative_luminance();
    assert!((lum_r - 0.2126).abs() < 1e-12);
    assert!((lum_g - 0.7152).abs() < 1e-12);
    assert!((lum_b - 0.0722).abs() < 1e-12);
    assert!((lum_r + lum_g + lum_b - 1.0).abs() < 1e-12);
    assert_eq!(Rgb::BLACK.relative_luminance(), 0.0);
    assert!((Rgb::WHITE.relative_luminance() - 1.0).abs() < 1e-12);
}

#[test]
fn contrast_ratio_is_symmetric_reflexive_and_bounded() {
    let palette = [
        Rgb::BLACK,
        Rgb::WHITE,
        Rgb::hex("#0b1220"),
        Rgb::hex("#39c5bb"),
        Rgb::hex("#ff44cc"),
        Rgb::hex("#777777"),
        Rgb::hex("#ffd166"),
    ];
    assert!((Rgb::BLACK.contrast_ratio(Rgb::WHITE) - 21.0).abs() < 1e-9);
    for &a in &palette {
        assert!((a.contrast_ratio(a) - 1.0).abs() < 1e-12);
        for &b in &palette {
            let ab = a.contrast_ratio(b);
            let ba = b.contrast_ratio(a);
            assert!((ab - ba).abs() < 1e-12, "asymmetric contrast: {a} vs {b}");
            assert!((1.0..=21.0 + 1e-9).contains(&ab));
        }
    }
}

#[test]
fn enforce_contrast_preserves_passing_targets_pole_and_falls_back_cleanly() {
    let dark_bg = Rgb::hex("#10141c");
    let light_bg = Rgb::hex("#f6f7fb");

    // Passing inputs return verbatim without perturbation.
    assert_eq!(
        Rgb::WHITE.enforce_contrast(Rgb::WHITE, dark_bg, WCAG_AAA_NORMAL),
        Rgb::WHITE
    );
    assert_eq!(
        Rgb::BLACK.enforce_contrast(Rgb::BLACK, light_bg, WCAG_AAA_NORMAL),
        Rgb::BLACK
    );

    // Failing foreground converges toward requested pole to satisfy AAA.
    let low_dark = Rgb::hex("#424a58");
    let fixed_dark = low_dark.enforce_contrast(Rgb::WHITE, dark_bg, WCAG_AAA_NORMAL);
    assert!(fixed_dark.contrast_ratio(dark_bg) >= WCAG_AAA_NORMAL);
    assert!(fixed_dark.delta_e_oklab(Rgb::WHITE) > 0.05);

    let low_light = Rgb::hex("#c4cbd6");
    let fixed_light = low_light.enforce_contrast(Rgb::BLACK, light_bg, WCAG_AAA_NORMAL);
    assert!(fixed_light.contrast_ratio(light_bg) >= WCAG_AAA_NORMAL);
    assert!(fixed_light.delta_e_oklab(Rgb::BLACK) > 0.05);

    // Unreachable target pole falls back to higher-contrast extreme (WHITE on dark, BLACK on light).
    let fallback_dark = low_dark.enforce_contrast(dark_bg, dark_bg, WCAG_AAA_NORMAL);
    assert!(fallback_dark.contrast_ratio(dark_bg) >= WCAG_AAA_NORMAL);
    let fallback_light = low_light.enforce_contrast(light_bg, light_bg, WCAG_AAA_NORMAL);
    assert!(fallback_light.contrast_ratio(light_bg) >= WCAG_AAA_NORMAL);

    // Impossible threshold (> 21:1) and NaN threshold terminate cleanly on best pole.
    assert_eq!(
        low_dark.enforce_contrast(Rgb::WHITE, dark_bg, 25.0),
        Rgb::WHITE
    );
    assert_eq!(
        low_light.enforce_contrast(Rgb::BLACK, light_bg, 25.0),
        Rgb::BLACK
    );
    assert_eq!(
        low_dark.enforce_contrast(Rgb::WHITE, dark_bg, f64::NAN),
        Rgb::WHITE
    );

    // Mid-gray background where neither white nor black reaches 7:1 returns best available pole.
    let mid_gray = Rgb::hex("#777777");
    let on_mid = mid_gray.enforce_contrast(mid_gray, mid_gray, WCAG_AAA_NORMAL);
    let best_possible = Rgb::WHITE
        .contrast_ratio(mid_gray)
        .max(Rgb::BLACK.contrast_ratio(mid_gray));
    assert!((on_mid.contrast_ratio(mid_gray) - best_possible).abs() < 1e-9);
}

#[test]
fn ideal_on_color_selects_preferred_or_high_contrast_pole() {
    let dark_ink = Rgb::hex("#061014");

    // Preferred color already achieving AAA is returned untouched.
    assert_eq!(Rgb::WHITE.ideal_on_color(dark_ink), dark_ink);
    assert_eq!(Rgb::BLACK.ideal_on_color(Rgb::WHITE), Rgb::WHITE);

    // Insufficient preferred color adapts to reach AAA on light/dark/saturated surfaces.
    for bg in [
        Rgb::BLACK,
        Rgb::WHITE,
        Rgb::hex("#0f172a"),
        Rgb::hex("#39c5bb"),
        Rgb::hex("#ffd166"),
        Rgb::hex("#1e3a8a"),
    ] {
        let on = bg.ideal_on_color(Rgb::hex("#808080"));
        let max_possible = Rgb::WHITE
            .contrast_ratio(bg)
            .max(Rgb::BLACK.contrast_ratio(bg));
        assert!(
            on.contrast_ratio(bg) + 1e-9 >= WCAG_AAA_NORMAL.min(max_possible),
            "insufficient ideal_on_color for {bg}: got {on} ({:.2}:1)",
            on.contrast_ratio(bg)
        );
    }

    // Mid-gray where max contrast < 7:1 still picks the higher-contrast pole cleanly.
    let mid_gray = Rgb::hex("#777777");
    let on_mid = mid_gray.ideal_on_color(Rgb::hex("#6e6e6e"));
    assert!(on_mid == Rgb::WHITE || on_mid == Rgb::BLACK);
}

#[test]
fn oklab_mix_preserves_endpoints_clamps_t_and_interpolates_perceptually() {
    assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, 0.0), Rgb::BLACK);
    assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, 1.0), Rgb::WHITE);
    assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, -0.5), Rgb::BLACK);
    assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, 1.8), Rgb::WHITE);

    // OKLab midpoint between black and white has perceptual L*=0.5 (~#636363),
    // strictly darker and perceptually more uniform than naive sRGB 50% (#808080).
    let mid_gray = Rgb::BLACK.mix(Rgb::WHITE, 0.5);
    assert_eq!(mid_gray.r, mid_gray.g);
    assert_eq!(mid_gray.g, mid_gray.b);
    assert!(
        (85..=112).contains(&mid_gray.r),
        "expected OKLab mid-gray around ~99, got {:?}",
        mid_gray
    );

    // Mixing vibrant cyan and magenta preserves perceptual chroma instead of graying out.
    let cyan = Rgb::hex("#00d8ff");
    let magenta = Rgb::hex("#ff44cc");
    let blend = cyan.mix(magenta, 0.5);
    let spread = blend.r.max(blend.g).max(blend.b) - blend.r.min(blend.g).min(blend.b);
    assert!(
        spread >= 45,
        "expected non-muddy chromatic OKLab mix: {blend:?}"
    );
}

#[test]
fn oklab_mix_handles_nan_infinities_monotonic_luminance_and_gamut_clamping() {
    let red = Rgb::hex("#ff0000");
    let blue = Rgb::hex("#0000ff");
    let green = Rgb::hex("#00ff00");

    // Non-finite weights must never produce NaN -> #000000 black artifacts.
    assert_eq!(red.mix(blue, f64::NAN), red);
    assert_eq!(red.mix(blue, f64::NEG_INFINITY), red);
    assert_eq!(red.mix(blue, f64::INFINITY), blue);
    assert_eq!(red.composite_over(f64::NAN, blue), blue);

    // Luminance progresses monotonically along the BLACK -> WHITE ramp.
    let mut prev_l = -1.0;
    for step in 0..=10 {
        let mixed = Rgb::BLACK.mix(Rgb::WHITE, f64::from(step) / 10.0);
        let lum = mixed.relative_luminance();
        assert!(
            lum >= prev_l,
            "expected monotonic luminance at step {step}: {lum} < {prev_l}"
        );
        prev_l = lum;
    }

    // Saturated corner mixes remain finite & smoothly bounded in sRGB gamut.
    let rb = red.mix(blue, 0.5);
    let rg = red.mix(green, 0.5);
    assert!(rb.r > 0 && rb.b > 0);
    assert!(rg.r > 0 && rg.g > 0);
}

#[test]
fn oklab_roundtrip_and_non_finite_guards() {
    let samples = [
        Rgb::BLACK,
        Rgb::WHITE,
        Rgb::hex("#808080"),
        Rgb::hex("#ff0000"),
        Rgb::hex("#00ff00"),
        Rgb::hex("#0000ff"),
        Rgb::hex("#00ffff"),
        Rgb::hex("#ff00ff"),
        Rgb::hex("#ffff00"),
        Rgb::hex("#39c5bb"),
        Rgb::hex("#1e293b"),
        Rgb::hex("#f97316"),
    ];
    for c in samples {
        let (l, a, b) = c.to_oklab();
        assert!(l.is_finite() && a.is_finite() && b.is_finite());
        let rt = Rgb::from_oklab(l, a, b);
        assert!(
            c.r.abs_diff(rt.r) <= 1 && c.g.abs_diff(rt.g) <= 1 && c.b.abs_diff(rt.b) <= 1,
            "OKLab roundtrip drifted for {c}: got {rt}"
        );
    }

    // Neutral axis sits at zero chroma and black/white endpoints sit at L=0 / L=1.
    let (l0, a0, b0) = Rgb::BLACK.to_oklab();
    let (l1, a1, b1) = Rgb::WHITE.to_oklab();
    assert!(l0.abs() < 1e-6 && a0.abs() < 1e-4 && b0.abs() < 1e-4);
    assert!((l1 - 1.0).abs() < 1e-4 && a1.abs() < 1e-4 && b1.abs() < 1e-4);

    // Any non-finite OKLab coordinate safely returns BLACK.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(Rgb::from_oklab(bad, 0.0, 0.0), Rgb::BLACK);
        assert_eq!(Rgb::from_oklab(0.5, bad, 0.0), Rgb::BLACK);
        assert_eq!(Rgb::from_oklab(0.5, 0.0, bad), Rgb::BLACK);
    }

    // Finite out-of-range lightness clamps to pure black / pure white.
    assert_eq!(Rgb::from_oklab(-2.0, 0.0, 0.0), Rgb::BLACK);
    assert_eq!(Rgb::from_oklab(5.0, 0.0, 0.0), Rgb::WHITE);
}

#[test]
fn oklch_roundtrip_hue_wrapping_gamut_reduction_and_non_finite_guards() {
    // Achromatic colors have near-zero chroma and canonical hue 0.0.
    for gray in [Rgb::BLACK, Rgb::hex("#444444"), Rgb::hex("#999999"), Rgb::WHITE] {
        let (_l, c, h) = gray.to_oklch();
        assert!(c < 1e-4, "expected near-zero chroma for {gray}, got {c}");
        assert_eq!(h, 0.0, "expected canonical hue 0.0 for {gray}, got {h}");
    }

    // In-gamut chromatic roundtrip and hue range [0.0, 360.0).
    for c in [
        Rgb::hex("#39c5bb"),
        Rgb::hex("#e11d48"),
        Rgb::hex("#2563eb"),
        Rgb::hex("#eab308"),
        Rgb::hex("#9333ea"),
    ] {
        let (l, chroma, hue) = c.to_oklch();
        assert!((0.0..360.0).contains(&hue), "hue out of bounds: {hue}");
        let rt = Rgb::from_oklch(l, chroma, hue);
        assert!(
            c.r.abs_diff(rt.r) <= 1 && c.g.abs_diff(rt.g) <= 1 && c.b.abs_diff(rt.b) <= 1,
            "OKLCH roundtrip drifted for {c}: got {rt}"
        );
    }

    // Hue wraps modulo 360 cleanly (including negatives and multi-turns).
    assert_eq!(
        Rgb::from_oklch(0.7, 0.1, -30.0),
        Rgb::from_oklch(0.7, 0.1, 330.0)
    );
    assert_eq!(
        Rgb::from_oklch(0.7, 0.1, 390.0),
        Rgb::from_oklch(0.7, 0.1, 30.0)
    );
    assert_eq!(
        Rgb::from_oklch(0.7, 0.1, 720.0),
        Rgb::from_oklch(0.7, 0.1, 0.0)
    );

    // Lightness guards.
    assert_eq!(Rgb::from_oklch(f64::NAN, 0.2, 120.0), Rgb::BLACK);
    assert_eq!(Rgb::from_oklch(f64::NEG_INFINITY, 0.2, 120.0), Rgb::BLACK);
    assert_eq!(Rgb::from_oklch(f64::INFINITY, 0.2, 120.0), Rgb::WHITE);
    assert_eq!(Rgb::from_oklch(1e-7, 0.2, 120.0), Rgb::BLACK);
    assert_eq!(Rgb::from_oklch(1.0 - 1e-7, 0.2, 120.0), Rgb::WHITE);

    // Non-finite or negative chroma collapses to neutral gray at the same lightness.
    let neutral = Rgb::from_oklch(0.6, 0.0, 0.0);
    assert_eq!(neutral.r, neutral.g);
    assert_eq!(neutral.g, neutral.b);
    for bad_c in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.5] {
        assert_eq!(Rgb::from_oklch(0.6, bad_c, 180.0), neutral);
    }

    // Non-finite hue sanitizes to 0.0 without panicking.
    let hue_zero = Rgb::from_oklch(0.7, 0.12, 0.0);
    for bad_h in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(Rgb::from_oklch(0.7, 0.12, bad_h), hue_zero);
    }

    // Extreme out-of-gamut chroma reduces chroma along constant hue rather than hue-shifting hard.
    let mapped = Rgb::from_oklch(0.7, 0.8, 220.0);
    let (_ml, mc, mh) = mapped.to_oklch();
    assert!(mc > 0.05 && mc < 0.8);
    let hue_diff = (mh - 220.0).abs().min(360.0 - (mh - 220.0).abs());
    assert!(
        hue_diff < 5.0,
        "expected constant-hue gamut reduction near 220°, got {mh}°"
    );
}

#[test]
fn delta_e_oklab_metric_properties() {
    let triplets: &[RgbTriplet] = &[
        (Rgb::BLACK, Rgb::hex("#39c5bb"), Rgb::WHITE),
        (
            Rgb::hex("#ff0000"),
            Rgb::hex("#f97316"),
            Rgb::hex("#0000ff"),
        ),
        (
            Rgb::hex("#1e293b"),
            Rgb::hex("#64748b"),
            Rgb::hex("#f8fafc"),
        ),
    ];
    for &(a, b, c) in triplets {
        assert_eq!(a.delta_e_oklab(a), 0.0);
        let ab = a.delta_e_oklab(b);
        let ba = b.delta_e_oklab(a);
        let bc = b.delta_e_oklab(c);
        let ac = a.delta_e_oklab(c);
        assert!(ab >= 0.0 && (ab - ba).abs() < 1e-12);
        assert!(ac <= ab + bc + 1e-12, "triangle inequality violated");
    }
    let bw = Rgb::BLACK.delta_e_oklab(Rgb::WHITE);
    assert!((bw - 1.0).abs() < 0.01, "expected BLACK-WHITE ΔE ~ 1.0, got {bw}");
}

#[test]
fn composite_over_and_srgb_handle_endpoints_non_finite_and_rounding() {
    let fg = Rgb::hex("#112233");
    let bg = Rgb::hex("#ccddee");

    for use_srgb in [false, true] {
        let comp = |alpha: f64| {
            if use_srgb {
                fg.composite_over_srgb(alpha, bg)
            } else {
                fg.composite_over(alpha, bg)
            }
        };
        assert_eq!(comp(0.0), bg);
        assert_eq!(comp(-0.5), bg);
        assert_eq!(comp(f64::NAN), bg);
        assert_eq!(comp(f64::NEG_INFINITY), bg);
        assert_eq!(comp(1.0), fg);
        assert_eq!(comp(1.5), fg);
        assert_eq!(comp(f64::INFINITY), fg);
    }

    // sRGB Porter-Duff midpoint of black over white rounds to #808080 (128).
    assert_eq!(
        Rgb::BLACK.composite_over_srgb(0.5, Rgb::WHITE),
        Rgb::new(128, 128, 128)
    );
    // OKLab midpoint is perceptually darker (~99).
    let ok_mid = Rgb::BLACK.composite_over(0.5, Rgb::WHITE);
    assert!(ok_mid.r < 115 && ok_mid.r == ok_mid.g && ok_mid.g == ok_mid.b);
}

#[test]
fn non_finite_alpha_sanitizes_to_zero_in_hex_and_rgba_css() {
    let color = Rgb::hex("#39c5bb");
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(color.to_hex_alpha(bad), "#39c5bb00");
        assert_eq!(color.to_rgba_css(bad), "rgba(57, 197, 187, 0.000)");
    }
    // Valid finite endpoints and midpoints remain exact.
    assert_eq!(color.to_hex_alpha(-0.2), "#39c5bb00");
    assert_eq!(color.to_hex_alpha(0.0), "#39c5bb00");
    assert_eq!(color.to_hex_alpha(1.0 / 255.0), "#39c5bb01");
    assert_eq!(color.to_hex_alpha(1.0), "#39c5bbff");
    assert_eq!(color.to_hex_alpha(1.5), "#39c5bbff");
    assert_eq!(color.to_rgba_css(-0.2), "rgba(57, 197, 187, 0.000)");
    assert_eq!(color.to_rgba_css(0.25), "rgba(57, 197, 187, 0.250)");
    assert_eq!(color.to_rgba_css(0.5), "rgba(57, 197, 187, 0.500)");
    assert_eq!(color.to_rgba_css(1.5), "rgba(57, 197, 187, 1.000)");
}

fn chromatic_slots(p: &AnsiPalette) -> [(&'static str, Rgb, Rgb); 6] {
    [
        ("red", p.normal_red, p.bright_red),
        ("green", p.normal_green, p.bright_green),
        ("yellow", p.normal_yellow, p.bright_yellow),
        ("blue", p.normal_blue, p.bright_blue),
        ("magenta", p.normal_magenta, p.bright_magenta),
        ("cyan", p.normal_cyan, p.bright_cyan),
    ]
}

#[test]
fn ansi_palette_derive_enforces_contrast_in_dark_light_and_adversarial_seeds() {
    let dark_bg = Rgb::hex("#0d1117");
    let light_bg = Rgb::hex("#f8fafc");
    let seeds = [
        AnsiSeed {
            bg: dark_bg,
            surface_raised: Rgb::hex("#161b22"),
            ink: Rgb::hex("#e6edf3"),
            muted: Rgb::hex("#8b949e"),
            accent: Rgb::hex("#39c5bb"),
            secondary: Rgb::hex("#a371f7"),
            success: Rgb::hex("#2ea043"),
            warning: Rgb::hex("#d29922"),
            error: Rgb::hex("#f85149"),
            dark_mode: true,
        },
        AnsiSeed {
            bg: light_bg,
            surface_raised: Rgb::hex("#e2e8f0"),
            ink: Rgb::hex("#0f172a"),
            muted: Rgb::hex("#64748b"),
            accent: Rgb::hex("#0284c7"),
            secondary: Rgb::hex("#7c3aed"),
            success: Rgb::hex("#16a34a"),
            warning: Rgb::hex("#ca8a04"),
            error: Rgb::hex("#dc2626"),
            dark_mode: false,
        },
        // Adversarial collapsed seeds where every role equals `bg`.
        AnsiSeed {
            bg: dark_bg,
            surface_raised: dark_bg,
            ink: dark_bg,
            muted: dark_bg,
            accent: dark_bg,
            secondary: dark_bg,
            success: dark_bg,
            warning: dark_bg,
            error: dark_bg,
            dark_mode: true,
        },
        AnsiSeed {
            bg: light_bg,
            surface_raised: light_bg,
            ink: light_bg,
            muted: light_bg,
            accent: light_bg,
            secondary: light_bg,
            success: light_bg,
            warning: light_bg,
            error: light_bg,
            dark_mode: false,
        },
    ];

    for seed in seeds {
        let palette = AnsiPalette::derive(seed);
        for (name, normal, bright) in chromatic_slots(&palette) {
            assert!(
                normal.contrast_ratio(seed.bg) >= WCAG_AAA_NORMAL,
                "normal_{name} failed AAA on {} (dark={})",
                seed.bg,
                seed.dark_mode
            );
            assert!(
                bright.contrast_ratio(seed.bg) >= WCAG_AAA_NORMAL,
                "bright_{name} failed AAA on {} (dark={})",
                seed.bg,
                seed.dark_mode
            );
            if seed.dark_mode {
                assert!(
                    bright.relative_luminance() + 1e-9 >= normal.relative_luminance(),
                    "dark bright_{name} dimmer than normal_{name}"
                );
            } else {
                assert!(
                    bright.relative_luminance() <= normal.relative_luminance() + 1e-9,
                    "light bright_{name} brighter than normal_{name}"
                );
            }
        }
        assert!(palette.bright_black.contrast_ratio(seed.bg) >= 4.6);

        if seed.dark_mode {
            assert_eq!(palette.normal_black, seed.surface_raised);
            assert_eq!(palette.normal_white, seed.ink);
            assert_eq!(palette.bright_white, Rgb::WHITE);
        } else {
            assert_eq!(palette.normal_black, seed.ink);
            assert!(palette.normal_white.contrast_ratio(seed.bg) >= WCAG_AA_NORMAL);
            assert_eq!(palette.bright_white, Rgb::BLACK);
        }

        // Verify TOML deserialization preserves the 16-color AnsiPalette field schema.
        let mut toml_buf = String::new();
        for (k, v) in [
            ("normal_black", palette.normal_black),
            ("normal_red", palette.normal_red),
            ("normal_green", palette.normal_green),
            ("normal_yellow", palette.normal_yellow),
            ("normal_blue", palette.normal_blue),
            ("normal_magenta", palette.normal_magenta),
            ("normal_cyan", palette.normal_cyan),
            ("normal_white", palette.normal_white),
            ("bright_black", palette.bright_black),
            ("bright_red", palette.bright_red),
            ("bright_green", palette.bright_green),
            ("bright_yellow", palette.bright_yellow),
            ("bright_blue", palette.bright_blue),
            ("bright_magenta", palette.bright_magenta),
            ("bright_cyan", palette.bright_cyan),
            ("bright_white", palette.bright_white),
        ] {
            toml_buf.push_str(&format!("[{k}]\nr = {}\ng = {}\nb = {}\n", v.r, v.g, v.b));
        }
        let restored: AnsiPalette = toml::from_str(&toml_buf).expect("deserialize AnsiPalette");
        assert_eq!(restored, palette);
    }
}
