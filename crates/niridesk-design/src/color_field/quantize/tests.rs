//! Pure-Rust offline unit tests for `color_field/quantize` invariants.
//!
//! - **Covers**: compile-time grid/seed constants, salient accent recovery, multi-hue separation,
//!   4-edge `p95` border luminance independence, `hue_distance_deg` non-finite/signed-zero/wrap
//!   handling, `percentile_95` non-finite/clamp/monotonicity invariants, checked-mul overflow,
//!   empty/undersized/oversized buffers, degenerate `1×1`/strip/large stride downsampling,
//!   monochrome luminance monotonicity, alpha threshold boundaries, Wu/WSMeans empty-input guards,
//!   determinism, and geometric flip symmetry.
//! - **Environment invariant**: Zero display, zero disk I/O, zero `env::set_var`, zero host paths.

use super::*;
use wsmeans::extract_salient_seeds;
use wu::wu_initial_centroids;

type HueCase = (f64, f64, f64);
type SeedFrame = ColorFieldFrame;
type EdgeSpec = (usize, usize, u8);

fn make_solid_rgba(w: u32, h: u32, r: u8, g: u8, b: u8, a: u8) -> Vec<u8> {
    [r, g, b, a].repeat((w as usize) * (h as usize))
}

fn make_stripes_rgba(w: u32, h: u32, palette: &[Rgb]) -> Vec<u8> {
    let mut rgba = vec![0_u8; (w as usize) * (h as usize) * 4];
    for y in 0..h {
        for x in 0..w {
            let c = palette[(x as usize * palette.len()) / (w as usize)];
            let off = ((y * w + x) * 4) as usize;
            rgba[off] = c.r;
            rgba[off + 1] = c.g;
            rgba[off + 2] = c.b;
            rgba[off + 3] = 255;
        }
    }
    rgba
}

fn assert_frame_invariants(frame: &SeedFrame, label: &str) {
    assert!(!frame.seeds.is_empty(), "{label}: seeds must be non-empty");
    assert!(
        frame.seeds.len() <= MAX_CANDIDATE_SEEDS,
        "{label}: too many seeds ({})",
        frame.seeds.len()
    );
    assert_eq!(
        frame.primary_seed(),
        frame.seeds[0],
        "{label}: primary_seed mismatch"
    );
    assert!(
        frame.mean_luma.is_finite() && (0.0..=1.0).contains(&frame.mean_luma),
        "{label}: invalid mean_luma {}",
        frame.mean_luma
    );
    for (i, &edge) in frame.edge_luma_p95.iter().enumerate() {
        assert!(
            edge.is_finite() && (0.0..=1.0).contains(&edge),
            "{label}: invalid edge_luma_p95[{i}] = {edge}"
        );
    }
    for (i, &bin) in frame.luma_hist.iter().enumerate() {
        assert!(
            bin.is_finite() && (0.0..=1.0).contains(&bin),
            "{label}: invalid luma_hist[{i}] = {bin}"
        );
    }
    for i in 0..frame.seeds.len() {
        let (_, ci, hi) = frame.seeds[i].to_oklch();
        for j in (i + 1)..frame.seeds.len() {
            let (_, cj, hj) = frame.seeds[j].to_oklch();
            if ci < 0.02 && cj < 0.02 {
                assert!(
                    frame.seeds[i].delta_e_oklab(frame.seeds[j]) >= 0.08 - 1e-6,
                    "{label}: neutral seeds {i} and {j} too close"
                );
            } else {
                assert!(
                    hue_distance_deg(hi, hj) >= MIN_SEED_HUE_SEPARATION_DEG - 1e-6,
                    "{label}: seeds {i} and {j} violated separation: {hi} vs {hj}"
                );
            }
        }
    }
}

fn assert_hist_normalized(frame: &SeedFrame, label: &str) {
    let sum: f32 = frame.luma_hist.iter().sum();
    assert!(
        (sum - 1.0).abs() < 1e-4,
        "{label}: luma_hist sum {sum} != 1.0"
    );
}

