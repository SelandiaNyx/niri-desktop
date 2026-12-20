//! Pure-Rust wallpaper color-field quantizer: `64×36` area downsample, 4-edge `p95` luminance
//! sampling, Wu 3D variance pre-partition, OKLab WSMeans refinement, and saliency-weighted
//! multi-seed ranking (up to 5 candidate seeds separated by `>= 25°` OKLCH hue).
//!
//! ## What This Module Owns
//! - [`ColorFieldFrame`]: compact serializable snapshot of extracted wallpaper color metadata
//!   (`seeds`, `edge_luma_p95`, `mean_luma`, `luma_hist`).
//! - [`extract_color_field_from_rgba`]: pure CPU pipeline taking arbitrary RGBA8 buffers and
//!   producing up to 5 distinct vibrant/salient seed candidates in `< 0.5 ms` at `64×36`.
//!
//! ## What This Module Does NOT Own
//! - File I/O or SHA-256 disk caching (`cache.rs`).
//! - Temporal smoothing / scene-cut damping (`damping.rs`).
//! - Theme token solving (`mod.rs`).
//!
//! ## Safety & Degradation Boundaries
//! - Handles empty, malformed, oversized, or fully monochrome/transparent buffers cleanly without
//!   panicking, returning a calibrated neutral fallback seed when no chromatic pixels exist.

use serde::{Deserialize, Serialize};

use crate::contrast::Rgb;

/// Target analysis width for box downsampling (`64×36 = 2,304 px`).
pub const SAMPLE_WIDTH: usize = 64;
/// Target analysis height for box downsampling (`64×36 = 2,304 px`).
pub const SAMPLE_HEIGHT: usize = 36;
/// Maximum number of candidate seed colors emitted per wallpaper.
pub const MAX_CANDIDATE_SEEDS: usize = 5;
/// Minimum OKLCH hue separation (degrees) enforced between distinct candidate seeds.
pub const MIN_SEED_HUE_SEPARATION_DEG: f64 = 25.0;

const WU_BITS: usize = 5;
const WU_SIDE: usize = (1 << WU_BITS) + 1; // 33 (1-based prefix sums)
const WU_MAX_CLUSTERS: usize = 32;
const WSMEANS_MAX_ITERS: usize = 16;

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
    let expected = w.saturating_mul(h).saturating_mul(4);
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
    if vals.is_empty() {
        return fallback;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let idx = (((vals.len() - 1) as f64) * 0.95).round() as usize;
    vals[idx.min(vals.len() - 1)].clamp(0.0, 1.0)
}

#[derive(Clone, Copy)]
struct WuBox {
    r0: usize,
    r1: usize,
    g0: usize,
    g1: usize,
    b0: usize,
    b1: usize,
    vol: usize,
}

#[derive(Clone, Copy)]
struct WeightedPoint {
    ok_l: f64,
    ok_a: f64,
    ok_b: f64,
    weight: f64,
    salience: f64,
}

#[inline]
fn wu_idx(r: usize, g: usize, b: usize) -> usize {
    (r * WU_SIDE + g) * WU_SIDE + b
}

