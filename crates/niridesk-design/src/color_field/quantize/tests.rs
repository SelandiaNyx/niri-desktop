//! Unit tests for `color_field/quantize` seed extraction, edge luminance, and NaN/buffer guards.
//!
//! - **What this file owns**: Pure CPU offline tests requiring no display or disk I/O.

use super::*;

#[test]
fn small_vibrant_accent_ribbon_survives_dominant_dark_background() {
    // 96% near-black night sky + 4% vibrant Miku-cyan ribbon (#39c5bb) near center.
    let w = 64_u32;
    let h = 36_u32;
    let mut rgba = vec![0_u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let off = ((y * w + x) * 4) as usize;
            let in_ribbon = (24..40).contains(&x) && (15..21).contains(&y);
            let (r, g, b) = if in_ribbon {
                (0x39, 0xC5, 0xBB)
            } else {
                (0x10, 0x12, 0x16)
            };
            rgba[off] = r;
            rgba[off + 1] = g;
            rgba[off + 2] = b;
            rgba[off + 3] = 255;
        }
    }

    let frame = extract_color_field_from_rgba(&rgba, w, h);
    assert!(!frame.seeds.is_empty());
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
    let w = 120_u32;
    let h = 72_u32;
    let mut rgba = vec![0_u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let c = stripes[(x as usize * stripes.len()) / (w as usize)];
            let off = ((y * w + x) * 4) as usize;
            rgba[off] = c.r;
            rgba[off + 1] = c.g;
            rgba[off + 2] = c.b;
            rgba[off + 3] = 255;
        }
    }

    let frame = extract_color_field_from_rgba(&rgba, w, h);
    assert_eq!(frame.seeds.len(), MAX_CANDIDATE_SEEDS);
    for i in 0..frame.seeds.len() {
        for j in (i + 1)..frame.seeds.len() {
            let (_, _, hi) = frame.seeds[i].to_oklch();
            let (_, _, hj) = frame.seeds[j].to_oklch();
            assert!(
                hue_distance_deg(hi, hj) >= MIN_SEED_HUE_SEPARATION_DEG - 1e-6,
                "seeds {i} and {j} violated 25° separation: {hi} vs {hj}"
            );
        }
    }
}

#[test]
fn edge_luma_p95_detects_bright_top_strip_independently() {
    let w = 64_u32;
    let h = 36_u32;
    let mut rgba = vec![0_u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let off = ((y * w + x) * 4) as usize;
            let v = if y < 3 { 245 } else { 15 };
            rgba[off] = v;
            rgba[off + 1] = v;
            rgba[off + 2] = v;
            rgba[off + 3] = 255;
        }
    }
    let frame = extract_color_field_from_rgba(&rgba, w, h);
    assert!(frame.edge_luma_p95[0] > 0.85, "top edge should be bright");
    assert!(frame.edge_luma_p95[1] < 0.05, "bottom edge should stay dark");
}

#[test]
fn empty_and_monochrome_buffers_degrade_safely() {
    let empty = extract_color_field_from_rgba(&[], 0, 0);
    assert!(!empty.seeds.is_empty());

    let gray = [0x80_u8, 0x80, 0x80, 0xFF].repeat(64 * 36);
    let mono = extract_color_field_from_rgba(&gray, 64, 36);
    assert!(!mono.seeds.is_empty());
    assert!(mono.mean_luma > 0.15 && mono.mean_luma < 0.30);
}

#[test]
fn hue_distance_and_fully_transparent_or_undersized_buffers_degrade_safely() {
    assert_eq!(hue_distance_deg(f64::NAN, 120.0), 0.0);
    assert_eq!(hue_distance_deg(30.0, f64::INFINITY), 0.0);
    assert_eq!(hue_distance_deg(f64::NEG_INFINITY, 10.0), 0.0);
    assert!((hue_distance_deg(350.0, 10.0) - 20.0).abs() < 1e-9);

    let transparent = vec![0_u8; 64 * 36 * 4];
    let frame_t = extract_color_field_from_rgba(&transparent, 64, 36);
    assert!(!frame_t.seeds.is_empty());
    assert!(frame_t.mean_luma.is_finite());
    assert!(frame_t.edge_luma_p95.iter().all(|v| v.is_finite()));

    let undersized = vec![255_u8; 16];
    let frame_u = extract_color_field_from_rgba(&undersized, 64, 36);
    assert_eq!(frame_u, ColorFieldFrame::default());
}