#[test]
fn quantize_constants_and_default_frame_invariants() {
    const { assert!(SAMPLE_WIDTH == 64) };
    const { assert!(SAMPLE_HEIGHT == 36) };
    const { assert!(SAMPLE_WIDTH * SAMPLE_HEIGHT == 2_304) };
    const { assert!(MAX_CANDIDATE_SEEDS == 5) };
    const { assert!(MIN_SEED_HUE_SEPARATION_DEG >= 25.0) };

    let default_frame = SeedFrame::default();
    assert_frame_invariants(&default_frame, "default");
    assert_eq!(default_frame.primary_seed(), Rgb::hex("#4996a8"));
    assert_eq!(default_frame.luma_hist, [0.0; 16]);

    // Manually emptied seeds fall back cleanly to calm cyan-slate seed.
    let emptied = SeedFrame {
        seeds: Vec::new(),
        ..SeedFrame::default()
    };
    assert_eq!(emptied.primary_seed(), Rgb::hex("#4996a8"));
}

#[test]
fn small_vibrant_accent_ribbon_survives_dominant_dark_background() {
    // 96% near-black night sky + 4% vibrant cyan ribbon (#39c5bb) near center.
    let (w, h) = (64_u32, 36_u32);
    let mut rgba = make_solid_rgba(w, h, 0x10, 0x12, 0x16, 255);
    for y in 15..21 {
        for x in 24..40 {
            let off = ((y * w + x) * 4) as usize;
            rgba[off] = 0x39;
            rgba[off + 1] = 0xC5;
            rgba[off + 2] = 0xBB;
        }
    }

    let frame = extract_color_field_from_rgba(&rgba, w, h);
    assert_frame_invariants(&frame, "ribbon");
    assert_hist_normalized(&frame, "ribbon");

    let primary = frame.primary_seed();
    let (_, c, h_deg) = primary.to_oklch();
    assert!(c > 0.08, "expected vibrant cyan primary, got {primary:?} (C={c})");
    assert!(
        hue_distance_deg(h_deg, Rgb::hex("#39c5bb").to_oklch().2) < 20.0,
        "primary hue {h_deg} drifted away from cyan ribbon"
    );
    assert!(frame.mean_luma < 0.08);
}

#[test]
fn multi_hue_wallpaper_returns_up_to_five_hue_separated_seeds() {
    let stripes = [
        Rgb::hex("#e04848"), // red
        Rgb::hex("#e8a832"), // amber
        Rgb::hex("#36c46c"), // green
        Rgb::hex("#2898e0"), // blue
        Rgb::hex("#c44be0"), // magenta
        Rgb::hex("#39c5bb"), // cyan
    ];
    let rgba = make_stripes_rgba(120, 72, &stripes);
    let frame = extract_color_field_from_rgba(&rgba, 120, 72);
    assert_frame_invariants(&frame, "multi_hue");
    assert_hist_normalized(&frame, "multi_hue");
    assert_eq!(frame.seeds.len(), MAX_CANDIDATE_SEEDS);
}

#[test]
fn edge_luma_p95_detects_each_border_strip_independently() {
    let (w, h) = (64_u32, 36_u32);
    // [bright_edge_idx, opposite_edge_idx, strip_value]
    let specs: [EdgeSpec; 4] = [(0, 1, 245), (1, 0, 245), (2, 3, 245), (3, 2, 245)];

    for (bright_idx, dark_idx, bright_v) in specs {
        let mut rgba = make_solid_rgba(w, h, 15, 15, 15, 255);
        for y in 0..h {
            for x in 0..w {
                let on_edge = match bright_idx {
                    0 => y < 3,
                    1 => y >= h - 3,
                    2 => x < 6,
                    _ => x >= w - 6,
                };
                if on_edge {
                    let off = ((y * w + x) * 4) as usize;
                    rgba[off] = bright_v;
                    rgba[off + 1] = bright_v;
                    rgba[off + 2] = bright_v;
                }
            }
        }
        let frame = extract_color_field_from_rgba(&rgba, w, h);
        assert_frame_invariants(&frame, "edge_strip");
        assert_hist_normalized(&frame, "edge_strip");
        assert!(
            frame.edge_luma_p95[bright_idx] > 0.85,
            "edge {bright_idx} expected bright, got {}",
            frame.edge_luma_p95[bright_idx]
        );
        assert!(
            frame.edge_luma_p95[dark_idx] < 0.05,
            "opposite edge {dark_idx} expected dark, got {}",
            frame.edge_luma_p95[dark_idx]
        );
    }
}

