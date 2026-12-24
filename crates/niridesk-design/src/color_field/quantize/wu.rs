//! Wu (1991) 3D variance-minimizing RGB cube pre-partitioner for `color_field/quantize`.
//!
//! - **What this file owns**: `WuBox`, prefix-sum moment cube, and [`wu_initial_centroids`].
//! - **Does NOT own**: OKLab WSMeans refinement (`wsmeans`) or downsampling (`mod.rs`).

use crate::contrast::Rgb;

const WU_BITS: usize = 5;
const WU_SIDE: usize = (1 << WU_BITS) + 1; // 33 (1-based prefix sums)
const WU_MAX_CLUSTERS: usize = 32;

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

#[inline]
fn wu_idx(r: usize, g: usize, b: usize) -> usize {
    (r * WU_SIDE + g) * WU_SIDE + b
}

/// Wu (1991) 3D variance-minimizing RGB cube pre-partition producing up to `WU_MAX_CLUSTERS`
/// high-quality initial centroids for OKLab WSMeans.
pub(super) fn wu_initial_centroids(pixels: &[(Rgb, f64)]) -> Vec<(f64, f64, f64)> {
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
