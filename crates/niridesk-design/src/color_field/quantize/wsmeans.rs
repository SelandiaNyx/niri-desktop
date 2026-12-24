//! OKLab WSMeans refinement and saliency-weighted multi-seed ranking for `color_field/quantize`.
//!
//! - **What this file owns**: `WeightedPoint` and [`extract_salient_seeds`], selecting up to
//!   [`MAX_CANDIDATE_SEEDS`] candidate seeds separated by `>= MIN_SEED_HUE_SEPARATION_DEG`.
//! - **Does NOT own**: Wu cube partitioning (`wu`) or pixel downsampling (`mod.rs`).

use crate::contrast::Rgb;

use super::wu::wu_initial_centroids;
use super::{MAX_CANDIDATE_SEEDS, MIN_SEED_HUE_SEPARATION_DEG, hue_distance_deg};

const WSMEANS_MAX_ITERS: usize = 16;

#[derive(Clone, Copy)]
struct WeightedPoint {
    ok_l: f64,
    ok_a: f64,
    ok_b: f64,
    weight: f64,
    salience: f64,
}

/// Extract up to 5 salient, hue-separated (`>= 25°`) candidate seeds via Wu + OKLab WSMeans.
pub(super) fn extract_salient_seeds(grid: &[(Rgb, bool)], gw: usize, gh: usize) -> Vec<Rgb> {
    let mut wu_pixels: Vec<(Rgb, f64)> = Vec::with_capacity(grid.len());
    let mut points: Vec<WeightedPoint> = Vec::with_capacity(grid.len());

    let cx = (gw as f64 - 1.0) * 0.5;
    let cy = (gh as f64 - 1.0) * 0.5;
    let max_dist = cx.hypot(cy).max(1.0);

    for y in 0..gh {
        for x in 0..gw {
            let (rgb, opaque) = grid[y * gw + x];
            if !opaque {
                continue;
            }
            let (ok_l, ok_a, ok_b) = rgb.to_oklab();
            let chroma = ok_a.hypot(ok_b);

            // Down-weight crushed blacks and clipped whites so vibrant accents aren't drowned out.
            let extreme_weight = if !(0.06..=0.96).contains(&ok_l) {
                0.15
            } else {
                1.0
            };
            // Boost chromatic pixels mildly during Wu cube partitioning so small anime/neon ribbons
            // earn their own initial cluster instead of merging into dark backgrounds.
            let wu_w = extreme_weight * (1.0 + (chroma / 0.14).min(2.5) * 2.0);
            wu_pixels.push((rgb, wu_w));

            // Center-weighted spatial salience (`0.45..=1.0`).
            let dist = ((x as f64 - cx).hypot(y as f64 - cy) / max_dist).clamp(0.0, 1.0);
            let spatial = 1.0 - 0.55 * dist;
            points.push(WeightedPoint {
                ok_l,
                ok_a,
                ok_b,
                weight: extreme_weight,
                salience: spatial,
            });
        }
    }

    if points.is_empty() {
        return vec![Rgb::hex("#4996a8")];
    }

    let mut centroids = wu_initial_centroids(&wu_pixels);
    if centroids.is_empty() {
        centroids.push(Rgb::hex("#4996a8").to_oklab());
    }

    let k = centroids.len();
    let mut assignments = vec![0_usize; points.len()];

    for _iter in 0..WSMEANS_MAX_ITERS {
        let mut sum_l = vec![0.0_f64; k];
        let mut sum_a = vec![0.0_f64; k];
        let mut sum_b = vec![0.0_f64; k];
        let mut sum_w = vec![0.0_f64; k];

        for (p_idx, pt) in points.iter().enumerate() {
            let mut best_c = 0_usize;
            let mut best_d = f64::INFINITY;
            for (c_idx, &(cl, ca, cb)) in centroids.iter().enumerate() {
                let dl = pt.ok_l - cl;
                let da = pt.ok_a - ca;
                let db = pt.ok_b - cb;
                let d2 = dl * dl + da * da + db * db;
                if d2 < best_d {
                    best_d = d2;
                    best_c = c_idx;
                }
            }
            assignments[p_idx] = best_c;
            sum_l[best_c] += pt.ok_l * pt.weight;
            sum_a[best_c] += pt.ok_a * pt.weight;
            sum_b[best_c] += pt.ok_b * pt.weight;
            sum_w[best_c] += pt.weight;
        }

        let mut max_shift_sq = 0.0_f64;
        for c_idx in 0..k {
            if sum_w[c_idx] <= 1e-9 {
                continue;
            }
            let nl = sum_l[c_idx] / sum_w[c_idx];
            let na = sum_a[c_idx] / sum_w[c_idx];
            let nb = sum_b[c_idx] / sum_w[c_idx];
            let (ol, oa, ob) = centroids[c_idx];
            let shift_sq = (nl - ol).powi(2) + (na - oa).powi(2) + (nb - ob).powi(2);
            if shift_sq > max_shift_sq {
                max_shift_sq = shift_sq;
            }
            centroids[c_idx] = (nl, na, nb);
        }

        if max_shift_sq < 1e-8 {
            break;
        }
    }

    // Aggregate cluster population and mean spatial salience.
    let mut pop_w = vec![0.0_f64; k];
    let mut sal_sum = vec![0.0_f64; k];
    let mut total_w = 0.0_f64;
    for (pt, &c_idx) in points.iter().zip(&assignments) {
        pop_w[c_idx] += pt.weight;
        sal_sum[c_idx] += pt.salience * pt.weight;
        total_w += pt.weight;
    }
    if total_w <= 1e-9 {
        return vec![Rgb::hex("#4996a8")];
    }

    // Score each cluster with `0.70 * chroma_norm * pop_weight + 0.30 * spatial_salience`,
    // down-weighting crushed shadow / clipped highlight centroids (`L < 0.06 || L > 0.96`).
    struct ScoredCluster {
        rgb: Rgb,
        chroma: f64,
        hue_deg: f64,
        score: f64,
    }

    let mut ranked: Vec<ScoredCluster> = Vec::with_capacity(k);
    for c_idx in 0..k {
        if pop_w[c_idx] <= 1e-9 {
            continue;
        }
        let (cl, ca, cb) = centroids[c_idx];
        let rgb = Rgb::from_oklab(cl, ca, cb);
        let (_, chroma, hue_deg) = rgb.to_oklch();

        let pop_frac = (pop_w[c_idx] / total_w).clamp(0.0, 1.0);
        // Sublinear population weight keeps 2-4% vivid ribbons competitive against 70% dark sky.
        let pop_weight = pop_frac.powf(0.32);
        let chroma_norm = (chroma / 0.22).clamp(0.0, 1.35);
        let mean_salience = (sal_sum[c_idx] / pop_w[c_idx]).clamp(0.0, 1.0);
        let luma_gate = if !(0.06..=0.96).contains(&cl) {
            0.12
        } else if !(0.14..=0.92).contains(&cl) {
            0.65
        } else {
            1.0
        };
        // Gentle chroma floor so purely neutral grays don't beat clear hues unless image is gray.
        let chroma_gate = if chroma < 0.025 { 0.20 } else { 1.0 };
        let score = (0.70 * chroma_norm * pop_weight + 0.30 * mean_salience * pop_weight.max(0.25))
            * luma_gate
            * chroma_gate;

        ranked.push(ScoredCluster {
            rgb,
            chroma,
            hue_deg,
            score,
        });
    }

    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));

    // Greedily select up to 5 seeds enforcing `>= 25°` OKLCH hue separation.
    let mut selected: Vec<ScoredCluster> = Vec::with_capacity(MAX_CANDIDATE_SEEDS);
    for cand in &ranked {
        if selected.len() >= MAX_CANDIDATE_SEEDS {
            break;
        }
        let too_close = selected.iter().any(|prev| {
            if cand.chroma < 0.02 && prev.chroma < 0.02 {
                cand.rgb.delta_e_oklab(prev.rgb) < 0.08
            } else {
                hue_distance_deg(cand.hue_deg, prev.hue_deg) < MIN_SEED_HUE_SEPARATION_DEG
            }
        });
        if !too_close {
            selected.push(ScoredCluster {
                rgb: cand.rgb,
                chroma: cand.chroma,
                hue_deg: cand.hue_deg,
                score: cand.score,
            });
        }
    }

    if selected.is_empty() {
        vec![ranked.first().map_or_else(|| Rgb::hex("#4996a8"), |c| c.rgb)]
    } else {
        selected.into_iter().map(|s| s.rgb).collect()
    }
}