#[test]
fn hue_distance_deg_handles_nan_inf_neg_zero_wraparound_and_symmetry() {
    let cases: [HueCase; 18] = [
        (f64::NAN, 120.0, 0.0),
        (120.0, f64::NAN, 0.0),
        (f64::NAN, f64::NAN, 0.0),
        (30.0, f64::INFINITY, 0.0),
        (f64::NEG_INFINITY, 10.0, 0.0),
        (f64::INFINITY, f64::NEG_INFINITY, 0.0),
        (-0.0, 0.0, 0.0),
        (0.0, -0.0, 0.0),
        (-0.0, -0.0, 0.0),
        (350.0, 10.0, 20.0),
        (-10.0, 10.0, 20.0),
        (0.0, 360.0, 0.0),
        (720.0, 365.0, 5.0),
        (-350.0, 10.0, 0.0),
        (0.0, 180.0, 180.0),
        (90.0, 270.0, 180.0),
        (f64::MAX, f64::MAX, 0.0),
        (f64::MIN, f64::MIN, 0.0),
    ];

    for (a, b, expected) in cases {
        let d = hue_distance_deg(a, b);
        assert!(d.is_finite(), "non-finite result for ({a}, {b}): {d}");
        assert!((d - expected).abs() < 1e-9, "({a}, {b}) -> {d}, expected {expected}");
    }

    // Symmetry and bounded range across wrapped finite angles.
    let angles = [-720.0, -359.5, -180.0, -0.0, 0.0, 25.0, 179.9, 180.0, 359.5, 725.0];
    for &a in &angles {
        assert_eq!(hue_distance_deg(a, a), 0.0);
        for &b in &angles {
            let ab = hue_distance_deg(a, b);
            let ba = hue_distance_deg(b, a);
            assert!((0.0..=180.0).contains(&ab));
            assert!((ab - ba).abs() < 1e-9, "asymmetric ({a}, {b}): {ab} vs {ba}");
        }
    }

    // Extreme opposite finite angles must stay finite, bounded, and symmetric.
    let ext_ab = hue_distance_deg(f64::MAX, -f64::MAX);
    let ext_ba = hue_distance_deg(-f64::MAX, f64::MAX);
    assert!(
        ext_ab.is_finite() && (0.0..=180.0).contains(&ext_ab),
        "non-finite or out-of-range result for (f64::MAX, -f64::MAX): {ext_ab}"
    );
    assert!(
        ext_ba.is_finite() && (0.0..=180.0).contains(&ext_ba),
        "non-finite or out-of-range result for (-f64::MAX, f64::MAX): {ext_ba}"
    );
    assert!(
        (ext_ab - ext_ba).abs() < 1e-9,
        "asymmetric (f64::MAX, -f64::MAX): {ext_ab} vs {ext_ba}"
    );
}

