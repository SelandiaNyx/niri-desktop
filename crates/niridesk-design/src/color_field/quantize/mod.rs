//! Pure-Rust wallpaper color-field quantizer: `64×36` area downsample, 4-edge `p95` luminance
//! sampling, Wu 3D variance pre-partition (`wu`), OKLab WSMeans refinement (`wsmeans`), and
//! saliency-weighted multi-seed ranking (up to 5 candidate seeds separated by `>= 25°` OKLCH hue).
//!
//! ## What This Module Owns
//! - [`ColorFieldFrame`], [`extract_color_field_from_rgba`], and [`hue_distance_deg`].
//! - Box downsampling and 4-edge `p95` relative luminance histogram metrics.
//!
//! ## What This Module Does NOT Own
//! - File I/O or SHA-256 disk caching (`cache.rs`).
//! - Temporal smoothing / scene-cut damping (`damping.rs`).
//! - Theme token solving (`mod.rs`).
//!
//! ## Safety & Degradation Boundaries
//! - Uses checked pixel-byte multiplication and finite-safe hue/percentile guards so empty,
//!   overflowing, malformed, or fully monochrome/transparent buffers degrade cleanly.

mod wsmeans;
mod wu;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

use crate::contrast::Rgb;
use wsmeans::extract_salient_seeds;

/// Target analysis width for box downsampling (`64×36 = 2,304 px`).
pub const SAMPLE_WIDTH: usize = 64;
/// Target analysis height for box downsampling (`64×36 = 2,304 px`).
pub const SAMPLE_HEIGHT: usize = 36;
/// Maximum number of candidate seed colors emitted per wallpaper.
pub const MAX_CANDIDATE_SEEDS: usize = 5;
/// Minimum OKLCH hue separation (degrees) enforced between distinct candidate seeds.
pub const MIN_SEED_HUE_SEPARATION_DEG: f64 = 25.0;

/// Compact color-field summary extracted from a static wallpaper or video keyframe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorFieldFrame {
    /// Up to 5 ranked candidate seeds separated by `>= 25°` OKLCH hue (index 0 = primary).
    pub seeds: Vec<Rgb>,
    /// 95th-percentile relative luminance (`0.0..=1.0`) along the 8% border strips:
    /// `[top, bottom, left, right]`.
    pub edge_luma_p95: [f32; 4],
    /// Mean relative luminance (`0.0..=1.0`) of the sampled frame.
    pub mean_luma: f32,
    /// Normalized 16-bin relative luminance histogram (sums to `1.0` for non-empty frames).
    pub luma_hist: [f32; 16],
}

impl Default for ColorFieldFrame {
    fn default() -> Self {
        Self {
            seeds: vec![Rgb::hex("#4996a8")],
            edge_luma_p95: [0.12, 0.12, 0.12, 0.12],
            mean_luma: 0.12,
            luma_hist: [0.0; 16],
        }
    }
}

impl ColorFieldFrame {
    /// Return the primary (top-ranked) seed color, falling back to a calm cyan-slate seed.
    pub fn primary_seed(&self) -> Rgb {
        self.seeds
            .first()
            .copied()
            .unwrap_or_else(|| Rgb::hex("#4996a8"))
    }
}

/// Extract a [`ColorFieldFrame`] from an arbitrary RGBA8 pixel buffer (`rgba.len() >= w * h * 4`).
pub fn extract_color_field_from_rgba(rgba: &[u8], width: u32, height: u32) -> ColorFieldFrame {
    let w = width as usize;
    let h = height as usize;
    let Some(expected) = w.checked_mul(h).and_then(|px| px.checked_mul(4)) else {
        return ColorFieldFrame::default();
    };
    if w == 0 || h == 0 || expected == 0 || rgba.len() < expected {
        return ColorFieldFrame::default();
    }

    let (grid, gw, gh) = downsample_rgba_box(rgba, w, h, SAMPLE_WIDTH, SAMPLE_HEIGHT);
    if grid.is_empty() || gw == 0 || gh == 0 {
        return ColorFieldFrame::default();
    }

    let (edge_luma_p95, mean_luma, luma_hist) = compute_luma_metrics(&grid, gw, gh);
    let seeds = extract_salient_seeds(&grid, gw, gh);

    ColorFieldFrame {
        seeds,
        edge_luma_p95,
        mean_luma,
        luma_hist,
    }
}