/// Wu (1991) 3D variance-minimizing RGB cube pre-partition producing up to `WU_MAX_CLUSTERS`
/// high-quality initial centroids for OKLab WSMeans.
fn wu_initial_centroids(pixels: &[(Rgb, f64)]) -> Vec<(f64, f64, f64)> {
    let total_cells = WU_SIDE * WU_SIDE * WU_SIDE;
    let mut wt = vec![0.0_f64; total_cells];
    let mut mr = vec![0.0_f64; total_cells];
    let mut mg = vec![0.0_f64; total_cells];
    let mut mb = vec![0.0_f64; total_cells];
    let mut m2 = vec![0.0_f64; total_cells];

    for &(rgb, w) in pixels {
        let ir = (usize::from(rgb.r) >> (8 - WU_BITS)) + 1;
        let ig = (usize::from(rgb.g) >> (8 - WU_BITS)) + 1;
        let ib = (usize::from(rgb.b) >> (8 - WU_BITS)) + 1;
        let idx = wu_idx(ir, ig, ib);
        let rf = f64::from(rgb.r);
        let gf = f64::from(rgb.g);
        let bf = f64::from(rgb.b);
        wt[idx] += w;
        mr[idx] += rf * w;
        mg[idx] += gf * w;
        mb[idx] += bf * w;
        m2[idx] += (rf * rf + gf * gf + bf * bf) * w;
    }

    // 3D cumulative prefix sums.
    for r in 1..WU_SIDE {
        let mut area_w = [0.0_f64; WU_SIDE];
        let mut area_r = [0.0_f64; WU_SIDE];
        let mut area_g = [0.0_f64; WU_SIDE];
        let mut area_b = [0.0_f64; WU_SIDE];
        let mut area_2 = [0.0_f64; WU_SIDE];
        for g in 1..WU_SIDE {
            let mut line_w = 0.0_f64;
            let mut line_r = 0.0_f64;
            let mut line_g = 0.0_f64;
            let mut line_b = 0.0_f64;
            let mut line_2 = 0.0_f64;
            for b in 1..WU_SIDE {
                let idx = wu_idx(r, g, b);
                line_w += wt[idx];
                line_r += mr[idx];
                line_g += mg[idx];
                line_b += mb[idx];
                line_2 += m2[idx];

                area_w[b] += line_w;
                area_r[b] += line_r;
                area_g[b] += line_g;
                area_b[b] += line_b;
                area_2[b] += line_2;

                let prev = wu_idx(r - 1, g, b);
                wt[idx] = wt[prev] + area_w[b];
                mr[idx] = mr[prev] + area_r[b];
                mg[idx] = mg[prev] + area_g[b];
                mb[idx] = mb[prev] + area_b[b];
                m2[idx] = m2[prev] + area_2[b];
            }
        }
    }

    let vol = |cube: &WuBox, moment: &[f64]| -> f64 {
        moment[wu_idx(cube.r1, cube.g1, cube.b1)]
            - moment[wu_idx(cube.r1, cube.g1, cube.b0)]
            - moment[wu_idx(cube.r1, cube.g0, cube.b1)]
            + moment[wu_idx(cube.r1, cube.g0, cube.b0)]
            - moment[wu_idx(cube.r0, cube.g1, cube.b1)]
            + moment[wu_idx(cube.r0, cube.g1, cube.b0)]
            + moment[wu_idx(cube.r0, cube.g0, cube.b1)]
            - moment[wu_idx(cube.r0, cube.g0, cube.b0)]
    };

    let bottom = |cube: &WuBox, axis: u8, moment: &[f64]| -> f64 {
        match axis {
            0 => {
                -moment[wu_idx(cube.r0, cube.g1, cube.b1)]
                    + moment[wu_idx(cube.r0, cube.g1, cube.b0)]
                    + moment[wu_idx(cube.r0, cube.g0, cube.b1)]
                    - moment[wu_idx(cube.r0, cube.g0, cube.b0)]
            }
            1 => {
                -moment[wu_idx(cube.r1, cube.g0, cube.b1)]
                    + moment[wu_idx(cube.r1, cube.g0, cube.b0)]
                    + moment[wu_idx(cube.r0, cube.g0, cube.b1)]
                    - moment[wu_idx(cube.r0, cube.g0, cube.b0)]
            }
            _ => {
                -moment[wu_idx(cube.r1, cube.g1, cube.b0)]
                    + moment[wu_idx(cube.r1, cube.g0, cube.b0)]
                    + moment[wu_idx(cube.r0, cube.g1, cube.b0)]
                    - moment[wu_idx(cube.r0, cube.g0, cube.b0)]
            }
        }
    };

    let top = |cube: &WuBox, axis: u8, pos: usize, moment: &[f64]| -> f64 {
        match axis {
            0 => {
                moment[wu_idx(pos, cube.g1, cube.b1)]
                    - moment[wu_idx(pos, cube.g1, cube.b0)]
                    - moment[wu_idx(pos, cube.g0, cube.b1)]
                    + moment[wu_idx(pos, cube.g0, cube.b0)]
            }
            1 => {
                moment[wu_idx(cube.r1, pos, cube.b1)]
                    - moment[wu_idx(cube.r1, pos, cube.b0)]
                    - moment[wu_idx(cube.r0, pos, cube.b1)]
                    + moment[wu_idx(cube.r0, pos, cube.b0)]
            }
            _ => {
                moment[wu_idx(cube.r1, cube.g1, pos)]
                    - moment[wu_idx(cube.r1, cube.g0, pos)]
                    - moment[wu_idx(cube.r0, cube.g1, pos)]
                    + moment[wu_idx(cube.r0, cube.g0, pos)]
            }
        }
    };

    let variance = |cube: &WuBox| -> f64 {
        let dr = vol(cube, &mr);
        let dg = vol(cube, &mg);
        let db = vol(cube, &mb);
        let dw = vol(cube, &wt);
        if dw <= 1e-9 {
            return 0.0;
        }
        let xx = vol(cube, &m2);
        (xx - (dr * dr + dg * dg + db * db) / dw).max(0.0)
    };

    let maximize = |cube: &WuBox,
                    axis: u8,
                    first: usize,
                    last: usize,
                    whole_r: f64,
                    whole_g: f64,
                    whole_b: f64,
                    whole_w: f64|
     -> (f64, Option<usize>) {
        let base_r = bottom(cube, axis, &mr);
        let base_g = bottom(cube, axis, &mg);
        let base_b = bottom(cube, axis, &mb);
        let base_w = bottom(cube, axis, &wt);

        let mut best_score = 0.0_f64;
        let mut best_cut = None;
        for i in first..last {
            let half_w = base_w + top(cube, axis, i, &wt);
            let rem_w = whole_w - half_w;
            if half_w <= 1e-9 || rem_w <= 1e-9 {
                continue;
            }
            let half_r = base_r + top(cube, axis, i, &mr);
            let half_g = base_g + top(cube, axis, i, &mg);
            let half_b = base_b + top(cube, axis, i, &mb);
            let rem_r = whole_r - half_r;
            let rem_g = whole_g - half_g;
            let rem_b = whole_b - half_b;
            let score = (half_r * half_r + half_g * half_g + half_b * half_b) / half_w
                + (rem_r * rem_r + rem_g * rem_g + rem_b * rem_b) / rem_w;
            if score > best_score {
                best_score = score;
                best_cut = Some(i);
            }
        }
        (best_score, best_cut)
    };

    let mut boxes = vec![WuBox {
        r0: 0,
        r1: WU_SIDE - 1,
        g0: 0,
        g1: WU_SIDE - 1,
        b0: 0,
        b1: WU_SIDE - 1,
        vol: (WU_SIDE - 1).pow(3),
    }];
    let mut vv = vec![variance(&boxes[0])];

    while boxes.len() < WU_MAX_CLUSTERS {
        let Some((next_idx, _)) = vv
            .iter()
            .enumerate()
            .filter(|&(_, &v)| v > 1e-6)
            .max_by(|a, b| a.1.total_cmp(b.1))
        else {
            break;
        };

        let cube = boxes[next_idx];
        let whole_r = vol(&cube, &mr);
        let whole_g = vol(&cube, &mg);
        let whole_b = vol(&cube, &mb);
        let whole_w = vol(&cube, &wt);

        let (sr, cr) = maximize(&cube, 0, cube.r0 + 1, cube.r1, whole_r, whole_g, whole_b, whole_w);
        let (sg, cg) = maximize(&cube, 1, cube.g0 + 1, cube.g1, whole_r, whole_g, whole_b, whole_w);
        let (sb, cb) = maximize(&cube, 2, cube.b0 + 1, cube.b1, whole_r, whole_g, whole_b, whole_w);

        let (axis, cut_opt) = if sr >= sg && sr >= sb {
            (0_u8, cr)
        } else if sg >= sr && sg >= sb {
            (1_u8, cg)
        } else {
            (2_u8, cb)
        };

        let Some(cut) = cut_opt else {
            vv[next_idx] = 0.0;
            continue;
        };

        let mut left = cube;
        let mut right = cube;
        match axis {
            0 => {
                left.r1 = cut;
                right.r0 = cut;
            }
            1 => {
                left.g1 = cut;
                right.g0 = cut;
            }
            _ => {
                left.b1 = cut;
                right.b0 = cut;
            }
        }
        left.vol = (left.r1 - left.r0) * (left.g1 - left.g0) * (left.b1 - left.b0);
        right.vol = (right.r1 - right.r0) * (right.g1 - right.g0) * (right.b1 - right.b0);

        boxes[next_idx] = left;
        vv[next_idx] = if left.vol > 1 { variance(&left) } else { 0.0 };
        vv.push(if right.vol > 1 { variance(&right) } else { 0.0 });
        boxes.push(right);
    }

    let mut centroids = Vec::with_capacity(boxes.len());
    for cube in &boxes {
        let w = vol(cube, &wt);
        if w <= 1e-9 {
            continue;
        }
        let r = (vol(cube, &mr) / w).round().clamp(0.0, 255.0) as u8;
        let g = (vol(cube, &mg) / w).round().clamp(0.0, 255.0) as u8;
        let b = (vol(cube, &mb) / w).round().clamp(0.0, 255.0) as u8;
        centroids.push(Rgb::new(r, g, b).to_oklab());
    }
    centroids
}

/// Extract up to 5 salient, hue-separated (`>= 25°`) candidate seeds via Wu + OKLab WSMeans.
fn extract_salient_seeds(grid: &[(Rgb, bool)], gw: usize, gh: usize) -> Vec<Rgb> {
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

/// Shortest angular distance between two hues in degrees (`0.0..=180.0`).
pub fn hue_distance_deg(h1: f64, h2: f64) -> f64 {
    let diff = (h1 - h2).rem_euclid(360.0);
    if diff > 180.0 { 360.0 - diff } else { diff }
}

#[cfg(test)]
mod tests {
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
}