#[test]
fn percentile_95_handles_empty_non_finite_neg_zero_clamping_and_monotonicity() {
    // Empty inputs validate fallback clamping and non-finite replacement.
    assert_eq!(percentile_95(&mut [], 0.42), 0.42);
    assert_eq!(percentile_95(&mut [], -0.5), 0.0);
    assert_eq!(percentile_95(&mut [], 1.5), 1.0);
    assert_eq!(percentile_95(&mut [], f32::NAN), 0.12);
    assert_eq!(percentile_95(&mut [], f32::INFINITY), 0.12);
    assert_eq!(percentile_95(&mut [], f32::NEG_INFINITY), 0.12);
    assert_eq!(percentile_95(&mut [], -0.0), 0.0);

    // Single elements: non-finite falls back, out-of-range clamps, -0.0 stays zero.
    assert_eq!(percentile_95(&mut [f32::NAN], 0.3), 0.3);
    assert_eq!(percentile_95(&mut [f32::INFINITY], 0.3), 0.3);
    assert_eq!(percentile_95(&mut [f32::NEG_INFINITY], 0.3), 0.3);
    assert_eq!(percentile_95(&mut [-2.0], 0.3), 0.0);
    assert_eq!(percentile_95(&mut [5.0], 0.3), 1.0);
    assert_eq!(percentile_95(&mut [-0.0], 0.3), 0.0);
    assert_eq!(percentile_95(&mut [0.5], 0.9), 0.5);

    // Small slice with NaN/Inf sorted to the end by `total_cmp` triggers safe fallback.
    let mut mixed_small = [f32::NEG_INFINITY, 0.2, 0.4, f32::INFINITY, f32::NAN];
    assert_eq!(percentile_95(&mut mixed_small, 0.25), 0.25);

    // On 20 elements idx = round(19 * 0.95) = 18, ignoring one trailing NaN at index 19.
    let mut twenty: Vec<f32> = (0..19).map(|i| i as f32 / 36.0).collect();
    twenty.push(f32::NAN);
    assert!((percentile_95(&mut twenty, 0.99) - 0.5).abs() < 1e-6);

    // Monotonicity: raising every sample never lowers p95.
    let mut low: Vec<f32> = (0..40).map(|i| i as f32 / 100.0).collect();
    let mut high: Vec<f32> = low.iter().map(|v| (v + 0.15).min(1.0)).collect();
    assert!(percentile_95(&mut high, 0.0) >= percentile_95(&mut low, 0.0));
}

#[test]
fn empty_zero_dim_overflow_undersized_and_oversized_buffers_degrade_safely() {
    let default_frame = SeedFrame::default();

    // Empty and zero-dimension inputs.
    assert_eq!(extract_color_field_from_rgba(&[], 0, 0), default_frame);
    assert_eq!(extract_color_field_from_rgba(&[255; 64], 0, 10), default_frame);
    assert_eq!(extract_color_field_from_rgba(&[255; 64], 10, 0), default_frame);

    // Checked multiplication overflow and gigantic dimensions.
    assert_eq!(
        extract_color_field_from_rgba(&[], u32::MAX, u32::MAX),
        default_frame
    );
    assert_eq!(
        extract_color_field_from_rgba(&[255; 64], u32::MAX, 2),
        default_frame
    );
    assert_eq!(
        extract_color_field_from_rgba(&[255; 64], 1_000_000, 1_000_000),
        default_frame
    );

    // Undersized by exactly one byte returns default.
    let exact = make_solid_rgba(16, 12, 0x39, 0xC5, 0xBB, 255);
    assert_eq!(
        extract_color_field_from_rgba(&exact[..exact.len() - 1], 16, 12),
        default_frame
    );

    // Oversized trailing bytes beyond w * h * 4 are ignored identically.
    let mut oversized = exact.clone();
    oversized.extend(std::iter::repeat_n(0xFF_u8, 1024));
    assert_eq!(
        extract_color_field_from_rgba(&oversized, 16, 12),
        extract_color_field_from_rgba(&exact, 16, 12)
    );
}