/// Box-filter downsample RGBA8 into at most `max_w × max_h` opaque `Rgb` pixels (retaining alpha
/// weight when pixels are translucent).
fn downsample_rgba_box(
    rgba: &[u8],
    src_w: usize,
    src_h: usize,
    max_w: usize,
    max_h: usize,
) -> (Vec<(Rgb, bool)>, usize, usize) {
    let dst_w = src_w.min(max_w).max(1);
    let dst_h = src_h.min(max_h).max(1);
    let mut out = Vec::with_capacity(dst_w * dst_h);

    for dy in 0..dst_h {
        let y0 = dy * src_h / dst_h;
        let y1 = ((dy + 1) * src_h / dst_h).max(y0 + 1).min(src_h);
        for dx in 0..dst_w {
            let x0 = dx * src_w / dst_w;
            let x1 = ((dx + 1) * src_w / dst_w).max(x0 + 1).min(src_w);

            let mut r_acc = 0_u64;
            let mut g_acc = 0_u64;
            let mut b_acc = 0_u64;
            let mut w_acc = 0_u64;
            let mut total_px = 0_u64;

            // Step stride keeps giant 8K images fast while averaging cleanly.
            let step_y = ((y1 - y0) / 4).max(1);
            let step_x = ((x1 - x0) / 4).max(1);
            let mut sy = y0;
            while sy < y1 {
                let row_base = sy * src_w * 4;
                let mut sx = x0;
                while sx < x1 {
                    let off = row_base + sx * 4;
                    let a = u64::from(rgba[off + 3]);
                    total_px += 1;
                    if a >= 128 {
                        r_acc += u64::from(rgba[off]) * a;
                        g_acc += u64::from(rgba[off + 1]) * a;
                        b_acc += u64::from(rgba[off + 2]) * a;
                        w_acc += a;
                    }
                    sx += step_x;
                }
                sy += step_y;
            }

            if let Some(r_raw) = (r_acc + w_acc / 2).checked_div(w_acc) {
                let r = r_raw.min(255) as u8;
                let g = ((g_acc + w_acc / 2) / w_acc).min(255) as u8;
                let b = ((b_acc + w_acc / 2) / w_acc).min(255) as u8;
                out.push((Rgb::new(r, g, b), true));
            } else {
                let off = (y0 * src_w + x0) * 4;
                out.push((
                    Rgb::new(rgba[off], rgba[off + 1], rgba[off + 2]),
                    total_px == 0,
                ));
            }
        }
    }

    (out, dst_w, dst_h)
}

fn compute_luma_metrics(grid: &[(Rgb, bool)], gw: usize, gh: usize) -> ([f32; 4], f32, [f32; 16]) {
    let mut hist_counts = [0_u32; 16];
    let mut luma_sum = 0.0_f64;
    let mut count = 0_u32;

    let band_h = ((gh as f64) * 0.08).ceil().max(1.0) as usize;
    let band_w = ((gw as f64) * 0.08).ceil().max(1.0) as usize;

    let mut top = Vec::with_capacity(gw * band_h);
    let mut bottom = Vec::with_capacity(gw * band_h);
    let mut left = Vec::with_capacity(gh * band_w);
    let mut right = Vec::with_capacity(gh * band_w);

    for y in 0..gh {
        for x in 0..gw {
            let (rgb, opaque) = grid[y * gw + x];
            if !opaque {
                continue;
            }
            let lum = rgb.relative_luminance().clamp(0.0, 1.0);
            luma_sum += lum;
            count += 1;
            let bin = ((lum * 16.0).floor() as usize).min(15);
            hist_counts[bin] += 1;

            if y < band_h {
                top.push(lum as f32);
            }
            if y >= gh.saturating_sub(band_h) {
                bottom.push(lum as f32);
            }
            if x < band_w {
                left.push(lum as f32);
            }
            if x >= gw.saturating_sub(band_w) {
                right.push(lum as f32);
            }
        }
    }

    if count == 0 {
        return ([0.12; 4], 0.12, [0.0; 16]);
    }

    let mean_luma = (luma_sum / f64::from(count)).clamp(0.0, 1.0) as f32;
    let mut luma_hist = [0.0_f32; 16];
    let inv_n = 1.0 / f64::from(count);
    for (slot, &c) in luma_hist.iter_mut().zip(&hist_counts) {
        *slot = (f64::from(c) * inv_n) as f32;
    }

    let edge_luma_p95 = [
        percentile_95(&mut top, mean_luma),
        percentile_95(&mut bottom, mean_luma),
        percentile_95(&mut left, mean_luma),
        percentile_95(&mut right, mean_luma),
    ];

    (edge_luma_p95, mean_luma, luma_hist)
}

fn percentile_95(vals: &mut [f32], fallback: f32) -> f32 {
    let safe_fallback = if fallback.is_finite() {
        fallback.clamp(0.0, 1.0)
    } else {
        0.12
    };
    if vals.is_empty() {
        return safe_fallback;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let idx = (((vals.len() - 1) as f64) * 0.95).round() as usize;
    let v = vals[idx.min(vals.len() - 1)];
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        safe_fallback
    }
}

/// Shortest angular distance between two hues in degrees (`0.0..=180.0`), returning `0.0` for
/// non-finite inputs.
pub fn hue_distance_deg(h1: f64, h2: f64) -> f64 {
    if !h1.is_finite() || !h2.is_finite() {
        return 0.0;
    }
    // Reduce each angle modulo 360 before subtracting so extreme finite values
    // such as `(f64::MAX, -f64::MAX)` cannot overflow to `inf` and produce `NaN`.
    let diff = (h1.rem_euclid(360.0) - h2.rem_euclid(360.0)).rem_euclid(360.0);
    if diff > 180.0 { 360.0 - diff } else { diff }
}
