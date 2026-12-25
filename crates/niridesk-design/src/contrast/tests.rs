//! Unit tests for `contrast/` OKLab mixing, NaN/Inf guards, luminance monotonicity, and alpha.
//!
//! ## What This Module Owns
//! - Regression tests verifying endpoint/clamping preservation, perceptual chroma retention,
//!   non-finite weight/alpha sanitization, and sRGB gamut clamping inside `contrast/`.
//!
//! ## What This Module Does NOT Own
//! - Preset-wide contrast audits (`lib_tests/`), APCA unit tests (`crate::apca`), or theme writers.

use super::*;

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
    assert!(spread >= 45, "expected non-muddy chromatic OKLab mix: {blend:?}");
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
fn non_finite_alpha_sanitizes_to_zero_in_hex_and_rgba_css() {
    let color = Rgb::hex("#39c5bb");
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(color.to_hex_alpha(bad), "#39c5bb00");
        assert_eq!(color.to_rgba_css(bad), "rgba(57, 197, 187, 0.000)");
    }
    // Valid finite endpoints and midpoints remain exact.
    assert_eq!(color.to_hex_alpha(-0.2), "#39c5bb00");
    assert_eq!(color.to_hex_alpha(1.5), "#39c5bbff");
    assert_eq!(color.to_rgba_css(0.5), "rgba(57, 197, 187, 0.500)");
}