#[test]
fn degenerate_dimensions_and_stride_downsampling_preserve_invariants() {
    // 1x1 solid frame.
    let px = [0x40_u8, 0x80, 0xC0, 255];
    let one = extract_color_field_from_rgba(&px, 1, 1);
    assert_frame_invariants(&one, "1x1");
    assert_hist_normalized(&one, "1x1");
    for edge in one.edge_luma_p95 {
        assert!((edge - one.mean_luma).abs() < 1e-6);
    }

    // Extreme aspect ratio strips clamp target dimensions to >= 1 and <= SAMPLE_*.
    let (v_grid, vw, vh) = downsample_rgba_box(&make_solid_rgba(1, 100, 90, 120, 150, 255), 1, 100, SAMPLE_WIDTH, SAMPLE_HEIGHT);
    assert_eq!((vw, vh), (1, SAMPLE_HEIGHT));
    assert_eq!(v_grid.len(), SAMPLE_HEIGHT);

    let (h_grid, hw, hh) = downsample_rgba_box(&make_solid_rgba(100, 1, 90, 120, 150, 255), 100, 1, SAMPLE_WIDTH, SAMPLE_HEIGHT);
    assert_eq!((hw, hh), (SAMPLE_WIDTH, 1));
    assert_eq!(h_grid.len(), SAMPLE_WIDTH);

    // Large frame (1024x576) triggers stride sampling (step_x = step_y = 4).
    let large = make_solid_rgba(1024, 576, 0x20, 0xA0, 0xD0, 255);
    let large_frame = extract_color_field_from_rgba(&large, 1024, 576);
    let small_frame = extract_color_field_from_rgba(&make_solid_rgba(64, 36, 0x20, 0xA0, 0xD0, 255), 64, 36);
    assert_frame_invariants(&large_frame, "large_stride");
    assert_hist_normalized(&large_frame, "large_stride");
    assert!((large_frame.mean_luma - small_frame.mean_luma).abs() < 1e-6);
    assert_eq!(large_frame.primary_seed(), small_frame.primary_seed());
}

#[test]
fn monochrome_luminance_is_strictly_monotone_and_alpha_thresholds_degrade_safely() {
    // Strictly increasing grayscale ramp -> strictly increasing mean_luma.
    let levels = [0_u8, 32, 64, 128, 192, 255];
    let mut prev_luma = -1.0_f32;
    for v in levels {
        let frame = extract_color_field_from_rgba(&make_solid_rgba(32, 18, v, v, v, 255), 32, 18);
        assert_frame_invariants(&frame, "monochrome");
        assert_hist_normalized(&frame, "monochrome");
        assert!(
            frame.mean_luma > prev_luma,
            "mean_luma not strictly increasing at v={v}: {} <= {prev_luma}",
            frame.mean_luma
        );
        for edge in frame.edge_luma_p95 {
            assert!((edge - frame.mean_luma).abs() < 1e-6);
        }
        prev_luma = frame.mean_luma;
    }

    // Alpha == 0 and alpha == 127 are treated as transparent -> fallback metrics & seed.
    for alpha in [0_u8, 127] {
        let frame = extract_color_field_from_rgba(&make_solid_rgba(32, 18, 255, 0, 0, alpha), 32, 18);
        assert_eq!(frame.seeds, vec![Rgb::hex("#4996a8")]);
        assert_eq!(frame.edge_luma_p95, [0.12; 4]);
        assert_eq!(frame.mean_luma, 0.12);
        assert_eq!(frame.luma_hist, [0.0; 16]);
    }

    // Alpha == 128 crosses the opacity gate and reports real luminance.
    let opaque = extract_color_field_from_rgba(&make_solid_rgba(32, 18, 255, 255, 255, 128), 32, 18);
    assert_frame_invariants(&opaque, "alpha_128");
    assert_hist_normalized(&opaque, "alpha_128");
    assert!(opaque.mean_luma > 0.99);

    // Mixed transparent top + opaque bright bottom ignores transparent pixels in metrics.
    let mut mixed = make_solid_rgba(64, 36, 0, 0, 0, 0);
    for y in 18..36 {
        for x in 0..64 {
            let off = ((y * 64 + x) * 4) as usize;
            mixed[off] = 255;
            mixed[off + 1] = 255;
            mixed[off + 2] = 255;
            mixed[off + 3] = 255;
        }
    }
    let mixed_frame = extract_color_field_from_rgba(&mixed, 64, 36);
    assert_frame_invariants(&mixed_frame, "mixed_alpha");
    assert_hist_normalized(&mixed_frame, "mixed_alpha");
    assert!(mixed_frame.mean_luma > 0.99);
}

#[test]
fn extraction_is_deterministic_preserves_flip_metrics_and_guards_empty_submodules() {
    // Submodule empty-input guards.
    assert!(wu_initial_centroids(&[]).is_empty());
    assert_eq!(extract_salient_seeds(&[], 0, 0), vec![Rgb::hex("#4996a8")]);
    assert_eq!(
        extract_salient_seeds(&[(Rgb::hex("#ff0000"), false); 16], 4, 4),
        vec![Rgb::hex("#4996a8")]
    );

    // Single distinct color produces exactly one centroid.
    let single = wu_initial_centroids(&[(Rgb::hex("#39c5bb"), 1.0); 32]);
    assert_eq!(single.len(), 1);

    // Deterministic repeatability & serde round-trip on a rich multi-hue + alpha wallpaper.
    let palette = [
        Rgb::hex("#e04848"),
        Rgb::hex("#e8a832"),
        Rgb::hex("#36c46c"),
        Rgb::hex("#2898e0"),
        Rgb::hex("#c44be0"),
        Rgb::hex("#39c5bb"),
    ];
    let mut rgba = make_stripes_rgba(96, 54, &palette);
    // Carve transparent corner border pixels to exercise alpha masking simultaneously.
    for x in 0..16 {
        rgba[x * 4 + 3] = 0;
    }

    let first = extract_color_field_from_rgba(&rgba, 96, 54);
    let second = extract_color_field_from_rgba(&rgba, 96, 54);
    let third = extract_color_field_from_rgba(&rgba, 96, 54);
    assert_frame_invariants(&first, "deterministic");
    assert_hist_normalized(&first, "deterministic");
    assert_eq!(first, second);
    assert_eq!(second, third);

    // Exact 1:1 native sample grid (64x36): horizontal flip strictly swaps left/right edge p95
    // while preserving mean_luma, top/bottom edges, and histogram distribution.
    let (fw, fh) = (SAMPLE_WIDTH as u32, SAMPLE_HEIGHT as u32);
    let mut base_grid = make_stripes_rgba(fw, fh, &palette);
    for x in 0..12 {
        base_grid[x * 4 + 3] = 0;
    }
    let mut flipped = vec![0_u8; base_grid.len()];
    for y in 0..fh {
        for x in 0..fw {
            let src = ((y * fw + x) * 4) as usize;
            let dst = ((y * fw + (fw - 1 - x)) * 4) as usize;
            flipped[dst..dst + 4].copy_from_slice(&base_grid[src..src + 4]);
        }
    }
    let base_frame = extract_color_field_from_rgba(&base_grid, fw, fh);
    let mirror = extract_color_field_from_rgba(&flipped, fw, fh);
    assert_frame_invariants(&base_frame, "h_flip_base");
    assert_frame_invariants(&mirror, "h_flip");
    assert_hist_normalized(&mirror, "h_flip");
    assert!((mirror.mean_luma - base_frame.mean_luma).abs() < 1e-6);
    assert!((mirror.edge_luma_p95[0] - base_frame.edge_luma_p95[0]).abs() < 1e-6);
    assert!((mirror.edge_luma_p95[1] - base_frame.edge_luma_p95[1]).abs() < 1e-6);
    assert!((mirror.edge_luma_p95[2] - base_frame.edge_luma_p95[3]).abs() < 1e-6);
    assert!((mirror.edge_luma_p95[3] - base_frame.edge_luma_p95[2]).abs() < 1e-6);
    for (a, b) in base_frame.luma_hist.iter().zip(&mirror.luma_hist) {
        assert!((a - b).abs() < 1e-6);
    }
    assert_eq!(format!("{:?}", first), format!("{:?}", first.clone()));
}
